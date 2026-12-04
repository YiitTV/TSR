use crate::codec::PacketWriter;

pub const SECTION_VOLUME: usize = 4096;
pub const OVERWORLD_SECTIONS: usize = 24;
pub const NETHER_SECTIONS: usize = 16;
pub const GLOBAL_PALETTE_BITS: u8 = 15;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChunkSection {
    blocks: [u32; SECTION_VOLUME],
}

impl ChunkSection {
    pub fn single(state: u32) -> Self {
        Self {
            blocks: [state; SECTION_VOLUME],
        }
    }

    pub fn from_blocks(blocks: [u32; SECTION_VOLUME]) -> Self {
        Self { blocks }
    }

    fn write_with_biome(&self, writer: &mut PacketWriter, biome_id: i32) {
        self.write_blocks(writer);
        writer.put_u8(0);
        writer.put_varint(biome_id);
    }

    fn write_blocks(&self, writer: &mut PacketWriter) {
        let solid_count = self.blocks.iter().filter(|&&state| state != 0).count();
        writer.put_i16(solid_count as i16);
        let mut palette = Vec::new();
        for &state in &self.blocks {
            if !palette.contains(&state) {
                palette.push(state);
            }
            if palette.len() > 256 {
                break;
            }
        }
        if palette.len() == 1 {
            writer.put_u8(0);
            writer.put_varint(palette[0] as i32);
        } else {
            let palette_bits = bits_needed(palette.len() - 1).max(4);
            if palette_bits <= 8 {
                writer.put_u8(palette_bits);
                writer.put_varint(palette.len() as i32);
                for state in &palette {
                    writer.put_varint(*state as i32);
                }
                write_indirect(writer, &self.blocks, &palette, palette_bits);
            } else {
                writer.put_u8(GLOBAL_PALETTE_BITS);
                write_direct(writer, &self.blocks, GLOBAL_PALETTE_BITS);
            }
        }
    }

    pub fn block(&self, x: usize, y: usize, z: usize) -> u32 {
        self.blocks[(y << 8) | (z << 4) | x]
    }

    pub fn set_block(&mut self, x: usize, y: usize, z: usize, state: u32) {
        self.blocks[(y << 8) | (z << 4) | x] = state;
    }
}

impl Default for ChunkSection {
    fn default() -> Self {
        Self::single(0)
    }
}

pub fn encode_chunk_data(sections: &[ChunkSection]) -> Vec<u8> {
    encode_chunk_data_with_biome(sections, crate::registries::PLAINS_BIOME_ID)
}

pub fn encode_chunk_data_with_biome(sections: &[ChunkSection], biome_id: i32) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    for section in sections {
        section.write_with_biome(&mut writer, biome_id);
    }
    writer.into_inner()
}

/// Like [`encode_chunk_data_with_biome`] but with one biome per 4x4 column
/// (`columns[z * 4 + x]`, registry ids), repeated through every section.
pub fn encode_chunk_data_with_biome_columns(sections: &[ChunkSection], columns: &[u8; 16]) -> Vec<u8> {
    let mut cells = [0_u8; 64];
    for (index, cell) in cells.iter_mut().enumerate() {
        *cell = columns[index & 15];
    }
    let mut writer = PacketWriter::new();
    for section in sections {
        section.write_blocks(&mut writer);
        write_biome_container(&mut writer, &cells);
    }
    writer.into_inner()
}

/// Like [`encode_chunk_data_with_biome_columns`] but with a full 4x4x4 biome grid for the whole
/// column of sections: `cells[(qy * 4 + qz) * 4 + qx]` with `qy` counted from the world bottom
/// (4 cells per section, so `cells.len() == sections.len() * 64`).
pub fn encode_chunk_data_with_biome_cells(sections: &[ChunkSection], cells: &[u8]) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    for (index, section) in sections.iter().enumerate() {
        section.write_blocks(&mut writer);
        let mut section_cells = [0_u8; 64];
        let start = index * 64;
        if cells.len() >= start + 64 {
            section_cells.copy_from_slice(&cells[start..start + 64]);
        } else {
            section_cells.fill(crate::registries::PLAINS_BIOME_ID as u8);
        }
        write_biome_container(&mut writer, &section_cells);
    }
    writer.into_inner()
}

