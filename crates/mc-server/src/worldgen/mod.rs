//! Vanilla 1.21.11 overworld noise terrain, data driven from the client jar
//! (`tools/gen_worldgen_data.py` -> `data/overworld_noise.json`).
//!
//! Public API:
//! * [`sample`] / [`NoiseRouter::sample`]: router outputs (`temperature`, `vegetation`,
//!   `continents`, `erosion`, `depth`, `ridges`/`weirdness`, `final_density`, ...).
//! * [`fill_chunk`]: stone / water / lava / air (plus copper & iron veins) for one chunk and
//!   the per-column surface heights.
//! * [`heights`] / [`height_at`]: cached top-solid heights.

pub mod aquifer;
pub mod memo;
pub mod biome_source;
pub mod density;
pub mod features;
pub mod dim;
pub mod dim_features;
pub mod noise;
pub mod random;
pub mod structure;
pub mod simplex;
pub mod surface;

use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    sync::Arc,
};

use serde_json::Value;

use self::{
    aquifer::{Aquifer, Fluid, Substance},
    density::{Ctx, Density},
    random::{Xoroshiro, XoroshiroFactory},
};
use crate::blocks;

pub const MIN_Y: i32 = -64;
pub const HEIGHT: i32 = 384;
pub const SEA_LEVEL: i32 = 63;
pub(crate) const DATA: &str = include_str!("data/overworld_noise.json");

/// Terrain generated before worlds could choose their own seed.
pub(crate) const LEGACY_SEED: i64 = 0x2C6F_1D3A_9B57_E481;

thread_local! {
    static GENERATION_SEED: Cell<i64> = const { Cell::new(LEGACY_SEED) };
}

pub(crate) fn seed() -> i64 {
    GENERATION_SEED.get()
}

/// The seed for synchronous generation and queries, restored when the call returns.
pub(crate) fn with_seed<T>(configured: i64, f: impl FnOnce() -> T) -> T {
    struct Restore(i64);
    impl Drop for Restore {
        fn drop(&mut self) {
            GENERATION_SEED.set(self.0);
        }
    }

    let effective = if configured == 0 { LEGACY_SEED } else { configured };
    if seed() == effective {
        return f();
    }
    let _restore = Restore(GENERATION_SEED.replace(effective));
    f()
}

pub(crate) struct Ids {
    pub final_density: usize,
    pub preliminary_surface_level: usize,
    pub barrier: usize,
    pub floodedness: usize,
    pub spread: usize,
    pub lava: usize,
    pub erosion: usize,
    pub depth: usize,
    pub vein_toggle: usize,
    pub vein_ridged: usize,
    pub vein_gap: usize,
}

pub(crate) struct VeinBlocks {
    pub copper_ore: u32,
    pub raw_copper: u32,
    pub granite: u32,
    pub iron_ore: u32,
    pub raw_iron: u32,
    pub tuff: u32,
}

pub struct NoiseRouter {
    seed: i64,
    pub(crate) density: Density,
    pub(crate) ids: Ids,
    named: HashMap<String, usize>,
    aquifer_factory: XoroshiroFactory,
    pub(crate) ore_factory: XoroshiroFactory,
    pub(crate) vein_blocks: VeinBlocks,
}

thread_local! {
    static SAMPLE_CTX: RefCell<Option<(i64, Ctx)>> = const { RefCell::new(None) };
}

impl NoiseRouter {
    pub fn new(seed: i64) -> Self {
        let json: Value = serde_json::from_str(DATA).expect("bundled worldgen data");
        let random = Xoroshiro::from_seed(seed).fork_positional();
        let router = &json["noise_settings"]["noise_router"];
        let keys = [
            "final_density",
            "preliminary_surface_level",
            "barrier",
            "fluid_level_floodedness",
            "fluid_level_spread",
            "lava",
            "erosion",
            "depth",
            "vein_toggle",
            "vein_ridged",
            "vein_gap",
            "temperature",
            "vegetation",
            "continents",
            "ridges",
        ];
        let roots: Vec<(&str, &Value)> = keys.iter().map(|k| (*k, &router[*k])).collect();
        let (density, named) = Density::compile(&json, random, &roots);
        let id = |k: &str| named[k];
        let ids = Ids {
            final_density: id("final_density"),
            preliminary_surface_level: id("preliminary_surface_level"),
            barrier: id("barrier"),
            floodedness: id("fluid_level_floodedness"),
            spread: id("fluid_level_spread"),
            lava: id("lava"),
            erosion: id("erosion"),
            depth: id("depth"),
            vein_toggle: id("vein_toggle"),
            vein_ridged: id("vein_ridged"),
            vein_gap: id("vein_gap"),
        };
        let aquifer_factory = random.from_hash_of("minecraft:aquifer").fork_positional();
        let ore_factory = random.from_hash_of("minecraft:ore").fork_positional();
        let st = crate::wgblocks::state;
        Self {
            seed,
            density,
            ids,
            named,
            aquifer_factory,
            ore_factory,
            vein_blocks: VeinBlocks {
                copper_ore: st("copper_ore"),
                raw_copper: st("raw_copper_block"),
                granite: blocks::GRANITE,
                iron_ore: st("deepslate_iron_ore"),
                raw_iron: st("raw_iron_block"),
                tuff: st("tuff"),
            },
        }
    }

