//! Port of vanilla `NoiseBasedAquifer` (fluid pockets, sea level water, deep lava) and the
//! ore-vein filler (`OreVeinifier`). Fluid update scheduling flags are not tracked.

use std::collections::HashMap;

use super::density::Ctx;
use super::random::XoroshiroFactory;
use super::NoiseRouter;

const SEA_LEVEL: i32 = 63;
const LAVA_LEVEL: i32 = -54;
const DISABLED: i32 = -1_000_000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Fluid {
    Water,
    Lava,
}

#[derive(Clone, Copy, Debug)]
struct Status {
    level: i32,
    fluid: Fluid,
}

impl Status {
    /// Fluid at `y`, `None` = air.
    fn at(&self, y: i32) -> Option<Fluid> {
        (y < self.level).then_some(self.fluid)
    }
}

/// Result of the material rule for one block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Substance {
    /// Not decided: solid default block (or ore vein).
    Default,
    Air,
    Fluid(Fluid),
}

fn global_fluid(y: i32) -> Status {
    if y < LAVA_LEVEL.min(SEA_LEVEL) {
        Status { level: LAVA_LEVEL, fluid: Fluid::Lava }
    } else {
        Status { level: SEA_LEVEL, fluid: Fluid::Water }
    }
}

fn similarity(a: i32, b: i32) -> f64 {
    1.0 - f64::from(b - a) / 25.0
}

pub struct Aquifer {
    locations: HashMap<(i32, i32, i32), (i32, i32, i32)>,
    statuses: HashMap<(i32, i32, i32), Status>,
    surface: HashMap<(i32, i32), i32>,
    factory: XoroshiroFactory,
    /// Blocks higher than this (and at or above sea level) are always air.
    pub air_above: i32,
}

impl Aquifer {
    pub fn new(factory: XoroshiroFactory) -> Self {
        Self { locations: HashMap::new(), statuses: HashMap::new(), surface: HashMap::new(), factory, air_above: i32::MAX }
    }

    /// `NoiseChunk.preliminarySurfaceLevel`: snapped to the quart grid.
    pub fn preliminary_surface(&mut self, r: &NoiseRouter, c: &mut Ctx, x: i32, z: i32) -> i32 {
        let key = (x >> 2, z >> 2);
        if let Some(&v) = self.surface.get(&key) {
            return v;
        }
        let v = r.density.eval(r.ids.preliminary_surface_level, c, key.0 << 2, 0, key.1 << 2) as i32;
        self.surface.insert(key, v);
        v
    }

    /// Computes `air_above` for a chunk: no aquifer center can see fluid above it.
    pub fn init_for_chunk(&mut self, r: &NoiseRouter, c: &mut Ctx, base_x: i32, base_z: i32) {
        let mut max = i32::MIN;
        let mut x = base_x - 24;
        while x <= base_x + 16 + 40 {
            let mut z = base_z - 24;
            while z <= base_z + 16 + 40 {
                max = max.max(self.preliminary_surface(r, c, x, z));
                z += 4;
            }
            x += 4;
        }
        self.air_above = (max + 42).max(SEA_LEVEL);
    }

