//! `ore` (vanilla `OreFeature` ellipsoid blobs) and `scattered_ore`.

use serde_json::Value;

use crate::worldgen::features::{
    core::{BlockPos, Direction},
    data::{self, parse_state},
    feature::Feature,
    predicate::RuleTest,
    region::FeatureContext,
    rng::{JavaRandom, mth_sin},
};

pub struct Target {
    rule: RuleTest,
    state: u32,
}

pub struct OreConfig {
    size: i32,
    discard: f32,
    targets: Vec<Target>,
}

impl OreConfig {
    pub fn parse(c: &Value) -> OreConfig {
        OreConfig {
            size: c["size"].as_i64().unwrap_or(0) as i32,
            discard: c["discard_chance_on_air_exposure"].as_f64().unwrap_or(0.0) as f32,
            targets: c["targets"]
                .as_array()
                .unwrap()
                .iter()
                .map(|t| Target { rule: RuleTest::parse(&t["target"]), state: parse_state(&t["state"]) })
                .collect(),
        }
    }
}

fn should_skip_air_check(rng: &mut JavaRandom, chance: f32) -> bool {
    if chance <= 0.0 {
        true
    } else if chance >= 1.0 {
        false
    } else {
        rng.next_float() >= chance
    }
}

fn adjacent_to_air(ctx: &FeatureContext, p: BlockPos) -> bool {
    Direction::ALL.iter().any(|d| data::is_air(ctx.get(p.relative(*d))))
}

/// `OreFeature.canPlaceOre`; returns the state to place for the first matching target.
fn target_state(
    ctx: &FeatureContext,
    rng: &mut JavaRandom,
    cfg: &OreConfig,
    state: u32,
    p: BlockPos,
) -> Option<u32> {
    for t in &cfg.targets {
        if !t.rule.test(state, rng) {
            continue;
        }
        if should_skip_air_check(rng, cfg.discard) || !adjacent_to_air(ctx, p) {
            return Some(t.state);
        }
        // Matching target but exposed to air: vanilla `canPlaceOre` is false for that target and
        // the next target is tried.
    }
    None
}

pub struct Ore(pub OreConfig);

impl Ore {
    pub fn create(c: &Value) -> Option<Box<dyn Feature>> {
        Some(Box::new(Ore(OreConfig::parse(c))))
    }
}

impl Feature for Ore {
    fn place(&self, ctx: &mut FeatureContext, rng: &mut JavaRandom, origin: BlockPos) -> bool {
        let cfg = &self.0;
        let f = rng.next_float() * std::f32::consts::PI;
        let f1 = cfg.size as f32 / 8.0;
        let i = ((cfg.size as f32 / 16.0 * 2.0 + 1.0) / 2.0).ceil() as i32;
        let (sin, cos) = ((f as f64).sin(), (f as f64).cos());
        let d0 = f64::from(origin.x) + sin * f64::from(f1);
        let d1 = f64::from(origin.x) - sin * f64::from(f1);
        let d2 = f64::from(origin.z) + cos * f64::from(f1);
        let d3 = f64::from(origin.z) - cos * f64::from(f1);
        let d4 = f64::from(origin.y + rng.next_int_bound(3) - 2);
        let d5 = f64::from(origin.y + rng.next_int_bound(3) - 2);
        let k = origin.x - f1.ceil() as i32 - i;
        let l = origin.y - 2 - i;
        let i1 = origin.z - f1.ceil() as i32 - i;
        let j1 = 2 * (f1.ceil() as i32 + i);
        let k1 = 2 * (2 + i);
        for x in k..=k + j1 {
            for z in i1..=i1 + j1 {
                if l <= ctx.height_at(crate::worldgen::features::core::Heightmap::OceanFloorWg, x, z) {
                    return do_place(ctx, rng, cfg, [d0, d1, d2, d3, d4, d5], (k, l, i1), (j1, k1));
                }
            }
        }
        false
    }
}

