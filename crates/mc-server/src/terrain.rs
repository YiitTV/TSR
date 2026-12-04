//! Deterministic seeded terrain: value-noise heightmap, stone/deepslate
//! underground with ore veins and tunnel caves, beaches and seas, trees and
//! plants. Every chunk is a pure function of `(SEED, chunk x, chunk z)`.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock},
};

use mc_protocol::chunk::{
    ChunkSection, Heightmaps, LIGHT_ARRAY_BYTES, LIGHT_SECTIONS, OVERWORLD_SECTIONS,
    SECTION_VOLUME, encode_chunk_data, encode_chunk_packet_with_light,
};

use crate::biomes::Biome;
use crate::worldgen::{biome_source, surface};
use crate::blocks;

pub use crate::blocks::AIR;
#[cfg(test)]
pub use crate::blocks::STONE;
#[allow(dead_code)]
pub const GRASS: u32 = blocks::GRASS_BLOCK;
#[allow(dead_code)]
pub const DIRT: u32 = blocks::DIRT;

/// World seed. Changing it changes every generated chunk.
pub const SEED: u64 = 0x2C6F_1D3A_9B57_E481;
pub const SEA_LEVEL: i32 = 63;
pub const MIN_Y: i32 = -64;
pub const WORLD_HEIGHT: usize = OVERWORLD_SECTIONS * 16;

pub fn chunk_area(center_x: i32, center_z: i32, radius: u8) -> Vec<(i32, i32)> {
    let radius = i32::from(radius);
    let mut chunks = Vec::new();
    for z in center_z - radius..=center_z + radius {
        for x in center_x - radius..=center_x + radius {
            chunks.push((x, z));
        }
    }
    chunks.sort_by_key(|&(x, z)| {
        let dx = x - center_x;
        let dz = z - center_z;
        (dx * dx + dz * dz, dx, dz)
    });
    chunks
}

// ---------------------------------------------------------------- noise

