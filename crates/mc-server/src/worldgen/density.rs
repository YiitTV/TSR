//! Data-driven density functions: parses the vanilla `density_function` / `noise` JSON
//! (bundled in `data/overworld_noise.json`) into a node graph and evaluates it.
//!
//! `interpolated` nodes are evaluated on the 4x8x4 cell corner grid and trilinearly
//! interpolated per block exactly like `NoiseChunk`; `flat_cache` samples on the 4x4
//! quart grid at y = 0; `cache_2d` / `cache_once` are exact (position keyed) caches.

use std::collections::HashMap;

use serde_json::Value;

use super::noise::{BlendedNoise, NormalNoise};
use super::{
    random::{AnyFactory, LegacyRandom, Xoroshiro, XoroshiroFactory},
    simplex::EndIslands,
};

pub const MIN_Y: i32 = -64;
pub const CELL_W: i32 = 4;
pub const CELL_H: i32 = 8;
pub const GRID_XZ: usize = 5;
pub const GRID_Y: usize = 49;

/// Interpolation grid geometry of a noise settings block (`noise.min_y/height/size_*`).
#[derive(Clone, Copy, Debug)]
pub struct GridCfg {
    pub min_y: i32,
    pub cell_w: i32,
    pub cell_h: i32,
    pub grid_xz: usize,
    pub grid_y: usize,
}

impl GridCfg {
    pub const OVERWORLD: GridCfg = GridCfg { min_y: MIN_Y, cell_w: CELL_W, cell_h: CELL_H, grid_xz: GRID_XZ, grid_y: GRID_Y };

    /// From `noise_settings.noise` (`size_horizontal`/`size_vertical` are in quarts).
    pub fn from_json(noise: &Value) -> Self {
        let min_y = noise["min_y"].as_i64().unwrap() as i32;
        let height = noise["height"].as_i64().unwrap() as i32;
        let cell_w = noise["size_horizontal"].as_i64().unwrap() as i32 * 4;
        let cell_h = noise["size_vertical"].as_i64().unwrap() as i32 * 4;
        Self { min_y, cell_w, cell_h, grid_xz: (16 / cell_w + 1) as usize, grid_y: (height / cell_h + 1) as usize }
    }
}

/// How the density graph's randoms are seeded (`RandomState`).
#[derive(Clone, Copy, Debug)]
pub struct DensitySeed {
    pub factory: AnyFactory,
    pub level_seed: i64,
}

#[derive(Clone, Copy, Debug)]
enum Unary {
    Abs,
    Square,
    Cube,
    HalfNegative,
    QuarterNegative,
    Squeeze,
    Invert,
}

#[derive(Clone, Debug)]
enum Spline {
    Const(f32),
    Multi { coord: usize, locs: Vec<f32>, vals: Vec<Spline>, ders: Vec<f32> },
}

#[derive(Clone, Debug)]
enum Node {
    Const(f64),
    Add(usize, usize),
    AddC(f64, usize),
    Mul(usize, usize),
    MulC(f64, usize),
    Min(usize, usize),
    Max(usize, usize),
    Unary(Unary, usize),
    Clamp { input: usize, min: f64, max: f64 },
    YGrad { from_y: f64, to_y: f64, from_v: f64, to_v: f64 },
    Noise { noise: usize, xz: f64, y: f64 },
    Shifted { noise: usize, sx: usize, sy: usize, sz: usize, xz: f64, y: f64 },
    ShiftA(usize),
    ShiftB(usize),
    RangeChoice { input: usize, min: f64, max: f64, a: usize, b: usize },
    Spline(Spline),
    Weird { input: usize, noise: usize, type2: bool },
    Blended(usize),
    Interpolated { inner: usize, slot: usize },
    FlatCache { inner: usize, slot: usize },
    Cache2D { inner: usize, slot: usize },
    CacheOnce { inner: usize, slot: usize },
    FindTop { density: usize, lower: i32, upper: usize, cell_h: i32 },
    EndIslands(usize),
}

pub struct Density {
    cfg: GridCfg,
    islands: Vec<EndIslands>,
    nodes: Vec<Node>,
    noises: Vec<NormalNoise>,
    blended: Vec<BlendedNoise>,
    interp_nodes: Vec<usize>,
    n_flat: usize,
    n_c2d: usize,
    n_once: usize,
}

