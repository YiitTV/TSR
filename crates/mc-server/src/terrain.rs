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

const BEDROCK_Y: i32 = MIN_Y;
/// Radius around the origin where the ground is flat at y=64 with no trees.
const SPAWN_FLAT_RADIUS: f64 = 32.0;
const SPAWN_BLEND_RADIUS: f64 = 64.0;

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
    Sand,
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
}

fn spawn_distance(x: i32, z: i32) -> f64 {
    let (dx, dz) = (f64::from(x) + 0.5, f64::from(z) + 0.5);
    (dx * dx + dz * dz).sqrt()
}

fn terrain_height(x: i32, z: i32) -> i32 {
    let (fx, fz) = (f64::from(x), f64::from(z));
    let continental = fbm2(SEED ^ 0x01, fx / 200.0, fz / 200.0, 3);
    let hills = fbm2(SEED ^ 0x02, fx / 70.0, fz / 70.0, 4);
    let mountain_noise = fbm2(SEED ^ 0x03, fx / 260.0, fz / 260.0, 3);
    let mountain = ((mountain_noise - 0.2).max(0.0) / 0.4).min(1.0);
    let height = 67.0 + continental * 26.0 + hills * 6.0 + mountain * mountain * 60.0;
    let distance = spawn_distance(x, z);
    let blend = ((distance - SPAWN_FLAT_RADIUS) / (SPAWN_BLEND_RADIUS - SPAWN_FLAT_RADIUS))
        .clamp(0.0, 1.0);
    let blend = blend * blend * (3.0 - 2.0 * blend);
    (lerp(64.0, height, blend).round() as i32)
        .clamp(MIN_Y + 8, 300)
}

pub fn column(x: i32, z: i32) -> Column {
    let height = terrain_height(x, z);
    let (fx, fz) = (f64::from(x), f64::from(z));
    let surface = if height >= 100 {
        Surface::Snow
    } else if height >= 88 {
        Surface::Stone
    } else if height <= SEA_LEVEL {
        let floor = noise2(SEED ^ 0x05, fx / 12.0, fz / 12.0);
        if height <= SEA_LEVEL - 2 && noise2(SEED ^ 0x06, fx / 9.0, fz / 9.0) > 0.62 {
            Surface::Clay
        } else if height == SEA_LEVEL || floor > 0.1 {
            Surface::Sand
        } else if floor < -0.3 {
            Surface::Gravel
        } else {
            Surface::Dirt
        }
    } else if height <= SEA_LEVEL + 2
        && spawn_distance(x, z) > SPAWN_BLEND_RADIUS
        && noise2(SEED ^ 0x04, fx / 40.0, fz / 40.0) > 0.0
    {
        Surface::Sand
    } else {
        Surface::Grass
    };
    Column { height, surface }
}

// ---------------------------------------------------------------- chunks

type ChunkBlocks = Vec<u16>;

fn index(x: usize, y: i32, z: usize) -> usize {
    (((y - MIN_Y) as usize) << 8) | (z << 4) | x
}

