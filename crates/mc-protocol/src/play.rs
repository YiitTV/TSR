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
pub const SERVER_UPDATE_VIEW_DISTANCE_ID: i32 = 0x5d;
pub const SERVER_SIMULATION_DISTANCE_ID: i32 = 0x6d;
pub const SERVER_UPDATE_LIGHT_ID: i32 = 0x2f;
pub const SERVER_CHUNK_BATCH_START_ID: i32 = 0x0c;
pub const SERVER_CHUNK_ID: i32 = 0x2c;
pub const SERVER_CHUNK_BATCH_FINISHED_ID: i32 = 0x0b;
pub const SERVER_UNLOAD_CHUNK_ID: i32 = 0x25;
pub const CLIENT_CHUNK_BATCH_RECEIVED_ID: i32 = 0x0a;
pub const CLIENT_SETTINGS_ID: i32 = 0x0d;
pub const CLIENT_TELEPORT_CONFIRM_ID: i32 = 0x00;
pub const CLIENT_CLIENT_COMMAND_ID: i32 = 0x0b;
pub const SERVER_STATISTICS_ID: i32 = 0x03;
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
pub const SERVER_MULTI_BLOCK_CHANGE_ID: i32 = 0x52;
pub const SERVER_SET_PLAYER_INVENTORY_ID: i32 = 0x6a;
pub const SERVER_HELD_ITEM_SLOT_ID: i32 = 0x67;
pub const CLIENT_HELD_ITEM_SLOT_ID: i32 = 0x34;
pub const CLIENT_BLOCK_PLACE_ID: i32 = 0x3f;

pub const RESPAWN_KEEP_ATTRIBUTES: u8 = 0x01;
pub const RESPAWN_KEEP_METADATA: u8 = 0x02;
pub const RESPAWN_KEEP_ALL: u8 = RESPAWN_KEEP_ATTRIBUTES | RESPAWN_KEEP_METADATA;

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
    pub enable_respawn_screen: bool,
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
            enable_respawn_screen: true,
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
        writer.put_bool(self.enable_respawn_screen);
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
    encode_spawn_position_in("minecraft:overworld", x, y, z, yaw, pitch)
}

pub fn encode_spawn_position_in(
    dimension: &str,
    x: i32,
    y: i32,
    z: i32,
    yaw: f32,
    pitch: f32,
) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer
        .put_string(dimension, crate::MAX_STRING_CHARS)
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

/// Java 1.21.11 custom stat registry order. Wire counters are non-negative VarInts.
pub fn encode_statistics(jumps: u64, deaths: u64) -> Vec<u8> {
    const CUSTOM: i32 = 8;
    const JUMP: i32 = 23;
    const DEATHS: i32 = 32;
    let mut writer = PacketWriter::new();
    writer.put_varint(2);
    for (id, value) in [(JUMP, jumps), (DEATHS, deaths)] {
        writer.put_varint(CUSTOM);
        writer.put_varint(id);
        writer.put_varint(value.min(i32::MAX as u64) as i32);
    }
    writer.into_inner()
}

#[test]
fn statistics_clamp_large_counters_on_the_wire() {
    assert_eq!(encode_statistics(u64::MAX, 1), [2, 8, 23, 255, 255, 255, 255, 7, 8, 32, 1]);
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

    #[test]
    fn encodes_multi_block_change_layout() {
        let bytes = encode_multi_block_change(-1, 4, -2, &[(3, 5, 7, 86), (1, 2, 3, 14)]);
        let mut reader = PacketReader::new(&bytes);
        let section = reader.read_i64().unwrap();
        assert_eq!((section >> 42) as i32, -1);
        assert_eq!(((section << 22) >> 42) as i32, -2);
        assert_eq!(((section << 44) >> 44) as i32, 4);
        assert_eq!(reader.read_varint().unwrap(), 2);
        // (state << 12) | (lx << 8) | (lz << 4) | ly
        assert_eq!(
            reader.read_varint().unwrap(),
            ((86 << 12) | (3 << 8) | (7 << 4) | 5) as i32
        );
        assert_eq!(
            reader.read_varint().unwrap(),
            ((14 << 12) | (1 << 8) | (3 << 4) | 2) as i32
        );
        reader.finish().unwrap();
    }

    #[test]
    fn encodes_nether_login_and_respawn_packets() {
        let login = PlayLogin {
            dimension: crate::registries::NETHER_DIMENSION_TYPE_ID,
            dimension_name: "minecraft:the_nether".to_owned(),
            sea_level: 32,
            game_mode: 0,
            ..PlayLogin::default()
        };
        let respawn_bytes = login.encode_respawn(RESPAWN_KEEP_ALL).unwrap();
        let mut reader = PacketReader::new(&respawn_bytes);
        assert_eq!(reader.read_varint().unwrap(), 3);
        assert_eq!(reader.read_string(crate::MAX_STRING_CHARS).unwrap(), "minecraft:the_nether");
        assert_eq!(reader.read_i64().unwrap(), 0);
        assert_eq!(reader.read_i8().unwrap(), 0);
        assert_eq!(reader.read_u8().unwrap(), u8::MAX);
        assert!(!reader.read_bool().unwrap());
        assert!(!reader.read_bool().unwrap());
        assert!(!reader.read_bool().unwrap());
        assert_eq!(reader.read_varint().unwrap(), 0);
        assert_eq!(reader.read_varint().unwrap(), 32);
        assert_eq!(reader.read_u8().unwrap(), RESPAWN_KEEP_ALL);
        reader.finish().unwrap();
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

/// Update Section Blocks (`0x52`, `multi_block_change` in protocol.json 1.21.11).
/// Each entry is `(local_x, local_y, local_z, block_state)` with locals in `0..16`.
pub fn encode_multi_block_change(
    section_x: i32,
    section_y: i32,
    section_z: i32,
    changes: &[(u8, u8, u8, u32)],
) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    let packed_section = ((i64::from(section_x) & 0x3f_ffff) << 42)
        | ((i64::from(section_z) & 0x3f_ffff) << 20)
        | (i64::from(section_y) & 0xf_ffff);
    writer.put_i64(packed_section);
    writer.put_varint(changes.len() as i32);
    for &(lx, ly, lz, state) in changes {
        let local_pos = (u64::from(lx & 0xf) << 8)
            | (u64::from(lz & 0xf) << 4)
            | u64::from(ly & 0xf);
        writer.put_varlong((u64::from(state) << 12) | local_pos);
    }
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

// Game state packets. IDs verified against PrismarineJS minecraft-data
// data/pc/1.21.11/protocol.json (protocol 774).
pub const SERVER_UPDATE_TIME_ID: i32 = 0x6f;
pub const SERVER_GAME_EVENT_ID: i32 = 0x26;
pub const SERVER_CHANGE_DIFFICULTY_ID: i32 = 0x0a;
/// Serverbound set_difficulty. Vanilla dedicated servers ignore it, so it is not decoded.
pub const CLIENT_CHANGE_DIFFICULTY_ID: i32 = 0x03;
/// Serverbound change_gamemode (F3+F4 switcher): a single varint mode.
pub const CLIENT_CHANGE_GAMEMODE_ID: i32 = 0x04;

pub const GAME_EVENT_START_RAINING: u8 = 1;
pub const GAME_EVENT_STOP_RAINING: u8 = 2;
pub const GAME_EVENT_CHANGE_GAME_MODE: u8 = 3;
pub const GAME_EVENT_RAIN_LEVEL: u8 = 7;
pub const GAME_EVENT_THUNDER_LEVEL: u8 = 8;
pub const GAME_EVENT_IMMEDIATE_RESPAWN: u8 = 11;

pub const ABILITY_INVULNERABLE: i8 = 0x01;
pub const ABILITY_FLYING: i8 = 0x02;
pub const ABILITY_ALLOW_FLYING: i8 = 0x04;
pub const ABILITY_INSTABUILD: i8 = 0x08;

/// Update Time: world age (i64), time of day (i64), tick day time (bool).
pub fn encode_update_time(world_age: i64, time_of_day: i64, tick_day_time: bool) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_i64(world_age);
    writer.put_i64(time_of_day);
    writer.put_bool(tick_day_time);
    writer.into_inner()
}

/// Game Event: event id (u8) followed by an f32 value.
/// Game Event 13: the client keeps its loading screen up until it gets this
/// event and the chunk the player stands in.
pub const GAME_EVENT_LEVEL_CHUNKS_LOAD_START: u8 = 13;

pub fn encode_game_event(event: u8, value: f32) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_u8(event);
    writer.put_f32(value);
    writer.into_inner()
}

/// Change Difficulty: 0 peaceful, 1 easy, 2 normal, 3 hard, plus the locked flag.
pub fn encode_change_difficulty(difficulty: u8, locked: bool) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_varint(i32::from(difficulty));
    writer.put_bool(locked);
    writer.into_inner()
}

/// Player Abilities with explicit flags (0x01 invulnerable, 0x02 flying,
/// 0x04 allow flying, 0x08 creative/instabuild).
pub fn encode_abilities_flags(flags: i8) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_i8(flags);
    writer.put_f32(0.05);
    writer.put_f32(0.1);
    writer.into_inner()
}

// ---- Multiplayer packets (protocol 774; ids verified against PrismarineJS minecraft-data 1.21.11) ----

pub const SERVER_SPAWN_ENTITY_ID: i32 = 0x01;
pub const SERVER_ANIMATION_ID: i32 = 0x02;
pub const SERVER_SYNC_ENTITY_POSITION_ID: i32 = 0x23;
pub const SERVER_EXPLOSION_ID: i32 = 0x24;
pub const SERVER_REL_ENTITY_MOVE_ID: i32 = 0x33;
pub const SERVER_ENTITY_MOVE_LOOK_ID: i32 = 0x34;
pub const SERVER_ENTITY_LOOK_ID: i32 = 0x36;
pub const SERVER_PLAYER_REMOVE_ID: i32 = 0x43;
pub const SERVER_PLAYER_INFO_ID: i32 = 0x44;
pub const SERVER_ENTITY_DESTROY_ID: i32 = 0x4b;
pub const SERVER_ENTITY_HEAD_ROTATION_ID: i32 = 0x51;
pub const SERVER_ENTITY_METADATA_ID: i32 = 0x61;
pub const SERVER_SET_EXPERIENCE_ID: i32 = 0x65;
pub const SERVER_SOUND_EFFECT_ID: i32 = 0x73;
pub const SERVER_SYSTEM_CHAT_ID: i32 = 0x77;
pub const CLIENT_ARM_ANIMATION_ID: i32 = 0x3c;

pub const SOUND_CATEGORY_MASTER: i32 = 0;
pub const SOUND_CATEGORY_BLOCKS: i32 = 4;
pub const SOUND_CATEGORY_HOSTILE: i32 = 5;
pub const SOUND_CATEGORY_NEUTRAL: i32 = 6;
pub const SOUND_CATEGORY_PLAYERS: i32 = 7;
pub const SOUND_CATEGORY_AMBIENT: i32 = 8;