/// Number of entries of the synced biome registry.
fn biome_registry_len() -> usize {
    crate::registries::SYNCED_REGISTRIES
        .iter()
        .find(|(id, _)| *id == "minecraft:worldgen/biome")
        .map_or(64, |(_, entries)| entries.len())
}

/// Writes a 4x4x4 biome paletted container (`cells[(y << 4) | (z << 2) | x]`):
/// a single value uses 0 bits, 2..=8 distinct values an indirect palette of
/// 1..=3 bits, more the direct (registry-sized) encoding.
pub fn write_biome_container(writer: &mut PacketWriter, cells: &[u8; 64]) {
    let mut palette: Vec<u8> = Vec::new();
    for &cell in cells {
        if !palette.contains(&cell) {
            palette.push(cell);
        }
    }
    if palette.len() == 1 {
        writer.put_u8(0);
        writer.put_varint(i32::from(palette[0]));
        return;
    }
    let bits = bits_needed(palette.len() - 1).max(1);
    if bits <= 3 {
        writer.put_u8(bits);
        writer.put_varint(palette.len() as i32);
        for &entry in &palette {
            writer.put_varint(i32::from(entry));
        }
        write_small_packed(
            writer,
            cells.iter().map(|cell| palette.iter().position(|p| p == cell).unwrap() as u64),
            bits,
        );
    } else {
        let direct = bits_needed(biome_registry_len() - 1);
        writer.put_u8(direct);
        write_small_packed(writer, cells.iter().map(|&cell| u64::from(cell)), direct);
    }
}

fn write_small_packed(writer: &mut PacketWriter, values: impl Iterator<Item = u64>, bits: u8) {
    let per_long = 64 / usize::from(bits);
    let (mut long, mut offset) = (0_u64, 0_usize);
    let mut pending = false;
    for value in values {
        long |= value << (offset * usize::from(bits));
        offset += 1;
        pending = true;
        if offset == per_long {
            writer.put_i64(long as i64);
            long = 0;
            offset = 0;
            pending = false;
        }
    }
    if pending {
        writer.put_i64(long as i64);
    }
}

pub const LIGHT_SECTIONS: usize = OVERWORLD_SECTIONS + 2;
pub const NETHER_LIGHT_SECTIONS: usize = NETHER_SECTIONS + 2;
pub const LIGHT_ARRAY_BYTES: usize = 2048;
const WORLD_MIN_Y: i32 = -64;

/// Per-column heights (index `z * 16 + x`), measured from the world bottom:
/// `highest non-air y + 1 - (-64)`, or 0 for an empty column.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Heightmaps {
    pub world_surface: [u16; 256],
    pub motion_blocking: [u16; 256],
}

impl Heightmaps {
    pub fn flat(top_block_y: i32) -> Self {
        let height = (top_block_y + 1 - WORLD_MIN_Y).max(0) as u16;
        Self {
            world_surface: [height; 256],
            motion_blocking: [height; 256],
        }
    }
}

/// Fully lit sky light for every light section (used by flat test chunks).
pub fn full_sky_light() -> Vec<Vec<u8>> {
    vec![vec![0xff; LIGHT_ARRAY_BYTES]; LIGHT_SECTIONS]
}

pub fn encode_chunk_packet(x: i32, z: i32, chunk_data: &[u8]) -> Vec<u8> {
    encode_chunk_packet_with_light(x, z, chunk_data, &Heightmaps::flat(64), &full_sky_light())
}

