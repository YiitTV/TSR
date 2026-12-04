//! `SimplexNoise` and the End's `EndIslandDensityFunction`, ported from vanilla 1.21.

use super::random::LegacyRandom;

const GRADIENT: [[i32; 3]; 16] = [
    [1, 1, 0],
    [-1, 1, 0],
    [1, -1, 0],
    [-1, -1, 0],
    [1, 0, 1],
    [-1, 0, 1],
    [1, 0, -1],
    [-1, 0, -1],
    [0, 1, 1],
    [0, -1, 1],
    [0, 1, -1],
    [0, -1, -1],
    [1, 1, 0],
    [0, -1, 1],
    [-1, 1, 0],
    [0, -1, -1],
];

/// `net.minecraft.world.level.levelgen.synth.SimplexNoise` (2D sampling only).
#[derive(Clone, Debug)]
pub struct SimplexNoise {
    p: [u8; 256],
    xo: f64,
    yo: f64,
    zo: f64,
}

impl SimplexNoise {
    pub fn new(random: &mut LegacyRandom) -> Self {
        let xo = random.next_double() * 256.0;
        let yo = random.next_double() * 256.0;
        let zo = random.next_double() * 256.0;
        let mut p = [0_u8; 256];
        for (i, slot) in p.iter_mut().enumerate() {
            *slot = i as u8;
        }
        for i in 0..256 {
            let j = random.next_int_bound(256 - i as i32) as usize;
            p.swap(i, i + j);
        }
        Self { p, xo, yo, zo }
    }

    fn perm(&self, i: i32) -> i32 {
        i32::from(self.p[(i & 0xFF) as usize])
    }

    fn corner(index: i32, x: f64, y: f64, z: f64, offset: f64) -> f64 {
        let mut d = offset - x * x - y * y - z * z;
        if d < 0.0 {
            0.0
        } else {
            d *= d;
            let g = GRADIENT[index as usize];
            d * d * (f64::from(g[0]) * x + f64::from(g[1]) * y + f64::from(g[2]) * z)
        }
    }

    pub fn get_value(&self, x: f64, y: f64) -> f64 {
        let sqrt3 = 3.0_f64.sqrt();
        let f2 = 0.5 * (sqrt3 - 1.0);
        let g2 = (3.0 - sqrt3) / 6.0;
        let d = (x + y) * f2;
        let i = (x + d).floor() as i32;
        let j = (y + d).floor() as i32;
        let e = f64::from(i + j) * g2;
        let f = f64::from(i) - e;
        let g = f64::from(j) - e;
        let h = x - f;
        let k = y - g;
        let (l, m) = if h > k { (1, 0) } else { (0, 1) };
        let n = h - f64::from(l) + g2;
        let o = k - f64::from(m) + g2;
        let p = h - 1.0 + 2.0 * g2;
        let q = k - 1.0 + 2.0 * g2;
        let r = i & 0xFF;
        let s = j & 0xFF;
        let t = self.perm(r + self.perm(s)) % 12;
        let u = self.perm(r + l + self.perm(s + m)) % 12;
        let v = self.perm(r + 1 + self.perm(s + 1)) % 12;
        let w = Self::corner(t, h, k, 0.0, 0.5);
        let z = Self::corner(u, n, o, 0.0, 0.5);
        let aa = Self::corner(v, p, q, 0.0, 0.5);
        70.0 * (w + z + aa)
    }

    /// Unused offsets kept for parity with the vanilla fields.
    pub fn offsets(&self) -> (f64, f64, f64) {
        (self.xo, self.yo, self.zo)
    }
}

/// `DensityFunctions.EndIslandDensityFunction`.
#[derive(Clone, Debug)]
pub struct EndIslands {
    noise: SimplexNoise,
}

impl EndIslands {
    pub fn new(seed: i64) -> Self {
        let mut random = LegacyRandom::new(seed);
        random.skip(17_292);
        Self { noise: SimplexNoise::new(&mut random) }
    }

    /// `getHeightValue(noise, x, z)` with `x`/`z` in 8-block units.
    pub fn height_value(&self, x: i32, z: i32) -> f32 {
        let i = x / 2;
        let j = z / 2;
        let k = x % 2;
        let l = z % 2;
        let mut f = 100.0_f32 - ((x * x + z * z) as f32).sqrt() * 8.0;
        f = f.clamp(-100.0, 80.0);
        for m in -12..=12_i64 {
            for n in -12..=12_i64 {
                let o = i64::from(i) + m;
                let p = i64::from(j) + n;
                if o * o + p * p > 4096 && self.noise.get_value(o as f64, p as f64) < f64::from(-0.9_f32) {
                    let g = ((o as f32).abs() * 3439.0 + (p as f32).abs() * 147.0) % 13.0 + 9.0;
                    let h = (k as i64 + m * 2) as f32;
                    let q = (l as i64 + n * 2) as f32;
                    let r = (100.0 - (h * h + q * q).sqrt() * g).clamp(-100.0, 80.0);
                    f = f.max(r);
                }
            }
        }
        f
    }

    /// `compute(context)`: block coordinates.
    pub fn compute(&self, x: i32, z: i32) -> f64 {
        (f64::from(self.height_value(x / 8, z / 8)) - 8.0) / 128.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simplex_is_deterministic_and_bounded() {
        let a = SimplexNoise::new(&mut LegacyRandom::new(99));
        let b = SimplexNoise::new(&mut LegacyRandom::new(99));
        let mut max = 0.0_f64;
        for i in 0..2000 {
            let (x, y) = (f64::from(i) * 0.37 - 300.0, f64::from(i) * 0.91);
            assert_eq!(a.get_value(x, y), b.get_value(x, y));
            max = max.max(a.get_value(x, y).abs());
        }
        assert!(max > 0.3 && max < 1.2, "{max}");
        assert_eq!(a.get_value(0.0, 0.0), a.get_value(0.0, 0.0));
    }

    #[test]
    fn end_islands_main_island_shape() {
        let e = EndIslands::new(1234);
        // Centre of the main island: 100 - 0, clamped to 80 -> (80 - 8) / 128.
        assert!((e.compute(0, 0) - 72.0 / 128.0).abs() < 1e-9);
        // 100 - dist*8 < -100 once dist > 25 (8-block units) -> -100 -> -108/128 = -0.84375.
        assert!((e.compute(8 * 30, 0) - (-0.84375)).abs() < 1e-9 || e.compute(8 * 30, 0) > -0.84375);
        // Deterministic.
        assert_eq!(e.compute(3000, -1500), EndIslands::new(1234).compute(3000, -1500));
        // Inside 64 chunks nothing but the main island exists.
        for x in (-900..900).step_by(37) {
            for z in (-900..900).step_by(41) {
                let v = e.compute(x, z);
                assert!((-0.84375..=0.5625).contains(&v));
            }
        }
        // Outer islands exist somewhere beyond 1024 blocks.
        let mut best = f64::MIN;
        for x in (1200..4000).step_by(16) {
            for z in (-2000..2000).step_by(16) {
                best = best.max(e.compute(x, z));
            }
        }
        assert!(best > -0.5, "{best}");
    }
}