/// Per-evaluation caches and interpolation grids.
pub struct Ctx {
    c2d: Vec<(i32, i32, f64)>,
    once: Vec<(i32, i32, i32, f64)>,
    flat: Vec<HashMap<(i32, i32), f64>>,
    grids: Vec<Vec<f64>>,
    grid_active: bool,
    ox: i32,
    oz: i32,
}

struct Builder<'a> {
    json: &'a Value,
    seed: DensitySeed,
    islands: Vec<EndIslands>,
    nodes: Vec<Node>,
    named: HashMap<String, usize>,
    noise_ids: HashMap<String, usize>,
    noises: Vec<NormalNoise>,
    blended: Vec<BlendedNoise>,
    interp_nodes: Vec<usize>,
    n_flat: usize,
    n_c2d: usize,
    n_once: usize,
}

fn strip(s: &str) -> &str {
    s.strip_prefix("minecraft:").unwrap_or(s)
}

fn num(v: &Value, key: &str) -> f64 {
    v[key].as_f64().unwrap_or_else(|| panic!("missing number {key} in {v}"))
}

impl<'a> Builder<'a> {
    fn push(&mut self, node: Node) -> usize {
        self.nodes.push(node);
        self.nodes.len() - 1
    }

    fn noise(&mut self, name: &str) -> usize {
        if let Some(&id) = self.noise_ids.get(name) {
            return id;
        }
        let params = &self.json["noise"][name];
        let first = params["firstOctave"].as_i64().unwrap_or_else(|| panic!("unknown noise {name}")) as i32;
        let amps: Vec<f64> = params["amplitudes"].as_array().expect("amplitudes").iter().map(|v| v.as_f64().unwrap()).collect();
        let legacy = self.seed.factory.is_legacy();
        let noise = if legacy && (name == "minecraft:temperature" || name == "minecraft:vegetation") {
            // RandomState.NoiseWiringHelper: nether climate noise keeps the pre-1.18 seeding.
            let salt = i64::from(name == "minecraft:vegetation");
            let mut random = LegacyRandom::new(self.seed.level_seed.wrapping_add(salt));
            NormalNoise::create_legacy_nether_biome(&mut random, -7, &[1.0, 1.0])
        } else {
            let mut random = self.seed.factory.from_hash_of(name);
            NormalNoise::create(&mut random, first, &amps)
        };
        self.noises.push(noise);
        self.noise_ids.insert(name.to_string(), self.noises.len() - 1);
        self.noises.len() - 1
    }

    fn build(&mut self, v: &Value) -> usize {
        match v {
            Value::Number(n) => self.push(Node::Const(n.as_f64().unwrap())),
            Value::String(name) => {
                if let Some(&id) = self.named.get(name) {
                    return id;
                }
                let json = self.json;
                let def = json["density_function"].get(name.as_str()).unwrap_or_else(|| panic!("unknown density function {name}"));
                let id = self.build(def);
                self.named.insert(name.clone(), id);
                id
            }
            Value::Object(_) => self.build_object(v),
            _ => panic!("bad density function {v}"),
        }
    }

    fn arg2(&mut self, v: &Value) -> (usize, usize) {
        (self.build(&v["argument1"]), self.build(&v["argument2"]))
    }

    fn const_of(&self, id: usize) -> Option<f64> {
        if let Node::Const(c) = self.nodes[id] { Some(c) } else { None }
    }