/// `sky_light` holds `LIGHT_SECTIONS` nibble arrays (index 0 is the section
/// below the world, the last one the section above it), x fastest, then z, then y.
pub fn encode_chunk_packet_with_light(
    x: i32,
    z: i32,
    chunk_data: &[u8],
    heightmaps: &Heightmaps,
    sky_light: &[Vec<u8>],
) -> Vec<u8> {
    assert_eq!(sky_light.len(), LIGHT_SECTIONS, "one sky light array per light section");
    let mut writer = PacketWriter::new();
    writer.put_i32(x);
    writer.put_i32(z);
    writer.put_varint(2);
    for (kind, map) in [(1, &heightmaps.world_surface), (4, &heightmaps.motion_blocking)] {
        writer.put_varint(kind);
        let packed = pack_heightmap(map);
        writer.put_varint(packed.len() as i32);
        for value in packed {
            writer.put_i64(value as i64);
        }
    }
    writer
        .put_byte_array(chunk_data)
        .expect("chunk data fits protocol limits");
    writer.put_varint(0);
    let full_mask = (1_i64 << LIGHT_SECTIONS) - 1;
    // Sections with any light carry an array; all-dark ones are listed in the
    // empty mask instead of sending 2 KiB of zeros.
    let (mut sky_mask, mut empty_sky_mask) = (0_i64, 0_i64);
    for (section, array) in sky_light.iter().enumerate() {
        assert_eq!(array.len(), LIGHT_ARRAY_BYTES);
        if array.iter().any(|&byte| byte != 0) {
            sky_mask |= 1 << section;
        } else {
            empty_sky_mask |= 1 << section;
        }
    }
    writer.put_varint(1);
    writer.put_i64(sky_mask);
    // Block light mask (none), empty sky mask, empty block light mask (all).
    writer.put_varint(0);
    writer.put_varint(1);
    writer.put_i64(empty_sky_mask);
    writer.put_varint(1);
    writer.put_i64(full_mask);
    writer.put_varint(sky_mask.count_ones() as i32);
    for (section, array) in sky_light.iter().enumerate() {
        if sky_mask & (1 << section) != 0 {
            writer.put_varint(LIGHT_ARRAY_BYTES as i32);
            for &byte in array {
                writer.put_u8(byte);
            }
        }
    }
    writer.put_varint(0);
    writer.into_inner()
}

/// Encodes a chunk packet for any dimension with `light_sections` (`section_count + 2`).
/// `sky_light` and `block_light` are either empty (all sections marked empty) or have length `light_sections`.
pub fn encode_chunk_packet_full(
    x: i32,
    z: i32,
    chunk_data: &[u8],
    heightmaps: &Heightmaps,
    sky_light: &[Vec<u8>],
    block_light: &[Vec<u8>],
    light_sections: usize,
) -> Vec<u8> {
    encode_chunk_packet_full_with_block_entities(
        x,
        z,
        chunk_data,
        heightmaps,
        sky_light,
        block_light,
        light_sections,
        &[],
    )
}