    pub fn compute_substance(&mut self, r: &NoiseRouter, c: &mut Ctx, x: i32, y: i32, z: i32, density: f64) -> Substance {
        if density > 0.0 {
            return Substance::Default;
        }
        if y > self.air_above {
            return Substance::Air;
        }
        let global = global_fluid(y);
        if global.at(y) == Some(Fluid::Lava) {
            return Substance::Fluid(Fluid::Lava);
        }
        let grid_x = (x - 5).div_euclid(16);
        let grid_y = (y + 1).div_euclid(12);
        let grid_z = (z - 5).div_euclid(16);
        let mut dist = [i32::MAX; 3];
        let mut pos = [(0, 0, 0); 3];
        for dx in 0..=1 {
            for dy in -1..=1 {
                for dz in 0..=1 {
                    let g = (grid_x + dx, grid_y + dy, grid_z + dz);
                    let loc = *self.locations.entry(g).or_insert_with(|| {
                        let mut rng = self.factory.at(g.0, g.1, g.2);
                        let a = rng.next_int_bound(10);
                        let b = rng.next_int_bound(9);
                        let d = rng.next_int_bound(10);
                        (g.0 * 16 + a, g.1 * 12 + b, g.2 * 16 + d)
                    });
                    let (ddx, ddy, ddz) = (loc.0 - x, loc.1 - y, loc.2 - z);
                    let d = ddx * ddx + ddy * ddy + ddz * ddz;
                    if dist[0] >= d {
                        dist[2] = dist[1];
                        pos[2] = pos[1];
                        dist[1] = dist[0];
                        pos[1] = pos[0];
                        dist[0] = d;
                        pos[0] = loc;
                    } else if dist[1] >= d {
                        dist[2] = dist[1];
                        pos[2] = pos[1];
                        dist[1] = d;
                        pos[1] = loc;
                    } else if dist[2] >= d {
                        dist[2] = d;
                        pos[2] = loc;
                    }
                }
            }
        }
        let s1 = self.status(r, c, pos[0]);
        let sim12 = similarity(dist[0], dist[1]);
        let state = match s1.at(y) {
            Some(f) => Substance::Fluid(f),
            None => Substance::Air,
        };
        if sim12 <= 0.0 {
            return state;
        }
        if state == Substance::Fluid(Fluid::Water) && global_fluid(y - 1).at(y - 1) == Some(Fluid::Lava) {
            return state;
        }
        let mut barrier = f64::NAN;
        let s2 = self.status(r, c, pos[1]);
        let p12 = sim12 * pressure(r, c, &mut barrier, x, y, z, &s1, &s2);
        if density + p12 > 0.0 {
            return Substance::Default;
        }
        let s3 = self.status(r, c, pos[2]);
        let sim13 = similarity(dist[0], dist[2]);
        if sim13 > 0.0 {
            let p13 = sim12 * sim13 * pressure(r, c, &mut barrier, x, y, z, &s1, &s3);
            if density + p13 > 0.0 {
                return Substance::Default;
            }
        }
        let sim23 = similarity(dist[1], dist[2]);
        if sim23 > 0.0 {
            let p23 = sim12 * sim23 * pressure(r, c, &mut barrier, x, y, z, &s2, &s3);
            if density + p23 > 0.0 {
                return Substance::Default;
            }
        }
        state
    }

    fn status(&mut self, r: &NoiseRouter, c: &mut Ctx, p: (i32, i32, i32)) -> Status {
        if let Some(s) = self.statuses.get(&p) {
            return *s;
        }
        let s = self.compute_fluid(r, c, p.0, p.1, p.2);
        self.statuses.insert(p, s);
        s
    }

    fn compute_fluid(&mut self, r: &NoiseRouter, c: &mut Ctx, x: i32, y: i32, z: i32) -> Status {
        const OFFSETS: [(i32, i32); 5] = [(0, 0), (-2, -1), (-1, -1), (0, -1), (1, -1)];
        let global = global_fluid(y);
        let mut min_surface = i32::MAX;
        let max_y = y + 12;
        let min_y = y - 12;
        let mut surface_above = false;
        for (ox, oz) in OFFSETS {
            let sx = x + ox * 16;
            let sz = z + oz * 16;
            let surface = self.preliminary_surface(r, c, sx, sz);
            let sp8 = surface + 8;
            let first = ox == 0 && oz == 0;
            if first && min_y > sp8 {
                return global;
            }
            let above = max_y > sp8;
            if above || first {
                let g = global_fluid(sp8);
                if g.at(sp8).is_some() {
                    if first {
                        surface_above = true;
                    }
                    if above {
                        return g;
                    }
                }
            }
            min_surface = min_surface.min(surface);
        }
        let level = self.surface_level(r, c, x, y, z, &global, min_surface, surface_above);
        let mut fluid = global.fluid;
        if level <= -10 && level != DISABLED {
            let lava = r.density.eval(r.ids.lava, c, x.div_euclid(64), y.div_euclid(40), z.div_euclid(64));
            if lava.abs() > 0.3 {
                fluid = Fluid::Lava;
            }
        }
        Status { level, fluid }
    }

