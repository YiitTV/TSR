//! `vegetation_patch` / `waterlogged_vegetation_patch` (moss and clay pools of lush caves).

use std::sync::Arc;

use serde_json::Value;

use crate::worldgen::features::{
    core::{BlockPos, Direction},
    data::{self, StateSet},
    feature::{Feature, PlacedFeature, placed_ref},
    provider::{IntProvider, StateProvider},
    region::FeatureContext,
    rng::JavaRandom,
};

pub struct VegetationPatch {
    replaceable: StateSet,
    ground: StateProvider,
    depth: IntProvider,
    extra_bottom: f32,
    extra_edge: f32,
    vegetation: Arc<PlacedFeature>,
    vegetation_chance: f32,
    floor: bool,
    range: i32,
    radius: IntProvider,
    waterlogged: bool,
}

impl VegetationPatch {
    pub fn create(c: &Value) -> Option<Box<dyn Feature>> {
        Self::build(c, false)
    }

    pub fn create_waterlogged(c: &Value) -> Option<Box<dyn Feature>> {
        Self::build(c, true)
    }

    fn build(c: &Value, waterlogged: bool) -> Option<Box<dyn Feature>> {
        Some(Box::new(VegetationPatch {
            replaceable: StateSet::from_json(&c["replaceable"]),
            ground: StateProvider::parse(&c["ground_state"]),
            depth: IntProvider::parse(&c["depth"]),
            extra_bottom: c["extra_bottom_block_chance"].as_f64()? as f32,
            extra_edge: c["extra_edge_column_chance"].as_f64()? as f32,
            vegetation: placed_ref(&c["vegetation_feature"]),
            vegetation_chance: c["vegetation_chance"].as_f64()? as f32,
            floor: c["surface"].as_str()? == "floor",
            range: c["vertical_range"].as_i64()? as i32,
            radius: IntProvider::parse(&c["xz_radius"]),
            waterlogged,
        }))
    }

    fn place_ground(&self, ctx: &mut FeatureContext, rng: &mut JavaRandom, start: BlockPos, depth: i32, dir: Direction) -> bool {
        let mut pos = start;
        let mut i = 0;
        while i < depth {
            let s = self.ground.get(ctx, rng, pos);
            let cur = ctx.get(pos);
            if data::name_of(s) != data::name_of(cur) {
                if !self.replaceable.contains(cur) {
                    return i != 0;
                }
                ctx.set(pos, s);
                pos = pos.relative(dir);
            }
            i += 1;
        }
        true
    }
}

impl Feature for VegetationPatch {
    fn place(&self, ctx: &mut FeatureContext, rng: &mut JavaRandom, origin: BlockPos) -> bool {
        let xr = self.radius.sample(rng) + 1;
        let zr = self.radius.sample(rng) + 1;
        let dir = if self.floor { Direction::Down } else { Direction::Up };
        let opp = dir.opposite();
        let mut set: Vec<BlockPos> = Vec::new();
        for i in -xr..=xr {
            let e1 = i == -xr || i == xr;
            for j in -zr..=zr {
                let e2 = j == -zr || j == zr;
                let edge = e1 || e2;
                let corner = e1 && e2;
                let edge_only = edge && !corner;
                if corner || (edge_only && !(self.extra_edge != 0.0 && rng.next_float() <= self.extra_edge)) {
                    continue;
                }
                let mut pos = origin.offset(i, 0, j);
                let mut k = 0;
                while ctx.region.in_region(pos) && data::is_air(ctx.get(pos)) && k < self.range {
                    pos = pos.relative(dir);
                    k += 1;
                }
                let mut i1 = 0;
                while ctx.region.in_region(pos) && !data::is_air(ctx.get(pos)) && i1 < self.range {
                    pos = pos.relative(opp);
                    i1 += 1;
                }
                let ground = pos.relative(dir);
                if ctx.region.in_region(pos)
                    && ctx.region.in_region(ground)
                    && ctx.is_air(pos)
                    && data::is_full_block(ctx.get(ground))
                {
                    let l = self.depth.sample(rng)
                        + if self.extra_bottom > 0.0 && rng.next_float() < self.extra_bottom { 1 } else { 0 };
                    if self.place_ground(ctx, rng, ground, l, dir) {
                        set.push(ground);
                    }
                }
            }
        }
        if self.waterlogged {
            let exposed = |ctx: &FeatureContext, p: BlockPos| {
                [Direction::North, Direction::East, Direction::South, Direction::West, Direction::Down]
                    .iter()
                    .any(|d| !data::is_full_block(ctx.get(p.relative(*d))))
            };
            let inner: Vec<BlockPos> = set.iter().copied().filter(|p| !exposed(ctx, *p)).collect();
            for p in &inner {
                ctx.set(*p, data::default_state("water"));
            }
            set = inner;
        }
        for p in &set {
            if self.vegetation_chance > 0.0 && rng.next_float() < self.vegetation_chance {
                self.vegetation.place(ctx, rng, p.relative(opp));
            }
        }
        !set.is_empty()
    }
}
