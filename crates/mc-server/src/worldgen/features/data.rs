//! Bundled vanilla worldgen data (`data/features.json`, produced by `tools/gen_features_data.py`):
//! placed / configured features, carvers, per-biome feature lists, block tags, plus the block
//! state tables (flags, tag sets, name parsing) used by the feature framework.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock},
};

use serde_json::Value;

use crate::blocks;

const DATA: &str = include_str!("../data/features.json");

pub struct BiomeData {
    pub name: String,
    /// The 11 decoration steps, each a list of placed feature names (no `minecraft:` prefix).
    pub features: Vec<Vec<String>>,
    pub carvers: Vec<String>,
    pub temperature: f32,
    pub frozen_modifier: bool,
    /// Every placed feature name of every step (for the `biome` placement filter).
    pub all_features: std::collections::HashSet<String>,
}

pub struct Library {
    pub raw: Value,
    pub biomes: Vec<BiomeData>,
    biome_index: HashMap<String, usize>,
    tags: Mutex<HashMap<String, Arc<StateSet>>>,
}

pub fn strip(name: &str) -> &str {
    name.strip_prefix("minecraft:").unwrap_or(name)
}

pub fn lib() -> &'static Library {
    static L: OnceLock<Library> = OnceLock::new();
    L.get_or_init(|| {
        let raw: Value = serde_json::from_str(DATA).expect("features.json");
        let mut names: Vec<&String> = raw["biomes"].as_object().unwrap().keys().collect();
        names.sort();
        let mut biomes = Vec::new();
        let mut biome_index = HashMap::new();
        for n in names {
            let b = &raw["biomes"][n.as_str()];
            let strs = |v: &Value| -> Vec<String> {
                v.as_array().unwrap().iter().map(|s| s.as_str().unwrap().to_owned()).collect()
            };
            biome_index.insert(n.clone(), biomes.len());
            let features: Vec<Vec<String>> = b["features"].as_array().unwrap().iter().map(strs).collect();
            biomes.push(BiomeData {
                name: n.clone(),
                all_features: features.iter().flatten().cloned().collect(),
                features,
                carvers: strs(&b["carvers"]),
                temperature: b["temperature"].as_f64().unwrap() as f32,
                frozen_modifier: b["temperature_modifier"] == "frozen",
            });
        }
        Library { raw, biomes, biome_index, tags: Mutex::new(HashMap::new()) }
    })
}

impl Library {
    pub fn biome(&self, name: &str) -> Option<usize> {
        self.biome_index.get(strip(name)).copied()
    }

    pub fn placed_json(&self, name: &str) -> Option<&Value> {
        self.raw["placed"].get(strip(name))
    }

    pub fn configured_json(&self, name: &str) -> Option<&Value> {
        self.raw["configured"].get(strip(name))
    }

    pub fn carver_json(&self, name: &str) -> Option<&Value> {
        self.raw["carvers"].get(strip(name))
    }

    /// Block tag (`#minecraft:foo` or `foo`) as a set of block states.
    pub fn tag(&self, name: &str) -> Arc<StateSet> {
        let name = strip(name.strip_prefix('#').unwrap_or(name));
        let name = strip(name).to_owned();
        if let Some(t) = self.tags.lock().unwrap_or_else(|e| e.into_inner()).get(&name) {
            return t.clone();
        }
        let mut set = StateSet::default();
        if let Some(list) = self.raw["block_tags"].get(name.as_str()).and_then(Value::as_array) {
            for n in list {
                set.add_block(n.as_str().unwrap());
            }
        }
        let set = Arc::new(set);
        self.tags.lock().unwrap_or_else(|e| e.into_inner()).insert(name, set.clone());
        set
    }
}

/// Bitset over block state ids.
#[derive(Default, Debug, Clone)]
pub struct StateSet {
    words: Vec<u64>,
}

impl StateSet {
    pub fn add_state(&mut self, s: u32) {
        let w = (s / 64) as usize;
        if self.words.len() <= w {
            self.words.resize(w + 1, 0);
        }
        self.words[w] |= 1 << (s % 64);
    }

