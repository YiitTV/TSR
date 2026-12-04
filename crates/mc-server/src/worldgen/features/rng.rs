//! `java.util.Random` / `LegacyRandomSource` (the generator behind `WorldgenRandom`), the
//! vanilla seeding helpers (`setDecorationSeed`, `setFeatureSeed`, `setLargeFeatureSeed`), the
//! `Mth` sine table and the simplex noise used by the biome temperature / feature count noise.

use std::sync::OnceLock;

const MASK: u64 = (1 << 48) - 1;

#[derive(Clone, Debug)]
pub struct JavaRandom {
    seed: u64,
    next_gaussian: Option<f64>,
}

impl JavaRandom {
    pub fn new(seed: i64) -> Self {
        let mut r = Self { seed: 0, next_gaussian: None };
        r.set_seed(seed);
        r
    }

    pub fn set_seed(&mut self, seed: i64) {
        self.seed = (seed as u64 ^ 0x5_DEEC_E66D) & MASK;
        self.next_gaussian = None;
    }

    fn next(&mut self, bits: u32) -> i32 {
        self.seed = (self.seed.wrapping_mul(0x5_DEEC_E66D).wrapping_add(0xB)) & MASK;
        (self.seed >> (48 - bits)) as i64 as i32
    }

    pub fn next_int(&mut self) -> i32 {
        self.next(32)
    }

    pub fn next_int_bound(&mut self, bound: i32) -> i32 {
        debug_assert!(bound > 0);
        if bound & (bound - 1) == 0 {
            return ((i64::from(bound) * i64::from(self.next(31))) >> 31) as i32;
        }
        loop {
            let bits = self.next(31);
            let value = bits % bound;
            if bits.wrapping_sub(value).wrapping_add(bound - 1) >= 0 {
                return value;
            }
        }
    }

    /// `Mth.randomBetweenInclusive` / `nextIntBetweenInclusive`.
    pub fn between(&mut self, min: i32, max: i32) -> i32 {
        self.next_int_bound(max - min + 1) + min
    }

    /// `Mth.nextInt(random, min, max)`: `min` when `min >= max`.
    pub fn next_int_range(&mut self, min: i32, max: i32) -> i32 {
        if min >= max { min } else { self.next_int_bound(max - min + 1) + min }
    }

    pub fn next_long(&mut self) -> i64 {
        (i64::from(self.next(32)) << 32).wrapping_add(i64::from(self.next(32)))
    }

    pub fn next_boolean(&mut self) -> bool {
        self.next(1) != 0
    }

    pub fn next_float(&mut self) -> f32 {
        self.next(24) as f32 * 5.960_464_5E-8_f32
    }

    pub fn next_double(&mut self) -> f64 {
        let hi = (self.next(26) as i64) << 27;
        (hi + i64::from(self.next(27))) as f64 * 1.110_223_024_625_156_5E-16
    }

    pub fn next_gaussian(&mut self) -> f64 {
        if let Some(g) = self.next_gaussian.take() {
            return g;
        }
        loop {
            let v1 = 2.0 * self.next_double() - 1.0;
            let v2 = 2.0 * self.next_double() - 1.0;
            let s = v1 * v1 + v2 * v2;
            if s < 1.0 && s != 0.0 {
                let m = (-2.0 * s.ln() / s).sqrt();
                self.next_gaussian = Some(v2 * m);
                return v1 * m;
            }
        }
    }

    pub fn consume(&mut self, n: usize) {
        for _ in 0..n {
            self.next_int();
        }
    }

    /// `Mth.randomBetween(random, min, max)` for floats.
    pub fn float_between(&mut self, min: f32, max: f32) -> f32 {
        self.next_float() * (max - min) + min
    }

    /// `WorldgenRandom.setDecorationSeed`.
    pub fn set_decoration_seed(&mut self, world_seed: i64, min_x: i32, min_z: i32) -> i64 {
        self.set_seed(world_seed);
        let l = self.next_long() | 1;
        let l1 = self.next_long() | 1;
        let s = (i64::from(min_x).wrapping_mul(l).wrapping_add(i64::from(min_z).wrapping_mul(l1))) ^ world_seed;
        self.set_seed(s);
        s
    }

    /// `WorldgenRandom.setFeatureSeed`.
    pub fn set_feature_seed(&mut self, decoration_seed: i64, index: i32, step: i32) {
        self.set_seed(decoration_seed.wrapping_add(i64::from(index)).wrapping_add(i64::from(10_000 * step)));
    }

    /// `WorldgenRandom.setLargeFeatureSeed` (carvers, structures).
    pub fn set_large_feature_seed(&mut self, seed: i64, cx: i32, cz: i32) {
        self.set_seed(seed);
        let l = self.next_long();
        let l1 = self.next_long();
        self.set_seed((i64::from(cx).wrapping_mul(l)) ^ (i64::from(cz).wrapping_mul(l1)) ^ seed);
    }
}

// ----------------------------------------------------------------------------- Mth

