//! Nether and End noise terrain, data driven from `noise_settings/{nether,end}.json`
//! (`tools/gen_dim_worldgen_data.py` -> `data/dim_noise.json`): legacy-seeded density graph,
//! cell interpolation, default block / lava sea fill, the surface rule interpreter and the two
//! biome sources (multi-noise nether preset, `TheEndBiomeSource`).

use std::{cell::RefCell, sync::Arc};

use serde_json::Value;

use super::{
    density::{Ctx, Density, DensitySeed, GridCfg},
    random::AnyFactory,
    simplex::EndIslands,
    surface::{BiomeCells, SurfaceCfg, SurfaceSystem, biome_registry_id},
};
use crate::blocks;

/// Layers stored per chunk column (dimension height 256, noise covers the lower 128).
pub const LAYERS: usize = 256;
/// Height of the generated (noise) part.
pub const NOISE_HEIGHT: i32 = 128;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DimKind {
    Nether,
    End,
}

/// Biome registry names used by the two dimensions.
pub const NETHER_BIOMES: [&str; 5] = ["nether_wastes", "soul_sand_valley", "crimson_forest", "warped_forest", "basalt_deltas"];

pub fn quantize(v: f32) -> i64 {
    (v * 10000.0_f32) as i64
}

/// `Climate.Parameter.point` distance of a target value.
fn dist(point: i64, target: i64) -> i64 {
    (target - point).abs()
}

/// Nether preset parameter points: `(temperature, humidity, offset)`; the other four
/// parameters are 0 (`MultiNoiseBiomeSourceParameterList.Preset.NETHER`).
const NETHER_POINTS: [(f32, f32, f32); 5] =
    [(0.0, 0.0, 0.0), (0.0, -0.5, 0.0), (0.4, 0.0, 0.0), (0.0, 0.5, 0.375), (-0.5, 0.0, 0.175)];

/// Index into [`NETHER_BIOMES`] of the nearest parameter point for a climate sample.
pub fn nether_biome_index(temperature: f32, humidity: f32) -> usize {
    nether_biome_index_full(quantize(temperature), quantize(humidity), 0, 0, 0, 0)
}

/// Same with all six quantised target values (`Climate.ParameterPoint.fitness`).
pub fn nether_biome_index_full(t: i64, h: i64, continentalness: i64, erosion: i64, depth: i64, weirdness: i64) -> usize {
    let mut best = (i64::MAX, 0);
    for (i, &(pt, ph, off)) in NETHER_POINTS.iter().enumerate() {
        let offset = quantize(off);
        let fitness = dist(quantize(pt), t).pow(2)
            + dist(quantize(ph), h).pow(2)
            + dist(0, continentalness).pow(2)
            + dist(0, erosion).pow(2)
            + dist(0, depth).pow(2)
            + dist(0, weirdness).pow(2)
            + offset * offset;
        if fitness < best.0 {
            best = (fitness, i);
        }
    }
    best.1
}

/// `TheEndBiomeSource` thresholds applied to the erosion-like island value.
pub fn end_biome_for(chunk_x: i32, chunk_z: i32, erosion: impl FnOnce(i32, i32) -> f64) -> &'static str {
    let (l, m) = (i64::from(chunk_x), i64::from(chunk_z));
    if l * l + m * m <= 4096 {
        return "the_end";
    }
    let n = (chunk_x * 2 + 1) * 8;
    let o = (chunk_z * 2 + 1) * 8;
    let d = erosion(n, o);
    if d > 0.25 {
        "end_highlands"
    } else if d >= -0.0625 {
        "end_midlands"
    } else if d < -0.21875 {
        "small_end_islands"
    } else {
        "end_barrens"
    }
}

/// The four biome ids of a chunk column quart grid (`[qz * 4 + qx]`).
#[derive(Clone, Copy, Debug)]
pub struct Columns(pub [u8; 16]);

impl BiomeCells for Columns {
    fn cell_id(&self, qx: usize, _qy: usize, qz: usize) -> u8 {
        self.0[qz * 4 + qx]
    }
}

fn state_of(v: &Value) -> u32 {
    let name = v["Name"].as_str().unwrap().trim_start_matches("minecraft:");
    let props: Vec<(&str, &str)> = match v["Properties"].as_object() {
        Some(map) => map.iter().map(|(k, v)| (k.as_str(), v.as_str().unwrap())).collect(),
        None => Vec::new(),
    };
    crate::wgblocks::props(name, &props)
}

thread_local! {
    static CTX: RefCell<Option<((DimKind, i64), Ctx)>> = const { RefCell::new(None) };
}

