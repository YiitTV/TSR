use crate::codec::{CodecError, PacketReader, PacketWriter};

pub const SERVER_LOGIN_ID: i32 = 0x30;
pub const SERVER_KEEP_ALIVE_ID: i32 = 0x2b;
pub const SERVER_SPAWN_POSITION_ID: i32 = 0x5f;
pub const SERVER_ABILITIES_ID: i32 = 0x3e;
pub const SERVER_POSITION_ID: i32 = 0x46;
pub const SERVER_UPDATE_HEALTH_ID: i32 = 0x66;
pub const SERVER_DEATH_COMBAT_EVENT_ID: i32 = 0x42;
pub const SERVER_RESPAWN_ID: i32 = 0x50;
pub const SERVER_UPDATE_VIEW_POSITION_ID: i32 = 0x5c;
pub const SERVER_CHUNK_BATCH_START_ID: i32 = 0x0c;
pub const SERVER_CHUNK_ID: i32 = 0x2c;
pub const SERVER_CHUNK_BATCH_FINISHED_ID: i32 = 0x0b;
pub const SERVER_UNLOAD_CHUNK_ID: i32 = 0x25;
pub const CLIENT_CHUNK_BATCH_RECEIVED_ID: i32 = 0x0a;
pub const CLIENT_TELEPORT_CONFIRM_ID: i32 = 0x00;
pub const CLIENT_CLIENT_COMMAND_ID: i32 = 0x0b;
pub const CLIENT_KEEP_ALIVE_ID: i32 = 0x1b;
pub const CLIENT_POSITION_ID: i32 = 0x1d;
pub const CLIENT_POSITION_LOOK_ID: i32 = 0x1e;
pub const CLIENT_LOOK_ID: i32 = 0x1f;
pub const CLIENT_FLYING_ID: i32 = 0x20;
pub const CLIENT_BLOCK_DIG_ID: i32 = 0x28;
pub const CLIENT_ENTITY_ACTION_ID: i32 = 0x29;
pub const CLIENT_PLAYER_INPUT_ID: i32 = 0x2a;
pub const SERVER_ACKNOWLEDGE_DIGGING_ID: i32 = 0x04;
pub const SERVER_BLOCK_CHANGE_ID: i32 = 0x08;
pub const SERVER_SET_PLAYER_INVENTORY_ID: i32 = 0x6a;
pub const SERVER_HELD_ITEM_SLOT_ID: i32 = 0x67;
pub const CLIENT_HELD_ITEM_SLOT_ID: i32 = 0x34;
pub const CLIENT_BLOCK_PLACE_ID: i32 = 0x3f;

#[derive(Clone, Debug)]
pub struct PlayLogin {
    pub entity_id: i32,
    pub hardcore: bool,
    pub world_names: Vec<String>,
    pub max_players: u32,
    pub view_distance: u8,
    pub simulation_distance: u8,
    pub dimension: i32,
    pub dimension_name: String,
    pub hashed_seed: i64,
    pub game_mode: i8,
    pub previous_game_mode: u8,
    pub flat: bool,
    pub portal_cooldown: i32,
    pub sea_level: i32,
    pub enforces_secure_chat: bool,
}

impl Default for PlayLogin {
    fn default() -> Self {
        Self {
            entity_id: 1,
            hardcore: false,
            world_names: vec![
                "minecraft:overworld".to_owned(),
                "minecraft:the_nether".to_owned(),
                "minecraft:the_end".to_owned(),
            ],
            max_players: 100,
            view_distance: 8,
            simulation_distance: 8,
            dimension: 0,
            dimension_name: "minecraft:overworld".to_owned(),
            hashed_seed: 0,
            game_mode: 0,
            previous_game_mode: u8::MAX,
            flat: false,
            portal_cooldown: 0,
            sea_level: 63,
            enforces_secure_chat: false,
        }
    }
}

impl PlayLogin {
    pub fn encode(&self) -> Result<Vec<u8>, CodecError> {
        if self.max_players > i32::MAX as u32 {
            return Err(CodecError::InvalidValue(
                "max_players exceeds protocol limit",
            ));
        }
        let mut writer = PacketWriter::new();
        writer.put_i32(self.entity_id);
        writer.put_bool(self.hardcore);
        writer.put_varint(self.world_names.len() as i32);
        for world_name in &self.world_names {
            writer.put_string(world_name, crate::MAX_STRING_CHARS)?;
        }
        writer.put_varint(self.max_players as i32);
        writer.put_varint(i32::from(self.view_distance));
        writer.put_varint(i32::from(self.simulation_distance));
        writer.put_bool(false);
        writer.put_bool(true);
        writer.put_bool(false);
        self.encode_spawn_info(&mut writer)?;
        writer.put_bool(self.enforces_secure_chat);
        Ok(writer.into_inner())
    }