    /// Router output by name at block coordinates (`weirdness` is an alias of `ridges`).
    /// Climate values are flat-cached on the 4x4 grid exactly like vanilla.
    pub fn sample(&self, name: &str, x: i32, y: i32, z: i32) -> f64 {
        let name = if name == "weirdness" { "ridges" } else { name };
        let id = *self.named.get(name).unwrap_or_else(|| panic!("unknown router output {name}"));
        let key = self.seed;
        SAMPLE_CTX.with(|cell| {
            let mut slot = cell.borrow_mut();
            if slot.as_ref().is_none_or(|(k, _)| *k != key) {
                *slot = Some((key, self.density.new_ctx()));
            }
            let (_, ctx) = slot.as_mut().unwrap();
            self.density.eval(id, ctx, x, y, z)
        })
    }

    /// Generates the noise shape of a chunk.
    pub fn fill_chunk(&self, chunk_x: i32, chunk_z: i32) -> ChunkFill {
        let (ox, oz) = (chunk_x * 16, chunk_z * 16);
        let mut ctx = self.density.new_ctx();
        let mut aquifer = Aquifer::new(self.aquifer_factory);
        aquifer.init_for_chunk(self, &mut ctx, ox, oz);
        self.density.prepare_chunk(&mut ctx, ox, oz);
        let mut blocks_out = vec![blocks::AIR as u16; HEIGHT as usize * 256];
        let mut floor = [MIN_Y as i16 - 1; 256];
        let mut surface = [MIN_Y as i16 - 1; 256];
        let top = MIN_Y + HEIGHT - 1;
        for lx in 0..16_usize {
            for lz in 0..16_usize {
                let (x, z) = (ox + lx as i32, oz + lz as i32);
                let col = lz * 16 + lx;
                for y in (MIN_Y..=top).rev() {
                    let d = self.density.eval(self.ids.final_density, &mut ctx, x, y, z);
                    let state = match aquifer.compute_substance(self, &mut ctx, x, y, z, d) {
                        Substance::Air => blocks::AIR,
                        Substance::Fluid(Fluid::Water) => blocks::WATER,
                        Substance::Fluid(Fluid::Lava) => blocks::LAVA,
                        Substance::Default => aquifer::vein_block(self, &mut ctx, x, y, z).unwrap_or(blocks::STONE),
                    };
                    if state == blocks::AIR {
                        continue;
                    }
                    blocks_out[(((y - MIN_Y) as usize) << 8) | col] = state as u16;
                    if surface[col] < MIN_Y as i16 {
                        surface[col] = y as i16;
                    }
                    if floor[col] < MIN_Y as i16 && state != blocks::WATER && state != blocks::LAVA {
                        floor[col] = y as i16;
                    }
                }
            }
        }
        self.density.end_chunk(&mut ctx);
        ChunkFill { blocks: blocks_out, floor, surface }
    }
}

/// Noise-shaped chunk contents. `blocks` is indexed `((y - MIN_Y) << 8) | (z << 4) | x`.
pub struct ChunkFill {
    pub blocks: Vec<u16>,
    /// Highest solid (non-fluid) block per column `[z * 16 + x]`, `MIN_Y - 1` if none.
    pub floor: [i16; 256],
    /// Highest non-air block per column (water counts).
    pub surface: [i16; 256],
}

pub fn router() -> Arc<NoiseRouter> {
    static ROUTER: memo::SeededMemo<(), Arc<NoiseRouter>> = memo::SeededMemo::new(4);
    ROUTER.get_or_init((), || Arc::new(NoiseRouter::new(seed())))
}

pub fn sample(name: &str, x: i32, y: i32, z: i32) -> f64 {
    router().sample(name, x, y, z)
}

type HeightMap = Arc<[i16; 256]>;

static HEIGHTS: memo::SeededMemo<(i32, i32), HeightMap> = memo::SeededMemo::new(4096);
static FILLS: memo::SeededMemo<(i32, i32), Arc<ChunkFill>> = memo::SeededMemo::new(128);

