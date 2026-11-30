//! Item slot encoding with the data components the server understands
//! (protocol 774 / 1.21.11).
//!
//! Component type ids (SlotComponentType in protocol.json): 3 `damage`,
//! 6 `custom_name`, 13 `enchantments`, 19 `repair_cost`, 41
//! `stored_enchantments`. Enchantment ids are the order of the
//! `minecraft:enchantment` registry sent during configuration.

use crate::codec::{CodecError, PacketReader, PacketWriter};

pub const COMPONENT_CUSTOM_NAME: i32 = 6;
pub const COMPONENT_DAMAGE: i32 = 3;
pub const COMPONENT_ENCHANTMENTS: i32 = 13;
/// `minecraft:potion_contents` (protocol.json SlotComponentType 49).
pub const COMPONENT_POTION_CONTENTS: i32 = 49;
pub const COMPONENT_REPAIR_COST: i32 = 19;
pub const COMPONENT_STORED_ENCHANTMENTS: i32 = 41;

const MAX_ENCHANT_ENTRIES: i32 = 64;
const MAX_NAME_BYTES: usize = 1024;

/// Data components of one stack that the server tracks.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SlotMeta {
    pub damage: u32,
    pub repair_cost: u32,
    /// `(enchantment registry id, level)`.
    pub enchants: Vec<(u32, u32)>,
    pub stored: Vec<(u32, u32)>,
    pub name: Option<String>,
    /// Potion registry id of `minecraft:potion_contents` (no custom effects/colour).
    pub potion: Option<u32>,
}

impl SlotMeta {
    pub fn is_empty(&self) -> bool {
        self.damage == 0
            && self.repair_cost == 0
            && self.enchants.is_empty()
            && self.stored.is_empty()
            && self.name.is_none()
            && self.potion.is_none()
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SlotData {
    pub item_id: u32,
    pub count: u8,
    pub meta: SlotMeta,
}

impl SlotData {
    pub fn plain(item_id: u32, count: u8) -> Self {
        Self { item_id, count, meta: SlotMeta::default() }
    }
}

impl From<(u32, u8)> for SlotData {
    fn from((item_id, count): (u32, u8)) -> Self {
        Self::plain(item_id, count)
    }
}

fn put_enchants(writer: &mut PacketWriter, list: &[(u32, u32)]) {
    writer.put_varint(list.len() as i32);
    for &(id, level) in list {
        writer.put_varint(id as i32);
        writer.put_varint(level as i32);
    }
}

fn put_name(writer: &mut PacketWriter, name: &str) {
    let bytes = &name.as_bytes()[..name.len().min(MAX_NAME_BYTES)];
    writer.put_u8(8);
    writer.put_u16(bytes.len() as u16);
    writer.put_bytes(bytes);
}

/// Writes an optional slot: count, item id, added components, removed (none).
pub fn put_slot_data(writer: &mut PacketWriter, slot: &SlotData) {
    if slot.count == 0 || slot.item_id == 0 {
        writer.put_varint(0);
        return;
    }
    writer.put_varint(i32::from(slot.count));
    writer.put_varint(slot.item_id as i32);
    let meta = &slot.meta;
    let added = i32::from(meta.damage > 0)
        + i32::from(meta.repair_cost > 0)
        + i32::from(!meta.enchants.is_empty())
        + i32::from(!meta.stored.is_empty())
        + i32::from(meta.name.is_some())
        + i32::from(meta.potion.is_some());
    writer.put_varint(added);
    writer.put_varint(0);
    if let Some(name) = &meta.name {
        writer.put_varint(COMPONENT_CUSTOM_NAME);
        put_name(writer, name);
    }
    if meta.damage > 0 {
        writer.put_varint(COMPONENT_DAMAGE);
        writer.put_varint(meta.damage as i32);
    }
    if !meta.enchants.is_empty() {
        writer.put_varint(COMPONENT_ENCHANTMENTS);
        put_enchants(writer, &meta.enchants);
    }
    if meta.repair_cost > 0 {
        writer.put_varint(COMPONENT_REPAIR_COST);
        writer.put_varint(meta.repair_cost as i32);
    }
    if !meta.stored.is_empty() {
        writer.put_varint(COMPONENT_STORED_ENCHANTMENTS);
        put_enchants(writer, &meta.stored);
    }
    if let Some(potion) = meta.potion {
        writer.put_varint(COMPONENT_POTION_CONTENTS);
        put_potion_contents(writer, potion);
    }
}

/// `potion_contents`: optional potion id, no custom colour, no custom effects,
/// no custom name.
pub fn put_potion_contents(writer: &mut PacketWriter, potion: u32) {
    writer.put_u8(1);
    writer.put_varint(potion as i32);
    writer.put_u8(0);
    writer.put_varint(0);
    writer.put_u8(0);
}

/// Reads `potion_contents`, keeping only the potion id (custom colour, custom
/// effects and custom name are parsed and dropped).
fn read_potion_contents(reader: &mut PacketReader<'_>) -> Result<Option<u32>, CodecError> {
    let potion = if reader.read_u8()? != 0 {
        let id = reader.read_varint()?;
        if id < 0 {
            return Err(CodecError::InvalidValue("invalid potion id"));
        }
        Some(id as u32)
    } else {
        None
    };
    if reader.read_u8()? != 0 {
        reader.read_i32()?;
    }
    let effects = reader.read_varint()?;
    if !(0..=32).contains(&effects) {
        return Err(CodecError::InvalidValue("invalid potion effect count"));
    }
    for _ in 0..effects {
        reader.read_varint()?; // effect id
        reader.read_varint()?; // amplifier
        reader.read_varint()?; // duration
        reader.read_u8()?; // ambient
        reader.read_u8()?; // show particles
        reader.read_u8()?; // show icon
        if reader.read_u8()? != 0 {
            return Err(CodecError::InvalidValue("hidden potion effects are not supported"));
        }
    }
    if reader.read_u8()? != 0 {
        let length = reader.read_varint()?;
        if !(0..=MAX_NAME_BYTES as i32).contains(&length) {
            return Err(CodecError::InvalidValue("potion name too long"));
        }
        for _ in 0..length {
            reader.read_u8()?;
        }
    }
    Ok(potion)
}

pub fn encode_container_content_data(window_id: i32, state_id: i32, items: &[SlotData], carried: &SlotData) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_varint(window_id);
    writer.put_varint(state_id);
    writer.put_varint(items.len() as i32);
    for item in items {
        put_slot_data(&mut writer, item);
    }
    put_slot_data(&mut writer, carried);
    writer.into_inner()
}

pub fn encode_container_slot_data(window_id: i32, state_id: i32, slot: i16, item: &SlotData) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_varint(window_id);
    writer.put_varint(state_id);
    writer.put_i16(slot);
    put_slot_data(&mut writer, item);
    writer.into_inner()
}