fn mix(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

fn hash3(seed: u64, x: i32, y: i32, z: i32) -> u64 {
    let mut h = mix(seed.wrapping_add(0x9e37_79b9_7f4a_7c15));
    h = mix(h ^ u64::from(x as u32));
    h = mix(h ^ (u64::from(y as u32) << 20) ^ 0x517c_c1b7);
    mix(h ^ (u64::from(z as u32) << 8) ^ 0x2545_f491)
}

/// Uniform in [0, 1).
fn unit(hash: u64) -> f64 {
    (hash >> 11) as f64 / (1_u64 << 53) as f64
}

fn fade(t: f64) -> f64 {
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

/// Smooth value noise in [-1, 1].
pub fn noise2(seed: u64, x: f64, z: f64) -> f64 {
    let (x0, z0) = (x.floor(), z.floor());
    let (ix, iz) = (x0 as i32, z0 as i32);
    let (u, v) = (fade(x - x0), fade(z - z0));
    let corner = |dx: i32, dz: i32| unit(hash3(seed, ix + dx, 0, iz + dz)) * 2.0 - 1.0;
    lerp(
        lerp(corner(0, 0), corner(1, 0), u),
        lerp(corner(0, 1), corner(1, 1), u),
        v,
    )
}

pub fn noise3(seed: u64, x: f64, y: f64, z: f64) -> f64 {
    let (x0, y0, z0) = (x.floor(), y.floor(), z.floor());
    let (ix, iy, iz) = (x0 as i32, y0 as i32, z0 as i32);
    let (u, v, w) = (fade(x - x0), fade(y - y0), fade(z - z0));
    let corner = |dx: i32, dy: i32, dz: i32| unit(hash3(seed, ix + dx, iy + dy, iz + dz)) * 2.0 - 1.0;
    let layer = |dy: i32| {
        lerp(
            lerp(corner(0, dy, 0), corner(1, dy, 0), u),
            lerp(corner(0, dy, 1), corner(1, dy, 1), u),
            w,
        )
    };
    lerp(layer(0), layer(1), v)
}

/// Fractal noise, roughly in [-1, 1].
pub fn fbm2(seed: u64, x: f64, z: f64, octaves: u32) -> f64 {
    let (mut sum, mut amplitude, mut frequency, mut total) = (0.0, 1.0, 1.0, 0.0);
    for octave in 0..octaves {
        sum += amplitude * noise2(seed.wrapping_add(u64::from(octave) * 0x1000_193), x * frequency, z * frequency);
        total += amplitude;
        amplitude *= 0.5;
        frequency *= 2.0;
    }
    sum / total
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        mix(self.0)
    }

    fn below(&mut self, bound: u64) -> u64 {
        self.next() % bound
    }

    fn range(&mut self, min: i32, max: i32) -> i32 {
        min + self.below((max - min + 1) as u64) as i32
    }
}

// ---------------------------------------------------------------- columns

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Surface {
    Grass,
    Podzol,
    Mycelium,
    Sand,
    RedSand,
    Gravel,
    Dirt,
    Clay,
    Stone,
    Snow,
}

#[derive(Clone, Copy, Debug)]
pub struct Column {
    /// Top solid block y.
    pub height: i32,
    pub surface: Surface,
    pub biome: Biome,
}

fn classify(state: u32) -> Surface {
    match blocks::by_state(state).map(|b| b.name) {
        Some("grass_block") => Surface::Grass,
        Some("podzol") => Surface::Podzol,
        Some("mycelium") => Surface::Mycelium,
        Some("sand") => Surface::Sand,
        Some("red_sand") => Surface::RedSand,
        Some("gravel") => Surface::Gravel,
        Some("dirt" | "coarse_dirt" | "mud" | "rooted_dirt") => Surface::Dirt,
        Some("clay") => Surface::Clay,
        Some("snow_block" | "powder_snow" | "snow" | "ice" | "packed_ice" | "blue_ice") => Surface::Snow,
        _ => Surface::Stone,
    }
}

type Columns = Arc<Vec<Column>>;

/// Terrain columns of a chunk (`[z * 16 + x]`): the height from the vanilla noise terrain, the
/// material the surface rule puts on top and the multi-noise biome at the surface.
fn chunk_columns(chunk_x: i32, chunk_z: i32) -> Columns {
    static CACHE: OnceLock<Mutex<HashMap<(i32, i32), Columns>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(found) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(&(chunk_x, chunk_z)) {
        return found.clone();
    }
    let fill = crate::worldgen::fill_cached(chunk_x, chunk_z);
    let biomes = biome_source::chunk(chunk_x, chunk_z);
    let biomes = biomes.lock().unwrap_or_else(|e| e.into_inner());
    let tops = surface::system().top_blocks(&fill.blocks, &fill.surface, &fill.floor, &biomes, chunk_x, chunk_z);
    let mut columns = Vec::with_capacity(256);
    for lz in 0..16_usize {
        for lx in 0..16_usize {
            let col = lz * 16 + lx;
            let top = i32::from(fill.floor[col]).max(MIN_Y);
            let state = tops[col].unwrap_or_else(|| u32::from(fill.blocks[index(lx, top, lz)]));
            columns.push(Column {
                height: i32::from(fill.floor[col]),
                surface: classify(state),
                biome: {
                    // Cave biomes never count as the surface biome: look upwards until the
                    // cell is a surface one.
                    let mut qy = ((top - MIN_Y) >> 2) as usize;
                    let mut biome = biomes.cell(lx >> 2, qy, lz >> 2);
                    while biome.is_cave() && qy + 1 < biome_source::BIOME_CELLS_Y {
                        qy += 1;
                        biome = biomes.cell(lx >> 2, qy, lz >> 2);
                    }
                    biome
                },
            });
        }
    }
    drop(biomes);
    let columns = Arc::new(columns);
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    if guard.len() >= 4096 {
        guard.clear();
    }
    guard.insert((chunk_x, chunk_z), columns.clone());
    columns
}

/// Terrain column at a world position: height, surface material and biome.
pub fn column(x: i32, z: i32) -> Column {
    chunk_columns(x.div_euclid(16), z.div_euclid(16))[(z.rem_euclid(16) * 16 + x.rem_euclid(16)) as usize]
}

/// Biome at a world position (surface level), from the vanilla multi-noise source.
///
/// Uses the cheap preliminary surface estimate of the noise router instead of generating the
/// chunk, so it can be called for scattered positions; it can differ from `column(x, z).biome`
/// on steep terrain where the estimate misses the real surface by a few blocks.
pub fn biome_at(x: i32, z: i32) -> Biome {
    let mut y = crate::worldgen::approx_height(x, z) + 6;
    let mut biome = biome_source::biome_at(x, y, z);
    while biome.is_cave() && y < MIN_Y + WORLD_HEIGHT as i32 - 4 {
        y += 4;
        biome = biome_source::biome_at(x, y, z);
    }
    biome
}

/// Biome at an exact block position (cave biomes below the surface).
#[allow(dead_code)]
pub fn biome_at_block(x: i32, y: i32, z: i32) -> Biome {
    biome_source::biome_at(x, y, z)
}

/// Registry ids of the 4x4 biome cells of a chunk (`[z * 4 + x]`) at the surface.
pub fn chunk_biome_columns(chunk_x: i32, chunk_z: i32) -> [u8; 16] {
    let columns = chunk_columns(chunk_x, chunk_z);
    let mut out = [0_u8; 16];
    for qz in 0..4 {
        for qx in 0..4 {
            out[qz * 4 + qx] = columns[(qz * 4 + 1) * 16 + qx * 4 + 1].biome.registry_id();
        }
    }
    out
}

/// Registry ids of every 4x4x4 biome cell of a chunk, vanilla order `(qy * 4 + qz) * 4 + qx`
/// from the world bottom (cave biomes included).
pub fn chunk_biome_cells(chunk_x: i32, chunk_z: i32) -> Vec<u8> {
    biome_source::chunk(chunk_x, chunk_z).lock().unwrap_or_else(|e| e.into_inner()).registry_ids()
}

// ---------------------------------------------------------------- chunks

type ChunkBlocks = Vec<u16>;

fn index(x: usize, y: i32, z: usize) -> usize {
    (((y - MIN_Y) as usize) << 8) | (z << 4) | x
}

fn stone_variant(x: i32, y: i32, z: i32) -> u32 {
    let (fx, fy, fz) = (f64::from(x), f64::from(y), f64::from(z));
    if noise3(SEED ^ 0x11, fx / 24.0, fy / 20.0, fz / 24.0) > 0.62 {
        blocks::GRANITE
    } else if noise3(SEED ^ 0x12, fx / 24.0, fy / 20.0, fz / 24.0) > 0.62 {
        blocks::DIORITE
    } else if noise3(SEED ^ 0x13, fx / 24.0, fy / 20.0, fz / 24.0) > 0.62 {
        blocks::ANDESITE
    } else if noise3(SEED ^ 0x14, fx / 14.0, fy / 12.0, fz / 14.0) > 0.7 {
        blocks::GRAVEL
    } else {
        blocks::STONE
    }
}

fn generate_blocks(chunk_x: i32, chunk_z: i32) -> ChunkBlocks {
    let fill = crate::worldgen::fill_cached(chunk_x, chunk_z);
    let mut data: Vec<u16> = fill.blocks.clone();
    let (base_x, base_z) = (chunk_x * 16, chunk_z * 16);
    {
        let biomes = biome_source::chunk(chunk_x, chunk_z);
        let biomes = biomes.lock().unwrap_or_else(|e| e.into_inner());
        surface::system().build_surface(&mut data, &fill.surface, &biomes, chunk_x, chunk_z);
    }
    let columns = chunk_columns(chunk_x, chunk_z);
    for lz in 0..16 {
        for lx in 0..16 {
            let (x, z) = (base_x + lx as i32, base_z + lz as i32);
            let column = columns[lz * 16 + lx];
            let top = column.height;
            if column.biome.is_frozen() && u32::from(data[index(lx, SEA_LEVEL - 1, lz)]) == blocks::WATER {
                data[index(lx, SEA_LEVEL - 1, lz)] = blocks::ICE as u16;
            }
            for y in (MIN_Y + 5)..=top {
                if u32::from(data[index(lx, y, lz)]) == blocks::STONE && y < top - 4 {
                    data[index(lx, y, lz)] = stone_variant(x, y, z) as u16;
                }
            }
        }
    }
    place_ores(&mut data, chunk_x, chunk_z);
    place_plants(&mut data, &columns, base_x, base_z);
    place_trees(&mut data, base_x, base_z);
    crate::structures::apply_to_chunk(&mut data, chunk_x, chunk_z);
    crate::stronghold::apply_to_chunk(&mut data, chunk_x, chunk_z);
    data
}

struct Ore {
    stone: u32,
    deepslate: u32,
    min_y: i32,
    max_y: i32,
    veins: u32,
    size: u32,
}

const ORES: &[Ore] = &[
    Ore { stone: blocks::COAL_ORE, deepslate: blocks::DEEPSLATE_COAL_ORE, min_y: 0, max_y: 128, veins: 18, size: 9 },
    Ore { stone: blocks::IRON_ORE, deepslate: blocks::DEEPSLATE_IRON_ORE, min_y: -60, max_y: 72, veins: 12, size: 7 },
    Ore { stone: blocks::COPPER_ORE, deepslate: blocks::DEEPSLATE_COPPER_ORE, min_y: -16, max_y: 112, veins: 8, size: 8 },
    Ore { stone: blocks::GOLD_ORE, deepslate: blocks::DEEPSLATE_GOLD_ORE, min_y: -64, max_y: 32, veins: 3, size: 6 },
    Ore { stone: blocks::LAPIS_ORE, deepslate: blocks::DEEPSLATE_LAPIS_ORE, min_y: -60, max_y: 32, veins: 2, size: 6 },
    Ore { stone: blocks::REDSTONE_ORE, deepslate: blocks::DEEPSLATE_REDSTONE_ORE, min_y: -64, max_y: 16, veins: 5, size: 6 },
    Ore { stone: blocks::DIAMOND_ORE, deepslate: blocks::DEEPSLATE_DIAMOND_ORE, min_y: -64, max_y: 16, veins: 3, size: 4 },
];

fn place_ores(data: &mut ChunkBlocks, chunk_x: i32, chunk_z: i32) {
    let mut rng = Rng(hash3(SEED ^ 0x40, chunk_x, 0, chunk_z));
    for ore in ORES {
        for _ in 0..ore.veins {
            let (mut x, mut z) = (rng.range(0, 15), rng.range(0, 15));
            let mut y = rng.range(ore.min_y, ore.max_y);
            for _ in 0..ore.size {
                if (0..16).contains(&x) && (0..16).contains(&z) && (MIN_Y..320).contains(&y) {
                    let slot = &mut data[index(x as usize, y, z as usize)];
                    if u32::from(*slot) == blocks::STONE {
                        *slot = ore.stone as u16;
                    } else if u32::from(*slot) == blocks::DEEPSLATE {
                        *slot = ore.deepslate as u16;
                    }
                }
                x += rng.range(-1, 1);
                y += rng.range(-1, 1);
                z += rng.range(-1, 1);
            }
        }
    }
}

fn set_block(data: &mut [u16], lx: usize, y: i32, lz: usize, state: u32) {
    if (MIN_Y..MIN_Y + WORLD_HEIGHT as i32).contains(&y) {
        data[index(lx, y, lz)] = state as u16;
    }
}

fn flower(pick: f64) -> u32 {
    if pick < 0.35 {
        blocks::DANDELION
    } else if pick < 0.7 {
        blocks::POPPY
    } else if pick < 0.8 {
        crate::blk!("azure_bluet")
    } else if pick < 0.9 {
        crate::blk!("oxeye_daisy")
    } else {
        crate::blk!("cornflower")
    }
}

/// Maps the many vanilla variants onto the vegetation profile they share.
fn vegetation_class(biome: Biome) -> Biome {
    match biome {
        Biome::Meadow | Biome::CherryGrove => Biome::Plains,
        Biome::FlowerForest => Biome::Forest,
        Biome::OldGrowthBirchForest => Biome::BirchForest,
        Biome::PaleGarden => Biome::DarkForest,
        Biome::OldGrowthPineTaiga | Biome::OldGrowthSpruceTaiga | Biome::Grove => Biome::Taiga,
        Biome::IceSpikes => Biome::SnowyPlains,
        Biome::SparseJungle | Biome::BambooJungle => Biome::Jungle,
        Biome::SavannaPlateau | Biome::WindsweptSavanna => Biome::Savanna,
        Biome::MangroveSwamp => Biome::Swamp,
        Biome::ErodedBadlands | Biome::WoodedBadlands => Biome::Badlands,
        Biome::WindsweptGravellyHills | Biome::WindsweptForest => Biome::WindsweptHills,
        other => other,
    }
}

/// Decoration on the ground of a land column: `(lower, optional upper half)`.
fn surface_plant(biome: Biome, roll: f64, pick: f64) -> Option<(u32, Option<u32>)> {
    let biome = vegetation_class(biome);
    let grass = Some((blocks::SHORT_GRASS, None));
    let tall = Some((
        crate::blk!("tall_grass", "half" => "lower"),
        Some(crate::blk!("tall_grass", "half" => "upper")),
    ));
    match biome {
        Biome::Plains | Biome::SunflowerPlains => {
            if roll < 0.16 {
                grass
            } else if roll < 0.19 {
                tall
            } else if biome == Biome::SunflowerPlains && roll < 0.24 {
                Some((
                    crate::blk!("sunflower", "half" => "lower"),
                    Some(crate::blk!("sunflower", "half" => "upper")),
                ))
            } else if roll < 0.205 {
                Some((flower(pick), None))
            } else {
                None
            }
        }
        Biome::Forest | Biome::BirchForest => {
            if roll < 0.07 {
                grass
            } else if roll < 0.09 {
                Some((crate::blk!("fern"), None))
            } else if roll < 0.094 {
                let name = match (pick * 3.0) as u32 {
                    0 => "lilac",
                    1 => "rose_bush",
                    _ => "peony",
                };
                Some((
                    crate::wgblocks::props(name, &[("half", "lower")]),
                    Some(crate::wgblocks::props(name, &[("half", "upper")])),
                ))
            } else if roll < 0.098 {
                Some((crate::blk!("lily_of_the_valley"), None))
            } else if roll < 0.104 {
                Some((flower(pick), None))
            } else {
                None
            }
        }
        Biome::DarkForest => {
            if roll < 0.03 {
                grass
            } else if roll < 0.034 {
                Some((crate::blk!("brown_mushroom"), None))
            } else if roll < 0.038 {
                Some((crate::blk!("red_mushroom"), None))
            } else {
                None
            }
        }
        Biome::Taiga | Biome::SnowyTaiga => {
            if biome == Biome::SnowyTaiga {
                return if roll < 0.01 { Some((crate::blk!("fern"), None)) } else { None };
            }
            if roll < 0.07 {
                grass
            } else if roll < 0.14 {
                Some((crate::blk!("fern"), None))
            } else if roll < 0.15 {
                Some((
                    crate::blk!("large_fern", "half" => "lower"),
                    Some(crate::blk!("large_fern", "half" => "upper")),
                ))
            } else if roll < 0.156 {
                Some((crate::blk!("sweet_berry_bush", "age" => "3"), None))
            } else {
                None
            }
        }
        Biome::Jungle => {
            if roll < 0.08 {
                grass
            } else if roll < 0.14 {
                Some((crate::blk!("fern"), None))
            } else if roll < 0.17 {
                tall
            } else if roll < 0.172 {
                Some((crate::blk!("melon"), None))
            } else {
                None
            }
        }
        Biome::Savanna => {
            if roll < 0.16 {
                grass
            } else if roll < 0.24 {
                tall
            } else {
                None
            }
        }
        Biome::Swamp => {
            if roll < 0.08 {
                grass
            } else if roll < 0.095 {
                Some((crate::blk!("blue_orchid"), None))
            } else if roll < 0.1 {
                Some((crate::blk!("brown_mushroom"), None))
            } else {
                None
            }
        }
        Biome::Desert => (roll < 0.006).then_some((crate::blk!("dead_bush"), None)),
        Biome::Badlands => (roll < 0.012).then_some((crate::blk!("dead_bush"), None)),
        Biome::WindsweptHills => (roll < 0.04).then_some((blocks::SHORT_GRASS, None)),
        Biome::MushroomFields => {
            if roll < 0.02 {
                Some((crate::blk!("red_mushroom"), None))
            } else if roll < 0.04 {
                Some((crate::blk!("brown_mushroom"), None))
            } else {
                None
            }
        }
        _ => None,
    }
}

fn cactus_candidate(x: i32, z: i32) -> bool {
    unit(hash3(SEED ^ 0x53, x, 0, z)) < 0.005
}

fn place_plants(data: &mut [u16], columns: &[Column], base_x: i32, base_z: i32) {
    for lz in 0..16 {
        for lx in 0..16 {
            let column = columns[lz * 16 + lx];
            let (x, z) = (base_x + lx as i32, base_z + lz as i32);
            let (height, biome) = (column.height, column.biome);
            let roll = unit(hash3(SEED ^ 0x50, x, 0, z));
            let pick = unit(hash3(SEED ^ 0x51, x, 1, z));
            if height < SEA_LEVEL - 1 {
                // Under water: seagrass and kelp on the floor.
                let depth = SEA_LEVEL - 1 - height;
                if matches!(column.surface, Surface::Clay) || biome.is_frozen() {
                    continue;
                }
                if vegetation_class(biome) == Biome::Swamp {
                    if height <= SEA_LEVEL - 2 && roll < 0.07 {
                        set_block(data, lx, SEA_LEVEL, lz, crate::blk!("lily_pad"));
                    }
                    continue;
                }
                if !(biome.is_ocean() || matches!(biome, Biome::River)) {
                    continue;
                }
                if roll < 0.07 {
                    set_block(data, lx, height + 1, lz, crate::blk!("seagrass"));
                } else if roll < 0.095 && depth >= 3 && !matches!(biome, Biome::WarmOcean | Biome::DeepLukewarmOcean) {
                    let length = 2 + (pick * f64::from(depth - 2)) as i32;
                    for dy in 1..length {
                        set_block(data, lx, height + dy, lz, crate::blk!("kelp_plant"));
                    }
                    set_block(data, lx, height + length, lz, crate::blk!("kelp", "age" => "25"));
                }
                continue;
            }
                        let ground = height + 1;
            // Sugar cane beside the water line.
            if height == SEA_LEVEL - 1
                && matches!(column.surface, Surface::Sand | Surface::Dirt | Surface::Grass | Surface::Podzol)
                && !matches!(biome.name(), "badlands" | "frozen_river" | "snowy_beach")
                && unit(hash3(SEED ^ 0x54, x, 2, z)) < 0.28
                && [(1, 0), (-1, 0), (0, 1), (0, -1)]
                    .iter()
                    .any(|(dx, dz)| self::column(x + dx, z + dz).height < SEA_LEVEL - 1)
            {
                let cane = crate::blk!("sugar_cane");
                for dy in 0..1 + (pick * 3.0) as i32 {
                    set_block(data, lx, ground + dy, lz, cane);
                }
                continue;
            }
            if height < SEA_LEVEL {
                continue;
            }
            if biome.has_snow() {
                if column.surface != Surface::Snow {
                    set_block(data, lx, ground, lz, blocks::SNOW);
                    let below = match column.surface {
                        Surface::Grass => Some(crate::blk!("grass_block", "snowy" => "true")),
                        Surface::Podzol => Some(crate::blk!("podzol", "snowy" => "true")),
                        Surface::Mycelium => Some(crate::blk!("mycelium", "snowy" => "true")),
                        _ => None,
                    };
                    if let Some(below) = below {
                        set_block(data, lx, height, lz, below);
                    }
                }
                continue;
            }
            // Cacti: isolated, never against a taller neighbour.
            if biome == Biome::Desert && column.surface == Surface::Sand && cactus_candidate(x, z) {
                let neighbours = [(1, 0), (-1, 0), (0, 1), (0, -1)];
                let clear = neighbours.iter().all(|(dx, dz)| {
                    !cactus_candidate(x + dx, z + dz) && self::column(x + dx, z + dz).height <= height
                });
                if clear {
                    for dy in 0..1 + (pick * 3.0) as i32 {
                        set_block(data, lx, ground + dy, lz, crate::blk!("cactus"));
                    }
                    continue;
                }
            }
            if !matches!(
                column.surface,
                Surface::Grass | Surface::Podzol | Surface::Mycelium | Surface::Sand | Surface::RedSand
            ) {
                continue;
            }
            if matches!(vegetation_class(biome), Biome::Plains | Biome::Forest | Biome::Taiga)
                && column.surface == Surface::Grass
                && unit(hash3(SEED ^ 0x52, x, 3, z)) < 0.0006
            {
                set_block(data, lx, ground, lz, crate::blk!("pumpkin"));
                continue;
            }
            let on_sand = matches!(column.surface, Surface::Sand | Surface::RedSand);
            if on_sand && !matches!(vegetation_class(biome), Biome::Desert | Biome::Badlands) {
                continue;
            }
            if let Some((lower, upper)) = surface_plant(biome, roll, pick) {
                set_block(data, lx, ground, lz, lower);
                if let Some(upper) = upper {
                    set_block(data, lx, ground + 1, lz, upper);
                }
            }
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq, Debug)]
pub enum TreeKind {
    Oak,
    Birch,
    Spruce,
    Jungle,
    Acacia,
    DarkOak,
    SwampOak,
    Cherry,
}

const TREE_CELL: i32 = 5;

/// Chance of a tree candidate per 5x5 cell in a biome.
fn tree_density(biome: Biome) -> f64 {
    match biome {
        Biome::Plains => 0.012,
        Biome::SunflowerPlains => 0.004,
        Biome::Meadow => 0.01,
        Biome::Forest => 0.5,
        Biome::FlowerForest => 0.35,
        Biome::BirchForest => 0.5,
        Biome::OldGrowthBirchForest => 0.55,
        Biome::DarkForest => 0.62,
        Biome::PaleGarden => 0.5,
        Biome::Taiga => 0.4,
        Biome::OldGrowthPineTaiga | Biome::OldGrowthSpruceTaiga => 0.45,
        Biome::SnowyTaiga => 0.36,
        Biome::Grove => 0.2,
        Biome::SnowyPlains => 0.01,
        Biome::Savanna => 0.05,
        Biome::SavannaPlateau => 0.05,
        Biome::WindsweptSavanna => 0.03,
        Biome::Jungle => 0.7,
        Biome::SparseJungle => 0.25,
        Biome::BambooJungle => 0.6,
        Biome::Swamp => 0.28,
        Biome::WoodedBadlands => 0.2,
        Biome::WindsweptHills => 0.07,
        Biome::WindsweptGravellyHills => 0.03,
        Biome::WindsweptForest => 0.3,
        Biome::CherryGrove => 0.25,
        _ => 0.0,
    }
}

/// Jittered-grid tree origins: at most one candidate per 5x5 cell.
pub(crate) fn tree_at_cell(cell_x: i32, cell_z: i32) -> Option<(i32, i32, i32, TreeKind, u64)> {
    let h = hash3(SEED ^ 0x60, cell_x, 0, cell_z);
    let x = cell_x * TREE_CELL + (h % TREE_CELL as u64) as i32;
    let z = cell_z * TREE_CELL + ((h >> 8) % TREE_CELL as u64) as i32;
    let column = column(x, z);
    if !matches!(column.surface, Surface::Grass | Surface::Podzol) || column.height < SEA_LEVEL {
        return None;
    }
    let base = tree_density(column.biome);
    if base <= 0.0 {
        return None;
    }
    let cluster = noise2(SEED ^ 0x61, f64::from(x) / 90.0, f64::from(z) / 90.0) * 0.5 + 0.5;
    let density = base * (0.65 + 0.7 * cluster);
    if unit(h >> 16) >= density {
        return None;
    }
    let pick = unit(mix(h) >> 20);
    let birch_patch = noise2(SEED ^ 0x62, f64::from(x) / 60.0, f64::from(z) / 60.0) > 0.25;
    let kind = match column.biome {
        Biome::Forest | Biome::FlowerForest => {
            if birch_patch || pick < 0.12 { TreeKind::Birch } else { TreeKind::Oak }
        }
        Biome::BirchForest | Biome::OldGrowthBirchForest => TreeKind::Birch,
        Biome::DarkForest | Biome::PaleGarden => {
            if pick < 0.78 { TreeKind::DarkOak } else { TreeKind::Oak }
        }
        Biome::Taiga
        | Biome::SnowyTaiga
        | Biome::SnowyPlains
        | Biome::OldGrowthPineTaiga
        | Biome::OldGrowthSpruceTaiga
        | Biome::Grove => TreeKind::Spruce,
        Biome::Savanna | Biome::SavannaPlateau | Biome::WindsweptSavanna => {
            if pick < 0.88 { TreeKind::Acacia } else { TreeKind::Oak }
        }
        Biome::Jungle | Biome::SparseJungle | Biome::BambooJungle => {
            if pick < 0.8 { TreeKind::Jungle } else { TreeKind::Oak }
        }
        Biome::Swamp => TreeKind::SwampOak,
        Biome::CherryGrove => TreeKind::Cherry,
        Biome::WindsweptHills | Biome::WindsweptGravellyHills | Biome::WindsweptForest => {
            if column.height >= 74 || column.biome == Biome::WindsweptForest { TreeKind::Spruce } else { TreeKind::Oak }
        }
        _ => {
            if birch_patch { TreeKind::Birch } else { TreeKind::Oak }
        }
    };
    Some((x, column.height, z, kind, mix(h)))
}

fn place_trees(data: &mut [u16], base_x: i32, base_z: i32) {
    let margin = 5;
    let cell_range = |base: i32| {
        (base - margin).div_euclid(TREE_CELL)..=(base + 15 + margin).div_euclid(TREE_CELL)
    };
    for cell_z in cell_range(base_z) {
        for cell_x in cell_range(base_x) {
            if let Some((x, ground, z, kind, h)) = tree_at_cell(cell_x, cell_z) {
                build_tree(data, base_x, base_z, x, ground, z, kind, h);
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn build_tree(
    data: &mut [u16],
    base_x: i32,
    base_z: i32,
    x: i32,
    ground: i32,
    z: i32,
    kind: TreeKind,
    h: u64,
) {
    let mut put = |wx: i32, y: i32, wz: i32, state: u32, trunk: bool| {
        let (lx, lz) = (wx - base_x, wz - base_z);
        if !(0..16).contains(&lx) || !(0..16).contains(&lz) || !(MIN_Y..MIN_Y + WORLD_HEIGHT as i32).contains(&y)
        {
            return;
        }
        let slot = &mut data[index(lx as usize, y, lz as usize)];
        let current = u32::from(*slot);
        let replaceable = current == blocks::AIR
            || (trunk && blocks::is_replaceable(current) && current != blocks::WATER);
        if replaceable {
            *slot = state as u16;
        }
    };
    let (log, leaves) = match kind {
        TreeKind::Oak | TreeKind::SwampOak => (blocks::OAK_LOG, blocks::OAK_LEAVES),
        TreeKind::Birch => (blocks::BIRCH_LOG, blocks::BIRCH_LEAVES),
        TreeKind::Spruce => (blocks::SPRUCE_LOG, blocks::SPRUCE_LEAVES),
        TreeKind::Jungle => (crate::blk!("jungle_log"), crate::blk!("jungle_leaves")),
        TreeKind::Acacia => (crate::blk!("acacia_log"), crate::blk!("acacia_leaves")),
        TreeKind::DarkOak => (crate::blk!("dark_oak_log"), crate::blk!("dark_oak_leaves")),
        TreeKind::Cherry => (crate::blk!("cherry_log"), crate::blk!("cherry_leaves", "persistent" => "false")),
    };
    let corner_cut = |dx: i32, dz: i32, salt: u64| {
        dx.abs() == 2 && dz.abs() == 2 && (h >> (salt + (dx + 2 + dz + 2) as u64)) & 1 == 0
    };
    match kind {
        TreeKind::Oak | TreeKind::Birch | TreeKind::Cherry => {
            let trunk = 4 + (h & 3) as i32 % 3;
            let top = ground + trunk;
            for y in ground + 1..=top {
                put(x, y, z, log, true);
            }
            for dy in -2..=1 {
                let radius = if dy <= -1 { 2 } else { 1 };
                for dz in -radius..=radius {
                    for dx in -radius..=radius {
                        let skip = if dy <= -1 {
                            corner_cut(dx, dz, 20)
                        } else if dy == 1 {
                            dx != 0 && dz != 0
                        } else {
                            dx.abs() == 1 && dz.abs() == 1 && (h >> 40) & 1 == 0
                        };
                        if !skip {
                            put(x + dx, top + dy, z + dz, leaves, false);
                        }
                    }
                }
            }
        }
        TreeKind::SwampOak => {
            let trunk = 5 + (h & 1) as i32;
            let top = ground + trunk;
            for y in ground + 1..=top {
                put(x, y, z, log, true);
            }
            for dy in -2..=1 {
                let radius: i32 = match dy {
                    -2 | -1 => 3,
                    0 => 2,
                    _ => 1,
                };
                for dz in -radius..=radius {
                    for dx in -radius..=radius {
                        if radius >= 2 && dx.abs() == radius && dz.abs() == radius {
                            continue;
                        }
                        put(x + dx, top + dy, z + dz, leaves, false);
                    }
                }
            }
        }
        TreeKind::Spruce => {
            let trunk = 6 + (h & 3) as i32 % 3;
            let top = ground + trunk;
            for y in ground + 1..=top {
                put(x, y, z, log, true);
            }
            for step in 0..=trunk - 2 {
                let y = top + 1 - step;
                let radius: i32 = ((step + 1) / 2).min(3);
                for dz in -radius..=radius {
                    for dx in -radius..=radius {
                        if radius >= 2 && dx.abs() == radius && dz.abs() == radius {
                            continue;
                        }
                        put(x + dx, y, z + dz, leaves, false);
                    }
                }
            }
        }
        TreeKind::Jungle => {
            let trunk = 8 + ((h >> 3) & 7) as i32 % 6;
            let top = ground + trunk;
            for y in ground + 1..=top {
                put(x, y, z, log, true);
            }
            for (dy, radius) in [(-2_i32, 3_i32), (-1, 3), (0, 2), (1, 1)] {
                for dz in -radius..=radius {
                    for dx in -radius..=radius {
                        if radius >= 3 && dx.abs() == radius && dz.abs() == radius {
                            continue;
                        }
                        if radius == 2 && dx.abs() == 2 && dz.abs() == 2 && (h >> 33) & 1 == 0 {
                            continue;
                        }
                        put(x + dx, top + dy, z + dz, leaves, false);
                    }
                }
            }
            // A smaller canopy partway up the trunk.
            let mid = ground + trunk / 2 + 1;
            for dz in -1..=1 {
                for dx in -1..=1 {
                    if dx != 0 || dz != 0 {
                        put(x + dx, mid, z + dz, leaves, false);
                    }
                }
            }
        }
        TreeKind::Acacia => {
            let straight = 3 + (h & 1) as i32;
            let (dir_x, dir_z) = match (h >> 4) & 3 {
                0 => (1, 0),
                1 => (-1, 0),
                2 => (0, 1),
                _ => (0, -1),
            };
            let (mut cx, mut cz) = (x, z);
            let mut cy = ground;
            for _ in 0..straight {
                cy += 1;
                put(cx, cy, cz, log, true);
            }
            for _ in 0..2 {
                cy += 1;
                cx += dir_x;
                cz += dir_z;
                put(cx, cy, cz, log, true);
            }
            for (dy, radius) in [(0_i32, 2_i32), (1, 1)] {
                for dz in -radius..=radius {
                    for dx in -radius..=radius {
                        if radius == 2 && dx.abs() == 2 && dz.abs() == 2 {
                            continue;
                        }
                        put(cx + dx, cy + dy, cz + dz, leaves, false);
                    }
                }
            }
        }
        TreeKind::DarkOak => {
            let trunk = 6 + (h & 1) as i32 * 2;
            let top = ground + trunk;
            for dz in 0..=1 {
                for dx in 0..=1 {
                    for y in ground + 1..=top {
                        put(x + dx, y, z + dz, log, true);
                    }
                }
            }
            for (dy, radius) in [(-1_i32, 3_i32), (0, 3), (1, 2), (2, 1)] {
                for dz in 1 - radius..=radius {
                    for dx in 1 - radius..=radius {
                        let (ax, az) = ((2 * dx - 1).abs(), (2 * dz - 1).abs());
                        if ax + az > 2 * radius + 2 {
                            continue;
                        }
                        put(x + dx, top + dy, z + dz, leaves, false);
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------- cache & API

const CACHE_CAPACITY: usize = 96;

fn cache() -> &'static Mutex<HashMap<(i32, i32), Arc<ChunkBlocks>>> {
    static CACHE: OnceLock<Mutex<HashMap<(i32, i32), Arc<ChunkBlocks>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn chunk_blocks(chunk_x: i32, chunk_z: i32) -> Arc<ChunkBlocks> {
    let key = (chunk_x, chunk_z);
    if let Some(found) = cache().lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return found.clone();
    }
    let generated = Arc::new(generate_blocks(chunk_x, chunk_z));
    let mut guard = cache().lock().unwrap_or_else(|e| e.into_inner());
    if guard.len() >= CACHE_CAPACITY {
        guard.clear();
    }
    guard.insert(key, generated.clone());
    generated
}

/// Generated (unmodified) block state at a world position.
pub fn block_at(x: i32, y: i32, z: i32) -> u32 {
    if !(MIN_Y..MIN_Y + WORLD_HEIGHT as i32).contains(&y) {
        return AIR;
    }
    let chunk = chunk_blocks(x.div_euclid(16), z.div_euclid(16));
    u32::from(chunk[index(x.rem_euclid(16) as usize, y, z.rem_euclid(16) as usize)])
}

/// Returns a flat copy of generated Overworld block states for `(chunk_x, chunk_z)`,
/// indexed as `(((y - MIN_Y) as usize) << 8) | (lz << 4) | lx`.
pub(crate) fn chunk_blocks_copy(chunk_x: i32, chunk_z: i32) -> Vec<u16> {
    (*chunk_blocks(chunk_x, chunk_z)).clone()
}

/// Dry-land spawn column near `(x, z)`: the column itself when it is dry land, otherwise the
/// closest dry column found by searching square rings outward (vanilla has no spawn plateau).
pub fn find_spawn(x: f64, z: f64) -> (f64, f64) {
    let (bx, bz) = (x.floor() as i32, z.floor() as i32);
    let dry = |px: i32, pz: i32| {
        let h = crate::worldgen::height_at(px, pz);
        (SEA_LEVEL..=110).contains(&h)
    };
    if dry(bx, bz) {
        return (x, z);
    }
    for ring in 1..=256 {
        let r = ring * 8;
        let mut best: Option<(i32, i32, i32)> = None;
        for i in -ring..=ring {
            let o = i * 8;
            for (px, pz) in [(bx + o, bz - r), (bx + o, bz + r), (bx - r, bz + o), (bx + r, bz + o)] {
                if dry(px, pz) {
                    let d = (px - bx).abs().max((pz - bz).abs());
                    let dd = (px - bx) * (px - bx) + (pz - bz) * (pz - bz);
                    if best.is_none_or(|(_, _, bd)| dd < bd) {
                        let _ = d;
                        best = Some((px, pz, dd));
                    }
                }
            }
        }
        if let Some((px, pz, _)) = best {
            return (f64::from(px) + 0.5, f64::from(pz) + 0.5);
        }
    }
    (x, z)
}

/// Y a player should stand at to spawn on top of the generated terrain.
pub fn spawn_height(x: f64, z: f64) -> f64 {
    let (bx, bz) = (x.floor() as i32, z.floor() as i32);
    for y in (MIN_Y..MIN_Y + WORLD_HEIGHT as i32).rev() {
        let state = block_at(bx, y, bz);
        let water = (blocks::WATER..=blocks::WATER + 15).contains(&state);
        if water || (state != AIR && !blocks::is_replaceable(state)) {
            return f64::from(y + 1);
        }
    }
    f64::from(SEA_LEVEL + 1)
}

#[allow(dead_code)]
pub fn generate_sections(chunk_x: i32, chunk_z: i32) -> Vec<ChunkSection> {
    let data = chunk_blocks(chunk_x, chunk_z);
    (0..OVERWORLD_SECTIONS)
        .map(|section| {
            let slice = &data[section * SECTION_VOLUME..(section + 1) * SECTION_VOLUME];
            if slice.iter().all(|&state| state == slice[0]) {
                ChunkSection::single(u32::from(slice[0]))
            } else {
                let mut section_blocks = [0_u32; SECTION_VOLUME];
                for (target, &state) in section_blocks.iter_mut().zip(slice) {
                    *target = u32::from(state);
                }
                ChunkSection::from_blocks(section_blocks)
            }
        })
        .collect()
}

#[allow(dead_code)]
fn is_fluid(state: u32) -> bool {
    matches!(blocks::by_state(state).map(|b| b.name), Some("water" | "lava"))
}

/// Encodes sections (generated terrain plus any edits) with real heightmaps
/// and sky light.
#[allow(dead_code)]
pub fn encode_chunk(chunk_x: i32, chunk_z: i32, sections: &[ChunkSection]) -> Vec<u8> {
    let mut flat = vec![0_u16; WORLD_HEIGHT * 256];
    for (section_index, section) in sections.iter().enumerate() {
        for ly in 0..16 {
            for lz in 0..16 {
                for lx in 0..16 {
                    flat[((section_index * 16 + ly) << 8) | (lz << 4) | lx] =
                        section.block(lx, ly, lz) as u16;
                }
            }
        }
    }
    let (heightmaps, sky_light) = compute_lighting(&flat);
    let data = encode_chunk_data(sections);
    encode_chunk_packet_with_light(chunk_x, chunk_z, &data, &heightmaps, &sky_light)
}

#[allow(dead_code)]
fn compute_lighting(flat: &[u16]) -> (Heightmaps, Vec<Vec<u8>>) {
    let mut world_surface = [0_u16; 256];
    let mut motion_blocking = [0_u16; 256];
    let mut filter = vec![0_u8; flat.len()];
    let mut light = vec![0_u8; flat.len()];
    for column in 0..256 {
        let mut level = 15_u8;
        let (mut surface_found, mut motion_found) = (false, false);
        for layer in (0..WORLD_HEIGHT).rev() {
            let at = (layer << 8) | column;
            let state = u32::from(flat[at]);
            let block_filter = blocks::light_filter(state);
            filter[at] = block_filter;
            if state != AIR && !surface_found {
                surface_found = true;
                world_surface[column] = layer as u16 + 1;
            }
            if !motion_found && (blocks::is_solid(state) || is_fluid(state)) {
                motion_found = true;
                motion_blocking[column] = layer as u16 + 1;
            }
            light[at] = if block_filter >= 15 { 0 } else { level };
            level = level.saturating_sub(block_filter);
        }
    }
    // Spread light sideways and down into caves and under overhangs.
    let mut queue: Vec<usize> = (0..flat.len()).filter(|&at| light[at] > 1).collect();
    let mut head = 0;
    while head < queue.len() {
        let at = queue[head];
        head += 1;
        let (layer, z, x) = (at >> 8, (at >> 4) & 15, at & 15);
        let mut neighbours = [usize::MAX; 6];
        if x > 0 { neighbours[0] = at - 1; }
        if x < 15 { neighbours[1] = at + 1; }
        if z > 0 { neighbours[2] = at - 16; }
        if z < 15 { neighbours[3] = at + 16; }
        if layer > 0 { neighbours[4] = at - 256; }
        if layer + 1 < WORLD_HEIGHT { neighbours[5] = at + 256; }
        for next in neighbours {
            if next == usize::MAX || filter[next] >= 15 {
                continue;
            }
            let value = light[at].saturating_sub(filter[next].max(1));
            if value > light[next] {
                light[next] = value;
                queue.push(next);
            }
        }
    }
    let mut arrays = vec![vec![0_u8; LIGHT_ARRAY_BYTES]; LIGHT_SECTIONS];
    arrays[LIGHT_SECTIONS - 1].fill(0xff);
    for (section, array) in arrays.iter_mut().enumerate().take(LIGHT_SECTIONS - 1).skip(1) {
        let base = (section - 1) * SECTION_VOLUME;
        for offset in 0..SECTION_VOLUME {
            let value = light[base + offset];
            array[offset / 2] |= value << ((offset & 1) * 4);
        }
    }
    (
        Heightmaps {
            world_surface,
            motion_blocking,
        },
        arrays,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunk_area_is_sorted_by_distance_and_contains_the_full_square() {
        let chunks = chunk_area(0, 0, 2);
        assert_eq!(chunks.len(), 25);
        assert_eq!(chunks[0], (0, 0));
        assert!(chunks.contains(&(-2, -2)));
        assert!(chunks.contains(&(2, 2)));
        assert!(chunks.windows(2).all(|pair| {
            pair[0].0 * pair[0].0 + pair[0].1 * pair[0].1
                <= pair[1].0 * pair[1].0 + pair[1].1 * pair[1].1
        }));
    }

    #[test]
    fn noise_is_deterministic_and_bounded() {
        for i in 0..200 {
            let (x, z) = (f64::from(i) * 3.37 - 300.0, f64::from(i) * -1.91 + 50.0);
            assert_eq!(noise2(7, x, z), noise2(7, x, z));
            assert!((-1.0..=1.0).contains(&noise2(7, x, z)));
            assert!((-1.0..=1.0).contains(&noise3(7, x, 4.2, z)));
            assert!((-1.0..=1.0).contains(&fbm2(7, x, z, 4)));
        }
        assert_ne!(noise2(1, 0.5, 0.5), noise2(2, 0.5, 0.5));
        // Smooth: nearby samples differ little.
        assert!((noise2(3, 10.0, 10.0) - noise2(3, 10.01, 10.0)).abs() < 0.05);
    }

    #[test]
    fn chunks_generate_identically_every_time() {
        for (x, z) in [(0, 0), (-3, 5), (40, -17)] {
            let first = generate_blocks(x, z);
            let second = generate_blocks(x, z);
            assert_eq!(first, second);
            assert_eq!(generate_sections(x, z), generate_sections(x, z));
        }
    }

    #[test]
    fn block_at_agrees_with_generated_sections() {
        let sections = generate_sections(-2, 3);
        for (lx, y, lz) in [(0, -64, 0), (5, 70, 9), (15, 10, 15), (3, 64, 3)] {
            let section = ((y + 64) >> 4) as usize;
            assert_eq!(
                sections[section].block(lx, ((y + 64) & 15) as usize, lz),
                block_at(-32 + lx as i32, y, 48 + lz as i32)
            );
        }
        assert_eq!(block_at(0, 1000, 0), AIR);
    }

    #[test]
    fn spawn_is_on_dry_land_with_open_sky() {
        let (sx, sz) = find_spawn(0.5, 0.5);
        let y = spawn_height(sx, sz) as i32;
        let (bx, bz) = (sx.floor() as i32, sz.floor() as i32);
        assert!(y >= SEA_LEVEL + 1, "spawn y {y}");
        assert!(!(blocks::WATER..=blocks::WATER + 15).contains(&block_at(bx, y - 1, bz)));
        assert!(blocks::is_replaceable(block_at(bx, y, bz)) || block_at(bx, y, bz) == AIR);
        assert_eq!(block_at(bx, y + 1, bz), AIR);
    }

    #[test]
    fn world_has_bedrock_floor_deepslate_water_ores_and_trees() {
        let mut seen = std::collections::HashSet::new();
        let (mut min_h, mut max_h) = (i32::MAX, i32::MIN);
        for cz in (-16..16).step_by(8) {
            for cx in (-16..16).step_by(8) {
                let data = generate_blocks(cx, cz);
                for lz in 0..16 {
                    for lx in 0..16 {
                        assert_eq!(u32::from(data[index(lx, MIN_Y, lz)]), blocks::BEDROCK);
                    }
                }
                for &state in &data {
                    seen.insert(u32::from(state));
                }
                let h = column(cx * 16 + 8, cz * 16 + 8).height;
                min_h = min_h.min(h);
                max_h = max_h.max(h);
            }
        }
        for name in [
            "deepslate", "sand", "grass_block", "coal_ore",
            "iron_ore", "diamond_ore", "deepslate_diamond_ore", "short_grass", "gravel", "stone",
        ] {
            assert!(
                seen.contains(&blocks::by_name(name).unwrap().default_state),
                "{name} never generated"
            );
        }
        assert!(max_h - min_h > 30, "terrain too flat: {min_h}..{max_h}");
        assert!(seen.len() >= 20);
    }

    #[test]
    fn trees_generate_somewhere() {
        let log = blocks::by_name("oak_log").unwrap().default_state;
        let birch = blocks::by_name("birch_log").unwrap().default_state;
        let found = (0..60).any(|i| {
            let data = generate_blocks(i * 3 - 90, 40);
            data.iter().any(|&b| u32::from(b) == log || u32::from(b) == birch)
        });
        assert!(found, "no trees in 60 chunks");
    }

    #[test]
    fn encoded_chunks_carry_real_light_and_heights() {
        let sections = generate_sections(0, 0);
        let (maps, sky) = compute_lighting(&{
            let mut flat = vec![0_u16; WORLD_HEIGHT * 256];
            for (i, section) in sections.iter().enumerate() {
                for ly in 0..16 {
                    for lz in 0..16 {
                        for lx in 0..16 {
                            flat[((i * 16 + ly) << 8) | (lz << 4) | lx] = section.block(lx, ly, lz) as u16;
                        }
                    }
                }
            }
            flat
        });
        // Surface height map matches the highest non-air block of the column.
        let top = (0..WORLD_HEIGHT as i32)
            .rev()
            .find(|&i| sections[(i >> 4) as usize].block(8, (i & 15) as usize, 8) != AIR)
            .expect("non-air block");
        assert_eq!(i32::from(maps.world_surface[8 * 16 + 8]), top + 1);
        // The first air block above the surface is fully lit (if it exists).
        if top + 1 < WORLD_HEIGHT as i32 {
            let above = top + 1;
            let at = ((above as usize & 15) << 8) | (8 << 4) | 8;
            assert_eq!(sky[(above >> 4) as usize + 1][at / 2] >> ((at & 1) * 4) & 15, 15);
        }
        // Deep underground in solid stone is dark.
        let deep = (4 << 8) | (8 << 4) | 8; // y=-60+? section 1 (light section 2)
        assert!(sky[2][deep / 2] == 0);
        let packet = encode_chunk(0, 0, &sections);
        assert!(packet.len() > LIGHT_SECTIONS * LIGHT_ARRAY_BYTES);
    }

    #[test]
    fn seas_are_filled_to_sea_level_with_sand_or_gravel_floors() {
        let (x, z) = (-400..400)
            .step_by(8)
            .flat_map(|x| (-400..400).step_by(8).map(move |z| (x, z)))
            .find(|&(x, z)| column(x, z).height <= SEA_LEVEL - 4)
            .expect("an ocean exists within 400 blocks");
        let height = column(x, z).height;
        assert!(matches!(block_at(x, SEA_LEVEL - 1, z), blocks::WATER | blocks::ICE));
        assert!(matches!(block_at(x, SEA_LEVEL, z), AIR | blocks::ICE) || block_at(x, SEA_LEVEL, z) != blocks::STONE);
        assert!(matches!(
            block_at(x, height, z),
            blocks::SAND | blocks::GRAVEL | blocks::DIRT | blocks::CLAY
        ));
    }
}
