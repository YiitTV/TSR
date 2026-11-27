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
        writer.put_varint(1);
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

pub fn encode_chunk_packet(x: i32, z: i32, chunk_data: &[u8]) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_i32(x);
    writer.put_i32(z);
    writer.put_varint(1);
    writer.put_varint(4);
    let heightmap = flat_heightmap(65);
    writer.put_varint(heightmap.len() as i32);
    for value in heightmap {
        writer.put_i64(value as i64);
    }
    writer
        .put_byte_array(chunk_data)
        .expect("chunk data fits protocol limits");
    writer.put_varint(0);
    writer.put_varint(1);
    writer.put_i64((1_i64 << (OVERWORLD_SECTIONS + 2)) - 1);
    writer.put_varint(0);
    writer.put_varint(0);
    writer.put_varint(1);
    writer.put_i64((1_i64 << (OVERWORLD_SECTIONS + 2)) - 1);
    writer.put_varint((OVERWORLD_SECTIONS + 2) as i32);
    for _ in 0..OVERWORLD_SECTIONS + 2 {
        writer.put_varint(2048);
        for _ in 0..2048 {
            writer.put_u8(0xff);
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

fn flat_heightmap(height: u64) -> Vec<u64> {
    let mut result = Vec::with_capacity(37);
    let mut long = 0_u64;
    let mut offset = 0_usize;
    for index in 0..256 {
        long |= height << (offset * 9);
        offset += 1;
        if offset == 7 || index == 255 {
            result.push(long);
            long = 0;
            offset = 0;
        }
    }
    result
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
        assert_eq!(bytes, [0x10, 0x00, 0, 1, 0, 1]);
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
}