/// [`encode_chunk_packet_full`] plus the chunk's block entity list.
#[allow(clippy::too_many_arguments)]
pub fn encode_chunk_packet_full_with_block_entities(
    x: i32,
    z: i32,
    chunk_data: &[u8],
    heightmaps: &Heightmaps,
    sky_light: &[Vec<u8>],
    block_light: &[Vec<u8>],
    light_sections: usize,
    block_entities: &[crate::block_entities::ChunkBlockEntity],
) -> Vec<u8> {
    assert!(
        sky_light.is_empty() || sky_light.len() == light_sections,
        "sky_light must be empty or have light_sections entries"
    );
    assert!(
        block_light.is_empty() || block_light.len() == light_sections,
        "block_light must be empty or have light_sections entries"
    );
    let mut writer = PacketWriter::new();
    writer.put_i32(x);
    writer.put_i32(z);
    writer.put_varint(2);
    for (kind, map) in [(1, &heightmaps.world_surface), (4, &heightmaps.motion_blocking)] {
        writer.put_varint(kind);
        let packed = pack_heightmap(map);
        writer.put_varint(packed.len() as i32);
        for value in packed {
            writer.put_i64(value as i64);
        }
    }
    writer
        .put_byte_array(chunk_data)
        .expect("chunk data fits protocol limits");
    writer.put_varint(block_entities.len() as i32);
    for entity in block_entities {
        entity.write(&mut writer);
    }

    let full_mask = (1_i64 << light_sections) - 1;
    let classify = |arrays: &[Vec<u8>]| -> (i64, i64) {
        if arrays.is_empty() {
            return (0, full_mask);
        }
        let (mut non_empty, mut empty) = (0_i64, 0_i64);
        for (section, array) in arrays.iter().enumerate() {
            assert_eq!(array.len(), LIGHT_ARRAY_BYTES);
            if array.iter().any(|&byte| byte != 0) {
                non_empty |= 1 << section;
            } else {
                empty |= 1 << section;
            }
        }
        (non_empty, empty)
    };
    let (sky_mask, empty_sky_mask) = classify(sky_light);
    let (block_mask, empty_block_mask) = classify(block_light);

    let write_mask = |writer: &mut PacketWriter, mask: i64| {
        if mask == 0 {
            writer.put_varint(0);
        } else {
            writer.put_varint(1);
            writer.put_i64(mask);
        }
    };
    write_mask(&mut writer, sky_mask);
    write_mask(&mut writer, block_mask);
    write_mask(&mut writer, empty_sky_mask);
    write_mask(&mut writer, empty_block_mask);

    writer.put_varint(sky_mask.count_ones() as i32);
    for (section, array) in sky_light.iter().enumerate() {
        if sky_mask & (1 << section) != 0 {
            writer.put_varint(LIGHT_ARRAY_BYTES as i32);
            writer.put_bytes(array);
        }
    }
    writer.put_varint(block_mask.count_ones() as i32);
    for (section, array) in block_light.iter().enumerate() {
        if block_mask & (1 << section) != 0 {
            writer.put_varint(LIGHT_ARRAY_BYTES as i32);
            writer.put_bytes(array);
        }
    }
    writer.into_inner()
}

/// Encodes an Update Light (`0x2f`, protocol 774) packet for `(chunk_x, chunk_z)`.
///
/// Each slice has length `light_sections` (`section_count + 2`):
/// - `None` leaves that light section untouched on the client (0 in both masks).
/// - `Some(array)` with any non-zero byte sets the section bit in the data mask and sends the 2048-byte array.
/// - `Some(array)` with all zeros sets the section bit in the empty mask and omits the array.
pub fn encode_update_light(
    chunk_x: i32,
    chunk_z: i32,
    sky_light: &[Option<&[u8]>],
    block_light: &[Option<&[u8]>],
) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_varint(chunk_x);
    writer.put_varint(chunk_z);

    let classify = |sections: &[Option<&[u8]>]| -> (i64, i64) {
        let (mut non_empty, mut empty) = (0_i64, 0_i64);
        for (idx, entry) in sections.iter().enumerate() {
            if let Some(array) = entry {
                assert_eq!(array.len(), LIGHT_ARRAY_BYTES);
                if array.iter().any(|&b| b != 0) {
                    non_empty |= 1_i64 << idx;
                } else {
                    empty |= 1_i64 << idx;
                }
            }
        }
        (non_empty, empty)
    };

    let (sky_mask, empty_sky_mask) = classify(sky_light);
    let (block_mask, empty_block_mask) = classify(block_light);

    let write_mask = |writer: &mut PacketWriter, mask: i64| {
        if mask == 0 {
            writer.put_varint(0);
        } else {
            writer.put_varint(1);
            writer.put_i64(mask);
        }
    };
    write_mask(&mut writer, sky_mask);
    write_mask(&mut writer, block_mask);
    write_mask(&mut writer, empty_sky_mask);
    write_mask(&mut writer, empty_block_mask);

    writer.put_varint(sky_mask.count_ones() as i32);
    for (idx, entry) in sky_light.iter().enumerate() {
        if sky_mask & (1_i64 << idx) != 0 {
            let array = entry.expect("bit set only for Some");
            writer.put_varint(LIGHT_ARRAY_BYTES as i32);
            writer.put_bytes(array);
        }
    }
    writer.put_varint(block_mask.count_ones() as i32);
    for (idx, entry) in block_light.iter().enumerate() {
        if block_mask & (1_i64 << idx) != 0 {
            let array = entry.expect("bit set only for Some");
            writer.put_varint(LIGHT_ARRAY_BYTES as i32);
            writer.put_bytes(array);
        }
    }
    writer.into_inner()
}