fn sin_table() -> &'static [f32; 65536] {
    static T: OnceLock<Box<[f32; 65536]>> = OnceLock::new();
    T.get_or_init(|| {
        let mut t = Box::new([0.0_f32; 65536]);
        for (i, v) in t.iter_mut().enumerate() {
            *v = (i as f64 * std::f64::consts::PI * 2.0 / 65536.0).sin() as f32;
        }
        t
    })
}

/// `Mth.sin` (vanilla lookup table).
pub fn mth_sin(x: f32) -> f32 {
    sin_table()[((x * 10430.378_f32) as i32 & 65535) as usize]
}

/// `Mth.cos`.
pub fn mth_cos(x: f32) -> f32 {
    sin_table()[((x * 10430.378_f32 + 16384.0_f32) as i32 & 65535) as usize]
}

// ----------------------------------------------------------------------------- simplex

const GRADIENT: [[i32; 3]; 12] = [
    [1, 1, 0], [-1, 1, 0], [1, -1, 0], [-1, -1, 0], [1, 0, 1], [-1, 0, 1],
    [1, 0, -1], [-1, 0, -1], [0, 1, 1], [0, -1, 1], [0, 1, -1], [0, -1, -1],
];

pub struct SimplexNoise {
    p: [u8; 256],
    pub xo: f64,
    pub yo: f64,
    pub zo: f64,
}

impl SimplexNoise {
    pub fn new(random: &mut JavaRandom) -> Self {
        let xo = random.next_double() * 256.0;
        let yo = random.next_double() * 256.0;
        let zo = random.next_double() * 256.0;
        let mut p = [0_u8; 256];
        for (i, v) in p.iter_mut().enumerate() {
            *v = i as u8;
        }
        for i in 0..256 {
            let j = random.next_int_bound(256 - i as i32) as usize;
            p.swap(i, j + i);
        }
        Self { p, xo, yo, zo }
    }

    fn perm(&self, i: i32) -> i32 {
        i32::from(self.p[(i & 255) as usize])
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

    pub fn value2d(&self, x: f64, y: f64) -> f64 {
        let f2 = 0.5 * (3.0_f64.sqrt() - 1.0);
        let g2 = (3.0 - 3.0_f64.sqrt()) / 6.0;
        let d0 = (x + y) * f2;
        let i = (x + d0).floor() as i32;
        let j = (y + d0).floor() as i32;
        let d1 = f64::from(i + j) * g2;
        let (d4, d5) = (x - (f64::from(i) - d1), y - (f64::from(j) - d1));
        let (k, l) = if d4 > d5 { (1, 0) } else { (0, 1) };
        let d6 = d4 - f64::from(k) + g2;
        let d7 = d5 - f64::from(l) + g2;
        let d8 = d4 - 1.0 + 2.0 * g2;
        let d9 = d5 - 1.0 + 2.0 * g2;
        let i1 = i & 255;
        let j1 = j & 255;
        let k1 = self.perm(i1 + self.perm(j1)) % 12;
        let l1 = self.perm(i1 + k + self.perm(j1 + l)) % 12;
        let i2 = self.perm(i1 + 1 + self.perm(j1 + 1)) % 12;
        let a = Self::corner(k1, d4, d5, 0.0, 0.5);
        let b = Self::corner(l1, d6, d7, 0.0, 0.5);
        let c = Self::corner(i2, d8, d9, 0.0, 0.5);
        70.0 * (a + b + c)
    }
}

/// `PerlinSimplexNoise` (2D use only: biome temperature, feature count noise).
pub struct PerlinSimplex {
    levels: Vec<Option<SimplexNoise>>,
    freq: f64,
    value: f64,
}

impl PerlinSimplex {
    pub fn new(random: &mut JavaRandom, octaves: &[i32]) -> Self {
        let first = *octaves.iter().min().unwrap();
        let last = *octaves.iter().max().unwrap();
        let l = (last - first + 1) as usize;
        let simplex = SimplexNoise::new(random);
        let mut levels: Vec<Option<SimplexNoise>> = (0..l).map(|_| None).collect();
        let i1 = last;
        let mut main = Some(simplex);
        if last >= 0 && (last as usize) < l && octaves.contains(&0) {
            levels[last as usize] = main.take();
        }
        let main_ref = main;
        for j1 in (last + 1)..l as i32 {
            if octaves.contains(&(i1 - j1)) {
                levels[j1 as usize] = Some(SimplexNoise::new(random));
            } else {
                random.consume(262);
            }
        }
        if last > 0 {
            // Vanilla seeds the remaining (high frequency) octaves from the base simplex.
            let base = levels[last as usize].as_ref().or(main_ref.as_ref());
            if let Some(b) = base {
                let k = (b.value2d(b.xo, b.yo) * 9.223_372_036_854_776E18) as i64;
                let mut r1 = JavaRandom::new(k);
                for j2 in (0..i1).rev() {
                    if octaves.contains(&(i1 - j2)) {
                        levels[j2 as usize] = Some(SimplexNoise::new(&mut r1));
                    } else {
                        r1.consume(262);
                    }
                }
            }
        }
        Self { levels, freq: 2.0_f64.powi(last), value: 1.0 / (2.0_f64.powi(l as i32) - 1.0) }
    }

