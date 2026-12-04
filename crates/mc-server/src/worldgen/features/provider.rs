//! Int / float / height providers and block state providers.

use std::sync::Arc;

use serde_json::Value;

use crate::worldgen::{noise::NormalNoise, random::LegacyRandom};

use super::{
    core::BlockPos,
    data::{parse_state, with_prop},
    predicate::{BlockView, Predicate},
    rng::JavaRandom,
};

fn ty(v: &Value) -> &str {
    v["type"].as_str().map_or("", |s| s.strip_prefix("minecraft:").unwrap_or(s))
}

// ------------------------------------------------------------------------------ ints

#[derive(Clone, Debug)]
pub enum IntProvider {
    Constant(i32),
    Uniform(i32, i32),
    BiasedToBottom(i32, i32),
    Clamped(Box<IntProvider>, i32, i32),
    ClampedNormal { mean: f32, deviation: f32, min: i32, max: i32 },
    Weighted(Vec<(IntProvider, i32)>),
}

impl IntProvider {
    pub fn parse(v: &Value) -> IntProvider {
        if let Some(n) = v.as_i64() {
            return IntProvider::Constant(n as i32);
        }
        let int = |k: &str| v[k].as_i64().unwrap_or(0) as i32;
        if v.get("type").is_none() && v.get("min_inclusive").is_some() {
            return IntProvider::Uniform(int("min_inclusive"), int("max_inclusive"));
        }
        match ty(v) {
            "constant" => IntProvider::Constant(int("value")),
            "uniform" => IntProvider::Uniform(int("min_inclusive"), int("max_inclusive")),
            "biased_to_bottom" => IntProvider::BiasedToBottom(int("min_inclusive"), int("max_inclusive")),
            "clamped" => IntProvider::Clamped(
                Box::new(IntProvider::parse(&v["source"])),
                int("min_inclusive"),
                int("max_inclusive"),
            ),
            "clamped_normal" => IntProvider::ClampedNormal {
                mean: v["mean"].as_f64().unwrap_or(0.0) as f32,
                deviation: v["deviation"].as_f64().unwrap_or(0.0) as f32,
                min: int("min_inclusive"),
                max: int("max_inclusive"),
            },
            "weighted_list" => IntProvider::Weighted(
                v["distribution"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .map(|e| (IntProvider::parse(&e["data"]), e["weight"].as_i64().unwrap_or(1) as i32))
                            .collect()
                    })
                    .unwrap_or_default(),
            ),
            other => panic!("unknown int provider {other}"),
        }
    }

    pub fn sample(&self, rng: &mut JavaRandom) -> i32 {
        match self {
            IntProvider::Constant(n) => *n,
            IntProvider::Uniform(a, b) => rng.between(*a, *b),
            IntProvider::BiasedToBottom(a, b) => {
                let inner = rng.next_int_bound(b - a + 1) + 1;
                a + rng.next_int_bound(inner)
            }
            IntProvider::Clamped(src, a, b) => src.sample(rng).clamp(*a, *b),
            IntProvider::ClampedNormal { mean, deviation, min, max } => {
                let n = *mean + rng.next_gaussian() as f32 * *deviation;
                (n.clamp(*min as f32, *max as f32)) as i32
            }
            IntProvider::Weighted(list) => {
                let total: i32 = list.iter().map(|e| e.1).sum();
                if total <= 0 {
                    return 0;
                }
                let mut i = rng.next_int_bound(total);
                for (p, w) in list {
                    i -= w;
                    if i < 0 {
                        return p.sample(rng);
                    }
                }
                0
            }
        }
    }

    pub fn min_value(&self) -> i32 {
        match self {
            IntProvider::Constant(n) => *n,
            IntProvider::Uniform(a, _) | IntProvider::BiasedToBottom(a, _) => *a,
            IntProvider::Clamped(_, a, _) => *a,
            IntProvider::ClampedNormal { min, .. } => *min,
            IntProvider::Weighted(l) => l.iter().map(|e| e.0.min_value()).min().unwrap_or(0),
        }
    }

    pub fn max_value(&self) -> i32 {
        match self {
            IntProvider::Constant(n) => *n,
            IntProvider::Uniform(_, b) | IntProvider::BiasedToBottom(_, b) => *b,
            IntProvider::Clamped(_, _, b) => *b,
            IntProvider::ClampedNormal { max, .. } => *max,
            IntProvider::Weighted(l) => l.iter().map(|e| e.0.max_value()).max().unwrap_or(0),
        }
    }
}