fn write_indirect(
    writer: &mut PacketWriter,
    blocks: &[u32; SECTION_VOLUME],
    palette: &[u32],
    bits: u8,
) {
    write_packed(
        writer,
        blocks.iter().map(|state| {
            palette
                .iter()
                .position(|candidate| candidate == state)
                .expect("every block is present in palette") as u64
        }),
        bits,
    );
}

fn write_direct(writer: &mut PacketWriter, blocks: &[u32; SECTION_VOLUME], bits: u8) {
    write_packed(writer, blocks.iter().map(|state| u64::from(*state)), bits);
}

fn write_packed(writer: &mut PacketWriter, values: impl Iterator<Item = u64>, bits: u8) {
    let values_per_long = 64 / usize::from(bits);
    let mut long = 0_u64;
    let mut offset = 0_usize;
    for (index, value) in values.enumerate() {
        long |= value << (offset * usize::from(bits));
        offset += 1;
        if offset == values_per_long || index == SECTION_VOLUME - 1 {
            writer.put_i64(long as i64);
            long = 0;
            offset = 0;
        }
    }
}

fn pack_heightmap(heights: &[u16; 256]) -> Vec<u64> {
    let mut result = Vec::with_capacity(37);
    let mut long = 0_u64;
    let mut offset = 0_usize;
    for (index, &height) in heights.iter().enumerate() {
        long |= u64::from(height) << (offset * 9);
        offset += 1;
        if offset == 7 || index == 255 {
            result.push(long);
            long = 0;
            offset = 0;
        }
    }
    result
}

#[cfg(test)]
fn flat_heightmap(height: u64) -> Vec<u64> {
    pack_heightmap(&[height as u16; 256])
}