/// `Pose` enum ordinals (`net.minecraft.world.entity.Pose`, protocol 774).
pub const ENTITY_POSE_STANDING: i32 = 0;
pub const ENTITY_POSE_SLEEPING: i32 = 2;
pub const ENTITY_POSE_CROUCHING: i32 = 5;

/// Registry id of `minecraft:player` in 1.21.11.
pub const PLAYER_ENTITY_TYPE: i32 = 155;

const PLAYER_INFO_ADD: u8 = 0x01;
const PLAYER_INFO_GAME_MODE: u8 = 0x04;
const PLAYER_INFO_LISTED: u8 = 0x08;
const PLAYER_INFO_LATENCY: u8 = 0x10;

/// Converts degrees to the protocol's 1/256 turn angle byte.
pub fn angle_byte(degrees: f32) -> i8 {
    ((degrees * 256.0 / 360.0).floor() as i32 & 0xff) as u8 as i8
}

/// Player Info Update with add_player + game mode + listed + latency for one player.
pub fn encode_player_info_add(
    uuid: uuid::Uuid,
    username: &str,
    properties: &[crate::login::ProfileProperty],
    game_mode: i32,
    latency_ms: i32,
) -> Result<Vec<u8>, CodecError> {
    let mut writer = PacketWriter::new();
    writer.put_u8(
        PLAYER_INFO_ADD | PLAYER_INFO_GAME_MODE | PLAYER_INFO_LISTED | PLAYER_INFO_LATENCY,
    );
    writer.put_varint(1);
    writer.put_uuid(uuid);
    writer.put_string(username, 16)?;
    writer.put_varint(properties.len() as i32);
    for property in properties {
        writer.put_string(&property.name, crate::MAX_STRING_CHARS)?;
        writer.put_string(&property.value, crate::MAX_STRING_CHARS)?;
        writer.put_bool(property.signature.is_some());
        if let Some(signature) = &property.signature {
            writer.put_string(signature, crate::MAX_STRING_CHARS)?;
        }
    }
    writer.put_varint(game_mode);
    writer.put_bool(true);
    writer.put_varint(latency_ms);
    Ok(writer.into_inner())
}

pub fn encode_player_info_remove(uuids: &[uuid::Uuid]) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_varint(uuids.len() as i32);
    for uuid in uuids {
        writer.put_uuid(*uuid);
    }
    writer.into_inner()
}

/// Player Info Update (`0x44`) updating only latency for one player.
pub fn encode_player_info_latency(uuid: uuid::Uuid, latency_ms: i32) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_u8(PLAYER_INFO_LATENCY);
    writer.put_varint(1);
    writer.put_uuid(uuid);
    writer.put_varint(latency_ms);
    writer.into_inner()
}

/// Player Info Update (`0x44`) updating only game mode for one player.
pub fn encode_player_info_game_mode(uuid: uuid::Uuid, game_mode: i32) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_u8(PLAYER_INFO_GAME_MODE);
    writer.put_varint(1);
    writer.put_uuid(uuid);
    writer.put_varint(game_mode);
    writer.into_inner()
}

/// Spawn Entity for a player (zero velocity).
pub fn encode_spawn_player(
    entity_id: i32,
    uuid: uuid::Uuid,
    x: f64,
    y: f64,
    z: f64,
    yaw: f32,
    pitch: f32,
) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_varint(entity_id);
    writer.put_uuid(uuid);
    writer.put_varint(PLAYER_ENTITY_TYPE);
    writer.put_f64(x);
    writer.put_f64(y);
    writer.put_f64(z);
    writer.put_u8(0); // lpVec3 zero velocity
    writer.put_i8(angle_byte(pitch));
    writer.put_i8(angle_byte(yaw));
    writer.put_i8(angle_byte(yaw)); // head yaw
    writer.put_varint(0);
    writer.into_inner()
}

pub fn encode_remove_entities(entity_ids: &[i32]) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_varint(entity_ids.len() as i32);
    for id in entity_ids {
        writer.put_varint(*id);
    }
    writer.into_inner()
}

/// Update Entity Position; deltas are in 1/4096 block units.
pub fn encode_entity_position(entity_id: i32, dx: i16, dy: i16, dz: i16, on_ground: bool) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_varint(entity_id);
    writer.put_i16(dx);
    writer.put_i16(dy);
    writer.put_i16(dz);
    writer.put_bool(on_ground);
    writer.into_inner()
}

pub fn encode_entity_position_rotation(
    entity_id: i32,
    dx: i16,
    dy: i16,
    dz: i16,
    yaw: f32,
    pitch: f32,
    on_ground: bool,
) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_varint(entity_id);
    writer.put_i16(dx);
    writer.put_i16(dy);
    writer.put_i16(dz);
    writer.put_i8(angle_byte(yaw));
    writer.put_i8(angle_byte(pitch));
    writer.put_bool(on_ground);
    writer.into_inner()
}

pub fn encode_entity_rotation(entity_id: i32, yaw: f32, pitch: f32, on_ground: bool) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_varint(entity_id);
    writer.put_i8(angle_byte(yaw));
    writer.put_i8(angle_byte(pitch));
    writer.put_bool(on_ground);
    writer.into_inner()
}

pub fn encode_head_rotation(entity_id: i32, yaw: f32) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_varint(entity_id);
    writer.put_i8(angle_byte(yaw));
    writer.into_inner()
}

/// Synchronize Entity Position (absolute teleport, zero velocity).
pub fn encode_entity_sync_position(
    entity_id: i32,
    x: f64,
    y: f64,
    z: f64,
    yaw: f32,
    pitch: f32,
    on_ground: bool,
) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_varint(entity_id);
    writer.put_f64(x);
    writer.put_f64(y);
    writer.put_f64(z);
    writer.put_f64(0.0);
    writer.put_f64(0.0);
    writer.put_f64(0.0);
    writer.put_f32(yaw);
    writer.put_f32(pitch);
    writer.put_bool(on_ground);
    writer.into_inner()
}

/// Entity Animation. 0 = swing main arm, 3 = swing offhand.
pub fn encode_entity_animation(entity_id: i32, animation: u8) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_varint(entity_id);
    writer.put_u8(animation);
    writer.into_inner()
}

/// Decodes the client Swing Arm packet, returning the hand (0 main, 1 off).
pub fn decode_arm_animation(payload: &[u8]) -> Result<i32, CodecError> {
    let mut reader = PacketReader::new(payload);
    let hand = reader.read_varint()?;
    reader.finish()?;
    if !(0..=1).contains(&hand) {
        return Err(CodecError::InvalidValue("invalid hand"));
    }
    Ok(hand)
}

/// Set Entity Metadata with the entity flags byte (index 0) and pose (index 6).
pub fn encode_entity_pose_metadata(entity_id: i32, sneaking: bool, sprinting: bool) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_varint(entity_id);
    let mut flags = 0_i8;
    if sneaking {
        flags |= 0x02;
    }
    if sprinting {
        flags |= 0x08;
    }
    writer.put_u8(0);
    writer.put_varint(0); // byte
    writer.put_i8(flags);
    writer.put_u8(6);
    writer.put_varint(20); // pose
    writer.put_varint(if sneaking { ENTITY_POSE_CROUCHING } else { ENTITY_POSE_STANDING });
    writer.put_u8(0xff);
    writer.into_inner()
}

/// Set Entity Metadata (`0x61`) updating entity flags (index 0), pose (index 6),
/// and `LivingEntity` `sleeping_pos` (index 14, serializer 11 = `optional_block_pos`).
pub fn encode_entity_sleeping_metadata(
    entity_id: i32,
    sleeping_pos: Option<(i32, i32, i32)>,
    sneaking: bool,
    sprinting: bool,
) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_varint(entity_id);
    let mut flags = 0_i8;
    if sneaking && sleeping_pos.is_none() {
        flags |= 0x02;
    }
    if sprinting && sleeping_pos.is_none() {
        flags |= 0x08;
    }
    writer.put_u8(0);
    writer.put_varint(0); // byte
    writer.put_i8(flags);
    writer.put_u8(6);
    writer.put_varint(20); // pose
    let pose = if sleeping_pos.is_some() {
        ENTITY_POSE_SLEEPING
    } else if sneaking {
        ENTITY_POSE_CROUCHING
    } else {
        ENTITY_POSE_STANDING
    };
    writer.put_varint(pose);
    writer.put_u8(14);
    writer.put_varint(11); // optional_block_pos
    match sleeping_pos {
        Some((x, y, z)) => {
            writer.put_bool(true);
            writer.put_position(x, y, z);
        }
        None => writer.put_bool(false),
    }
    writer.put_u8(0xff);
    writer.into_inner()
}

/// Set Experience (`0x65`, `experience` in protocol.json 1.21.11):
/// `experienceBar` (`f32`), `level` (`varint`), `totalExperience` (`varint`).
pub fn encode_set_experience(bar: f32, level: i32, total_experience: i32) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_f32(bar.clamp(0.0, 1.0));
    writer.put_varint(level.max(0));
    writer.put_varint(total_experience.max(0));
    writer.into_inner()
}

/// Sound Effect (`0x73`, `sound_effect` in protocol.json 1.21.11) using the
/// inline `ItemSoundHolder` (`0` + `soundName` string + `fixedRange: false`).
/// Coordinates are fixed-point in 1/8 block units.
#[allow(clippy::too_many_arguments)]
pub fn encode_sound_effect(
    sound_name: &str,
    category: i32,
    x: f64,
    y: f64,
    z: f64,
    volume: f32,
    pitch: f32,
    seed: i64,
) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_varint(0); // ItemSoundHolder: inline ItemSoundEvent
    writer
        .put_string(sound_name, crate::MAX_STRING_CHARS)
        .expect("valid sound identifier");
    writer.put_bool(false); // fixedRange: None (default attenuation)
    writer.put_varint(category);
    writer.put_i32((x * 8.0) as i32);
    writer.put_i32((y * 8.0) as i32);
    writer.put_i32((z * 8.0) as i32);
    writer.put_f32(volume);
    writer.put_f32(pitch);
    writer.put_i64(seed);
    writer.into_inner()
}

/// Modified UTF-8 as required by NBT strings.
fn modified_utf8(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    for unit in text.encode_utf16() {
        match unit {
            0x0001..=0x007f => out.push(unit as u8),
            0x0000 | 0x0080..=0x07ff => {
                out.push(0xc0 | (unit >> 6) as u8);
                out.push(0x80 | (unit & 0x3f) as u8);
            }
            _ => {
                out.push(0xe0 | (unit >> 12) as u8);
                out.push(0x80 | ((unit >> 6) & 0x3f) as u8);
                out.push(0x80 | (unit & 0x3f) as u8);
            }
        }
    }
    out
}

/// System Chat Message with a plain text component (a bare NBT string tag).
pub fn encode_system_chat(text: &str, action_bar: bool) -> Vec<u8> {
    let encoded = modified_utf8(text);
    let length = encoded.len().min(u16::MAX as usize);
    let mut writer = PacketWriter::new();
    writer.put_u8(8);
    writer.put_u16(length as u16);
    writer.put_bytes(&encoded[..length]);
    writer.put_bool(action_bar);
    writer.into_inner()
}

