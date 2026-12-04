//! Java-compatible random sources: Xoroshiro128++ (1.18+ `XoroshiroRandomSource`),
//! the positional factory used for noise/aquifer seeding, and `java.util.Random`.

pub const GOLDEN_RATIO_64: u64 = 0x9E37_79B9_7F4A_7C15;
pub const SILVER_RATIO_64: u64 = 0x6A09_E667_F3BC_C909;
const DOUBLE_UNIT: f64 = 1.110_223_024_625_156_5e-16;
const FLOAT_UNIT: f32 = 5.960_464_5e-8;

pub fn mix_stafford13(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// `RandomSupport.seedFromHashOf`: MD5 of the UTF-8 string, big-endian halves.
pub fn seed_from_hash_of(name: &str) -> (u64, u64) {
    let digest = md5::compute(name.as_bytes()).0;
    let lo = u64::from_be_bytes(digest[0..8].try_into().unwrap());
    let hi = u64::from_be_bytes(digest[8..16].try_into().unwrap());
    (lo, hi)
}

/// `Mth.getSeed(x, y, z)`.
pub fn get_seed(x: i32, y: i32, z: i32) -> i64 {
    let l = i64::from(x.wrapping_mul(3_129_871)) ^ i64::from(z).wrapping_mul(116_129_781) ^ i64::from(y);
    l.wrapping_mul(l).wrapping_mul(42_317_861).wrapping_add(l.wrapping_mul(11)) >> 16
}

#[derive(Clone, Debug)]
pub struct Xoroshiro {
    lo: u64,
    hi: u64,
}

impl Xoroshiro {
    pub fn new(lo: u64, hi: u64) -> Self {
        if lo == 0 && hi == 0 {
            Self { lo: GOLDEN_RATIO_64, hi: SILVER_RATIO_64 }
        } else {
            Self { lo, hi }
        }
    }

    /// `new XoroshiroRandomSource(seed)`.
    pub fn from_seed(seed: i64) -> Self {
        let lo = (seed as u64) ^ SILVER_RATIO_64;
        let hi = lo.wrapping_add(GOLDEN_RATIO_64);
        Self::new(mix_stafford13(lo), mix_stafford13(hi))
    }

    pub fn next_long(&mut self) -> u64 {
        let (s0, s1) = (self.lo, self.hi);
        let result = s0.wrapping_add(s1).rotate_left(17).wrapping_add(s0);
        let s1 = s1 ^ s0;
        self.lo = s0.rotate_left(49) ^ s1 ^ (s1 << 21);
        self.hi = s1.rotate_left(28);
        result
    }

    pub fn next_int(&mut self) -> i32 {
        self.next_long() as i32
    }

    pub fn next_int_bound(&mut self, bound: i32) -> i32 {
        let bound = bound as u32 as u64;
        let mut l = u64::from(self.next_int() as u32);
        let mut m = l.wrapping_mul(bound);
        let mut n = m & 0xFFFF_FFFF;
        if n < bound {
            let threshold = ((!(bound as u32)).wrapping_add(1) % (bound as u32)) as u64;
            while n < threshold {
                l = u64::from(self.next_int() as u32);
                m = l.wrapping_mul(bound);
                n = m & 0xFFFF_FFFF;
            }
        }
        (m >> 32) as i32
    }

    pub fn next_boolean(&mut self) -> bool {
        self.next_long() & 1 != 0
    }

    pub fn next_float(&mut self) -> f32 {
        (self.next_long() >> 40) as f32 * FLOAT_UNIT
    }

    pub fn next_double(&mut self) -> f64 {
        (self.next_long() >> 11) as f64 * DOUBLE_UNIT
    }

    pub fn fork_positional(&mut self) -> XoroshiroFactory {
        XoroshiroFactory { lo: self.next_long(), hi: self.next_long() }
    }

    /// `RandomSource.consumeCount`.
    pub fn skip(&mut self, count: usize) {
        for _ in 0..count {
            self.next_long();
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct XoroshiroFactory {
    lo: u64,
    hi: u64,
}

impl XoroshiroFactory {
    pub fn from_hash_of(&self, name: &str) -> Xoroshiro {
        let (lo, hi) = seed_from_hash_of(name);
        Xoroshiro::new(lo ^ self.lo, hi ^ self.hi)
    }

    pub fn at(&self, x: i32, y: i32, z: i32) -> Xoroshiro {
        Xoroshiro::new((get_seed(x, y, z) as u64) ^ self.lo, self.hi)
    }
}

/// `java.util.Random` (also `LegacyRandomSource`'s generator).
#[derive(Clone, Debug)]
#[allow(dead_code)]
pub struct LegacyRandom {
    seed: u64,
}

#[allow(dead_code)]
impl LegacyRandom {
    const MASK: u64 = (1 << 48) - 1;

    pub fn new(seed: i64) -> Self {
        Self { seed: (seed as u64 ^ 0x5_DEEC_E66D) & Self::MASK }
    }

    fn next(&mut self, bits: u32) -> i32 {
        self.seed = (self.seed.wrapping_mul(0x5_DEEC_E66D).wrapping_add(0xB)) & Self::MASK;
        (self.seed >> (48 - bits)) as i32
    }

    pub fn next_int(&mut self) -> i32 {
        self.next(32)
    }

    pub fn next_int_bound(&mut self, bound: i32) -> i32 {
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

    pub fn next_long(&mut self) -> i64 {
        (i64::from(self.next(32)) << 32).wrapping_add(i64::from(self.next(32)))
    }

    pub fn next_double(&mut self) -> f64 {
        let hi = (self.next(26) as i64) << 27;
        (hi + i64::from(self.next(27))) as f64 * DOUBLE_UNIT
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn java_util_random_known_values() {
        let mut r = LegacyRandom::new(42);
        assert_eq!(r.next_int(), -1_170_105_035);
        let mut r = LegacyRandom::new(42);
        assert_eq!(r.next_int_bound(10), 0);
        assert_eq!(r.next_int_bound(10), 3);
    }

    #[test]
    fn md5_hash_halves() {
        // MD5("") = d41d8cd98f00b204e9800998ecf8427e
        let (lo, hi) = seed_from_hash_of("");
        assert_eq!(lo, 0xD41D_8CD9_8F00_B204);
        assert_eq!(hi, 0xE980_0998_ECF8_427E);
    }

    #[test]
    fn xoroshiro_is_deterministic_and_bounded() {
        let mut a = Xoroshiro::from_seed(12345);
        let mut b = Xoroshiro::from_seed(12345);
        for _ in 0..100 {
            assert_eq!(a.next_long(), b.next_long());
        }
        let mut c = Xoroshiro::from_seed(-1);
        for _ in 0..1000 {
            let v = c.next_int_bound(10);
            assert!((0..10).contains(&v));
            let d = c.next_double();
            assert!((0.0..1.0).contains(&d));
        }
        // Zero state is replaced like vanilla.
        let mut z = Xoroshiro::new(0, 0);
        assert_ne!(z.next_long(), 0);
    }

    #[test]
    fn positional_factory_depends_on_name_and_pos() {
        let f = Xoroshiro::from_seed(7).fork_positional();
        assert_ne!(f.from_hash_of("minecraft:a").next_long(), f.from_hash_of("minecraft:b").next_long());
        assert_ne!(f.at(1, 2, 3).next_long(), f.at(3, 2, 1).next_long());
        assert_eq!(f.at(1, 2, 3).next_long(), f.at(1, 2, 3).next_long());
    }
}
