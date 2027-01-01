//! Vanilla `SurfaceSystem`: interprets the overworld `surface_rule` (bundled from
//! `noise_settings/overworld.json`) on a filled chunk. Handles `sequence`, `condition`, `block`,
//! `bandlands` rules and the biome / noise_threshold / vertical_gradient / y_above / water /
//! temperature / steep / hole / above_preliminary_surface / stone_depth / not conditions.
//!
//! Not ported: icebergs and the eroded-badlands pillar extension.

use std::cell::Cell;

use serde_json::Value;

use super::{
    HEIGHT, MIN_Y,
    biome_source::ChunkBiomes,
    noise::NormalNoise,
    random::{AnyFactory, NoiseRng, Xoroshiro},
};
use crate::{biomes::Biome, blocks};

/// Per-chunk biome lookup used by the `biome` / `temperature` conditions
/// (`(qy * 4 + qz) * 4 + qx` cell, registry id result).
pub trait BiomeCells {
    fn cell_id(&self, qx: usize, qy: usize, qz: usize) -> u8;
}

impl BiomeCells for ChunkBiomes {
    fn cell_id(&self, qx: usize, qy: usize, qz: usize) -> u8 {
        self.cell(qx, qy, qz).registry_id()
    }
}

impl BiomeCells for std::sync::MutexGuard<'_, ChunkBiomes> {
    fn cell_id(&self, qx: usize, qy: usize, qz: usize) -> u8 {
        self.cell(qx, qy, qz).registry_id()
    }
}

/// Network id of a biome registry entry (`minecraft:` prefix optional).
pub fn biome_registry_id(name: &str) -> u8 {
    let full = if name.contains(':') { name.to_owned() } else { format!("minecraft:{name}") };
    let (_, entries) = mc_protocol::registries::SYNCED_REGISTRIES
        .iter()
        .find(|(id, _)| *id == "minecraft:worldgen/biome")
        .expect("biome registry");
    entries.iter().position(|e| *e == full).unwrap_or_else(|| panic!("biome {full}")) as u8
}

/// Dimension parameters of a [`SurfaceSystem`].
#[derive(Clone, Copy, Debug)]
pub struct SurfaceCfg {
    pub min_y: i32,
    pub height: i32,
    pub default_block: u32,
    pub legacy_random: bool,
    pub overworld: bool,
}

enum Cond {
    Biome(Vec<u8>),
    Noise { noise: usize, min: f64, max: f64 },
    Gradient { factory: AnyFactory, true_at: i32, false_at: i32 },
    YAbove { anchor: i32, mult: i32, stone: bool },
    Water { offset: i32, mult: i32, stone: bool },
    Temperature,
    Steep,
    Hole,
    AbovePreliminary,
    StoneDepth { offset: i32, surface: bool, secondary: i32, ceiling: bool },
    Not(Box<Cond>),
}

enum Rule {
    Seq(Vec<Rule>),
    If(Cond, Box<Rule>),
    Block(u32),
    Bands,
}

pub struct SurfaceSystem {
    rule: Rule,
    noises: Vec<NormalNoise>,
    surface_noise: usize,
    secondary_noise: usize,
    clay_offset_noise: usize,
    noise_random: AnyFactory,
    bands: Vec<u32>,
    cfg: SurfaceCfg,
}

/// Per-position evaluation state.
struct Ctx<'a> {
    x: i32,
    z: i32,
    y: i32,
    surface_depth: i32,
    secondary: Cell<Option<f64>>,
    min_surface_level: i32,
    stone_above: i32,
    stone_below: i32,
    water_height: i32,
    steep: Cell<Option<bool>>,
    /// WORLD_SURFACE heights (top non-air y) of the chunk, `[z * 16 + x]`.
    heights: &'a [i16; 256],
    biomes: &'a dyn BiomeCells,
    biome: Cell<Option<u8>>,
}

fn is_fluid(state: u32) -> bool {
    (blocks::WATER..=blocks::WATER + 15).contains(&state) || (blocks::LAVA..=blocks::LAVA + 15).contains(&state)
}

fn anchor(v: &Value, min_y: i32, height: i32) -> i32 {
    if let Some(n) = v["absolute"].as_i64() {
        n as i32
    } else if let Some(n) = v["above_bottom"].as_i64() {
        min_y + n as i32
    } else if let Some(n) = v["below_top"].as_i64() {
        min_y + height - 1 - n as i32
    } else {
        panic!("unknown vertical anchor {v}")
    }
}