/// System Chat Message with an already NBT-encoded (network format) component.
pub fn encode_system_chat_nbt(component_nbt: &[u8], action_bar: bool) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_bytes(component_nbt);
    writer.put_bool(action_bar);
    writer.into_inner()
}

#[cfg(test)]
mod multiplayer_tests {
    use super::*;
    use crate::login::ProfileProperty;

    #[test]
    fn angle_bytes_wrap() {
        assert_eq!(angle_byte(0.0), 0);
        assert_eq!(angle_byte(90.0), 64);
        assert_eq!(angle_byte(180.0), -128);
        assert_eq!(angle_byte(-90.0), -64);
        assert_eq!(angle_byte(360.0), 0);
    }

    #[test]
    fn player_info_add_layout() {
        let uuid = uuid::Uuid::from_u128(1);
        let props = [ProfileProperty {
            name: "textures".into(),
            value: "v".into(),
            signature: Some("s".into()),
        }];
        let bytes = encode_player_info_add(uuid, "Bob", &props, 1, 0).unwrap();
        let mut expected = vec![0x1d, 1];
        expected.extend_from_slice(uuid.as_bytes());
        expected.extend_from_slice(&[3, 66, 111, 98, 1, 8]);
        expected.extend_from_slice(b"textures");
        expected.extend_from_slice(&[1, 118, 1, 1, 115, 1, 1, 0]);
        assert_eq!(bytes, expected);
    }

    #[test]
    fn spawn_and_remove_layout() {
        let uuid = uuid::Uuid::from_u128(2);
        let bytes = encode_spawn_player(5, uuid, 1.0, 2.0, 3.0, 90.0, 0.0);
        assert_eq!(bytes[0], 5);
        assert_eq!(&bytes[1..17], uuid.as_bytes());
        assert_eq!(bytes[17..19], [0x9b, 0x01]); // varint 155
        assert_eq!(bytes[19..27], 1.0_f64.to_be_bytes());
        assert_eq!(bytes[43], 0); // zero velocity
        assert_eq!(bytes[44..47], [0, 64, 64]);
        assert_eq!(bytes[47], 0);
        assert_eq!(bytes.len(), 48);
        assert_eq!(encode_remove_entities(&[5, 300]), vec![2, 5, 0xac, 0x02]);
        assert_eq!(
            encode_player_info_remove(&[uuid]),
            [&[1u8][..], uuid.as_bytes()].concat()
        );
    }

    #[test]
    fn movement_packet_layouts() {
        assert_eq!(
            encode_entity_position(1, 4096, -1, 0, true),
            vec![1, 0x10, 0x00, 0xff, 0xff, 0, 0, 1]
        );
        assert_eq!(
            encode_entity_position_rotation(1, 0, 0, 0, 90.0, 0.0, false),
            vec![1, 0, 0, 0, 0, 0, 0, 64, 0, 0]
        );
        assert_eq!(encode_entity_rotation(1, 180.0, 0.0, true), vec![1, 0x80, 0, 1]);
        assert_eq!(encode_head_rotation(1, 90.0), vec![1, 64]);
        let sync = encode_entity_sync_position(1, 1.0, 2.0, 3.0, 0.0, 0.0, true);
        assert_eq!(sync.len(), 1 + 48 + 8 + 1);
        assert_eq!(encode_entity_animation(7, 0), vec![7, 0]);
    }

    #[test]
    fn arm_animation_and_metadata() {
        assert_eq!(decode_arm_animation(&[0]).unwrap(), 0);
        assert!(decode_arm_animation(&[2]).is_err());
        assert!(decode_arm_animation(&[0, 0]).is_err());
        assert_eq!(
            encode_entity_pose_metadata(3, true, false),
            vec![3, 0, 0, 0x02, 6, 20, 5, 0xff]
        );
    }

    #[test]
    fn system_chat_layout() {
        assert_eq!(encode_system_chat("hi", false), vec![8, 0, 2, 104, 105, 0]);
        assert_eq!(modified_utf8("\0"), vec![0xc0, 0x80]);
        assert_eq!(encode_system_chat_nbt(&[8, 0, 0], true), vec![8, 0, 0, 1]);
    }
}

// ---------------------------------------------------------------------------
// Containers / inventory windows (protocol 774; ids from PrismarineJS
// minecraft-data pc/1.21.11/protocol.json)
// ---------------------------------------------------------------------------

pub const SERVER_CONTAINER_CLOSE_ID: i32 = 0x11;
pub const SERVER_SET_CONTAINER_CONTENT_ID: i32 = 0x12;
pub const SERVER_SET_CONTAINER_SLOT_ID: i32 = 0x14;
pub const SERVER_OPEN_SCREEN_ID: i32 = 0x39;
pub const SERVER_SET_CURSOR_ITEM_ID: i32 = 0x5e;
pub const CLIENT_CONTAINER_CLICK_ID: i32 = 0x11;
pub const CLIENT_CONTAINER_CLOSE_ID: i32 = 0x12;
pub const CLIENT_SET_CREATIVE_SLOT_ID: i32 = 0x37;
/// Menu type registry ids (vanilla registration order).
pub const MENU_GENERIC_9X3: i32 = 2;
/// `generic_3x3` (dispenser, dropper) and `hopper`, vanilla registration order.
pub const MENU_GENERIC_3X3: i32 = 6;
pub const MENU_HOPPER: i32 = 16;
pub const MENU_ANVIL: i32 = 8;
/// `brewing_stand` (index 11 of the jar's MenuType registration order).
pub const MENU_BREWING_STAND: i32 = 11;
pub const MENU_ENCHANTMENT: i32 = 13;
pub const MENU_GRINDSTONE: i32 = 15;
/// Container Button Click (enchanting table option): window id, button id.
pub const CLIENT_ENCHANT_ITEM_ID: i32 = 0x10;
/// Rename Item (anvil text field): string.
pub const CLIENT_NAME_ITEM_ID: i32 = 0x2f;
pub const MENU_CRAFTING: i32 = 12;
pub const MENU_BLAST_FURNACE: i32 = 10;
pub const MENU_FURNACE: i32 = 14;
pub const MENU_SMOKER: i32 = 22;
/// Set Container Property (`craft_progress_bar` in protocol.json).
pub const SERVER_SET_CONTAINER_PROPERTY_ID: i32 = 0x13;

/// Set Container Property: window id (varint), property (i16), value (i16).
/// Furnaces: 0 lit time left, 1 lit duration, 2 cook progress, 3 cook total.
pub fn encode_container_property(window_id: i32, property: i16, value: i16) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_varint(window_id);
    writer.put_i16(property);
    writer.put_i16(value);
    writer.into_inner()
}

const MAX_CLICK_CHANGED_SLOTS: usize = 128;
const MAX_HASHED_COMPONENTS: usize = 256;

/// Item as sent by the client in a click (1.21.5+ hashed slot): components
/// are only represented by hashes, so only their number is kept.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HashedStack {
    pub item_id: i32,
    pub count: i32,
    pub components: usize,
    pub removed_components: usize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ContainerClick {
    pub window_id: i32,
    pub state_id: i32,
    pub slot: i16,
    pub button: i8,
    pub mode: i32,
    pub changed: Vec<(i16, Option<HashedStack>)>,
    pub cursor: Option<HashedStack>,
}

fn read_hashed_stack(reader: &mut PacketReader<'_>) -> Result<Option<HashedStack>, CodecError> {
    if !reader.read_bool()? {
        return Ok(None);
    }
    let item_id = reader.read_varint()?;
    let count = reader.read_varint()?;
    let components = reader.read_varint()?;
    if !(0..=MAX_HASHED_COMPONENTS as i32).contains(&components) {
        return Err(CodecError::InvalidValue("invalid hashed component count"));
    }
    for _ in 0..components {
        reader.read_varint()?;
        reader.read_i32()?;
    }
    let removed = reader.read_varint()?;
    if !(0..=MAX_HASHED_COMPONENTS as i32).contains(&removed) {
        return Err(CodecError::InvalidValue("invalid removed component count"));
    }
    for _ in 0..removed {
        reader.read_varint()?;
    }
    Ok(Some(HashedStack {
        item_id,
        count,
        components: components as usize,
        removed_components: removed as usize,
    }))
}

impl ContainerClick {
    pub fn decode(payload: &[u8]) -> Result<Self, CodecError> {
        let mut reader = PacketReader::new(payload);
        let window_id = reader.read_varint()?;
        let state_id = reader.read_varint()?;
        let slot = reader.read_i16()?;
        let button = reader.read_i8()?;
        let mode = reader.read_varint()?;
        let count = reader.read_varint()?;
        if !(0..=MAX_CLICK_CHANGED_SLOTS as i32).contains(&count) {
            return Err(CodecError::InvalidValue("too many changed slots"));
        }
        let mut changed = Vec::with_capacity(count as usize);
        for _ in 0..count {
            let location = reader.read_i16()?;
            changed.push((location, read_hashed_stack(&mut reader)?));
        }
        let cursor = read_hashed_stack(&mut reader)?;
        reader.finish()?;
        if !(0..=6).contains(&mode) {
            return Err(CodecError::InvalidValue("invalid container click mode"));
        }
        Ok(Self {
            window_id,
            state_id,
            slot,
            button,
            mode,
            changed,
            cursor,
        })
    }
}

pub fn decode_container_close(payload: &[u8]) -> Result<i32, CodecError> {
    let mut reader = PacketReader::new(payload);
    let window_id = reader.read_varint()?;
    reader.finish()?;
    Ok(window_id)
}

/// Set Creative Mode Slot. `item` is `None` for an empty slot. Components are
/// length-prefixed ("untrusted"); the ones the server tracks (damage,
/// enchantments, stored enchantments, repair cost, custom name) are parsed
/// into `meta`, all others are ignored (`had_components`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CreativeSlot {
    pub slot: i16,
    pub item: Option<(i32, i32)>,
    pub had_components: bool,
    pub meta: crate::slot::SlotMeta,
}

impl CreativeSlot {
    pub fn decode(payload: &[u8]) -> Result<Self, CodecError> {
        let mut reader = PacketReader::new(payload);
        let slot = reader.read_i16()?;
        let count = reader.read_varint()?;
        if count <= 0 {
            reader.finish()?;
            return Ok(Self {
                slot,
                item: None,
                had_components: false,
                meta: Default::default(),
            });
        }
        let item_id = reader.read_varint()?;
        let added = reader.read_varint()?;
        let removed = reader.read_varint()?;
        if added < 0 || removed < 0 {
            return Err(CodecError::InvalidValue("invalid component count"));
        }
        let had_components = added > 0 || removed > 0;
        let mut meta = crate::slot::SlotMeta::default();
        if added == 0 {
            for _ in 0..removed {
                reader.read_varint()?;
            }
            reader.finish()?;
        } else if added <= 64 {
            // Best effort: components are `type, length, data`; stop at the
            // first thing that does not parse and keep what was understood.
            for _ in 0..added {
                let Ok(component) = reader.read_varint() else { break };
                let Ok(data) = reader.read_byte_array(4096) else { break };
                if crate::slot::apply_component(&mut meta, component, &data).is_err() {
                    break;
                }
            }
        }
        Ok(Self {
            slot,
            item: Some((item_id, count)),
            had_components,
            meta,
        })
    }
}