// ----------------------------------------------------------------------------- floats

#[derive(Clone, Debug)]
pub enum FloatProvider {
    Constant(f32),
    Uniform(f32, f32),
    ClampedNormal { mean: f32, deviation: f32, min: f32, max: f32 },
    Trapezoid { min: f32, max: f32, plateau: f32 },
}

impl FloatProvider {
    pub fn parse(v: &Value) -> FloatProvider {
        if let Some(n) = v.as_f64() {
            return FloatProvider::Constant(n as f32);
        }
        let f = |k: &str| v[k].as_f64().unwrap_or(0.0) as f32;
        match ty(v) {
            "constant" => FloatProvider::Constant(f("value")),
            "uniform" => FloatProvider::Uniform(f("min_inclusive"), f("max_exclusive")),
            "clamped_normal" => FloatProvider::ClampedNormal {
                mean: f("mean"),
                deviation: f("deviation"),
                min: f("min"),
                max: f("max"),
            },
            "trapezoid" => FloatProvider::Trapezoid { min: f("min"), max: f("max"), plateau: f("plateau") },
            other => panic!("unknown float provider {other}"),
        }
    }

    pub fn sample(&self, rng: &mut JavaRandom) -> f32 {
        match self {
            FloatProvider::Constant(c) => *c,
            FloatProvider::Uniform(a, b) => rng.float_between(*a, *b),
            FloatProvider::ClampedNormal { mean, deviation, min, max } => {
                (*mean + rng.next_gaussian() as f32 * *deviation).clamp(*min, *max)
            }
            FloatProvider::Trapezoid { min, max, plateau } => {
                let f = max - min;
                let f1 = (f - plateau) / 2.0;
                let f2 = f - f1;
                min + rng.next_float() * f2 + rng.next_float() * f1
            }
        }
    }
}

// ---------------------------------------------------------------------------- heights

#[derive(Clone, Copy, Debug)]
pub enum Anchor {
    Absolute(i32),
    AboveBottom(i32),
    BelowTop(i32),
}

impl Anchor {
    pub fn parse(v: &Value) -> Anchor {
        if let Some(n) = v.get("absolute").and_then(Value::as_i64) {
            Anchor::Absolute(n as i32)
        } else if let Some(n) = v.get("above_bottom").and_then(Value::as_i64) {
            Anchor::AboveBottom(n as i32)
        } else if let Some(n) = v.get("below_top").and_then(Value::as_i64) {
            Anchor::BelowTop(n as i32)
        } else {
            panic!("bad vertical anchor {v}")
        }
    }

    pub fn resolve(self, min_y: i32, height: i32) -> i32 {
        match self {
            Anchor::Absolute(y) => y,
            Anchor::AboveBottom(n) => min_y + n,
            Anchor::BelowTop(n) => height - 1 + min_y - n,
        }
    }
}

#[derive(Clone, Debug)]
pub enum HeightProvider {
    Constant(Anchor),
    Uniform(Anchor, Anchor),
    BiasedToBottom(Anchor, Anchor, i32),
    VeryBiasedToBottom(Anchor, Anchor, i32),
    Trapezoid(Anchor, Anchor, i32),
    Weighted(Vec<(HeightProvider, i32)>),
}

