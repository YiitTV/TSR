//! Boss Bar clientbound packet (`0x09`, protocol 774).
//!
//! Layout: `uuid`, `action` varint, then per action:
//! 0 add = title (anonymous NBT component), health f32, color varint,
//! division varint, flags u8; 1 remove = nothing; 2 update health = f32;
//! 3 update title = NBT; 4 update style = color varint, division varint;
//! 5 update flags = u8.

use uuid::Uuid;

use crate::codec::PacketWriter;

pub const SERVER_BOSS_BAR_ID: i32 = 0x09;

pub const COLOR_PINK: i32 = 0;
pub const COLOR_BLUE: i32 = 1;
pub const COLOR_RED: i32 = 2;
pub const COLOR_GREEN: i32 = 3;
pub const COLOR_YELLOW: i32 = 4;
pub const COLOR_PURPLE: i32 = 5;
pub const COLOR_WHITE: i32 = 6;

pub const DIVISION_NONE: i32 = 0;
pub const DIVISION_6: i32 = 1;
pub const DIVISION_10: i32 = 2;
pub const DIVISION_12: i32 = 3;
pub const DIVISION_20: i32 = 4;

/// `darken sky` flag.
pub const FLAG_DARKEN_SKY: u8 = 0x01;
/// `play boss music` flag.
pub const FLAG_BOSS_MUSIC: u8 = 0x02;
/// `create world fog` flag.
pub const FLAG_WORLD_FOG: u8 = 0x04;

pub fn encode_add(
    uuid: Uuid,
    title_nbt: &[u8],
    health: f32,
    color: i32,
    division: i32,
    flags: u8,
) -> Vec<u8> {
    let mut w = PacketWriter::new();
    w.put_uuid(uuid);
    w.put_varint(0);
    w.put_bytes(title_nbt);
    w.put_f32(health);
    w.put_varint(color);
    w.put_varint(division);
    w.put_u8(flags);
    w.into_inner()
}

pub fn encode_remove(uuid: Uuid) -> Vec<u8> {
    let mut w = PacketWriter::new();
    w.put_uuid(uuid);
    w.put_varint(1);
    w.into_inner()
}

pub fn encode_update_health(uuid: Uuid, health: f32) -> Vec<u8> {
    let mut w = PacketWriter::new();
    w.put_uuid(uuid);
    w.put_varint(2);
    w.put_f32(health);
    w.into_inner()
}

pub fn encode_update_title(uuid: Uuid, title_nbt: &[u8]) -> Vec<u8> {
    let mut w = PacketWriter::new();
    w.put_uuid(uuid);
    w.put_varint(3);
    w.put_bytes(title_nbt);
    w.into_inner()
}

pub fn encode_update_style(uuid: Uuid, color: i32, division: i32) -> Vec<u8> {
    let mut w = PacketWriter::new();
    w.put_uuid(uuid);
    w.put_varint(4);
    w.put_varint(color);
    w.put_varint(division);
    w.into_inner()
}

pub fn encode_update_flags(uuid: Uuid, flags: u8) -> Vec<u8> {
    let mut w = PacketWriter::new();
    w.put_uuid(uuid);
    w.put_varint(5);
    w.put_u8(flags);
    w.into_inner()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_layout() {
        let id = Uuid::from_u128(0x0102_0304_0506_0708_090a_0b0c_0d0e_0f10);
        let nbt = [0x0a, 0x00, 0x00];
        let bytes = encode_add(id, &nbt, 1.0, COLOR_PINK, DIVISION_NONE, FLAG_BOSS_MUSIC);
        let mut expected = id.as_bytes().to_vec();
        expected.push(0); // action add
        expected.extend_from_slice(&nbt);
        expected.extend_from_slice(&1.0_f32.to_be_bytes());
        expected.push(0); // color
        expected.push(0); // division
        expected.push(2); // flags
        assert_eq!(bytes, expected);
    }

    #[test]
    fn update_and_remove_layouts() {
        let id = Uuid::from_u128(7);
        let mut head = id.as_bytes().to_vec();
        assert_eq!(encode_remove(id), {
            let mut v = head.clone();
            v.push(1);
            v
        });
        head.push(2);
        head.extend_from_slice(&0.5_f32.to_be_bytes());
        assert_eq!(encode_update_health(id, 0.5), head);
        let flags = encode_update_flags(id, 3);
        assert_eq!(&flags[16..], &[5, 3]);
        let style = encode_update_style(id, 5, 2);
        assert_eq!(&style[16..], &[4, 5, 2]);
        let title = encode_update_title(id, &[8, 0, 0]);
        assert_eq!(&title[16..], &[3, 8, 0, 0]);
    }
}
