//! Root placer of the mangrove tree (`MangroveRootPlacer`), simplified: a root column from the
//! ground up to the trunk and four arms that spread outwards and then down to the floor.

use std::sync::Arc;

use serde_json::Value;

use super::TreeCtx;
use crate::worldgen::features::{
    core::{BlockPos, Direction},
    data::{self, StateSet, with_prop},
    provider::{IntProvider, StateProvider},
    rng::JavaRandom,
};

pub struct RootPlacer {
    trunk_offset: IntProvider,
    root_provider: StateProvider,
    muddy_provider: StateProvider,
    muddy_in: Arc<StateSet>,
    can_grow: Arc<StateSet>,
    above_chance: f32,
    above_provider: StateProvider,
    max_length: i32,
    max_width: i32,
    skew: f32,
}

impl RootPlacer {
    pub fn parse(v: &Value) -> Option<RootPlacer> {
        let m = &v["mangrove_root_placement"];
        Some(RootPlacer {
            trunk_offset: IntProvider::parse(&v["trunk_offset_y"]),
            root_provider: StateProvider::parse(&v["root_provider"]),
            muddy_provider: StateProvider::parse(&m["muddy_roots_provider"]),
            muddy_in: Arc::new(StateSet::from_json(&m["muddy_roots_in"])),
            can_grow: Arc::new(StateSet::from_json(&m["can_grow_through"])),
            above_chance: v["above_root_placement"]["above_root_placement_chance"].as_f64().unwrap_or(0.0) as f32,
            above_provider: StateProvider::parse(&v["above_root_placement"]["above_root_provider"]),
            max_length: m["max_root_length"].as_i64().unwrap_or(15) as i32,
            max_width: m["max_root_width"].as_i64().unwrap_or(8) as i32,
            skew: m["random_skew_chance"].as_f64().unwrap_or(0.0) as f32,
        })
    }

    pub fn trunk_origin(&self, origin: BlockPos, rng: &mut JavaRandom) -> BlockPos {
        origin.above_n(self.trunk_offset.sample(rng))
    }

    fn can_place_root(&self, t: &TreeCtx, p: BlockPos) -> bool {
        if !t.ctx.region.in_region(p) {
            return false;
        }
        let s = t.ctx.get(p);
        t.valid_tree_pos(p) || self.can_grow.contains(s) || data::is_block(s, "water")
    }

    pub fn place_roots(&self, t: &mut TreeCtx, rng: &mut JavaRandom, origin: BlockPos, trunk_origin: BlockPos) -> bool {
        let mut list: Vec<BlockPos> = Vec::new();
        let mut m = origin;
        while m.y < trunk_origin.y {
            if !self.can_place_root(t, m) {
                return false;
            }
            m = m.above();
        }
        list.push(trunk_origin.below());
        for d in Direction::HORIZONTAL {
            let mut p = trunk_origin.relative(d);
            if !self.can_place_root(t, p) {
                return false;
            }
            list.push(p);
            let len = rng.next_int_bound((self.max_length / 3).max(1)) + 1;
            let mut dir = d;
            for step in 0..len.min(self.max_width) {
                if step > 0 && rng.next_float() < self.skew {
                    dir = if rng.next_boolean() { dir.clockwise() } else { dir.counter_clockwise() };
                }
                let n = p.relative(dir);
                if !self.can_place_root(t, n) {
                    break;
                }
                p = n;
                list.push(p);
            }
            // Down to the floor.
            let mut down = p;
            for _ in 0..self.max_length {
                let below = down.below();
                if !self.can_place_root(t, below) {
                    break;
                }
                down = below;
                list.push(down);
            }
        }
        for p in list {
            self.place_root(t, rng, p);
        }
        true
    }

    fn place_root(&self, t: &mut TreeCtx, rng: &mut JavaRandom, p: BlockPos) {
        if !self.can_place_root(t, p) {
            return;
        }
        let cur = t.ctx.get(p);
        let mut s = if self.muddy_in.contains(cur) {
            self.muddy_provider.get(&*t.ctx, rng, p)
        } else {
            self.root_provider.get(&*t.ctx, rng, p)
        };
        if data::prop_value(s, "waterlogged").is_some() {
            s = with_prop(s, "waterlogged", if data::is_block(cur, "water") { "true" } else { "false" });
        }
        t.ctx.set(p, s);
        t.roots.push(p);
        let above = p.above();
        if rng.next_float() < self.above_chance && t.air(above) {
            let s = self.above_provider.get(&*t.ctx, rng, above);
            t.set_deco(above, s);
        }
    }
}

