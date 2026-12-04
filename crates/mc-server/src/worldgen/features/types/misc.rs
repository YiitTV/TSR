//! Disks, lakes, springs, underwater magma, top layer freezing.

use serde_json::Value;

use crate::worldgen::features::{
    core::{BlockPos, Direction, Heightmap},
    data::{self, StateSet, lib, parse_state},
    feature::Feature,
    predicate::{Predicate, snow_survives},
    provider::{IntProvider, StateProvider},
    region::FeatureContext,
    rng::{JavaRandom, frozen_temperature_noise, biome_info_noise, temperature_noise},
};

// ----------------------------------------------------------------------------- disk

pub struct Disk {
    provider: StateProvider,
    target: Predicate,
    radius: IntProvider,
    half_height: i32,
}

impl Disk {
    pub fn create(c: &Value) -> Option<Box<dyn Feature>> {
        Some(Box::new(Disk {
            provider: StateProvider::parse(&c["state_provider"]),
            target: Predicate::parse(&c["target"]),
            radius: IntProvider::parse(&c["radius"]),
            half_height: c["half_height"].as_i64().unwrap_or(1) as i32,
        }))
    }
}

impl Feature for Disk {
    fn place(&self, ctx: &mut FeatureContext, rng: &mut JavaRandom, origin: BlockPos) -> bool {
        let mut placed = false;
        let max_y = origin.y + self.half_height;
        let min_y = origin.y - self.half_height - 1;
        let r = self.radius.sample(rng);
        // BlockPos.betweenClosed order: x fastest, z slowest.
        for z in -r..=r {
            for x in -r..=r {
                if x * x + z * z > r * r {
                    continue;
                }
                let mut y = max_y;
                while y > min_y {
                    let p = BlockPos::new(origin.x + x, y, origin.z + z);
                    if ctx.region.in_region(p) && self.target.test(ctx, p) {
                        let s = self.provider.get(ctx, rng, p);
                        ctx.set(p, s);
                        placed = true;
                    }
                    y -= 1;
                }
            }
        }
        placed
    }
}

// ----------------------------------------------------------------------------- lake

pub struct Lake {
    fluid: StateProvider,
    barrier: StateProvider,
}

impl Lake {
    pub fn create(c: &Value) -> Option<Box<dyn Feature>> {
        Some(Box::new(Lake { fluid: StateProvider::parse(&c["fluid"]), barrier: StateProvider::parse(&c["barrier"]) }))
    }
}

fn lake_edge(b: &[bool], x: usize, z: usize, k: usize) -> bool {
    let at = |x: usize, z: usize, k: usize| b[(x * 16 + z) * 8 + k];
    !at(x, z, k)
        && (x < 15 && at(x + 1, z, k)
            || x > 0 && at(x - 1, z, k)
            || z < 15 && at(x, z + 1, k)
            || z > 0 && at(x, z - 1, k)
            || k < 7 && at(x, z, k + 1)
            || k > 0 && at(x, z, k - 1))
}

impl Feature for Lake {
    fn place(&self, ctx: &mut FeatureContext, rng: &mut JavaRandom, origin: BlockPos) -> bool {
        if origin.y <= ctx.min_y() + 4 {
            return false;
        }
        let origin = origin.below().below().below().below();
        let mut b = [false; 2048];
        let n = rng.next_int_bound(4) + 4;
        for _ in 0..n {
            let d0 = rng.next_double() * 6.0 + 3.0;
            let d1 = rng.next_double() * 4.0 + 2.0;
            let d2 = rng.next_double() * 6.0 + 3.0;
            let d3 = rng.next_double() * (16.0 - d0 - 2.0) + 1.0 + d0 / 2.0;
            let d4 = rng.next_double() * (8.0 - d1 - 4.0) + 2.0 + d1 / 2.0;
            let d5 = rng.next_double() * (16.0 - d2 - 2.0) + 1.0 + d2 / 2.0;
            for l in 1..15_i32 {
                for i1 in 1..15_i32 {
                    for j1 in 1..7_i32 {
                        let d6 = (f64::from(l) - d3) / (d0 / 2.0);
                        let d7 = (f64::from(j1) - d4) / (d1 / 2.0);
                        let d8 = (f64::from(i1) - d5) / (d2 / 2.0);
                        if d6 * d6 + d7 * d7 + d8 * d8 < 1.0 {
                            b[((l * 16 + i1) * 8 + j1) as usize] = true;
                        }
                    }
                }
            }
        }
        let fluid = self.fluid.get(ctx, rng, origin);
        for x in 0..16_usize {
            for z in 0..16_usize {
                for k in 0..8_usize {
                    if lake_edge(&b, x, z, k) {
                        let p = origin.offset(x as i32, k as i32, z as i32);
                        if !ctx.region.in_region(p) {
                            return false;
                        }
                        let s = ctx.get(p);
                        if k >= 4 && data::is_liquid(s) {
                            return false;
                        }
                        if k < 4 && !data::is_solid(s) && s != fluid {
                            return false;
                        }
                    }
                }
            }
        }
        let cannot_replace = lib().tag("features_cannot_replace");
        for x in 0..16_usize {
            for z in 0..16_usize {
                for k in 0..8_usize {
                    if b[(x * 16 + z) * 8 + k] {
                        let p = origin.offset(x as i32, k as i32, z as i32);
                        if !cannot_replace.contains(ctx.get(p)) {
                            ctx.set(p, if k >= 4 { 0 } else { fluid });
                        }
                    }
                }
            }
        }
        let barrier = self.barrier.get(ctx, rng, origin);
        if !data::is_air(barrier) {
            let pool_cannot_replace = lib().tag("lava_pool_stone_cannot_replace");
            for x in 0..16_usize {
                for z in 0..16_usize {
                    for k in 0..8_usize {
                        if lake_edge(&b, x, z, k) && (k < 4 || rng.next_int_bound(2) != 0) {
                            let p = origin.offset(x as i32, k as i32, z as i32);
                            let s = ctx.get(p);
                            if data::is_solid(s) && !pool_cannot_replace.contains(s) {
                                ctx.set(p, barrier);
                            }
                        }
                    }
                }
            }
        }
        true
    }
}