fn put_slot(writer: &mut PacketWriter, item_id: u32, count: u8) {
    if count == 0 || item_id == 0 {
        writer.put_varint(0);
    } else {
        writer.put_varint(i32::from(count));
        writer.put_varint(item_id as i32);
        writer.put_varint(0);
        writer.put_varint(0);
    }
}

pub fn encode_container_content(
    window_id: i32,
    state_id: i32,
    items: &[(u32, u8)],
    carried: (u32, u8),
) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_varint(window_id);
    writer.put_varint(state_id);
    writer.put_varint(items.len() as i32);
    for &(item_id, count) in items {
        put_slot(&mut writer, item_id, count);
    }
    put_slot(&mut writer, carried.0, carried.1);
    writer.into_inner()
}

pub fn encode_container_slot(window_id: i32, state_id: i32, slot: i16, item: (u32, u8)) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_varint(window_id);
    writer.put_varint(state_id);
    writer.put_i16(slot);
    put_slot(&mut writer, item.0, item.1);
    writer.into_inner()
}

pub fn encode_cursor_item(item: (u32, u8)) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    put_slot(&mut writer, item.0, item.1);
    writer.into_inner()
}

/// Open Screen; the title is a plain-string text component (network NBT).
pub fn encode_open_screen(window_id: i32, menu_type: i32, title: &str) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_varint(window_id);
    writer.put_varint(menu_type);
    writer.put_u8(8);
    writer.put_u16(title.len() as u16);
    writer.put_bytes(title.as_bytes());
    writer.into_inner()
}

pub fn encode_container_close(window_id: i32) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_varint(window_id);
    writer.into_inner()
}

#[cfg(test)]
mod container_tests {
    use super::*;

    #[test]
    fn decodes_container_click_with_hashed_slots() {
        let mut writer = PacketWriter::new();
        writer.put_varint(0);
        writer.put_varint(5);
        writer.put_i16(36);
        writer.put_i8(0);
        writer.put_varint(0);
        writer.put_varint(2);
        writer.put_i16(36);
        writer.put_bool(false);
        writer.put_i16(37);
        writer.put_bool(true);
        writer.put_varint(28);
        writer.put_varint(3);
        writer.put_varint(1);
        writer.put_varint(1);
        writer.put_i32(0x1234);
        writer.put_varint(0);
        writer.put_bool(false);
        let click = ContainerClick::decode(&writer.into_inner()).unwrap();
        assert_eq!(click.state_id, 5);
        assert_eq!(click.slot, 36);
        assert_eq!(click.changed.len(), 2);
        assert_eq!(click.changed[0], (36, None));
        assert_eq!(click.changed[1].1.unwrap().item_id, 28);
        assert_eq!(click.changed[1].1.unwrap().components, 1);
        assert_eq!(click.cursor, None);
    }

    #[test]
    fn slot_encoding_has_count_id_and_empty_component_lists() {
        let packet = encode_container_slot(0, 1, 36, (28, 3));
        assert_eq!(packet, vec![0, 1, 0, 36, 3, 28, 0, 0]);
        let packet = encode_cursor_item((0, 0));
        assert_eq!(packet, vec![0]);
        let content = encode_container_content(2, 0, &[(28, 1), (0, 0)], (35, 64));
        assert_eq!(content, vec![2, 0, 2, 1, 28, 0, 0, 0, 64, 35, 0, 0]);
    }

    #[test]
    fn decodes_creative_slot_and_drops_components() {
        let mut writer = PacketWriter::new();
        writer.put_i16(36);
        writer.put_varint(64);
        writer.put_varint(1);
        writer.put_varint(0);
        writer.put_varint(0);
        let slot = CreativeSlot::decode(&writer.into_inner()).unwrap();
        assert_eq!(slot.item, Some((1, 64)));
        assert!(!slot.had_components);
        let mut writer = PacketWriter::new();
        writer.put_i16(36);
        writer.put_varint(1);
        writer.put_varint(1);
        writer.put_varint(1);
        writer.put_varint(0);
        writer.put_varint(6);
        writer.put_bytes(&[1, 2, 3]);
        let slot = CreativeSlot::decode(&writer.into_inner()).unwrap();
        assert!(slot.had_components);
        let mut writer = PacketWriter::new();
        writer.put_i16(-1);
        writer.put_varint(0);
        assert_eq!(CreativeSlot::decode(&writer.into_inner()).unwrap().item, None);
    }
}

// ---------------------------------------------------------------------------
// Chat, server data, disconnect and tab list packets (protocol 774; ids
// verified against PrismarineJS minecraft-data data/pc/1.21.11/protocol.json)
// ---------------------------------------------------------------------------

pub const CLIENT_MESSAGE_ACKNOWLEDGEMENT_ID: i32 = 0x05;
pub const CLIENT_CHAT_MESSAGE_ID: i32 = 0x08;
pub const CLIENT_CHAT_SESSION_UPDATE_ID: i32 = 0x09;

pub const SERVER_DISCONNECT_ID: i32 = 0x20;
pub const SERVER_SERVER_DATA_ID: i32 = 0x54;
pub const SERVER_TAB_LIST_ID: i32 = 0x78;

pub const MAX_CHAT_MESSAGE_CHARS: usize = 256;
const CHAT_SIGNATURE_LEN: usize = 256;
const CHAT_ACK_BITSET_LEN: usize = 3;
const MAX_CHAT_PUBLIC_KEY_BYTES: usize = 1024;
const MAX_CHAT_KEY_SIGNATURE_BYTES: usize = 4096;

fn read_fixed<const N: usize>(reader: &mut PacketReader<'_>) -> Result<[u8; N], CodecError> {
    let mut bytes = [0u8; N];
    for byte in &mut bytes {
        *byte = reader.read_u8()?;
    }
    Ok(bytes)
}

/// Serverbound Chat Message (`0x08` in protocol 774).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChatMessage {
    pub message: String,
    pub timestamp: i64,
    pub salt: i64,
    pub signature: Option<[u8; CHAT_SIGNATURE_LEN]>,
    pub message_count: i32,
    pub acknowledged: [u8; CHAT_ACK_BITSET_LEN],
    pub checksum: u8,
}

impl ChatMessage {
    pub fn decode(payload: &[u8]) -> Result<Self, CodecError> {
        let mut reader = PacketReader::new(payload);
        let message = reader.read_string(MAX_CHAT_MESSAGE_CHARS)?;
        let timestamp = reader.read_i64()?;
        let salt = reader.read_i64()?;
        let signature = if reader.read_bool()? {
            Some(read_fixed::<CHAT_SIGNATURE_LEN>(&mut reader)?)
        } else {
            None
        };
        let message_count = reader.read_varint()?;
        if message_count < 0 {
            return Err(CodecError::InvalidValue("negative chat message count"));
        }
        let acknowledged = read_fixed::<CHAT_ACK_BITSET_LEN>(&mut reader)?;
        let checksum = reader.read_u8()?;
        reader.finish()?;
        Ok(Self {
            message,
            timestamp,
            salt,
            signature,
            message_count,
            acknowledged,
            checksum,
        })
    }
}

/// Serverbound Player Session / Chat Session Update (`0x09` in protocol 774).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChatSessionUpdate {
    pub session_id: uuid::Uuid,
    pub expires_at: i64,
    pub public_key: Vec<u8>,
    pub key_signature: Vec<u8>,
}

impl ChatSessionUpdate {
    pub fn decode(payload: &[u8]) -> Result<Self, CodecError> {
        let mut reader = PacketReader::new(payload);
        let session_id = reader.read_uuid()?;
        let expires_at = reader.read_i64()?;
        let public_key = reader.read_byte_array(MAX_CHAT_PUBLIC_KEY_BYTES)?;
        let key_signature = reader.read_byte_array(MAX_CHAT_KEY_SIGNATURE_BYTES)?;
        reader.finish()?;
        Ok(Self {
            session_id,
            expires_at,
            public_key,
            key_signature,
        })
    }
}

/// Serverbound Message Acknowledgment (`0x05` in protocol 774).
pub fn decode_message_acknowledgement(payload: &[u8]) -> Result<i32, CodecError> {
    let mut reader = PacketReader::new(payload);
    let count = reader.read_varint()?;
    reader.finish()?;
    if count < 0 {
        return Err(CodecError::InvalidValue("negative chat acknowledgement count"));
    }
    Ok(count)
}

/// Play-state Disconnect (`0x20`) with a network-NBT reason text component.
pub fn encode_disconnect_nbt(reason_nbt: &[u8]) -> Vec<u8> {
    reason_nbt.to_vec()
}

/// Death Combat Event (`0x42`) with a network-NBT message text component.
pub fn encode_death_nbt(player_id: i32, message_nbt: &[u8]) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_varint(player_id);
    writer.put_bytes(message_nbt);
    writer.into_inner()
}

/// Server Data (`0x54`): MOTD as network NBT plus optional PNG icon bytes.
/// Note: in 1.21.11 (protocol 774), `enforcesSecureChat` lives in Play Login (`0x30`).
pub fn encode_server_data(motd_nbt: &[u8], icon: Option<&[u8]>) -> Result<Vec<u8>, CodecError> {
    let mut writer = PacketWriter::new();
    writer.put_bytes(motd_nbt);
    writer.put_bool(icon.is_some());
    if let Some(icon_bytes) = icon {
        writer.put_byte_array(icon_bytes)?;
    }
    Ok(writer.into_inner())
}

/// Set Tab List Header And Footer (`0x78`): two network-NBT text components.
pub fn encode_tab_list_header_footer(header_nbt: &[u8], footer_nbt: &[u8]) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_bytes(header_nbt);
    writer.put_bytes(footer_nbt);
    writer.into_inner()
}

#[cfg(test)]
mod chat_tests {
    use super::*;

    #[test]
    fn decodes_unsigned_and_signed_chat_message() {
        let mut writer = PacketWriter::new();
        writer.put_string("hello world", MAX_CHAT_MESSAGE_CHARS).unwrap();
        writer.put_i64(1_700_000_000_000);
        writer.put_i64(42);
        writer.put_bool(false);
        writer.put_varint(3);
        writer.put_bytes(&[0x01, 0x02, 0x03]);
        writer.put_u8(0x7f);

        let decoded = ChatMessage::decode(&writer.into_inner()).unwrap();
        assert_eq!(decoded.message, "hello world");
        assert_eq!(decoded.timestamp, 1_700_000_000_000);
        assert_eq!(decoded.salt, 42);
        assert_eq!(decoded.signature, None);
        assert_eq!(decoded.message_count, 3);
        assert_eq!(decoded.acknowledged, [0x01, 0x02, 0x03]);
        assert_eq!(decoded.checksum, 0x7f);

        let sig = [0xab_u8; 256];
        let mut signed = PacketWriter::new();
        signed.put_string("signed", MAX_CHAT_MESSAGE_CHARS).unwrap();
        signed.put_i64(10);
        signed.put_i64(-99);
        signed.put_bool(true);
        signed.put_bytes(&sig);
        signed.put_varint(0);
        signed.put_bytes(&[0, 0, 0]);
        signed.put_u8(1);

        let decoded = ChatMessage::decode(&signed.into_inner()).unwrap();
        assert_eq!(decoded.signature, Some(sig));
        assert_eq!(decoded.salt, -99);
    }

