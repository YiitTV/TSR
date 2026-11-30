//! Deterministic Nether terrain generator (`minecraft:the_nether`, biome
//! `minecraft:nether_wastes`): netherrack with large caves, lava sea at y <= 31,
//! bedrock floor y 0..=4 and ceiling y 123..=127, soul sand and gravel patches,
//! glowstone clusters hanging from the ceiling, and nether quartz ore.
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

use crate::{blocks, terrain};

pub const MIN_Y: i32 = 0;
pub const MAX_Y: i32 = 256;
pub const WORLD_HEIGHT: usize = NETHER_SECTIONS * 16;
pub const LOGICAL_HEIGHT: i32 = 128;
pub const LAVA_SEA_Y: i32 = 31;

const NETHER_SEED: u64 = terrain::SEED ^ 0x4E45_5448_4552_0001;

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

fn unit(hash: u64) -> f64 {
    (hash >> 11) as f64 / (1_u64 << 53) as f64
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

type ChunkBlocks = Vec<u16>;

fn index(x: usize, y: i32, z: usize) -> usize {
    ((y as usize) << 8) | (z << 4) | x
}

fn is_solid_nether_terrain(x: i32, y: i32, z: i32) -> bool {
    let (fx, fy, fz) = (f64::from(x), f64::from(y), f64::from(z));
    // Large cavern noise + medium detail.
    let cavern = 0.65 * terrain::noise3(NETHER_SEED ^ 0x11, fx / 38.0, fy / 22.0, fz / 38.0)
        + 0.35 * terrain::noise3(NETHER_SEED ^ 0x12, fx / 18.0, fy / 12.0, fz / 18.0);
    // Broad 2D basin noise creates wide lava seas vs raised netherrack shelves.
    let shelf = terrain::fbm2(NETHER_SEED ^ 0x13, fx / 84.0, fz / 84.0, 3);

    let floor_bias = if y < 40 {
        ((34.0 - fy) / 26.0).clamp(0.0, 0.9) + shelf * 0.35
    } else {
        shelf * 0.12
    };
    let ceiling_bias = if y > 92 {
        ((fy - 92.0) / 24.0).powi(2) * 1.15
    } else {
        0.0
    };
    // Slight negative offset in the middle opens large caves.
    let density = cavern + floor_bias + ceiling_bias - 0.14;
    density > 0.0
}

fn generate_blocks(chunk_x: i32, chunk_z: i32) -> ChunkBlocks {
    let mut data = vec![blocks::AIR as u16; WORLD_HEIGHT * 256];
    let (base_x, base_z) = (chunk_x * 16, chunk_z * 16);

    // 1. Base bedrock floor/ceiling, netherrack caverns, and lava sea at y <= 31.
    for lz in 0..16 {
        for lx in 0..16 {
            let (x, z) = (base_x + lx as i32, base_z + lz as i32);
            for y in 0..LOGICAL_HEIGHT {
                let state = if y == 0 || y == LOGICAL_HEIGHT - 1 {
                    blocks::BEDROCK
                } else if y <= 4
                    && unit(hash3(NETHER_SEED ^ 0x21, x, y, z)) < f64::from(5 - y) / 5.0
                {
                    blocks::BEDROCK
                } else if y >= 123
                    && unit(hash3(NETHER_SEED ^ 0x22, x, y, z)) < f64::from(y - 122) / 5.0
                {
                    blocks::BEDROCK
                } else if is_solid_nether_terrain(x, y, z) {
                    blocks::NETHERRACK
                } else if y <= LAVA_SEA_Y {
                    blocks::LAVA
                } else {
                    blocks::AIR
                };
                data[index(lx, y, lz)] = state as u16;
            }
        }
    }

    // 2. Soul sand and gravel patches along lava shores and exposed shelves.
    for lz in 0..16 {
        for lx in 0..16 {
            let (x, z) = (base_x + lx as i32, base_z + lz as i32);
            let (fx, fz) = (f64::from(x), f64::from(z));
            let soul_patch = terrain::noise2(NETHER_SEED ^ 0x31, fx / 26.0, fz / 26.0) > 0.36;
            let gravel_patch = !soul_patch
                && terrain::noise2(NETHER_SEED ^ 0x32, fx / 24.0, fz / 24.0) > 0.42;
            if !soul_patch && !gravel_patch {
                continue;
            }
            for y in 26..=42 {
                let here = u32::from(data[index(lx, y, lz)]);
                if here != blocks::NETHERRACK {
                    continue;
                }
                let above = u32::from(data[index(lx, y + 1, lz)]);
                let near_open = above == blocks::AIR
                    || above == blocks::LAVA
                    || (y + 2 < LOGICAL_HEIGHT
                        && matches!(
                            u32::from(data[index(lx, y + 2, lz)]),
                            blocks::AIR | blocks::LAVA
                        ));
                if !near_open {
                    continue;
                }
                if soul_patch {
                    data[index(lx, y, lz)] = blocks::SOUL_SAND as u16;
                } else if gravel_patch {
                    // Only place gravel on top of solid support so it does not immediately fall.
                    let below = u32::from(data[index(lx, y - 1, lz)]);
                    if blocks::is_solid(below) {
                        data[index(lx, y, lz)] = blocks::GRAVEL as u16;
                    }
                }
            }
        }
    }

    // 3. Nether quartz ore veins inside netherrack.
    place_quartz_ore(&mut data, chunk_x, chunk_z);

    // 4. Glowstone clusters hanging from the ceiling.
    place_glowstone(&mut data, chunk_x, chunk_z);

    // 5. Nether fortress pieces (deterministic per region, clipped per chunk).
    crate::nether_fortress::apply_to_chunk(&mut data, chunk_x, chunk_z);

    data
}

fn place_quartz_ore(data: &mut ChunkBlocks, chunk_x: i32, chunk_z: i32) {
    let mut rng = Rng(hash3(NETHER_SEED ^ 0x41, chunk_x, 0, chunk_z));
    for _ in 0..16 {
        let mut x = rng.range(0, 15);
        let mut y = rng.range(10, 117);
        let mut z = rng.range(0, 15);
        let vein_size = rng.range(6, 12);
        for _ in 0..vein_size {
            if (0..16).contains(&x) && (0..16).contains(&z) && (5..123).contains(&y) {
                let slot = &mut data[index(x as usize, y, z as usize)];
                if u32::from(*slot) == blocks::NETHERRACK {
                    *slot = blocks::NETHER_QUARTZ_ORE as u16;
                }
            }
            x += rng.range(-1, 1);
            y += rng.range(-1, 1);
            z += rng.range(-1, 1);
        }
    }
}

fn place_glowstone(data: &mut ChunkBlocks, chunk_x: i32, chunk_z: i32) {
    let mut rng = Rng(hash3(NETHER_SEED ^ 0x51, chunk_x, 0, chunk_z));
    for _ in 0..10 {
        let sx = rng.range(2, 13);
        let sz = rng.range(2, 13);
        // Find a ceiling underside: netherrack directly above air.
        let mut anchor_y = None;
        for y in (45..=121).rev() {
            if u32::from(data[index(sx as usize, y, sz as usize)]) == blocks::NETHERRACK
                && u32::from(data[index(sx as usize, y - 1, sz as usize)]) == blocks::AIR
            {
                anchor_y = Some(y - 1);
                break;
            }
        }
        let Some(ay) = anchor_y else {
            continue;
        };
        data[index(sx as usize, ay, sz as usize)] = blocks::GLOWSTONE as u16;
        let mut placed = vec![(sx, ay, sz)];
        let steps = rng.range(12, 26);
        for _ in 0..steps {
            let (px, py, pz) = placed[rng.below(placed.len() as u64) as usize];
            let (dx, dy, dz) = match rng.below(6) {
                0 => (1, 0, 0),
                1 => (-1, 0, 0),
                2 => (0, 0, 1),
                3 => (0, 0, -1),
                _ => (0, -1, 0), // bias downward into stalactite shape
            };
            let (nx, ny, nz) = (px + dx, py + dy, pz + dz);
            if !(1..15).contains(&nx)
                || !(1..15).contains(&nz)
                || !(34..ay).contains(&ny)
            {
                continue;
            }
            let slot = &mut data[index(nx as usize, ny, nz as usize)];
            if u32::from(*slot) == blocks::AIR {
                *slot = blocks::GLOWSTONE as u16;
                placed.push((nx, ny, nz));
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
        assert_eq!(lava_above_31, 0, "lava sea should not exceed y 31");
        assert!(*counts.get(&blocks::SOUL_SAND).unwrap_or(&0) > 0, "expected soul sand patches");
        assert!(*counts.get(&blocks::GRAVEL).unwrap_or(&0) > 0, "expected gravel patches");
        assert!(*counts.get(&blocks::GLOWSTONE).unwrap_or(&0) > 0, "expected glowstone on ceiling");
        assert!(*counts.get(&blocks::NETHER_QUARTZ_ORE).unwrap_or(&0) > 0, "expected quartz ore");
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