fn bits_needed(maximum: usize) -> u8 {
    (usize::BITS - maximum.leading_zeros()) as u8
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::PacketReader;

    #[test]
    fn single_value_sections_use_the_modern_compact_encoding() {
        let bytes = encode_chunk_data(&[ChunkSection::single(1)]);
        assert_eq!(
            bytes,
            [0x10, 0x00, 0, 1, 0, crate::registries::PLAINS_BIOME_ID as u8]
        );
    }

    #[test]
    fn mixed_sections_round_trip_through_an_independent_layout_reader() {
        let mut blocks = [0; SECTION_VOLUME];
        blocks[0] = 9;
        blocks[1] = 10;
        let section = ChunkSection::from_blocks(blocks);
        let bytes = encode_chunk_data(std::slice::from_ref(&section));
        let mut reader = PacketReader::new(&bytes);
        assert_eq!(reader.read_i16().unwrap(), 2);
        assert_eq!(reader.read_u8().unwrap(), 4);
        assert_eq!(reader.read_varint().unwrap(), 3);
        assert_eq!(reader.read_varint().unwrap(), 9);
        assert_eq!(reader.read_varint().unwrap(), 10);
        assert_eq!(reader.read_varint().unwrap(), 0);
        let first = reader.read_i64().unwrap() as u64;
        assert_eq!(first & 0xf, 0);
        assert_eq!((first >> 4) & 0xf, 1);
        assert_eq!(section.block(0, 0, 0), 9);
        assert_eq!(section.block(1, 0, 0), 10);
    }

    #[test]
    fn heightmap_uses_nine_bit_values_without_crossing_longs() {
        let map = flat_heightmap(65);
        assert_eq!(map.len(), 37);
        assert_eq!(map[0] & 0x1ff, 65);
        assert_eq!((map[0] >> 54) & 0x1ff, 65);
        assert_eq!(map[36] & 0x1ff, 65);
    }

    fn read_section(reader: &mut PacketReader<'_>) -> (u8, Vec<u32>, Vec<u64>) {
        let _count = reader.read_i16().unwrap();
        let bits = reader.read_u8().unwrap();
        let mut palette = Vec::new();
        if bits == 0 {
            palette.push(reader.read_varint().unwrap() as u32);
        } else if bits <= 8 {
            for _ in 0..reader.read_varint().unwrap() {
                palette.push(reader.read_varint().unwrap() as u32);
            }
        }
        let mut longs = Vec::new();
        if bits != 0 {
            let per_long = 64 / usize::from(bits);
            for _ in 0..SECTION_VOLUME.div_ceil(per_long) {
                longs.push(reader.read_i64().unwrap() as u64);
            }
        }
        // biomes: single value palette
        assert_eq!(reader.read_u8().unwrap(), 0);
        reader.read_varint().unwrap();
        (bits, palette, longs)
    }

    fn unpack(bits: u8, palette: &[u32], longs: &[u64], index: usize) -> u32 {
        let per_long = 64 / usize::from(bits);
        let value = (longs[index / per_long] >> ((index % per_long) * usize::from(bits)))
            & ((1 << bits) - 1);
        if palette.is_empty() {
            value as u32
        } else {
            palette[value as usize]
        }
    }

    #[test]
    fn larger_palettes_pick_the_right_bits_per_entry() {
        for (distinct, expected_bits) in [(2, 4), (16, 4), (17, 5), (40, 6), (200, 8), (256, 8)] {
            let mut blocks = [0; SECTION_VOLUME];
            for (index, block) in blocks.iter_mut().enumerate() {
                *block = (index % distinct) as u32 * 7 + 1;
            }
            let section = ChunkSection::from_blocks(blocks);
            let bytes = encode_chunk_data(std::slice::from_ref(&section));
            let mut reader = PacketReader::new(&bytes);
            let (bits, palette, longs) = read_section(&mut reader);
            assert_eq!(bits, expected_bits, "{distinct} states");
            assert_eq!(palette.len(), distinct);
            for index in [0, 1, 77, 4095] {
                assert_eq!(unpack(bits, &palette, &longs, index), blocks[index]);
            }
        }
    }

    #[test]
    fn huge_palettes_fall_back_to_the_direct_global_palette() {
        let mut blocks = [0; SECTION_VOLUME];
        for (index, block) in blocks.iter_mut().enumerate() {
            *block = (index % 300) as u32 * 90 + 1;
        }
        let section = ChunkSection::from_blocks(blocks);
        let bytes = encode_chunk_data(std::slice::from_ref(&section));
        let mut reader = PacketReader::new(&bytes);
        let (bits, palette, longs) = read_section(&mut reader);
        assert_eq!(bits, GLOBAL_PALETTE_BITS);
        assert!(palette.is_empty());
        for index in [0, 1, 299, 300, 4095] {
            assert_eq!(unpack(bits, &palette, &longs, index), blocks[index]);
        }
    }

    #[test]
    fn full_packet_has_one_sky_light_array_per_section() {
        let data = encode_chunk_data(&vec![ChunkSection::single(0); OVERWORLD_SECTIONS]);
        let packet = encode_chunk_packet_with_light(
            3,
            -4,
            &data,
            &Heightmaps::flat(70),
            &full_sky_light(),
        );
        assert!(packet.len() > LIGHT_SECTIONS * LIGHT_ARRAY_BYTES);
        assert_eq!(&packet[..4], &3_i32.to_be_bytes());
    }

    #[test]
    fn nether_chunk_packet_encodes_biome_no_sky_light_and_block_light() {
        let sections = vec![ChunkSection::single(6796); NETHER_SECTIONS];
        let data = encode_chunk_data_with_biome(&sections, crate::registries::NETHER_WASTES_BIOME_ID);
        // Verify biome id in first section
        let mut sreader = PacketReader::new(&data);
        assert_eq!(sreader.read_i16().unwrap(), 4096);
        assert_eq!(sreader.read_u8().unwrap(), 0);
        assert_eq!(sreader.read_varint().unwrap(), 6796);
        assert_eq!(sreader.read_u8().unwrap(), 0);
        assert_eq!(sreader.read_varint().unwrap(), crate::registries::NETHER_WASTES_BIOME_ID);

        let mut block_light = vec![vec![0_u8; LIGHT_ARRAY_BYTES]; NETHER_LIGHT_SECTIONS];
        block_light[2][0] = 0xff;
        let packet = encode_chunk_packet_full(
            -2,
            5,
            &data,
            &Heightmaps {
                world_surface: [128; 256],
                motion_blocking: [128; 256],
            },
            &[],
            &block_light,
            NETHER_LIGHT_SECTIONS,
        );
        let mut reader = PacketReader::new(&packet);
        assert_eq!(reader.read_i32().unwrap(), -2);
        assert_eq!(reader.read_i32().unwrap(), 5);
        assert_eq!(reader.read_varint().unwrap(), 2);
        for expected_kind in [1, 4] {
            assert_eq!(reader.read_varint().unwrap(), expected_kind);
            assert_eq!(reader.read_varint().unwrap(), 37);
            for _ in 0..37 {
                reader.read_i64().unwrap();
            }
        }
        let chunk_bytes = reader.read_byte_array(1_048_576).unwrap();
        assert_eq!(chunk_bytes, data);
        assert_eq!(reader.read_varint().unwrap(), 0); // block entities
        // skyLightMask = empty (0 longs)
        assert_eq!(reader.read_varint().unwrap(), 0);
        // blockLightMask = 1 long with bit 2 set
        assert_eq!(reader.read_varint().unwrap(), 1);
        assert_eq!(reader.read_i64().unwrap(), 1 << 2);
        // emptySkyLightMask = 1 long with all 18 bits set
        assert_eq!(reader.read_varint().unwrap(), 1);
        assert_eq!(reader.read_i64().unwrap(), (1 << NETHER_LIGHT_SECTIONS) - 1);
        // emptyBlockLightMask = 1 long with all bits except bit 2 set
        assert_eq!(reader.read_varint().unwrap(), 1);
        assert_eq!(
            reader.read_i64().unwrap(),
            ((1 << NETHER_LIGHT_SECTIONS) - 1) ^ (1 << 2)
        );
        // 0 sky light arrays, 1 block light array
        assert_eq!(reader.read_varint().unwrap(), 0);
        assert_eq!(reader.read_varint().unwrap(), 1);
        let bl = reader.read_byte_array(LIGHT_ARRAY_BYTES).unwrap();
        assert_eq!(bl.len(), LIGHT_ARRAY_BYTES);
        assert_eq!(bl[0], 0xff);
        reader.finish().unwrap();
    }

    #[test]
    fn update_light_encodes_varint_coords_and_sparse_section_masks() {
        let bright = [0xee_u8; LIGHT_ARRAY_BYTES];
        let dark = [0x00_u8; LIGHT_ARRAY_BYTES];
        let mut sky: Vec<Option<&[u8]>> = vec![None; LIGHT_SECTIONS];
        let mut block: Vec<Option<&[u8]>> = vec![None; LIGHT_SECTIONS];
        sky[5] = Some(&bright);
        sky[6] = Some(&dark);
        block[9] = Some(&bright);

        let payload = encode_update_light(-3, 7, &sky, &block);
        let mut reader = PacketReader::new(&payload);
        assert_eq!(reader.read_varint().unwrap(), -3);
        assert_eq!(reader.read_varint().unwrap(), 7);
        // skyLightMask = bit 5
        assert_eq!(reader.read_varint().unwrap(), 1);
        assert_eq!(reader.read_i64().unwrap(), 1 << 5);
        // blockLightMask = bit 9
        assert_eq!(reader.read_varint().unwrap(), 1);
        assert_eq!(reader.read_i64().unwrap(), 1 << 9);
        // emptySkyLightMask = bit 6
        assert_eq!(reader.read_varint().unwrap(), 1);
        assert_eq!(reader.read_i64().unwrap(), 1 << 6);
        // emptyBlockLightMask = 0 longs
        assert_eq!(reader.read_varint().unwrap(), 0);
        // 1 sky light array
        assert_eq!(reader.read_varint().unwrap(), 1);
        assert_eq!(reader.read_byte_array(LIGHT_ARRAY_BYTES).unwrap(), bright);
        // 1 block light array
        assert_eq!(reader.read_varint().unwrap(), 1);
        assert_eq!(reader.read_byte_array(LIGHT_ARRAY_BYTES).unwrap(), bright);
        reader.finish().unwrap();
    }
}