    #[test]
    fn rejects_overlong_and_malformed_chat_message() {
        let long_msg = "a".repeat(257);
        let mut writer = PacketWriter::new();
        writer.put_string(&long_msg, 300).unwrap();
        writer.put_i64(0);
        writer.put_i64(0);
        writer.put_bool(false);
        writer.put_varint(0);
        writer.put_bytes(&[0, 0, 0]);
        writer.put_u8(0);
        assert!(matches!(
            ChatMessage::decode(&writer.into_inner()),
            Err(CodecError::StringTooLong(_, 256))
        ));

        let mut negative_count = PacketWriter::new();
        negative_count.put_string("ok", 256).unwrap();
        negative_count.put_i64(0);
        negative_count.put_i64(0);
        negative_count.put_bool(false);
        negative_count.put_varint(-1);
        negative_count.put_bytes(&[0, 0, 0]);
        negative_count.put_u8(0);
        assert!(matches!(
            ChatMessage::decode(&negative_count.into_inner()),
            Err(CodecError::InvalidValue(_))
        ));
    }

    #[test]
    fn decodes_chat_session_update_and_message_ack() {
        let session_id = uuid::Uuid::from_u128(0xdead_beef);
        let mut writer = PacketWriter::new();
        writer.put_uuid(session_id);
        writer.put_i64(999_999);
        writer.put_byte_array(&[1, 2, 3, 4]).unwrap();
        writer.put_byte_array(&[5, 6]).unwrap();
        let session = ChatSessionUpdate::decode(&writer.into_inner()).unwrap();
        assert_eq!(session.session_id, session_id);
        assert_eq!(session.expires_at, 999_999);
        assert_eq!(session.public_key, vec![1, 2, 3, 4]);
        assert_eq!(session.key_signature, vec![5, 6]);

        let mut ack = PacketWriter::new();
        ack.put_varint(5);
        assert_eq!(decode_message_acknowledgement(&ack.into_inner()).unwrap(), 5);

        let mut bad_ack = PacketWriter::new();
        bad_ack.put_varint(-1);
        assert!(decode_message_acknowledgement(&bad_ack.into_inner()).is_err());
    }

    #[test]
    fn encodes_server_data_tab_list_and_latency() {
        let data = encode_server_data(&[10, 0], None).unwrap();
        assert_eq!(data, vec![10, 0, 0]);

        let data_with_icon = encode_server_data(&[10, 0], Some(&[0x89, 0x50])).unwrap();
        assert_eq!(data_with_icon, vec![10, 0, 1, 2, 0x89, 0x50]);

        let tab = encode_tab_list_header_footer(&[8, 0, 1, b'H'], &[8, 0, 1, b'F']);
        assert_eq!(tab, vec![8, 0, 1, b'H', 8, 0, 1, b'F']);

        let uuid = uuid::Uuid::from_u128(7);
        let latency = encode_player_info_latency(uuid, 42);
        let mut expected = vec![PLAYER_INFO_LATENCY, 1];
        expected.extend_from_slice(uuid.as_bytes());
        expected.push(42);
        assert_eq!(latency, expected);
    }
}

// ---------------------------------------------------------------------------
// Command, tab completion, and entity status packets (protocol 774; ids and
// layouts verified against PrismarineJS minecraft-data pc/1.21.11/protocol.json)
// ---------------------------------------------------------------------------

pub const CLIENT_CHAT_COMMAND_ID: i32 = 0x06;
pub const CLIENT_CHAT_COMMAND_SIGNED_ID: i32 = 0x07;
pub const CLIENT_TAB_COMPLETE_ID: i32 = 0x0e;

pub const SERVER_CLEAR_TITLES_ID: i32 = 0x0e;
pub const SERVER_TAB_COMPLETE_ID: i32 = 0x0f;
pub const SERVER_DECLARE_COMMANDS_ID: i32 = 0x10;
pub const SERVER_ENTITY_STATUS_ID: i32 = 0x22;
pub const SERVER_REMOVE_ENTITY_EFFECT_ID: i32 = 0x4c;
pub const SERVER_ACTION_BAR_ID: i32 = 0x55;
pub const SERVER_SET_TITLE_SUBTITLE_ID: i32 = 0x6e;
pub const SERVER_SET_TITLE_TEXT_ID: i32 = 0x70;
pub const SERVER_SET_TITLE_TIME_ID: i32 = 0x71;
pub const SERVER_ENTITY_UPDATE_ATTRIBUTES_ID: i32 = 0x81;
pub const SERVER_ENTITY_EFFECT_ID: i32 = 0x82;

pub const EFFECT_FLAG_AMBIENT: u8 = 0x01;
pub const EFFECT_FLAG_SHOW_PARTICLES: u8 = 0x02;
pub const EFFECT_FLAG_SHOW_ICON: u8 = 0x04;

/// Attribute registry id for `generic.movement_speed` (protocol 774).
pub const ATTRIBUTE_MOVEMENT_SPEED: i32 = 22;

/// Entity Effect (`0x82`, protocol 774): applies/updates a mob effect on an entity.
/// `effect_id` is the 0-based `minecraft:mob_effect` registry id.
pub fn encode_entity_effect(
    entity_id: i32,
    effect_id: i32,
    amplifier: i32,
    duration: i32,
    flags: u8,
) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_varint(entity_id);
    writer.put_varint(effect_id);
    writer.put_varint(amplifier);
    writer.put_varint(duration);
    writer.put_u8(flags);
    writer.into_inner()
}

/// Remove Entity Effect (`0x4c`, protocol 774).
pub fn encode_remove_entity_effect(entity_id: i32, effect_id: i32) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_varint(entity_id);
    writer.put_varint(effect_id);
    writer.into_inner()
}

/// Update Attributes (`0x81`, protocol 774).
/// Each attribute is `(key, base_value, modifiers)` where each modifier is
/// `(id_resource_location, amount, operation)`.
pub fn encode_entity_attributes(
    entity_id: i32,
    attributes: &[(i32, f64, &[(&str, f64, i8)])],
) -> Result<Vec<u8>, CodecError> {
    let mut writer = PacketWriter::new();
    writer.put_varint(entity_id);
    writer.put_varint(attributes.len() as i32);
    for &(key, base_value, modifiers) in attributes {
        writer.put_varint(key);
        writer.put_f64(base_value);
        writer.put_varint(modifiers.len() as i32);
        for &(id, amount, operation) in modifiers {
            writer.put_string(id, crate::MAX_STRING_CHARS)?;
            writer.put_f64(amount);
            writer.put_i8(operation);
        }
    }
    Ok(writer.into_inner())
}

/// Clear Titles (`0x0e`, protocol 774): `reset = true` also resets fade/stay timings.
pub fn encode_clear_titles(reset: bool) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_bool(reset);
    writer.into_inner()
}

/// Set Title Text (`0x70`, protocol 774): anonymous NBT text component.
pub fn encode_set_title_text(component_nbt: &[u8]) -> Vec<u8> {
    component_nbt.to_vec()
}

/// Set Subtitle Text (`0x6e`, protocol 774): anonymous NBT text component.
pub fn encode_set_title_subtitle(component_nbt: &[u8]) -> Vec<u8> {
    component_nbt.to_vec()
}

/// Set Action Bar Text (`0x55`, protocol 774): anonymous NBT text component.
pub fn encode_action_bar(component_nbt: &[u8]) -> Vec<u8> {
    component_nbt.to_vec()
}

/// Set Titles Animation Times (`0x71`, protocol 774): fadeIn, stay, fadeOut in ticks.
pub fn encode_set_title_time(fade_in: i32, stay: i32, fade_out: i32) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_i32(fade_in);
    writer.put_i32(stay);
    writer.put_i32(fade_out);
    writer.into_inner()
}

/// Unload Chunk (`0x25`, protocol 774): `chunkZ` (`i32`) followed by `chunkX` (`i32`)
/// (matches vanilla `ChunkPos.asLong(x, z)` big-endian order).
pub fn encode_unload_chunk(chunk_x: i32, chunk_z: i32) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_i32(chunk_z);
    writer.put_i32(chunk_x);
    writer.into_inner()
}

/// Set Chunk Cache Radius / Update View Distance (`0x5d`, protocol 774).
pub fn encode_update_view_distance(view_distance: u8) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_varint(i32::from(view_distance));
    writer.into_inner()
}

/// Set Simulation Distance (`0x6d`, protocol 774).
pub fn encode_simulation_distance(distance: u8) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_varint(i32::from(distance));
    writer.into_inner()
}

/// Client Information (`settings`, `0x00` in configuration, `0x0d` in play, protocol 774).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ClientSettings {
    pub locale: String,
    pub view_distance: i8,
    pub chat_flags: i32,
    pub chat_colors: bool,
    pub skin_parts: u8,
    pub main_hand: i32,
    pub enable_text_filtering: bool,
    pub enable_server_listing: bool,
    pub particle_status: i32,
}

impl ClientSettings {
    pub fn decode(payload: &[u8]) -> Result<Self, CodecError> {
        let mut reader = PacketReader::new(payload);
        let locale = reader.read_string(64)?;
        let view_distance = reader.read_i8()?;
        let chat_flags = reader.read_varint()?;
        let chat_colors = reader.read_bool()?;
        let skin_parts = reader.read_u8()?;
        let main_hand = reader.read_varint()?;
        let enable_text_filtering = reader.read_bool()?;
        let enable_server_listing = reader.read_bool()?;
        let particle_status = reader.read_varint()?;
        reader.finish()?;
        Ok(Self {
            locale,
            view_distance,
            chat_flags,
            chat_colors,
            skin_parts,
            main_hand,
            enable_text_filtering,
            enable_server_listing,
            particle_status,
        })
    }
}

pub const ENTITY_STATUS_OP_LEVEL_0: i8 = 24;

const MAX_COMMAND_ARG_SIGNATURES: usize = 64;

/// Converts an operator permission level (`0..=4`) into the Entity Event status byte (`24..=28`).
pub fn op_level_entity_status(level: u8) -> i8 {
    ENTITY_STATUS_OP_LEVEL_0 + level.min(4) as i8
}

/// Entity Event (`0x22`): `entity_id` (`i32`) followed by `entity_status` (`i8`).
pub fn encode_entity_status(entity_id: i32, status: i8) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_i32(entity_id);
    writer.put_i8(status);
    writer.into_inner()
}

/// Explosion (`0x24`, protocol 774): center, radius, affected block count,
/// optional player knockback, `explosion_emitter` particle (id 22), inline
/// `minecraft:entity.generic.explode` sound event, empty block particle list.
pub fn encode_explosion(
    center: [f64; 3],
    radius: f32,
    block_count: i32,
    player_knockback: Option<[f64; 3]>,
) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    for c in center {
        writer.put_f64(c);
    }
    writer.put_f32(radius);
    writer.put_i32(block_count);
    match player_knockback {
        Some(v) => {
            writer.put_bool(true);
            for c in v {
                writer.put_f64(c);
            }
        }
        None => writer.put_bool(false),
    }
    writer.put_varint(22); // Particle: explosion_emitter (void payload)
    writer.put_varint(0); // ItemSoundHolder: inline SoundEvent
    writer
        .put_string("minecraft:entity.generic.explode", crate::MAX_STRING_CHARS)
        .expect("valid sound identifier");
    writer.put_bool(false); // no fixed range
    writer.put_varint(0); // blockParticles: empty array
    writer.into_inner()
}