    fn build_object(&mut self, v: &Value) -> usize {
        let ty = strip(v["type"].as_str().expect("type")).to_string();
        match ty.as_str() {
            "constant" => self.push(Node::Const(num(v, "argument"))),
            "add" | "mul" => {
                let (a, b) = self.arg2(v);
                let add = ty == "add";
                match (self.const_of(a), self.const_of(b)) {
                    (Some(x), Some(y)) => self.push(Node::Const(if add { x + y } else { x * y })),
                    (Some(c), None) => self.push(if add { Node::AddC(c, b) } else { Node::MulC(c, b) }),
                    (None, Some(c)) => self.push(if add { Node::AddC(c, a) } else { Node::MulC(c, a) }),
                    _ => self.push(if add { Node::Add(a, b) } else { Node::Mul(a, b) }),
                }
            }
            "min" => {
                let (a, b) = self.arg2(v);
                self.push(Node::Min(a, b))
            }
            "max" => {
                let (a, b) = self.arg2(v);
                self.push(Node::Max(a, b))
            }
            "abs" | "square" | "cube" | "half_negative" | "quarter_negative" | "squeeze" | "invert" => {
                let inner = self.build(&v["argument"]);
                let op = match ty.as_str() {
                    "abs" => Unary::Abs,
                    "square" => Unary::Square,
                    "cube" => Unary::Cube,
                    "half_negative" => Unary::HalfNegative,
                    "quarter_negative" => Unary::QuarterNegative,
                    "squeeze" => Unary::Squeeze,
                    _ => Unary::Invert,
                };
                self.push(Node::Unary(op, inner))
            }
            "clamp" => {
                let input = self.build(&v["input"]);
                self.push(Node::Clamp { input, min: num(v, "min"), max: num(v, "max") })
            }
            "y_clamped_gradient" => self.push(Node::YGrad {
                from_y: num(v, "from_y"),
                to_y: num(v, "to_y"),
                from_v: num(v, "from_value"),
                to_v: num(v, "to_value"),
            }),
            "noise" => {
                let noise = self.noise(v["noise"].as_str().unwrap());
                self.push(Node::Noise { noise, xz: num(v, "xz_scale"), y: num(v, "y_scale") })
            }
            "shifted_noise" => {
                let noise = self.noise(v["noise"].as_str().unwrap());
                let sx = self.build(&v["shift_x"]);
                let sy = self.build(&v["shift_y"]);
                let sz = self.build(&v["shift_z"]);
                self.push(Node::Shifted { noise, sx, sy, sz, xz: num(v, "xz_scale"), y: num(v, "y_scale") })
            }
            "shift_a" => {
                let noise = self.noise(v["argument"].as_str().unwrap());
                self.push(Node::ShiftA(noise))
            }
            "shift_b" => {
                let noise = self.noise(v["argument"].as_str().unwrap());
                self.push(Node::ShiftB(noise))
            }
            "range_choice" => {
                let input = self.build(&v["input"]);
                let a = self.build(&v["when_in_range"]);
                let b = self.build(&v["when_out_of_range"]);
                self.push(Node::RangeChoice { input, min: num(v, "min_inclusive"), max: num(v, "max_exclusive"), a, b })
            }
            "spline" => {
                let spline = self.spline(&v["spline"]);
                self.push(Node::Spline(spline))
            }
            "weird_scaled_sampler" => {
                let input = self.build(&v["input"]);
                let noise = self.noise(v["noise"].as_str().unwrap());
                let type2 = strip(v["rarity_value_mapper"].as_str().unwrap()) == "type_2";
                self.push(Node::Weird { input, noise, type2 })
            }
            "old_blended_noise" => {
                let (xs, ys, xf, yf, sm) =
                    (num(v, "xz_scale"), num(v, "y_scale"), num(v, "xz_factor"), num(v, "y_factor"), num(v, "smear_scale_multiplier"));
                if self.seed.factory.is_legacy() {
                    let mut random = LegacyRandom::new(self.seed.level_seed);
                    self.blended.push(BlendedNoise::new(&mut random, xs, ys, xf, yf, sm));
                } else {
                    let mut random: Xoroshiro = match self.seed.factory {
                        AnyFactory::X(f) => f.from_hash_of("minecraft:terrain"),
                        AnyFactory::L(_) => unreachable!(),
                    };
                    self.blended.push(BlendedNoise::new(&mut random, xs, ys, xf, yf, sm));
                }
                let idx = self.blended.len() - 1;
                self.push(Node::Blended(idx))
            }
            "interpolated" => {
                let inner = self.build(&v["argument"]);
                let slot = self.interp_nodes.len();
                let id = self.push(Node::Interpolated { inner, slot });
                self.interp_nodes.push(id);
                id
            }
            "flat_cache" => {
                let inner = self.build(&v["argument"]);
                let slot = self.n_flat;
                self.n_flat += 1;
                self.push(Node::FlatCache { inner, slot })
            }
            "cache_2d" => {
                let inner = self.build(&v["argument"]);
                let slot = self.n_c2d;
                self.n_c2d += 1;
                self.push(Node::Cache2D { inner, slot })
            }
            "cache_once" => {
                let inner = self.build(&v["argument"]);
                let slot = self.n_once;
                self.n_once += 1;
                self.push(Node::CacheOnce { inner, slot })
            }
            "cache_all_in_cell" | "blend_density" => self.build(&v["argument"]),
            "end_islands" => {
                self.islands.push(EndIslands::new(self.seed.level_seed));
                let idx = self.islands.len() - 1;
                self.push(Node::EndIslands(idx))
            }
            "blend_alpha" => self.push(Node::Const(1.0)),
            "blend_offset" | "beardifier" => self.push(Node::Const(0.0)),
            "find_top_surface" => {
                let density = self.build(&v["density"]);
                let upper = self.build(&v["upper_bound"]);
                self.push(Node::FindTop {
                    density,
                    lower: num(v, "lower_bound") as i32,
                    upper,
                    cell_h: num(v, "cell_height") as i32,
                })
            }
            other => panic!("unsupported density function type {other}"),
        }
    }