// --------------------------------------------------------------------------- spring

pub struct Spring {
    state: u32,
    valid: StateSet,
    rock_count: i32,
    hole_count: i32,
    requires_below: bool,
}

impl Spring {
    pub fn create(c: &Value) -> Option<Box<dyn Feature>> {
        let mut state = parse_state(&c["state"]);
        if c["state"]["Properties"]["falling"] == "true" {
            state = data::with_prop(state, "level", "8");
        }
        Some(Box::new(Spring {
            state,
            valid: StateSet::from_json(&c["valid_blocks"]),
            rock_count: c["rock_count"].as_i64().unwrap_or(4) as i32,
            hole_count: c["hole_count"].as_i64().unwrap_or(1) as i32,
            requires_below: c["requires_block_below"].as_bool().unwrap_or(true),
        }))
    }
}

impl Feature for Spring {
    fn place(&self, ctx: &mut FeatureContext, _rng: &mut JavaRandom, origin: BlockPos) -> bool {
        if !ctx.region.in_region(origin.above()) || !ctx.region.in_region(origin.below()) {
            return false;
        }
        if !self.valid.contains(ctx.get(origin.above())) {
            return false;
        }
        if self.requires_below && !self.valid.contains(ctx.get(origin.below())) {
            return false;
        }
        let here = ctx.get(origin);
        if !data::is_air(here) && !self.valid.contains(here) {
            return false;
        }
        let dirs = [Direction::West, Direction::East, Direction::North, Direction::South, Direction::Down];
        let rocks = dirs.iter().filter(|d| self.valid.contains(ctx.get(origin.relative(**d)))).count() as i32;
        let holes = dirs.iter().filter(|d| ctx.is_air(origin.relative(**d))).count() as i32;
        if rocks == self.rock_count && holes == self.hole_count {
            ctx.set(origin, self.state);
            return true;
        }
        false
    }
}

// ------------------------------------------------------------------- underwater magma

pub struct UnderwaterMagma {
    range: i32,
    probability: f32,
    radius: i32,
}

impl UnderwaterMagma {
    pub fn create(c: &Value) -> Option<Box<dyn Feature>> {
        Some(Box::new(UnderwaterMagma {
            range: c["floor_search_range"].as_i64().unwrap_or(5) as i32,
            probability: c["placement_probability_per_valid_position"].as_f64().unwrap_or(0.5) as f32,
            radius: c["placement_radius_around_floor"].as_i64().unwrap_or(1) as i32,
        }))
    }
}

impl Feature for UnderwaterMagma {
    fn place(&self, ctx: &mut FeatureContext, rng: &mut JavaRandom, origin: BlockPos) -> bool {
        if !data::is_water_block(ctx.get(origin)) {
            return false;
        }
        let mut floor = None;
        let mut p = origin;
        for _ in 0..=self.range {
            let s = ctx.get(p);
            if data::is_water_block(s) {
                p = p.below();
            } else {
                if !data::is_air(s) {
                    floor = Some(p.y);
                }
                break;
            }
        }
        let Some(fy) = floor else { return false };
        let r = self.radius;
        let magma = data::default_state("magma_block");
        let is_wa = |c: &FeatureContext, p: BlockPos| {
            let s = c.get(p);
            data::is_water_block(s) || data::is_air(s)
        };
        let mut placed = 0;
        for y in fy - r..=fy + r {
            for z in origin.z - r..=origin.z + r {
                for x in origin.x - r..=origin.x + r {
                    if rng.next_float() >= self.probability {
                        continue;
                    }
                    let p = BlockPos::new(x, y, z);
                    if !ctx.region.in_region(p) || is_wa(ctx, p) || !is_wa(ctx, p.above()) {
                        continue;
                    }
                    if Direction::HORIZONTAL.iter().any(|d| is_wa(ctx, p.relative(*d))) {
                        continue;
                    }
                    ctx.set(p, magma);
                    placed += 1;
                }
            }
        }
        placed > 0
    }
}

