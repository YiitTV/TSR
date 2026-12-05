//! Vanilla Nether generator (`minecraft:the_nether`): `noise_settings/nether.json` terrain
//! (lava sea at y <= 31, bedrock floor / ceiling via the surface rule), the five multi-noise
//! nether biomes with their surface blocks, vanilla decoration features
//! (`worldgen::nether_features`) and the fortress pieces of `nether_fortress`.
//!
//! Chunks have 16 sections (`y = 0..256`, logical interior `0..128`) and NO
//! sky light; block light is computed from emissive blocks (lava, glowstone,
//! fire, nether portal, torches).

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock},
};

use mc_protocol::{
    chunk::{
        ChunkSection, Heightmaps, LIGHT_ARRAY_BYTES, NETHER_LIGHT_SECTIONS, NETHER_SECTIONS,
        SECTION_VOLUME, encode_chunk_data_with_biome, encode_chunk_packet_full,
    },
    registries::NETHER_WASTES_BIOME_ID,
};

use crate::blocks;

pub const MIN_Y: i32 = 0;
pub const MAX_Y: i32 = 256;
pub const WORLD_HEIGHT: usize = NETHER_SECTIONS * 16;
pub const LOGICAL_HEIGHT: i32 = 128;
pub const LAVA_SEA_Y: i32 = 31;

type ChunkBlocks = Vec<u16>;

fn index(x: usize, y: i32, z: usize) -> usize {
    ((y as usize) << 8) | (z << 4) | x
}

/// Vanilla Nether chunk: `noise_settings/nether.json` noise fill + surface rule (bedrock,
/// soul sand/soil, basalt, blackstone, nylium, gravel), then the decoration features and the
/// fortress pieces overlapping the chunk.
fn generate_blocks(chunk_x: i32, chunk_z: i32) -> ChunkBlocks {
    let mut data = crate::worldgen::dim::nether().base_chunk(chunk_x, chunk_z).blocks.clone();
    crate::worldgen::dim_features::apply(&mut data, chunk_x, chunk_z);
    crate::nether_fortress::apply_to_chunk(&mut data, chunk_x, chunk_z);
    crate::worldgen::structure::dimstarts::apply_to_chunk(&mut data, chunk_x, chunk_z);
    data
}

// ---------------------------------------------------------------- cache & API

const CACHE_CAPACITY: usize = 192;

fn chunk_blocks(chunk_x: i32, chunk_z: i32) -> Arc<ChunkBlocks> {
    static CACHE: crate::worldgen::memo::Memo<(i32, i32), Arc<ChunkBlocks>> = crate::worldgen::memo::Memo::new(CACHE_CAPACITY);
    CACHE.get_or_init((chunk_x, chunk_z), || Arc::new(generate_blocks(chunk_x, chunk_z)))
}

/// Generated (unmodified) Nether block state at world position `(x, y, z)`.
pub fn block_at(x: i32, y: i32, z: i32) -> u32 {
    if !(MIN_Y..MAX_Y).contains(&y) {
        return blocks::AIR;
    }
    let chunk = chunk_blocks(x.div_euclid(16), z.div_euclid(16));
    u32::from(chunk[index(x.rem_euclid(16) as usize, y, z.rem_euclid(16) as usize)])
}

/// Returns a flat copy of generated Nether block states for `(chunk_x, chunk_z)`,
/// indexed as `((y as usize) << 8) | (lz << 4) | lx`.
pub(crate) fn chunk_blocks_copy(chunk_x: i32, chunk_z: i32) -> Vec<u16> {
    (*chunk_blocks(chunk_x, chunk_z)).clone()
}

