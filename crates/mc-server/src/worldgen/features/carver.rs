//! Vanilla `CaveWorldCarver` and `CanyonWorldCarver` (`configured_carver/*.json`), run per chunk
//! over the 17x17 source chunks around it with the vanilla carver seed
//! (`setLargeFeatureSeed(worldSeed + carverIndex, chunkX, chunkZ)`), after the surface pass.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock},
};

use serde_json::Value;

use super::{
    data::{self, StateSet, lib},
    provider::{Anchor, FloatProvider, HeightProvider},
    rng::{JavaRandom, mth_cos, mth_sin},
};
use crate::worldgen::{
    HEIGHT, MIN_Y, NoiseRouter,
    aquifer::{Aquifer, Fluid, Substance},
    density::Ctx,
    router,
};

enum Kind {
    Cave {
        y_scale: FloatProvider,
        h_mult: FloatProvider,
        v_mult: FloatProvider,
        floor: FloatProvider,
    },
    Canyon {
        y_scale: FloatProvider,
        v_rotation: FloatProvider,
        thickness: FloatProvider,
        distance_factor: FloatProvider,
        h_radius_factor: FloatProvider,
        v_center: f32,
        v_default: f32,
        smoothness: i32,
    },
}

pub struct CarverConfig {
    probability: f32,
    y: HeightProvider,
    lava_level: Anchor,
    replaceable: Arc<StateSet>,
    kind: Kind,
}

impl CarverConfig {
    pub fn parse(v: &Value) -> Option<CarverConfig> {
        let c = &v["config"];
        let f = |k: &str| FloatProvider::parse(&c[k]);
        let kind = match v["type"].as_str().map(data::strip)? {
            "cave" => Kind::Cave {
                y_scale: f("yScale"),
                h_mult: f("horizontal_radius_multiplier"),
                v_mult: f("vertical_radius_multiplier"),
                floor: f("floor_level"),
            },
            "canyon" => {
                let s = &c["shape"];
                Kind::Canyon {
                    y_scale: f("yScale"),
                    v_rotation: f("vertical_rotation"),
                    thickness: FloatProvider::parse(&s["thickness"]),
                    distance_factor: FloatProvider::parse(&s["distance_factor"]),
                    h_radius_factor: FloatProvider::parse(&s["horizontal_radius_factor"]),
                    v_center: s["vertical_radius_center_factor"].as_f64()? as f32,
                    v_default: s["vertical_radius_default_factor"].as_f64()? as f32,
                    smoothness: s["width_smoothness"].as_i64()? as i32,
                }
            }
            _ => return None,
        };
        Some(CarverConfig {
            probability: c["probability"].as_f64()? as f32,
            y: HeightProvider::parse(&c["y"]),
            lava_level: Anchor::parse(&c["lava_level"]),
            replaceable: Arc::new(StateSet::from_json(&c["replaceable"])),
            kind,
        })
    }

    pub fn is_start_chunk(&self, rng: &mut JavaRandom) -> bool {
        rng.next_float() <= self.probability
    }
}

fn configs() -> &'static Mutex<HashMap<String, Option<Arc<CarverConfig>>>> {
    static C: OnceLock<Mutex<HashMap<String, Option<Arc<CarverConfig>>>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn carver_config(name: &str) -> Option<Arc<CarverConfig>> {
    let key = data::strip(name).to_owned();
    if let Some(c) = configs().lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return c.clone();
    }
    let parsed = lib().carver_json(&key).and_then(CarverConfig::parse).map(Arc::new);
    configs().lock().unwrap_or_else(|e| e.into_inner()).insert(key, parsed.clone());
    parsed
}