    fn spline(&mut self, v: &Value) -> Spline {
        if let Some(n) = v.as_f64() {
            return Spline::Const(n as f32);
        }
        let coord = self.build(&v["coordinate"]);
        let points = v["points"].as_array().expect("spline points");
        let mut locs = Vec::new();
        let mut vals = Vec::new();
        let mut ders = Vec::new();
        for p in points {
            locs.push(num(p, "location") as f32);
            ders.push(num(p, "derivative") as f32);
            vals.push(self.spline(&p["value"]));
        }
        Spline::Multi { coord, locs, vals, ders }
    }
}

impl Density {
    /// Compiles the named roots (density function ids or inline JSON values) against a seed factory.
    pub fn compile(json: &Value, factory: XoroshiroFactory, roots: &[(&str, &Value)]) -> (Self, HashMap<String, usize>) {
        Self::compile_with(json, DensitySeed { factory: AnyFactory::X(factory), level_seed: 0 }, GridCfg::OVERWORLD, roots)
    }

    /// [`Self::compile`] for any dimension: seeding scheme and interpolation grid are explicit.
    pub fn compile_with(
        json: &Value,
        seed: DensitySeed,
        cfg: GridCfg,
        roots: &[(&str, &Value)],
    ) -> (Self, HashMap<String, usize>) {
        let mut b = Builder {
            json,
            seed,
            islands: Vec::new(),
            nodes: Vec::new(),
            named: HashMap::new(),
            noise_ids: HashMap::new(),
            noises: Vec::new(),
            blended: Vec::new(),
            interp_nodes: Vec::new(),
            n_flat: 0,
            n_c2d: 0,
            n_once: 0,
        };
        let mut ids = HashMap::new();
        for (name, value) in roots {
            let id = b.build(value);
            ids.insert((*name).to_string(), id);
        }
        (
            Self {
                cfg,
                islands: b.islands,
                nodes: b.nodes,
                noises: b.noises,
                blended: b.blended,
                interp_nodes: b.interp_nodes,
                n_flat: b.n_flat,
                n_c2d: b.n_c2d,
                n_once: b.n_once,
            },
            ids,
        )
    }

    pub fn new_ctx(&self) -> Ctx {
        Ctx {
            c2d: vec![(i32::MIN, i32::MIN, 0.0); self.n_c2d],
            once: vec![(i32::MIN, i32::MIN, i32::MIN, 0.0); self.n_once],
            flat: (0..self.n_flat).map(|_| HashMap::new()).collect(),
            grids: vec![Vec::new(); self.interp_nodes.len()],
            grid_active: false,
            ox: 0,
            oz: 0,
        }
    }

    /// Evaluates every `interpolated` node on the corner grid of the chunk at `(ox, oz)` and
    /// switches the context into block-interpolation mode.
    pub fn prepare_chunk(&self, c: &mut Ctx, ox: i32, oz: i32) {
        c.grid_active = false;
        c.ox = ox;
        c.oz = oz;
        for slot in 0..self.interp_nodes.len() {
            let Node::Interpolated { inner, .. } = self.nodes[self.interp_nodes[slot]] else { unreachable!() };
            let cfg = self.cfg;
            let mut grid = vec![0.0; cfg.grid_xz * cfg.grid_xz * cfg.grid_y];
            for ix in 0..cfg.grid_xz {
                for iz in 0..cfg.grid_xz {
                    for iy in 0..cfg.grid_y {
                        let x = ox + ix as i32 * cfg.cell_w;
                        let z = oz + iz as i32 * cfg.cell_w;
                        let y = cfg.min_y + iy as i32 * cfg.cell_h;
                        grid[(ix * cfg.grid_xz + iz) * cfg.grid_y + iy] = self.eval(inner, c, x, y, z);
                    }
                }
            }
            c.grids[slot] = grid;
        }
        c.grid_active = true;
    }

