//! Tree decorators (`TreeDecorator`): beehive, cocoa, trunk vine, leave vine, alter ground,
//! attached to leaves / logs, place on ground. `pale_moss` and `creaking_heart` are ignored.

use serde_json::Value;

use std::sync::Arc;

use crate::worldgen::features::{
    core::{BlockPos, Direction},
    region::FeatureContext,
    data::{self, StateSet, default_state, lib, with_prop},
    provider::StateProvider,
    rng::JavaRandom,
};

/// What decorators need: the region, the dirt tag and the list of blocks they placed.
pub struct DecoCtx<'a, 'c> {
    pub ctx: &'a mut FeatureContext<'c>,
    pub dirt: Arc<StateSet>,
    pub deco: Vec<BlockPos>,
}

impl<'a, 'c> DecoCtx<'a, 'c> {
    pub fn new(ctx: &'a mut FeatureContext<'c>) -> Self {
        DecoCtx { ctx, dirt: lib().tag("dirt"), deco: Vec::new() }
    }

    pub fn air(&self, p: BlockPos) -> bool {
        self.ctx.is_air(p)
    }

    pub fn set_deco(&mut self, p: BlockPos, s: u32) {
        if self.ctx.set(p, s) {
            self.deco.push(p);
        }
    }
}

pub enum Deco {
    Beehive(f32),
    Cocoa(f32),
    TrunkVine,
    LeaveVine(f32),
    AlterGround(StateProvider),
    AttachedToLeaves {
        probability: f32,
        xz: i32,
        y: i32,
        empty: i32,
        provider: StateProvider,
        dirs: Vec<Direction>,
    },
    AttachedToLogs { probability: f32, provider: StateProvider, dirs: Vec<Direction> },
    PlaceOnGround { tries: i32, radius: i32, height: i32, provider: StateProvider },
}

fn dirs(v: &Value) -> Vec<Direction> {
    v.as_array()
        .map(|a| a.iter().filter_map(|d| d.as_str().and_then(Direction::from_name)).collect())
        .unwrap_or_default()
}

impl Deco {
    pub fn parse(v: &Value) -> Option<Deco> {
        let f = |k: &str| v[k].as_f64().unwrap_or(0.0) as f32;
        let i = |k: &str| v[k].as_i64().unwrap_or(0) as i32;
        let ty = v["type"].as_str()?.trim_start_matches("minecraft:");
        Some(match ty {
            "beehive" => Deco::Beehive(f("probability")),
            "cocoa" => Deco::Cocoa(f("probability")),
            "trunk_vine" => Deco::TrunkVine,
            "leave_vine" => Deco::LeaveVine(f("probability")),
            "alter_ground" => Deco::AlterGround(StateProvider::parse(&v["provider"])),
            "attached_to_leaves" => Deco::AttachedToLeaves {
                probability: f("probability"),
                xz: i("exclusion_radius_xz"),
                y: i("exclusion_radius_y"),
                empty: i("required_empty_blocks"),
                provider: StateProvider::parse(&v["block_provider"]),
                dirs: dirs(&v["directions"]),
            },
            "attached_to_logs" => Deco::AttachedToLogs {
                probability: f("probability"),
                provider: StateProvider::parse(&v["block_provider"]),
                dirs: dirs(&v["directions"]),
            },
            "place_on_ground" => Deco::PlaceOnGround {
                tries: i("tries").max(1),
                radius: i("radius").max(1),
                height: i("height").max(1),
                provider: StateProvider::parse(&v["block_state_provider"]),
            },
            _ => return None,
        })
    }

