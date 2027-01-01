use std::{
    collections::{BTreeMap, HashMap},
    fs::{self, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, RwLock},
};

use mc_protocol::{
    codec::{CodecError, PacketReader, PacketWriter},
};
use thiserror::Error;
use uuid::Uuid;

use crate::{config::WorldConfig, inventory::Inventory, nether, terrain, worldgen};

const PLAYER_VERSION: u8 = 9;
const CHUNK_VERSION: u8 = 1;
const COMMIT_MARKER: u32 = 0x524d_4331;
const MAX_RECORD_SIZE: usize = 2 * 1024 * 1024;
const MAX_LOG_SIZE: u64 = 64 * 1024 * 1024;
const COMPACT_AT: u64 = 256 * 1024;
const GENERATION_DIR: &str = "worldgen";
const SEED_FILE: &str = "seed";

type ChunkPos = (i32, i32);
type BlockPos = (i32, i32, i32);
type ChunkChanges = BTreeMap<BlockPos, u32>;
type WorldChanges = HashMap<ChunkPos, ChunkChanges>;
pub type BlockChangeHook = Arc<dyn Fn(Dimension, i32, i32, i32, u32, u32) + Send + Sync>;
pub type LightUpdateHook = Arc<dyn Fn(Dimension, i32, i32, Vec<u8>) + Send + Sync>;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub enum Dimension {
    #[default]
    Overworld,
    Nether,
    End,
}

impl Dimension {
    pub const fn id(self) -> u8 {
        match self {
            Self::Overworld => 0,
            Self::Nether => 1,
            Self::End => 2,
        }
    }

    pub const fn from_id(id: u8) -> Option<Self> {
        match id {
            0 => Some(Self::Overworld),
            1 => Some(Self::Nether),
            2 => Some(Self::End),
            _ => None,
        }
    }

    /// Registry index in `minecraft:dimension_type`.
    pub const fn type_id(self) -> i32 {
        match self {
            Self::Overworld => mc_protocol::registries::OVERWORLD_DIMENSION_TYPE_ID,
            Self::Nether => mc_protocol::registries::NETHER_DIMENSION_TYPE_ID,
            Self::End => mc_protocol::registries::END_DIMENSION_TYPE_ID,
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Overworld => "minecraft:overworld",
            Self::Nether => "minecraft:the_nether",
            Self::End => "minecraft:the_end",
        }
    }

    pub const fn min_y(self) -> i32 {
        match self {
            Self::Overworld => terrain::MIN_Y,
            Self::Nether => nether::MIN_Y,
            Self::End => crate::end::MIN_Y,
        }
    }

    /// Exclusive upper Y bound.
    pub const fn max_y(self) -> i32 {
        match self {
            Self::Overworld => 320,
            Self::Nether => nether::MAX_Y,
            Self::End => crate::end::MAX_Y,
        }
    }

    pub const fn sea_level(self) -> i32 {
        match self {
            Self::Overworld => terrain::SEA_LEVEL,
            Self::Nether => nether::LAVA_SEA_Y + 1,
            Self::End => crate::end::SEA_LEVEL,
        }
    }

    pub const fn is_nether(self) -> bool {
        matches!(self, Self::Nether)
    }

    pub const fn is_end(self) -> bool {
        matches!(self, Self::End)
    }