    pub fn end_chunk(&self, c: &mut Ctx) {
        c.grid_active = false;
    }

    pub fn eval(&self, id: usize, c: &mut Ctx, x: i32, y: i32, z: i32) -> f64 {
        match &self.nodes[id] {
            Node::Const(v) => *v,
            Node::Add(a, b) => self.eval(*a, c, x, y, z) + self.eval(*b, c, x, y, z),
            Node::AddC(k, a) => k + self.eval(*a, c, x, y, z),
            Node::Mul(a, b) => {
                let d = self.eval(*a, c, x, y, z);
                if d == 0.0 { 0.0 } else { d * self.eval(*b, c, x, y, z) }
            }
            Node::MulC(k, a) => {
                if *k == 0.0 { 0.0 } else { k * self.eval(*a, c, x, y, z) }
            }
            Node::Min(a, b) => self.eval(*a, c, x, y, z).min(self.eval(*b, c, x, y, z)),
            Node::Max(a, b) => self.eval(*a, c, x, y, z).max(self.eval(*b, c, x, y, z)),
            Node::Unary(op, a) => {
                let d = self.eval(*a, c, x, y, z);
                match op {
                    Unary::Abs => d.abs(),
                    Unary::Square => d * d,
                    Unary::Cube => d * d * d,
                    Unary::HalfNegative => if d > 0.0 { d } else { d * 0.5 },
                    Unary::QuarterNegative => if d > 0.0 { d } else { d * 0.25 },
                    Unary::Squeeze => {
                        let e = d.clamp(-1.0, 1.0);
                        e / 2.0 - e * e * e / 24.0
                    }
                    Unary::Invert => 1.0 / d,
                }
            }
            Node::Clamp { input, min, max } => self.eval(*input, c, x, y, z).clamp(*min, *max),
            Node::YGrad { from_y, to_y, from_v, to_v } => {
                let t = ((f64::from(y) - from_y) / (to_y - from_y)).clamp(0.0, 1.0);
                from_v + t * (to_v - from_v)
            }
            Node::Noise { noise, xz, y: ys } => {
                self.noises[*noise].get_value(f64::from(x) * xz, f64::from(y) * ys, f64::from(z) * xz)
            }
            Node::Shifted { noise, sx, sy, sz, xz, y: ys } => {
                let d = f64::from(x) * xz + self.eval(*sx, c, x, y, z);
                let e = f64::from(y) * ys + self.eval(*sy, c, x, y, z);
                let f = f64::from(z) * xz + self.eval(*sz, c, x, y, z);
                self.noises[*noise].get_value(d, e, f)
            }
            Node::ShiftA(n) => self.noises[*n].get_value(f64::from(x) * 0.25, 0.0, f64::from(z) * 0.25) * 4.0,
            Node::ShiftB(n) => self.noises[*n].get_value(f64::from(z) * 0.25, f64::from(x) * 0.25, 0.0) * 4.0,
            Node::RangeChoice { input, min, max, a, b } => {
                let d = self.eval(*input, c, x, y, z);
                if d >= *min && d < *max { self.eval(*a, c, x, y, z) } else { self.eval(*b, c, x, y, z) }
            }
            Node::Spline(s) => f64::from(self.spline(s, c, x, y, z)),
            Node::Weird { input, noise, type2 } => {
                let d = self.eval(*input, c, x, y, z);
                let r = if *type2 {
                    if d < -0.75 { 0.5 } else if d < -0.5 { 0.75 } else if d < 0.5 { 1.0 } else if d < 0.75 { 1.5 } else { 2.0 }
                } else if d < -0.5 {
                    0.75
                } else if d < 0.0 {
                    1.0
                } else if d < 0.5 {
                    1.5
                } else {
                    2.0
                };
                r * self.noises[*noise].get_value(f64::from(x) / r, f64::from(y) / r, f64::from(z) / r).abs()
            }
            Node::Blended(i) => self.blended[*i].compute(x, y, z),
            Node::Interpolated { inner, slot } => {
                if c.grid_active {
                    let (lx, ly, lz) = (x - c.ox, y - self.cfg.min_y, z - c.oz);
                    if (0..=16).contains(&lx) && (0..=(self.cfg.grid_y as i32 - 1) * self.cfg.cell_h).contains(&ly) && (0..=16).contains(&lz) {
                        return trilinear(&self.cfg, &c.grids[*slot], lx, ly, lz);
                    }
                }
                self.eval(*inner, c, x, y, z)
            }
            Node::FlatCache { inner, slot } => {
                let key = (x >> 2, z >> 2);
                if let Some(v) = c.flat[*slot].get(&key) {
                    return *v;
                }
                let v = self.eval(*inner, c, key.0 << 2, 0, key.1 << 2);
                c.flat[*slot].insert(key, v);
                v
            }
            Node::Cache2D { inner, slot } => {
                let e = c.c2d[*slot];
                if e.0 == x && e.1 == z {
                    return e.2;
                }
                let v = self.eval(*inner, c, x, y, z);
                c.c2d[*slot] = (x, z, v);
                v
            }
            Node::CacheOnce { inner, slot } => {
                let e = c.once[*slot];
                if e.0 == x && e.1 == y && e.2 == z {
                    return e.3;
                }
                let v = self.eval(*inner, c, x, y, z);
                c.once[*slot] = (x, y, z, v);
                v
            }
            Node::EndIslands(i) => self.islands[*i].compute(x, z),
            Node::FindTop { density, lower, upper, cell_h } => {
                let top = (self.eval(*upper, c, x, y, z) / f64::from(*cell_h)).floor() as i32 * cell_h;
                if top <= *lower {
                    return f64::from(*lower);
                }
                let mut yy = top;
                while yy >= *lower {
                    if self.eval(*density, c, x, yy, z) > 0.0 {
                        return f64::from(yy);
                    }
                    yy -= cell_h;
                }
                f64::from(*lower)
            }
        }
    }

