//! Placement modifiers (`PlacementModifier`).

use serde_json::Value;

use super::{
    core::{BlockPos, Heightmap},
    data::{self, lib},
    predicate::Predicate,
    provider::{HeightProvider, IntProvider},
    region::FeatureContext,
    rng::{JavaRandom, biome_info_noise},
};

#[derive(Debug, Clone)]
pub enum Modifier {
    Count(IntProvider),
    CountOnEveryLayer(IntProvider),
    Rarity(i32),
    InSquare,
    Biome,
    HeightRange(HeightProvider),
    Heightmap(Heightmap),
    SurfaceRelativeThreshold { hm: Heightmap, min: i32, max: i32 },
    SurfaceWaterDepth(i32),
    BlockPredicateFilter(Predicate),
    EnvironmentScan { dir: super::core::Direction, target: Predicate, allowed: Predicate, max_steps: i32 },
    RandomOffset { xz: IntProvider, y: IntProvider },
    NoiseBasedCount { ratio: f64, factor: f64, offset: f64 },
    NoiseThresholdCount { level: f64, below: i32, above: i32 },
    Fixed(Vec<BlockPos>),
}

fn ty(v: &Value) -> &str {
    v["type"].as_str().map_or("", data::strip)
}

impl Modifier {
    pub fn parse(v: &Value) -> Modifier {
        let int = |k: &str| v[k].as_i64().unwrap_or(0) as i32;
        match ty(v) {
            "count" => Modifier::Count(IntProvider::parse(&v["count"])),
            "count_on_every_layer" => Modifier::CountOnEveryLayer(IntProvider::parse(&v["count"])),
            "rarity_filter" => Modifier::Rarity(int("chance").max(1)),
            "in_square" => Modifier::InSquare,
            "biome" => Modifier::Biome,
            "height_range" => Modifier::HeightRange(HeightProvider::parse(&v["height"])),
            "heightmap" => Modifier::Heightmap(Heightmap::parse(v["heightmap"].as_str().unwrap_or("")).expect("heightmap")),
            "surface_relative_threshold_filter" => Modifier::SurfaceRelativeThreshold {
                hm: Heightmap::parse(v["heightmap"].as_str().unwrap_or("")).expect("heightmap"),
                min: v.get("min_inclusive").and_then(Value::as_i64).map_or(i32::MIN, |n| n as i32),
                max: v.get("max_inclusive").and_then(Value::as_i64).map_or(i32::MAX, |n| n as i32),
            },
            "surface_water_depth_filter" => Modifier::SurfaceWaterDepth(int("max_water_depth")),
            "block_predicate_filter" => Modifier::BlockPredicateFilter(Predicate::parse(&v["predicate"])),
            "environment_scan" => Modifier::EnvironmentScan {
                dir: super::core::Direction::from_name(v["direction_of_search"].as_str().unwrap_or("down"))
                    .unwrap_or(super::core::Direction::Down),
                target: Predicate::parse(&v["target_condition"]),
                allowed: v.get("allowed_search_condition").map_or(Predicate::True, Predicate::parse),
                max_steps: int("max_steps"),
            },
            "random_offset" => Modifier::RandomOffset {
                xz: IntProvider::parse(&v["xz_spread"]),
                y: IntProvider::parse(&v["y_spread"]),
            },
            "noise_based_count" => Modifier::NoiseBasedCount {
                ratio: v["noise_to_count_ratio"].as_f64().unwrap_or(0.0),
                factor: v["noise_factor"].as_f64().unwrap_or(1.0),
                offset: v["noise_offset"].as_f64().unwrap_or(0.0),
            },
            "noise_threshold_count" => Modifier::NoiseThresholdCount {
                level: v["noise_level"].as_f64().unwrap_or(0.0),
                below: int("below_noise"),
                above: int("above_noise"),
            },
            "fixed_placement" => Modifier::Fixed(
                v["positions"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .map(|p| {
                                let c = p.as_array().unwrap();
                                BlockPos::new(
                                    c[0].as_i64().unwrap() as i32,
                                    c[1].as_i64().unwrap() as i32,
                                    c[2].as_i64().unwrap() as i32,
                                )
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
            ),
            other => panic!("unknown placement modifier {other}"),
        }
    }

    /// Positions produced from `pos` (RNG use matches vanilla's per-element evaluation).
    pub fn positions(&self, ctx: &FeatureContext, rng: &mut JavaRandom, pos: BlockPos) -> Vec<BlockPos> {
        let (min_y, height) = (ctx.min_y(), ctx.region.height);
        match self {
            Modifier::Count(c) => vec![pos; c.sample(rng).max(0) as usize],
            Modifier::CountOnEveryLayer(c) => {
                let mut out = Vec::new();
                let mut layer = 0;
                loop {
                    let mut any = false;
                    let mut j = 0;
                    while j < c.sample(rng) {
                        let x = rng.next_int_bound(16) + pos.x;
                        let z = rng.next_int_bound(16) + pos.z;
                        let y = ctx.height_at(Heightmap::MotionBlocking, x, z);
                        if let Some(k) = find_on_ground(ctx, x, y, z, layer) {
                            out.push(BlockPos::new(x, k, z));
                            any = true;
                        }
                        j += 1;
                    }
                    layer += 1;
                    if !any {
                        break;
                    }
                }
                out
            }
            Modifier::Rarity(chance) => {
                if rng.next_float() < 1.0 / *chance as f32 { vec![pos] } else { vec![] }
            }
            Modifier::InSquare => {
                let x = rng.next_int_bound(16) + pos.x;
                let z = rng.next_int_bound(16) + pos.z;
                vec![BlockPos::new(x, pos.y, z)]
            }
            Modifier::Biome => {
                let Some(top) = &ctx.top_feature else { return vec![pos] };
                let b = ctx.biome_at(pos);
                if lib().biomes[b].all_features.contains(&**top) { vec![pos] } else { vec![] }
            }
            Modifier::HeightRange(h) => vec![pos.at_y(h.sample(rng, min_y, height))],
            Modifier::Heightmap(hm) => {
                let y = ctx.height_at(*hm, pos.x, pos.z);
                if y > min_y { vec![pos.at_y(y)] } else { vec![] }
            }
            Modifier::SurfaceRelativeThreshold { hm, min, max } => {
                let y = ctx.height_at(*hm, pos.x, pos.z);
                let lo = if *min == i32::MIN { i32::MIN } else { y + min };
                let hi = if *max == i32::MAX { i32::MAX } else { y + max };
                if pos.y >= lo && pos.y <= hi { vec![pos] } else { vec![] }
            }
            Modifier::SurfaceWaterDepth(max) => {
                let floor = ctx.height_at(Heightmap::OceanFloor, pos.x, pos.z);
                let surface = ctx.height_at(Heightmap::WorldSurface, pos.x, pos.z);
                if surface - floor <= *max { vec![pos] } else { vec![] }
            }
            Modifier::BlockPredicateFilter(p) => {
                if p.test(ctx, pos) { vec![pos] } else { vec![] }
            }
            Modifier::EnvironmentScan { dir, target, allowed, max_steps } => {
                let mut p = pos;
                if !allowed.test(ctx, p) {
                    return vec![];
                }
                for _ in 0..*max_steps {
                    if target.test(ctx, p) {
                        return vec![p];
                    }
                    p = p.relative(*dir);
                    if ctx.is_outside_build_height(p.y) {
                        return vec![];
                    }
                    if !allowed.test(ctx, p) {
                        break;
                    }
                }
                if target.test(ctx, p) { vec![p] } else { vec![] }
            }
            Modifier::RandomOffset { xz, y } => {
                let x = pos.x + xz.sample(rng);
                let yy = pos.y + y.sample(rng);
                let z = pos.z + xz.sample(rng);
                vec![BlockPos::new(x, yy, z)]
            }
            Modifier::NoiseBasedCount { ratio, factor, offset } => {
                let d = biome_info_noise().value(f64::from(pos.x) / factor, f64::from(pos.z) / factor, false);
                let n = ((d + offset) * ratio).ceil() as i32;
                vec![pos; n.max(0) as usize]
            }
            Modifier::NoiseThresholdCount { level, below, above } => {
                let d = biome_info_noise().value(f64::from(pos.x) / 200.0, f64::from(pos.z) / 200.0, false);
                let n = if d < *level { *below } else { *above };
                vec![pos; n.max(0) as usize]
            }
            Modifier::Fixed(list) => list.clone(),
        }
    }
}

/// `CountOnEveryLayerPlacement.findOnGroundYPosition`.
fn find_on_ground(ctx: &FeatureContext, x: i32, y: i32, z: i32, layer: i32) -> Option<i32> {
    let empty = |s: u32| data::is_air(s) || data::is_liquid(s);
    let mut i = 0;
    let mut state = ctx.get(BlockPos::new(x, y, z));
    let mut j = y;
    while j >= ctx.min_y() + 1 {
        let below = ctx.get(BlockPos::new(x, j - 1, z));
        if !empty(below) && !data::is_block(below, "bedrock") && empty(state) {
            if i == layer {
                return Some(j);
            }
            i += 1;
        }
        state = below;
        j -= 1;
    }
    None
}