impl HeightProvider {
    pub fn parse(v: &Value) -> HeightProvider {
        if v.get("absolute").is_some() || v.get("above_bottom").is_some() || v.get("below_top").is_some() {
            return HeightProvider::Constant(Anchor::parse(v));
        }
        let a = |k: &str| Anchor::parse(&v[k]);
        let inner = v["inner"].as_i64().unwrap_or(1) as i32;
        match ty(v) {
            "constant" => HeightProvider::Constant(a("value")),
            "uniform" => HeightProvider::Uniform(a("min_inclusive"), a("max_inclusive")),
            "biased_to_bottom" => HeightProvider::BiasedToBottom(a("min_inclusive"), a("max_inclusive"), inner),
            "very_biased_to_bottom" => {
                HeightProvider::VeryBiasedToBottom(a("min_inclusive"), a("max_inclusive"), inner)
            }
            "trapezoid" => HeightProvider::Trapezoid(
                a("min_inclusive"),
                a("max_inclusive"),
                v["plateau"].as_i64().unwrap_or(0) as i32,
            ),
            "weighted_list" => HeightProvider::Weighted(
                v["distribution"]
                    .as_array()
                    .map(|l| {
                        l.iter()
                            .map(|e| (HeightProvider::parse(&e["data"]), e["weight"].as_i64().unwrap_or(1) as i32))
                            .collect()
                    })
                    .unwrap_or_default(),
            ),
            other => panic!("unknown height provider {other}"),
        }
    }

    pub fn sample(&self, rng: &mut JavaRandom, min_y: i32, height: i32) -> i32 {
        let r = |a: Anchor| a.resolve(min_y, height);
        match self {
            HeightProvider::Constant(a) => r(*a),
            HeightProvider::Uniform(a, b) => {
                let (i, j) = (r(*a), r(*b));
                if i > j { i } else { rng.between(i, j) }
            }
            HeightProvider::BiasedToBottom(a, b, inner) => {
                let (i, j) = (r(*a), r(*b));
                if j - i - inner + 1 <= 0 {
                    i
                } else {
                    let k = rng.next_int_bound(j - i - inner + 1);
                    rng.next_int_bound(k + inner) + i
                }
            }
            HeightProvider::VeryBiasedToBottom(a, b, inner) => {
                let (i, j) = (r(*a), r(*b));
                if j - i - inner + 1 <= 0 {
                    i
                } else {
                    let k = rng.next_int_range(i + inner, j);
                    let l = rng.next_int_range(i, k - 1);
                    rng.next_int_range(i, l - 1 + inner)
                }
            }
            HeightProvider::Trapezoid(a, b, plateau) => {
                let (i, j) = (r(*a), r(*b));
                if i > j {
                    return i;
                }
                let k = j - i;
                if *plateau >= k {
                    rng.between(i, j)
                } else {
                    let l = (k - plateau) / 2;
                    let i1 = k - l;
                    i + rng.between(0, i1) + rng.between(0, l)
                }
            }
            HeightProvider::Weighted(list) => {
                let total: i32 = list.iter().map(|e| e.1).sum();
                let mut i = rng.next_int_bound(total.max(1));
                for (p, w) in list {
                    i -= w;
                    if i < 0 {
                        return p.sample(rng, min_y, height);
                    }
                }
                min_y
            }
        }
    }
}

// ---------------------------------------------------------------------- block states

fn states_of(v: &Value) -> Vec<u32> {
    v.as_array().map(|a| a.iter().map(parse_state).collect()).unwrap_or_default()
}

/// `NormalNoise.create(new WorldgenRandom(new LegacyRandomSource(seed)), parameters)` of a provider.
fn noise_of(v: &Value, key: &str, scale_key: &str) -> (Arc<NormalNoise>, f64) {
    let p = &v[key];
    let amps: Vec<f64> = p["amplitudes"].as_array().map(|a| a.iter().filter_map(Value::as_f64).collect()).unwrap_or_default();
    let first = p["firstOctave"].as_i64().unwrap_or(0) as i32;
    let seed = v["seed"].as_i64().unwrap_or(0);
    (Arc::new(NormalNoise::create(&mut LegacyRandom::new(seed), first, &amps)), v[scale_key].as_f64().unwrap_or(1.0))
}

