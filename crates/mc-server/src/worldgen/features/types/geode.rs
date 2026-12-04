//! Amethyst geodes (`GeodeFeature`).

use std::sync::{Arc, OnceLock};

use serde_json::Value;

use crate::worldgen::{
    features::{
        core::{BlockPos, Direction},
        data::{self, StateSet, parse_state},
        feature::Feature,
        provider::{FloatProvider, IntProvider, StateProvider},
        region::FeatureContext,
        rng::JavaRandom,
    },
    noise::NormalNoise,
    random::Xoroshiro,
};

pub struct Geode {
    filling: StateProvider,
    inner: StateProvider,
    alt_inner: StateProvider,
    middle: StateProvider,
    outer: StateProvider,
    cannot_replace: Arc<StateSet>,
    invalid: Arc<StateSet>,
    inner_placements: Vec<u32>,
    layers: [f64; 4],
    crack_size: f64,
    crack_chance: f64,
    crack_offset: i32,
    distribution: IntProvider,
    outer_wall: IntProvider,
    point_offset: IntProvider,
    min_gen: i32,
    max_gen: i32,
    noise_multiplier: f64,
    invalid_threshold: i32,
    alt_chance: f64,
    potential_chance: f64,
    require_alt: bool,
    noise: OnceLock<NormalNoise>,
}

fn set_of(v: &Value) -> Arc<StateSet> {
    Arc::new(StateSet::from_json(v))
}

impl Geode {
    pub fn create(c: &Value) -> Option<Box<dyn Feature>> {
        let b = &c["blocks"];
        let l = &c["layers"];
        let _ = FloatProvider::Constant(0.0);
        Some(Box::new(Geode {
            filling: StateProvider::parse(&b["filling_provider"]),
            inner: StateProvider::parse(&b["inner_layer_provider"]),
            alt_inner: StateProvider::parse(&b["alternate_inner_layer_provider"]),
            middle: StateProvider::parse(&b["middle_layer_provider"]),
            outer: StateProvider::parse(&b["outer_layer_provider"]),
            cannot_replace: set_of(&b["cannot_replace"]),
            invalid: set_of(&b["invalid_blocks"]),
            inner_placements: b["inner_placements"].as_array()?.iter().map(parse_state).collect(),
            layers: [
                l["filling"].as_f64()?,
                l["inner_layer"].as_f64()?,
                l["middle_layer"].as_f64()?,
                l["outer_layer"].as_f64()?,
            ],
            crack_size: c["crack"]["base_crack_size"].as_f64().unwrap_or(2.0),
            crack_chance: c["crack"]["generate_crack_chance"].as_f64().unwrap_or(1.0),
            crack_offset: c["crack"]["crack_point_offset"].as_i64().unwrap_or(2) as i32,
            distribution: IntProvider::parse(&c["distribution_points"]),
            outer_wall: IntProvider::parse(&c["outer_wall_distance"]),
            point_offset: IntProvider::parse(&c["point_offset"]),
            min_gen: c["min_gen_offset"].as_i64().unwrap_or(-16) as i32,
            max_gen: c["max_gen_offset"].as_i64().unwrap_or(16) as i32,
            noise_multiplier: c["noise_multiplier"].as_f64().unwrap_or(0.05),
            invalid_threshold: c["invalid_blocks_threshold"].as_i64().unwrap_or(1) as i32,
            alt_chance: c["use_alternate_layer0_chance"].as_f64().unwrap_or(0.0),
            potential_chance: c["use_potential_placements_chance"].as_f64().unwrap_or(0.35),
            require_alt: c["placements_require_layer0_alternate"].as_bool().unwrap_or(true),
            noise: OnceLock::new(),
        }))
    }

    fn safe_set(&self, ctx: &mut FeatureContext, p: BlockPos, s: u32) {
        if ctx.region.in_region(p) && !self.cannot_replace.contains(ctx.get(p)) {
            ctx.set(p, s);
        }
    }
}

fn dist_sqr(a: BlockPos, b: BlockPos) -> f64 {
    let (dx, dy, dz) = (f64::from(a.x - b.x), f64::from(a.y - b.y), f64::from(a.z - b.z));
    dx * dx + dy * dy + dz * dz
}