/// One generated chunk (terrain + surface; features come later).
pub struct Filled {
    /// `((y) << 8) | (z << 4) | x`, [`LAYERS`] layers.
    pub blocks: Vec<u16>,
    /// Highest non-air y per column `[z * 16 + x]`, -1 if the column is empty.
    pub top: [i16; 256],
}

pub struct DimNoise {
    pub kind: DimKind,
    seed: i64,
    density: Density,
    final_density: usize,
    temperature: usize,
    vegetation: usize,
    erosion: usize,
    surface: SurfaceSystem,
    sea_level: i32,
    default_block: u32,
    fluid: u32,
    ids: Vec<u8>,
    cache: super::memo::Memo<(i32, i32), Columns>,
    base: super::memo::Memo<(i32, i32), Arc<Filled>>,
}

impl DimNoise {
    pub fn new(kind: DimKind, seed: i64) -> Self {
        let base: Value = serde_json::from_str(super::DATA).expect("bundled worldgen data");
        let mut json: Value = serde_json::from_str(include_str!("data/dim_noise.json")).expect("bundled dim data");
        let settings = json[if kind == DimKind::Nether { "nether" } else { "end" }].clone();
        // Shared density functions / noises live in the overworld bundle.
        let mut df = base["density_function"].as_object().unwrap().clone();
        df.extend(json["density_function"].as_object().unwrap().clone());
        json["density_function"] = Value::Object(df);
        json["noise"] = base["noise"].clone();

        let legacy = settings["legacy_random_source"].as_bool().unwrap_or(false);
        let factory = AnyFactory::from_seed(seed, legacy);
        let cfg = GridCfg::from_json(&settings["noise"]);
        let router = &settings["noise_router"];
        let roots: Vec<(&str, &Value)> =
            ["final_density", "temperature", "vegetation", "erosion"].iter().map(|k| (*k, &router[*k])).collect();
        let (density, ids) = Density::compile_with(&json, DensitySeed { factory, level_seed: seed }, cfg, &roots);
        let default_block = state_of(&settings["default_block"]);
        let fluid = state_of(&settings["default_fluid"]);
        let height = settings["noise"]["height"].as_i64().unwrap() as i32;
        let surface = SurfaceSystem::with_rule(
            &json,
            &settings["surface_rule"],
            seed,
            SurfaceCfg { min_y: cfg.min_y, height, default_block, legacy_random: legacy, overworld: false },
        );
        let names: &[&str] = if kind == DimKind::Nether { &NETHER_BIOMES } else { &["the_end", "end_highlands", "end_midlands", "small_end_islands", "end_barrens"] };
        Self {
            kind,
            seed,
            final_density: ids["final_density"],
            temperature: ids["temperature"],
            vegetation: ids["vegetation"],
            erosion: ids["erosion"],
            density,
            surface,
            sea_level: settings["sea_level"].as_i64().unwrap() as i32,
            default_block,
            fluid,
            ids: names.iter().map(|n| biome_registry_id(n)).collect(),
            cache: super::memo::Memo::new(2048),
            base: super::memo::Memo::new(192),
        }
    }

    pub fn default_block(&self) -> u32 {
        self.default_block
    }

    pub fn sea_level(&self) -> i32 {
        self.sea_level
    }

    /// Registry id of a biome name used by this dimension.
    pub fn biome_id(&self, name: &str) -> u8 {
        biome_registry_id(name)
    }

    fn with_ctx<R>(&self, f: impl FnOnce(&Density, &mut Ctx) -> R) -> R {
        let key = (self.kind, self.seed);
        CTX.with(|cell| {
            let mut slot = cell.borrow_mut();
            if slot.as_ref().is_none_or(|(k, _)| *k != key) {
                *slot = Some((key, self.density.new_ctx()));
            }
            f(&self.density, &mut slot.as_mut().unwrap().1)
        })
    }

    /// Raw `final_density` at a block position (non interpolated).
    pub fn final_density(&self, x: i32, y: i32, z: i32) -> f64 {
        self.with_ctx(|d, c| d.eval(self.final_density, c, x, y, z))
    }

    /// Climate `(temperature, humidity)` at a quart cell (block coordinates `qx << 2`, `qz << 2`).
    pub fn climate(&self, bx: i32, bz: i32) -> (f32, f32) {
        self.with_ctx(|d, c| (d.eval(self.temperature, c, bx, 0, bz) as f32, d.eval(self.vegetation, c, bx, 0, bz) as f32))
    }