fn stone_variant(x: i32, y: i32, z: i32) -> u32 {
    let (fx, fy, fz) = (f64::from(x), f64::from(y), f64::from(z));
    if y < -8 || (y < 0 && unit(hash3(SEED ^ 0x10, x, y, z)) < f64::from(-y) / 8.0) {
        return blocks::DEEPSLATE;
    }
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

fn is_cave(x: i32, y: i32, z: i32) -> bool {
    let (fx, fy, fz) = (f64::from(x), f64::from(y), f64::from(z));
    noise3(SEED ^ 0x20, fx / 30.0, fy / 18.0, fz / 30.0).abs() < 0.07
        && noise3(SEED ^ 0x21, fx / 30.0, fy / 18.0, fz / 30.0).abs() < 0.07
}

fn generate_blocks(chunk_x: i32, chunk_z: i32) -> ChunkBlocks {
    let mut data = vec![blocks::AIR as u16; WORLD_HEIGHT * 256];
    let (base_x, base_z) = (chunk_x * 16, chunk_z * 16);
    let mut columns = Vec::with_capacity(256);
    for lz in 0..16 {
        for lx in 0..16 {
            let (x, z) = (base_x + lx as i32, base_z + lz as i32);
            let column = column(x, z);
            columns.push(column);
            let top = column.height;
            let (surface, filler) = match column.surface {
                Surface::Grass => (blocks::GRASS_BLOCK, blocks::DIRT),
                Surface::Sand => (blocks::SAND, blocks::SAND),
                Surface::Gravel => (blocks::GRAVEL, blocks::GRAVEL),
                Surface::Dirt => (blocks::DIRT, blocks::DIRT),
                Surface::Clay => (blocks::CLAY, blocks::CLAY),
                Surface::Stone => (blocks::STONE, blocks::STONE),
                Surface::Snow => (blocks::SNOW_BLOCK, blocks::STONE),
            };
            let filler_depth = 3 + (hash3(SEED ^ 0x30, x, 0, z) & 1) as i32;
            for y in MIN_Y..=top.max(SEA_LEVEL - 1) {
                let state = if y > top {
                    if y < SEA_LEVEL { blocks::WATER } else { blocks::AIR }
                } else if y == BEDROCK_Y {
                    blocks::BEDROCK
                } else if y < BEDROCK_Y + 5
                    && unit(hash3(SEED ^ 0x31, x, y, z)) < 0.8 - f64::from(y - BEDROCK_Y) * 0.2
                {
                    blocks::BEDROCK
                } else if y == top {
                    surface
                } else if y > top - filler_depth {
                    filler
                } else if y <= top - 7 && y > MIN_Y + 4 && is_cave(x, y, z) {
                    if y < -54 { blocks::LAVA } else { blocks::AIR }
                } else if column.surface == Surface::Sand && y == top - filler_depth {
                    blocks::SANDSTONE
                } else {
                    stone_variant(x, y, z)
                };
                data[index(lx, y, lz)] = state as u16;
            }
        }
    }
    place_ores(&mut data, chunk_x, chunk_z);
    place_plants(&mut data, &columns, base_x, base_z);
    place_trees(&mut data, base_x, base_z);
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

fn place_plants(data: &mut [u16], columns: &[Column], base_x: i32, base_z: i32) {
    for lz in 0..16 {
        for lx in 0..16 {
            let column = columns[lz * 16 + lx];
            let (x, z) = (base_x + lx as i32, base_z + lz as i32);
            if column.surface != Surface::Grass
                || column.height < SEA_LEVEL
                || spawn_distance(x, z) < SPAWN_BLEND_RADIUS * 0.5
            {
                continue;
            }
            let roll = unit(hash3(SEED ^ 0x50, x, 0, z));
            let plant = if roll < 0.12 {
                blocks::SHORT_GRASS
            } else if roll < 0.13 {
                blocks::DANDELION
            } else if roll < 0.14 {
                blocks::POPPY
            } else {
                continue;
            };
            data[index(lx, column.height + 1, lz)] = plant as u16;
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum TreeKind {
    Oak,
    Birch,
    Spruce,
}

const TREE_CELL: i32 = 5;

/// Jittered-grid tree origins: at most one candidate per 5x5 cell.
fn tree_at_cell(cell_x: i32, cell_z: i32) -> Option<(i32, i32, i32, TreeKind, u64)> {
    let h = hash3(SEED ^ 0x60, cell_x, 0, cell_z);
    let x = cell_x * TREE_CELL + (h % TREE_CELL as u64) as i32;
    let z = cell_z * TREE_CELL + ((h >> 8) % TREE_CELL as u64) as i32;
    if spawn_distance(x, z) < SPAWN_BLEND_RADIUS * 0.5 {
        return None;
    }
    let forest = noise2(SEED ^ 0x61, f64::from(x) / 90.0, f64::from(z) / 90.0);
    let density = 0.08 + forest.max(0.0) * 0.7;
    if unit(h >> 16) >= density {
        return None;
    }
    let column = column(x, z);
    if column.surface != Surface::Grass || column.height < SEA_LEVEL {
        return None;
    }
    let birch = noise2(SEED ^ 0x62, f64::from(x) / 60.0, f64::from(z) / 60.0) > 0.25;
    let kind = if column.height >= 76 {
        TreeKind::Spruce
    } else if birch {
        TreeKind::Birch
    } else {
        TreeKind::Oak
    };
    Some((x, column.height, z, kind, mix(h)))
}

fn place_trees(data: &mut [u16], base_x: i32, base_z: i32) {
    let margin = 3;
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
        TreeKind::Oak => (blocks::OAK_LOG, blocks::OAK_LEAVES),
        TreeKind::Birch => (blocks::BIRCH_LOG, blocks::BIRCH_LEAVES),
        TreeKind::Spruce => (blocks::SPRUCE_LOG, blocks::SPRUCE_LEAVES),
    };
    let corner_cut = |dx: i32, dz: i32, salt: u64| {
        dx.abs() == 2 && dz.abs() == 2 && (h >> (salt + (dx + 2 + dz + 2) as u64)) & 1 == 0
    };
    match kind {
        TreeKind::Oak | TreeKind::Birch => {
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
        TreeKind::Spruce => {
            let trunk = 6 + (h & 3) as i32 % 3;
            let top = ground + trunk;
            for y in ground + 1..=top {
                put(x, y, z, log, true);
            }
            for step in 0..=trunk - 2 {
                let y = top + 1 - step;
                let radius = ((step + 1) / 2).min(3);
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
    fn spawn_area_is_flat_grass_at_y64_with_open_sky() {
        for (x, z) in [(0, 0), (-1, -1), (5, -7)] {
            assert_eq!(block_at(x, 64, z), GRASS);
            assert_eq!(block_at(x, 65, z), AIR);
            assert_eq!(block_at(x, 66, z), AIR);
            assert_eq!(block_at(x, 63, z), DIRT);
        }
        assert_eq!(spawn_height(0.5, 0.5), 65.0);
    }

    #[test]
    fn world_has_bedrock_floor_deepslate_water_ores_and_trees() {
        let mut seen = std::collections::HashSet::new();
        let (mut min_h, mut max_h) = (i32::MAX, i32::MIN);
        for cz in (-16..16).step_by(2) {
            for cx in (-16..16).step_by(2) {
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
            "deepslate", "sand", "grass_block", "oak_log", "oak_leaves", "coal_ore",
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
        // Spawn column: top block y=64 -> height 129 (relative to y=-64).
        assert_eq!(maps.world_surface[8 * 16 + 8], 129);
        assert_eq!(maps.motion_blocking[8 * 16 + 8], 129);
        // y=70 is section 8 of the world -> light section 9, local y 6.
        let at = (6 << 8) | (8 << 4) | 8;
        assert_eq!(sky[9][at / 2] >> ((at & 1) * 4) & 15, 15);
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
        assert_eq!(block_at(x, SEA_LEVEL - 1, z), blocks::WATER);
        assert_eq!(block_at(x, SEA_LEVEL, z), AIR);
        assert!(matches!(
            block_at(x, height, z),
            blocks::SAND | blocks::GRAVEL | blocks::DIRT | blocks::CLAY
        ));
    }
}
