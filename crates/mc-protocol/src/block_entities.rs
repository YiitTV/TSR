//! Block entity support: which block states have a block entity, their
//! `minecraft:block_entity_type` network ids, and the minimal NBT payloads
//! sent in Level Chunk (`0x2c`) and Block Entity Data (`0x06`) packets.

use std::sync::OnceLock;

use crate::codec::PacketWriter;

mod data {
    include!("block_entity_data.rs");
}
pub use data::{BLOCK_ENTITY_STATE_RANGES, BLOCK_ENTITY_TYPE_NAMES};

/// Clientbound Block Entity Data (`tile_entity_data`).
pub const SERVER_BLOCK_ENTITY_DATA_ID: i32 = 0x06;
/// Clientbound Block Action (`block_action`).
pub const SERVER_BLOCK_ACTION_ID: i32 = 0x07;

pub const TYPE_CHEST: u8 = 1;
pub const TYPE_TRAPPED_CHEST: u8 = 2;
pub const TYPE_ENDER_CHEST: u8 = 3;
pub const TYPE_SPAWNER: u8 = 9;
pub const TYPE_END_PORTAL: u8 = 14;
pub const TYPE_BED: u8 = 25;

const NONE: u8 = 0xff;

fn lookup_table() -> &'static [u8] {
    static TABLE: OnceLock<Vec<u8>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let max = BLOCK_ENTITY_STATE_RANGES.iter().map(|r| r.1).max().unwrap_or(0) as usize;
        let mut table = vec![NONE; max + 1];
        for &(lo, hi, ty) in BLOCK_ENTITY_STATE_RANGES {
            for state in lo..=hi {
                table[state as usize] = ty;
            }
        }
        table
    })
}

/// The block entity type id of a block state, if it has a block entity.
#[inline]
pub fn block_entity_type(state: u32) -> Option<u8> {
    match lookup_table().get(state as usize) {
        Some(&ty) if ty != NONE => Some(ty),
        _ => None,
    }
}

/// Whether a placed/changed block of this type should get a Block Entity Data
/// packet. Container-only types whose client block entity carries no rendered
/// state (furnaces, dispensers, hoppers, comparators, daylight detectors,
/// brewing stands) skip it: the Block Update already creates them and their
/// state toggles often.
pub fn needs_update_packet(ty: u8) -> bool {
    !matches!(ty, 0 | 5 | 6 | 12 | 17 | 18 | 19 | 28 | 29)
}

/// Network id of a block entity type by registry name (`"chest"`, `"bed"`, ...).
pub fn type_id_by_name(name: &str) -> Option<u8> {
    BLOCK_ENTITY_TYPE_NAMES
        .iter()
        .position(|n| *n == name.strip_prefix("minecraft:").unwrap_or(name))
        .map(|i| i as u8)
}

/// Highest block state id that has a block entity (states above never match).
pub fn max_block_entity_state() -> u32 {
    BLOCK_ENTITY_STATE_RANGES.iter().map(|r| r.1).max().unwrap_or(0)
}

/// True when the (small) set of distinct states contains any block entity state.
pub fn any_block_entity(states: impl IntoIterator<Item = u32>) -> bool {
    states.into_iter().any(|s| block_entity_type(s).is_some())
}

/// Network NBT (nameless root compound) for a block entity of `ty`.
/// Spawners get a `SpawnData` so the client renders a mini mob; everything
/// else is an empty compound (the client fills in defaults).
pub fn default_nbt(ty: u8, spawner_entity: &str) -> Vec<u8> {
    if ty == TYPE_SPAWNER {
        let mut w = PacketWriter::new();
        w.put_u8(10); // root compound (nameless)
        write_tag_header(&mut w, 10, "SpawnData");
        write_tag_header(&mut w, 10, "entity");
        write_tag_header(&mut w, 8, "id");
        w.put_u16(spawner_entity.len() as u16);
        w.put_bytes(spawner_entity.as_bytes());
        w.put_u8(0); // end entity
        w.put_u8(0); // end SpawnData
        w.put_u8(0); // end root
        w.into_inner()
    } else {
        vec![10, 0]
    }
}

fn write_tag_header(w: &mut PacketWriter, tag: u8, name: &str) {
    w.put_u8(tag);
    w.put_u16(name.len() as u16);
    w.put_bytes(name.as_bytes());
}

