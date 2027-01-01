//! Deterministic seeded terrain: value-noise heightmap, stone/deepslate
//! underground with ore veins and tunnel caves, beaches and seas, trees and
//! plants. Every chunk is a pure function of `(seed, chunk x, chunk z)`.

use std::sync::Arc;

use mc_protocol::chunk::{
    ChunkSection, Heightmaps, LIGHT_ARRAY_BYTES, LIGHT_SECTIONS, OVERWORLD_SECTIONS,
    SECTION_VOLUME, encode_chunk_data, encode_chunk_packet_with_light,
};

use crate::biomes::Biome;
use crate::worldgen::{biome_source, features::region::BaseChunk, surface};
use crate::blocks;

pub use crate::blocks::AIR;
#[cfg(test)]
pub use crate::blocks::STONE;
#[allow(dead_code)]
pub const GRASS: u32 = blocks::GRASS_BLOCK;
#[allow(dead_code)]
pub const DIRT: u32 = blocks::DIRT;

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
#[allow(dead_code)]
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

#[allow(dead_code)]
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

/// Fractal noise, roughly in [-1, 1] (kept for tests).
#[cfg(test)]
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
    static CACHE: crate::worldgen::memo::SeededMemo<(i32, i32), Columns> = crate::worldgen::memo::SeededMemo::new(4096);
    CACHE.get_or_init((chunk_x, chunk_z), || compute_columns(chunk_x, chunk_z))
}

fn compute_columns(chunk_x: i32, chunk_z: i32) -> Columns {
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
    Arc::new(columns)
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

/// Blocks after noise, surface rules and carvers (before features), cached.
/// This is what the feature decorator (`worldgen::features`) works on.
pub(crate) fn base_chunk(chunk_x: i32, chunk_z: i32) -> Arc<crate::worldgen::features::region::BaseChunk> {
    static CACHE: crate::worldgen::memo::SeededMemo<(i32, i32), Arc<BaseChunk>> = crate::worldgen::memo::SeededMemo::new(BASE_CACHE);
    CACHE.get_or_init((chunk_x, chunk_z), || {
        let fill = crate::worldgen::fill_cached(chunk_x, chunk_z);
        let mut data: Vec<u16> = fill.blocks.clone();
        {
            let biomes = biome_source::chunk(chunk_x, chunk_z);
            let biomes = biomes.lock().unwrap_or_else(|e| e.into_inner());
            surface::system().build_surface(&mut data, &fill.surface, &biomes, chunk_x, chunk_z);
        }
        crate::worldgen::features::carver::carve_chunk(&mut data, chunk_x, chunk_z, crate::worldgen::seed());
        Arc::new(BaseChunk::from_full(data))
    })
}

const BASE_CACHE: usize = 400;

fn generate_blocks(chunk_x: i32, chunk_z: i32) -> ChunkBlocks {
    let base = base_chunk(chunk_x, chunk_z);
    let mut data: Vec<u16> = vec![0; WORLD_HEIGHT * 256];
    data[..base.blocks.len()].copy_from_slice(&base.blocks);
    // Vanilla features: ores, trees, vegetation, blobs, lakes, geodes, dungeons, springs, snow...
    crate::worldgen::features::overworld::decorator().apply(chunk_x, chunk_z, &mut data);
    crate::structures::apply_to_chunk(&mut data, chunk_x, chunk_z);
    crate::stronghold::apply_to_chunk(&mut data, chunk_x, chunk_z);
    crate::worldgen::structure::monument::apply_to_chunk(&mut data, chunk_x, chunk_z);
    data
}

// ---------------------------------------------------------------- cache & API

const CACHE_CAPACITY: usize = 192;

fn chunk_blocks(chunk_x: i32, chunk_z: i32) -> Arc<ChunkBlocks> {
    static CACHE: crate::worldgen::memo::SeededMemo<(i32, i32), Arc<ChunkBlocks>> = crate::worldgen::memo::SeededMemo::new(CACHE_CAPACITY);
    CACHE.get_or_init((chunk_x, chunk_z), || Arc::new(generate_blocks(chunk_x, chunk_z)))
}

/// Generates a chunk bypassing the chunk cache (tests).
#[cfg(test)]
pub(crate) fn generate_uncached(chunk_x: i32, chunk_z: i32) -> Vec<u16> {
    generate_blocks(chunk_x, chunk_z)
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
    // Fully generating every 8-block probe can build thousands of chunks
    // before a server with an ocean spawn even starts listening. For new seeds,
    // shortlist likely land using density, then verify the actual floor.
    // Keep the original search order for existing pre-seed saves.
    if crate::worldgen::seed() != crate::worldgen::LEGACY_SEED {
        let router = crate::worldgen::router();
        for ring in 1..=64 {
            let r = ring * 32;
            for i in -ring..ring {
                let o = i * 32;
                for (dx, dz) in [(o, -r), (r, o), (-o, r), (-r, -o)] {
                    let (px, pz) = (bx + dx, bz + dz);
                    if router.sample("final_density", px, SEA_LEVEL, pz) > 0.0
                        && router.sample("final_density", px, 111, pz) <= 0.0
                        && dry(px, pz)
                    {
                        return (f64::from(px) + 0.5, f64::from(pz) + 0.5);
                    }
                }
            }
        }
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
    fn terrain_and_biomes_are_repeatable_across_reopened_and_parallel_seed_contexts() {
        // Model reopening a world by leaving its seed context and entering it again. Run the
        // same comparison concurrently as well: all terrain and biome caches must be seed-keyed.
        fn snapshot(seed: i64) -> (Vec<u16>, Vec<u8>, Vec<(i32, Surface, Biome)>) {
            crate::worldgen::with_seed(seed, || {
                let (cx, cz) = (-3, 5);
                let blocks = generate_blocks(cx, cz);
                let biomes = chunk_biome_cells(cx, cz);
                let columns = (0..16).map(|i| {
                    let c = column(cx * 16 + i, cz * 16 + (15 - i));
                    (c.height, c.surface, c.biome)
                }).collect();
                (blocks, biomes, columns)
            })
        }

        let a = snapshot(123_456_789);
        let b = snapshot(-9_876_543_210);
        assert_ne!(a, b, "different seeds must change terrain or biomes");

        let reopened = snapshot(123_456_789);
        assert_eq!(a, reopened, "reopening the same seed changed generated data");

        let same_seed = std::thread::spawn(|| snapshot(123_456_789));
        let other_seed = std::thread::spawn(|| snapshot(-9_876_543_210));
        assert_eq!(a, same_seed.join().expect("same-seed generation thread"));
        assert_eq!(b, other_seed.join().expect("other-seed generation thread"));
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