// ----------------------------------------------------------------- top layer freezing

/// `Biome.getTemperature` at a position (with the frozen modifier and the altitude lapse).
pub fn temperature_at(biome: usize, x: i32, y: i32, z: i32, sea_level: i32) -> f32 {
    let b = &lib().biomes[biome];
    let mut t = b.temperature;
    if b.frozen_modifier {
        let d0 = frozen_temperature_noise().value(f64::from(x) * 0.05, f64::from(z) * 0.05, false) * 7.0;
        let d1 = biome_info_noise().value(f64::from(x) * 0.2, f64::from(z) * 0.2, false);
        if d0 + d1 < 0.3 {
            let d3 = biome_info_noise().value(f64::from(x) * 0.09, f64::from(z) * 0.09, false);
            if d3 < 0.8 {
                t = 0.2;
            }
        }
    }
    if y > sea_level + 17 {
        let f1 = (temperature_noise().value(f64::from(x as f32 / 8.0), f64::from(z as f32 / 8.0), false) * 8.0) as f32;
        t - (f1 + y as f32 - (sea_level + 17) as f32) * 0.05 / 40.0
    } else {
        t
    }
}

pub struct FreezeTopLayer;

impl FreezeTopLayer {
    pub fn create(_: &Value) -> Option<Box<dyn Feature>> {
        Some(Box::new(FreezeTopLayer))
    }
}

impl Feature for FreezeTopLayer {
    fn place(&self, ctx: &mut FeatureContext, _rng: &mut JavaRandom, origin: BlockPos) -> bool {
        let sea = ctx.sea_level();
        let ice = data::default_state("ice");
        let snow = data::default_state("snow");
        for i in 0..16 {
            for j in 0..16 {
                let (x, z) = (origin.x + i, origin.z + j);
                let y = ctx.height_at(Heightmap::MotionBlocking, x, z);
                let pos = BlockPos::new(x, y, z);
                let below = pos.below();
                if !ctx.region.in_region(pos) || !ctx.region.in_region(below) {
                    continue;
                }
                let biome = ctx.biome_at(pos);
                if temperature_at(biome, x, y - 1, z, sea) < 0.15 {
                    let bs = ctx.get(below);
                    if data::is_water_block(bs) && data::prop_value(bs, "level") == Some("0") && below.y >= ctx.min_y() {
                        ctx.set(below, ice);
                    }
                }
                if temperature_at(biome, x, y, z, sea) < 0.15 {
                    let at = ctx.get(pos);
                    if (data::is_air(at) || data::is_block(at, "snow")) && snow_survives(ctx.get(below)) {
                        ctx.set(pos, snow);
                        let bs = ctx.get(below);
                        if data::prop_value(bs, "snowy").is_some() {
                            ctx.set(below, data::with_prop(bs, "snowy", "true"));
                        }
                    }
                }
            }
        }
        true
    }
}

// ----------------------------------------------------------------------- blue ice

pub struct BlueIce;

impl BlueIce {
    pub fn create(_: &Value) -> Option<Box<dyn Feature>> {
        Some(Box::new(BlueIce))
    }
}

impl Feature for BlueIce {
    fn place(&self, ctx: &mut FeatureContext, rng: &mut JavaRandom, origin: BlockPos) -> bool {
        if origin.y > ctx.sea_level() - 1 {
            return false;
        }
        if !data::is_water_block(ctx.get(origin)) && !data::is_water_block(ctx.get(origin.below())) {
            return false;
        }
        let (ice, pack, blue) = (data::default_state("ice"), data::default_state("packed_ice"), data::default_state("blue_ice"));
        if !Direction::ALL.iter().any(|d| *d != Direction::Down && ctx.get(origin.relative(*d)) == pack) {
            return false;
        }
        ctx.set(origin, blue);
        for _ in 0..200 {
            let j = rng.next_int_bound(5) - rng.next_int_bound(6);
            let mut k = 3;
            if j < 2 {
                k += j / 2;
            }
            if k >= 1 {
                let dx = rng.next_int_bound(k) - rng.next_int_bound(k);
                let dz = rng.next_int_bound(k) - rng.next_int_bound(k);
                let p = origin.offset(dx, j, dz);
                let s = ctx.get(p);
                if ctx.region.in_region(p)
                    && (data::is_air(s) || data::is_water_block(s) || s == pack || s == ice)
                    && Direction::ALL.iter().any(|d| ctx.get(p.relative(*d)) == blue)
                {
                    ctx.set(p, blue);
                }
            }
        }
        true
    }
}