/// One entry of the Level Chunk block entity list.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChunkBlockEntity {
    /// Chunk-local x (0..16).
    pub x: u8,
    /// Absolute block y.
    pub y: i16,
    /// Chunk-local z (0..16).
    pub z: u8,
    pub type_id: u8,
    /// Network NBT bytes (`[0]` = no tag).
    pub nbt: Vec<u8>,
}

impl ChunkBlockEntity {
    pub fn write(&self, writer: &mut PacketWriter) {
        writer.put_u8((self.x & 15) << 4 | (self.z & 15));
        writer.put_i16(self.y);
        writer.put_varint(i32::from(self.type_id));
        writer.put_bytes(&self.nbt);
    }
}

/// Block Entity Data (`0x06`): position, type, network NBT.
pub fn encode_block_entity_data(x: i32, y: i32, z: i32, ty: u8, nbt: &[u8]) -> Vec<u8> {
    let mut w = PacketWriter::new();
    w.put_position(x, y, z);
    w.put_varint(i32::from(ty));
    w.put_bytes(nbt);
    w.into_inner()
}

/// Block Action (`0x07`): position, action id, parameter, block registry id.
pub fn encode_block_action(x: i32, y: i32, z: i32, action: u8, param: u8, block_id: i32) -> Vec<u8> {
    let mut w = PacketWriter::new();
    w.put_position(x, y, z);
    w.put_u8(action);
    w.put_u8(param);
    w.put_varint(block_id);
    w.into_inner()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_has_the_expected_type_ids() {
        assert_eq!(type_id_by_name("chest"), Some(TYPE_CHEST));
        assert_eq!(type_id_by_name("minecraft:bed"), Some(TYPE_BED));
        assert_eq!(type_id_by_name("sign"), Some(7));
        assert_eq!(type_id_by_name("hanging_sign"), Some(8));
        assert_eq!(type_id_by_name("mob_spawner"), Some(TYPE_SPAWNER));
        assert_eq!(type_id_by_name("end_portal"), Some(TYPE_END_PORTAL));
        assert_eq!(type_id_by_name("decorated_pot"), Some(42));
        // chest (3786..=3809), spawner (3687), end_portal (9267), bed (1731..=1986), stone, air
        assert_eq!(block_entity_type(3787), Some(TYPE_CHEST));
        assert_eq!(block_entity_type(3687), Some(TYPE_SPAWNER));
        assert_eq!(block_entity_type(9267), Some(TYPE_END_PORTAL));
        assert_eq!(block_entity_type(1731), Some(TYPE_BED));
        assert_eq!(block_entity_type(1), None);
        assert_eq!(block_entity_type(0), None);
        assert_eq!(block_entity_type(u32::MAX), None);
    }

    #[test]
    fn chunk_entry_bytes() {
        let e = ChunkBlockEntity { x: 3, y: -60, z: 12, type_id: TYPE_CHEST, nbt: default_nbt(TYPE_CHEST, "") };
        let mut w = PacketWriter::new();
        e.write(&mut w);
        assert_eq!(w.into_inner(), vec![0x3c, 0xff, 0xc4, 1, 10, 0]);
    }

    #[test]
    fn block_entity_data_and_action_bytes() {
        let packet = encode_block_entity_data(1, 2, 3, TYPE_BED, &[10, 0]);
        let mut w = PacketWriter::new();
        w.put_position(1, 2, 3);
        let mut expected = w.into_inner();
        expected.extend_from_slice(&[25, 10, 0]);
        assert_eq!(packet, expected);
        let action = encode_block_action(1, 2, 3, 1, 2, 193);
        assert_eq!(&action[8..], &[1, 2, 0xc1, 0x01]);
    }

    #[test]
    fn spawner_nbt_names_the_entity() {
        let nbt = default_nbt(TYPE_SPAWNER, "minecraft:zombie");
        assert_eq!(nbt[0], 10);
        assert!(nbt.windows(9).any(|w| w == b"SpawnData"));
        assert!(nbt.windows(16).any(|w| w == b"minecraft:zombie"));
        assert_eq!(*nbt.last().unwrap(), 0);
    }
}