/// Set Player Inventory: slot index then the item.
pub fn encode_player_inventory_slot_data(slot: i32, item: &SlotData) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_varint(slot);
    put_slot_data(&mut writer, item);
    writer.into_inner()
}

pub fn encode_cursor_item_data(item: &SlotData) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    put_slot_data(&mut writer, item);
    writer.into_inner()
}

fn read_enchants(reader: &mut PacketReader<'_>) -> Result<Vec<(u32, u32)>, CodecError> {
    let count = reader.read_varint()?;
    if !(0..=MAX_ENCHANT_ENTRIES).contains(&count) {
        return Err(CodecError::InvalidValue("invalid enchantment count"));
    }
    let mut list = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let id = reader.read_varint()?;
        let level = reader.read_varint()?;
        if id < 0 || !(0..=255).contains(&level) {
            return Err(CodecError::InvalidValue("invalid enchantment entry"));
        }
        list.push((id as u32, level as u32));
    }
    Ok(list)
}

/// Parses the data of one known component into `meta`. Unknown components are
/// ignored; malformed data returns an error.
pub fn apply_component(meta: &mut SlotMeta, component: i32, data: &[u8]) -> Result<(), CodecError> {
    let mut reader = PacketReader::new(data);
    match component {
        COMPONENT_DAMAGE => {
            let value = reader.read_varint()?;
            meta.damage = value.max(0) as u32;
        }
        COMPONENT_REPAIR_COST => {
            let value = reader.read_varint()?;
            meta.repair_cost = value.max(0) as u32;
        }
        COMPONENT_ENCHANTMENTS => meta.enchants = read_enchants(&mut reader)?,
        COMPONENT_POTION_CONTENTS => meta.potion = read_potion_contents(&mut reader)?,
        COMPONENT_STORED_ENCHANTMENTS => meta.stored = read_enchants(&mut reader)?,
        COMPONENT_CUSTOM_NAME => {
            if reader.read_u8()? != 8 {
                return Err(CodecError::InvalidValue("custom name is not a string"));
            }
            let length = usize::from(reader.read_u16()?);
            if length > MAX_NAME_BYTES {
                return Err(CodecError::InvalidValue("custom name too long"));
            }
            let mut bytes = Vec::with_capacity(length);
            for _ in 0..length {
                bytes.push(reader.read_u8()?);
            }
            meta.name = Some(
                String::from_utf8(bytes).map_err(|_| CodecError::InvalidValue("custom name is not utf-8"))?,
            );
        }
        _ => {}
    }
    Ok(())
}