/// Serverbound Chat Command (`0x06` in protocol 774).
pub fn decode_chat_command(payload: &[u8]) -> Result<String, CodecError> {
    let mut reader = PacketReader::new(payload);
    let command = reader.read_string(crate::MAX_STRING_CHARS)?;
    reader.finish()?;
    Ok(command)
}

/// Serverbound Signed Chat Command (`0x07` in protocol 774).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChatCommandSigned {
    pub command: String,
    pub timestamp: i64,
    pub salt: i64,
    pub argument_signatures: Vec<(String, [u8; CHAT_SIGNATURE_LEN])>,
    pub message_count: i32,
    pub acknowledged: [u8; CHAT_ACK_BITSET_LEN],
    pub checksum: i8,
}

impl ChatCommandSigned {
    pub fn decode(payload: &[u8]) -> Result<Self, CodecError> {
        let mut reader = PacketReader::new(payload);
        let command = reader.read_string(crate::MAX_STRING_CHARS)?;
        let timestamp = reader.read_i64()?;
        let salt = reader.read_i64()?;
        let sig_count = reader.read_varint()?;
        if !(0..=MAX_COMMAND_ARG_SIGNATURES as i32).contains(&sig_count) {
            return Err(CodecError::InvalidValue("invalid command signature count"));
        }
        let mut argument_signatures = Vec::with_capacity(sig_count as usize);
        for _ in 0..sig_count {
            let name = reader.read_string(crate::MAX_STRING_CHARS)?;
            let signature = read_fixed::<CHAT_SIGNATURE_LEN>(&mut reader)?;
            argument_signatures.push((name, signature));
        }
        let message_count = reader.read_varint()?;
        if message_count < 0 {
            return Err(CodecError::InvalidValue("negative chat message count"));
        }
        let acknowledged = read_fixed::<CHAT_ACK_BITSET_LEN>(&mut reader)?;
        let checksum = reader.read_i8()?;
        reader.finish()?;
        Ok(Self {
            command,
            timestamp,
            salt,
            argument_signatures,
            message_count,
            acknowledged,
            checksum,
        })
    }
}

/// Serverbound Command Suggestions Request (`0x0e` in protocol 774).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CommandSuggestionsRequest {
    pub transaction_id: i32,
    pub text: String,
}

impl CommandSuggestionsRequest {
    pub fn decode(payload: &[u8]) -> Result<Self, CodecError> {
        let mut reader = PacketReader::new(payload);
        let transaction_id = reader.read_varint()?;
        let text = reader.read_string(crate::MAX_STRING_CHARS)?;
        reader.finish()?;
        Ok(Self {
            transaction_id,
            text,
        })
    }
}

/// One entry in Clientbound Command Suggestions Response (`0x0f`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CommandSuggestion {
    pub text: String,
    pub tooltip_nbt: Option<Vec<u8>>,
}

impl CommandSuggestion {
    pub fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            tooltip_nbt: None,
        }
    }
}

/// Encodes Clientbound Command Suggestions Response (`0x0f`).
pub fn encode_command_suggestions(
    transaction_id: i32,
    start: i32,
    length: i32,
    matches: &[CommandSuggestion],
) -> Result<Vec<u8>, CodecError> {
    let mut writer = PacketWriter::new();
    writer.put_varint(transaction_id);
    writer.put_varint(start);
    writer.put_varint(length);
    writer.put_varint(matches.len() as i32);
    for entry in matches {
        writer.put_string(&entry.text, crate::MAX_STRING_CHARS)?;
        match &entry.tooltip_nbt {
            Some(nbt) => {
                writer.put_bool(true);
                writer.put_bytes(nbt);
            }
            None => writer.put_bool(false),
        }
    }
    Ok(writer.into_inner())
}

/// Behavior for `brigadier:string` (parser id `5`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StringBehavior {
    SingleWord = 0,
    QuotablePhrase = 1,
    GreedyPhrase = 2,
}

/// Brigadier argument parser types for protocol 774 (1.21.11).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ArgumentParser {
    Bool,
    Float { min: Option<f32>, max: Option<f32> },
    Double { min: Option<f64>, max: Option<f64> },
    Integer { min: Option<i32>, max: Option<i32> },
    Long { min: Option<i64>, max: Option<i64> },
    String(StringBehavior),
    Entity { single: bool, players_only: bool },
    GameProfile,
    BlockPos,
    Vec3,
    BlockState,
    ItemStack,
    Component,
    Message,
    Angle,
    ResourceLocation,
    GameMode,
    Time { min: i32 },
    Resource(&'static str),
}

impl ArgumentParser {
    pub fn id(self) -> i32 {
        match self {
            Self::Bool => 0,
            Self::Float { .. } => 1,
            Self::Double { .. } => 2,
            Self::Integer { .. } => 3,
            Self::Long { .. } => 4,
            Self::String(_) => 5,
            Self::Entity { .. } => 6,
            Self::GameProfile => 7,
            Self::BlockPos => 8,
            Self::Vec3 => 10,
            Self::BlockState => 12,
            Self::ItemStack => 14,
            Self::Component => 18,
            Self::Message => 20,
            Self::Angle => 28,
            Self::ResourceLocation => 36,
            Self::GameMode => 42,
            Self::Time { .. } => 43,
            Self::Resource(_) => 46,
        }
    }

    fn encode(self, writer: &mut PacketWriter) {
        writer.put_varint(self.id());
        match self {
            Self::Bool
            | Self::GameProfile
            | Self::BlockPos
            | Self::Vec3
            | Self::BlockState
            | Self::ItemStack
            | Self::Component
            | Self::Message
            | Self::Angle
            | Self::ResourceLocation
            | Self::GameMode => {}
            Self::Float { min, max } => {
                let flags = u8::from(min.is_some()) | (u8::from(max.is_some()) << 1);
                writer.put_u8(flags);
                if let Some(v) = min {
                    writer.put_f32(v);
                }
                if let Some(v) = max {
                    writer.put_f32(v);
                }
            }
            Self::Double { min, max } => {
                let flags = u8::from(min.is_some()) | (u8::from(max.is_some()) << 1);
                writer.put_u8(flags);
                if let Some(v) = min {
                    writer.put_f64(v);
                }
                if let Some(v) = max {
                    writer.put_f64(v);
                }
            }
            Self::Integer { min, max } => {
                let flags = u8::from(min.is_some()) | (u8::from(max.is_some()) << 1);
                writer.put_u8(flags);
                if let Some(v) = min {
                    writer.put_i32(v);
                }
                if let Some(v) = max {
                    writer.put_i32(v);
                }
            }
            Self::Long { min, max } => {
                let flags = u8::from(min.is_some()) | (u8::from(max.is_some()) << 1);
                writer.put_u8(flags);
                if let Some(v) = min {
                    writer.put_i64(v);
                }
                if let Some(v) = max {
                    writer.put_i64(v);
                }
            }
            Self::String(behavior) => writer.put_varint(behavior as i32),
            Self::Entity {
                single,
                players_only,
            } => {
                let flags = u8::from(single) | (u8::from(players_only) << 1);
                writer.put_u8(flags);
            }
            Self::Time { min } => writer.put_i32(min),
            Self::Resource(registry) => {
                writer
                    .put_string(registry, crate::MAX_STRING_CHARS)
                    .expect("valid registry identifier");
            }
        }
    }
}

/// Kind of node in the Clientbound Commands (`0x10`) Brigadier graph.
#[derive(Clone, Debug, PartialEq)]
pub enum CommandNodeKind {
    Root,
    Literal {
        name: String,
    },
    Argument {
        name: String,
        parser: ArgumentParser,
        suggestions: Option<String>,
    },
}

/// One node in the Clientbound Commands (`0x10`) Brigadier graph.
#[derive(Clone, Debug, PartialEq)]
pub struct CommandNode {
    pub kind: CommandNodeKind,
    pub children: Vec<i32>,
    pub executable: bool,
    pub redirect: Option<i32>,
}

const NODE_TYPE_ROOT: u8 = 0x00;
const NODE_TYPE_LITERAL: u8 = 0x01;
const NODE_TYPE_ARGUMENT: u8 = 0x02;
const NODE_FLAG_EXECUTABLE: u8 = 0x04;
const NODE_FLAG_REDIRECT: u8 = 0x08;
const NODE_FLAG_SUGGESTIONS: u8 = 0x10;

/// Encodes Clientbound Commands (`0x10` in protocol 774).
pub fn encode_commands(nodes: &[CommandNode], root_index: i32) -> Result<Vec<u8>, CodecError> {
    let mut writer = PacketWriter::new();
    writer.put_varint(nodes.len() as i32);
    for node in nodes {
        let mut flags = match &node.kind {
            CommandNodeKind::Root => NODE_TYPE_ROOT,
            CommandNodeKind::Literal { .. } => NODE_TYPE_LITERAL,
            CommandNodeKind::Argument { suggestions, .. } => {
                NODE_TYPE_ARGUMENT
                    | if suggestions.is_some() {
                        NODE_FLAG_SUGGESTIONS
                    } else {
                        0
                    }
            }
        };
        if node.executable {
            flags |= NODE_FLAG_EXECUTABLE;
        }
        if node.redirect.is_some() {
            flags |= NODE_FLAG_REDIRECT;
        }
        writer.put_u8(flags);
        writer.put_varint(node.children.len() as i32);
        for &child in &node.children {
            writer.put_varint(child);
        }
        if let Some(redirect) = node.redirect {
            writer.put_varint(redirect);
        }
        match &node.kind {
            CommandNodeKind::Root => {}
            CommandNodeKind::Literal { name } => {
                writer.put_string(name, crate::MAX_STRING_CHARS)?;
            }
            CommandNodeKind::Argument {
                name,
                parser,
                suggestions,
            } => {
                writer.put_string(name, crate::MAX_STRING_CHARS)?;
                parser.encode(&mut writer);
                if let Some(suggestion_type) = suggestions {
                    writer.put_string(suggestion_type, crate::MAX_STRING_CHARS)?;
                }
            }
        }
    }
    writer.put_varint(root_index);
    Ok(writer.into_inner())
}

#[cfg(test)]
mod command_packet_tests {
    use super::*;