struct Compiler<'a> {
    json: &'a Value,
    factory: AnyFactory,
    min_y: i32,
    height: i32,
    noises: Vec<NormalNoise>,
    names: Vec<String>,
}

impl Compiler<'_> {
    fn noise(&mut self, name: &str) -> usize {
        if let Some(i) = self.names.iter().position(|n| n == name) {
            return i;
        }
        let params = &self.json["noise"][name];
        let first = params["firstOctave"].as_i64().unwrap_or_else(|| panic!("unknown noise {name}")) as i32;
        let amps: Vec<f64> = params["amplitudes"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
        let mut random = self.factory.from_hash_of(name);
        self.noises.push(NormalNoise::create(&mut random, first, &amps));
        self.names.push(name.to_string());
        self.noises.len() - 1
    }

    fn state(v: &Value) -> u32 {
        let name = v["Name"].as_str().unwrap().trim_start_matches("minecraft:");
        let props: Vec<(&str, &str)> = match v["Properties"].as_object() {
            Some(map) => map.iter().map(|(k, v)| (k.as_str(), v.as_str().unwrap())).collect(),
            None => Vec::new(),
        };
        crate::wgblocks::props(name, &props)
    }

    fn cond(&mut self, v: &Value) -> Cond {
        let ty = v["type"].as_str().unwrap().trim_start_matches("minecraft:");
        let int = |key: &str| v[key].as_i64().unwrap_or(0) as i32;
        let flag = |key: &str| v[key].as_bool().unwrap_or(false);
        match ty {
            "biome" => Cond::Biome(
                v["biome_is"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|b| biome_registry_id(b.as_str().unwrap()))
                    .collect(),
            ),
            "noise_threshold" => Cond::Noise {
                noise: self.noise(v["noise"].as_str().unwrap()),
                min: v["min_threshold"].as_f64().unwrap(),
                max: v["max_threshold"].as_f64().unwrap(),
            },
            "vertical_gradient" => Cond::Gradient {
                factory: self.factory.from_hash_of(v["random_name"].as_str().unwrap()).fork_factory(),
                true_at: anchor(&v["true_at_and_below"], self.min_y, self.height),
                false_at: anchor(&v["false_at_and_above"], self.min_y, self.height),
            },
            "y_above" => Cond::YAbove {
                anchor: anchor(&v["anchor"], self.min_y, self.height),
                mult: int("surface_depth_multiplier"),
                stone: flag("add_stone_depth"),
            },
            "water" => Cond::Water {
                offset: int("offset"),
                mult: int("surface_depth_multiplier"),
                stone: flag("add_stone_depth"),
            },
            "temperature" => Cond::Temperature,
            "steep" => Cond::Steep,
            "hole" => Cond::Hole,
            "above_preliminary_surface" => Cond::AbovePreliminary,
            "stone_depth" => Cond::StoneDepth {
                offset: int("offset"),
                surface: flag("add_surface_depth"),
                secondary: int("secondary_depth_range"),
                ceiling: v["surface_type"].as_str() == Some("ceiling"),
            },
            "not" => Cond::Not(Box::new(self.cond(&v["invert"]))),
            other => panic!("unsupported surface condition {other}"),
        }
    }

    fn rule(&mut self, v: &Value) -> Rule {
        let ty = v["type"].as_str().unwrap().trim_start_matches("minecraft:");
        match ty {
            "sequence" => Rule::Seq(v["sequence"].as_array().unwrap().iter().map(|r| self.rule(r)).collect()),
            "condition" => Rule::If(self.cond(&v["if_true"]), Box::new(self.rule(&v["then_run"]))),
            "block" => Rule::Block(Self::state(&v["result_state"])),
            "bandlands" => Rule::Bands,
            other => panic!("unsupported surface rule {other}"),
        }
    }
}

fn make_bands(random: &mut Xoroshiro, bands: &mut [u32], min_size: i32, state: u32) {
    let count = random.next_int_bound(10) + 6;
    for _ in 0..count {
        let size = min_size + random.next_int_bound(3);
        let start = random.next_int_bound(192);
        let mut j = 0;
        while start + j < 192 && j < size {
            bands[(start + j) as usize] = state;
            j += 1;
        }
    }
}