    #[allow(dead_code)]
    pub const fn opposite(self) -> Self {
        match self {
            Self::Overworld => Self::Nether,
            Self::Nether | Self::End => Self::Overworld,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlayerState {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub yaw: f32,
    pub pitch: f32,
    pub health: f32,
    pub food: i32,
    pub saturation: f32,
    pub exhaustion: f32,
    pub food_tick_timer: u16,
    pub game_mode: u8,
    pub on_ground: bool,
    pub inventory: Inventory,
    pub xp_level: i32,
    pub xp_progress: f32,
    pub xp_total: i32,
    pub respawn_pos: Option<(i32, i32, i32)>,
    /// True when respawn point was set by `/spawnpoint` (no bed required).
    pub respawn_forced: bool,
    pub respawn_angle: f32,
    pub dimension: Dimension,
    /// Per-book open/filter settings, bit 0 = open and bit 1 = filtering.
    pub recipe_book_settings: [u8; 4],
    pub statistics: PlayerStatistics,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PlayerStatistics {
    pub deaths: u64,
    pub jumps: u64,
}

impl PlayerStatistics {
    pub fn record_death(&mut self) {
        self.deaths = self.deaths.saturating_add(1).min(i64::MAX as u64);
    }

    pub fn record_jump(&mut self) {
        self.jumps = self.jumps.saturating_add(1).min(i64::MAX as u64);
    }
}

impl PlayerState {
    fn at_spawn(config: &WorldConfig) -> Self {
        let (spawn_x, spawn_z) = terrain::find_spawn(config.spawn_x, config.spawn_z);
        Self::with_spawn_position(
            spawn_x,
            terrain::spawn_height(spawn_x, spawn_z),
            spawn_z,
            0.0,
        )
    }

    fn at_world_spawn(x: i32, y: i32, z: i32, yaw: f32) -> Result<Self, WorldError> {
        let spawn_x = f64::from(x) + 0.5;
        let spawn_z = f64::from(z) + 0.5;
        let overworld = Dimension::Overworld;
        if !(overworld.min_y()..overworld.max_y()).contains(&y)
            || !valid_position(spawn_x, f64::from(y), spawn_z)
        {
            return Err(WorldError::InvalidData("spawn position is outside the Overworld bounds"));
        }
        if !yaw.is_finite() {
            return Err(WorldError::InvalidData("spawn yaw must be finite"));
        }
        Ok(Self::with_spawn_position(spawn_x, f64::from(y), spawn_z, yaw))
    }

    fn with_spawn_position(x: f64, y: f64, z: f64, yaw: f32) -> Self {
        Self {
            x,
            y,
            z,
            yaw,
            pitch: 0.0,
            health: 20.0,
            food: 20,
            saturation: 5.0,
            exhaustion: 0.0,
            food_tick_timer: 0,
            game_mode: 0,
            on_ground: true,
            inventory: Inventory::default(),
            xp_level: 0,
            xp_progress: 0.0,
            xp_total: 0,
            respawn_pos: None,
            respawn_forced: false,
            respawn_angle: 0.0,
            dimension: Dimension::Overworld,
            recipe_book_settings: [0; 4],
            statistics: PlayerStatistics::default(),
        }
    }

    fn encode(&self) -> Vec<u8> {
        let mut writer = PacketWriter::new();
        writer.put_u8(PLAYER_VERSION);
        writer.put_f64(self.x);
        writer.put_f64(self.y);
        writer.put_f64(self.z);
        writer.put_f32(self.yaw);
        writer.put_f32(self.pitch);
        writer.put_f32(self.health);
        writer.put_varint(self.food);
        writer.put_f32(self.saturation);
        writer.put_u8(self.game_mode);
        writer.put_bool(self.on_ground);
        writer.put_f32(self.exhaustion);
        writer.put_varint(i32::from(self.food_tick_timer));
        for slot in self.inventory.slots {
            writer.put_varint(crate::enchant::stored_id(&slot));
            writer.put_varint(i32::from(slot.count));
            crate::enchant::write_meta_tail(&mut writer, &slot);
        }
        writer.put_u8(self.inventory.selected);
        writer.put_varint(self.xp_level);
        writer.put_f32(self.xp_progress);
        writer.put_varint(self.xp_total);
        match self.respawn_pos {
            Some((rx, ry, rz)) => {
                writer.put_bool(true);
                writer.put_i32(rx);
                writer.put_i32(ry);
                writer.put_i32(rz);
            }
            None => writer.put_bool(false),
        }
        writer.put_bool(self.respawn_forced);
        writer.put_f32(self.respawn_angle);
        writer.put_u8(self.dimension.id());
        for setting in self.recipe_book_settings {
            writer.put_u8(setting);
        }
        writer.put_i64(self.statistics.deaths as i64);
        writer.put_i64(self.statistics.jumps as i64);
        writer.into_inner()
    }

    fn decode(bytes: &[u8]) -> Result<Self, WorldError> {
        let mut reader = PacketReader::new(bytes);
        let version = reader.read_u8()?;
        if !(1..=PLAYER_VERSION).contains(&version) {
            return Err(WorldError::InvalidData("unsupported player record version"));
        }
        let mut state = Self {
            x: reader.read_f64()?,
            y: reader.read_f64()?,
            z: reader.read_f64()?,
            yaw: reader.read_f32()?,
            pitch: reader.read_f32()?,
            health: reader.read_f32()?,
            food: reader.read_varint()?,
            saturation: reader.read_f32()?,
            game_mode: reader.read_u8()?,
            on_ground: reader.read_bool()?,
            exhaustion: 0.0,
            food_tick_timer: 0,
            inventory: Inventory::default(),
            xp_level: 0,
            xp_progress: 0.0,
            xp_total: 0,
            respawn_pos: None,
            respawn_forced: false,
            respawn_angle: 0.0,
            dimension: Dimension::Overworld,
            recipe_book_settings: [0; 4],
            statistics: PlayerStatistics::default(),
        };
        if version >= 3 {
            state.exhaustion = reader.read_f32()?;
            state.food_tick_timer = reader
                .read_varint()?
                .try_into()
                .map_err(|_| WorldError::InvalidData("invalid food tick timer"))?;
        }
        if version >= 2 {
            // Versions 2 and 3 stored only the 9 hotbar slots (window 36-44);
            // version 4+ stores all 46 player-window slots.
            let range = if version >= 4 {
                0..crate::inventory::SLOT_COUNT
            } else {
                crate::inventory::HOTBAR
            };
            for slot in &mut state.inventory.slots[range] {
                let (item_id, has_meta) = crate::enchant::split_stored_id(reader.read_varint()?)
                    .ok_or(WorldError::InvalidData("invalid inventory stack"))?;
                let count = reader.read_varint()?;
                if !(0..=64).contains(&count) {
                    return Err(WorldError::InvalidData("invalid inventory stack"));
                }
                slot.item_id = item_id;
                slot.count = count as u8;
                if has_meta {
                    slot.meta = crate::enchant::read_meta_tail(&mut reader)
                        .map_err(|_| WorldError::InvalidData("invalid inventory stack"))?;
                }
            }
            state.inventory.selected = reader.read_u8()?;
        }
        if version >= 5 {
            state.xp_level = reader.read_varint()?;
            state.xp_progress = reader.read_f32()?;
            state.xp_total = reader.read_varint()?;
            if reader.read_bool()? {
                let rx = reader.read_i32()?;
                let ry = reader.read_i32()?;
                let rz = reader.read_i32()?;
                state.respawn_pos = Some((rx, ry, rz));
            }
        }
        if version >= 6 {
            state.respawn_forced = reader.read_bool()?;
            state.respawn_angle = reader.read_f32()?;
        }
        if version >= 7 {
            let dim_id = reader.read_u8()?;
            state.dimension = Dimension::from_id(dim_id)
                .ok_or(WorldError::InvalidData("invalid player dimension"))?;
        }
        if version >= 8 {
            for setting in &mut state.recipe_book_settings {
                *setting = reader.read_u8()?;
            }
        }
        if version >= 9 {
            state.statistics.deaths = reader
                .read_i64()?
                .try_into()
                .map_err(|_| WorldError::InvalidData("invalid player death statistic"))?;
            state.statistics.jumps = reader
                .read_i64()?
                .try_into()
                .map_err(|_| WorldError::InvalidData("invalid player jump statistic"))?;
        }
        reader.finish()?;
        state.validate()?;
        Ok(state)
    }

    pub fn validate(&self) -> Result<(), WorldError> {
        if !valid_position(self.x, self.y, self.z)
            || !self.yaw.is_finite()
            || !self.pitch.is_finite()
            || !self.respawn_angle.is_finite()
            || !self.health.is_finite()
            || !(0.0..=20.0).contains(&self.health)
            || !(0..=20).contains(&self.food)
            || !self.saturation.is_finite()
            || !(0.0..=20.0).contains(&self.saturation)
            || !self.exhaustion.is_finite()
            || !(0.0..=40.0).contains(&self.exhaustion)
            || self.food_tick_timer >= 80
            || self.game_mode > 3
            || self.xp_level < 0
            || !self.xp_progress.is_finite()
            || !(0.0..=1.0).contains(&self.xp_progress)
            || self.xp_total < 0
            || self.recipe_book_settings.iter().any(|setting| setting & !0b11 != 0)
        {
            return Err(WorldError::InvalidData("invalid player state"));
        }
        if self.inventory.selected > 8
            || self.inventory.slots.iter().any(|slot| {
                slot.count > 64
                    || (slot.count == 0 && slot.item_id != 0)
                    || (slot.count > 0 && slot.item_id == 0)
            })
        {
            return Err(WorldError::InvalidData("invalid player inventory"));
        }
        Ok(())
    }
}

pub fn valid_position(x: f64, y: f64, z: f64) -> bool {
    x.is_finite()
        && y.is_finite()
        && z.is_finite()
        && x.abs() <= 30_000_000.0
        && z.abs() <= 30_000_000.0
        && (-64.0..=320.0).contains(&y)
}

pub struct World {
    root: PathBuf,
    seed: i64,
    spawn: RwLock<PlayerState>,
    changes: RwLock<WorldChanges>,
    nether_changes: RwLock<WorldChanges>,
    end_changes: RwLock<WorldChanges>,
    player_storage: Mutex<()>,
    on_block_change: RwLock<Option<BlockChangeHook>>,
    lighting: crate::lighting::LightEngine,
    on_light_update: RwLock<Option<LightUpdateHook>>,
    /// Text of every sign of the world (all dimensions).
    pub signs: std::sync::Arc<crate::signs::SignStore>,
}

impl World {
    const SPAWN_FILE: &str = "spawn";
    const SPAWN_VERSION: u8 = 1;

    #[cfg(test)]
    pub fn open(config: WorldConfig) -> Result<Self, WorldError> {
        Self::open_seeded(config, 0)
    }

    pub fn open_seeded(config: WorldConfig, configured_seed: i64) -> Result<Self, WorldError> {
        fs::create_dir_all(&config.path)?;
        let seed = resolve_seed(&config.path, configured_seed)?;
        let spawn_path = config.path.join(GENERATION_DIR).join(Self::SPAWN_FILE);
        let spawn = match fs::File::open(spawn_path) {
            Ok(file) => {
                // One version byte, three block coordinates, and the yaw in degrees.
                let mut bytes = Vec::new();
                file.take(18).read_to_end(&mut bytes)?;
                let mut reader = PacketReader::new(&bytes);
                if reader.read_u8()? != Self::SPAWN_VERSION {
                    return Err(WorldError::InvalidData("unsupported world spawn version"));
                }
                let x = reader.read_i32()?;
                let y = reader.read_i32()?;
                let z = reader.read_i32()?;
                let yaw = reader.read_f32()?;
                reader.finish()?;
                PlayerState::at_world_spawn(x, y, z, yaw)?
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                worldgen::with_seed(seed, || PlayerState::at_spawn(&config))
            }
            Err(error) => return Err(error.into()),
        };
        spawn.validate()?;
        fs::create_dir_all(config.path.join("players"))?;
        fs::create_dir_all(config.path.join("chunks"))?;
        let nether_root = config.path.join("DIM-1");
        fs::create_dir_all(nether_root.join("chunks"))?;
        let end_root = config.path.join("DIM1");
        fs::create_dir_all(end_root.join("chunks"))?;
        let changes = load_all_changes(&config.path, Dimension::Overworld)?;
        let end_changes = load_all_changes(&end_root, Dimension::End)?;
        let nether_changes = load_all_changes(&nether_root, Dimension::Nether)?;
        let signs = std::sync::Arc::new(crate::signs::SignStore::open(&config.path));
        let lighting = crate::lighting::LightEngine::new();
        lighting.set_sign_store(signs.clone());
        Ok(Self {
            root: config.path,
            seed,
            spawn: RwLock::new(spawn),
            changes: RwLock::new(changes),
            nether_changes: RwLock::new(nether_changes),
            end_changes: RwLock::new(end_changes),
            player_storage: Mutex::new(()),
            on_block_change: RwLock::new(None),
            lighting,
            on_light_update: RwLock::new(None),
            signs,
        })
    }

    pub(crate) fn seed(&self) -> i64 {
        self.seed
    }

    pub(crate) fn with_generation_seed<T>(&self, f: impl FnOnce() -> T) -> T {
        worldgen::with_seed(self.seed, f)
    }

    /// Root storage folder for a dimension (`<root>` for Overworld, `<root>/DIM-1` for Nether).
    pub fn dim_root(&self, dim: Dimension) -> PathBuf {
        match dim {
            Dimension::Overworld => self.root.clone(),
            Dimension::Nether => self.root.join("DIM-1"),
            Dimension::End => self.root.join("DIM1"),
        }
    }

    fn changes_for(&self, dim: Dimension) -> &RwLock<WorldChanges> {
        match dim {
            Dimension::Overworld => &self.changes,
            Dimension::Nether => &self.nether_changes,
            Dimension::End => &self.end_changes,
        }
    }

    pub fn set_block_change_hook(&self, hook: BlockChangeHook) {
        *self
            .on_block_change
            .write()
            .unwrap_or_else(|error| error.into_inner()) = Some(hook);
    }

    pub fn set_light_update_hook(&self, hook: LightUpdateHook) {
        *self
            .on_light_update
            .write()
            .unwrap_or_else(|error| error.into_inner()) = Some(hook);
    }

    fn emit_light_updates(&self, dim: Dimension, updates: Vec<(i32, i32, Vec<u8>)>) {
        if updates.is_empty() {
            return;
        }
        let hook = self
            .on_light_update
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        if let Some(hook) = hook {
            for (cx, cz, payload) in updates {
                hook(dim, cx, cz, payload);
            }
        }
    }

    fn chunk_changes_clone(&self, dim: Dimension, cx: i32, cz: i32) -> Option<ChunkChanges> {
        self.changes_for(dim)
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .get(&(cx, cz))
            .cloned()
    }

    pub(crate) fn with_cached_chunk<R>(
        &self,
        dim: Dimension,
        chunk: ChunkPos,
        sample: impl FnOnce(crate::lighting::CachedChunkRead<'_>) -> R,
    ) -> Option<R> {
        self.lighting.with_cached_chunk(dim, chunk, sample)
    }

    #[allow(dead_code)]
    pub(crate) fn sky_light_sync(&self, x: i32, y: i32, z: i32) -> u8 {
        self.sky_light_sync_in(Dimension::Overworld, x, y, z)
    }

    #[allow(dead_code)]
    pub(crate) fn sky_light_sync_in(&self, dim: Dimension, x: i32, y: i32, z: i32) -> u8 {
        self.with_generation_seed(|| {
            self.lighting.sky_light(dim, x, y, z, |cx, cz| self.chunk_changes_clone(dim, cx, cz))
        })
    }

    #[allow(dead_code)]
    pub(crate) fn block_light_sync(&self, x: i32, y: i32, z: i32) -> u8 {
        self.block_light_sync_in(Dimension::Overworld, x, y, z)
    }

    #[allow(dead_code)]
    pub(crate) fn block_light_sync_in(&self, dim: Dimension, x: i32, y: i32, z: i32) -> u8 {
        self.with_generation_seed(|| {
            self.lighting.block_light(dim, x, y, z, |cx, cz| self.chunk_changes_clone(dim, cx, cz))
        })
    }

    #[allow(dead_code)]
    pub fn notify_block_change(&self, x: i32, y: i32, z: i32, old_state: u32, new_state: u32) {
        self.notify_block_change_in(Dimension::Overworld, x, y, z, old_state, new_state);
    }

    pub fn notify_block_change_in(
        &self,
        dim: Dimension,
        x: i32,
        y: i32,
        z: i32,
        old_state: u32,
        new_state: u32,
    ) {
        let hook = self
            .on_block_change
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .clone();
        if let Some(hook) = hook {
            hook(dim, x, y, z, old_state, new_state);
        }
    }

    pub fn spawn_state(&self) -> PlayerState {
        self.spawn
            .read()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }

    /// Persists the world spawn before publishing it to readers.
    pub fn set_world_spawn(&self, x: i32, y: i32, z: i32, yaw: f32) -> Result<(), WorldError> {
        let updated = PlayerState::at_world_spawn(x, y, z, yaw)?;
        let mut spawn = self
            .spawn
            .write()
            .unwrap_or_else(|error| error.into_inner());
        let path = self.root.join(GENERATION_DIR).join(Self::SPAWN_FILE);
        let temporary = path.with_extension(format!("{:016x}.tmp", rand::random::<u64>()));
        let mut writer = PacketWriter::new();
        writer.put_u8(Self::SPAWN_VERSION);
        writer.put_i32(x);
        writer.put_i32(y);
        writer.put_i32(z);
        writer.put_f32(yaw);

        let mut file = OpenOptions::new().create_new(true).write(true).open(&temporary)?;
        let written = file.write_all(&writer.into_inner()).and_then(|()| file.sync_all());
        drop(file);
        if let Err(error) = written.and_then(|()| fs::rename(&temporary, path)) {
            let _ = fs::remove_file(temporary);
            return Err(error.into());
        }
        *spawn = updated;
        Ok(())
    }

    pub async fn load_player(self: &Arc<Self>, uuid: Uuid) -> Result<PlayerState, WorldError> {
        Ok(self.load_player_with_status(uuid).await?.0)
    }

    /// Loads a player's state and reports whether a saved player record exists.
    /// A saved state can be identical to the world spawn, so callers must not
    /// infer first login by comparing the state values.
    pub async fn load_player_with_status(
        self: &Arc<Self>,
        uuid: Uuid,
    ) -> Result<(PlayerState, bool), WorldError> {
        let world = self.clone();
        tokio::task::spawn_blocking(move || world.load_player_with_status_sync(uuid)).await?
    }

    pub async fn save_player(
        self: &Arc<Self>,
        uuid: Uuid,
        state: PlayerState,
    ) -> Result<(), WorldError> {
        let world = self.clone();
        tokio::task::spawn_blocking(move || world.save_player_sync(uuid, &state)).await?
    }

    #[allow(dead_code)]
    pub async fn chunk_packet(self: &Arc<Self>, x: i32, z: i32) -> Result<Vec<u8>, WorldError> {
        self.chunk_packet_in(Dimension::Overworld, x, z).await
    }

    pub async fn chunk_packet_in(
        self: &Arc<Self>,
        dim: Dimension,
        x: i32,
        z: i32,
    ) -> Result<Vec<u8>, WorldError> {
        let world = self.clone();
        tokio::task::spawn_blocking(move || world.chunk_packet_sync_in(dim, x, z)).await?
    }

    #[allow(dead_code)]
    pub async fn block_state(self: &Arc<Self>, x: i32, y: i32, z: i32) -> Result<u32, WorldError> {
        self.block_state_in(Dimension::Overworld, x, y, z).await
    }

    pub async fn block_state_in(
        self: &Arc<Self>,
        dim: Dimension,
        x: i32,
        y: i32,
        z: i32,
    ) -> Result<u32, WorldError> {
        let world = self.clone();
        tokio::task::spawn_blocking(move || world.block_state_sync_in(dim, x, y, z)).await?
    }

    #[allow(dead_code)]
    pub async fn set_block(
        self: &Arc<Self>,
        x: i32,
        y: i32,
        z: i32,
        state: u32,
    ) -> Result<u32, WorldError> {
        self.set_block_in(Dimension::Overworld, x, y, z, state).await
    }

    pub async fn set_block_in(
        self: &Arc<Self>,
        dim: Dimension,
        x: i32,
        y: i32,
        z: i32,
        state: u32,
    ) -> Result<u32, WorldError> {
        let world = self.clone();
        tokio::task::spawn_blocking(move || world.set_block_sync_in(dim, x, y, z, state)).await?
    }

    #[allow(dead_code)]
    pub async fn player_collides(
        self: &Arc<Self>,
        x: f64,
        y: f64,
        z: f64,
    ) -> Result<bool, WorldError> {
        self.player_collides_in(Dimension::Overworld, x, y, z).await
    }

    pub async fn player_collides_in(
        self: &Arc<Self>,
        dim: Dimension,
        x: f64,
        y: f64,
        z: f64,
    ) -> Result<bool, WorldError> {
        let world = self.clone();
        tokio::task::spawn_blocking(move || world.player_collides_sync_in(dim, x, y, z)).await?
    }

    #[allow(dead_code)]
    pub async fn is_supported(
        self: &Arc<Self>,
        x: f64,
        y: f64,
        z: f64,
    ) -> Result<bool, WorldError> {
        self.is_supported_in(Dimension::Overworld, x, y, z).await
    }

    pub async fn is_supported_in(
        self: &Arc<Self>,
        dim: Dimension,
        x: f64,
        y: f64,
        z: f64,
    ) -> Result<bool, WorldError> {
        let world = self.clone();
        tokio::task::spawn_blocking(move || world.is_supported_sync_in(dim, x, y, z)).await?
    }

    #[cfg(test)]
    fn player_collides_sync(&self, x: f64, y: f64, z: f64) -> Result<bool, WorldError> {
        self.player_collides_sync_in(Dimension::Overworld, x, y, z)
    }

    fn player_collides_sync_in(
        &self,
        dim: Dimension,
        x: f64,
        y: f64,
        z: f64,
    ) -> Result<bool, WorldError> {
        let (min_y, max_y) = (dim.min_y(), dim.max_y());
        for block_y in (y + 0.0001).floor() as i32..=(y + 1.7999).floor() as i32 {
            for block_z in (z - 0.2999).floor() as i32..=(z + 0.2999).floor() as i32 {
                for block_x in (x - 0.2999).floor() as i32..=(x + 0.2999).floor() as i32 {
                    if (min_y..max_y).contains(&block_y) {
                        let state = self.block_state_sync_in(dim, block_x, block_y, block_z)?;
                        // Ladders and scaffolding are climbed through, not walls.
                        if crate::blocks::is_solid(state) && !crate::vitals::passes_player(state) {
                            return Ok(true);
                        }
                    }
                }
            }
        }
        Ok(false)
    }

    #[cfg(test)]
    fn is_supported_sync(&self, x: f64, y: f64, z: f64) -> Result<bool, WorldError> {
        self.is_supported_sync_in(Dimension::Overworld, x, y, z)
    }

    fn is_supported_sync_in(
        &self,
        dim: Dimension,
        x: f64,
        y: f64,
        z: f64,
    ) -> Result<bool, WorldError> {
        let block_y = (y - 0.001).floor() as i32;
        if !(dim.min_y()..dim.max_y()).contains(&block_y) {
            return Ok(false);
        }
        for (offset_x, offset_z) in [(-0.29, -0.29), (-0.29, 0.29), (0.29, -0.29), (0.29, 0.29)] {
            if crate::blocks::is_solid(self.block_state_sync_in(
                dim,
                (x + offset_x).floor() as i32,
                block_y,
                (z + offset_z).floor() as i32,
            )?) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    #[cfg(test)]
    fn chunk_packet_sync(&self, chunk_x: i32, chunk_z: i32) -> Result<Vec<u8>, WorldError> {
        self.chunk_packet_sync_in(Dimension::Overworld, chunk_x, chunk_z)
    }

    pub(crate) fn chunk_packet_sync_in(
        &self,
        dim: Dimension,
        chunk_x: i32,
        chunk_z: i32,
    ) -> Result<Vec<u8>, WorldError> {
        let (packet, neighbor_updates) = self.with_generation_seed(|| {
            self.lighting.encode_chunk_packet(dim, chunk_x, chunk_z, |cx, cz| {
                self.chunk_changes_clone(dim, cx, cz)
            })
        });
        self.emit_light_updates(dim, neighbor_updates);
        Ok(packet)
    }

    pub(crate) fn block_state_sync(&self, x: i32, y: i32, z: i32) -> Result<u32, WorldError> {
        self.block_state_sync_in(Dimension::Overworld, x, y, z)
    }

    pub(crate) fn block_state_sync_in(
        &self,
        dim: Dimension,
        x: i32,
        y: i32,
        z: i32,
    ) -> Result<u32, WorldError> {
        validate_block_position_in(dim, x, y, z)?;
        let chunk = (x.div_euclid(16), z.div_euclid(16));
        let local = (x.rem_euclid(16), y, z.rem_euclid(16));
        let changes = self
            .changes_for(dim)
            .read()
            .unwrap_or_else(|error| error.into_inner());
        Ok(changes
            .get(&chunk)
            .and_then(|blocks| blocks.get(&local))
            .copied()
            .unwrap_or_else(|| self.with_generation_seed(|| generated_block_at(dim, x, y, z))))
    }

    pub(crate) fn set_block_sync(&self, x: i32, y: i32, z: i32, state: u32) -> Result<u32, WorldError> {
        self.set_block_sync_in(Dimension::Overworld, x, y, z, state)
    }

    pub(crate) fn set_block_sync_in(
        &self,
        dim: Dimension,
        x: i32,
        y: i32,
        z: i32,
        state: u32,
    ) -> Result<u32, WorldError> {
        validate_block_position_in(dim, x, y, z)?;
        let previous = {
            let chunk_key = (x.div_euclid(16), z.div_euclid(16));
            let local = (x.rem_euclid(16), y, z.rem_euclid(16));
            let base = self.with_generation_seed(|| generated_block_at(dim, x, y, z));
            // The dimension's write guard serializes its chunk files. Player
            // records and other dimensions can progress independently.
            let mut changes = self
                .changes_for(dim)
                .write()
                .unwrap_or_else(|error| error.into_inner());
            let previous = changes
                .get(&chunk_key)
                .and_then(|blocks| blocks.get(&local))
                .copied()
                .unwrap_or(base);
            if previous == state {
                return Ok(previous);
            }
            let mut updated = changes.get(&chunk_key).cloned().unwrap_or_default();
            if state == base {
                updated.remove(&local);
            } else {
                updated.insert(local, state);
            }
            append_record(&self.chunk_path_in(dim, chunk_key), &encode_chunk_changes(&updated))?;
            if updated.is_empty() {
                changes.remove(&chunk_key);
            } else {
                changes.insert(chunk_key, updated);
            }
            previous
        };
        let light_updates = self.with_generation_seed(|| {
            self.lighting.on_block_change(dim, x, y, z, previous, state, |cx, cz| {
                self.chunk_changes_clone(dim, cx, cz)
            })
        });
        self.emit_light_updates(dim, light_updates);
        self.notify_block_change_in(dim, x, y, z, previous, state);
        Ok(previous)
    }

    /// Apply one chunk's portion of a bulk edit. Resolve filters against the
    /// current snapshot under the write guard, after generating base terrain.
    pub(crate) fn edit_chunk(
        &self,
        dim: Dimension,
        chunk: ChunkPos,
        positions: &[BlockPos],
        target: impl Fn(BlockPos, u32) -> Option<u32>,
    ) -> Result<Vec<(i32, i32, i32, u32, u32)>, WorldError> {
        let bases = self.with_generation_seed(|| {
            positions.iter().map(|&(x, y, z)| {
                validate_block_position_in(dim, x, y, z)?;
                if (x.div_euclid(16), z.div_euclid(16)) != chunk {
                    return Err(WorldError::InvalidData("bulk edit crosses chunk boundary"));
                }
                Ok(generated_block_at(dim, x, y, z))
            }).collect::<Result<Vec<_>, WorldError>>()
        })?;
        let mut edits = Vec::new();
        {
            let mut changes = self.changes_for(dim).write().unwrap_or_else(|e| e.into_inner());
            let mut updated = changes.get(&chunk).cloned().unwrap_or_default();
            for (&(x, y, z), base) in positions.iter().zip(bases) {
                let local = (x.rem_euclid(16), y, z.rem_euclid(16));
                let old = updated.get(&local).copied().unwrap_or(base);
                let Some(new) = target((x, y, z), old) else { continue };
                if old == new {
                    continue;
                }
                if new == base {
                    updated.remove(&local);
                } else {
                    updated.insert(local, new);
                }
                edits.push((x, y, z, old, new));
            }
            if edits.is_empty() {
                return Ok(edits);
            }
            append_record(&self.chunk_path_in(dim, chunk), &encode_chunk_changes(&updated))?;
            if updated.is_empty() {
                changes.remove(&chunk);
            } else {
                changes.insert(chunk, updated);
            }
        }
        let updates = self.with_generation_seed(|| {
            self.lighting.on_block_changes(dim, &edits, |cx, cz| self.chunk_changes_clone(dim, cx, cz))
        });
        self.emit_light_updates(dim, updates);
        for &(x, y, z, old, new) in &edits {
            self.notify_block_change_in(dim, x, y, z, old, new);
        }
        Ok(edits)
    }

    /// Scans modified blocks in `dim` within horizontal Chebyshev `radius` of
    /// `(center_x, center_z)` matching `predicate`. Fast even for 128-block portal searches.
    pub(crate) fn find_modified_blocks_in_radius(
        &self,
        dim: Dimension,
        center_x: i32,
        center_z: i32,
        radius: i32,
        predicate: impl Fn(u32) -> bool,
    ) -> Vec<(i32, i32, i32, u32)> {
        let min_cx = (center_x - radius).div_euclid(16);
        let max_cx = (center_x + radius).div_euclid(16);
        let min_cz = (center_z - radius).div_euclid(16);
        let max_cz = (center_z + radius).div_euclid(16);
        let changes = self
            .changes_for(dim)
            .read()
            .unwrap_or_else(|error| error.into_inner());
        let mut found = Vec::new();
        for (&(cx, cz), blocks) in changes.iter() {
            if cx < min_cx || cx > max_cx || cz < min_cz || cz > max_cz {
                continue;
            }
            let base_x = cx * 16;
            let base_z = cz * 16;
            for (&(lx, y, lz), &state) in blocks {
                if !predicate(state) {
                    continue;
                }
                let wx = base_x + lx;
                let wz = base_z + lz;
                if (wx - center_x).abs() <= radius && (wz - center_z).abs() <= radius {
                    found.push((wx, y, wz, state));
                }
            }
        }
        found
    }

    fn chunk_path_in(&self, dim: Dimension, chunk: (i32, i32)) -> PathBuf {
        self.dim_root(dim)
            .join("chunks")
            .join(format!("{}.{}.rmc", chunk.0, chunk.1))
    }

    fn player_path(&self, uuid: Uuid) -> PathBuf {
        self.root.join("players").join(format!("{uuid}.rmp"))
    }

    fn load_player_sync(&self, uuid: Uuid) -> Result<PlayerState, WorldError> {
        Ok(self.load_player_with_status_sync(uuid)?.0)
    }

    fn load_player_with_status_sync(&self, uuid: Uuid) -> Result<(PlayerState, bool), WorldError> {
        let _guard = self
            .player_storage
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let Some((record, _)) = read_last_record(&self.player_path(uuid))? else {
            return Ok((self.spawn_state(), false));
        };
        Ok((PlayerState::decode(&record)?, true))
    }

    fn save_player_sync(&self, uuid: Uuid, state: &PlayerState) -> Result<(), WorldError> {
        state.validate()?;
        let _guard = self
            .player_storage
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        append_record(&self.player_path(uuid), &state.encode())
    }

    pub(crate) fn root(&self) -> &Path {
        &self.root
    }
}

fn resolve_seed(root: &Path, configured: i64) -> Result<i64, WorldError> {
    fn read_seed(directory: &Path) -> Result<Option<i64>, WorldError> {
        if !directory.try_exists()? {
            return Ok(None);
        }
        fs::read_to_string(directory.join(SEED_FILE))?
            .trim()
            .parse()
            .map(Some)
            .map_err(|_| WorldError::InvalidData("invalid worldgen/seed"))
    }

    let directory = root.join(GENERATION_DIR);
    let saved = if let Some(seed) = read_seed(&directory)? {
        seed
    } else {
        let mut seed = configured;
        for name in ["players", "chunks", "DIM-1", "DIM1", "level.json"] {
            if root.join(name).try_exists()? {
                seed = 0;
                break;
            }
        }

        // Renaming the populated directory publishes the seed in one step and cannot
        // replace the already populated directory of another opener.
        let temp = root.join(format!(".worldgen-{:016x}.tmp", rand::random::<u64>()));
        fs::create_dir(&temp)?;
        let temp_seed = temp.join(SEED_FILE);
        let written = (|| {
            let mut file = fs::File::create(&temp_seed)?;
            writeln!(file, "{seed}")?;
            file.sync_all()
        })();
        let published = written.and_then(|()| fs::rename(&temp, &directory));
        match published {
            Ok(()) => seed,
            Err(error) => {
                let _ = fs::remove_file(&temp_seed);
                let _ = fs::remove_dir(&temp);
                read_seed(&directory)?.ok_or(error)?
            }
        }
    };

    if saved != configured {
        return Err(WorldError::SeedMismatch { saved, configured });
    }
    Ok(saved)
}

fn generated_block_at(dim: Dimension, x: i32, y: i32, z: i32) -> u32 {
    match dim {
        Dimension::Overworld => terrain::block_at(x, y, z),
        Dimension::Nether => nether::block_at(x, y, z),
        Dimension::End => crate::end::block_at(x, y, z),
    }
}

fn validate_block_position_in(dim: Dimension, x: i32, y: i32, z: i32) -> Result<(), WorldError> {
    if x.unsigned_abs() > 30_000_000 || z.unsigned_abs() > 30_000_000 || !(dim.min_y()..dim.max_y()).contains(&y) {
        return Err(WorldError::InvalidData(
            "block position is outside world bounds",
        ));
    }
    Ok(())
}

fn load_all_changes(root: &Path, dim: Dimension) -> Result<WorldChanges, WorldError> {
    let mut all_changes = HashMap::new();
    for entry in fs::read_dir(root.join("chunks"))? {
        let entry = entry?;
        if !entry.file_type()?.is_file() || entry.path().extension().is_none_or(|ext| ext != "rmc")
        {
            continue;
        }
        let path = entry.path();
        let stem = path
            .file_stem()
            .and_then(|name| name.to_str())
            .ok_or(WorldError::InvalidData("invalid chunk record filename"))?;
        let (x, z) = stem
            .split_once('.')
            .ok_or(WorldError::InvalidData("invalid chunk record filename"))?;
        let chunk = (
            x.parse()
                .map_err(|_| WorldError::InvalidData("invalid chunk coordinate"))?,
            z.parse()
                .map_err(|_| WorldError::InvalidData("invalid chunk coordinate"))?,
        );
        let Some((record, _)) = read_last_record(&path)? else {
            continue;
        };
        let blocks = decode_chunk_changes(&record, dim)?;
        if !blocks.is_empty() {
            all_changes.insert(chunk, blocks);
        }
    }
    Ok(all_changes)
}

fn encode_chunk_changes(changes: &ChunkChanges) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_u8(CHUNK_VERSION);
    writer.put_varint(changes.len() as i32);
    for (&(x, y, z), &state) in changes {
        writer.put_i32(x);
        writer.put_i32(y);
        writer.put_i32(z);
        writer.put_varint(state as i32);
    }
    writer.into_inner()
}

fn decode_chunk_changes(bytes: &[u8], dim: Dimension) -> Result<ChunkChanges, WorldError> {
    let mut reader = PacketReader::new(bytes);
    if reader.read_u8()? != CHUNK_VERSION {
        return Err(WorldError::InvalidData("unsupported chunk record version"));
    }
    let count = reader.read_varint()?;
    if !(0..=98_304).contains(&count) {
        return Err(WorldError::InvalidData("invalid chunk change count"));
    }
    let mut changes = BTreeMap::new();
    for _ in 0..count {
        let x = reader.read_i32()?;
        let y = reader.read_i32()?;
        let z = reader.read_i32()?;
        let state = reader.read_varint()?;
        if state < 0 {
            return Err(WorldError::InvalidData("negative block state"));
        }
        let state = state as u32;
        if !(0..16).contains(&x) || !(0..16).contains(&z) || !(dim.min_y()..dim.max_y()).contains(&y)
        {
            return Err(WorldError::InvalidData("invalid local block position"));
        }
        if changes.insert((x, y, z), state).is_some() {
            return Err(WorldError::InvalidData("duplicate block change"));
        }
    }
    reader.finish()?;
    Ok(changes)
}

fn read_last_record(path: &Path) -> Result<Option<(Vec<u8>, u64)>, WorldError> {
    let mut file = match OpenOptions::new().read(true).open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    if file.metadata()?.len() > MAX_LOG_SIZE {
        return Err(WorldError::InvalidData("record log exceeds size limit"));
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    let mut position = 0_usize;
    let mut last = None;
    while position < bytes.len() {
        let record_start = position;
        let Some(length) = read_u32(&bytes, &mut position) else {
            break;
        };
        let length = length as usize;
        if length == 0 || length > MAX_RECORD_SIZE || position + length + 8 > bytes.len() {
            break;
        }
        let end = position + length;
        let payload = &bytes[position..end];
        position = end;
        let checksum = read_u32(&bytes, &mut position).expect("checked record checksum");
        let marker = read_u32(&bytes, &mut position).expect("checked record marker");
        if marker != COMMIT_MARKER || crc32fast::hash(payload) != checksum {
            break;
        }
        // The cursor can advance into an incomplete or corrupt next record.
        // Only a verified commit is a safe append boundary.
        last = Some((payload, position as u64));
        if position != record_start + length + 12 {
            return Err(WorldError::InvalidData("invalid record boundary"));
        }
    }
    Ok(last.map(|(record, end)| (record.to_vec(), end)))
}

fn write_record(file: &mut fs::File, payload: &[u8]) -> std::io::Result<()> {
    let mut record = Vec::with_capacity(payload.len() + 12);
    record.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    record.extend_from_slice(payload);
    record.extend_from_slice(&crc32fast::hash(payload).to_be_bytes());
    record.extend_from_slice(&COMMIT_MARKER.to_be_bytes());
    file.write_all(&record)
}

fn append_record(path: &Path, payload: &[u8]) -> Result<(), WorldError> {
    if payload.is_empty() || payload.len() > MAX_RECORD_SIZE {
        return Err(WorldError::InvalidData("invalid record length"));
    }
    let last = read_last_record(path)?;
    let valid_length = last.as_ref().map_or(0, |(_, length)| *length);
    if let Some((previous, _)) = last {
        if valid_length + payload.len() as u64 + 12 > COMPACT_AT {
            // Keep one fallback snapshot. Never truncate the only valid copy.
            let tmp = path.with_extension(format!("{:016x}.tmp", rand::random::<u64>()));
            let mut file = OpenOptions::new().create_new(true).write(true).open(&tmp)?;
            let result = (|| -> std::io::Result<()> {
                write_record(&mut file, &previous)?;
                write_record(&mut file, payload)?;
                file.sync_all()?;
                drop(file);
                fs::rename(&tmp, path)
            })();
            if result.is_err() {
                let _ = fs::remove_file(tmp);
            }
            return result.map_err(Into::into);
        }
    }
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    file.set_len(valid_length)?;
    file.seek(SeekFrom::Start(valid_length))?;
    write_record(&mut file, payload)?;
    file.sync_data()?;
    Ok(())
}

fn read_u32(bytes: &[u8], position: &mut usize) -> Option<u32> {
    let end = position.checked_add(4)?;
    let value = u32::from_be_bytes(bytes.get(*position..end)?.try_into().ok()?);
    *position = end;
    Some(value)
}

#[derive(Debug, Error)]
pub enum WorldError {
    #[error("world I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid world record: {0}")]
    Codec(#[from] CodecError),
    #[error("invalid world data: {0}")]
    InvalidData(&'static str),
    #[error("game.seed is {configured}, but this world uses {saved}. Set game.seed to {saved} or select a new world.path")]
    SeedMismatch { saved: i64, configured: i64 },
    #[error("world storage task failed: {0}")]
    Task(#[from] tokio::task::JoinError),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_config() -> WorldConfig {
        WorldConfig {
            path: std::env::temp_dir().join(format!("rustmc-world-{}", rand::random::<u64>())),
            ..WorldConfig::default()
        }
    }

    fn test_world() -> World {
        World::open(test_config()).unwrap()
    }

    #[test]
    fn opened_world_uses_and_persists_its_generation_seed() {
        let config = test_config();
        let seeded = World::open_seeded(config.clone(), -42).unwrap();
        let spawn = seeded.spawn_state();
        let (sx, sy, sz) = (spawn.x.floor() as i32, spawn.y as i32, spawn.z.floor() as i32);
        let floor = seeded.with_generation_seed(|| worldgen::height_at(sx, sz));
        assert!((terrain::SEA_LEVEL..=110).contains(&floor));
        assert!(crate::blocks::is_replaceable(seeded.block_state_sync(sx, sy, sz).unwrap()));
        let position = (8, 8);
        let column = |world: &World| -> Vec<u32> {
            (terrain::MIN_Y..320)
                .map(|y| world.block_state_sync(position.0, y, position.1).unwrap())
                .collect()
        };
        let blocks = column(&seeded);
        let legacy: Vec<_> = (terrain::MIN_Y..320)
            .map(|y| terrain::block_at(position.0, y, position.1))
            .collect();
        assert_ne!(blocks, legacy);

        let modified_y = 100;
        let modified = crate::blocks::BEDROCK;
        seeded.set_block_sync(position.0, modified_y, position.1, modified).unwrap();
        drop(seeded);
        assert!(matches!(World::open_seeded(config.clone(), 0), Err(WorldError::SeedMismatch { saved: -42, configured: 0 })));

        let reopened = World::open_seeded(config.clone(), -42).unwrap();
        assert_eq!(reopened.seed(), -42);
        let again = reopened.spawn_state();
        assert_eq!((again.x, again.y, again.z), (spawn.x, spawn.y, spawn.z));
        let mut expected = blocks;
        expected[(modified_y - terrain::MIN_Y) as usize] = modified;
        assert_eq!(column(&reopened), expected);
        fs::remove_dir_all(config.path).unwrap();
    }

    #[test]
    fn legacy_world_with_missing_seed_metadata_keeps_its_original_terrain() {
        let config = test_config();
        fs::create_dir_all(config.path.join("DIM-1/chunks")).unwrap();
        assert!(matches!(World::open_seeded(config.clone(), 42), Err(WorldError::SeedMismatch { saved: 0, configured: 42 })));

        let world = World::open(config.clone()).unwrap();
        assert_eq!(world.seed(), 0);
        let (x, y, z) = (8, 72, 8);
        assert_eq!(world.block_state_sync(x, y, z).unwrap(), terrain::block_at(x, y, z));
        fs::remove_dir_all(config.path).unwrap();
    }

    #[test]
    fn concurrent_openers_cannot_assign_different_seeds_to_one_save() {
        let config = test_config();
        fs::create_dir(&config.path).unwrap();
        let barrier = std::sync::Barrier::new(2);
        let (first, second) = std::thread::scope(|scope| {
            let first = scope.spawn(|| {
                barrier.wait();
                resolve_seed(&config.path, 1)
            });
            let second = scope.spawn(|| {
                barrier.wait();
                resolve_seed(&config.path, -2)
            });
            (first.join().unwrap(), second.join().unwrap())
        });
        assert!(matches!((first, second),
            (Ok(1), Err(WorldError::SeedMismatch { saved: 1, configured: -2 }))
                | (Err(WorldError::SeedMismatch { saved: -2, configured: 1 }), Ok(-2))
        ));
        fs::remove_dir_all(config.path).unwrap();
    }

    #[test]
    fn player_record_round_trip() {
        let world = test_world();
        let uuid = Uuid::from_bytes([7; 16]);
        let mut state = world.load_player_sync(uuid).unwrap();
        state.x = 12.5;
        state.z = -8.25;
        state.food = 17;
        state.exhaustion = 2.5;
        state.food_tick_timer = 79;
        state.recipe_book_settings = [0b01, 0b10, 0b11, 0];
        state.statistics.deaths = 12;
        state.statistics.jumps = 4_321;
        state.inventory.add(28, 3);
        world.save_player_sync(uuid, &state).unwrap();
        assert_eq!(world.load_player_sync(uuid).unwrap(), state);
        let mut version_8 = state.encode();
        version_8[0] = 8;
        version_8.truncate(version_8.len() - 16);
        let legacy = PlayerState::decode(&version_8).unwrap();
        assert_eq!(legacy.recipe_book_settings, state.recipe_book_settings);
        assert_eq!(legacy.statistics, PlayerStatistics::default());
        fs::remove_dir_all(world.root()).unwrap();
    }

    #[test]
    fn player_statistics_increment_without_overflow() {
        let mut stats = PlayerStatistics::default();
        stats.record_death();
        stats.record_jump();
        assert_eq!(stats, PlayerStatistics { deaths: 1, jumps: 1 });
        stats.deaths = i64::MAX as u64;
        stats.record_death();
        assert_eq!(stats.deaths, i64::MAX as u64);
    }

    #[test]
    fn saved_player_equal_to_spawn_is_still_recognized_as_saved() {
        let world = test_world();
        let uuid = Uuid::from_bytes([19; 16]);
        let spawn = world.spawn_state();

        assert_eq!(world.load_player_with_status_sync(uuid).unwrap(), (spawn.clone(), false));
        world.save_player_sync(uuid, &spawn).unwrap();

        let (loaded, has_saved_state) = world.load_player_with_status_sync(uuid).unwrap();
        assert_eq!(loaded, spawn);
        assert!(has_saved_state);
        fs::remove_dir_all(world.root()).unwrap();
    }

    #[test]
    fn enchanted_and_damaged_items_round_trip_in_player_saves() {
        let mut state = PlayerState::at_spawn(&WorldConfig::default());
        let mut pick = crate::inventory::ItemStack::new(933, 1);
        pick.meta.damage = 42;
        pick.meta.repair_cost = 3;
        pick.set_enchant(crate::enchant::ids::EFFICIENCY, 5);
        pick.set_enchant(crate::enchant::ids::MENDING, 1);
        pick.set_custom_name(Some("Pick"));
        state.inventory.slots[36] = pick;
        state.inventory.slots[37] = crate::inventory::ItemStack::new(28, 5);
        let loaded = PlayerState::decode(&state.encode()).unwrap();
        assert_eq!(loaded.inventory.slots[36], pick);
        assert_eq!(loaded.inventory.slots[37], crate::inventory::ItemStack::new(28, 5));
        assert_eq!(loaded, state);
    }

    #[test]
    fn full_inventory_round_trips_and_old_versions_still_load() {
        let mut state = PlayerState::at_spawn(&WorldConfig::default());
        state.inventory.slots[9] = crate::inventory::ItemStack::new(28, 5);
        state.inventory.slots[5] = crate::inventory::ItemStack::new(954, 1);
        state.inventory.slots[45] = crate::inventory::ItemStack::new(35, 64);
        state.inventory.selected = 3;
        state.xp_level = 7;
        state.xp_progress = 0.25;
        state.xp_total = 96;
        state.respawn_pos = Some((12, 65, -8));
        assert_eq!(PlayerState::decode(&state.encode()).unwrap(), state);

        // Version 4 record (no XP / respawn fields) still loads with defaults.
        let mut v4 = PacketWriter::new();
        v4.put_u8(4);
        v4.put_f64(1.5);
        v4.put_f64(70.0);
        v4.put_f64(-3.5);
        v4.put_f32(10.0);
        v4.put_f32(5.0);
        v4.put_f32(18.0);
        v4.put_varint(15);
        v4.put_f32(2.0);
        v4.put_u8(0);
        v4.put_bool(true);
        v4.put_f32(1.0);
        v4.put_varint(7);
        for _ in 0..crate::inventory::SLOT_COUNT {
            v4.put_varint(0);
            v4.put_varint(0);
        }
        v4.put_u8(1);
        let loaded_v4 = PlayerState::decode(&v4.into_inner()).unwrap();
        assert_eq!(loaded_v4.xp_level, 0);
        assert_eq!(loaded_v4.xp_progress, 0.0);
        assert_eq!(loaded_v4.xp_total, 0);
        assert_eq!(loaded_v4.respawn_pos, None);
        assert_eq!(loaded_v4.statistics, PlayerStatistics::default());

        // Hand-built version 2 and 3 records with a hotbar-only inventory.
        for version in [2_u8, 3] {
            let mut writer = PacketWriter::new();
            writer.put_u8(version);
            writer.put_f64(1.5);
            writer.put_f64(70.0);
            writer.put_f64(-3.5);
            writer.put_f32(10.0);
            writer.put_f32(5.0);
            writer.put_f32(18.0);
            writer.put_varint(15);
            writer.put_f32(2.0);
            writer.put_u8(0);
            writer.put_bool(true);
            if version >= 3 {
                writer.put_f32(1.0);
                writer.put_varint(7);
            }
            for index in 0..9 {
                if index == 2 {
                    writer.put_varint(35);
                    writer.put_varint(12);
                } else {
                    writer.put_varint(0);
                    writer.put_varint(0);
                }
            }
            writer.put_u8(2);
            let loaded = PlayerState::decode(&writer.into_inner()).unwrap();
            assert_eq!(loaded.inventory.slots[38].item_id, 35);
            assert_eq!(loaded.inventory.slots[38].count, 12);
            assert_eq!(loaded.inventory.selected, 2);
            assert_eq!(loaded.inventory.selected_slot().count, 12);
            assert!(loaded.inventory.slots[..36].iter().all(|slot| slot.is_empty()));
        }

        // Version 1 had no inventory at all.
        let mut writer = PacketWriter::new();
        writer.put_u8(1);
        writer.put_f64(1.5);
        writer.put_f64(70.0);
        writer.put_f64(-3.5);
        writer.put_f32(10.0);
        writer.put_f32(5.0);
        writer.put_f32(18.0);
        writer.put_varint(15);
        writer.put_f32(2.0);
        writer.put_u8(0);
        writer.put_bool(true);
        let loaded = PlayerState::decode(&writer.into_inner()).unwrap();
        assert!(loaded.inventory.slots.iter().all(|slot| slot.is_empty()));
    }

    #[test]
    fn world_spawn_survives_restart_and_rejects_invalid_updates() {
        let config = test_config();
        let world = World::open(config.clone()).unwrap();
        world.set_world_spawn(-14, 85, 21, 145.5).unwrap();
        assert!(world.set_world_spawn(0, 900, 0, 0.0).is_err());
        assert!(world.set_world_spawn(0, 85, 0, f32::NAN).is_err());
        let saved = world.spawn_state();
        assert_eq!((saved.x, saved.y, saved.z, saved.yaw), (-13.5, 85.0, 21.5, 145.5));
        drop(world);
        let reopened = World::open(config.clone()).unwrap();
        assert_eq!(reopened.spawn_state(), saved);
        assert_eq!(reopened.load_player_sync(Uuid::from_u128(77)).unwrap(), saved);
        drop(reopened);
        fs::write(config.path.join(GENERATION_DIR).join(World::SPAWN_FILE), [1, 2]).unwrap();
        assert!(World::open(config.clone()).is_err());
        fs::remove_dir_all(config.path).unwrap();
    }

    #[test]
    fn bulk_edit_rejects_mixed_chunks_and_only_publishes_committed_changes() {
        let world = test_world();
        let dim = Dimension::Overworld;
        let pos = (0, 250, 0);
        let old = world.block_state_sync(0, 250, 0).unwrap();
        let new = if old == crate::blocks::AIR { crate::blocks::STONE } else { crate::blocks::AIR };
        let apply = |positions: &[BlockPos]| world.edit_chunk(dim, (0, 0), positions, |_, _| Some(new));
        assert!(apply(&[pos, (16, 250, 0)]).is_err());
        let path = world.chunk_path_in(dim, (0, 0));
        assert!(!path.exists());
        fs::create_dir(&path).unwrap();
        assert!(apply(&[pos]).is_err());
        assert_eq!(world.block_state_sync(0, 250, 0).unwrap(), old);
        fs::remove_dir(&path).unwrap();
        let edits = apply(&[pos, (1, 250, 0)]).unwrap();
        assert!(!edits.is_empty());
        let (payload, _) = read_last_record(&path).unwrap().unwrap();
        assert_eq!(fs::metadata(&path).unwrap().len(), payload.len() as u64 + 12);
        fs::remove_dir_all(world.root()).unwrap();
    }

    #[test]
    fn compaction_preserves_fallback_and_repairs_corrupt_commit() {
        let dir = test_config().path;
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sample.rmc");
        let size = COMPACT_AT as usize / 3;
        for value in 1..=6 {
            append_record(&path, &vec![value; size]).unwrap();
        }
        let bytes = fs::read(&path).unwrap();
        assert_eq!(bytes.len(), 2 * (size + 12));
        assert_eq!(read_last_record(&path).unwrap().unwrap().0, vec![6; size]);
        for cut in [4, 13, size + 11, size + 12] {
            let mut damaged = bytes[..size + 12 + cut].to_vec();
            *damaged.last_mut().unwrap() ^= 1;
            fs::write(&path, damaged).unwrap();
            let (fallback, offset) = read_last_record(&path).unwrap().unwrap();
            assert_eq!(fallback, vec![5; size]);
            assert_eq!(offset, (size + 12) as u64);
            append_record(&path, b"repaired").unwrap();
            assert_eq!(read_last_record(&path).unwrap().unwrap().0, b"repaired");
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn ignores_incomplete_tail_and_repairs_it_on_next_save() {
        let world = test_world();
        let uuid = Uuid::from_bytes([8; 16]);
        let state = world.load_player_sync(uuid).unwrap();
        let path = world.player_path(uuid);
        world.save_player_sync(uuid, &state).unwrap();
        OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(&[0, 20, 1])
            .unwrap();
        assert_eq!(world.load_player_sync(uuid).unwrap(), state);
        let mut moved = state.clone();
        moved.x = 4.0;
        world.save_player_sync(uuid, &moved).unwrap();
        assert_eq!(world.load_player_sync(uuid).unwrap(), moved);
        fs::remove_dir_all(world.root()).unwrap();
    }

    #[test]
    fn block_changes_survive_reopening_the_world() {
        let world = test_world();
        let root = world.root().to_path_buf();
        let h = terrain::column(-1, -1).height;
        assert_eq!(world.set_block_sync(-1, h, -1, 0).unwrap(), terrain::block_at(-1, h, -1));
        let above = terrain::block_at(-1, h + 1, -1);
        assert_eq!(world.set_block_sync(-1, h + 1, -1, terrain::STONE).unwrap(), above);
        drop(world);
        let world = World::open(WorldConfig {
            path: root.clone(),
            ..WorldConfig::default()
        })
        .unwrap();
        assert_eq!(world.block_state_sync(-1, h, -1).unwrap(), 0);
        assert_eq!(world.block_state_sync(-1, h + 1, -1).unwrap(), terrain::STONE);
        let packet = world.chunk_packet_sync(-1, -1).unwrap();
        assert!(packet.len() > 50_000);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn player_collision_and_support_use_world_blocks() {
        let world = test_world();
        // Stand on the highest solid block of the column (trees/plants above are cleared).
        let h = terrain::column(0, 0).height;
        for y in h + 1..h + 4 {
            world.set_block_sync(0, y, 0, 0).unwrap();
        }
        let top = f64::from(h + 1);
        assert!(!world.player_collides_sync(0.5, top, 0.5).unwrap());
        assert!(world.player_collides_sync(0.5, top - 1.0, 0.5).unwrap());
        assert!(world.is_supported_sync(0.5, top, 0.5).unwrap());
        assert!(!world.is_supported_sync(0.5, top + 5.0, 0.5).unwrap());
        fs::remove_dir_all(world.root()).unwrap();
    }

    #[test]
    fn rejects_non_finite_positions() {
        assert!(!valid_position(f64::NAN, 65.0, 0.0));
        assert!(!valid_position(0.0, f64::INFINITY, 0.0));
        assert!(valid_position(0.5, 65.0, 0.5));
    }

    #[test]
    fn nether_dimension_storage_and_player_dimension_persist() {
        let world = test_world();
        let root = world.root().to_path_buf();
        let uuid = Uuid::from_bytes([11; 16]);

        // Save player in Nether and verify round-trip.
        let mut state = world.load_player_sync(uuid).unwrap();
        state.dimension = Dimension::Nether;
        state.y = 64.0;
        world.save_player_sync(uuid, &state).unwrap();
        assert_eq!(world.load_player_sync(uuid).unwrap().dimension, Dimension::Nether);

        // Nether block edits live in DIM-1 and do not affect Overworld at same coords.
        world
            .set_block_sync_in(Dimension::Nether, 3, 64, 3, crate::blocks::OBSIDIAN)
            .unwrap();
        assert_eq!(
            world.block_state_sync_in(Dimension::Nether, 3, 64, 3).unwrap(),
            crate::blocks::OBSIDIAN
        );
        assert_eq!(
            world.block_state_sync_in(Dimension::Overworld, 3, 64, 3).unwrap(),
            terrain::block_at(3, 64, 3)
        );
        assert!(root.join("DIM-1").join("chunks").join("0.0.rmc").exists());

        // Reopen world and verify Nether edits persisted.
        drop(world);
        let reopened = World::open(WorldConfig {
            path: root.clone(),
            ..WorldConfig::default()
        })
        .unwrap();
        assert_eq!(
            reopened.block_state_sync_in(Dimension::Nether, 3, 64, 3).unwrap(),
            crate::blocks::OBSIDIAN
        );
        assert_eq!(
            reopened.load_player_sync(uuid).unwrap().dimension,
            Dimension::Nether
        );

        // Version 6 record (no dimension byte) loads as Overworld.
        let mut v6 = PacketWriter::new();
        v6.put_u8(6);
        v6.put_f64(1.5);
        v6.put_f64(70.0);
        v6.put_f64(-3.5);
        v6.put_f32(0.0);
        v6.put_f32(0.0);
        v6.put_f32(20.0);
        v6.put_varint(20);
        v6.put_f32(5.0);
        v6.put_u8(0);
        v6.put_bool(true);
        v6.put_f32(0.0);
        v6.put_varint(0);
        for _ in 0..crate::inventory::SLOT_COUNT {
            v6.put_varint(0);
            v6.put_varint(0);
        }
        v6.put_u8(0);
        v6.put_varint(0);
        v6.put_f32(0.0);
        v6.put_varint(0);
        v6.put_bool(false);
        v6.put_bool(false);
        v6.put_f32(0.0);
        let decoded_v6 = PlayerState::decode(&v6.into_inner()).unwrap();
        assert_eq!(decoded_v6.dimension, Dimension::Overworld);

        fs::remove_dir_all(root).unwrap();
    }
}