    #[allow(clippy::too_many_arguments)]
    fn surface_level(&mut self, r: &NoiseRouter, c: &mut Ctx, x: i32, y: i32, z: i32, global: &Status, min_surface: i32, surface_above: bool) -> i32 {
        let erosion = r.density.eval(r.ids.erosion, c, x, y, z);
        let depth = r.density.eval(r.ids.depth, c, x, y, z);
        let (partial, full) = if erosion < -0.225 && depth > 0.9 {
            (-1.0, -1.0)
        } else {
            let dist = f64::from(min_surface + 8 - y);
            // clampedMap(dist, 0, 64, 1, 0)
            let f = if surface_above { (1.0 - dist / 64.0).clamp(0.0, 1.0) } else { 0.0 };
            let g = r.density.eval(r.ids.floodedness, c, x, y, z).clamp(-1.0, 1.0);
            let h = -0.3 + (1.0 - f) * 1.1;
            let k = -0.8 + (1.0 - f) * 1.2;
            (g - k, g - h)
        };
        if full > 0.0 {
            global.level
        } else if partial > 0.0 {
            let (cx, cy, cz) = (x.div_euclid(16), y.div_euclid(40), z.div_euclid(16));
            let spread = r.density.eval(r.ids.spread, c, cx, cy, cz) * 10.0;
            let quantized = (spread.floor() as i32).div_euclid(3) * 3;
            min_surface.min(cy * 40 + 20 + quantized)
        } else {
            DISABLED
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn pressure(r: &NoiseRouter, c: &mut Ctx, barrier: &mut f64, x: i32, y: i32, z: i32, a: &Status, b: &Status) -> f64 {
    let (fa, fb) = (a.at(y), b.at(y));
    if (fa == Some(Fluid::Lava) && fb == Some(Fluid::Water)) || (fa == Some(Fluid::Water) && fb == Some(Fluid::Lava)) {
        return 2.0;
    }
    let diff = (a.level - b.level).abs();
    if diff == 0 {
        return 0.0;
    }
    let mid = 0.5 * f64::from(a.level + b.level);
    let off = f64::from(y) + 0.5 - mid;
    let half = f64::from(diff) / 2.0;
    let d3 = half - off.abs();
    let d = if off > 0.0 {
        if d3 > 0.0 { d3 / 1.5 } else { d3 / 2.5 }
    } else {
        let d4 = 3.0 + d3;
        if d4 > 0.0 { d4 / 3.0 } else { d4 / 10.0 }
    };
    let bn = if !(-2.0..=2.0).contains(&d) {
        0.0
    } else {
        if barrier.is_nan() {
            *barrier = r.density.eval(r.ids.barrier, c, x, y, z);
        }
        *barrier
    };
    2.0 * (bn + d)
}

/// `OreVeinifier`: returns the vein block for a position, if any.
pub fn vein_block(r: &NoiseRouter, c: &mut Ctx, x: i32, y: i32, z: i32) -> Option<u32> {
    if !(-60..51).contains(&y) {
        return None;
    }
    let toggle = r.density.eval(r.ids.vein_toggle, c, x, y, z);
    let e = toggle.abs();
    if e < 0.4 {
        return None;
    }
    let copper = toggle > 0.0;
    let (min_y, max_y) = if copper { (0, 50) } else { (-60, -8) };
    let (i, j) = (max_y - y, y - min_y);
    if i < 0 || j < 0 {
        return None;
    }
    let k = f64::from(i.min(j));
    let f = -0.2 + (k / 20.0).clamp(0.0, 1.0) * 0.2;
    if e + f < f64::from(0.4_f32) {
        return None;
    }
    let mut rng = r.ore_factory.at(x, y, z);
    if rng.next_float() <= 0.7 && r.density.eval(r.ids.vein_ridged, c, x, y, z) < 0.0 {
        let g = 0.1 + ((e - 0.4) / 0.2).clamp(0.0, 1.0) * 0.2;
        let b = &r.vein_blocks;
        if f64::from(rng.next_float()) < g && r.density.eval(r.ids.vein_gap, c, x, y, z) > -0.3 {
            let raw = rng.next_float() < 0.02;
            return Some(match (copper, raw) {
                (true, true) => b.raw_copper,
                (true, false) => b.copper_ore,
                (false, true) => b.raw_iron,
                (false, false) => b.iron_ore,
            });
        }
        return Some(if copper { b.granite } else { b.tuff });
    }
    None
}