fn generate_bands(random: &mut Xoroshiro) -> Vec<u32> {
    let st = crate::wgblocks::state;
    let mut bands = vec![st("terracotta"); 192];
    let mut i = 0;
    while i < 192 {
        i += random.next_int_bound(5) + 1;
        if i < 192 {
            bands[i as usize] = st("orange_terracotta");
        }
        i += 1;
    }
    make_bands(random, &mut bands, 1, st("yellow_terracotta"));
    make_bands(random, &mut bands, 2, st("brown_terracotta"));
    make_bands(random, &mut bands, 1, st("red_terracotta"));
    let count = random.next_int_bound(7) + 9;
    let (mut n, mut j) = (0, 0);
    while n < count && j < 192 {
        bands[j as usize] = st("white_terracotta");
        if j - 1 > 0 && random.next_boolean() {
            bands[(j - 1) as usize] = st("light_gray_terracotta");
        }
        if j + 1 < 192 && random.next_boolean() {
            bands[(j + 1) as usize] = st("light_gray_terracotta");
        }
        n += 1;
        j += random.next_int_bound(16) + 4;
    }
    bands
}

impl SurfaceSystem {
    pub fn new(seed: i64) -> Self {
        let json: Value = serde_json::from_str(super::DATA).expect("bundled worldgen data");
        let cfg = SurfaceCfg { min_y: MIN_Y, height: HEIGHT, default_block: blocks::STONE, legacy_random: false, overworld: true };
        Self::with_rule(&json, &json["noise_settings"]["surface_rule"], seed, cfg)
    }

    /// Compiles `rule` against a noise dictionary (`json["noise"]`) for any dimension.
    pub fn with_rule(json: &Value, rule: &Value, seed: i64, cfg: SurfaceCfg) -> Self {
        let factory = AnyFactory::from_seed(seed, cfg.legacy_random);
        let mut compiler =
            Compiler { json, factory, min_y: cfg.min_y, height: cfg.height, noises: Vec::new(), names: Vec::new() };
        let rule = compiler.rule(rule);
        let surface_noise = compiler.noise("minecraft:surface");
        let secondary_noise = compiler.noise("minecraft:surface_secondary");
        let clay_offset_noise = compiler.noise("minecraft:clay_bands_offset");
        let bands = if cfg.overworld {
            let AnyFactory::X(xf) = factory else { unreachable!() };
            generate_bands(&mut xf.from_hash_of("minecraft:clay_bands"))
        } else {
            Vec::new()
        };
        Self {
            rule,
            noises: compiler.noises,
            surface_noise,
            secondary_noise,
            clay_offset_noise,
            noise_random: factory.from_hash_of("minecraft:surface").fork_factory(),
            bands,
            cfg,
        }
    }

    fn surface_depth(&self, x: i32, z: i32) -> i32 {
        let n = self.noises[self.surface_noise].get_value(f64::from(x), 0.0, f64::from(z));
        let r = self.noise_random.at(x, 0, z).next_double();
        (n * 2.75 + 3.0 + r * 0.25) as i32
    }

    fn band(&self, x: i32, y: i32, z: i32) -> u32 {
        let off = (self.noises[self.clay_offset_noise].get_value(f64::from(x), 0.0, f64::from(z)) * 4.0 + 0.5).floor() as i32;
        let len = self.bands.len() as i32;
        self.bands[((y + off + len).rem_euclid(len)) as usize]
    }

    fn biome(&self, ctx: &Ctx) -> u8 {
        if let Some(b) = ctx.biome.get() {
            return b;
        }
        let b = ctx.biomes.cell_id(
            ((ctx.x & 15) >> 2) as usize,
            ((ctx.y - self.cfg.min_y) >> 2) as usize,
            ((ctx.z & 15) >> 2) as usize,
        );
        ctx.biome.set(Some(b));
        b
    }

    fn secondary(&self, ctx: &Ctx) -> f64 {
        if let Some(v) = ctx.secondary.get() {
            return v;
        }
        let v = self.noises[self.secondary_noise].get_value(f64::from(ctx.x), 0.0, f64::from(ctx.z));
        ctx.secondary.set(Some(v));
        v
    }