#[cfg(test)]
mod biome_tests {
    use super::*;

    fn container(cells: &[u8; 64]) -> Vec<u8> {
        let mut writer = PacketWriter::new();
        write_biome_container(&mut writer, cells);
        writer.into_inner()
    }

    #[test]
    fn single_biome_uses_zero_bits() {
        assert_eq!(container(&[40; 64]), [0, 40]);
    }

    #[test]
    fn two_biomes_use_a_one_bit_indirect_palette() {
        let mut cells = [40_u8; 64];
        cells[1] = 7;
        cells[63] = 7;
        let bytes = container(&cells);
        assert_eq!(&bytes[..4], [1, 2, 40, 7]);
        // 64 one-bit entries fit exactly one long: bits 1 and 63 set.
        assert_eq!(bytes.len(), 4 + 8);
        let long = u64::from_be_bytes(bytes[4..12].try_into().unwrap());
        assert_eq!(long, (1 << 1) | (1 << 63));
    }

    #[test]
    fn five_to_eight_biomes_use_three_bits_and_nine_use_direct() {
        let mut cells = [0_u8; 64];
        for (i, cell) in cells.iter_mut().enumerate() {
            *cell = (i % 5) as u8 + 10;
        }
        let bytes = container(&cells);
        assert_eq!(bytes[0], 3);
        assert_eq!(bytes[1], 5);
        // 3 bits -> 21 entries per long -> 4 longs.
        assert_eq!(bytes.len(), 2 + 5 + 4 * 8);
        for (i, cell) in cells.iter_mut().enumerate() {
            *cell = (i % 9) as u8 + 10;
        }
        let bytes = container(&cells);
        assert_eq!(bytes[0], 7, "registry has 65 entries -> 7 direct bits");
        // 7 bits -> 9 entries per long -> 8 longs, no palette.
        assert_eq!(bytes.len(), 1 + 8 * 8);
        let first = u64::from_be_bytes(bytes[1..9].try_into().unwrap());
        assert_eq!(first & 0x7f, 10);
        assert_eq!((first >> 7) & 0x7f, 11);
    }