/// Reads one full slot as written by [`put_slot_data`] (components are not
/// length prefixed). Used by tests and persistence of exact round trips.
pub fn read_slot_data(reader: &mut PacketReader<'_>) -> Result<SlotData, CodecError> {
    let count = reader.read_varint()?;
    if count <= 0 {
        return Ok(SlotData::default());
    }
    let item_id = reader.read_varint()?;
    let added = reader.read_varint()?;
    let removed = reader.read_varint()?;
    if item_id < 0 || !(0..=16).contains(&added) || removed != 0 {
        return Err(CodecError::InvalidValue("unsupported slot components"));
    }
    let mut meta = SlotMeta::default();
    for _ in 0..added {
        let component = reader.read_varint()?;
        match component {
            COMPONENT_DAMAGE => meta.damage = reader.read_varint()?.max(0) as u32,
            COMPONENT_REPAIR_COST => meta.repair_cost = reader.read_varint()?.max(0) as u32,
            COMPONENT_ENCHANTMENTS => meta.enchants = read_enchants(reader)?,
            COMPONENT_POTION_CONTENTS => meta.potion = read_potion_contents(reader)?,
            COMPONENT_STORED_ENCHANTMENTS => meta.stored = read_enchants(reader)?,
            COMPONENT_CUSTOM_NAME => {
                if reader.read_u8()? != 8 {
                    return Err(CodecError::InvalidValue("custom name is not a string"));
                }
                let length = usize::from(reader.read_u16()?);
                let mut bytes = Vec::with_capacity(length.min(MAX_NAME_BYTES));
                for _ in 0..length {
                    bytes.push(reader.read_u8()?);
                }
                meta.name = Some(
                    String::from_utf8(bytes).map_err(|_| CodecError::InvalidValue("custom name is not utf-8"))?,
                );
            }
            _ => return Err(CodecError::InvalidValue("unsupported component")),
        }
    }
    Ok(SlotData { item_id: item_id as u32, count: count.min(255) as u8, meta })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_slot_has_no_components() {
        let mut writer = PacketWriter::new();
        put_slot_data(&mut writer, &SlotData::plain(28, 3));
        assert_eq!(writer.into_inner(), vec![3, 28, 0, 0]);
        let mut writer = PacketWriter::new();
        put_slot_data(&mut writer, &SlotData::default());
        assert_eq!(writer.into_inner(), vec![0]);
    }

    #[test]
    fn damage_and_enchantments_round_trip() {
        let slot = SlotData {
            item_id: 933,
            count: 1,
            meta: SlotMeta {
                damage: 17,
                repair_cost: 3,
                enchants: vec![(8, 5), (40, 3)],
                stored: vec![(13, 2)],
                name: Some("Digger".into()),
                potion: None,
            },
        };
        let mut writer = PacketWriter::new();
        put_slot_data(&mut writer, &slot);
        let bytes = writer.into_inner();
        let mut reader = PacketReader::new(&bytes);
        assert_eq!(read_slot_data(&mut reader).unwrap(), slot);
        reader.finish().unwrap();
    }

    #[test]
    fn enchanted_slot_bytes_are_exact() {
        let slot = SlotData {
            item_id: 5,
            count: 1,
            meta: SlotMeta { damage: 2, enchants: vec![(33, 1)], ..SlotMeta::default() },
        };
        let mut writer = PacketWriter::new();
        put_slot_data(&mut writer, &slot);
        assert_eq!(writer.into_inner(), vec![1, 5, 2, 0, 3, 2, 13, 1, 33, 1]);
    }

    #[test]
    fn potion_contents_bytes_and_round_trip() {
        let slot = SlotData {
            item_id: 1121,
            count: 1,
            meta: SlotMeta { potion: Some(13), ..SlotMeta::default() },
        };
        let mut writer = PacketWriter::new();
        put_slot_data(&mut writer, &slot);
        let bytes = writer.into_inner();
        // count 1, item 1121 (varint e1 08), 1 added, 0 removed, component 49,
        // has potion, potion id 13, no colour, 0 effects, no name.
        assert_eq!(bytes, vec![1, 0xe1, 0x08, 1, 0, 49, 1, 13, 0, 0, 0]);
        let mut reader = PacketReader::new(&bytes);
        assert_eq!(read_slot_data(&mut reader).unwrap(), slot);
        reader.finish().unwrap();
        let mut meta = SlotMeta::default();
        apply_component(&mut meta, COMPONENT_POTION_CONTENTS, &[1, 0, 0, 0, 0]).unwrap();
        assert_eq!(meta.potion, Some(0));
        // custom colour, one effect and a name are parsed and ignored
        let mut meta = SlotMeta::default();
        let data = [0, 1, 0, 0, 0, 0, 1, 1, 0, 100, 0, 1, 1, 0, 1, 2, b'h', b'i'];
        apply_component(&mut meta, COMPONENT_POTION_CONTENTS, &data).unwrap();
        assert_eq!(meta.potion, None);
    }

    #[test]
    fn components_apply_individually() {
        let mut meta = SlotMeta::default();
        apply_component(&mut meta, COMPONENT_DAMAGE, &[7]).unwrap();
        apply_component(&mut meta, COMPONENT_ENCHANTMENTS, &[1, 8, 3]).unwrap();
        apply_component(&mut meta, COMPONENT_CUSTOM_NAME, &[8, 0, 2, b'h', b'i']).unwrap();
        apply_component(&mut meta, 999, &[1, 2, 3]).unwrap();
        assert_eq!(meta.damage, 7);
        assert_eq!(meta.enchants, vec![(8, 3)]);
        assert_eq!(meta.name.as_deref(), Some("hi"));
        assert!(apply_component(&mut meta, COMPONENT_ENCHANTMENTS, &[200]).is_err());
    }
}