    fn spline(&self, s: &Spline, c: &mut Ctx, x: i32, y: i32, z: i32) -> f32 {
        match s {
            Spline::Const(v) => *v,
            Spline::Multi { coord, locs, vals, ders } => {
                let p = self.eval(*coord, c, x, y, z) as f32;
                let i = locs.partition_point(|&l| l <= p) as isize - 1;
                let last = locs.len() as isize - 1;
                if i < 0 {
                    self.spline(&vals[0], c, x, y, z) + ders[0] * (p - locs[0])
                } else if i == last {
                    let l = last as usize;
                    self.spline(&vals[l], c, x, y, z) + ders[l] * (p - locs[l])
                } else {
                    let i = i as usize;
                    let (l0, l1) = (locs[i], locs[i + 1]);
                    let t = (p - l0) / (l1 - l0);
                    let (d0, d1) = (ders[i], ders[i + 1]);
                    let y0 = self.spline(&vals[i], c, x, y, z);
                    let y1 = self.spline(&vals[i + 1], c, x, y, z);
                    let a = d0 * (l1 - l0) - (y1 - y0);
                    let b = -d1 * (l1 - l0) + (y1 - y0);
                    (y0 + t * (y1 - y0)) + t * (1.0 - t) * (a + t * (b - a))
                }
            }
        }
    }
}