fn do_place(
    ctx: &mut FeatureContext,
    rng: &mut JavaRandom,
    cfg: &OreConfig,
    [min_x, max_x, min_z, max_z, min_y, max_y]: [f64; 6],
    (x, y, z): (i32, i32, i32),
    (width, height): (i32, i32),
) -> bool {
    let mut placed = 0;
    let mut bits = vec![0_u64; ((width * height * width) as usize + 64) / 64 + 1];
    let n = cfg.size as usize;
    let mut a = vec![0.0_f64; n * 4];
    for k in 0..n {
        let f = k as f32 / n as f32;
        let fd = f64::from(f);
        a[k * 4] = min_x + fd * (max_x - min_x);
        a[k * 4 + 1] = min_y + fd * (max_y - min_y);
        a[k * 4 + 2] = min_z + fd * (max_z - min_z);
        let d3 = rng.next_double() * n as f64 / 16.0;
        a[k * 4 + 3] = (f64::from(mth_sin(std::f32::consts::PI * f) + 1.0) * d3 + 1.0) / 2.0;
    }
    for i3 in 0..n.saturating_sub(1) {
        if a[i3 * 4 + 3] <= 0.0 {
            continue;
        }
        for l3 in i3 + 1..n {
            if a[l3 * 4 + 3] <= 0.0 {
                continue;
            }
            let d6 = a[i3 * 4] - a[l3 * 4];
            let d7 = a[i3 * 4 + 1] - a[l3 * 4 + 1];
            let d8 = a[i3 * 4 + 2] - a[l3 * 4 + 2];
            let d9 = a[i3 * 4 + 3] - a[l3 * 4 + 3];
            if d9 * d9 > d6 * d6 + d7 * d7 + d8 * d8 {
                if d9 > 0.0 {
                    a[l3 * 4 + 3] = -1.0;
                } else {
                    a[i3 * 4 + 3] = -1.0;
                }
            }
        }
    }
    for k3 in 0..n {
        let d11 = a[k3 * 4 + 3];
        if d11 < 0.0 {
            continue;
        }
        let (d12, d13, d14) = (a[k3 * 4], a[k3 * 4 + 1], a[k3 * 4 + 2]);
        let kx = ((d12 - d11).floor() as i32).max(x);
        let ly = ((d13 - d11).floor() as i32).max(y);
        let iz = ((d14 - d11).floor() as i32).max(z);
        let jx = ((d12 + d11).floor() as i32).max(kx);
        let ky = ((d13 + d11).floor() as i32).max(ly);
        let lz = ((d14 + d11).floor() as i32).max(iz);
        for i2 in kx..=jx {
            let d5 = (f64::from(i2) + 0.5 - d12) / d11;
            if d5 * d5 >= 1.0 {
                continue;
            }
            for j2 in ly..=ky {
                let d6 = (f64::from(j2) + 0.5 - d13) / d11;
                if d5 * d5 + d6 * d6 >= 1.0 {
                    continue;
                }
                for k2 in iz..=lz {
                    let d7 = (f64::from(k2) + 0.5 - d14) / d11;
                    if d5 * d5 + d6 * d6 + d7 * d7 < 1.0 && !ctx.is_outside_build_height(j2) {
                        let idx = ((i2 - x) + (j2 - y) * width + (k2 - z) * width * height) as usize;
                        let (w, b) = (idx / 64, idx % 64);
                        if bits[w] & (1 << b) != 0 {
                            continue;
                        }
                        bits[w] |= 1 << b;
                        let p = BlockPos::new(i2, j2, k2);
                        if !ctx.region.in_region(p) {
                            continue;
                        }
                        let state = ctx.get(p);
                        if let Some(new) = target_state(ctx, rng, cfg, state, p) {
                            ctx.set(p, new);
                            placed += 1;
                        }
                    }
                }
            }
        }
    }
    placed > 0
}

pub struct ScatteredOre(pub OreConfig);

impl ScatteredOre {
    pub fn create(c: &Value) -> Option<Box<dyn Feature>> {
        Some(Box::new(ScatteredOre(OreConfig::parse(c))))
    }
}

fn offset_axis(rng: &mut JavaRandom, k: i32) -> i32 {
    let v = (rng.next_float() - rng.next_float()) * k as f32;
    (v + 0.5).floor() as i32
}

impl Feature for ScatteredOre {
    fn place(&self, ctx: &mut FeatureContext, rng: &mut JavaRandom, origin: BlockPos) -> bool {
        let cfg = &self.0;
        let n = rng.next_int_bound(cfg.size + 1);
        let mut placed = 0;
        for j in 0..n {
            let k = j.min(7);
            let dx = offset_axis(rng, k);
            let dy = offset_axis(rng, k);
            let dz = offset_axis(rng, k);
            let p = origin.offset(dx, dy, dz);
            if !ctx.region.in_region(p) {
                continue;
            }
            let state = ctx.get(p);
            if let Some(new) = target_state(ctx, rng, cfg, state, p) {
                ctx.set(p, new);
                placed += 1;
            }
        }
        placed > 0
    }
}
