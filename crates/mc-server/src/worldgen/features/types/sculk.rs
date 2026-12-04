//! `multiface_growth` (glow lichen, sculk veins), `sculk_patch` (simplified spreader).

use std::sync::Arc;

use serde_json::Value;

use crate::worldgen::features::{
    core::{BlockPos, Direction},
    data::{self, StateSet, lib},
    feature::Feature,
    provider::IntProvider,
    region::FeatureContext,
    rng::JavaRandom,
};

pub struct MultifaceGrowth {
    block: u32,
    place_on: Arc<StateSet>,
    dirs: Vec<Direction>,
    spread_chance: f32,
    range: i32,
}

impl MultifaceGrowth {
    pub fn create(c: &Value) -> Option<Box<dyn Feature>> {
        let mut dirs = Vec::new();
        if c["can_place_on_ceiling"].as_bool().unwrap_or(false) {
            dirs.push(Direction::Up);
        }
        if c["can_place_on_floor"].as_bool().unwrap_or(false) {
            dirs.push(Direction::Down);
        }
        if c["can_place_on_wall"].as_bool().unwrap_or(false) {
            dirs.extend(Direction::HORIZONTAL);
        }
        Some(Box::new(MultifaceGrowth {
            block: data::default_state(data::strip(c["block"].as_str()?)),
            place_on: Arc::new(StateSet::from_json(&c["can_be_placed_on"])),
            dirs,
            spread_chance: c["chance_of_spreading"].as_f64().unwrap_or(0.5) as f32,
            range: c["search_range"].as_i64().unwrap_or(10) as i32,
        }))
    }

    fn is_air_or_water(s: u32) -> bool {
        data::is_air(s) || data::is_water_block(s)
    }

    /// `Util.shuffledCopy`.
    fn shuffled(list: &[Direction], rng: &mut JavaRandom) -> Vec<Direction> {
        let mut v = list.to_vec();
        let mut i = v.len();
        while i > 1 {
            let j = rng.next_int_bound(i as i32) as usize;
            v.swap(i - 1, j);
            i -= 1;
        }
        v
    }

    /// Adds face `d` at `pos` (merging into an existing block of the same kind).
    fn state_with_face(&self, current: u32, d: Direction) -> Option<u32> {
        let base = if data::flags(current) & data::F_AIR != 0 || data::is_water_block(current) {
            let s = self.block;
            if data::is_water_block(current) { data::with_prop(s, "waterlogged", "true") } else { s }
        } else if data::name_of(current) == data::name_of(self.block) {
            current
        } else {
            return None;
        };
        if data::prop_value(base, d.name()) == Some("true") {
            return None;
        }
        Some(data::with_prop(base, d.name(), "true"))
    }

    fn place_growth(
        &self,
        ctx: &mut FeatureContext,
        pos: BlockPos,
        dirs: &[Direction],
        rng: &mut JavaRandom,
    ) -> bool {
        if !ctx.region.in_region(pos) {
            return false;
        }
        let cur = ctx.get(pos);
        for d in dirs {
            let n = pos.relative(*d);
            if ctx.region.in_region(n) && self.place_on.contains(ctx.get(n)) {
                let Some(ns) = self.state_with_face(cur, *d) else { return false };
                ctx.set(pos, ns);
                if rng.next_float() < self.spread_chance {
                    self.spread(ctx, pos, *d, rng);
                }
                return true;
            }
        }
        false
    }

    /// Simplified `MultifaceSpreader.spreadFromFaceTowardRandomDirection`.
    fn spread(&self, ctx: &mut FeatureContext, pos: BlockPos, face: Direction, rng: &mut JavaRandom) {
        for d in Self::shuffled(&Direction::ALL, rng) {
            if d == face.opposite() || d == face {
                continue;
            }
            // Same position, another face.
            let cur = ctx.get(pos);
            if self.place_on.contains(ctx.get(pos.relative(d))) {
                if let Some(ns) = self.state_with_face(cur, d) {
                    ctx.set(pos, ns);
                    return;
                }
            }
            // Same plane.
            let p2 = pos.relative(d);
            if ctx.region.in_region(p2) && Self::is_air_or_water(ctx.get(p2)) {
                if self.place_on.contains(ctx.get(p2.relative(face))) {
                    if let Some(ns) = self.state_with_face(ctx.get(p2), face) {
                        ctx.set(p2, ns);
                        return;
                    }
                }
                // Wrap around the corner.
                let p3 = p2.relative(face);
                if ctx.region.in_region(p3) && Self::is_air_or_water(ctx.get(p3)) {
                    if let Some(ns) = self.state_with_face(ctx.get(p3), d.opposite()) {
                        if self.place_on.contains(ctx.get(p3.relative(d.opposite()))) {
                            ctx.set(p3, ns);
                            return;
                        }
                    }
                }
            }
        }
    }
}

