//! Feature trait, the feature type registry and the compiled placed / configured features.
//!
//! To add a feature type (trees, vegetation...), implement [`Feature`] and register a factory
//! in [`super::extra::register`] (or call [`Registry::register`]): the factory receives the
//! `config` object of the configured feature JSON and returns the feature.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock},
};

use serde_json::Value;

use super::{
    core::BlockPos,
    data::{lib, strip},
    placement::Modifier,
    region::FeatureContext,
    rng::JavaRandom,
};

pub trait Feature: Send + Sync {
    fn place(&self, ctx: &mut FeatureContext, rng: &mut JavaRandom, origin: BlockPos) -> bool;
}

/// Builds a feature from its configured-feature `config` JSON; `None` = unsupported config.
pub type Factory = fn(config: &Value) -> Option<Box<dyn Feature>>;

#[derive(Default)]
pub struct Registry {
    map: HashMap<String, Factory>,
}

impl Registry {
    /// Registers (or replaces) the factory of feature type `name` (with or without `minecraft:`).
    pub fn register(&mut self, name: &str, factory: Factory) {
        self.map.insert(strip(name).to_owned(), factory);
    }

    pub fn get(&self, name: &str) -> Option<Factory> {
        self.map.get(strip(name)).copied()
    }

    pub fn contains(&self, name: &str) -> bool {
        self.map.contains_key(strip(name))
    }
}

pub fn registry() -> &'static Registry {
    static R: OnceLock<Registry> = OnceLock::new();
    R.get_or_init(|| {
        let mut r = Registry::default();
        super::types::register(&mut r);
        super::extra::register(&mut r);
        r
    })
}

pub struct ConfiguredFeature {
    pub type_name: String,
    /// `None` when the feature type has no implementation (yet): placing does nothing.
    pub feature: Option<Box<dyn Feature>>,
}

impl ConfiguredFeature {
    pub fn place(&self, ctx: &mut FeatureContext, rng: &mut JavaRandom, origin: BlockPos) -> bool {
        match &self.feature {
            Some(f) => f.place(ctx, rng, origin),
            None => false,
        }
    }
}

pub struct PlacedFeature {
    pub name: Arc<str>,
    pub feature: Arc<ConfiguredFeature>,
    pub modifiers: Vec<Modifier>,
}

impl PlacedFeature {
    /// `PlacedFeature.place`: runs the modifier chain depth first (vanilla stream order).
    pub fn place(&self, ctx: &mut FeatureContext, rng: &mut JavaRandom, origin: BlockPos) -> bool {
        self.run(0, ctx, rng, origin)
    }

    fn run(&self, i: usize, ctx: &mut FeatureContext, rng: &mut JavaRandom, pos: BlockPos) -> bool {
        if i == self.modifiers.len() {
            return self.feature.place(ctx, rng, pos);
        }
        let mut any = false;
        for p in self.modifiers[i].positions(ctx, rng, pos) {
            any |= self.run(i + 1, ctx, rng, p);
        }
        any
    }

    /// Names of the feature type, e.g. `ore`.
    pub fn type_name(&self) -> &str {
        &self.feature.type_name
    }
}

fn placed_cache() -> &'static Mutex<HashMap<String, Arc<PlacedFeature>>> {
    static C: OnceLock<Mutex<HashMap<String, Arc<PlacedFeature>>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

fn configured_cache() -> &'static Mutex<HashMap<String, Arc<ConfiguredFeature>>> {
    static C: OnceLock<Mutex<HashMap<String, Arc<ConfiguredFeature>>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Compiled placed feature by name (`minecraft:ore_coal_upper` or `ore_coal_upper`).
pub fn placed(name: &str) -> Option<Arc<PlacedFeature>> {
    let key = strip(name).to_owned();
    if let Some(p) = placed_cache().lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return Some(p.clone());
    }
    let json = lib().placed_json(&key)?;
    let compiled = Arc::new(compile_placed(Arc::from(key.as_str()), json));
    placed_cache().lock().unwrap_or_else(|e| e.into_inner()).insert(key, compiled.clone());
    Some(compiled)
}

/// Compiled configured feature by name.
pub fn configured(name: &str) -> Option<Arc<ConfiguredFeature>> {
    let key = strip(name).to_owned();
    if let Some(c) = configured_cache().lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return Some(c.clone());
    }
    let json = lib().configured_json(&key)?;
    let compiled = Arc::new(compile_configured(json));
    configured_cache().lock().unwrap_or_else(|e| e.into_inner()).insert(key, compiled.clone());
    Some(compiled)
}

pub fn compile_configured(json: &Value) -> ConfiguredFeature {
    let type_name = strip(json["type"].as_str().unwrap_or("")).to_owned();
    let feature = registry().get(&type_name).and_then(|f| f(&json["config"]));
    ConfiguredFeature { type_name, feature }
}

fn compile_placed(name: Arc<str>, json: &Value) -> PlacedFeature {
    PlacedFeature {
        name,
        feature: configured_ref(&json["feature"]),
        modifiers: json["placement"].as_array().map(|a| a.iter().map(Modifier::parse).collect()).unwrap_or_default(),
    }
}

/// A configured feature reference: a name or an inline `{type, config}`.
pub fn configured_ref(v: &Value) -> Arc<ConfiguredFeature> {
    match v {
        Value::String(s) => configured(s).unwrap_or_else(|| panic!("unknown configured feature {s}")),
        _ => Arc::new(compile_configured(v)),
    }
}

/// A placed feature reference: a name or an inline `{feature, placement}`.
pub fn placed_ref(v: &Value) -> Arc<PlacedFeature> {
    match v {
        Value::String(s) => placed(s).unwrap_or_else(|| panic!("unknown placed feature {s}")),
        _ => Arc::new(compile_placed(Arc::from("<inline>"), v)),
    }
}