    /// `logs`, `leaves`, `roots` are sorted by ascending y.
    pub fn apply(&self, t: &mut DecoCtx, rng: &mut JavaRandom, logs: &[BlockPos], leaves: &[BlockPos], roots: &[BlockPos]) {
        match self {
            Deco::Beehive(p) => beehive(t, rng, *p, logs, leaves),
            Deco::Cocoa(p) => {
                if rng.next_float() >= *p || logs.is_empty() {
                    return;
                }
                let base = logs[0].y;
                for &l in logs.iter().filter(|l| l.y - base <= 2) {
                    for d in Direction::HORIZONTAL {
                        if rng.next_float() <= 0.25 {
                            let o = d.opposite();
                            let bp = l.relative(o);
                            if t.air(bp) {
                                let s = with_prop(default_state("cocoa"), "age", &rng.next_int_bound(3).to_string());
                                t.set_deco(bp, with_prop(s, "facing", d.name()));
                            }
                        }
                    }
                }
            }
            Deco::TrunkVine => {
                for &l in logs {
                    for (d, prop) in [
                        (Direction::West, "east"),
                        (Direction::East, "west"),
                        (Direction::North, "south"),
                        (Direction::South, "north"),
                    ] {
                        if rng.next_int_bound(3) > 0 {
                            let bp = l.relative(d);
                            if t.air(bp) {
                                t.set_deco(bp, with_prop(default_state("vine"), prop, "true"));
                            }
                        }
                    }
                }
            }
            Deco::LeaveVine(p) => {
                for &l in leaves {
                    for (d, prop) in [
                        (Direction::West, "east"),
                        (Direction::East, "west"),
                        (Direction::North, "south"),
                        (Direction::South, "north"),
                    ] {
                        if rng.next_float() < *p {
                            let bp = l.relative(d);
                            if t.air(bp) {
                                hanging_vine(t, bp, prop);
                            }
                        }
                    }
                }
            }
            Deco::AlterGround(provider) => alter_ground(t, rng, provider, logs, roots),
            Deco::AttachedToLeaves { probability, xz, y, empty, provider, dirs } => {
                let mut placed: Vec<BlockPos> = Vec::new();
                for &l in leaves {
                    for &d in dirs {
                        let bp = l.relative(d);
                        if rng.next_float() < *probability && (1..=*empty).all(|n| t.air(l.relative_n(d, n))) {
                            if placed.iter().any(|p| (p.x - bp.x).abs() <= *xz && (p.y - bp.y).abs() <= *y && (p.z - bp.z).abs() <= *xz)
                            {
                                continue;
                            }
                            placed.push(bp);
                            let s = provider.get(&*t.ctx, rng, bp);
                            t.set_deco(bp, s);
                        }
                    }
                }
            }
            Deco::AttachedToLogs { probability, provider, dirs } => {
                for &l in logs {
                    for &d in dirs {
                        if rng.next_float() < *probability {
                            let bp = l.relative(d);
                            if t.air(bp) {
                                let s = provider.get(&*t.ctx, rng, bp);
                                t.set_deco(bp, s);
                            }
                        }
                    }
                }
            }
            Deco::PlaceOnGround { tries, radius, height, provider } => {
                let Some(lowest) = logs.first().or(roots.first()).copied() else { return };
                for _ in 0..*tries {
                    let dx = rng.next_int_bound(*radius) - rng.next_int_bound(*radius);
                    let dy = rng.next_int_bound(*height) - rng.next_int_bound(*height);
                    let dz = rng.next_int_bound(*radius) - rng.next_int_bound(*radius);
                    let p = lowest.offset(dx, dy, dz);
                    if t.air(p.above()) && data::is_solid(t.ctx.get(p)) {
                        let s = provider.get(&*t.ctx, rng, p.above());
                        t.set_deco(p.above(), s);
                    }
                }
            }
        }
    }
}

fn hanging_vine(t: &mut DecoCtx, mut p: BlockPos, prop: &str) {
    let vine = with_prop(default_state("vine"), prop, "true");
    t.set_deco(p, vine);
    p = p.below();
    let mut i = 4;
    while t.air(p) && i > 0 {
        t.set_deco(p, vine);
        p = p.below();
        i -= 1;
    }
}

fn beehive(t: &mut DecoCtx, rng: &mut JavaRandom, p: f32, logs: &[BlockPos], leaves: &[BlockPos]) {
    if rng.next_float() >= p || logs.is_empty() {
        return;
    }
    let y = if !leaves.is_empty() {
        (leaves[0].y - 1).max(logs[0].y + 1)
    } else {
        (logs[0].y + 1 + rng.next_int_bound(3)).min(logs[logs.len() - 1].y)
    };
    let mut list: Vec<BlockPos> = logs
        .iter()
        .filter(|l| l.y == y)
        .flat_map(|l| [Direction::East, Direction::South, Direction::West].map(|d| l.relative(d)))
        .collect();
    let mut i = list.len();
    while i > 1 {
        let j = rng.next_int_bound(i as i32) as usize;
        list.swap(i - 1, j);
        i -= 1;
    }
    if let Some(&nest) = list.iter().find(|&&q| t.air(q) && t.air(q.relative(Direction::South))) {
        // The bees living in the nest are block entity data, which worldgen does not carry.
        t.set_deco(nest, with_prop(default_state("bee_nest"), "facing", "south"));
    }
}

fn alter_ground(t: &mut DecoCtx, rng: &mut JavaRandom, provider: &StateProvider, logs: &[BlockPos], roots: &[BlockPos]) {
    let mut list: Vec<BlockPos> = Vec::new();
    if roots.is_empty() {
        list.extend_from_slice(logs);
    } else if !logs.is_empty() && roots[0].y == logs[0].y {
        list.extend_from_slice(logs);
        list.extend_from_slice(roots);
    } else {
        list.extend_from_slice(roots);
    }
    let Some(first) = list.first() else { return };
    let y = first.y;
    for p in list.into_iter().filter(|p| p.y == y) {
        circle(t, rng, provider, p.offset(-1, 0, -1));
        circle(t, rng, provider, p.offset(2, 0, -1));
        circle(t, rng, provider, p.offset(-1, 0, 2));
        circle(t, rng, provider, p.offset(2, 0, 2));
        for _ in 0..5 {
            let k = rng.next_int_bound(64);
            let (l, i1) = (k % 8, k / 8);
            if l == 0 || l == 7 || i1 == 0 || i1 == 7 {
                circle(t, rng, provider, p.offset(-3 + l, 0, -3 + i1));
            }
        }
    }
}

fn circle(t: &mut DecoCtx, rng: &mut JavaRandom, provider: &StateProvider, pos: BlockPos) {
    for dx in -2..=2_i32 {
        for dz in -2..=2_i32 {
            if dx.abs() != 2 || dz.abs() != 2 {
                let p = pos.offset(dx, 0, dz);
                for i in (-3..=2).rev() {
                    let bp = p.above_n(i);
                    if t.dirt.contains(t.ctx.get(bp)) && t.ctx.region.in_region(bp) {
                        let s = provider.get(&*t.ctx, rng, p);
                        t.set_deco(bp, s);
                        break;
                    }
                    if !t.air(bp) && i < 0 {
                        break;
                    }
                }
            }
        }
    }
}