#[inline]
fn trilinear(cfg: &GridCfg, grid: &[f64], lx: i32, ly: i32, lz: i32) -> f64 {
    let (cell_w, cell_h, gxz, gy) = (cfg.cell_w, cfg.cell_h, cfg.grid_xz, cfg.grid_y);
    let cx = (lx / cell_w).min(gxz as i32 - 2);
    let cz = (lz / cell_w).min(gxz as i32 - 2);
    let cy = (ly / cell_h).min(gy as i32 - 2);
    let fx = f64::from(lx - cx * cell_w) / f64::from(cell_w);
    let fz = f64::from(lz - cz * cell_w) / f64::from(cell_w);
    let fy = f64::from(ly - cy * cell_h) / f64::from(cell_h);
    let at = |dx: i32, dz: i32, dy: i32| grid[((cx + dx) as usize * gxz + (cz + dz) as usize) * gy + (cy + dy) as usize];
    let lerp = |t: f64, a: f64, b: f64| a + t * (b - a);
    let y00 = lerp(fy, at(0, 0, 0), at(0, 0, 1));
    let y10 = lerp(fy, at(1, 0, 0), at(1, 0, 1));
    let y01 = lerp(fy, at(0, 1, 0), at(0, 1, 1));
    let y11 = lerp(fy, at(1, 1, 0), at(1, 1, 1));
    lerp(fz, lerp(fx, y00, y10), lerp(fx, y01, y11))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn eval_root(root: Value, x: i32, y: i32, z: i32) -> f64 {
        let doc = json!({"density_function": {}, "noise": {}});
        let factory = Xoroshiro::from_seed(0).fork_positional();
        let (d, ids) = Density::compile(&doc, factory, &[("r", &root)]);
        let mut c = d.new_ctx();
        d.eval(ids["r"], &mut c, x, y, z)
    }

    #[test]
    fn arithmetic_and_gradient() {
        let v = json!({"type":"minecraft:add","argument1":1.5,"argument2":{"type":"minecraft:mul","argument1":2.0,
            "argument2":{"type":"minecraft:y_clamped_gradient","from_y":0,"to_y":10,"from_value":0.0,"to_value":1.0}}});
        assert!((eval_root(v.clone(), 0, 5, 0) - 2.5).abs() < 1e-12);
        assert!((eval_root(v, 0, 100, 0) - 3.5).abs() < 1e-12);
        let sq = json!({"type":"minecraft:squeeze","argument":2.0});
        assert!((eval_root(sq, 0, 0, 0) - (0.5 - 1.0 / 24.0)).abs() < 1e-12);
    }

    #[test]
    fn spline_cubic_hermite() {
        // Coordinate = y gradient 0..10 -> 0..1; points (0 -> 0, slope 0) and (1 -> 1, slope 0).
        let coord = json!({"type":"minecraft:y_clamped_gradient","from_y":0,"to_y":10,"from_value":0.0,"to_value":1.0});
        let s = json!({"type":"minecraft:spline","spline":{"coordinate":coord,"points":[
            {"location":0.0,"value":0.0,"derivative":0.0},{"location":1.0,"value":1.0,"derivative":0.0}]}});
        // Smoothstep-like: t=0.5 -> 0.5, t=0.25 -> 0.15625.
        assert!((eval_root(s.clone(), 0, 5, 0) - 0.5).abs() < 1e-6);
        assert!((eval_root(s.clone(), 0, 0, 0)).abs() < 1e-6);
        let quarter = eval_root(json!({"type":"minecraft:spline","spline":{"coordinate":
            {"type":"minecraft:y_clamped_gradient","from_y":0,"to_y":8,"from_value":0.0,"to_value":1.0},
            "points":[{"location":0.0,"value":0.0,"derivative":0.0},{"location":1.0,"value":1.0,"derivative":0.0}]}}), 0, 2, 0);
        assert!((quarter - 0.15625).abs() < 1e-6, "{quarter}");
        // Extrapolation uses the end derivative: coordinate saturates at 1 -> value 1.
        assert!((eval_root(s, 0, 50, 0) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn interpolated_matches_trilinear_of_corners() {
        // inner depends linearly on x and y: trilinear interpolation reproduces it exactly.
        let root = json!({"type":"minecraft:interpolated","argument":{"type":"minecraft:add",
            "argument1":{"type":"minecraft:y_clamped_gradient","from_y":-64,"to_y":320,"from_value":-64.0,"to_value":320.0},
            "argument2":{"type":"minecraft:y_clamped_gradient","from_y":-64,"to_y":320,"from_value":0.0,"to_value":1.0}}});
        let doc = json!({"density_function": {}, "noise": {}});
        let (d, ids) = Density::compile(&doc, Xoroshiro::from_seed(0).fork_positional(), &[("r", &root)]);
        let mut c = d.new_ctx();
        d.prepare_chunk(&mut c, 32, 48);
        for &(x, y, z) in &[(33, -60, 50), (47, 100, 63), (32, 319, 48), (40, 7, 55)] {
            let direct = {
                let mut c2 = d.new_ctx();
                d.eval(ids["r"], &mut c2, x, y, z)
            };
            let fast = d.eval(ids["r"], &mut c, x, y, z);
            assert!((direct - fast).abs() < 1e-9, "{direct} {fast}");
        }
    }
}