    #[test]
    fn decodes_unsigned_and_signed_chat_commands() {
        let mut writer = PacketWriter::new();
        writer.put_string("gamemode creative", 256).unwrap();
        assert_eq!(
            decode_chat_command(&writer.into_inner()).unwrap(),
            "gamemode creative"
        );

        let sig = [0x55_u8; 256];
        let mut signed = PacketWriter::new();
        signed.put_string("say hello", 256).unwrap();
        signed.put_i64(12345);
        signed.put_i64(-7);
        signed.put_varint(1);
        signed.put_string("message", 64).unwrap();
        signed.put_bytes(&sig);
        signed.put_varint(2);
        signed.put_bytes(&[1, 2, 3]);
        signed.put_i8(9);
        let decoded = ChatCommandSigned::decode(&signed.into_inner()).unwrap();
        assert_eq!(decoded.command, "say hello");
        assert_eq!(decoded.timestamp, 12345);
        assert_eq!(decoded.salt, -7);
        assert_eq!(decoded.argument_signatures.len(), 1);
        assert_eq!(decoded.argument_signatures[0].0, "message");
        assert_eq!(decoded.argument_signatures[0].1, sig);
        assert_eq!(decoded.message_count, 2);
        assert_eq!(decoded.acknowledged, [1, 2, 3]);
        assert_eq!(decoded.checksum, 9);
    }

    #[test]
    fn encodes_and_decodes_tab_complete_and_entity_status() {
        let mut req = PacketWriter::new();
        req.put_varint(7);
        req.put_string("/tp Al", 256).unwrap();
        let decoded = CommandSuggestionsRequest::decode(&req.into_inner()).unwrap();
        assert_eq!(decoded.transaction_id, 7);
        assert_eq!(decoded.text, "/tp Al");

        let resp = encode_command_suggestions(
            7,
            4,
            2,
            &[
                CommandSuggestion::plain("Alice"),
                CommandSuggestion {
                    text: "Alex".into(),
                    tooltip_nbt: Some(vec![8, 0, 2, b'h', b'i']),
                },
            ],
        )
        .unwrap();
        let mut r = PacketReader::new(&resp);
        assert_eq!(r.read_varint().unwrap(), 7);
        assert_eq!(r.read_varint().unwrap(), 4);
        assert_eq!(r.read_varint().unwrap(), 2);
        assert_eq!(r.read_varint().unwrap(), 2);
        assert_eq!(r.read_string(32).unwrap(), "Alice");
        assert!(!r.read_bool().unwrap());
        assert_eq!(r.read_string(32).unwrap(), "Alex");
        assert!(r.read_bool().unwrap());
        assert_eq!(r.read_remaining(), &[8, 0, 2, b'h', b'i']);

        let status = encode_entity_status(42, op_level_entity_status(4));
        assert_eq!(status, vec![0, 0, 0, 42, 28]);
        assert_eq!(op_level_entity_status(0), 24);
        assert_eq!(op_level_entity_status(99), 28);
    }

    #[test]
    fn encodes_brigadier_command_nodes_correctly() {
        let nodes = vec![
            CommandNode {
                kind: CommandNodeKind::Root,
                children: vec![1, 4],
                executable: false,
                redirect: None,
            },
            CommandNode {
                kind: CommandNodeKind::Literal {
                    name: "msg".into(),
                },
                children: vec![2],
                executable: false,
                redirect: None,
            },
            CommandNode {
                kind: CommandNodeKind::Argument {
                    name: "target".into(),
                    parser: ArgumentParser::Entity {
                        single: true,
                        players_only: true,
                    },
                    suggestions: Some("minecraft:ask_server".into()),
                },
                children: vec![3],
                executable: false,
                redirect: None,
            },
            CommandNode {
                kind: CommandNodeKind::Argument {
                    name: "message".into(),
                    parser: ArgumentParser::String(StringBehavior::GreedyPhrase),
                    suggestions: None,
                },
                children: vec![],
                executable: true,
                redirect: None,
            },
            CommandNode {
                kind: CommandNodeKind::Literal {
                    name: "tell".into(),
                },
                children: vec![],
                executable: false,
                redirect: Some(1),
            },
        ];
        let payload = encode_commands(&nodes, 0).unwrap();
        let mut r = PacketReader::new(&payload);
        assert_eq!(r.read_varint().unwrap(), 5);

        // Node 0: Root
        assert_eq!(r.read_u8().unwrap(), 0x00);
        assert_eq!(r.read_varint().unwrap(), 2);
        assert_eq!(r.read_varint().unwrap(), 1);
        assert_eq!(r.read_varint().unwrap(), 4);

        // Node 1: Literal "msg"
        assert_eq!(r.read_u8().unwrap(), 0x01);
        assert_eq!(r.read_varint().unwrap(), 1);
        assert_eq!(r.read_varint().unwrap(), 2);
        assert_eq!(r.read_string(32).unwrap(), "msg");

        // Node 2: Argument "target" (entity single+players_only + custom suggestions)
        assert_eq!(r.read_u8().unwrap(), 0x02 | 0x10);
        assert_eq!(r.read_varint().unwrap(), 1);
        assert_eq!(r.read_varint().unwrap(), 3);
        assert_eq!(r.read_string(32).unwrap(), "target");
        assert_eq!(r.read_varint().unwrap(), 6); // minecraft:entity
        assert_eq!(r.read_u8().unwrap(), 0x03); // single | players_only
        assert_eq!(r.read_string(64).unwrap(), "minecraft:ask_server");

        // Node 3: Argument "message" (greedy string, executable)
        assert_eq!(r.read_u8().unwrap(), 0x02 | 0x04);
        assert_eq!(r.read_varint().unwrap(), 0);
        assert_eq!(r.read_string(32).unwrap(), "message");
        assert_eq!(r.read_varint().unwrap(), 5); // brigadier:string
        assert_eq!(r.read_varint().unwrap(), 2); // GREEDY_PHRASE

        // Node 4: Literal "tell" redirecting to node 1
        assert_eq!(r.read_u8().unwrap(), 0x01 | 0x08);
        assert_eq!(r.read_varint().unwrap(), 0);
        assert_eq!(r.read_varint().unwrap(), 1); // redirect index
        assert_eq!(r.read_string(32).unwrap(), "tell");

        // Root index
        assert_eq!(r.read_varint().unwrap(), 0);
        r.finish().unwrap();
    }

    #[test]
    fn encodes_integer_double_gamemode_vec3_item_parsers() {
        let nodes = vec![
            CommandNode {
                kind: CommandNodeKind::Root,
                children: vec![1, 2, 3, 4, 5],
                executable: false,
                redirect: None,
            },
            CommandNode {
                kind: CommandNodeKind::Argument {
                    name: "count".into(),
                    parser: ArgumentParser::Integer {
                        min: Some(1),
                        max: Some(64),
                    },
                    suggestions: None,
                },
                children: vec![],
                executable: true,
                redirect: None,
            },
            CommandNode {
                kind: CommandNodeKind::Argument {
                    name: "val".into(),
                    parser: ArgumentParser::Double {
                        min: Some(0.0),
                        max: None,
                    },
                    suggestions: None,
                },
                children: vec![],
                executable: true,
                redirect: None,
            },
            CommandNode {
                kind: CommandNodeKind::Argument {
                    name: "mode".into(),
                    parser: ArgumentParser::GameMode,
                    suggestions: None,
                },
                children: vec![],
                executable: true,
                redirect: None,
            },
            CommandNode {
                kind: CommandNodeKind::Argument {
                    name: "pos".into(),
                    parser: ArgumentParser::Vec3,
                    suggestions: None,
                },
                children: vec![],
                executable: true,
                redirect: None,
            },
            CommandNode {
                kind: CommandNodeKind::Argument {
                    name: "item".into(),
                    parser: ArgumentParser::ItemStack,
                    suggestions: None,
                },
                children: vec![],
                executable: true,
                redirect: None,
            },
        ];
        let payload = encode_commands(&nodes, 0).unwrap();
        let mut r = PacketReader::new(&payload);
        assert_eq!(r.read_varint().unwrap(), 6);
        // skip root
        assert_eq!(r.read_u8().unwrap(), 0);
        assert_eq!(r.read_varint().unwrap(), 5);
        for _ in 0..5 {
            r.read_varint().unwrap();
        }
        // integer(1..=64)
        assert_eq!(r.read_u8().unwrap(), 0x06);
        assert_eq!(r.read_varint().unwrap(), 0);
        assert_eq!(r.read_string(32).unwrap(), "count");
        assert_eq!(r.read_varint().unwrap(), 3);
        assert_eq!(r.read_u8().unwrap(), 0x03);
        assert_eq!(r.read_i32().unwrap(), 1);
        assert_eq!(r.read_i32().unwrap(), 64);
        // double(min=0.0)
        assert_eq!(r.read_u8().unwrap(), 0x06);
        assert_eq!(r.read_varint().unwrap(), 0);
        assert_eq!(r.read_string(32).unwrap(), "val");
        assert_eq!(r.read_varint().unwrap(), 2);
        assert_eq!(r.read_u8().unwrap(), 0x01);
        assert_eq!(r.read_f64().unwrap(), 0.0);
        // gamemode (42)
        assert_eq!(r.read_u8().unwrap(), 0x06);
        assert_eq!(r.read_varint().unwrap(), 0);
        assert_eq!(r.read_string(32).unwrap(), "mode");
        assert_eq!(r.read_varint().unwrap(), 42);
        // vec3 (10)
        assert_eq!(r.read_u8().unwrap(), 0x06);
        assert_eq!(r.read_varint().unwrap(), 0);
        assert_eq!(r.read_string(32).unwrap(), "pos");
        assert_eq!(r.read_varint().unwrap(), 10);
        // item_stack (14)
        assert_eq!(r.read_u8().unwrap(), 0x06);
        assert_eq!(r.read_varint().unwrap(), 0);
        assert_eq!(r.read_string(32).unwrap(), "item");
        assert_eq!(r.read_varint().unwrap(), 14);
        assert_eq!(r.read_varint().unwrap(), 0);
        r.finish().unwrap();
    }

    #[test]
    fn encodes_explosion_and_resource_location_parser() {
        let exp = encode_explosion([1.0, 65.0, -2.0], 3.0, 12, None);
        let mut r = PacketReader::new(&exp);
        assert_eq!(r.read_f64().unwrap(), 1.0);
        assert_eq!(r.read_f64().unwrap(), 65.0);
        assert_eq!(r.read_f64().unwrap(), -2.0);
        assert_eq!(r.read_f32().unwrap(), 3.0);
        assert_eq!(r.read_i32().unwrap(), 12);
        assert!(!r.read_bool().unwrap());
        assert_eq!(r.read_varint().unwrap(), 22);
        assert_eq!(r.read_varint().unwrap(), 0);
        assert_eq!(r.read_string(64).unwrap(), "minecraft:entity.generic.explode");
        assert!(!r.read_bool().unwrap());
        assert_eq!(r.read_varint().unwrap(), 0);
        r.finish().unwrap();

        assert_eq!(ArgumentParser::ResourceLocation.id(), 36);
    }