    /// Adds every state of block `name` (no-op for unknown names).
    pub fn add_block(&mut self, name: &str) {
        if let Some(b) = block_def(name) {
            for s in b.min_state..=b.max_state {
                self.add_state(s);
            }
        }
    }

    pub fn contains(&self, s: u32) -> bool {
        self.words.get((s / 64) as usize).is_some_and(|w| w & (1 << (s % 64)) != 0)
    }

    /// Set from a JSON block reference: a name, `#tag`, or a list of names / `#tag`s.
    pub fn from_json(v: &Value) -> StateSet {
        let mut set = StateSet::default();
        let mut add = |s: &str| {
            if s.starts_with('#') {
                for (i, w) in lib().tag(s).words.iter().enumerate() {
                    if set.words.len() <= i {
                        set.words.resize(i + 1, 0);
                    }
                    set.words[i] |= w;
                }
            } else {
                set.add_block(s);
            }
        };
        match v {
            Value::String(s) => add(s),
            Value::Array(a) => a.iter().filter_map(Value::as_str).for_each(&mut add),
            _ => {}
        }
        set
    }
}

pub fn block_def(name: &str) -> Option<&'static blocks::BlockDef> {
    static MAP: OnceLock<HashMap<&'static str, &'static blocks::BlockDef>> = OnceLock::new();
    MAP.get_or_init(|| blocks::BLOCKS.iter().map(|b| (b.name, b)).collect()).get(strip(name)).copied()
}

/// Parses `{"Name": "minecraft:x", "Properties": {...}}` (or a bare name string) into a state id.
pub fn parse_state(v: &Value) -> u32 {
    let (name, props) = match v {
        Value::String(s) => (s.as_str(), None),
        _ => (v["Name"].as_str().unwrap_or("minecraft:air"), v.get("Properties").and_then(Value::as_object)),
    };
    let def = block_def(name).unwrap_or_else(|| panic!("unknown block {name}"));
    match props {
        Some(p) if !p.is_empty() => {
            let pairs: Vec<(&str, &str)> = p.iter().map(|(k, v)| (k.as_str(), v.as_str().unwrap_or(""))).collect();
            def.state_with(&pairs)
        }
        _ => def.default_state,
    }
}

// ------------------------------------------------------------------------ state flags

pub const F_AIR: u16 = 1;
pub const F_WATER: u16 = 2;
pub const F_LAVA: u16 = 4;
pub const F_WATERLOGGED: u16 = 8;
/// Blocks motion / `isSolid()` (non fluid, non plant).
pub const F_SOLID: u16 = 16;
pub const F_LEAVES: u16 = 32;
pub const F_REPLACEABLE: u16 = 64;
/// Collision box is a full cube (approximation for `isFaceSturdy` / `isCollisionShapeFullBlock`).
pub const F_FULL: u16 = 128;
pub const F_LOG: u16 = 256;