#[allow(dead_code)]
pub fn generate_sections(chunk_x: i32, chunk_z: i32) -> Vec<ChunkSection> {
    let data = chunk_blocks(chunk_x, chunk_z);
    (0..NETHER_SECTIONS)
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
fn emitted_block_light(state: u32) -> u8 {
    if state == blocks::GLOWSTONE || state == blocks::FIRE {
        return 15;
    }
    if (blocks::LAVA..=blocks::LAVA + 15).contains(&state) {
        return 15;
    }
    if state == blocks::NETHER_PORTAL_X || state == blocks::NETHER_PORTAL_Z {
        return 11;
    }
    if state == blocks::TORCH || (blocks::WALL_TORCH..=blocks::WALL_TORCH + 3).contains(&state) {
        return 14;
    }
    0
}

#[allow(dead_code)]
fn is_fluid(state: u32) -> bool {
    matches!(blocks::by_state(state).map(|b| b.name), Some("water" | "lava"))
}

/// Encodes Nether chunk sections with `nether_wastes` biome, heightmaps,
/// NO sky light, and BFS block light from lava / glowstone / fire / portals.
#[allow(dead_code)]
pub fn encode_chunk(chunk_x: i32, chunk_z: i32, sections: &[ChunkSection]) -> Vec<u8> {
    assert_eq!(sections.len(), NETHER_SECTIONS);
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
    let (heightmaps, block_light) = compute_heightmaps_and_block_light(&flat);
    let data = encode_chunk_data_with_biome(sections, NETHER_WASTES_BIOME_ID);
    encode_chunk_packet_full(
        chunk_x,
        chunk_z,
        &data,
        &heightmaps,
        &[],
        &block_light,
        NETHER_LIGHT_SECTIONS,
    )
}

#[allow(dead_code)]
fn compute_heightmaps_and_block_light(flat: &[u16]) -> (Heightmaps, Vec<Vec<u8>>) {
    let mut world_surface = [0_u16; 256];
    let mut motion_blocking = [0_u16; 256];
    let mut filter = vec![0_u8; flat.len()];
    let mut light = vec![0_u8; flat.len()];
    let mut queue = Vec::new();

    for column in 0..256 {
        let (mut surface_found, mut motion_found) = (false, false);
        for layer in (0..WORLD_HEIGHT).rev() {
            let at = (layer << 8) | column;
            let state = u32::from(flat[at]);
            filter[at] = blocks::light_filter(state);
            if state != blocks::AIR && !surface_found {
                surface_found = true;
                world_surface[column] = layer as u16 + 1;
            }
            if !motion_found && (blocks::is_solid(state) || is_fluid(state)) {
                motion_found = true;
                motion_blocking[column] = layer as u16 + 1;
            }
            let emit = emitted_block_light(state);
            if emit > 0 {
                light[at] = emit;
                if emit > 1 {
                    queue.push(at);
                }
            }
        }
    }

    let mut head = 0;
    while head < queue.len() {
        let at = queue[head];
        head += 1;
        let level = light[at];
        if level <= 1 {
            continue;
        }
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
            let value = level.saturating_sub(filter[next].max(1));
            if value > light[next] {
                light[next] = value;
                queue.push(next);
            }
        }
    }

    let mut arrays = vec![vec![0_u8; LIGHT_ARRAY_BYTES]; NETHER_LIGHT_SECTIONS];
    for (section, array) in arrays
        .iter_mut()
        .enumerate()
        .take(NETHER_LIGHT_SECTIONS - 1)
        .skip(1)
    {
        let base = (section - 1) * SECTION_VOLUME;
        for offset in 0..SECTION_VOLUME {
            let value = light[base + offset];
            if value != 0 {
                array[offset / 2] |= value << ((offset & 1) * 4);
            }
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
    use mc_protocol::codec::PacketReader;

    #[test]
    fn bedrock_floor_and_ceiling_layers_match_nether_bounds() {
        let mut floor_partial_bedrock = 0_usize;
        let mut ceiling_partial_bedrock = 0_usize;
        for cz in -2..=2 {
            for cx in -2..=2 {
                let data = generate_blocks(cx, cz);
                for lz in 0..16 {
                    for lx in 0..16 {
                        // y = 0 and y = 127 are solid bedrock everywhere.
                        assert_eq!(u32::from(data[index(lx, 0, lz)]), blocks::BEDROCK);
                        assert_eq!(u32::from(data[index(lx, 127, lz)]), blocks::BEDROCK);
                        // Above the nether ceiling (y = 128..256) is pure air.
                        for y in 128..MAX_Y {
                            assert_eq!(u32::from(data[index(lx, y, lz)]), blocks::AIR);
                        }
                        // No bedrock in interior y = 5..=122.
                        for y in 5..=122 {
                            assert_ne!(u32::from(data[index(lx, y, lz)]), blocks::BEDROCK);
                        }
                        for y in 1..=4 {
                            if u32::from(data[index(lx, y, lz)]) == blocks::BEDROCK {
                                floor_partial_bedrock += 1;
                            }
                        }
                        for y in 123..=126 {
                            if u32::from(data[index(lx, y, lz)]) == blocks::BEDROCK {
                                ceiling_partial_bedrock += 1;
                            }
                        }
                    }
                }
            }
        }
        assert!(floor_partial_bedrock > 0, "expected uneven bedrock in y 1..=4");
        assert!(ceiling_partial_bedrock > 0, "expected uneven bedrock in y 123..=126");
    }

    #[test]
    fn nether_contains_caves_lava_sea_patches_glowstone_and_quartz() {
        let mut counts: HashMap<u32, usize> = HashMap::new();
        let mut lava_at_31 = 0_usize;
        let mut lava_above_31 = 0_usize;
        for cz in -3..=3 {
            for cx in -3..=3 {
                let data = generate_blocks(cx, cz);
                for y in 0..LOGICAL_HEIGHT {
                    for lz in 0..16 {
                        for lx in 0..16 {
                            let state = u32::from(data[index(lx, y, lz)]);
                            *counts.entry(state).or_default() += 1;
                            if state == blocks::LAVA {
                                if y == LAVA_SEA_Y {
                                    lava_at_31 += 1;
                                } else if y > LAVA_SEA_Y {
                                    lava_above_31 += 1;
                                }
                            }
                        }
                    }
                }
            }
        }
        assert!(*counts.get(&blocks::NETHERRACK).unwrap_or(&0) > 10_000);
        assert!(*counts.get(&blocks::AIR).unwrap_or(&0) > 10_000, "expected large caves");
        assert!(lava_at_31 > 0, "expected lava sea at y 31");
        // Only delta lava pools and springs put lava above the sea (the base terrain never does).
        assert!(lava_above_31 * 4 < lava_at_31 * 10, "lava above the sea: {lava_above_31}");
        let count = |name: &str| *counts.get(&crate::wgblocks::state(name)).unwrap_or(&0);
        let surface_blocks: usize = ["soul_sand", "soul_soil", "crimson_nylium", "warped_nylium", "blackstone"].iter().map(|n| count(n)).sum();
        assert!(surface_blocks > 0, "expected biome surface blocks");
        assert!(*counts.get(&blocks::GRAVEL).unwrap_or(&0) > 0, "expected gravel patches");
        assert!(*counts.get(&blocks::GLOWSTONE).unwrap_or(&0) > 0, "expected glowstone on ceiling");
        assert!(*counts.get(&crate::wgblocks::state("magma_block")).unwrap_or(&0) > 0, "expected magma");
        assert!(*counts.get(&crate::wgblocks::state("nether_gold_ore")).unwrap_or(&0) > 0, "expected nether gold");
        assert!(*counts.get(&blocks::NETHER_QUARTZ_ORE).unwrap_or(&0) > 0, "expected quartz ore");
    }

    #[test]
    fn nether_chunk_generation_speed() {
        let _ = generate_blocks(300, 300); // warm-up: compiles the density graph and features
        let start = std::time::Instant::now();
        let mut n = 0;
        for cx in 320..326 {
            for cz in 320..326 {
                let _ = chunk_blocks(cx, cz);
                n += 1;
            }
        }
        let per_chunk = start.elapsed() / n;
        eprintln!("nether chunk incl. decoration: {per_chunk:?}");
        assert!(per_chunk < std::time::Duration::from_millis(400), "{per_chunk:?}");
    }

    #[test]
    fn nether_chunk_packet_has_no_sky_light_and_uses_nether_wastes_biome() {
        let sections = generate_sections(0, 0);
        assert_eq!(sections.len(), NETHER_SECTIONS);
        let packet = encode_chunk(0, 0, &sections);
        let mut reader = PacketReader::new(&packet);
        assert_eq!(reader.read_i32().unwrap(), 0);
        assert_eq!(reader.read_i32().unwrap(), 0);
        assert_eq!(reader.read_varint().unwrap(), 2);
        for _ in 0..2 {
            reader.read_varint().unwrap();
            let longs = reader.read_varint().unwrap();
            for _ in 0..longs {
                reader.read_i64().unwrap();
            }
        }
        let chunk_data = reader.read_byte_array(1_048_576).unwrap();
        assert!(!chunk_data.is_empty());
        assert_eq!(reader.read_varint().unwrap(), 0); // block entities
        // skyLightMask must be empty (no sky light in nether)
        assert_eq!(reader.read_varint().unwrap(), 0);
        let block_mask_len = reader.read_varint().unwrap();
        let mut block_mask = 0_i64;
        for _ in 0..block_mask_len {
            block_mask = reader.read_i64().unwrap();
        }
        // emptySkyLightMask must mark all 18 sections empty
        assert_eq!(reader.read_varint().unwrap(), 1);
        assert_eq!(reader.read_i64().unwrap(), (1 << NETHER_LIGHT_SECTIONS) - 1);
        let empty_block_len = reader.read_varint().unwrap();
        for _ in 0..empty_block_len {
            reader.read_i64().unwrap();
        }
        // 0 sky light arrays
        assert_eq!(reader.read_varint().unwrap(), 0);
        assert_eq!(reader.read_varint().unwrap(), block_mask.count_ones() as i32);
    }
}