    fn test(&self, cond: &Cond, ctx: &Ctx) -> bool {
        match cond {
            Cond::Biome(list) => list.contains(&self.biome(ctx)),
            Cond::Noise { noise, min, max } => {
                let v = self.noises[*noise].get_value(f64::from(ctx.x), 0.0, f64::from(ctx.z));
                v >= *min && v <= *max
            }
            Cond::Gradient { factory, true_at, false_at } => {
                if ctx.y <= *true_at {
                    true
                } else if ctx.y >= *false_at {
                    false
                } else {
                    let p = 1.0 - f64::from(ctx.y - true_at) / f64::from(false_at - true_at);
                    f64::from(factory.at(ctx.x, ctx.y, ctx.z).next_float()) < p
                }
            }
            Cond::YAbove { anchor, mult, stone } => {
                ctx.y + if *stone { ctx.stone_above } else { 0 } >= anchor + ctx.surface_depth * mult
            }
            Cond::Water { offset, mult, stone } => {
                ctx.water_height == i32::MIN
                    || ctx.y + if *stone { ctx.stone_above } else { 0 }
                        >= ctx.water_height + offset + ctx.surface_depth * mult
            }
            Cond::Temperature => self.biome(ctx) == Biome::FrozenOcean.registry_id(),
            Cond::Steep => {
                if let Some(v) = ctx.steep.get() {
                    return v;
                }
                let (i, j) = ((ctx.x & 15) as usize, (ctx.z & 15) as usize);
                let h = |x: usize, z: usize| i32::from(ctx.heights[z * 16 + x]);
                let (k, l) = (j.saturating_sub(1), (j + 1).min(15));
                let mut steep = h(i, l) >= h(i, k) + 4;
                if !steep {
                    let (m, n) = (i.saturating_sub(1), (i + 1).min(15));
                    steep = h(m, j) >= h(n, j) + 4;
                }
                ctx.steep.set(Some(steep));
                steep
            }
            Cond::Hole => ctx.surface_depth <= 0,
            Cond::AbovePreliminary => ctx.y >= ctx.min_surface_level,
            Cond::StoneDepth { offset, surface, secondary, ceiling } => {
                let depth = if *ceiling { ctx.stone_below } else { ctx.stone_above };
                let sd = if *surface { ctx.surface_depth } else { 0 };
                let sec = if *secondary == 0 {
                    0
                } else {
                    ((self.secondary(ctx) + 1.0) / 2.0 * f64::from(*secondary)) as i32
                };
                depth <= 1 + offset + sd + sec
            }
            Cond::Not(inner) => !self.test(inner, ctx),
        }
    }

    fn apply(&self, rule: &Rule, ctx: &Ctx) -> Option<u32> {
        match rule {
            Rule::Block(state) => Some(*state),
            Rule::Bands => Some(self.band(ctx.x, ctx.y, ctx.z)),
            Rule::If(cond, then) => {
                if self.test(cond, ctx) { self.apply(then, ctx) } else { None }
            }
            Rule::Seq(rules) => rules.iter().find_map(|r| self.apply(r, ctx)),
        }
    }