/// The carver list shared by every overworld biome (they all use the same three carvers).
fn shared_carvers() -> &'static Option<Vec<String>> {
    static S: OnceLock<Option<Vec<String>>> = OnceLock::new();
    S.get_or_init(|| {
        let mut first: Option<&Vec<String>> = None;
        for b in crate::biomes::Biome::ALL {
            let idx = lib().biome(b.name())?;
            let list = &lib().biomes[idx].carvers;
            match first {
                None => first = Some(list),
                Some(f) if f == list => {}
                Some(_) => return None,
            }
        }
        first.cloned()
    })
}

/// Target chunk state while carving.
struct Carving<'a> {
    data: &'a mut [u16],
    router: &'a NoiseRouter,
    ox: i32,
    oz: i32,
    mask: Vec<u64>,
    aquifer: Aquifer,
    ctx: Ctx,
    cfg: Arc<CarverConfig>,
    lava_y: i32,
    carved: bool,
}

const GEN_DEPTH: i32 = HEIGHT;

fn index(lx: i32, y: i32, lz: i32) -> usize {
    (((y - MIN_Y) as usize) << 8) | ((lz as usize) << 4) | lx as usize
}

impl Carving<'_> {
    fn can_reach(&self, x: f64, z: f64, index: i32, count: i32, thickness: f32) -> bool {
        let d0 = f64::from(self.ox) + 8.0;
        let d1 = f64::from(self.oz) + 8.0;
        let d2 = x - d0;
        let d3 = z - d1;
        let d4 = f64::from(count - index);
        let d5 = f64::from(thickness + 2.0 + 16.0);
        d2 * d2 + d3 * d3 - d4 * d4 <= d5 * d5
    }

    fn carve_state(&mut self, x: i32, y: i32, z: i32) -> Option<u32> {
        if y <= self.lava_y {
            return Some(crate::blocks::LAVA);
        }
        match self.aquifer.compute_substance(self.router, &mut self.ctx, x, y, z, 0.0) {
            Substance::Default => None,
            Substance::Air => Some(crate::blocks::AIR),
            Substance::Fluid(Fluid::Water) => Some(crate::blocks::WATER),
            Substance::Fluid(Fluid::Lava) => Some(crate::blocks::LAVA),
        }
    }

    fn carve_block(&mut self, lx: i32, y: i32, lz: i32, grass_carved: &mut bool) -> bool {
        let at = index(lx, y, lz);
        let state = u32::from(self.data[at]);
        let name = data::name_of(state);
        if name == "grass_block" || name == "mycelium" {
            *grass_carved = true;
        }
        if !self.cfg.replaceable.contains(state) {
            return false;
        }
        let Some(new) = self.carve_state(self.ox + lx, y, self.oz + lz) else { return false };
        self.data[at] = new as u16;
        self.carved = true;
        if *grass_carved && y > MIN_Y {
            let below = index(lx, y - 1, lz);
            if u32::from(self.data[below]) == crate::blocks::DIRT {
                // Top material of the carved column (grass / mycelium) moves down one block.
                let top = if name == "mycelium" { data::default_state("mycelium") } else { crate::blocks::GRASS_BLOCK };
                self.data[below] = top as u16;
            }
        }
        true
    }

    fn carve_ellipsoid(
        &mut self,
        x: f64,
        y: f64,
        z: f64,
        hr: f64,
        vr: f64,
        skip: &dyn Fn(f64, f64, f64, i32) -> bool,
    ) -> bool {
        let d0 = f64::from(self.ox) + 8.0;
        let d1 = f64::from(self.oz) + 8.0;
        let d2 = 16.0 + hr * 2.0;
        if (x - d0).abs() > d2 || (z - d1).abs() > d2 {
            return false;
        }
        let k = ((x - hr).floor() as i32 - self.ox - 1).max(0);
        let l = ((x + hr).floor() as i32 - self.ox).min(15);
        let i1 = ((y - vr).floor() as i32 - 1).max(MIN_Y);
        let j1 = ((y + vr).floor() as i32 + 1).min(MIN_Y + GEN_DEPTH - 1);
        let k1 = ((z - hr).floor() as i32 - self.oz - 1).max(0);
        let l1 = ((z + hr).floor() as i32 - self.oz).min(15);
        let mut any = false;
        for i2 in k..=l {
            let d3 = (f64::from(self.ox + i2) + 0.5 - x) / hr;
            for k2 in k1..=l1 {
                let d4 = (f64::from(self.oz + k2) + 0.5 - z) / hr;
                if d3 * d3 + d4 * d4 >= 1.0 {
                    continue;
                }
                let mut grass = false;
                let mut i3 = j1;
                while i3 > i1 {
                    let d5 = (f64::from(i3) - 0.5 - y) / vr;
                    let bit = index(i2, i3, k2);
                    if !skip(d3, d5, d4, i3) && self.mask[bit >> 6] & (1 << (bit & 63)) == 0 {
                        self.mask[bit >> 6] |= 1 << (bit & 63);
                        any |= self.carve_block(i2, i3, k2, &mut grass);
                    }
                    i3 -= 1;
                }
            }
        }
        any
    }

    // ----------------------------------------------------------------------------- caves

    #[allow(clippy::too_many_arguments)]
    fn cave_tunnel(
        &mut self,
        seed: i64,
        mut x: f64,
        mut y: f64,
        mut z: f64,
        h_mult: f64,
        v_mult: f64,
        thickness: f32,
        mut yaw: f32,
        mut pitch: f32,
        branch_index: i32,
        branch_count: i32,
        y_scale: f64,
        floor_level: f64,
    ) {
        let mut rng = JavaRandom::new(seed);
        let i = rng.next_int_bound(branch_count / 2) + branch_count / 4;
        let flag = rng.next_int_bound(6) == 0;
        let mut f = 0.0_f32;
        let mut f1 = 0.0_f32;
        for j in branch_index..branch_count {
            let d0 = 1.5 + f64::from(mth_sin(std::f32::consts::PI * j as f32 / branch_count as f32) * thickness);
            let d1 = d0 * y_scale;
            let f2 = mth_cos(pitch);
            x += f64::from(mth_cos(yaw) * f2);
            y += f64::from(mth_sin(pitch));
            z += f64::from(mth_sin(yaw) * f2);
            pitch *= if flag { 0.92 } else { 0.7 };
            pitch += f1 * 0.1;
            yaw += f * 0.1;
            f1 *= 0.9;
            f *= 0.75;
            f1 += (rng.next_float() - rng.next_float()) * rng.next_float() * 2.0;
            f += (rng.next_float() - rng.next_float()) * rng.next_float() * 4.0;
            if j == i && thickness > 1.0 {
                let s1 = rng.next_long();
                let t1 = rng.next_float() * 0.5 + 0.5;
                self.cave_tunnel(
                    s1, x, y, z, h_mult, v_mult, t1, yaw - std::f32::consts::FRAC_PI_2, pitch / 3.0, j, branch_count,
                    1.0, floor_level,
                );
                let s2 = rng.next_long();
                let t2 = rng.next_float() * 0.5 + 0.5;
                self.cave_tunnel(
                    s2, x, y, z, h_mult, v_mult, t2, yaw + std::f32::consts::FRAC_PI_2, pitch / 3.0, j, branch_count,
                    1.0, floor_level,
                );
                return;
            }
            if rng.next_int_bound(4) != 0 {
                if !self.can_reach(x, z, j, branch_count, thickness) {
                    return;
                }
                self.carve_ellipsoid(x, y, z, d0 * h_mult, d1 * v_mult, &|rx, ry, rz, _| {
                    ry <= floor_level || rx * rx + ry * ry + rz * rz >= 1.0
                });
            }
        }
    }

    fn carve_cave(&mut self, rng: &mut JavaRandom, src: (i32, i32)) {
        let cfg = self.cfg.clone();
        let Kind::Cave { y_scale, h_mult, v_mult, floor } = &cfg.kind else { return };
        let i = (4 * 2 - 1) * 16;
        let a = rng.next_int_bound(15) + 1;
        let b = rng.next_int_bound(a) + 1;
        let j = rng.next_int_bound(b);
        // (`nextInt` arguments are evaluated innermost first, as in Java.)
        for _ in 0..j {
            let d0 = f64::from(src.0 * 16 + rng.next_int_bound(16));
            let d1 = f64::from(cfg.y.sample(rng, MIN_Y, HEIGHT));
            let d2 = f64::from(src.1 * 16 + rng.next_int_bound(16));
            let d3 = f64::from(h_mult.sample(rng));
            let d4 = f64::from(v_mult.sample(rng));
            let d5 = f64::from(floor.sample(rng));
            let mut l = 1;
            if rng.next_int_bound(4) == 0 {
                let d6 = f64::from(y_scale.sample(rng));
                let f1 = 1.0 + rng.next_float() * 6.0;
                // createRoom
                let r = 1.5 + f64::from(mth_sin(std::f32::consts::FRAC_PI_2) * f1);
                self.carve_ellipsoid(d0 + 1.0, d1, d2, r, r * d6, &|rx, ry, rz, _| {
                    ry <= d5 || rx * rx + ry * ry + rz * rz >= 1.0
                });
                l += rng.next_int_bound(4);
            }
            for _ in 0..l {
                let yaw = rng.next_float() * (std::f32::consts::PI * 2.0);
                let pitch = (rng.next_float() - 0.5) / 4.0;
                let mut thickness = rng.next_float() * 2.0 + rng.next_float();
                if rng.next_int_bound(10) == 0 {
                    thickness *= rng.next_float() * rng.next_float() * 3.0 + 1.0;
                }
                let i1 = i - rng.next_int_bound(i / 4);
                let seed = rng.next_long();
                self.cave_tunnel(seed, d0, d1, d2, d3, d4, thickness, yaw, pitch, 0, i1, 1.0, d5);
            }
        }
    }

    // --------------------------------------------------------------------------- canyons

    fn carve_canyon(&mut self, rng: &mut JavaRandom, src: (i32, i32)) {
        let cfg = self.cfg.clone();
        let Kind::Canyon { y_scale, v_rotation, thickness, distance_factor, .. } = &cfg.kind else { return };
        let i = (4 * 2 - 1) * 16;
        let d0 = f64::from(src.0 * 16 + rng.next_int_bound(16));
        let j = cfg.y.sample(rng, MIN_Y, HEIGHT);
        let d1 = f64::from(j);
        let d2 = f64::from(src.1 * 16 + rng.next_int_bound(16));
        let yaw = rng.next_float() * (std::f32::consts::PI * 2.0);
        let pitch = v_rotation.sample(rng);
        let d3 = f64::from(y_scale.sample(rng));
        let f2 = thickness.sample(rng);
        let k = (i as f32 * distance_factor.sample(rng)) as i32;
        let seed = rng.next_long();
        self.canyon(seed, d0, d1, d2, f2, yaw, pitch, 0, k, d3);
    }

    #[allow(clippy::too_many_arguments)]
    fn canyon(
        &mut self,
        seed: i64,
        mut x: f64,
        mut y: f64,
        mut z: f64,
        thickness: f32,
        mut yaw: f32,
        mut pitch: f32,
        branch_index: i32,
        branch_count: i32,
        y_scale: f64,
    ) {
        let cfg = self.cfg.clone();
        let Kind::Canyon { h_radius_factor, v_center, v_default, smoothness, .. } = &cfg.kind else { return };
        let (v_center, v_default, smoothness) = (*v_center, *v_default, *smoothness);
        let mut rng = JavaRandom::new(seed);
        let mut widths = vec![0.0_f32; GEN_DEPTH as usize];
        let mut f = 1.0_f32;
        for (j, w) in widths.iter_mut().enumerate() {
            if j == 0 || rng.next_int_bound(smoothness) == 0 {
                f = 1.0 + rng.next_float() * rng.next_float();
            }
            *w = f * f;
        }
        let mut f_yaw = 0.0_f32;
        let mut f_pitch = 0.0_f32;
        for i in branch_index..branch_count {
            let mut d0 = 1.5 + f64::from(mth_sin(i as f32 * std::f32::consts::PI / branch_count as f32) * thickness);
            let mut d1 = d0 * y_scale;
            d0 *= f64::from(h_radius_factor.sample(&mut rng));
            // updateVerticalRadius
            let t = 1.0 - (0.5 - i as f32 / branch_count as f32).abs() * 2.0;
            let f1 = v_default + v_center * t;
            d1 = f64::from(f1) * d1 * f64::from(rng.float_between(0.75, 1.0));
            let f2 = mth_cos(pitch);
            let f3 = mth_sin(pitch);
            x += f64::from(mth_cos(yaw) * f2);
            y += f64::from(f3);
            z += f64::from(mth_sin(yaw) * f2);
            pitch *= 0.7;
            pitch += f_pitch * 0.05;
            yaw += f_yaw * 0.05;
            f_pitch *= 0.8;
            f_yaw *= 0.5;
            f_pitch += (rng.next_float() - rng.next_float()) * rng.next_float() * 2.0;
            f_yaw += (rng.next_float() - rng.next_float()) * rng.next_float() * 4.0;
            if rng.next_int_bound(4) != 0 {
                if !self.can_reach(x, z, i, branch_count, thickness) {
                    return;
                }
                let w = &widths;
                self.carve_ellipsoid(x, y, z, d0, d1, &|rx, ry, rz, yy| {
                    (rx * rx + rz * rz) * f64::from(w[(yy - MIN_Y - 1) as usize]) + ry * ry / 6.0 >= 1.0
                });
            }
        }
    }
}