impl Feature for MultifaceGrowth {
    fn place(&self, ctx: &mut FeatureContext, rng: &mut JavaRandom, origin: BlockPos) -> bool {
        if !ctx.region.in_region(origin) || !Self::is_air_or_water(ctx.get(origin)) {
            return false;
        }
        let dirs = Self::shuffled(&self.dirs, rng);
        if self.place_growth(ctx, origin, &dirs, rng) {
            return true;
        }
        for d in &dirs {
            let mut pos = origin;
            let others: Vec<Direction> = self.dirs.iter().copied().filter(|x| *x != d.opposite()).collect();
            let list1 = Self::shuffled(&others, rng);
            for _ in 0..self.range {
                pos = pos.relative(*d);
                if !ctx.region.in_region(pos) {
                    break;
                }
                let s = ctx.get(pos);
                if !Self::is_air_or_water(s) && data::name_of(s) != data::name_of(self.block) {
                    break;
                }
                if self.place_growth(ctx, pos, &list1, rng) {
                    return true;
                }
            }
        }
        false
    }
}

// ----------------------------------------------------------------------- sculk patch

pub struct SculkPatch {
    charge_count: i32,
    amount: i32,
    attempts: i32,
    rounds: i32,
    extra_rare: IntProvider,
    catalyst_chance: f32,
}

impl SculkPatch {
    pub fn create(c: &Value) -> Option<Box<dyn Feature>> {
        Some(Box::new(SculkPatch {
            charge_count: c["charge_count"].as_i64()? as i32,
            amount: c["amount_per_charge"].as_i64()? as i32,
            attempts: c["spread_attempts"].as_i64()? as i32,
            rounds: (c["spread_rounds"].as_i64()? + c["growth_rounds"].as_i64()?) as i32,
            extra_rare: IntProvider::parse(&c["extra_rare_growths"]),
            catalyst_chance: c["catalyst_chance"].as_f64()? as f32,
        }))
    }
}

impl Feature for SculkPatch {
    fn place(&self, ctx: &mut FeatureContext, rng: &mut JavaRandom, origin: BlockPos) -> bool {
        if !ctx.region.in_region(origin) {
            return false;
        }
        let here = ctx.get(origin);
        let is_sculk = |s: u32| data::name_of(s).starts_with("sculk");
        let adjacent_full = Direction::ALL.iter().any(|d| data::is_full_block(ctx.get(origin.relative(*d))));
        let ok = is_sculk(here) || (data::is_air(here) || (data::is_water_block(here))) && adjacent_full;
        if !ok {
            return false;
        }
        let replaceable = lib().tag("sculk_replaceable_world_gen");
        let sculk = data::default_state("sculk");
        let vein = data::default_state("sculk_vein");
        for _ in 0..self.rounds.max(1) {
            let mut cursors: Vec<(BlockPos, i32)> = (0..self.charge_count).map(|_| (origin, self.amount)).collect();
            for _ in 0..self.attempts {
                for (pos, charge) in cursors.iter_mut() {
                    if *charge <= 0 {
                        continue;
                    }
                    let np = pos.offset(
                        rng.next_int_bound(3) - 1,
                        rng.next_int_bound(3) - 1,
                        rng.next_int_bound(3) - 1,
                    );
                    if !ctx.region.in_region(np) {
                        continue;
                    }
                    let s = ctx.get(np);
                    if replaceable.contains(s) {
                        let exposed = Direction::ALL.iter().any(|d| data::is_air(ctx.get(np.relative(*d))));
                        if exposed {
                            ctx.set(np, sculk);
                            *charge -= 1;
                            *pos = np;
                            // Veins on exposed neighbouring air faces.
                            for d in Direction::ALL {
                                let q = np.relative(d);
                                if ctx.region.in_region(q) && ctx.is_air(q) && rng.next_float() < 0.35 {
                                    let v = data::with_prop(vein, d.opposite().name(), "true");
                                    ctx.set(q, v);
                                }
                            }
                        } else {
                            *pos = np;
                        }
                    } else if is_sculk(s) || data::is_air(s) {
                        *pos = np;
                    }
                }
            }
        }
        let below = origin.below();
        if rng.next_float() <= self.catalyst_chance && data::is_full_block(ctx.get(below)) {
            ctx.set(origin, data::default_state("sculk_catalyst"));
        }
        let n = self.extra_rare.sample(rng);
        for _ in 0..n {
            let p = origin.offset(rng.next_int_bound(5) - 2, 0, rng.next_int_bound(5) - 2);
            if ctx.is_air(p) && data::is_full_block(ctx.get(p.below())) {
                ctx.set(p, data::with_prop(data::default_state("sculk_shrieker"), "can_summon", "true"));
            }
        }
        true
    }
}
