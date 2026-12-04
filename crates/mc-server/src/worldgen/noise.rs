//! Vanilla Perlin-family noise: `ImprovedNoise`, `PerlinNoise`, `NormalNoise`, `BlendedNoise`.

use super::random::NoiseRng;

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

#[inline]
fn smoothstep(t: f64) -> f64 {
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

#[inline]
fn lerp(t: f64, a: f64, b: f64) -> f64 {
    a + t * (b - a)
}

#[inline]
pub fn wrap(value: f64) -> f64 {
    value - (value / 3.355_443_2e7 + 0.5).floor() * 3.355_443_2e7
}

#[derive(Clone, Debug)]
pub struct ImprovedNoise {
    p: [u8; 256],
    xo: f64,
    yo: f64,
    zo: f64,
}

impl ImprovedNoise {
    pub fn new<R: NoiseRng>(random: &mut R) -> Self {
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

    pub fn noise(&self, x: f64, y: f64, z: f64) -> f64 {
        self.noise_scaled(x, y, z, 0.0, 0.0)
    }

    pub fn noise_scaled(&self, x: f64, y: f64, z: f64, y_scale: f64, y_fudge: f64) -> f64 {
        let d = x + self.xo;
        let e = y + self.yo;
        let f = z + self.zo;
        let i = d.floor();
        let j = e.floor();
        let k = f.floor();
        let g = d - i;
        let h = e - j;
        let l = f - k;
        let o = if y_scale != 0.0 {
            let m = if y_fudge >= 0.0 && y_fudge < h { y_fudge } else { h };
            (m / y_scale + 1.0e-7).floor() * y_scale
        } else {
            0.0
        };
        self.sample_and_lerp(i as i32, j as i32, k as i32, g, h - o, l, h)
    }

    #[inline]
    fn perm(&self, i: i32) -> i32 {
        i32::from(self.p[(i & 255) as usize])
    }

    #[inline]
    fn grad_dot(hash: i32, x: f64, y: f64, z: f64) -> f64 {
        let g = &GRADIENT[(hash & 15) as usize];
        f64::from(g[0]) * x + f64::from(g[1]) * y + f64::from(g[2]) * z
    }

    #[allow(clippy::too_many_arguments)]
    fn sample_and_lerp(&self, a: i32, b: i32, c: i32, d: f64, e: f64, f: f64, g: f64) -> f64 {
        let i = self.perm(a);
        let j = self.perm(a + 1);
        let k = self.perm(i + b);
        let l = self.perm(i + b + 1);
        let m = self.perm(j + b);
        let n = self.perm(j + b + 1);
        let d1 = Self::grad_dot(self.perm(k + c), d, e, f);
        let d2 = Self::grad_dot(self.perm(m + c), d - 1.0, e, f);
        let d3 = Self::grad_dot(self.perm(l + c), d, e - 1.0, f);
        let d4 = Self::grad_dot(self.perm(n + c), d - 1.0, e - 1.0, f);
        let d5 = Self::grad_dot(self.perm(k + c + 1), d, e, f - 1.0);
        let d6 = Self::grad_dot(self.perm(m + c + 1), d - 1.0, e, f - 1.0);
        let d7 = Self::grad_dot(self.perm(l + c + 1), d, e - 1.0, f - 1.0);
        let d8 = Self::grad_dot(self.perm(n + c + 1), d - 1.0, e - 1.0, f - 1.0);
        let h = smoothstep(d);
        let q = smoothstep(g);
        let r = smoothstep(f);
        let low = lerp(q, lerp(h, d1, d2), lerp(h, d3, d4));
        let high = lerp(q, lerp(h, d5, d6), lerp(h, d7, d8));
        lerp(r, low, high)
    }
}

#[derive(Clone, Debug)]
pub struct PerlinNoise {
    levels: Vec<Option<ImprovedNoise>>,
    amplitudes: Vec<f64>,
    lowest_freq_input_factor: f64,
    lowest_freq_value_factor: f64,
}

impl PerlinNoise {
    /// `PerlinNoise.create` (new initialization: one forked octave stream per level).
    pub fn create<R: NoiseRng>(random: &mut R, first_octave: i32, amplitudes: &[f64]) -> Self {
        let factory = random.fork_factory();
        let levels = amplitudes
            .iter()
            .enumerate()
            .map(|(k, &amp)| {
                (amp != 0.0).then(|| {
                    let mut octave = factory.from_hash_of(&format!("octave_{}", first_octave + k as i32));
                    ImprovedNoise::new(&mut octave)
                })
            })
            .collect();
        Self::finish(levels, amplitudes.to_vec(), first_octave)
    }

    /// `PerlinNoise.createLegacyForBlendedNoise` for octaves `-count+1..=0` (all amplitude 1).
    pub fn legacy<R: NoiseRng>(random: &mut R, octave_count: usize) -> Self {
        let n = octave_count;
        let mut levels: Vec<Option<ImprovedNoise>> = vec![None; n];
        levels[n - 1] = Some(ImprovedNoise::new(random));
        for m in (0..n - 1).rev() {
            levels[m] = Some(ImprovedNoise::new(random));
        }
        Self::finish(levels, vec![1.0; n], -(n as i32 - 1))
    }

    /// `PerlinNoise.createLegacyForLegacyNetherBiome`: the pre-1.18 octave initialisation
    /// (high-frequency octaves skip 262144 values each).
    pub fn legacy_nether_biome<R: NoiseRng>(random: &mut R, first_octave: i32, amplitudes: &[f64]) -> Self {
        let n = amplitudes.len();
        let j = -first_octave;
        let mut levels: Vec<Option<ImprovedNoise>> = vec![None; n];
        let zero = ImprovedNoise::new(random);
        if j >= 0 && (j as usize) < n && amplitudes[j as usize] != 0.0 {
            levels[j as usize] = Some(zero);
        }
        for k in (0..j.max(0)).rev() {
            if (k as usize) < n && amplitudes[k as usize] != 0.0 {
                levels[k as usize] = Some(ImprovedNoise::new(random));
            } else {
                random.skip_octave();
            }
        }
        assert!(j >= n as i32 - 1, "positive octaves are not supported");
        Self::finish(levels, amplitudes.to_vec(), first_octave)
    }

    fn finish(levels: Vec<Option<ImprovedNoise>>, amplitudes: Vec<f64>, first_octave: i32) -> Self {
        let n = amplitudes.len() as i32;
        Self {
            levels,
            amplitudes,
            lowest_freq_input_factor: 2.0_f64.powi(first_octave),
            lowest_freq_value_factor: 2.0_f64.powi(n - 1) / (2.0_f64.powi(n) - 1.0),
        }
    }

    pub fn get_value(&self, x: f64, y: f64, z: f64) -> f64 {
        let mut total = 0.0;
        let mut input = self.lowest_freq_input_factor;
        let mut value = self.lowest_freq_value_factor;
        for (level, &amp) in self.levels.iter().zip(&self.amplitudes) {
            if let Some(noise) = level {
                total += amp * noise.noise(wrap(x * input), wrap(y * input), wrap(z * input)) * value;
            }
            input *= 2.0;
            value /= 2.0;
        }
        total
    }

    /// `getOctaveNoise(i)`: octave `i` counted from the highest frequency.
    pub fn octave(&self, i: usize) -> Option<&ImprovedNoise> {
        self.levels[self.levels.len() - 1 - i].as_ref()
    }
}

#[derive(Clone, Debug)]
pub struct NormalNoise {
    first: PerlinNoise,
    second: PerlinNoise,
    value_factor: f64,
}

impl NormalNoise {
    pub fn create<R: NoiseRng>(random: &mut R, first_octave: i32, amplitudes: &[f64]) -> Self {
        let first = PerlinNoise::create(random, first_octave, amplitudes);
        let second = PerlinNoise::create(random, first_octave, amplitudes);
        Self::with_levels(first, second, amplitudes)
    }

    /// `NormalNoise.createLegacyNetherBiome` (nether temperature / vegetation noise).
    pub fn create_legacy_nether_biome<R: NoiseRng>(random: &mut R, first_octave: i32, amplitudes: &[f64]) -> Self {
        let first = PerlinNoise::legacy_nether_biome(random, first_octave, amplitudes);
        let second = PerlinNoise::legacy_nether_biome(random, first_octave, amplitudes);
        Self::with_levels(first, second, amplitudes)
    }

    fn with_levels(first: PerlinNoise, second: PerlinNoise, amplitudes: &[f64]) -> Self {
        let mut min = i32::MAX;
        let mut max = i32::MIN;
        for (i, &a) in amplitudes.iter().enumerate() {
            if a != 0.0 {
                min = min.min(i as i32);
                max = max.max(i as i32);
            }
        }
        let octaves = max - min;
        let expected = 0.1 * (1.0 + 1.0 / f64::from(octaves + 1));
        Self { first, second, value_factor: 0.166_666_666_666_666_66 / expected }
    }

    pub fn get_value(&self, x: f64, y: f64, z: f64) -> f64 {
        const F: f64 = 1.018_126_888_217_522_7;
        (self.first.get_value(x, y, z) + self.second.get_value(x * F, y * F, z * F)) * self.value_factor
    }
}

/// `BlendedNoise` (`minecraft:old_blended_noise`).
#[derive(Clone, Debug)]
pub struct BlendedNoise {
    min_limit: PerlinNoise,
    max_limit: PerlinNoise,
    main: PerlinNoise,
    xz_multiplier: f64,
    y_multiplier: f64,
    xz_factor: f64,
    y_factor: f64,
    smear: f64,
}

impl BlendedNoise {
    pub fn new<R: NoiseRng>(
        random: &mut R,
        xz_scale: f64,
        y_scale: f64,
        xz_factor: f64,
        y_factor: f64,
        smear_scale_multiplier: f64,
    ) -> Self {
        let min_limit = PerlinNoise::legacy(random, 16);
        let max_limit = PerlinNoise::legacy(random, 16);
        let main = PerlinNoise::legacy(random, 8);
        Self {
            min_limit,
            max_limit,
            main,
            xz_multiplier: 684.412 * xz_scale,
            y_multiplier: 684.412 * y_scale,
            xz_factor,
            y_factor,
            smear: 684.412 * y_scale * smear_scale_multiplier,
        }
    }

    pub fn compute(&self, bx: i32, by: i32, bz: i32) -> f64 {
        let d = f64::from(bx) * self.xz_multiplier;
        let e = f64::from(by) * self.y_multiplier;
        let f = f64::from(bz) * self.xz_multiplier;
        let g = d / self.xz_factor;
        let h = e / self.y_factor;
        let i = f / self.xz_factor;
        let j = self.smear;
        let k = j / self.y_factor;
        let mut n = 0.0;
        let mut o = 1.0;
        for p in 0..8 {
            if let Some(noise) = self.main.octave(p) {
                n += noise.noise_scaled(wrap(g * o), wrap(h * o), wrap(i * o), k * o, h * o) / o;
            }
            o /= 2.0;
        }
        let q = (n / 10.0 + 1.0) / 2.0;
        let skip_min = q >= 1.0;
        let skip_max = q <= 0.0;
        let mut l = 0.0;
        let mut m = 0.0;
        o = 1.0;
        for u in 0..16 {
            let v = wrap(d * o);
            let w = wrap(e * o);
            let x = wrap(f * o);
            let y = j * o;
            if !skip_min {
                if let Some(noise) = self.min_limit.octave(u) {
                    l += noise.noise_scaled(v, w, x, y, w) / o;
                }
            }
            if !skip_max {
                if let Some(noise) = self.max_limit.octave(u) {
                    m += noise.noise_scaled(v, w, x, y, w) / o;
                }
            }
            o /= 2.0;
        }
        let a = l / 512.0;
        let b = m / 512.0;
        let value = if q < 0.0 {
            a
        } else if q > 1.0 {
            b
        } else {
            a + q * (b - a)
        };
        value / 128.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::random::Xoroshiro;

    #[test]
    fn improved_noise_is_zero_at_lattice_points_and_bounded() {
        let noise = ImprovedNoise::new(&mut Xoroshiro::from_seed(99));
        // Lattice points sit at integer coordinates minus the random offset.
        let (ox, oy, oz) = (noise.xo, noise.yo, noise.zo);
        let at = |x: f64, y: f64, z: f64| noise.noise(x - ox, y - oy, z - oz);
        assert!(at(3.0, 5.0, 7.0).abs() < 1e-9);
        assert!(at(-12.0, 0.0, 40.0).abs() < 1e-9);
        let mut max = 0.0_f64;
        for i in 0..2000 {
            let v = noise.noise(f64::from(i) * 0.37, f64::from(i) * 0.11, f64::from(i) * 0.73);
            max = max.max(v.abs());
        }
        assert!(max > 0.2 && max <= 1.0, "max {max}");
        // The permutation is a permutation.
        let mut seen = [false; 256];
        for &v in &noise.p {
            seen[v as usize] = true;
        }
        assert!(seen.iter().all(|&s| s));
    }

    #[test]
    fn normal_noise_is_reasonably_distributed() {
        let mut rng = Xoroshiro::from_seed(5);
        let noise = NormalNoise::create(&mut rng, -9, &[1.0, 1.0, 2.0, 2.0, 2.0, 1.0, 1.0, 1.0, 1.0]);
        let (mut sum, mut sq, n) = (0.0, 0.0, 4000);
        for i in 0..n {
            let v = noise.get_value(f64::from(i) * 17.3, 0.0, f64::from(i) * 5.1);
            sum += v;
            sq += v * v;
            assert!(v.abs() < 3.0);
        }
        let mean = sum / f64::from(n);
        let std = (sq / f64::from(n) - mean * mean).sqrt();
        assert!(mean.abs() < 0.2, "mean {mean}");
        assert!(std > 0.1 && std < 1.0, "std {std}");
    }

    #[test]
    fn blended_noise_is_small_and_finite() {
        let mut rng = Xoroshiro::from_seed(11);
        let noise = BlendedNoise::new(&mut rng, 0.25, 0.125, 80.0, 160.0, 8.0);
        for i in 0..50 {
            let v = noise.compute(i * 13, -64 + i * 7, i * 29);
            assert!(v.is_finite() && v.abs() < 1.0, "{v}");
        }
    }
}