/// Carves caves and canyons into a chunk (`data` indexed `(y_idx << 8) | (z << 4) | x`).
/// Returns whether anything was carved.
pub fn carve_chunk(data: &mut [u16], cx: i32, cz: i32, seed: i64) -> bool {
    let list: Vec<String> = match shared_carvers() {
        Some(l) => l.clone(),
        None => return false,
    };
    let carvers: Vec<Arc<CarverConfig>> = list.iter().filter_map(|n| carver_config(n)).collect();
    if carvers.is_empty() {
        return false;
    }
    let r = router();
    let (ox, oz) = (cx * 16, cz * 16);
    let mut ctx = r.density.new_ctx();
    let mut aquifer = Aquifer::new(r.aquifer_factory);
    aquifer.init_for_chunk(&r, &mut ctx, ox, oz);
    r.density.prepare_chunk(&mut ctx, ox, oz);
    let mut state = Carving {
        data,
        router: &r,
        ox,
        oz,
        mask: vec![0_u64; (HEIGHT as usize * 256).div_ceil(64)],
        aquifer,
        ctx,
        cfg: carvers[0].clone(),
        lava_y: MIN_Y + 8,
        carved: false,
    };
    let mut rng = JavaRandom::new(0);
    for dz in -8..=8 {
        for dx in -8..=8 {
            let src = (cx + dx, cz + dz);
            for (i, cfg) in carvers.iter().enumerate() {
                rng.set_large_feature_seed(seed.wrapping_add(i as i64), src.0, src.1);
                if !cfg.is_start_chunk(&mut rng) {
                    continue;
                }
                state.cfg = cfg.clone();
                state.lava_y = cfg.lava_level.resolve(MIN_Y, HEIGHT);
                match cfg.kind {
                    Kind::Cave { .. } => state.carve_cave(&mut rng, src),
                    Kind::Canyon { .. } => state.carve_canyon(&mut rng, src),
                }
            }
        }
    }
    let carved = state.carved;
    r.density.end_chunk(&mut state.ctx);
    carved
}