    /// The `end_islands` value used by the End biome source (`erosion` router output).
    pub fn erosion(&self, x: i32, z: i32) -> f64 {
        self.with_ctx(|d, c| d.eval(self.erosion, c, x, 64, z))
    }

    /// Biome registry id of a chunk column quart.
    fn column_biome(&self, chunk_x: i32, chunk_z: i32, qx: i32, qz: i32) -> u8 {
        match self.kind {
            DimKind::Nether => {
                let (t, h) = self.climate((chunk_x * 16) + qx * 4, (chunk_z * 16) + qz * 4);
                self.ids[nether_biome_index(t, h)]
            }
            DimKind::End => {
                let name = end_biome_for(chunk_x, chunk_z, |x, z| self.erosion(x, z));
                biome_registry_id(name)
            }
        }
    }

    /// Biome registry ids of the 4x4 quart columns of a chunk (cached).
    pub fn columns(&self, chunk_x: i32, chunk_z: i32) -> Columns {
        self.cache.get_or_init((chunk_x, chunk_z), || {
            let mut cols = [0_u8; 16];
            if self.kind == DimKind::End {
                let id = self.column_biome(chunk_x, chunk_z, 0, 0);
                cols.fill(id);
            } else {
                for qz in 0..4 {
                    for qx in 0..4 {
                        cols[(qz * 4 + qx) as usize] = self.column_biome(chunk_x, chunk_z, qx, qz);
                    }
                }
            }
            Columns(cols)
        })
    }

    /// Biome registry id at a block position.
    pub fn biome_id_at(&self, x: i32, z: i32) -> u8 {
        let c = self.columns(x.div_euclid(16), z.div_euclid(16));
        c.0[(((z & 15) >> 2) * 4 + ((x & 15) >> 2)) as usize]
    }

    /// Noise fill (default block / fluid / air) of the lower 128 layers.
    pub fn fill(&self, chunk_x: i32, chunk_z: i32) -> Filled {
        let (ox, oz) = (chunk_x * 16, chunk_z * 16);
        let mut data = vec![blocks::AIR as u16; LAYERS * 256];
        let mut top = [-1_i16; 256];
        self.with_ctx(|d, ctx| {
            d.prepare_chunk(ctx, ox, oz);
            for lz in 0..16_usize {
                for lx in 0..16_usize {
                    let col = lz * 16 + lx;
                    for y in (0..NOISE_HEIGHT).rev() {
                        let dens = d.eval(self.final_density, ctx, ox + lx as i32, y, oz + lz as i32);
                        let state = if dens > 0.0 {
                            self.default_block
                        } else if y < self.sea_level {
                            self.fluid
                        } else {
                            blocks::AIR
                        };
                        if state == blocks::AIR {
                            continue;
                        }
                        data[((y as usize) << 8) | col] = state as u16;
                        if top[col] < 0 {
                            top[col] = y as i16;
                        }
                    }
                }
            }
            d.end_chunk(ctx);
        });
        Filled { blocks: data, top }
    }

    /// Fill plus the dimension's surface rule (bedrock, nylium, soul sand, ...).
    pub fn generate(&self, chunk_x: i32, chunk_z: i32) -> Filled {
        let mut filled = self.fill(chunk_x, chunk_z);
        let cols = self.columns(chunk_x, chunk_z);
        let surface: [i16; 256] = filled.top;
        self.surface.build_surface(&mut filled.blocks, &surface, &cols, chunk_x, chunk_z);
        filled
    }
}

impl DimNoise {
    /// [`Self::generate`] through a small FIFO cache (neighbouring chunks are needed by features).
    pub fn base_chunk(&self, chunk_x: i32, chunk_z: i32) -> Arc<Filled> {
        self.base.get_or_init((chunk_x, chunk_z), || Arc::new(self.generate(chunk_x, chunk_z)))
    }
}

pub fn nether() -> Arc<DimNoise> {
    static N: super::memo::SeededMemo<(), Arc<DimNoise>> = super::memo::SeededMemo::new(4);
    N.get_or_init((), || Arc::new(DimNoise::new(DimKind::Nether, super::seed())))
}

pub fn end() -> Arc<DimNoise> {
    static E: super::memo::SeededMemo<(), Arc<DimNoise>> = super::memo::SeededMemo::new(4);
    E.get_or_init((), || Arc::new(DimNoise::new(DimKind::End, super::seed())))
}