    pub fn encode_respawn(&self, copy_metadata: u8) -> Result<Vec<u8>, CodecError> {
        let mut writer = PacketWriter::new();
        self.encode_spawn_info(&mut writer)?;
        writer.put_u8(copy_metadata);
        Ok(writer.into_inner())
    }

    fn encode_spawn_info(&self, writer: &mut PacketWriter) -> Result<(), CodecError> {
        writer.put_varint(self.dimension);
        writer.put_string(&self.dimension_name, crate::MAX_STRING_CHARS)?;
        writer.put_i64(self.hashed_seed);
        writer.put_i8(self.game_mode);
        writer.put_u8(self.previous_game_mode);
        writer.put_bool(false);
        writer.put_bool(self.flat);
        writer.put_bool(false);
        writer.put_varint(self.portal_cooldown);
        writer.put_varint(self.sea_level);
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlayerPosition {
    pub teleport_id: i32,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub yaw: f32,
    pub pitch: f32,
}

impl PlayerPosition {
    pub fn encode(&self) -> Vec<u8> {
        let mut writer = PacketWriter::new();
        writer.put_varint(self.teleport_id);
        writer.put_f64(self.x);
        writer.put_f64(self.y);
        writer.put_f64(self.z);
        writer.put_f64(0.0);
        writer.put_f64(0.0);
        writer.put_f64(0.0);
        writer.put_f32(self.yaw);
        writer.put_f32(self.pitch);
        writer.put_u32(0);
        writer.into_inner()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PlayerMovement {
    pub x: Option<f64>,
    pub y: Option<f64>,
    pub z: Option<f64>,
    pub yaw: Option<f32>,
    pub pitch: Option<f32>,
    pub on_ground: bool,
}

impl PlayerMovement {
    pub fn decode(id: i32, payload: &[u8]) -> Result<Option<Self>, CodecError> {
        if !matches!(
            id,
            CLIENT_POSITION_ID | CLIENT_POSITION_LOOK_ID | CLIENT_LOOK_ID | CLIENT_FLYING_ID
        ) {
            return Ok(None);
        }
        let mut reader = PacketReader::new(payload);
        let mut movement = Self::default();
        if matches!(id, CLIENT_POSITION_ID | CLIENT_POSITION_LOOK_ID) {
            movement.x = Some(reader.read_f64()?);
            movement.y = Some(reader.read_f64()?);
            movement.z = Some(reader.read_f64()?);
        }
        if matches!(id, CLIENT_POSITION_LOOK_ID | CLIENT_LOOK_ID) {
            movement.yaw = Some(reader.read_f32()?);
            movement.pitch = Some(reader.read_f32()?);
        }
        let flags = reader.read_u8()?;
        reader.finish()?;
        movement.on_ground = flags & 1 != 0;
        Ok(Some(movement))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EntityAction {
    pub entity_id: i32,
    pub action: i32,
    pub jump_boost: i32,
}

impl EntityAction {
    pub fn decode(payload: &[u8]) -> Result<Self, CodecError> {
        let mut reader = PacketReader::new(payload);
        let action = Self {
            entity_id: reader.read_varint()?,
            action: reader.read_varint()?,
            jump_boost: reader.read_varint()?,
        };
        reader.finish()?;
        if !(0..=6).contains(&action.action) || !(0..=100).contains(&action.jump_boost) {
            return Err(CodecError::InvalidValue("invalid entity action"));
        }
        Ok(action)
    }
}

pub fn decode_player_input(payload: &[u8]) -> Result<u8, CodecError> {
    let mut reader = PacketReader::new(payload);
    let flags = reader.read_u8()?;
    reader.finish()?;
    if flags & !0x7f != 0 {
        return Err(CodecError::InvalidValue("invalid player input flags"));
    }
    Ok(flags)
}

pub fn encode_spawn_position(x: i32, y: i32, z: i32, yaw: f32, pitch: f32) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer
        .put_string("minecraft:overworld", crate::MAX_STRING_CHARS)
        .expect("valid dimension name");
    writer.put_position(x, y, z);
    writer.put_f32(yaw);
    writer.put_f32(pitch);
    writer.into_inner()
}

pub fn encode_abilities() -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_i8(0);
    writer.put_f32(0.05);
    writer.put_f32(0.1);
    writer.into_inner()
}

pub fn encode_health(health: f32, food: i32, saturation: f32) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_f32(health);
    writer.put_varint(food);
    writer.put_f32(saturation);
    writer.into_inner()
}

pub fn encode_death(player_id: i32, username: &str, translation_key: &str) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_varint(player_id);
    writer.put_u8(10);
    writer.put_u8(3);
    writer.put_u16(9);
    writer.put_bytes(b"translate");
    writer.put_u16(translation_key.len() as u16);
    writer.put_bytes(translation_key.as_bytes());
    writer.put_u8(9);
    writer.put_u16(4);
    writer.put_bytes(b"with");
    writer.put_u8(8);
    writer.put_i32(1);
    writer.put_u16(username.len() as u16);
    writer.put_bytes(username.as_bytes());
    writer.put_u8(0);
    writer.into_inner()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_position_and_look_with_ground_flags() {
        let mut writer = PacketWriter::new();
        writer.put_f64(1.5);
        writer.put_f64(65.0);
        writer.put_f64(-2.5);
        writer.put_f32(90.0);
        writer.put_f32(15.0);
        writer.put_u8(3);
        let movement = PlayerMovement::decode(CLIENT_POSITION_LOOK_ID, &writer.into_inner())
            .unwrap()
            .unwrap();
        assert_eq!(movement.x, Some(1.5));
        assert_eq!(movement.y, Some(65.0));
        assert_eq!(movement.z, Some(-2.5));
        assert_eq!(movement.yaw, Some(90.0));
        assert_eq!(movement.pitch, Some(15.0));
        assert!(movement.on_ground);
    }

    #[test]
    fn decodes_entity_action_and_player_input() {
        let mut writer = PacketWriter::new();
        writer.put_varint(1);
        writer.put_varint(1);
        writer.put_varint(0);
        let action = EntityAction::decode(&writer.into_inner()).unwrap();
        assert_eq!(action.entity_id, 1);
        assert_eq!(action.action, 1);
        assert_eq!(decode_player_input(&[0x60]).unwrap(), 0x60);
        assert!(decode_player_input(&[0x80]).is_err());
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BlockDig {
    pub status: i32,
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub sequence: i32,
}

impl BlockDig {
    pub fn decode(payload: &[u8]) -> Result<Self, CodecError> {
        let mut reader = PacketReader::new(payload);
        let status = reader.read_varint()?;
        let (x, y, z) = reader.read_position()?;
        let face = reader.read_i8()?;
        let sequence = reader.read_varint()?;
        reader.finish()?;
        if !(0..=5).contains(&face) {
            return Err(CodecError::InvalidValue("invalid block face"));
        }
        Ok(Self {
            status,
            x,
            y,
            z,
            sequence,
        })
    }
}

pub fn encode_block_change(x: i32, y: i32, z: i32, state: u32) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_position(x, y, z);
    writer.put_varint(state as i32);
    writer.into_inner()
}

pub fn encode_sequence(sequence: i32) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_varint(sequence);
    writer.into_inner()
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BlockPlace {
    pub hand: i32,
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub direction: i32,
    pub cursor_x: f32,
    pub cursor_y: f32,
    pub cursor_z: f32,
    pub inside_block: bool,
    pub world_border_hit: bool,
    pub sequence: i32,
}

impl BlockPlace {
    pub fn decode(payload: &[u8]) -> Result<Self, CodecError> {
        let mut reader = PacketReader::new(payload);
        let place = Self {
            hand: reader.read_varint()?,
            x: 0,
            y: 0,
            z: 0,
            direction: 0,
            cursor_x: 0.0,
            cursor_y: 0.0,
            cursor_z: 0.0,
            inside_block: false,
            world_border_hit: false,
            sequence: 0,
        };
        let (x, y, z) = reader.read_position()?;
        let place = Self {
            x,
            y,
            z,
            direction: reader.read_varint()?,
            cursor_x: reader.read_f32()?,
            cursor_y: reader.read_f32()?,
            cursor_z: reader.read_f32()?,
            inside_block: reader.read_bool()?,
            world_border_hit: reader.read_bool()?,
            sequence: reader.read_varint()?,
            ..place
        };
        reader.finish()?;
        if !(0..=1).contains(&place.hand)
            || !(0..=5).contains(&place.direction)
            || !place.cursor_x.is_finite()
            || !place.cursor_y.is_finite()
            || !place.cursor_z.is_finite()
            || !(0.0..=1.0).contains(&place.cursor_x)
            || !(0.0..=1.0).contains(&place.cursor_y)
            || !(0.0..=1.0).contains(&place.cursor_z)
        {
            return Err(CodecError::InvalidValue("invalid block placement"));
        }
        Ok(place)
    }
}

pub fn encode_player_inventory_slot(slot: i32, item_id: u32, count: u8) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_varint(slot);
    writer.put_varint(i32::from(count));
    if count > 0 {
        writer.put_varint(item_id as i32);
        writer.put_varint(0);
        writer.put_varint(0);
    }
    writer.into_inner()
}

pub fn encode_held_item_slot(slot: u8) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_varint(i32::from(slot));
    writer.into_inner()
}