impl Feature for Geode {
    fn place(&self, ctx: &mut FeatureContext, rng: &mut JavaRandom, origin: BlockPos) -> bool {
        let noise = self.noise.get_or_init(|| {
            NormalNoise::create(&mut Xoroshiro::from_seed(ctx.level.seed() ^ 0x6E0D_E5EE), -4, &[1.0])
        });
        let k = self.distribution.sample(rng);
        let mut points: Vec<(BlockPos, i32)> = Vec::new();
        let mut cracks: Vec<BlockPos> = Vec::new();
        let d0 = f64::from(k) / f64::from(self.outer_wall.max_value());
        let [f_fill, f_inner, f_middle, f_outer] = self.layers;
        let d1 = 1.0 / f_fill.sqrt();
        let d2 = 1.0 / (f_inner + d0).sqrt();
        let d3 = 1.0 / (f_middle + d0).sqrt();
        let d4 = 1.0 / (f_outer + d0).sqrt();
        let d5 = 1.0 / (self.crack_size + rng.next_double() / 2.0 + if k > 3 { d0 } else { 0.0 }).sqrt();
        let crack = f64::from(rng.next_float()) < self.crack_chance;
        let mut invalid = 0;
        for _ in 0..k {
            let j1 = self.outer_wall.sample(rng);
            let y = self.outer_wall.sample(rng);
            let z = self.outer_wall.sample(rng);
            let p = origin.offset(j1, y, z);
            let s = ctx.get(p);
            if data::is_air(s) || self.invalid.contains(s) || !ctx.region.in_region(p) {
                invalid += 1;
                if invalid > self.invalid_threshold {
                    return false;
                }
            }
            points.push((p, self.point_offset.sample(rng)));
        }
        if crack {
            let k1 = rng.next_int_bound(4);
            let l1 = k * 2 + 1;
            let (a, b) = match k1 {
                0 => (l1, 0),
                1 => (0, l1),
                2 => (l1, l1),
                _ => (0, 0),
            };
            for y in [7, 5, 1] {
                cracks.push(origin.offset(a, y, b));
            }
        }
        let mut potential: Vec<BlockPos> = Vec::new();
        let (lo, hi) = (self.min_gen, self.max_gen);
        for z in lo..=hi {
            for y in lo..=hi {
                for x in lo..=hi {
                    let p = origin.offset(x, y, z);
                    let d6 = noise.get_value(f64::from(p.x), f64::from(p.y), f64::from(p.z)) * self.noise_multiplier;
                    let mut d7 = 0.0;
                    for (q, off) in &points {
                        d7 += 1.0 / (dist_sqr(p, *q) + f64::from(*off)).sqrt() + d6;
                    }
                    let mut d8 = 0.0;
                    for q in &cracks {
                        d8 += 1.0 / (dist_sqr(p, *q) + f64::from(self.crack_offset)).sqrt() + d6;
                    }
                    if d7 < d4 {
                        continue;
                    }
                    if crack && d8 >= d5 && d7 < d1 {
                        self.safe_set(ctx, p, 0);
                        for d in Direction::ALL {
                            let q = p.relative(d);
                            if !data::has_water(ctx.get(q)) {
                                self.safe_set(ctx, q, 0);
                            }
                        }
                    } else if d7 >= d1 {
                        let s = self.filling.get(ctx, rng, p);
                        self.safe_set(ctx, p, s);
                    } else if d7 >= d2 {
                        let alt = f64::from(rng.next_float()) < self.alt_chance;
                        let s = if alt { self.alt_inner.get(ctx, rng, p) } else { self.inner.get(ctx, rng, p) };
                        self.safe_set(ctx, p, s);
                        if (!self.require_alt || alt) && f64::from(rng.next_float()) < self.potential_chance {
                            potential.push(p);
                        }
                    } else if d7 >= d3 {
                        let s = self.middle.get(ctx, rng, p);
                        self.safe_set(ctx, p, s);
                    } else if d7 >= d4 {
                        let s = self.outer.get(ctx, rng, p);
                        self.safe_set(ctx, p, s);
                    }
                }
            }
        }
        for p in potential {
            let mut s = self.inner_placements[rng.next_int_bound(self.inner_placements.len() as i32) as usize];
            for d in Direction::ALL {
                if data::prop_value(s, "facing").is_some() {
                    s = data::with_prop(s, "facing", d.name());
                }
                let q = p.relative(d);
                let there = ctx.get(q);
                if data::prop_value(s, "waterlogged").is_some() {
                    let src = data::is_water_block(there) && data::prop_value(there, "level") == Some("0");
                    s = data::with_prop(s, "waterlogged", if src { "true" } else { "false" });
                }
                let can_grow = data::is_air(there)
                    || (data::is_water_block(there) && data::prop_value(there, "level") == Some("0"));
                if ctx.region.in_region(q) && can_grow {
                    self.safe_set(ctx, q, s);
                    break;
                }
            }
        }
        true
    }
}