    #[test]
    fn column_biomes_are_repeated_through_the_section_height() {
        let mut columns = [40_u8; 16];
        columns[5] = 1;
        let data = encode_chunk_data_with_biome_columns(&[ChunkSection::single(1)], &columns);
        // 2 (count) + 1 (bits) + 1 (value) blocks, then a 1-bit biome palette.
        assert_eq!(&data[4..8], [1, 2, 40, 1]);
        let long = u64::from_be_bytes(data[8..16].try_into().unwrap());
        // cell index z*4+x == 5 in each of the four y layers.
        assert_eq!(long, (1 << 5) | (1 << 21) | (1 << 37) | (1 << 53));
    }

    #[test]
    fn chunk_packet_encodes_the_block_entity_list() {
        use crate::block_entities::{ChunkBlockEntity, TYPE_CHEST, default_nbt};
        let data = encode_chunk_data(&[ChunkSection::single(0)]);
        let hm = Heightmaps::flat(0);
        let plain = encode_chunk_packet_full(0, 0, &data, &hm, &[], &[], 3);
        let entity = ChunkBlockEntity { x: 1, y: 70, z: 2, type_id: TYPE_CHEST, nbt: default_nbt(TYPE_CHEST, "") };
        let with = encode_chunk_packet_full_with_block_entities(0, 0, &data, &hm, &[], &[], 3, &[entity]);
        // Entry: packed xz, y short, type varint, empty compound; count 0 -> 1.
        let entry = [0x12, 0x00, 0x46, 1, 10, 0];
        assert_eq!(with.len(), plain.len() + entry.len());
        let at = with.windows(entry.len()).position(|w| w == entry).expect("entry present");
        assert_eq!(with[at - 1], 1, "block entity count precedes the entry");
    }
}