    #[test]
    fn encodes_sound_effect_experience_and_sleeping_metadata() {
        let sound = encode_sound_effect(
            "minecraft:block.stone.break",
            SOUND_CATEGORY_BLOCKS,
            10.5,
            64.25,
            -3.5,
            1.0,
            0.8,
            42,
        );
        let mut r = PacketReader::new(&sound);
        assert_eq!(r.read_varint().unwrap(), 0); // inline sound event
        assert_eq!(r.read_string(64).unwrap(), "minecraft:block.stone.break");
        assert!(!r.read_bool().unwrap()); // no fixed range
        assert_eq!(r.read_varint().unwrap(), SOUND_CATEGORY_BLOCKS);
        assert_eq!(r.read_i32().unwrap(), 84); // 10.5 * 8
        assert_eq!(r.read_i32().unwrap(), 514); // 64.25 * 8
        assert_eq!(r.read_i32().unwrap(), -28); // -3.5 * 8
        assert_eq!(r.read_f32().unwrap(), 1.0);
        assert_eq!(r.read_f32().unwrap(), 0.8);
        assert_eq!(r.read_i64().unwrap(), 42);
        r.finish().unwrap();

        let xp = encode_set_experience(0.5, 12, 234);
        let mut r = PacketReader::new(&xp);
        assert_eq!(r.read_f32().unwrap(), 0.5);
        assert_eq!(r.read_varint().unwrap(), 12);
        assert_eq!(r.read_varint().unwrap(), 234);
        r.finish().unwrap();

        let sleep = encode_entity_sleeping_metadata(7, Some((10, 64, -5)), false, false);
        let mut r = PacketReader::new(&sleep);
        assert_eq!(r.read_varint().unwrap(), 7);
        assert_eq!(r.read_u8().unwrap(), 0);
        assert_eq!(r.read_varint().unwrap(), 0);
        assert_eq!(r.read_i8().unwrap(), 0);
        assert_eq!(r.read_u8().unwrap(), 6);
        assert_eq!(r.read_varint().unwrap(), 20);
        assert_eq!(r.read_varint().unwrap(), ENTITY_POSE_SLEEPING);
        assert_eq!(r.read_u8().unwrap(), 14);
        assert_eq!(r.read_varint().unwrap(), 11);
        assert!(r.read_bool().unwrap());
        assert_eq!(r.read_position().unwrap(), (10, 64, -5));
        assert_eq!(r.read_u8().unwrap(), 0xff);
        r.finish().unwrap();

        let wake = encode_entity_sleeping_metadata(7, None, false, false);
        let mut r = PacketReader::new(&wake);
        assert_eq!(r.read_varint().unwrap(), 7);
        assert_eq!(r.read_u8().unwrap(), 0);
        assert_eq!(r.read_varint().unwrap(), 0);
        assert_eq!(r.read_i8().unwrap(), 0);
        assert_eq!(r.read_u8().unwrap(), 6);
        assert_eq!(r.read_varint().unwrap(), 20);
        assert_eq!(r.read_varint().unwrap(), ENTITY_POSE_STANDING);
        assert_eq!(r.read_u8().unwrap(), 14);
        assert_eq!(r.read_varint().unwrap(), 11);
        assert!(!r.read_bool().unwrap());
        assert_eq!(r.read_u8().unwrap(), 0xff);
        r.finish().unwrap();
    }

    #[test]
    fn encodes_entity_effect_attributes_titles_and_new_parsers() {
        let eff = encode_entity_effect(
            9,
            15, // night_vision
            0,
            600,
            EFFECT_FLAG_SHOW_PARTICLES | EFFECT_FLAG_SHOW_ICON,
        );
        let mut r = PacketReader::new(&eff);
        assert_eq!(r.read_varint().unwrap(), 9);
        assert_eq!(r.read_varint().unwrap(), 15);
        assert_eq!(r.read_varint().unwrap(), 0);
        assert_eq!(r.read_varint().unwrap(), 600);
        assert_eq!(r.read_u8().unwrap(), 0x06);
        r.finish().unwrap();

        let rem = encode_remove_entity_effect(9, 15);
        let mut r = PacketReader::new(&rem);
        assert_eq!(r.read_varint().unwrap(), 9);
        assert_eq!(r.read_varint().unwrap(), 15);
        r.finish().unwrap();

        let attrs = encode_entity_attributes(
            9,
            &[(
                ATTRIBUTE_MOVEMENT_SPEED,
                0.1,
                &[("minecraft:effect.speed", 0.2, 2)],
            )],
        )
        .unwrap();
        let mut r = PacketReader::new(&attrs);
        assert_eq!(r.read_varint().unwrap(), 9);
        assert_eq!(r.read_varint().unwrap(), 1);
        assert_eq!(r.read_varint().unwrap(), 22);
        assert_eq!(r.read_f64().unwrap(), 0.1);
        assert_eq!(r.read_varint().unwrap(), 1);
        assert_eq!(r.read_string(64).unwrap(), "minecraft:effect.speed");
        assert_eq!(r.read_f64().unwrap(), 0.2);
        assert_eq!(r.read_i8().unwrap(), 2);
        r.finish().unwrap();

        assert_eq!(encode_clear_titles(false), vec![0]);
        assert_eq!(encode_clear_titles(true), vec![1]);
        assert_eq!(encode_set_title_text(&[10, 0]), vec![10, 0]);
        assert_eq!(encode_set_title_subtitle(&[10, 0]), vec![10, 0]);
        assert_eq!(encode_action_bar(&[10, 0]), vec![10, 0]);

        let times = encode_set_title_time(10, 70, 20);
        let mut r = PacketReader::new(&times);
        assert_eq!(r.read_i32().unwrap(), 10);
        assert_eq!(r.read_i32().unwrap(), 70);
        assert_eq!(r.read_i32().unwrap(), 20);
        r.finish().unwrap();

        // Verify all 4 combinations of minecraft:entity flags (bit 0 = single, bit 1 = players_only)
        // plus new parsers (BlockPos=8, BlockState=12, Component=18, Angle=28, Resource=46).
        let nodes = vec![
            CommandNode {
                kind: CommandNodeKind::Root,
                children: vec![1, 2, 3, 4, 5, 6, 7, 8, 9],
                executable: false,
                redirect: None,
            },
            CommandNode {
                kind: CommandNodeKind::Argument {
                    name: "e_all".into(),
                    parser: ArgumentParser::Entity { single: false, players_only: false },
                    suggestions: None,
                },
                children: vec![],
                executable: true,
                redirect: None,
            },
            CommandNode {
                kind: CommandNodeKind::Argument {
                    name: "e_one".into(),
                    parser: ArgumentParser::Entity { single: true, players_only: false },
                    suggestions: None,
                },
                children: vec![],
                executable: true,
                redirect: None,
            },
            CommandNode {
                kind: CommandNodeKind::Argument {
                    name: "p_all".into(),
                    parser: ArgumentParser::Entity { single: false, players_only: true },
                    suggestions: None,
                },
                children: vec![],
                executable: true,
                redirect: None,
            },
            CommandNode {
                kind: CommandNodeKind::Argument {
                    name: "p_one".into(),
                    parser: ArgumentParser::Entity { single: true, players_only: true },
                    suggestions: None,
                },
                children: vec![],
                executable: true,
                redirect: None,
            },
            CommandNode {
                kind: CommandNodeKind::Argument {
                    name: "pos".into(),
                    parser: ArgumentParser::BlockPos,
                    suggestions: None,
                },
                children: vec![],
                executable: true,
                redirect: None,
            },
            CommandNode {
                kind: CommandNodeKind::Argument {
                    name: "block".into(),
                    parser: ArgumentParser::BlockState,
                    suggestions: None,
                },
                children: vec![],
                executable: true,
                redirect: None,
            },
            CommandNode {
                kind: CommandNodeKind::Argument {
                    name: "msg".into(),
                    parser: ArgumentParser::Component,
                    suggestions: None,
                },
                children: vec![],
                executable: true,
                redirect: None,
            },
            CommandNode {
                kind: CommandNodeKind::Argument {
                    name: "angle".into(),
                    parser: ArgumentParser::Angle,
                    suggestions: None,
                },
                children: vec![],
                executable: true,
                redirect: None,
            },
            CommandNode {
                kind: CommandNodeKind::Argument {
                    name: "effect".into(),
                    parser: ArgumentParser::Resource("minecraft:mob_effect"),
                    suggestions: None,
                },
                children: vec![],
                executable: true,
                redirect: None,
            },
        ];
        let payload = encode_commands(&nodes, 0).unwrap();
        let mut r = PacketReader::new(&payload);
        assert_eq!(r.read_varint().unwrap(), 10);
        // root
        assert_eq!(r.read_u8().unwrap(), 0);
        assert_eq!(r.read_varint().unwrap(), 9);
        for _ in 0..9 {
            r.read_varint().unwrap();
        }
        // 4 entity nodes with flags 0x00, 0x01, 0x02, 0x03
        for (expected_name, expected_flags) in [
            ("e_all", 0x00_u8),
            ("e_one", 0x01),
            ("p_all", 0x02),
            ("p_one", 0x03),
        ] {
            assert_eq!(r.read_u8().unwrap(), 0x06);
            assert_eq!(r.read_varint().unwrap(), 0);
            assert_eq!(r.read_string(32).unwrap(), expected_name);
            assert_eq!(r.read_varint().unwrap(), 6);
            assert_eq!(r.read_u8().unwrap(), expected_flags);
        }
        // BlockPos(8), BlockState(12), Component(18), Angle(28)
        for (expected_name, expected_id) in [("pos", 8), ("block", 12), ("msg", 18), ("angle", 28)] {
            assert_eq!(r.read_u8().unwrap(), 0x06);
            assert_eq!(r.read_varint().unwrap(), 0);
            assert_eq!(r.read_string(32).unwrap(), expected_name);
            assert_eq!(r.read_varint().unwrap(), expected_id);
        }
        // Resource(46, "minecraft:mob_effect")
        assert_eq!(r.read_u8().unwrap(), 0x06);
        assert_eq!(r.read_varint().unwrap(), 0);
        assert_eq!(r.read_string(32).unwrap(), "effect");
        assert_eq!(r.read_varint().unwrap(), 46);
        assert_eq!(r.read_string(64).unwrap(), "minecraft:mob_effect");
        assert_eq!(r.read_varint().unwrap(), 0);
        r.finish().unwrap();
    }

    #[test]
    fn unload_chunk_view_distance_simulation_distance_and_client_settings_bytes() {
        // unload_chunk (0x25): chunkZ first, then chunkX
        let unload = encode_unload_chunk(5, -2);
        let mut r = PacketReader::new(&unload);
        assert_eq!(r.read_i32().unwrap(), -2);
        assert_eq!(r.read_i32().unwrap(), 5);
        r.finish().unwrap();

        // update_view_distance (0x5d) & simulation_distance (0x6d)
        assert_eq!(encode_update_view_distance(6), vec![6]);
        assert_eq!(encode_simulation_distance(10), vec![10]);

        // settings (0x00 config / 0x0d play)
        let mut w = PacketWriter::new();
        w.put_string("en_us", 16).unwrap();
        w.put_i8(12);
        w.put_varint(0);
        w.put_bool(true);
        w.put_u8(0x7f);
        w.put_varint(1);
        w.put_bool(false);
        w.put_bool(true);
        w.put_varint(0);
        let decoded = ClientSettings::decode(&w.into_inner()).unwrap();
        assert_eq!(decoded.locale, "en_us");
        assert_eq!(decoded.view_distance, 12);
        assert_eq!(decoded.main_hand, 1);
        assert!(decoded.enable_server_listing);
    }
}