    fn make_ctx<'a>(
        &self,
        x: i32,
        z: i32,
        heights: &'a [i16; 256],
        biomes: &'a dyn BiomeCells,
        prelim: &[i32; 16],
    ) -> Ctx<'a> {
        let surface_depth = self.surface_depth(x, z);
        let quart = (((z & 15) >> 2) * 4 + ((x & 15) >> 2)) as usize;
        Ctx {
            x,
            z,
            y: 0,
            surface_depth,
            secondary: Cell::new(None),
            min_surface_level: prelim[quart] + surface_depth - 8,
            stone_above: 0,
            stone_below: 0,
            water_height: i32::MIN,
            steep: Cell::new(None),
            heights,
            biomes,
            biome: Cell::new(None),
        }
    }

    fn prelim_levels(chunk_x: i32, chunk_z: i32) -> [i32; 16] {
        let mut out = [0; 16];
        for qz in 0..4 {
            for qx in 0..4 {
                out[qz * 4 + qx] = super::router().sample(
                    "preliminary_surface_level",
                    chunk_x * 16 + qx as i32 * 4,
                    0,
                    chunk_z * 16 + qz as i32 * 4,
                ) as i32;
            }
        }
        out
    }

    /// Surface-rule result for the topmost solid block of every column (`None` where the
    /// rule leaves the block alone or it is not default stone). Used for cheap column queries.
    pub fn top_blocks(
        &self,
        data: &[u16],
        surface: &[i16; 256],
        floor: &[i16; 256],
        biomes: &dyn BiomeCells,
        chunk_x: i32,
        chunk_z: i32,
    ) -> [Option<u32>; 256] {
        let prelim = if self.cfg.overworld { Self::prelim_levels(chunk_x, chunk_z) } else { [0; 16] };
        let (min_y, height) = (self.cfg.min_y, self.cfg.height);
        let mut out = [None; 256];
        for lz in 0..16_usize {
            for lx in 0..16_usize {
                let col = lz * 16 + lx;
                let top = i32::from(floor[col]);
                if top < min_y {
                    continue;
                }
                let at = (((top - min_y) as usize) << 8) | col;
                if u32::from(data[at]) != self.cfg.default_block {
                    continue;
                }
                let (x, z) = (chunk_x * 16 + lx as i32, chunk_z * 16 + lz as i32);
                let mut ctx = self.make_ctx(x, z, surface, biomes, &prelim);
                // Fluid directly above the floor sets the water height.
                let mut y = top + 1;
                while y < min_y + height && is_fluid(u32::from(data[(((y - min_y) as usize) << 8) | col])) {
                    y += 1;
                }
                ctx.water_height = if y > top + 1 { y } else { i32::MIN };
                let mut k = top - 1;
                let mut below = min_y;
                while k >= min_y {
                    let s = u32::from(data[(((k - min_y) as usize) << 8) | col]);
                    if s == blocks::AIR || is_fluid(s) {
                        below = k + 1;
                        break;
                    }
                    k -= 1;
                }
                ctx.y = top;
                ctx.stone_above = 1;
                ctx.stone_below = top - below + 1;
                out[col] = self.apply(&self.rule, &ctx);
            }
        }
        out
    }

    /// Runs the surface rule over every column of a filled chunk (in place).
    pub fn build_surface(
        &self,
        data: &mut [u16],
        surface: &[i16; 256],
        biomes: &dyn BiomeCells,
        chunk_x: i32,
        chunk_z: i32,
    ) {
        let prelim = if self.cfg.overworld { Self::prelim_levels(chunk_x, chunk_z) } else { [0; 16] };
        let min_y = self.cfg.min_y;
        for lz in 0..16_usize {
            for lx in 0..16_usize {
                let col = lz * 16 + lx;
                let start = i32::from(surface[col]);
                if start < min_y {
                    continue;
                }
                let (x, z) = (chunk_x * 16 + lx as i32, chunk_z * 16 + lz as i32);
                let mut ctx = self.make_ctx(x, z, surface, biomes, &prelim);
                let (mut stone_above, mut water_height) = (0, i32::MIN);
                let mut next_ceiling = i32::MAX;
                for y in (min_y..=start).rev() {
                    let at = (((y - min_y) as usize) << 8) | col;
                    let state = u32::from(data[at]);
                    if state == blocks::AIR {
                        stone_above = 0;
                        water_height = i32::MIN;
                        continue;
                    }
                    if is_fluid(state) {
                        if water_height == i32::MIN {
                            water_height = y + 1;
                        }
                        continue;
                    }
                    if next_ceiling >= y {
                        next_ceiling = min_y;
                        let mut k = y - 1;
                        while k >= min_y {
                            let s = u32::from(data[(((k - min_y) as usize) << 8) | col]);
                            if s == blocks::AIR || is_fluid(s) {
                                next_ceiling = k + 1;
                                break;
                            }
                            k -= 1;
                        }
                    }
                    stone_above += 1;
                    if state != self.cfg.default_block {
                        continue;
                    }
                    ctx.y = y;
                    ctx.stone_above = stone_above;
                    ctx.stone_below = y - next_ceiling + 1;
                    ctx.water_height = water_height;
                    ctx.biome.set(None);
                    if let Some(result) = self.apply(&self.rule, &ctx) {
                        data[at] = result as u16;
                    }
                }
            }
        }
    }
}

pub fn system() -> std::sync::Arc<SurfaceSystem> {
    use std::sync::Arc;
    static SYSTEM: super::memo::SeededMemo<(), Arc<SurfaceSystem>> = super::memo::SeededMemo::new(4);
    SYSTEM.get_or_init((), || Arc::new(SurfaceSystem::new(super::seed())))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rule_compiles_and_bands_are_terracotta() {
        let s = SurfaceSystem::new(1);
        assert_eq!(s.bands.len(), 192);
        let terracotta = crate::wgblocks::state("terracotta");
        assert!(s.bands.iter().filter(|b| **b != terracotta).count() > 20);
        let _ = s.band(10, 80, 10);
    }
}
