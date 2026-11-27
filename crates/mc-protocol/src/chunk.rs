use crate::codec::PacketWriter;

pub const SECTION_VOLUME: usize = 4096;
pub const OVERWORLD_SECTIONS: usize = 24;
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

    fn write(&self, writer: &mut PacketWriter) {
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
        writer.put_u8(0);
        writer.put_varint(crate::registries::PLAINS_BIOME_ID);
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
    let mut writer = PacketWriter::new();
    for section in sections {
        section.write(&mut writer);
    }
    writer.into_inner()
}

pub const LIGHT_SECTIONS: usize = OVERWORLD_SECTIONS + 2;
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
}