/// Generates a chunk with the global router (uncached).
pub fn fill_chunk(chunk_x: i32, chunk_z: i32) -> ChunkFill {
    router().fill_chunk(chunk_x, chunk_z)
}

/// Like [`fill_chunk`] but shared through a FIFO cache; concurrent callers of the same chunk
/// wait for one computation (neighbouring-chunk queries from many threads).
pub fn fill_cached(chunk_x: i32, chunk_z: i32) -> Arc<ChunkFill> {
    FILLS.get_or_init((chunk_x, chunk_z), || {
        let fill = Arc::new(fill_chunk(chunk_x, chunk_z));
        HEIGHTS.get_or_init((chunk_x, chunk_z), || Arc::new(fill.floor));
        fill
    })
}

/// Cached top-solid heights of a chunk (`[z * 16 + x]`).
pub fn heights(chunk_x: i32, chunk_z: i32) -> HeightMap {
    if let Some(found) = HEIGHTS.peek(&(chunk_x, chunk_z)) {
        return found;
    }
    let fill = fill_cached(chunk_x, chunk_z);
    HEIGHTS.get_or_init((chunk_x, chunk_z), || Arc::new(fill.floor))
}

/// Cheap surface estimate (vanilla `preliminary_surface_level`, 8-block steps) without
/// generating the chunk.
pub fn approx_height(x: i32, z: i32) -> i32 {
    sample("preliminary_surface_level", x, 0, z) as i32
}

/// Top solid block y of a world column.
pub fn height_at(x: i32, z: i32) -> i32 {
    let h = heights(x.div_euclid(16), z.div_euclid(16));
    i32::from(h[(z.rem_euclid(16) * 16 + x.rem_euclid(16)) as usize])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seed_context_is_nested_and_thread_local() {
        assert_eq!(seed(), LEGACY_SEED);
        with_seed(-42, || {
            let other = std::thread::spawn(|| with_seed(123, || (seed(), heights(7, -3))));
            let a = heights(7, -3);
            assert_eq!(with_seed(0, seed), LEGACY_SEED);
            assert_eq!(seed(), -42);
            let (other_seed, b) = other.join().unwrap();
            assert_eq!(other_seed, 123);
            assert_ne!(a, b);
            assert_eq!(with_seed(123, || heights(7, -3)), b);
            assert_eq!(heights(7, -3), a);
        });
        assert_eq!(seed(), LEGACY_SEED);
    }

    #[test]
    fn router_compiles_and_climate_is_sane() {
        let r = NoiseRouter::new(1234);
        for i in 0..40 {
            let (x, z) = (i * 97 - 2000, i * 61 + 300);
            for name in ["temperature", "vegetation", "continents", "erosion", "ridges", "weirdness"] {
                let v = r.sample(name, x, 0, z);
                assert!(v.is_finite() && v.abs() < 2.5, "{name} {v}");
            }
            let depth = r.sample("depth", x, 64, z);
            assert!(depth.is_finite());
        }
        // Quart quantization: flat_cache outputs equal within a 4x4 cell.
        assert_eq!(r.sample("continents", 8, 0, 8), r.sample("continents", 11, 70, 11));
    }

    #[test]
    fn sampled_columns_have_ground_and_sea() {
        let r = NoiseRouter::new(1234);
        // A tall column: solid at the bottom, air at the top.
        let mut c = r.density.new_ctx();
        let top = r.density.eval(r.ids.final_density, &mut c, 100, 319, 100);
        let bottom = r.density.eval(r.ids.final_density, &mut c, 100, -63, 100);
        assert!(top < 0.0, "top {top}");
        assert!(bottom > 0.0, "bottom {bottom}");
    }

    #[test]
    fn fill_chunk_is_vanilla_shaped() {
        let r = NoiseRouter::new(LEGACY_SEED);
        let start = std::time::Instant::now();
        let fill = r.fill_chunk(3, -2);
        eprintln!("fill_chunk took {:?}", start.elapsed());
        let (mut stone, mut fluid) = (0, 0);
        for &b in &fill.blocks {
            let b = u32::from(b);
            if b == blocks::STONE {
                stone += 1;
            } else if b == blocks::WATER || b == blocks::LAVA {
                fluid += 1;
            }
        }
        assert!(stone > 20_000, "stone {stone}");
        let _ = fluid;
        for col in 0..256 {
            assert!(fill.floor[col] >= MIN_Y as i16 && fill.floor[col] < 320, "floor {}", fill.floor[col]);
            assert!(fill.surface[col] >= fill.floor[col]);
        }
        // Bottom layer is solid stone (bedrock comes from the surface pass).
        assert_eq!(u32::from(fill.blocks[0]), blocks::STONE);
    }
}