fn flags_table() -> &'static Vec<u16> {
    static T: OnceLock<Vec<u16>> = OnceLock::new();
    T.get_or_init(|| {
        let max = blocks::BLOCKS.iter().map(|b| b.max_state).max().unwrap_or(0) as usize;
        let mut t = vec![0_u16; max + 1];
        for b in blocks::BLOCKS {
            let mut f = 0_u16;
            let n = b.name;
            if matches!(n, "air" | "cave_air" | "void_air") {
                f |= F_AIR;
            }
            if n == "water" {
                f |= F_WATER;
            }
            if n == "lava" {
                f |= F_LAVA;
            }
            if n.ends_with("_leaves") {
                f |= F_LEAVES;
            }
            if n.ends_with("_log") || n.ends_with("_wood") || n.ends_with("_stem") || n.ends_with("_hyphae") {
                f |= F_LOG;
            }
            if b.replaceable {
                f |= F_REPLACEABLE;
            }
            let fluid = n == "water" || n == "lava" || n == "bubble_column";
            if b.solid && !fluid && f & F_AIR == 0 {
                f |= F_SOLID;
                let partial = n.ends_with("_slab")
                    || n.ends_with("_stairs")
                    || n.ends_with("_wall")
                    || n.ends_with("_fence")
                    || n.ends_with("_fence_gate")
                    || n.ends_with("_door")
                    || n.ends_with("_trapdoor")
                    || n.ends_with("_pane")
                    || n.ends_with("_bed")
                    || n.ends_with("_button")
                    || n.ends_with("_sign")
                    || n.ends_with("_banner")
                    || n.ends_with("_head")
                    || n.ends_with("_skull")
                    || n.ends_with("_carpet")
                    || n.ends_with("_pressure_plate")
                    || n.ends_with("_candle")
                    || n.ends_with("_bars")
                    || n.ends_with("_chain")
                    || n.ends_with("_rod")
                    || n.contains("pointed_dripstone")
                    || n.contains("amethyst_bud")
                    || n.contains("amethyst_cluster")
                    || n.contains("coral_fan")
                    || matches!(
                        n,
                        "snow" | "chest" | "ender_chest" | "trapped_chest" | "torch" | "wall_torch" | "ladder"
                            | "lantern" | "soul_lantern" | "campfire" | "soul_campfire" | "cactus" | "farmland"
                            | "dirt_path" | "anvil" | "hopper" | "cauldron" | "brewing_stand" | "composter"
                            | "end_portal_frame" | "enchanting_table" | "bell" | "lectern" | "grindstone"
                            | "stonecutter" | "daylight_detector" | "repeater" | "comparator" | "scaffold"
                            | "turtle_egg" | "sea_pickle" | "lightning_rod" | "conduit" | "sculk_sensor"
                            | "calibrated_sculk_sensor" | "sculk_shrieker" | "sculk_catalyst" | "spawner"
                            | "vine" | "glow_lichen" | "sculk_vein"
                    );
                if !partial {
                    f |= F_FULL;
                }
            }
            let waterlogged = b.props.iter().any(|p| p.name == "waterlogged");
            for s in b.min_state..=b.max_state {
                let mut sf = f;
                if waterlogged && b.prop_value(s, "waterlogged") == Some("true") {
                    sf |= F_WATERLOGGED;
                }
                t[s as usize] = sf;
            }
        }
        t
    })
}

pub fn flags(state: u32) -> u16 {
    flags_table().get(state as usize).copied().unwrap_or(F_SOLID | F_FULL)
}

pub fn is_air(state: u32) -> bool {
    flags(state) & F_AIR != 0
}

pub fn is_water_block(state: u32) -> bool {
    flags(state) & F_WATER != 0
}

pub fn is_lava_block(state: u32) -> bool {
    flags(state) & F_LAVA != 0
}

/// `BlockState.liquid()`.
pub fn is_liquid(state: u32) -> bool {
    flags(state) & (F_WATER | F_LAVA) != 0
}

/// Fluid state is water (water block or waterlogged).
pub fn has_water(state: u32) -> bool {
    flags(state) & (F_WATER | F_WATERLOGGED) != 0
}

pub fn is_solid(state: u32) -> bool {
    flags(state) & F_SOLID != 0
}

pub fn is_full_block(state: u32) -> bool {
    flags(state) & F_FULL != 0
}

pub fn is_leaves(state: u32) -> bool {
    flags(state) & F_LEAVES != 0
}

pub fn is_replaceable(state: u32) -> bool {
    flags(state) & F_REPLACEABLE != 0
}

pub fn name_of(state: u32) -> &'static str {
    blocks::by_state(state).map_or("air", |b| b.name)
}

pub fn is_block(state: u32, name: &str) -> bool {
    blocks::by_state(state).is_some_and(|b| b.name == name)
}

/// State with one property replaced (unchanged when the block lacks it).
pub fn with_prop(state: u32, prop: &str, value: &str) -> u32 {
    match blocks::by_state(state) {
        Some(b) => b.with_prop(state, prop, value),
        None => state,
    }
}

pub fn prop_value(state: u32, prop: &str) -> Option<&'static str> {
    blocks::by_state(state).and_then(|b| b.prop_value(state, prop))
}

/// Default state of a block by name (panics on unknown names, like the rest of worldgen).
pub fn default_state(name: &str) -> u32 {
    block_def(name).unwrap_or_else(|| panic!("unknown block {name}")).default_state
}
