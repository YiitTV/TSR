//! Composite and simple block features: selectors, `random_patch` / `flower`, `simple_block`,
//! `block_column`.

use std::sync::Arc;

use serde_json::Value;

use crate::worldgen::features::{
    core::{BlockPos, Direction},
    data,
    feature::{Feature, PlacedFeature, placed_ref},
    predicate::{Predicate, would_survive},
    provider::{IntProvider, StateProvider},
    region::FeatureContext,
    rng::JavaRandom,
};

pub struct RandomSelector {
    features: Vec<(f32, Arc<PlacedFeature>)>,
    default: Arc<PlacedFeature>,
}

impl RandomSelector {
    pub fn create(c: &Value) -> Option<Box<dyn Feature>> {
        Some(Box::new(RandomSelector {
            features: c["features"]
                .as_array()?
                .iter()
                .map(|e| (e["chance"].as_f64().unwrap_or(0.0) as f32, placed_ref(&e["feature"])))
                .collect(),
            default: placed_ref(&c["default"]),
        }))
    }
}

impl Feature for RandomSelector {
    fn place(&self, ctx: &mut FeatureContext, rng: &mut JavaRandom, origin: BlockPos) -> bool {
        for (chance, f) in &self.features {
            if rng.next_float() < *chance {
                return f.place(ctx, rng, origin);
            }
        }
        self.default.place(ctx, rng, origin)
    }
}

pub struct SimpleRandomSelector(Vec<Arc<PlacedFeature>>);

impl SimpleRandomSelector {
    pub fn create(c: &Value) -> Option<Box<dyn Feature>> {
        Some(Box::new(SimpleRandomSelector(c["features"].as_array()?.iter().map(placed_ref).collect())))
    }
}

impl Feature for SimpleRandomSelector {
    fn place(&self, ctx: &mut FeatureContext, rng: &mut JavaRandom, origin: BlockPos) -> bool {
        if self.0.is_empty() {
            return false;
        }
        let i = rng.next_int_bound(self.0.len() as i32) as usize;
        self.0[i].place(ctx, rng, origin)
    }
}

pub struct RandomBooleanSelector {
    yes: Arc<PlacedFeature>,
    no: Arc<PlacedFeature>,
}

impl RandomBooleanSelector {
    pub fn create(c: &Value) -> Option<Box<dyn Feature>> {
        Some(Box::new(RandomBooleanSelector { yes: placed_ref(&c["feature_true"]), no: placed_ref(&c["feature_false"]) }))
    }
}

impl Feature for RandomBooleanSelector {
    fn place(&self, ctx: &mut FeatureContext, rng: &mut JavaRandom, origin: BlockPos) -> bool {
        if rng.next_boolean() { self.yes.place(ctx, rng, origin) } else { self.no.place(ctx, rng, origin) }
    }
}

pub struct RandomPatch {
    tries: i32,
    xz: i32,
    y: i32,
    feature: Arc<PlacedFeature>,
}

impl RandomPatch {
    pub fn create(c: &Value) -> Option<Box<dyn Feature>> {
        Some(Box::new(RandomPatch {
            tries: c["tries"].as_i64().unwrap_or(128) as i32,
            xz: c["xz_spread"].as_i64().unwrap_or(7) as i32,
            y: c["y_spread"].as_i64().unwrap_or(3) as i32,
            feature: placed_ref(&c["feature"]),
        }))
    }
}

impl Feature for RandomPatch {
    fn place(&self, ctx: &mut FeatureContext, rng: &mut JavaRandom, origin: BlockPos) -> bool {
        let mut n = 0;
        let (j, k) = (self.xz + 1, self.y + 1);
        for _ in 0..self.tries {
            let dx = rng.next_int_bound(j) - rng.next_int_bound(j);
            let dy = rng.next_int_bound(k) - rng.next_int_bound(k);
            let dz = rng.next_int_bound(j) - rng.next_int_bound(j);
            if self.feature.place(ctx, rng, origin.offset(dx, dy, dz)) {
                n += 1;
            }
        }
        n > 0
    }
}

pub struct SimpleBlock {
    provider: StateProvider,
}

impl SimpleBlock {
    pub fn create(c: &Value) -> Option<Box<dyn Feature>> {
        Some(Box::new(SimpleBlock { provider: StateProvider::parse(&c["to_place"]) }))
    }
}

/// Double plants (two block tall `half=lower/upper` plants).
fn is_double_plant(state: u32) -> bool {
    data::prop_value(state, "half") == Some("lower")
        && matches!(
            data::name_of(state),
            "tall_grass" | "large_fern" | "sunflower" | "lilac" | "rose_bush" | "peony" | "tall_seagrass"
                | "pitcher_plant" | "tall_dry_grass"
        )
}

impl Feature for SimpleBlock {
    fn place(&self, ctx: &mut FeatureContext, rng: &mut JavaRandom, origin: BlockPos) -> bool {
        if !ctx.region.in_region(origin) {
            return false;
        }
        let s = self.provider.get(ctx, rng, origin);
        if !would_survive(ctx, origin, s) {
            return false;
        }
        if is_double_plant(s) {
            if !ctx.is_air(origin.above()) {
                return false;
            }
            ctx.set(origin, s);
            ctx.set(origin.above(), data::with_prop(s, "half", "upper"));
        } else {
            ctx.set(origin, s);
        }
        true
    }
}

pub struct BlockColumn {
    direction: Direction,
    allowed: Predicate,
    prioritize_tip: bool,
    layers: Vec<(IntProvider, StateProvider)>,
}

impl BlockColumn {
    pub fn create(c: &Value) -> Option<Box<dyn Feature>> {
        Some(Box::new(BlockColumn {
            direction: Direction::from_name(c["direction"].as_str().unwrap_or("up"))?,
            allowed: Predicate::parse(&c["allowed_placement"]),
            prioritize_tip: c["prioritize_tip"].as_bool().unwrap_or(false),
            layers: c["layers"]
                .as_array()?
                .iter()
                .map(|l| (IntProvider::parse(&l["height"]), StateProvider::parse(&l["provider"])))
                .collect(),
        }))
    }
}

impl Feature for BlockColumn {
    fn place(&self, ctx: &mut FeatureContext, rng: &mut JavaRandom, origin: BlockPos) -> bool {
        let n = self.layers.len();
        let mut heights: Vec<i32> = self.layers.iter().map(|l| l.0.sample(rng)).collect();
        let total: i32 = heights.iter().sum();
        if total == 0 {
            return false;
        }
        let mut p = origin.relative(self.direction);
        for l in 0..total {
            if !ctx.region.in_region(p) || !self.allowed.test(ctx, p) {
                // Keep `l` blocks: shrink layers (tip layers last when prioritising the tip).
                let mut remove = total - l;
                let order: Vec<usize> = if self.prioritize_tip { (0..n).collect() } else { (0..n).rev().collect() };
                for i in order {
                    let cut = heights[i].min(remove);
                    heights[i] -= cut;
                    remove -= cut;
                }
                break;
            }
            p = p.relative(self.direction);
        }
        let mut pos = origin;
        for (i, h) in heights.iter().enumerate() {
            for _ in 0..*h {
                if ctx.region.in_region(pos) {
                    let s = self.layers[i].1.get(ctx, rng, pos);
                    ctx.set(pos, s);
                }
                pos = pos.relative(self.direction);
            }
        }
        true
    }
}