/// Shared `EndIslands` instance for callers that only need the density value.
pub fn end_islands() -> Arc<EndIslands> {
    static I: super::memo::SeededMemo<(), Arc<EndIslands>> = super::memo::SeededMemo::new(4);
    I.get_or_init((), || Arc::new(EndIslands::new(super::seed())))
}

/// Per-quart-column biome registry ids (`[qz * 4 + qx]`) of a Nether / End chunk.
pub fn biome_columns(dim: crate::world::Dimension, chunk_x: i32, chunk_z: i32) -> Option<[u8; 16]> {
    use crate::world::Dimension;
    match dim {
        Dimension::Nether => Some(nether().columns(chunk_x, chunk_z).0),
        Dimension::End => Some(end().columns(chunk_x, chunk_z).0),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nether_biome_points_select_their_own_biome() {
        for (i, &(t, h, _)) in NETHER_POINTS.iter().enumerate() {
            // Exactly on a point (offset 0 targets): points with offsets lose to the origin only
            // when they sit exactly on it.
            let idx = nether_biome_index(t, h);
            if NETHER_POINTS[i].2 == 0.0 {
                assert_eq!(idx, i, "{t} {h}");
            }
        }
        assert_eq!(nether_biome_index(0.0, 0.0), 0);
        assert_eq!(NETHER_BIOMES[nether_biome_index(0.0, -0.5)], "soul_sand_valley");
        assert_eq!(NETHER_BIOMES[nether_biome_index(0.4, 0.0)], "crimson_forest");
        // Warped forest and basalt deltas are penalised by their offset, so they need a strong
        // humidity / temperature signal to win.
        assert_eq!(NETHER_BIOMES[nether_biome_index(0.0, 0.5)], "warped_forest");
        assert_eq!(NETHER_BIOMES[nether_biome_index(-0.5, 0.0)], "basalt_deltas");
        assert_eq!(NETHER_BIOMES[nether_biome_index(0.02, 0.02)], "nether_wastes");
        assert_eq!(NETHER_BIOMES[nether_biome_index(0.0, 0.3)], "nether_wastes");
        assert_eq!(NETHER_BIOMES[nether_biome_index(0.0, 0.45)], "warped_forest");
    }

    #[test]
    fn end_biomes_by_distance_and_erosion() {
        assert_eq!(end_biome_for(0, 0, |_, _| 0.9), "the_end");
        assert_eq!(end_biome_for(64, 0, |_, _| 0.9), "the_end");
        assert_eq!(end_biome_for(65, 0, |_, _| 0.9), "end_highlands");
        assert_eq!(end_biome_for(65, 0, |_, _| 0.1), "end_midlands");
        assert_eq!(end_biome_for(65, 0, |_, _| -0.1), "end_barrens");
        assert_eq!(end_biome_for(65, 0, |_, _| -0.5), "small_end_islands");
        // Sampled at the doubled-chunk centre.
        end_biome_for(70, -3, |x, z| {
            assert_eq!((x, z), (70 * 16 + 8, -3 * 16 + 8));
            0.0
        });
    }

    #[test]
    fn nether_has_lava_sea_bedrock_and_vanilla_surface() {
        let n = nether();
        let mut lava31 = 0;
        let mut netherrack = 0;
        let mut saw_roof = false;
        for (cx, cz) in [(0, 0), (5, -3), (-8, 9)] {
            let f = n.generate(cx, cz);
            let at = |x: usize, y: usize, z: usize| u32::from(f.blocks[(y << 8) | (z << 4) | x]);
            for z in 0..16 {
                for x in 0..16 {
                    // Bedrock floor y 0 and roof y 127 are solid bedrock everywhere.
                    assert_eq!(at(x, 0, z), blocks::BEDROCK);
                    assert_eq!(at(x, 127, z), blocks::BEDROCK);
                    saw_roof = true;
                    for y in 5..123 {
                        assert_ne!(at(x, y, z), blocks::BEDROCK, "{x} {y} {z}");
                    }
                    if at(x, 31, z) == blocks::LAVA {
                        lava31 += 1;
                    }
                    for y in 0..32 {
                        let b = at(x, y, z);
                        if b == blocks::AIR {
                            panic!("air below the lava sea at {x} {y} {z}");
                        }
                    }
                    if at(x, 60, z) == blocks::NETHERRACK {
                        netherrack += 1;
                    }
                    // Nothing above the noise height.
                    assert_eq!(at(x, 200, z), blocks::AIR);
                }
            }
        }
        assert!(saw_roof);
        assert!(lava31 > 50, "lava at y 31: {lava31}");
        assert!(netherrack > 20, "{netherrack}");
    }
}