/// `NoiseBasedStateProvider.getRandomState`.
fn pick_by_noise(states: &[u32], d: f64) -> u32 {
    if states.is_empty() {
        return 0;
    }
    let t = ((1.0 + d) / 2.0).clamp(0.0, 0.9999);
    states[(t * states.len() as f64) as usize]
}

#[derive(Clone, Debug)]
pub enum StateProvider {
    Simple(u32),
    Weighted(Vec<(u32, i32)>),
    /// `rotated_block_provider`: random axis.
    Rotated(u32),
    RandomizedInt { source: Box<StateProvider>, property: String, values: IntProvider },
    /// `noise_provider`: state chosen by `(noise + 1) / 2`.
    Noise { noise: Arc<NormalNoise>, scale: f64, states: Vec<u32> },
    /// `noise_threshold_provider`.
    NoiseThreshold {
        noise: Arc<NormalNoise>,
        scale: f64,
        threshold: f64,
        high_chance: f32,
        default: u32,
        low: Vec<u32>,
        high: Vec<u32>,
    },
    /// `dual_noise_provider`: a slow noise picks how many of the states are in use.
    DualNoise {
        noise: Arc<NormalNoise>,
        slow: Arc<NormalNoise>,
        scale: f64,
        slow_scale: f64,
        variety: (i32, i32),
        states: Vec<u32>,
    },
    /// Disk rule provider: first matching rule, else fallback.
    Rules { fallback: Option<Box<StateProvider>>, rules: Vec<(Predicate, StateProvider)> },
}

impl StateProvider {
    pub fn parse(v: &Value) -> StateProvider {
        // Rule based providers are untyped (`{fallback, rules}`) in disk configs.
        if v.get("rules").is_some() && v.get("type").is_none() {
            return StateProvider::Rules {
                fallback: v.get("fallback").map(|f| Box::new(StateProvider::parse(f))),
                rules: v["rules"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|r| (Predicate::parse(&r["if_true"]), StateProvider::parse(&r["then"])))
                    .collect(),
            };
        }
        match ty(v) {
            "simple_state_provider" => StateProvider::Simple(parse_state(&v["state"])),
            "weighted_state_provider" => StateProvider::Weighted(
                v["entries"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|e| (parse_state(&e["data"]), e["weight"].as_i64().unwrap_or(1) as i32))
                    .collect(),
            ),
            "rotated_block_provider" => StateProvider::Rotated(parse_state(&v["state"])),
            "randomized_int_state_provider" => StateProvider::RandomizedInt {
                source: Box::new(StateProvider::parse(&v["source"])),
                property: v["property"].as_str().unwrap_or("").to_owned(),
                values: IntProvider::parse(&v["values"]),
            },
            "noise_provider" => {
                let (noise, scale) = noise_of(v, "noise", "scale");
                StateProvider::Noise { noise, scale, states: states_of(&v["states"]) }
            }
            "noise_threshold_provider" => {
                let (noise, scale) = noise_of(v, "noise", "scale");
                StateProvider::NoiseThreshold {
                    noise,
                    scale,
                    threshold: v["threshold"].as_f64().unwrap_or(0.0),
                    high_chance: v["high_chance"].as_f64().unwrap_or(0.0) as f32,
                    default: parse_state(&v["default_state"]),
                    low: states_of(&v["low_states"]),
                    high: states_of(&v["high_states"]),
                }
            }
            "dual_noise_provider" => {
                let (noise, scale) = noise_of(v, "noise", "scale");
                let (slow, slow_scale) = noise_of(v, "slow_noise", "slow_scale");
                let var = &v["variety"];
                let (lo, hi) = match var {
                    Value::Array(a) => (a[0].as_i64().unwrap_or(1) as i32, a[1].as_i64().unwrap_or(1) as i32),
                    _ => (
                        var["min_inclusive"].as_i64().unwrap_or(1) as i32,
                        var["max_inclusive"].as_i64().unwrap_or(1) as i32,
                    ),
                };
                StateProvider::DualNoise { noise, slow, scale, slow_scale, variety: (lo, hi), states: states_of(&v["states"]) }
            }
            // `{"type": ..., "state": ...}` fallthrough: treat as a simple provider when it has a state.
            other => {
                if v.get("state").is_some() {
                    StateProvider::Simple(parse_state(&v["state"]))
                } else {
                    panic!("unknown block state provider {other}")
                }
            }
        }
    }