    pub fn value(&self, x: f64, y: f64, offsets: bool) -> f64 {
        let (mut sum, mut f, mut v) = (0.0, self.freq, self.value);
        for level in self.levels.iter().flatten() {
            let (ox, oy) = if offsets { (level.xo, level.yo) } else { (0.0, 0.0) };
            sum += level.value2d(x * f + ox, y * f + oy) * v;
            f /= 2.0;
            v *= 2.0;
        }
        sum
    }
}

/// `Biome.BIOME_INFO_NOISE` (seed 2345, octave 0).
pub fn biome_info_noise() -> &'static PerlinSimplex {
    static N: OnceLock<PerlinSimplex> = OnceLock::new();
    N.get_or_init(|| PerlinSimplex::new(&mut JavaRandom::new(2345), &[0]))
}

/// `Biome.TEMPERATURE_NOISE` (seed 1234, octave 0).
pub fn temperature_noise() -> &'static PerlinSimplex {
    static N: OnceLock<PerlinSimplex> = OnceLock::new();
    N.get_or_init(|| PerlinSimplex::new(&mut JavaRandom::new(1234), &[0]))
}

/// `Biome.FROZEN_TEMPERATURE_NOISE` (seed 3456, octaves -2..0).
pub fn frozen_temperature_noise() -> &'static PerlinSimplex {
    static N: OnceLock<PerlinSimplex> = OnceLock::new();
    N.get_or_init(|| PerlinSimplex::new(&mut JavaRandom::new(3456), &[-2, -1, 0]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn java_random_matches_known_values() {
        // java.util.Random(42): nextInt() = -1170105035, nextInt(10) sequence 0, 3.
        let mut r = JavaRandom::new(42);
        assert_eq!(r.next_int(), -1_170_105_035);
        let mut r = JavaRandom::new(42);
        assert_eq!(r.next_int_bound(10), 0);
        assert_eq!(r.next_int_bound(10), 3);
        // new Random(0).nextLong() = -4962768465676381896, nextDouble (fresh) = 0.730967787376657
        assert_eq!(JavaRandom::new(0).next_long(), -4_962_768_465_676_381_896);
        let d = JavaRandom::new(0).next_double();
        assert!((d - 0.730_967_787_376_657).abs() < 1e-15, "{d}");
        // new Random(0).nextGaussian() = 0.8025330637390305
        let g = JavaRandom::new(0).next_gaussian();
        assert!((g - 0.802_533_063_739_030_5).abs() < 1e-12, "{g}");
        // new Random(0).nextFloat() = 0.73096776, nextBoolean() = true
        assert_eq!(JavaRandom::new(0).next_float(), 0.730_967_76_f32);
        assert!(JavaRandom::new(0).next_boolean());
    }

    #[test]
    fn decoration_seed_for_a_known_world_seed() {
        // Hand computed with java.util.Random math (see the derivation in the tests of the
        // reference port): seed 0 -> two nextLong() values, mixed with the chunk origin.
        let mut r = JavaRandom::new(0);
        let a = r.next_long() | 1;
        let b = r.next_long() | 1;
        let expect = (16_i64.wrapping_mul(a).wrapping_add((-32_i64).wrapping_mul(b))) ^ 0;
        let mut r2 = JavaRandom::new(99);
        assert_eq!(r2.set_decoration_seed(0, 16, -32), expect);
        // Literal values computed with an independent java.util.Random port.
        assert_eq!(expect, -31_007_559_772_603_472);
        assert_eq!(JavaRandom::new(0).set_decoration_seed(123_456_789, -48, 64), 6_845_315_078_195_867_909);
        // The generator is left seeded with that value.
        let mut fresh = JavaRandom::new(expect);
        assert_eq!(r2.next_long(), fresh.next_long());
        // Feature seeds differ per index and step.
        let mut f1 = JavaRandom::new(1);
        let mut f2 = JavaRandom::new(1);
        f1.set_feature_seed(expect, 3, 6);
        f2.set_feature_seed(expect, 3, 7);
        assert_ne!(f1.next_long(), f2.next_long());
        f1.set_feature_seed(expect, 3, 6);
        assert_eq!(f1.next_long(), JavaRandom::new(expect + 3 + 60_000).next_long());
    }

    #[test]
    fn sine_table_and_simplex() {
        assert!((mth_sin(1.0) - 1.0_f32.sin()).abs() < 1e-3);
        assert!((mth_cos(1.0) - 1.0_f32.cos()).abs() < 1e-3);
        let n = biome_info_noise();
        let mut min = 1.0_f64;
        let mut max = -1.0_f64;
        for i in 0..200 {
            let v = n.value(f64::from(i) * 0.37, f64::from(i) * 0.11 - 5.0, false);
            min = min.min(v);
            max = max.max(v);
        }
        assert!(min < -0.05 && max > 0.05 && min > -1.1 && max < 1.1, "{min} {max}");
        assert_eq!(n.value(1.5, 2.5, false), n.value(1.5, 2.5, false));
    }
}