    pub fn simple(state: u32) -> StateProvider {
        StateProvider::Simple(state)
    }

    pub fn get(&self, view: &dyn BlockView, rng: &mut JavaRandom, pos: BlockPos) -> u32 {
        match self {
            StateProvider::Simple(s) => *s,
            StateProvider::Weighted(list) => {
                let total: i32 = list.iter().map(|e| e.1).sum();
                let mut i = rng.next_int_bound(total.max(1));
                for (s, w) in list {
                    i -= w;
                    if i < 0 {
                        return *s;
                    }
                }
                list.last().map_or(0, |e| e.0)
            }
            StateProvider::Rotated(s) => {
                let axis = ["x", "y", "z"][rng.next_int_bound(3) as usize];
                with_prop(*s, "axis", axis)
            }
            StateProvider::RandomizedInt { source, property, values } => {
                let s = source.get(view, rng, pos);
                let n = values.sample(rng);
                with_prop(s, property, &n.to_string())
            }
            StateProvider::Noise { noise, scale, states } => {
                let d = noise.get_value(f64::from(pos.x) * scale, f64::from(pos.y) * scale, f64::from(pos.z) * scale);
                pick_by_noise(states, d)
            }
            StateProvider::NoiseThreshold { noise, scale, threshold, high_chance, default, low, high } => {
                let d = noise.get_value(f64::from(pos.x) * scale, f64::from(pos.y) * scale, f64::from(pos.z) * scale);
                if d < *threshold {
                    low[rng.next_int_bound(low.len().max(1) as i32) as usize % low.len().max(1)]
                } else if rng.next_float() < *high_chance {
                    high[rng.next_int_bound(high.len().max(1) as i32) as usize % high.len().max(1)]
                } else {
                    *default
                }
            }
            StateProvider::DualNoise { noise, slow, scale, slow_scale, variety, states } => {
                let slow_at = |p: BlockPos| {
                    slow.get_value(
                        f64::from(p.x) * slow_scale,
                        f64::from(p.y) * slow_scale,
                        f64::from(p.z) * slow_scale,
                    )
                };
                let d = slow_at(pos);
                let (lo, hi) = (f64::from(variety.0), f64::from(variety.1 + 1));
                let t = ((d + 1.0) / 2.0).clamp(0.0, 1.0);
                let n = (lo + t * (hi - lo)) as i32;
                let list: Vec<u32> = (0..n)
                    .map(|j| pick_by_noise(states, slow_at(pos.offset(j * 54545, 0, j * 34234))))
                    .collect();
                let d = noise.get_value(f64::from(pos.x) * scale, f64::from(pos.y) * scale, f64::from(pos.z) * scale);
                pick_by_noise(&list, d)
            }
            StateProvider::Rules { fallback, rules } => {
                for (pred, then) in rules {
                    if pred.test(view, pos) {
                        return then.get(view, rng, pos);
                    }
                }
                fallback.as_ref().map_or(0, |f| f.get(view, rng, pos))
            }
        }
    }
}
