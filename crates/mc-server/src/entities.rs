#![allow(irrefutable_let_patterns, clippy::irrefutable_let_patterns)] // more kinds (mobs) will follow
#![allow(dead_code)] // public API consumed by later modules (mobs, combat)

//! Server-side entity system (currently dropped items).
//!
//! [`EntityManager`] is shared (`Arc`) between the tick task and every
//! connection, exactly like `PlayerRegistry`. Entity ids come from the
//! registry's allocator so they never collide with player ids.
//!
//! API for other modules (mobs, combat, ...):
//! * [`EntityManager::spawn`] / [`EntityManager::spawn_item`] create entities;
//!   [`EntityKind`] is the extension point (add `Mob { .. }` variants and teach
//!   `spawn_packets`/`step` about them).
//! * [`EntityManager::damage`] subtracts health and removes the entity at 0
//!   (returns `true` when it died); [`EntityManager::remove`] removes it
//!   unconditionally; [`EntityManager::nearby`] lists entities within a radius;
//!   [`EntityManager::get`] returns one; [`EntityManager::set_velocity`] pushes it.
//! * Throwing/dropping helpers: [`EntityManager::drop_block_item`],
//!   [`EntityManager::throw_item`], [`EntityManager::scatter_inventory`].
//! * [`EntityManager::pickup`] is called from a player's connection loop and
//!   moves nearby items into that player's inventory.
//!
//! Clients only see entities within [`VIEW_RANGE`] blocks; spawn / destroy
//! packets are sent as players come into and out of range, so players that
//! join later receive existing entities on the next tick (20 TPS).
//!
//! Packets (protocol 774): Spawn Entity 0x01, Remove Entities 0x4b, Set Entity
//! Metadata 0x61 (index 8 = item stack, serializer 7), Update Entity Position
//! 0x33 (1/4096 deltas), Sync Entity Position 0x23, Set Entity Velocity 0x63,
//! Take Item Entity 0x7a.

use std::{
    collections::{BTreeMap, HashSet},
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};

use mc_protocol::{codec::PacketWriter, play};
use tokio::{sync::watch, task::JoinHandle};
use uuid::Uuid;

use crate::{
    animals,
    combat::DamageSource,
    experience,
    game_state::{GameState, LevelState},
    inventory::{Inventory, ItemStack},
    mobs::{self, MobKind, MobState},
    nether_mobs,
    players::{Packet, PlayerCommand, PlayerRegistry},
    projectiles::{self, ProjectileEffect, ProjectileKind, ProjectileState, TargetBox},
    sounds,
    world::{Dimension, World},
};

mod animal_ext;
pub use animal_ext::{AnimalInteractCtx, AnimalInteractOutcome, apply_interact_outcome};
mod end_ext;
mod fire_ext;
mod nether_ext;
mod structure_ext;
mod vehicle_ext;
mod vitals_ext;

pub use vehicle_ext::{InteractCtx, InteractResult, OpenInventory, PlaceOutcome, PlaceRequest, VehicleMove};

pub const SERVER_ENTITY_VELOCITY_ID: i32 = 0x63;
pub const SERVER_TAKE_ITEM_ENTITY_ID: i32 = 0x7a;
/// Registry id of `minecraft:item` in 1.21.11 (entities.json).
pub const ITEM_ENTITY_TYPE: i32 = 71;
/// Registry id of `minecraft:falling_block` in 1.21.11 (entities.json).
pub const FALLING_BLOCK_ENTITY_TYPE: i32 = 51;
/// Metadata index of the item stack of an item entity.
const ITEM_METADATA_INDEX: u8 = 8;
/// Metadata serializer id for an item stack.
const METADATA_ITEM_STACK: i32 = 7;

pub const GRAVITY: f64 = 0.04;
pub const DRAG: f64 = 0.98;
pub const GROUND_FRICTION: f64 = 0.6;
pub const DESPAWN_AGE: u32 = 6000;
pub const VIEW_RANGE: f64 = 64.0;
pub const DEFAULT_ITEM_HEALTH: f32 = 5.0;
const HALF_WIDTH: f64 = 0.125;
const HEIGHT: f64 = 0.25;
const FALLING_BLOCK_HALF_WIDTH: f64 = 0.49;
const FALLING_BLOCK_HEIGHT: f64 = 0.98;
const FALLING_BLOCK_MAX_AGE: u32 = 600;
const SYNC_INTERVAL: u64 = 60;
const VOID_Y: f64 = -128.0;

#[derive(Clone, Debug, PartialEq)]
pub enum EntityKind {
    Item {
        stack: ItemStack,
        /// Ticks until the item may be picked up.
        pickup_delay: u16,
        /// Ticks lived; the item despawns at [`DESPAWN_AGE`].
        age: u32,
    },
    Mob(MobState),
    FallingBlock {
        /// Vanilla block state id carried in Spawn Entity `objectData`.
        block_state: u32,
        /// Ticks lived; drops as an item after [`FALLING_BLOCK_MAX_AGE`].
        age: u32,
    },
    Projectile(ProjectileState),
    ExperienceOrb {
        value: i32,
        age: u32,
    },
    /// Ghast large fireball / blaze small fireball (see `nether_mobs`).
    Fireball(nether_mobs::FireballState),
    /// Ender dragon, end crystal and eye of ender (see `end_dragon`).
    End(crate::end_dragon::EndEntity),
    /// Boats, minecarts, item frames, paintings, armor stands, leash knots (see `vehicles`).
    Extra(crate::vehicles::ExtraEntity),
}

impl EntityKind {
    pub fn type_id(&self) -> i32 {
        match self {
            EntityKind::Item { .. } => ITEM_ENTITY_TYPE,
            EntityKind::Mob(mob) => mob.kind.type_id(),
            EntityKind::FallingBlock { .. } => FALLING_BLOCK_ENTITY_TYPE,
            EntityKind::Projectile(proj) => proj.kind.type_id(),
            EntityKind::ExperienceOrb { .. } => experience::EXPERIENCE_ORB_ENTITY_TYPE,
            EntityKind::Fireball(fb) => fb.type_id(),
            EntityKind::End(e) => e.type_id(),
            EntityKind::Extra(x) => x.type_id(),
        }
    }

    pub fn object_data(&self) -> i32 {
        match self {
            EntityKind::FallingBlock { block_state, .. } => *block_state as i32,
            EntityKind::Projectile(proj) => proj.shooter_id,
            EntityKind::Fireball(fb) => fb.shooter_id,
            EntityKind::Extra(x) => x.object_data(),
            _ => 0,
        }
    }

    pub fn half_width(&self) -> f64 {
        match self {
            EntityKind::Item { .. } => HALF_WIDTH,
            EntityKind::Mob(mob) => mob.half_width(),
            EntityKind::FallingBlock { .. } => FALLING_BLOCK_HALF_WIDTH,
            EntityKind::Projectile(proj) => proj.kind.half_width(),
            EntityKind::ExperienceOrb { .. } => experience::ORB_HALF_WIDTH,
            EntityKind::Fireball(fb) => fb.half_width(),
            EntityKind::End(e) => e.half_width(),
            EntityKind::Extra(x) => x.half_width(),
        }
    }

    pub fn height(&self) -> f64 {
        match self {
            EntityKind::Item { .. } => HEIGHT,
            EntityKind::Mob(mob) => mob.height(),
            EntityKind::FallingBlock { .. } => FALLING_BLOCK_HEIGHT,
            EntityKind::Projectile(proj) => proj.kind.height(),
            EntityKind::ExperienceOrb { .. } => experience::ORB_HEIGHT,
            EntityKind::Fireball(fb) => fb.height(),
            EntityKind::End(e) => e.height(),
            EntityKind::Extra(x) => x.height(),
        }
    }

    pub fn max_health(&self) -> f32 {
        match self {
            EntityKind::Item { .. } => DEFAULT_ITEM_HEALTH,
            EntityKind::Mob(mob) => mob.max_health(),
            EntityKind::End(e) => e.max_health(),
            EntityKind::Extra(_) => 20.0,
            EntityKind::FallingBlock { .. }
            | EntityKind::Projectile(_)
            | EntityKind::Fireball(_)
            | EntityKind::ExperienceOrb { .. } => 1.0,
        }
    }

    /// Vanilla entity type name without `minecraft:` namespace (e.g. `"cow"`, `"item"`).
    pub fn type_name(&self) -> &'static str {
        match self {
            EntityKind::Item { .. } => "item",
            EntityKind::Mob(mob) => mob.kind.name(),
            EntityKind::FallingBlock { .. } => "falling_block",
            EntityKind::Projectile(proj) => match proj.kind {
                ProjectileKind::Arrow => "arrow",
                ProjectileKind::Snowball => "snowball",
                ProjectileKind::Egg => "egg",
                ProjectileKind::EnderPearl => "ender_pearl",
                ProjectileKind::SplashPotion => "splash_potion",
                ProjectileKind::LingeringPotion => "lingering_potion",
            },
            EntityKind::ExperienceOrb { .. } => "experience_orb",
            EntityKind::Fireball(fb) => fb.type_name(),
            EntityKind::End(e) => e.type_name(),
            EntityKind::Extra(x) => x.type_name(),
        }
    }

    /// Human-readable display name used in command feedback.
    pub fn display_name(&self) -> &'static str {
        match self {
            EntityKind::Item { .. } => "Item",
            EntityKind::Mob(mob) => mob.kind.display_name(),
            EntityKind::FallingBlock { .. } => "Falling Block",
            EntityKind::Projectile(proj) => match proj.kind {
                ProjectileKind::Arrow => "Arrow",
                ProjectileKind::Snowball => "Snowball",
                ProjectileKind::Egg => "Thrown Egg",
                ProjectileKind::EnderPearl => "Thrown Ender Pearl",
                ProjectileKind::SplashPotion => "Splash Potion",
                ProjectileKind::LingeringPotion => "Lingering Potion",
            },
            EntityKind::ExperienceOrb { .. } => "Experience Orb",
            EntityKind::Fireball(fb) => fb.display_name(),
            EntityKind::End(e) => e.display_name(),
            EntityKind::Extra(x) => x.type_name(),
        }
    }

    pub fn is_undead(&self) -> bool {
        matches!(
            self,
            EntityKind::Mob(mob) if matches!(
                mob.kind,
                MobKind::Zombie | MobKind::Skeleton | MobKind::ZombifiedPiglin | MobKind::WitherSkeleton
            )
        )
    }
}

/// Copyable view of an entity for other modules.
#[derive(Clone, Debug, PartialEq)]
pub struct EntitySnapshot {
    pub id: i32,
    pub uuid: Uuid,
    pub kind: EntityKind,
    pub dimension: Dimension,
    pub pos: [f64; 3],
    pub vel: [f64; 3],
    pub on_ground: bool,
    pub health: f32,
}

struct Entity {
    id: i32,
    uuid: Uuid,
    kind: EntityKind,
    dimension: Dimension,
    pos: [f64; 3],
    vel: [f64; 3],
    yaw: f32,
    pitch: f32,
    on_ground: bool,
    health: f32,
    /// When `Some(n)`, a mob has died and is playing its death animation for `n` more ticks.
    dying_ticks: Option<u8>,
    blocked_horizontally: bool,
    /// Players (entity ids) that currently have this entity spawned.
    viewers: HashSet<i32>,
    /// Position the clients believe, in 1/4096 block units.
    sent_q: [i64; 3],
    sent_yaw: i8,
    sent_pitch: i8,
    last_sync: u64,
    spawned_tick: u64,
}

impl Entity {
    fn snapshot(&self) -> EntitySnapshot {
        EntitySnapshot {
            id: self.id,
            uuid: self.uuid,
            kind: self.kind.clone(),
            dimension: self.dimension,
            pos: self.pos,
            vel: self.vel,
            on_ground: self.on_ground,
            health: self.health,
        }
    }
}

#[derive(Default)]
struct Inner {
    entities: BTreeMap<i32, Entity>,
    tick: u64,
}

pub struct EntityManager {
    // Autosave, manual saves and shutdown share the same temporary files.
    save_lock: Mutex<()>,
    players: Arc<PlayerRegistry>,
    world: Arc<World>,
    game: Arc<GameState>,
    inner: Mutex<Inner>,
    /// Per-entity hurt timers used by melee combat (see `combat.rs`).
    pub(crate) hurt: Mutex<std::collections::HashMap<i32, crate::combat::Invulnerability>>,
    /// Blaze spawner timers keyed by spawner block position (Nether).
    spawner_timers: Mutex<std::collections::HashMap<[i32; 3], nether_mobs::SpawnerTimer>>,
    /// Ender dragon fight state, boss bar viewers (see `end_ext`).
    end: Mutex<end_ext::EndRuntime>,
    /// Mob status effects, air supply and entity flag bytes (see `vitals_ext`).
    vitals: Mutex<vitals_ext::MobVitals>,
    /// Animal riders, held items and shoulder parrots (see `animal_ext`).
    animals: Mutex<animal_ext::AnimalRuntime>,
}

// ---------------------------------------------------------------------------
// Packet encoding
// ---------------------------------------------------------------------------

/// Low-precision Vec3 (1.21.9+ `lpVec3`).
pub fn put_lp_vec3(writer: &mut PacketWriter, v: [f64; 3]) {
    let v = v.map(|c| if c.is_finite() { c.clamp(-1.7179869183e10, 1.7179869183e10) } else { 0.0 });
    let max = v[0].abs().max(v[1].abs()).max(v[2].abs());
    if max < 3.051944088384301e-5 {
        writer.put_u8(0);
        return;
    }
    let scale = max.ceil() as u64;
    let continuation = scale & 3 != scale;
    let packed_scale = if continuation { (scale & 3) | 4 } else { scale };
    let pack = |c: f64| ((c / scale as f64 * 0.5 + 0.5) * 32766.0).round() as u64;
    let packed = packed_scale | (pack(v[0]) << 3) | (pack(v[1]) << 18) | (pack(v[2]) << 33);
    writer.put_u8(packed as u8);
    writer.put_u8((packed >> 8) as u8);
    writer.put_i32((packed >> 16) as u32 as i32);
    if continuation {
        writer.put_varint((scale >> 2) as i32);
    }
}

fn put_slot(writer: &mut PacketWriter, stack: ItemStack) {
    mc_protocol::slot::put_slot_data(writer, &crate::enchant::to_slot(&stack));
}

/// Spawn Entity (0x01) with explicit yaw/pitch/head_yaw and `objectData`.
#[allow(clippy::too_many_arguments)]
pub fn encode_spawn_entity_with_data(
    id: i32,
    uuid: Uuid,
    type_id: i32,
    pos: [f64; 3],
    vel: [f64; 3],
    yaw: f32,
    pitch: f32,
    object_data: i32,
) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_varint(id);
    writer.put_uuid(uuid);
    writer.put_varint(type_id);
    writer.put_f64(pos[0]);
    writer.put_f64(pos[1]);
    writer.put_f64(pos[2]);
    put_lp_vec3(&mut writer, vel);
    writer.put_i8(play::angle_byte(pitch)); // pitch
    writer.put_i8(play::angle_byte(yaw)); // yaw
    writer.put_i8(play::angle_byte(yaw)); // head yaw
    writer.put_varint(object_data); // object data
    writer.into_inner()
}

/// Spawn Entity (0x01) with explicit yaw/pitch/head_yaw.
pub fn encode_spawn_entity_rotated(
    id: i32,
    uuid: Uuid,
    type_id: i32,
    pos: [f64; 3],
    vel: [f64; 3],
    yaw: f32,
    pitch: f32,
) -> Vec<u8> {
    encode_spawn_entity_with_data(id, uuid, type_id, pos, vel, yaw, pitch, 0)
}

/// Spawn Entity (0x01).
pub fn encode_spawn_entity(id: i32, uuid: Uuid, type_id: i32, pos: [f64; 3], vel: [f64; 3]) -> Vec<u8> {
    encode_spawn_entity_rotated(id, uuid, type_id, pos, vel, 0.0, 0.0)
}

/// Set Entity Metadata (0x61) carrying the item stack of an item entity.
pub fn encode_item_metadata(id: i32, stack: ItemStack) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_varint(id);
    writer.put_u8(ITEM_METADATA_INDEX);
    writer.put_varint(METADATA_ITEM_STACK);
    put_slot(&mut writer, stack);
    writer.put_u8(0xff);
    writer.into_inner()
}

/// Take Item Entity (0x7a).
pub fn encode_take_item(collected: i32, collector: i32, count: u8) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_varint(collected);
    writer.put_varint(collector);
    writer.put_varint(i32::from(count));
    writer.into_inner()
}

/// Set Entity Velocity (0x63).
pub fn encode_velocity(id: i32, vel: [f64; 3]) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_varint(id);
    put_lp_vec3(&mut writer, vel);
    writer.into_inner()
}

/// Sync Entity Position (0x23): absolute position, velocity, rotation.
pub fn encode_sync_position_rotated(
    id: i32,
    pos: [f64; 3],
    vel: [f64; 3],
    yaw: f32,
    pitch: f32,
    on_ground: bool,
) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_varint(id);
    for c in pos {
        writer.put_f64(c);
    }
    for c in vel {
        writer.put_f64(c);
    }
    writer.put_f32(yaw);
    writer.put_f32(pitch);
    writer.put_bool(on_ground);
    writer.into_inner()
}

/// Sync Entity Position (0x23): absolute position, velocity, rotation.
pub fn encode_sync_position(id: i32, pos: [f64; 3], vel: [f64; 3], on_ground: bool) -> Vec<u8> {
    encode_sync_position_rotated(id, pos, vel, 0.0, 0.0, on_ground)
}

fn quantize(pos: [f64; 3]) -> [i64; 3] {
    pos.map(|c| (c * 4096.0).round() as i64)
}

// ---------------------------------------------------------------------------
// Physics
// ---------------------------------------------------------------------------

/// Sweeps an axis-aligned box `(2*half_width, height)` along one axis,
/// stopping at solid blocks. Returns true when the move was blocked.
fn move_axis_box(
    pos: &mut [f64; 3],
    axis: usize,
    delta: f64,
    half_width: f64,
    height: f64,
    solid: &dyn Fn(i32, i32, i32) -> bool,
) -> bool {
    let (lo_off, hi_off) = if axis == 1 { (0.0, height) } else { (-half_width, half_width) };
    let old = pos[axis];
    let new = old + delta;
    let mut lo = [pos[0] - half_width, pos[1], pos[2] - half_width];
    let mut hi = [pos[0] + half_width, pos[1] + height, pos[2] + half_width];
    lo[axis] = old.min(new) + lo_off;
    hi[axis] = old.max(new) + hi_off;
    let range = |a: usize| (lo[a].floor() as i32, (hi[a] - 1e-9).floor() as i32);
    let (x0, x1) = range(0);
    let (y0, y1) = range(1);
    let (z0, z1) = range(2);
    let mut result = new;
    let mut blocked = false;
    for x in x0..=x1 {
        for y in y0..=y1 {
            for z in z0..=z1 {
                if !solid(x, y, z) {
                    continue;
                }
                let block = [x, y, z][axis] as f64;
                if delta > 0.0 {
                    // only blocks ahead of the leading face
                    if block >= old + hi_off - 1e-7 {
                        result = result.min(block - hi_off);
                        blocked = true;
                    }
                } else if block + 1.0 <= old + lo_off + 1e-7 {
                    result = result.max(block + 1.0 - lo_off);
                    blocked = true;
                }
            }
        }
    }
    pos[axis] = result;
    blocked
}

fn move_axis(
    pos: &mut [f64; 3],
    axis: usize,
    delta: f64,
    solid: &dyn Fn(i32, i32, i32) -> bool,
) -> bool {
    move_axis_box(pos, axis, delta, HALF_WIDTH, HEIGHT, solid)
}

fn box_collides(
    pos: [f64; 3],
    half_width: f64,
    height: f64,
    solid: &dyn Fn(i32, i32, i32) -> bool,
) -> bool {
    let x0 = (pos[0] - half_width + 1e-6).floor() as i32;
    let x1 = (pos[0] + half_width - 1e-6).floor() as i32;
    let y0 = (pos[1] + 1e-6).floor() as i32;
    let y1 = (pos[1] + height - 1e-6).floor() as i32;
    let z0 = (pos[2] - half_width + 1e-6).floor() as i32;
    let z1 = (pos[2] + half_width - 1e-6).floor() as i32;
    for x in x0..=x1 {
        for y in y0..=y1 {
            for z in z0..=z1 {
                if solid(x, y, z) {
                    return true;
                }
            }
        }
    }
    false
}

/// One physics tick for a mob: gravity, collision with its own hitbox, and
/// 1-block step-up when walking into a ledge. Returns whether horizontal
/// movement remained blocked.
fn step_mob_physics(
    pos: &mut [f64; 3],
    vel: &mut [f64; 3],
    on_ground: &mut bool,
    desired_move: [f64; 2],
    half_width: f64,
    height: f64,
    solid: &dyn Fn(i32, i32, i32) -> bool,
) -> bool {
    vel[1] -= mobs::MOB_GRAVITY;
    let mut grounded = false;
    if vel[1] != 0.0 && move_axis_box(pos, 1, vel[1], half_width, height, solid) {
        if vel[1] < 0.0 {
            grounded = true;
        }
        vel[1] = 0.0;
    }

    let step_x = vel[0] + desired_move[0];
    let step_z = vel[2] + desired_move[1];
    let before = *pos;
    let mut blocked_x = false;
    let mut blocked_z = false;
    if step_x != 0.0 && move_axis_box(pos, 0, step_x, half_width, height, solid) {
        vel[0] = 0.0;
        blocked_x = true;
    }
    if step_z != 0.0 && move_axis_box(pos, 2, step_z, half_width, height, solid) {
        vel[2] = 0.0;
        blocked_z = true;
    }

    let mut blocked = blocked_x || blocked_z;
    // 1-block step-up when grounded and walking against a ledge.
    if blocked && grounded && (desired_move[0] != 0.0 || desired_move[1] != 0.0) {
        let lifted = [before[0], before[1] + 1.0, before[2]];
        if !box_collides(lifted, half_width, height, solid) {
            let mut stepped = lifted;
            let bx = step_x != 0.0 && move_axis_box(&mut stepped, 0, step_x, half_width, height, solid);
            let bz = step_z != 0.0 && move_axis_box(&mut stepped, 2, step_z, half_width, height, solid);
            let old_progress = (pos[0] - before[0]).powi(2) + (pos[2] - before[2]).powi(2);
            let new_progress = (stepped[0] - before[0]).powi(2) + (stepped[2] - before[2]).powi(2);
            if new_progress > old_progress + 1e-6 {
                *pos = stepped;
                blocked = bx || bz;
            }
        }
    }

    *on_ground = grounded;
    let friction = if *on_ground {
        mobs::MOB_GROUND_FRICTION * mobs::MOB_DRAG
    } else {
        mobs::MOB_DRAG
    };
    vel[0] *= friction;
    vel[1] *= mobs::MOB_DRAG;
    vel[2] *= friction;
    if vel[0].abs() < 1e-4 {
        vel[0] = 0.0;
    }
    if vel[2].abs() < 1e-4 {
        vel[2] = 0.0;
    }
    blocked
}

/// One physics tick of an item-like entity. `age_key` is `tick + id`, used for
/// the periodic "is the floor still there" re-check of resting items.
fn step_physics(
    pos: &mut [f64; 3],
    vel: &mut [f64; 3],
    on_ground: &mut bool,
    age_key: u64,
    solid: &dyn Fn(i32, i32, i32) -> bool,
) {
    vel[1] -= GRAVITY;
    let horizontal = vel[0] * vel[0] + vel[2] * vel[2];
    if !*on_ground || horizontal > 1e-5 || age_key % 4 == 0 {
        let mut grounded = false;
        if vel[1] != 0.0 && move_axis(pos, 1, vel[1], solid) {
            if vel[1] < 0.0 {
                grounded = true;
            }
            vel[1] = 0.0;
        }
        for axis in [0, 2] {
            if vel[axis] != 0.0 && move_axis(pos, axis, vel[axis], solid) {
                vel[axis] = 0.0;
            }
        }
        *on_ground = grounded;
        let friction = if *on_ground { GROUND_FRICTION * DRAG } else { DRAG };
        vel[0] *= friction;
        vel[1] *= DRAG;
        vel[2] *= friction;
        if *on_ground && vel[1] < 0.0 {
            vel[1] *= -0.5;
        }
    } else {
        // resting: do not accumulate gravity while the move is skipped
        vel[1] = 0.0;
    }
}

// ---------------------------------------------------------------------------
// Manager
// ---------------------------------------------------------------------------

impl EntityManager {
    pub fn new(players: Arc<PlayerRegistry>, world: Arc<World>) -> Arc<Self> {
        Self::with_game(players, world, GameState::in_memory(LevelState::default()))
    }

    pub fn with_game(
        players: Arc<PlayerRegistry>,
        world: Arc<World>,
        game: Arc<GameState>,
    ) -> Arc<Self> {
        Self::try_with_game(players, world, game).expect("could not restore entities")
    }

    pub fn try_with_game(
        players: Arc<PlayerRegistry>,
        world: Arc<World>,
        game: Arc<GameState>,
    ) -> std::io::Result<Arc<Self>> {
        let world_for_end = world.dim_root(Dimension::End);
        let manager = Arc::new(Self {
            save_lock: Mutex::new(()),
            players,
            world,
            game,
            inner: Mutex::new(Inner::default()),
            hurt: Mutex::new(std::collections::HashMap::new()),
            spawner_timers: Mutex::new(std::collections::HashMap::new()),
            end: Mutex::new(end_ext::EndRuntime::load(&world_for_end)),
            vitals: Mutex::new(vitals_ext::MobVitals::default()),
            animals: Mutex::new(animal_ext::AnimalRuntime::default()),
        });
        // Never start autosave with a partially restored world.
        manager.load_persisted()?;
        manager.load_animals()?;
        Ok(manager)
    }

    /// Reloads persisted mobs and item entities from `<world>/entities.bin`.
    pub fn load_persisted(&self) -> std::io::Result<usize> {
        let records = crate::entity_store::load_file(self.world.root())?;
        let mut inner = self.lock();
        let tick = inner.tick;
        let mut loaded = 0_usize;
        let mut known_uuids: HashSet<Uuid> = inner.entities.values().map(|entity| entity.uuid).collect();
        for record in records {
            if known_uuids.contains(&record.uuid) {
                continue;
            }
            let kind = match record.kind {
                crate::entity_store::PersistedKind::Item {
                    stack,
                    pickup_delay,
                    age,
                } => EntityKind::Item {
                    stack,
                    pickup_delay,
                    age,
                },
                crate::entity_store::PersistedKind::Mob {
                    kind,
                    persistent,
                    wool_color,
                    panic_ticks,
                    attack_cooldown,
                    villager,
                } => EntityKind::Mob(crate::entity_store::PersistedEntity::into_mob_state(
                    kind,
                    persistent,
                    wool_color,
                    panic_ticks,
                    attack_cooldown,
                    villager.as_deref(),
                )),
                crate::entity_store::PersistedKind::Extra(bytes) => {
                    let mut reader = mc_protocol::codec::PacketReader::new(&bytes);
                    match crate::vehicles::ExtraEntity::decode(&mut reader) {
                        Ok(Some(extra)) => EntityKind::Extra(extra),
                        _ => continue,
                    }
                }
            };
            known_uuids.insert(record.uuid);
            let id = self.players.allocate_entity_id();
            inner.entities.insert(
                id,
                Entity {
                    id,
                    uuid: record.uuid,
                    kind,
                    dimension: record.dimension,
                    pos: record.pos,
                    vel: record.vel,
                    yaw: record.yaw,
                    pitch: record.pitch,
                    on_ground: record.on_ground,
                    health: record.health,
                    dying_ticks: None,
                    blocked_horizontally: false,
                    viewers: HashSet::new(),
                    sent_q: quantize(record.pos),
                    sent_yaw: play::angle_byte(record.yaw),
                    sent_pitch: play::angle_byte(record.pitch),
                    last_sync: tick,
                    spawned_tick: tick,
                },
            );
            loaded += 1;
        }
        Ok(loaded)
    }

    /// Atomically persists all live mobs and item entities to `<world>/entities.bin`
    /// (projectiles, falling blocks, experience orbs, and dying mobs are dropped).
    pub fn save(&self) -> std::io::Result<()> {
        let _guard = self.save_lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut animal_records = Vec::new();
        let records: Vec<crate::entity_store::PersistedEntity> = {
            let inner = self.lock();
            inner
                .entities
                .values()
                .filter_map(|e| {
                    if e.dying_ticks.is_some() {
                        return None;
                    }
                    if let EntityKind::Mob(mob) = &e.kind {
                        if let Some(state) = &mob.animal {
                            animal_records.push((e.uuid, animals::encode_state(state)));
                        }
                    }
                    let kind = match &e.kind {
                        EntityKind::Item {
                            stack,
                            pickup_delay,
                            age,
                        } => crate::entity_store::PersistedKind::Item {
                            stack: *stack,
                            pickup_delay: *pickup_delay,
                            age: *age,
                        },
                        EntityKind::Mob(mob) => crate::entity_store::PersistedKind::Mob {
                            kind: mob.kind,
                            persistent: mob.persistent,
                            wool_color: if mob.kind == MobKind::MagmaCube { mob.size } else { mob.wool_color },
                            panic_ticks: mob.panic_ticks,
                            attack_cooldown: mob.attack_cooldown,
                            villager: mob.villager.as_ref().map(|v| v.encode()),
                        },
                        EntityKind::Extra(extra) => {
                            let mut writer = PacketWriter::new();
                            extra.encode(&mut writer);
                            crate::entity_store::PersistedKind::Extra(writer.into_inner())
                        }
                        EntityKind::FallingBlock { .. }
                        | EntityKind::Projectile(_)
                        | EntityKind::Fireball(_)
                        | EntityKind::End(_)
                        | EntityKind::ExperienceOrb { .. } => return None,
                    };
                    Some(crate::entity_store::PersistedEntity {
                        uuid: e.uuid,
                        dimension: e.dimension,
                        pos: e.pos,
                        vel: e.vel,
                        yaw: e.yaw,
                        pitch: e.pitch,
                        on_ground: e.on_ground,
                        health: e.health,
                        kind,
                    })
                })
                .collect()
        };
        let bytes = crate::entity_store::prepare_save(&records)?;
        self.save_end_fight()?;
        self.save_animals(&animal_records)?;
        crate::entity_store::save_prepared(self.world.root(), &bytes)
    }

    /// Player entity ids that currently have entity `id` spawned.
    pub fn viewers_of(&self, id: i32) -> Vec<i32> {
        self.lock()
            .entities
            .get(&id)
            .map(|entity| entity.viewers.iter().copied().collect())
            .unwrap_or_default()
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|error| error.into_inner())
    }

    pub fn len(&self) -> usize {
        self.lock().entities.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Spawns an entity in the Overworld; clients get it on the next tick. Returns its id.
    pub fn spawn(&self, kind: EntityKind, pos: [f64; 3], vel: [f64; 3]) -> i32 {
        self.spawn_in(Dimension::Overworld, kind, pos, vel)
    }

    /// Spawns an entity in `dimension`; clients in that dimension get it on the next tick.
    pub fn spawn_in(&self, dimension: Dimension, kind: EntityKind, pos: [f64; 3], vel: [f64; 3]) -> i32 {
        let id = self.players.allocate_entity_id();
        let health = kind.max_health();
        let mut inner = self.lock();
        let tick = inner.tick;
        inner.entities.insert(
            id,
            Entity {
                id,
                uuid: Uuid::from_u128(rand::random::<u128>()),
                kind,
                dimension,
                pos,
                vel,
                yaw: 0.0,
                pitch: 0.0,
                on_ground: false,
                health,
                dying_ticks: None,
                blocked_horizontally: false,
                viewers: HashSet::new(),
                sent_q: quantize(pos),
                sent_yaw: 0,
                sent_pitch: 0,
                last_sync: tick,
                spawned_tick: tick,
            },
        );
        id
    }

    /// Spawns a mob with full vanilla max health in the Overworld. Returns its entity id.
    pub fn spawn_mob(&self, kind: MobKind, pos: [f64; 3], persistent: bool) -> i32 {
        self.spawn_mob_in(Dimension::Overworld, kind, pos, persistent)
    }

    pub fn spawn_mob_in(&self, dim: Dimension, kind: MobKind, pos: [f64; 3], persistent: bool) -> i32 {
        let mut mob = MobState::new(kind, persistent);
        self.world.with_generation_seed(|| Self::init_animal_spawn(&mut mob, dim, pos));
        self.spawn_in(dim, EntityKind::Mob(mob), pos, [0.0; 3])
    }

    /// Spawns a falling block entity centered on `(x, y, z)` in the Overworld.
    pub fn spawn_falling_block(&self, x: i32, y: i32, z: i32, block_state: u32) -> i32 {
        self.spawn_falling_block_in(Dimension::Overworld, x, y, z, block_state)
    }

    pub fn spawn_falling_block_in(&self, dim: Dimension, x: i32, y: i32, z: i32, block_state: u32) -> i32 {
        self.spawn_in(
            dim,
            EntityKind::FallingBlock { block_state, age: 0 },
            [f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5],
            [0.0; 3],
        )
    }

    /// Spawns a projectile with initial orientation derived from `vel`.
    pub fn spawn_projectile(&self, proj: ProjectileState, pos: [f64; 3], vel: [f64; 3]) -> i32 {
        self.spawn_projectile_in(Dimension::Overworld, proj, pos, vel)
    }

    pub fn spawn_projectile_in(
        &self,
        dim: Dimension,
        proj: ProjectileState,
        pos: [f64; 3],
        vel: [f64; 3],
    ) -> i32 {
        let (yaw, pitch) = projectiles::projectile_rotation(vel);
        let id = self.spawn_in(dim, EntityKind::Projectile(proj), pos, vel);
        let mut inner = self.lock();
        if let Some(entity) = inner.entities.get_mut(&id) {
            entity.yaw = yaw;
            entity.pitch = pitch;
            entity.sent_yaw = play::angle_byte(yaw);
            entity.sent_pitch = play::angle_byte(pitch);
        }
        id
    }

    /// Spawns a single experience orb entity with `value`. Returns its entity id.
    pub fn spawn_xp_orb(&self, pos: [f64; 3], vel: [f64; 3], value: i32) -> i32 {
        self.spawn_xp_orb_in(Dimension::Overworld, pos, vel, value)
    }

    pub fn spawn_xp_orb_in(&self, dim: Dimension, pos: [f64; 3], vel: [f64; 3], value: i32) -> i32 {
        self.spawn_in(
            dim,
            EntityKind::ExperienceOrb {
                value: value.max(1),
                age: 0,
            },
            pos,
            vel,
        )
    }

    /// Splits `total_xp` into vanilla experience orb sizes and spawns them around `pos`.
    pub fn spawn_xp_orbs(&self, pos: [f64; 3], total_xp: i32) -> Vec<i32> {
        self.spawn_xp_orbs_in(Dimension::Overworld, pos, total_xp)
    }

    pub fn spawn_xp_orbs_in(&self, dim: Dimension, pos: [f64; 3], total_xp: i32) -> Vec<i32> {
        let mut ids = Vec::new();
        for value in experience::split_orb_values(total_xp) {
            let vel = [
                (rand::random::<f64>() - 0.5) * 0.2,
                rand::random::<f64>() * 0.2,
                (rand::random::<f64>() - 0.5) * 0.2,
            ];
            ids.push(self.spawn_xp_orb_in(dim, pos, vel, value));
        }
        ids
    }

    pub fn is_dying(&self, id: i32) -> bool {
        self.lock()
            .entities
            .get(&id)
            .is_some_and(|e| e.dying_ticks.is_some())
    }

    pub fn spawn_item(&self, stack: ItemStack, pos: [f64; 3], vel: [f64; 3], pickup_delay: u16) -> Option<i32> {
        self.spawn_item_in(Dimension::Overworld, stack, pos, vel, pickup_delay)
    }

    pub fn spawn_item_in(
        &self,
        dim: Dimension,
        stack: ItemStack,
        pos: [f64; 3],
        vel: [f64; 3],
        pickup_delay: u16,
    ) -> Option<i32> {
        if stack.is_empty() {
            return None;
        }
        Some(self.spawn_in(
            dim,
            EntityKind::Item {
                stack,
                pickup_delay,
                age: 0,
            },
            pos,
            vel,
        ))
    }

    /// A broken block's drop: spawned at the block center with a small random
    /// velocity and a 10 tick pickup delay.
    pub fn drop_block_item(&self, x: i32, y: i32, z: i32, stack: ItemStack) -> Option<i32> {
        self.drop_block_item_in(Dimension::Overworld, x, y, z, stack)
    }

    pub fn drop_block_item_in(
        &self,
        dim: Dimension,
        x: i32,
        y: i32,
        z: i32,
        stack: ItemStack,
    ) -> Option<i32> {
        let vel = [(rand::random::<f64>() - 0.5) * 0.2, 0.2, (rand::random::<f64>() - 0.5) * 0.2];
        self.spawn_item_in(
            dim,
            stack,
            [f64::from(x) + 0.5, f64::from(y) + 0.5 - HEIGHT / 2.0, f64::from(z) + 0.5],
            vel,
            10,
        )
    }

    /// A player throwing an item (Q): from the eye position along the look
    /// direction, 40 tick pickup delay.
    pub fn throw_item(&self, x: f64, y: f64, z: f64, yaw: f32, pitch: f32, stack: ItemStack) -> Option<i32> {
        self.throw_item_in(Dimension::Overworld, x, y, z, yaw, pitch, stack)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn throw_item_in(
        &self,
        dim: Dimension,
        x: f64,
        y: f64,
        z: f64,
        yaw: f32,
        pitch: f32,
        stack: ItemStack,
    ) -> Option<i32> {
        let (yaw, pitch) = (f64::from(yaw).to_radians(), f64::from(pitch).to_radians());
        let jitter = || (rand::random::<f64>() - 0.5) * 0.04;
        let vel = [
            -yaw.sin() * pitch.cos() * 0.3 + jitter(),
            -pitch.sin() * 0.3 + 0.1 + jitter(),
            yaw.cos() * pitch.cos() * 0.3 + jitter(),
        ];
        self.spawn_item_in(dim, stack, [x, y + 1.62 - 0.3, z], vel, 40)
    }

    /// Drops a stack in a random direction (death drops).
    pub fn scatter_item(&self, x: f64, y: f64, z: f64, stack: ItemStack) -> Option<i32> {
        self.scatter_item_in(Dimension::Overworld, x, y, z, stack)
    }

    pub fn scatter_item_in(
        &self,
        dim: Dimension,
        x: f64,
        y: f64,
        z: f64,
        stack: ItemStack,
    ) -> Option<i32> {
        let angle = rand::random::<f64>() * std::f64::consts::TAU;
        let speed = rand::random::<f64>() * 0.5;
        self.spawn_item_in(
            dim,
            stack,
            [x, y + 1.62 - 0.3, z],
            [-angle.sin() * speed, 0.2, angle.cos() * speed],
            40,
        )
    }

    /// Empties the inventory (armor, offhand, grid included, craft output
    /// excluded) as scattered item entities. Returns how many were spawned.
    pub fn scatter_inventory(&self, x: f64, y: f64, z: f64, inventory: &mut Inventory) -> usize {
        self.scatter_inventory_in(Dimension::Overworld, x, y, z, inventory)
    }

    pub fn scatter_inventory_in(
        &self,
        dim: Dimension,
        x: f64,
        y: f64,
        z: f64,
        inventory: &mut Inventory,
    ) -> usize {
        let mut count = 0;
        for (index, slot) in inventory.slots.iter_mut().enumerate() {
            let stack = std::mem::take(slot);
            if index == crate::inventory::CRAFT_OUTPUT || stack.is_empty() {
                continue;
            }
            if self.scatter_item_in(dim, x, y, z, stack).is_some() {
                count += 1;
            }
        }
        count
    }

    pub fn get(&self, id: i32) -> Option<EntitySnapshot> {
        self.lock().entities.get(&id).map(Entity::snapshot)
    }

    /// Snapshot of every live (non-dying) entity, ordered by entity id.
    pub fn list(&self) -> Vec<EntitySnapshot> {
        self.lock()
            .entities
            .values()
            .filter(|e| e.dying_ticks.is_none())
            .map(Entity::snapshot)
            .collect()
    }

    /// Teleports a non-player entity to `pos` (with optional rotation) and syncs viewers.
    pub fn teleport(&self, id: i32, pos: [f64; 3], yaw: Option<f32>, pitch: Option<f32>) -> bool {
        let mut inner = self.lock();
        let Some(entity) = inner.entities.get_mut(&id) else {
            return false;
        };
        entity.pos = pos;
        entity.vel = [0.0; 3];
        if let Some(y) = yaw {
            entity.yaw = y;
        }
        if let Some(p) = pitch {
            entity.pitch = p;
        }
        entity.sent_q = quantize(pos);
        entity.sent_yaw = play::angle_byte(entity.yaw);
        entity.sent_pitch = play::angle_byte(entity.pitch);
        let sync = encode_sync_position_rotated(
            id,
            entity.pos,
            entity.vel,
            entity.yaw,
            entity.pitch,
            entity.on_ground,
        );
        let head = play::encode_head_rotation(id, entity.yaw);
        for viewer in &entity.viewers {
            self.players.send_to_entity(
                *viewer,
                Packet::new(play::SERVER_SYNC_ENTITY_POSITION_ID, sync.clone()),
            );
            self.players.send_to_entity(
                *viewer,
                Packet::new(play::SERVER_ENTITY_HEAD_ROTATION_ID, head.clone()),
            );
        }
        true
    }

    pub(crate) fn push_by_piston(
        &self,
        dim: Dimension,
        destinations: &[(i32, i32, i32)],
        direction: (i32, i32, i32),
    ) {
        if destinations.is_empty() {
            return;
        }
        let solid = |x, y, z| {
            self.world.block_state_sync_in(dim, x, y, z)
                .map(crate::blocks::is_solid).unwrap_or(true)
        };
        let mut inner = self.lock();
        for (&id, entity) in &mut inner.entities {
            if entity.dimension != dim || entity.dying_ticks.is_some()
                || !matches!(entity.kind, EntityKind::Mob(_) | EntityKind::Item { .. }
                    | EntityKind::ExperienceOrb { .. } | EntityKind::FallingBlock { .. })
            {
                continue;
            }
            let radius = entity.kind.half_width();
            let height = entity.kind.height();
            let Some(delta) = crate::players::piston_displacement(
                entity.pos, radius, height, destinations, direction,
            ) else { continue };
            let target = std::array::from_fn(|i| entity.pos[i] + delta[i]);
            if box_collides(target, radius, height, &solid) {
                continue;
            }
            entity.pos = target;
            entity.sent_q = quantize(target);
            if delta[1] != 0.0 {
                entity.on_ground = false;
            }
            let sync = encode_sync_position_rotated(
                id, target, entity.vel, entity.yaw, entity.pitch, entity.on_ground,
            );
            for &viewer in &entity.viewers {
                self.players.send_to_entity(
                    viewer, Packet::new(play::SERVER_SYNC_ENTITY_POSITION_ID, sync.clone()),
                );
            }
        }
    }

    /// Kills a mob (triggering death animation & loot) or removes a non-mob entity.
    pub fn kill(&self, id: i32) -> bool {
        let Some(snap) = self.get(id) else {
            return false;
        };
        match snap.kind {
            EntityKind::Mob(_) => self.damage(id, 10_000.0),
            _ => self.remove(id),
        }
    }

    /// Heals a living mob up to its max health and syncs its health metadata to viewers.
    pub fn heal(&self, id: i32, amount: f32) -> bool {
        if amount <= 0.0 || !amount.is_finite() {
            return false;
        }
        let mut inner = self.lock();
        let Some(entity) = inner.entities.get_mut(&id) else {
            return false;
        };
        if entity.dying_ticks.is_some() {
            return false;
        }
        let EntityKind::Mob(ref mob) = entity.kind else {
            return false;
        };
        entity.health = (entity.health + amount).min(mob.max_health());
        let meta = mobs::encode_health_metadata(id, entity.health);
        for viewer in &entity.viewers {
            self.players.send_to_entity(
                *viewer,
                Packet::new(play::SERVER_ENTITY_METADATA_ID, meta.clone()),
            );
        }
        true
    }

    /// Copy of a villager's trading data with its dimension and position.
    pub fn villager_snapshot(&self, id: i32) -> Option<(crate::trading::VillagerData, Dimension, [f64; 3])> {
        let inner = self.lock();
        let entity = inner.entities.get(&id)?;
        if entity.dying_ticks.is_some() {
            return None;
        }
        match &entity.kind {
            EntityKind::Mob(MobState { villager: Some(data), .. }) => {
                Some(((**data).clone(), entity.dimension, entity.pos))
            }
            _ => None,
        }
    }

    /// Edits a villager's trading data in place.
    pub fn villager_edit<R>(
        &self,
        id: i32,
        edit: impl FnOnce(&mut crate::trading::VillagerData, Dimension, [f64; 3]) -> R,
    ) -> Option<R> {
        let mut inner = self.lock();
        let entity = inner.entities.get_mut(&id)?;
        let (dimension, pos) = (entity.dimension, entity.pos);
        match &mut entity.kind {
            EntityKind::Mob(MobState { villager: Some(data), .. }) => Some(edit(data, dimension, pos)),
            _ => None,
        }
    }

    /// Sends the `villager_data` metadata (profession, level) to viewers.
    pub fn send_villager_data(&self, id: i32) {
        let inner = self.lock();
        let Some(entity) = inner.entities.get(&id) else {
            return;
        };
        if let EntityKind::Mob(MobState { villager: Some(data), .. }) = &entity.kind {
            let meta = crate::trading::encode_villager_data_metadata(id, data);
            for viewer in &entity.viewers {
                self.players.send_to_entity(*viewer, Packet::new(play::SERVER_ENTITY_METADATA_ID, meta.clone()));
            }
        }
    }

    /// Sends an Entity Effect (`0x82`) packet for entity `id` to all current viewers.
    pub fn send_effect_to_viewers(
        &self,
        id: i32,
        effect_id: i32,
        amplifier: i32,
        duration: i32,
        flags: u8,
    ) -> bool {
        let inner = self.lock();
        let Some(entity) = inner.entities.get(&id) else {
            return false;
        };
        let payload = play::encode_entity_effect(id, effect_id, amplifier, duration, flags);
        self.send_viewers(entity, play::SERVER_ENTITY_EFFECT_ID, &payload);
        true
    }

    /// Sends a Remove Entity Effect (`0x4c`) packet for entity `id` to all current viewers.
    pub fn remove_effect_for_viewers(&self, id: i32, effect_id: i32) -> bool {
        let inner = self.lock();
        let Some(entity) = inner.entities.get(&id) else {
            return false;
        };
        let payload = play::encode_remove_entity_effect(id, effect_id);
        self.send_viewers(entity, play::SERVER_REMOVE_ENTITY_EFFECT_ID, &payload);
        true
    }

    /// Entities within `radius` blocks of `pos` in the Overworld, nearest first.
    pub fn nearby(&self, pos: [f64; 3], radius: f64) -> Vec<EntitySnapshot> {
        self.nearby_in(Dimension::Overworld, pos, radius)
    }

    /// Entities within `radius` blocks of `pos` in `dim`, nearest first.
    pub fn nearby_in(&self, dim: Dimension, pos: [f64; 3], radius: f64) -> Vec<EntitySnapshot> {
        let mut found: Vec<(f64, EntitySnapshot)> = self
            .lock()
            .entities
            .values()
            .filter_map(|entity| {
                if entity.dimension != dim {
                    return None;
                }
                let distance = dist2(entity.pos, pos);
                (distance <= radius * radius).then(|| (distance, entity.snapshot()))
            })
            .collect();
        found.sort_by(|a, b| a.0.total_cmp(&b.0));
        found.into_iter().map(|(_, entity)| entity).collect()
    }

    /// Subtracts health; returns true if the entity died.
    /// Items are removed immediately; mobs enter a ~20-tick death animation and
    /// drop their loot as item entities.
    pub fn damage(&self, id: i32, amount: f32) -> bool {
        let mut splits: Vec<(Dimension, [f64; 3], u8, u8, bool)> = Vec::new();
        let (mob_sound, loot_spawn): (
            Option<(Dimension, MobKind, [f64; 3], bool)>,
            Option<(Dimension, [f64; 3], Vec<ItemStack>, i32)>,
        ) = {
            let mut inner = self.lock();
            let Some(entity) = inner.entities.get_mut(&id) else {
                return false;
            };
            if entity.dying_ticks.is_some() {
                return false;
            }
            let dim = entity.dimension;
            entity.health -= amount;
            match &mut entity.kind {
                EntityKind::Item { .. } => {
                    if entity.health > 0.0 {
                        return false;
                    }
                    self.remove_locked(&mut inner, id);
                    return true;
                }
                EntityKind::Mob(mob) => {
                    entity.health = entity.health.max(0.0);
                    let meta = mobs::encode_health_metadata(id, entity.health);
                    let viewers: Vec<i32> = entity.viewers.iter().copied().collect();
                    let died = entity.health <= 0.0;
                    let sound = Some((dim, mob.kind, entity.pos, died));
                    let result = if died {
                        entity.dying_ticks = Some(mobs::DEATH_REMOVE_TICKS);
                        let mut rng = rand::thread_rng();
                        let mut drops = nether_mobs::roll_mob_loot(mob, &mut rng);
                        crate::enchant::apply_looting(&mut drops, crate::enchant::take_looting(id), &mut rng);
                        let xp = nether_mobs::mob_xp(mob.kind, mob.size, &mut rng);
                        if mob.kind == MobKind::MagmaCube {
                            if let Some((count, child)) = nether_mobs::split_children(mob.size, &mut rng) {
                                splits.push((dim, entity.pos, count, child, mob.persistent));
                            }
                        }
                        Some((dim, entity.pos, drops, xp))
                    } else {
                        mob.on_hurt(&mut rand::thread_rng());
                        None
                    };
                    for viewer in viewers {
                        self.players.send_to_entity(
                            viewer,
                            Packet::new(play::SERVER_ENTITY_METADATA_ID, meta.clone()),
                        );
                    }
                    (sound, result)
                }
                EntityKind::FallingBlock { .. }
                | EntityKind::Projectile(_)
                | EntityKind::Fireball(_)
                | EntityKind::End(_)
                | EntityKind::Extra(_)
                | EntityKind::ExperienceOrb { .. } => return false,
            }
        };
        if let Some((dim, kind, pos, died)) = mob_sound {
            if died {
                let pitch = rand::Rng::gen_range(&mut rand::thread_rng(), 0.8..=1.2);
                sounds::play_at_in(
                    &self.players,
                    dim,
                    sounds::mob_death_sound(kind),
                    if kind.is_hostile() { sounds::SoundCategory::Hostile } else { sounds::SoundCategory::Neutral },
                    pos,
                    1.0,
                    pitch,
                    None,
                );
            } else {
                let pitch = rand::Rng::gen_range(&mut rand::thread_rng(), 0.8..=1.2);
                sounds::play_at_in(
                    &self.players,
                    dim,
                    sounds::mob_hurt_sound(kind),
                    if kind.is_hostile() { sounds::SoundCategory::Hostile } else { sounds::SoundCategory::Neutral },
                    pos,
                    1.0,
                    pitch,
                    None,
                );
                return false;
            }
        }
        if let Some((dim, pos, drops, xp)) = loot_spawn {
            for stack in drops {
                let vel = [
                    (rand::random::<f64>() - 0.5) * 0.2,
                    0.2,
                    (rand::random::<f64>() - 0.5) * 0.2,
                ];
                self.spawn_item_in(dim, stack, [pos[0], pos[1] + 0.3, pos[2]], vel, 10);
            }
            if xp > 0 {
                self.spawn_xp_orbs_in(dim, [pos[0], pos[1] + 0.3, pos[2]], xp);
            }
        }
        if !splits.is_empty() {
            self.spawn_magma_children(splits);
        }
        true
    }

    /// Removes an entity and tells its viewers. False if it did not exist.
    pub fn remove(&self, id: i32) -> bool {
        let mut inner = self.lock();
        self.remove_locked(&mut inner, id)
    }

    fn remove_locked(&self, inner: &mut Inner, id: i32) -> bool {
        let Some(entity) = inner.entities.remove(&id) else {
            return false;
        };
        let payload = play::encode_remove_entities(&[id]);
        for viewer in &entity.viewers {
            self.players
                .send_to_entity(*viewer, Packet::new(play::SERVER_ENTITY_DESTROY_ID, payload.clone()));
        }
        true
    }

    /// Sets the velocity and tells viewers (knockback and the like).
    pub fn set_velocity(&self, id: i32, vel: [f64; 3]) {
        let mut inner = self.lock();
        let Some(entity) = inner.entities.get_mut(&id) else {
            return;
        };
        entity.vel = vel;
        entity.on_ground = false;
        let payload = encode_velocity(id, vel);
        for viewer in &entity.viewers {
            self.players
                .send_to_entity(*viewer, Packet::new(SERVER_ENTITY_VELOCITY_ID, payload.clone()));
        }
    }

    fn send_viewers(&self, entity: &Entity, packet_id: i32, payload: &[u8]) {
        for viewer in &entity.viewers {
            self.players
                .send_to_entity(*viewer, Packet::new(packet_id, payload.to_vec()));
        }
    }

    /// Lets a player collect nearby items (and stuck arrows) into `inventory`.
    /// Returns the window slots that changed (the caller resyncs them to the client).
    pub fn pickup(&self, collector: i32, pos: [f64; 3], inventory: &mut Inventory) -> Vec<usize> {
        let dim = self
            .players
            .find_by_entity(collector)
            .map_or(Dimension::Overworld, |p| p.dimension);
        self.pickup_in(dim, collector, pos, inventory)
    }

    pub fn pickup_in(
        &self,
        dim: Dimension,
        collector: i32,
        pos: [f64; 3],
        inventory: &mut Inventory,
    ) -> Vec<usize> {
        let mut changed_slots = Vec::new();
        let mut picked_any = false;
        {
            let mut inner = self.lock();
            let candidates: Vec<i32> = inner
                .entities
                .values()
                .filter(|entity| {
                    if entity.dimension != dim {
                        return false;
                    }
                    let pickable = match &entity.kind {
                        EntityKind::Item { pickup_delay: 0, .. } => true,
                        EntityKind::Projectile(proj) => {
                            proj.kind == ProjectileKind::Arrow && proj.in_ground && proj.pickup_allowed
                        }
                        _ => false,
                    };
                    pickable && in_pickup_range(pos, entity.pos)
                })
                .map(|entity| entity.id)
                .collect();
            for id in candidates {
                let Some(entity) = inner.entities.get_mut(&id) else {
                    continue;
                };
                match &mut entity.kind {
                    EntityKind::Item { stack, .. } => {
                        let before = stack.count;
                        let (rest, changed) = inventory.insert(*stack);
                        if changed.is_empty() {
                            continue;
                        }
                        if !picked_any {
                            picked_any = true;
                            let pitch = rand::Rng::gen_range(&mut rand::thread_rng(), 1.0..=2.0);
                            sounds::play_at_in(
                                &self.players,
                                dim,
                                "minecraft:entity.item.pickup",
                                sounds::SoundCategory::Players,
                                pos,
                                0.2,
                                pitch,
                                None,
                            );
                        }
                        for slot in changed {
                            if !changed_slots.contains(&slot) {
                                changed_slots.push(slot);
                            }
                        }
                        let taken = before - rest.count;
                        let packet = Packet::new(SERVER_TAKE_ITEM_ENTITY_ID, encode_take_item(id, collector, taken));
                        self.players.send_to_entity(collector, packet.clone());
                        for viewer in entity.viewers.iter().filter(|viewer| **viewer != collector) {
                            self.players.send_to_entity(*viewer, packet.clone());
                        }
                        if rest.is_empty() {
                            self.remove_locked(&mut inner, id);
                        } else {
                            *stack = rest;
                            let payload = encode_item_metadata(id, rest);
                            self.send_viewers(entity, play::SERVER_ENTITY_METADATA_ID, &payload);
                        }
                    }
                    EntityKind::Projectile(proj)
                        if proj.kind == ProjectileKind::Arrow && proj.in_ground && proj.pickup_allowed =>
                    {
                        let (rest, changed) = inventory.insert(ItemStack::new(projectiles::ITEM_ARROW, 1));
                        if changed.is_empty() || !rest.is_empty() {
                            continue;
                        }
                        if !picked_any {
                            picked_any = true;
                            let pitch = rand::Rng::gen_range(&mut rand::thread_rng(), 1.0..=2.0);
                            sounds::play_at_in(
                                &self.players,
                                dim,
                                "minecraft:entity.item.pickup",
                                sounds::SoundCategory::Players,
                                pos,
                                0.2,
                                pitch,
                                None,
                            );
                        }
                        for slot in changed {
                            if !changed_slots.contains(&slot) {
                                changed_slots.push(slot);
                            }
                        }
                        let packet = Packet::new(SERVER_TAKE_ITEM_ENTITY_ID, encode_take_item(id, collector, 1));
                        self.players.send_to_entity(collector, packet.clone());
                        for viewer in entity.viewers.iter().filter(|viewer| **viewer != collector) {
                            self.players.send_to_entity(*viewer, packet.clone());
                        }
                        self.remove_locked(&mut inner, id);
                    }
                    _ => {}
                }
            }
        }
        changed_slots
    }

    /// Collects nearby experience orb entities for `collector`, returning total XP gained.
    pub fn pickup_xp(&self, collector: i32, pos: [f64; 3]) -> i32 {
        let dim = self
            .players
            .find_by_entity(collector)
            .map_or(Dimension::Overworld, |p| p.dimension);
        self.pickup_xp_in(dim, collector, pos)
    }

    pub fn pickup_xp_in(&self, dim: Dimension, collector: i32, pos: [f64; 3]) -> i32 {
        let mut total_xp = 0_i32;
        let mut inner = self.lock();
        let candidates: Vec<i32> = inner
            .entities
            .values()
            .filter(|entity| {
                entity.dimension == dim
                    && matches!(entity.kind, EntityKind::ExperienceOrb { .. })
                    && in_xp_pickup_range(pos, entity.pos)
            })
            .map(|entity| entity.id)
            .collect();
        for id in candidates {
            let Some(entity) = inner.entities.get(&id) else {
                continue;
            };
            let EntityKind::ExperienceOrb { value, .. } = entity.kind else {
                continue;
            };
            total_xp = total_xp.saturating_add(value);
            let packet = Packet::new(SERVER_TAKE_ITEM_ENTITY_ID, encode_take_item(id, collector, 1));
            self.players.send_to_entity(collector, packet.clone());
            for viewer in entity.viewers.iter().filter(|viewer| **viewer != collector) {
                self.players.send_to_entity(*viewer, packet.clone());
            }
            self.remove_locked(&mut inner, id);
        }
        total_xp
    }

    /// One 50 ms server tick: physics, mob AI, merging, despawn, visibility,
    /// movement broadcasts, and natural spawning.
    pub fn tick(&self) {
        self.world.with_generation_seed(|| self.tick_inner());
    }

    fn tick_inner(&self) {
        self.tick_vehicles();
        self.tick_mob_vitals();
        self.tick_animals();
        let players = self.players.list();
        let overworld_players: Vec<_> = players
            .iter()
            .filter(|p| p.dimension == Dimension::Overworld)
            .cloned()
            .collect();
        let nether_players: Vec<_> = players
            .iter()
            .filter(|p| p.dimension == Dimension::Nether)
            .cloned()
            .collect();
        let end_players: Vec<_> = players
            .iter()
            .filter(|p| p.dimension == Dimension::End)
            .cloned()
            .collect();
        if !end_players.is_empty() {
            self.end_ensure_initialized();
        }
        let players_for = |dim: Dimension| -> &[crate::players::PlayerSnapshot] {
            match dim {
                Dimension::Overworld => &overworld_players,
                Dimension::Nether => &nether_players,
                Dimension::End => &end_players,
            }
        };
        let level = self.game.snapshot();
        let day_time = level.day_time();
        let difficulty = level.difficulty;
        let world = &self.world;
        let solid_overworld = |x: i32, y: i32, z: i32| {
            world
                .block_state_sync_in(Dimension::Overworld, x, y, z)
                .is_ok_and(crate::blocks::is_solid)
        };
        let solid_nether = |x: i32, y: i32, z: i32| {
            world
                .block_state_sync_in(Dimension::Nether, x, y, z)
                .is_ok_and(crate::blocks::is_solid)
        };
        let solid_end = |x: i32, y: i32, z: i32| {
            world
                .block_state_sync_in(Dimension::End, x, y, z)
                .is_ok_and(crate::blocks::is_solid)
        };

        let mut melee_hits: Vec<mobs::MeleeHit> = Vec::new();
        let mut ranged_shots: Vec<(Dimension, mobs::RangedShot)> = Vec::new();
        let mut projectile_effects: Vec<(Dimension, ProjectileEffect)> = Vec::new();
        let mut explosions: Vec<(Dimension, i32, [f64; 3])> = Vec::new();
        let mut landed_blocks: Vec<(Dimension, [f64; 3], u32, bool)> = Vec::new();
        let mut ambient_sounds: Vec<(Dimension, MobKind, [f64; 3])> = Vec::new();
        let mut creeper_fuses: Vec<(Dimension, [f64; 3])> = Vec::new();
        let mut arrow_hits: Vec<(Dimension, [f64; 3])> = Vec::new();
        let mut fire_hurts: Vec<(i32, crate::fire::FireDamage, f32)> = Vec::new();
        let mut fireball_launches: Vec<(Dimension, nether_mobs::FireballLaunch)> = Vec::new();
        let mut fireball_impacts: Vec<(Dimension, nether_mobs::FireballState, nether_mobs::FireballImpact)> =
            Vec::new();
        let mut passive_count = 0_usize;
        let mut hostile_count = 0_usize;
        let mut cod_count = 0_usize;
        let mut nether_count = 0_usize;
        let mut end_count = 0_usize;
        let mut end_deferred = end_ext::EndDeferred::default();
        let now: u64;

        {
            let mut inner = self.lock();
            inner.tick += 1;
            now = inner.tick;
            let mut rng = rand::thread_rng();

            // Snapshot living target hitboxes per dimension when any flying projectile exists.
            let has_flying_projectile = inner.entities.values().any(|e| {
                matches!(&e.kind, EntityKind::Projectile(p) if !p.in_ground)
                    || matches!(&e.kind, EntityKind::Fireball(_))
            });
            let mut overworld_targets: Vec<TargetBox> = Vec::new();
            let mut nether_targets: Vec<TargetBox> = Vec::new();
            let mut end_targets: Vec<TargetBox> = Vec::new();
            if has_flying_projectile {
                for p in &players {
                    if p.game_mode != 3 {
                        let target = TargetBox {
                            id: p.entity_id,
                            is_player: true,
                            pos: [p.x, p.y, p.z],
                            half_width: 0.3,
                            height: 1.8,
                        };
                        match p.dimension {
                            Dimension::Overworld => overworld_targets.push(target),
                            Dimension::Nether => nether_targets.push(target),
                            Dimension::End => end_targets.push(target),
                        }
                    }
                }
                for e in inner.entities.values() {
                    if e.dying_ticks.is_none() {
                        if let EntityKind::End(end) = &e.kind {
                            for target in end_ext::projectile_targets(e.id, e.pos, end) {
                                match e.dimension {
                                    Dimension::Overworld => overworld_targets.push(target),
                                    Dimension::Nether => nether_targets.push(target),
                                    Dimension::End => end_targets.push(target),
                                }
                            }
                        }
                        if let EntityKind::Mob(mob) = &e.kind {
                            let target = TargetBox {
                                id: e.id,
                                is_player: false,
                                pos: e.pos,
                                half_width: mob.half_width(),
                                height: mob.height(),
                            };
                            match e.dimension {
                                Dimension::Overworld => overworld_targets.push(target),
                                Dimension::Nether => nether_targets.push(target),
                                Dimension::End => end_targets.push(target),
                            }
                        }
                    }
                }
            }

            // Physics, AI, aging, despawn.
            let mut removals = Vec::new();
            for entity in inner.entities.values_mut() {
                if let Some(left) = entity.dying_ticks.as_mut() {
                    if *left <= 1 {
                        removals.push(entity.id);
                    } else {
                        *left -= 1;
                    }
                    continue;
                }
                let dim = entity.dimension;
                let dim_players = players_for(dim);
                let solid: &dyn Fn(i32, i32, i32) -> bool = match dim {
                    Dimension::Overworld => &solid_overworld,
                    Dimension::Nether => &solid_nether,
                    Dimension::End => &solid_end,
                };
                match &mut entity.kind {
                    EntityKind::Item { pickup_delay, age, .. } => {
                        *pickup_delay = pickup_delay.saturating_sub(1);
                        *age += 1;
                        if *age >= DESPAWN_AGE || entity.pos[1] < VOID_Y {
                            removals.push(entity.id);
                            continue;
                        }
                        step_physics(
                            &mut entity.pos,
                            &mut entity.vel,
                            &mut entity.on_ground,
                            now.wrapping_add(entity.id as u64),
                            solid,
                        );
                    }
                    EntityKind::Mob(mob) => {
                        if entity.pos[1] < VOID_Y {
                            removals.push(entity.id);
                            continue;
                        }
                        let nearest_player_d2 = dim_players
                            .iter()
                            .map(|p| dist2(entity.pos, [p.x, p.y, p.z]))
                            .min_by(|a, b| a.total_cmp(b));
                        if (mob.kind == MobKind::Cod && !mob.persistent && nearest_player_d2.is_some_and(|d| d > 128.0 * 128.0))
                            || mobs::should_despawn_hostile(
                            mob.kind,
                            mob.persistent,
                            difficulty,
                            day_time,
                            nearest_player_d2,
                        ) {
                            removals.push(entity.id);
                            continue;
                        }
                        // A ridden mount follows its rider's Move Vehicle packets instead of its own AI.
                        if mob.animal.as_ref().is_some_and(|a| a.is_ridden()) {
                            continue;
                        }
                        if dim == Dimension::Overworld {
                            if mob.kind == MobKind::Cod {
                                cod_count += 1;
                            } else if mob.kind.is_passive() {
                                passive_count += 1;
                            } else {
                                hostile_count += 1;
                            }
                        } else if dim == Dimension::End {
                            end_count += 1;
                        } else {
                            nether_count += 1;
                        }

                        let outcome = mobs::step_mob_ai_with_world(
                            mob,
                            entity.id,
                            entity.pos,
                            entity.yaw,
                            dim_players,
                            difficulty,
                            entity.blocked_horizontally,
                            solid,
                            &mut rng,
                        );
                        entity.yaw = outcome.yaw;
                        entity.pitch = outcome.pitch;
                        if mob.kind == MobKind::Enderman {
                            if let Some(meta) = crate::end_mobs::take_metadata_update(entity.id, mob) {
                                for viewer in &entity.viewers {
                                    self.players.send_to_entity(
                                        *viewer,
                                        Packet::new(play::SERVER_ENTITY_METADATA_ID, meta.clone()),
                                    );
                                }
                            }
                            if let Some((from, to)) = end_ext::enderman_post_step(
                                &self.world,
                                dim,
                                &mut entity.pos,
                                &mut entity.vel,
                                mob,
                                now.wrapping_add(entity.id as u64),
                                level.weather.raining,
                                &mut rng,
                            ) {
                                end_deferred.teleport_sounds.push((dim, from, to));
                            }
                        }
                        for launch in std::mem::take(&mut mob.nether.launches) {
                            fireball_launches.push((dim, launch));
                        }
                        if let Some(meta) = crate::sea_mobs::take_metadata_update(entity.id, mob) {
                            for viewer in &entity.viewers {
                                self.players.send_to_entity(
                                    *viewer,
                                    Packet::new(play::SERVER_ENTITY_METADATA_ID, meta.clone()),
                                );
                            }
                        }
                        for pid in crate::sea_mobs::elder_curse_targets(mob, entity.id, entity.pos, dim_players) {
                            self.players.send_command(
                                pid,
                                crate::players::PlayerCommand::Effect(crate::effects::EffectCommand::Give {
                                    effect: crate::effects::EffectType::MiningFatigue,
                                    duration_ticks: crate::sea_mobs::CURSE_DURATION_TICKS,
                                    amplifier: crate::sea_mobs::CURSE_AMPLIFIER,
                                    hide_particles: false,
                                }),
                            );
                            self.players.send_to_entity(
                                pid,
                                Packet::new(
                                    play::SERVER_GAME_EVENT_ID,
                                    play::encode_game_event(crate::sea_mobs::GAME_EVENT_ELDER_GUARDIAN, 1.0),
                                ),
                            );
                        }
                        if let Some(meta) = nether_mobs::take_metadata_update(entity.id, mob) {
                            for viewer in &entity.viewers {
                                self.players.send_to_entity(
                                    *viewer,
                                    Packet::new(play::SERVER_ENTITY_METADATA_ID, meta.clone()),
                                );
                            }
                        }
                        if entity.on_ground {
                            if let Some(jump) = mob.nether.jump_velocity.take() {
                                entity.vel[1] = jump;
                                entity.on_ground = false;
                            }
                        }
                        if let Some(swelling) = outcome.swell_changed {
                            if swelling {
                                creeper_fuses.push((dim, entity.pos));
                            }
                            let meta = mobs::encode_creeper_swell_metadata(entity.id, swelling);
                            for viewer in &entity.viewers {
                                self.players.send_to_entity(
                                    *viewer,
                                    Packet::new(play::SERVER_ENTITY_METADATA_ID, meta.clone()),
                                );
                            }
                        }
                        if !entity.viewers.is_empty() && rand::Rng::gen_ratio(&mut rng, 1, 160) {
                            ambient_sounds.push((dim, mob.kind, entity.pos));
                        }
                        if outcome.explode {
                            explosions.push((dim, entity.id, entity.pos));
                            removals.push(entity.id);
                            continue;
                        }
                        if let Some(hit) = outcome.melee_attack {
                            if matches!(
                                mob.kind,
                                MobKind::Zombie
                                    | MobKind::Skeleton
                                    | MobKind::ZombifiedPiglin
                                    | MobKind::WitherSkeleton
                                    | MobKind::Piglin
                                    | MobKind::Vindicator
                                    | MobKind::Evoker
                            ) {
                                let swing = play::encode_entity_animation(entity.id, 0);
                                for viewer in &entity.viewers {
                                    self.players.send_to_entity(
                                        *viewer,
                                        Packet::new(play::SERVER_ANIMATION_ID, swing.clone()),
                                    );
                                }
                            }
                            melee_hits.push(hit);
                        }
                        if let Some(shot) = outcome.ranged_attack {
                            ranged_shots.push((dim, shot));
                        }
                        let hw = mob.half_width();
                        let h = mob.height();
                        let cod_in_water = mob.kind == MobKind::Cod
                            && world.block_state_sync_in(dim, entity.pos[0].floor() as i32, entity.pos[1].floor() as i32, entity.pos[2].floor() as i32)
                                .is_ok_and(crate::blocks::is_water_state);
                        entity.blocked_horizontally = if crate::sea_mobs::swims(mob.kind) || cod_in_water {
                            // Swimmers fly inside water: anything that is not water blocks them.
                            let in_water = |x: i32, y: i32, z: i32| {
                                solid(x, y, z)
                                    || !world.block_state_sync_in(dim, x, y, z).is_ok_and(crate::blocks::is_water_state)
                            };
                            nether_ext::step_flying_physics(
                                &mut entity.pos,
                                &mut entity.vel,
                                &mut entity.on_ground,
                                outcome.desired_move,
                                mob.nether.fly_dy,
                                mob.half_width(),
                                mob.height(),
                                &in_water,
                            )
                        } else if nether_ext::flies(mob.kind) {
                            nether_ext::step_flying_physics(
                                &mut entity.pos,
                                &mut entity.vel,
                                &mut entity.on_ground,
                                outcome.desired_move,
                                mob.nether.fly_dy,
                                hw,
                                h,
                                solid,
                            )
                        } else {
                            step_mob_physics(
                                &mut entity.pos,
                                &mut entity.vel,
                                &mut entity.on_ground,
                                outcome.desired_move,
                                hw,
                                h,
                                solid,
                            )
                        };
                        // Burning: fire blocks, lava, sunlight, water/rain extinguishing.
                        let fire_step = crate::fire::step_mob(
                            &mut mob.fire,
                            &crate::fire::MobFireInput {
                                world,
                                dim,
                                pos: entity.pos,
                                kind: mob.kind,
                                day_time,
                                raining: level.weather.raining || level.weather.thundering,
                                salt: entity.id as u64,
                            },
                        );
                        for (kind, amount) in fire_step.damages {
                            fire_hurts.push((entity.id, kind, amount));
                        }
                        if let Some(flags) = fire_step.new_flags {
                            let meta = crate::fire::encode_flags_metadata(entity.id, flags);
                            for viewer in &entity.viewers {
                                self.players.send_to_entity(
                                    *viewer,
                                    Packet::new(play::SERVER_ENTITY_METADATA_ID, meta.clone()),
                                );
                            }
                        }
                    }
                    EntityKind::FallingBlock { block_state, age } => {
                        *age += 1;
                        entity.vel[1] -= GRAVITY;
                        let blocked = move_axis_box(
                            &mut entity.pos,
                            1,
                            entity.vel[1],
                            FALLING_BLOCK_HALF_WIDTH,
                            FALLING_BLOCK_HEIGHT,
                            solid,
                        );
                        let landed = blocked && entity.vel[1] < 0.0;
                        if landed {
                            entity.vel[1] = 0.0;
                            entity.on_ground = true;
                        } else {
                            entity.vel[1] *= DRAG;
                        }
                        if entity.pos[1] < f64::from(dim.min_y()) {
                            removals.push(entity.id);
                        } else if landed || *age > FALLING_BLOCK_MAX_AGE {
                            landed_blocks.push((dim, entity.pos, *block_state, !landed));
                            removals.push(entity.id);
                        }
                    }
                    EntityKind::Projectile(proj) => {
                        let targets = match dim {
                            Dimension::Overworld => &overworld_targets,
                            Dimension::Nether => &nether_targets,
                            Dimension::End => &end_targets,
                        };
                        let outcome = projectiles::step_projectile(
                            proj,
                            &mut entity.pos,
                            &mut entity.vel,
                            &mut entity.yaw,
                            &mut entity.pitch,
                            &mut entity.on_ground,
                            targets,
                            solid,
                            &mut rng,
                        );
                        for eff in outcome.effects {
                            projectile_effects.push((dim, eff));
                        }
                        if outcome.just_stuck {
                            arrow_hits.push((dim, entity.pos));
                        }
                        if outcome.just_stuck && !entity.viewers.is_empty() {
                            let sync = encode_sync_position_rotated(
                                entity.id,
                                entity.pos,
                                [0.0; 3],
                                entity.yaw,
                                entity.pitch,
                                true,
                            );
                            let zero_vel = encode_velocity(entity.id, [0.0; 3]);
                            for viewer in &entity.viewers {
                                self.players.send_to_entity(
                                    *viewer,
                                    Packet::new(play::SERVER_SYNC_ENTITY_POSITION_ID, sync.clone()),
                                );
                                self.players.send_to_entity(
                                    *viewer,
                                    Packet::new(SERVER_ENTITY_VELOCITY_ID, zero_vel.clone()),
                                );
                            }
                            entity.sent_q = quantize(entity.pos);
                            entity.last_sync = now;
                        }
                        if outcome.remove {
                            removals.push(entity.id);
                        }
                    }
                    EntityKind::End(_) | EntityKind::Extra(_) => {}
                    EntityKind::Fireball(fb) => {
                        let targets = match dim {
                            Dimension::Overworld => &overworld_targets,
                            Dimension::Nether => &nether_targets,
                            Dimension::End => &end_targets,
                        };
                        let step = nether_mobs::step_fireball(
                            fb,
                            &mut entity.pos,
                            &mut entity.vel,
                            &mut entity.yaw,
                            &mut entity.pitch,
                            targets,
                            solid,
                        );
                        if let Some(impact) = step.impact {
                            fireball_impacts.push((dim, fb.clone(), impact));
                        }
                        if step.remove {
                            removals.push(entity.id);
                        }
                    }
                    EntityKind::ExperienceOrb { age, .. } => {
                        *age += 1;
                        if *age >= DESPAWN_AGE || entity.pos[1] < VOID_Y {
                            removals.push(entity.id);
                            continue;
                        }
                        // Drift toward nearest non-spectator player within 8 blocks in same dimension.
                        let follow_d2 = experience::ORB_FOLLOW_RANGE * experience::ORB_FOLLOW_RANGE;
                        let nearest = dim_players
                            .iter()
                            .filter(|p| p.game_mode != 3)
                            .map(|p| {
                                let target = [p.x, p.y + 0.9, p.z];
                                (dist2(entity.pos, target), target)
                            })
                            .filter(|&(d2, _)| d2 < follow_d2 && d2 > 1e-6)
                            .min_by(|a, b| a.0.total_cmp(&b.0));
                        if let Some((d2, target)) = nearest {
                            let d = d2.sqrt();
                            let factor = 1.0 - d / experience::ORB_FOLLOW_RANGE;
                            let accel = factor * factor * 0.1;
                            entity.vel[0] += (target[0] - entity.pos[0]) / d * accel;
                            entity.vel[1] += (target[1] - entity.pos[1]) / d * accel;
                            entity.vel[2] += (target[2] - entity.pos[2]) / d * accel;
                            entity.on_ground = false;
                        }
                        step_orb_physics(
                            &mut entity.pos,
                            &mut entity.vel,
                            &mut entity.on_ground,
                            solid,
                        );
                    }
                }
            }
            for id in removals {
                self.remove_locked(&mut inner, id);
                self.hurt.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
            }
            self.end_step_locked(&mut inner, &end_players, now, &mut end_deferred, &mut rng);

            // Merge identical nearby stacks and nearby experience orbs.
            if now % 2 == 0 {
                self.merge_items(&mut inner);
                self.merge_xp_orbs(&mut inner);
            }

            // Visibility and movement (strictly per dimension and view distance).
            let online: HashSet<i32> = players.iter().map(|player| player.entity_id).collect();
            for entity in inner.entities.values_mut() {
                let ecx = (entity.pos[0].floor() as i32).div_euclid(16);
                let ecz = (entity.pos[2].floor() as i32).div_euclid(16);
                let in_range: HashSet<i32> = players_for(entity.dimension)
                    .iter()
                    .filter(|player| {
                        if !player.covers_chunk(ecx, ecz) {
                            return false;
                        }
                        let dx = player.x - entity.pos[0];
                        let dz = player.z - entity.pos[2];
                        dx * dx + dz * dz <= VIEW_RANGE * VIEW_RANGE
                    })
                    .map(|player| player.entity_id)
                    .collect();
                let destroy = play::encode_remove_entities(&[entity.id]);
                for gone in entity.viewers.clone() {
                    if !in_range.contains(&gone) {
                        entity.viewers.remove(&gone);
                        if online.contains(&gone) {
                            self.players.send_to_entity(
                                gone,
                                Packet::new(play::SERVER_ENTITY_DESTROY_ID, destroy.clone()),
                            );
                        }
                    }
                }

                // Movement and rotation for existing viewers.
                let q = quantize(entity.pos);
                let delta = [
                    q[0] - entity.sent_q[0],
                    q[1] - entity.sent_q[1],
                    q[2] - entity.sent_q[2],
                ];
                let moved = delta != [0; 3];
                let yaw_b = play::angle_byte(entity.yaw);
                let pitch_b = play::angle_byte(entity.pitch);
                let is_mob = matches!(entity.kind, EntityKind::Mob(_));
                let tracks_rotation = matches!(
                    entity.kind,
                    EntityKind::Mob(_) | EntityKind::Projectile(_) | EntityKind::Fireball(_) | EntityKind::End(_)
                        | EntityKind::Extra(_)
                );
                let turned = tracks_rotation && (yaw_b != entity.sent_yaw || pitch_b != entity.sent_pitch);
                let periodic = now - entity.last_sync >= SYNC_INTERVAL;
                if !entity.viewers.is_empty() && (moved || turned || periodic) {
                    let fits = delta.iter().all(|d| i16::try_from(*d).is_ok());
                    if !fits || periodic {
                        let payload = encode_sync_position_rotated(
                            entity.id,
                            entity.pos,
                            entity.vel,
                            entity.yaw,
                            entity.pitch,
                            entity.on_ground,
                        );
                        self.send_viewers(entity, play::SERVER_SYNC_ENTITY_POSITION_ID, &payload);
                        if is_mob {
                            let head = play::encode_head_rotation(entity.id, entity.yaw);
                            self.send_viewers(entity, play::SERVER_ENTITY_HEAD_ROTATION_ID, &head);
                        }
                        entity.last_sync = now;
                    } else if moved && turned {
                        let payload = play::encode_entity_position_rotation(
                            entity.id,
                            delta[0] as i16,
                            delta[1] as i16,
                            delta[2] as i16,
                            entity.yaw,
                            entity.pitch,
                            entity.on_ground,
                        );
                        self.send_viewers(entity, play::SERVER_ENTITY_MOVE_LOOK_ID, &payload);
                        if is_mob {
                            let head = play::encode_head_rotation(entity.id, entity.yaw);
                            self.send_viewers(entity, play::SERVER_ENTITY_HEAD_ROTATION_ID, &head);
                        }
                    } else if moved {
                        let payload = play::encode_entity_position(
                            entity.id,
                            delta[0] as i16,
                            delta[1] as i16,
                            delta[2] as i16,
                            entity.on_ground,
                        );
                        self.send_viewers(entity, play::SERVER_REL_ENTITY_MOVE_ID, &payload);
                    } else if turned {
                        let payload = play::encode_entity_rotation(
                            entity.id,
                            entity.yaw,
                            entity.pitch,
                            entity.on_ground,
                        );
                        self.send_viewers(entity, play::SERVER_ENTITY_LOOK_ID, &payload);
                        if is_mob {
                            let head = play::encode_head_rotation(entity.id, entity.yaw);
                            self.send_viewers(entity, play::SERVER_ENTITY_HEAD_ROTATION_ID, &head);
                        }
                    }
                }
                if moved || periodic {
                    entity.sent_q = q;
                    if periodic {
                        entity.last_sync = now;
                    }
                }
                if turned || periodic {
                    entity.sent_yaw = yaw_b;
                    entity.sent_pitch = pitch_b;
                }

                // Spawn for new viewers.
                for player in in_range {
                    if entity.viewers.insert(player) {
                        for packet in spawn_packets(entity) {
                            self.players.send_to_entity(player, packet);
                        }
                    }
                }
            }
        }

        self.end_dispatch(end_deferred, &end_players, now, &level, end_count);

        // Place or drop landed falling blocks outside the entity lock.
        if !landed_blocks.is_empty() {
            let mut placed_overworld = Vec::new();
            let mut placed_nether = Vec::new();
            let mut placed_end = Vec::new();
            for (dim, pos, block_state, timed_out) in landed_blocks {
                let bx = pos[0].floor() as i32;
                let by = (pos[1] + 0.01).floor() as i32;
                let bz = pos[2].floor() as i32;
                let can_place = !timed_out
                    && (dim.min_y()..dim.max_y()).contains(&by)
                    && self
                        .world
                        .block_state_sync_in(dim, bx, by, bz)
                        .is_ok_and(crate::block_ticks::can_falling_block_land_in)
                    && (by == dim.min_y()
                        || self
                            .world
                            .block_state_sync_in(dim, bx, by - 1, bz)
                            .is_ok_and(crate::block_ticks::is_full_supporting_block));
                if can_place {
                    if self.world.set_block_sync_in(dim, bx, by, bz, block_state).is_ok() {
                        match dim {
                            Dimension::Overworld => placed_overworld.push((bx, by, bz, block_state)),
                            Dimension::Nether => placed_nether.push((bx, by, bz, block_state)),
                            Dimension::End => placed_end.push((bx, by, bz, block_state)),
                        }
                    }
                } else if let Some(item_id) = crate::block_ticks::falling_block_drop_item(block_state) {
                    self.drop_block_item_in(dim, bx, by, bz, ItemStack::new(item_id, 1));
                }
            }
            if !placed_overworld.is_empty() {
                self.players
                    .broadcast_block_changes_in(Dimension::Overworld, &placed_overworld, None);
            }
            if !placed_nether.is_empty() {
                self.players
                    .broadcast_block_changes_in(Dimension::Nether, &placed_nether, None);
            }
            if !placed_end.is_empty() {
                self.players
                    .broadcast_block_changes_in(Dimension::End, &placed_end, None);
            }
        }

        // Dispatch deferred combat hits, projectile impacts, skeleton shots, creeper explosions, and natural spawning outside lock.
        for hit in melee_hits {
            self.players.send_command(
                hit.target_entity_id,
                PlayerCommand::Damage {
                    amount: hit.amount,
                    source: DamageSource::MobAttack,
                    attacker: Some(hit.attacker),
                    knockback: hit.knockback,
                },
            );
        }
        for (dim, kind, pos) in ambient_sounds {
            if let Some(sound) = sounds::mob_ambient_sound(kind) {
                let pitch = rand::Rng::gen_range(&mut rand::thread_rng(), 0.8..=1.2);
                let cat = if kind.is_hostile() {
                    sounds::SoundCategory::Hostile
                } else {
                    sounds::SoundCategory::Neutral
                };
                sounds::play_at_in(&self.players, dim, sound, cat, pos, 1.0, pitch, None);
            }
        }
        for (dim, pos) in creeper_fuses {
            sounds::play_at_in(
                &self.players,
                dim,
                "minecraft:entity.creeper.primed",
                sounds::SoundCategory::Hostile,
                pos,
                1.0,
                0.5,
                None,
            );
        }
        for (dim, pos) in arrow_hits {
            let pitch = rand::Rng::gen_range(&mut rand::thread_rng(), 1.0..=1.4);
            sounds::play_at_in(
                &self.players,
                dim,
                "minecraft:entity.arrow.hit",
                sounds::SoundCategory::Neutral,
                pos,
                1.0,
                pitch,
                None,
            );
        }
        for (dim, shot) in ranged_shots {
            if let Some(potion) = crate::illager_mobs::shot_potion(&shot) {
                // Witch: a thrown splash potion.
                sounds::play_at_in(&self.players, dim, "minecraft:entity.witch.throw", sounds::SoundCategory::Hostile, shot.origin, 1.0, 1.0, None);
                let mut proj = ProjectileState::thrown(ProjectileKind::SplashPotion, shot.shooter_id, shot.shooter_name, false);
                proj.potion = potion;
                self.spawn_projectile_in(dim, proj, shot.origin, shot.vel);
                continue;
            }
            let r: f32 = rand::Rng::gen_range(&mut rand::thread_rng(), 0.0..1.0);
            let pitch = 1.0 / (r * 0.4 + 0.8);
            sounds::play_at_in(
                &self.players,
                dim,
                "minecraft:entity.skeleton.shoot",
                sounds::SoundCategory::Hostile,
                shot.origin,
                1.0,
                pitch,
                None,
            );
            self.spawn_projectile_in(
                dim,
                ProjectileState::arrow(
                    shot.shooter_id,
                    shot.shooter_name,
                    false,
                    false,
                    false,
                    shot.base_damage,
                ),
                shot.origin,
                shot.vel,
            );
        }
        let combat_now = crate::combat::now_tick();
        self.apply_fire_hurts(fire_hurts, combat_now);
        for (dim, effect) in projectile_effects {
            match effect {
                ProjectileEffect::HitPlayer {
                    target_id,
                    amount,
                    source,
                    attacker,
                    knockback,
                    critical,
                } => {
                    if let Some(victim) = self.players.find_by_entity(target_id) {
                        if victim.dimension != dim {
                            continue;
                        }
                        if source == DamageSource::Arrow {
                            let pitch = rand::Rng::gen_range(&mut rand::thread_rng(), 1.0..=1.4);
                            sounds::play_at_in(
                                &self.players,
                                dim,
                                "minecraft:entity.arrow.hit",
                                sounds::SoundCategory::Neutral,
                                [victim.x, victim.y + 1.0, victim.z],
                                1.0,
                                pitch,
                                None,
                            );
                        }
                        if matches!(victim.game_mode, 0 | 2) {
                            self.players.send_command(
                                target_id,
                                PlayerCommand::Damage {
                                    amount,
                                    source,
                                    attacker,
                                    knockback,
                                },
                            );
                            if critical {
                                self.players.broadcast_near(
                                    dim,
                                    victim.x,
                                    victim.z,
                                    Packet::new(
                                        play::SERVER_ANIMATION_ID,
                                        play::encode_entity_animation(
                                            target_id,
                                            crate::combat::ANIMATION_CRITICAL_HIT,
                                        ),
                                    ),
                                    None,
                                );
                            }
                        }
                    }
                }
                ProjectileEffect::HitMob {
                    target_id,
                    amount,
                    source,
                    shooter_id,
                    knockback,
                    critical,
                } => {
                    if self.end_projectile_hit(target_id, amount, shooter_id) {
                        continue;
                    }
                    let Some(target) = self.get(target_id) else {
                        continue;
                    };
                    if target.dimension != dim {
                        continue;
                    }
                    if source == DamageSource::Arrow {
                        let pitch = rand::Rng::gen_range(&mut rand::thread_rng(), 1.0..=1.4);
                        sounds::play_at_in(
                            &self.players,
                            dim,
                            "minecraft:entity.arrow.hit",
                            sounds::SoundCategory::Neutral,
                            target.pos,
                            1.0,
                            pitch,
                            None,
                        );
                    }
                    let viewers = self.viewers_of(target_id);
                    if let Some(shooter) = shooter_id {
                        self.provoke(target_id, shooter);
                    }
                    if let Some(hit) = crate::combat::hurt_entity(self, target_id, amount, combat_now) {
                        let damage_event =
                            crate::combat::encode_damage_event(target_id, source, shooter_id);
                        let status = play::encode_entity_status(
                            target_id,
                            crate::combat::ENTITY_STATUS_DEATH,
                        );
                        let crit = play::encode_entity_animation(
                            target_id,
                            crate::combat::ANIMATION_CRITICAL_HIT,
                        );
                        for viewer in viewers {
                            self.players.send_to_entity(
                                viewer,
                                Packet::new(crate::combat::SERVER_DAMAGE_EVENT_ID, damage_event.clone()),
                            );
                            if critical {
                                self.players.send_to_entity(
                                    viewer,
                                    Packet::new(play::SERVER_ANIMATION_ID, crit.clone()),
                                );
                            }
                            if hit.died {
                                self.players.send_to_entity(
                                    viewer,
                                    Packet::new(play::SERVER_ENTITY_STATUS_ID, status.clone()),
                                );
                            }
                        }
                        if !hit.died && !knockback.is_empty() {
                            let vel = crate::combat::apply_knockbacks(
                                target.vel,
                                &knockback,
                                target.on_ground,
                            );
                            self.set_velocity(target_id, vel);
                        }
                    }
                }
                ProjectileEffect::Ignite { target_id, is_player, ticks } => {
                    if is_player {
                        self.players.send_command(target_id, PlayerCommand::Ignite { ticks });
                    } else {
                        self.ignite_mob(target_id, ticks);
                    }
                }
                ProjectileEffect::EnderPearlTeleport { thrower_id, pos } => {
                    if let Some(thrower) = self.players.find_by_entity(thrower_id) {
                        if thrower.dimension == dim {
                            self.players.send_command(
                                thrower_id,
                                PlayerCommand::Teleport {
                                    x: pos[0],
                                    y: pos[1],
                                    z: pos[2],
                                    yaw: None,
                                    pitch: None,
                                },
                            );
                            self.players.send_command(
                                thrower_id,
                                PlayerCommand::Damage {
                                    amount: projectiles::ENDER_PEARL_DAMAGE,
                                    source: DamageSource::EnderPearl,
                                    attacker: None,
                                    knockback: Vec::new(),
                                },
                            );
                        }
                    }
                }
                ProjectileEffect::SpawnChicken { pos } => {
                    self.spawn_mob_in(dim, MobKind::Chicken, pos, false);
                }
                ProjectileEffect::ArrowPotion { target_id, is_player, potion } => {
                    // Tipped arrows apply their potion for 1/8 of the duration.
                    for command in crate::brewing::effect_commands(potion, 1.0, 0.125) {
                        if is_player {
                            self.players
                                .send_command(target_id, PlayerCommand::Effect(command));
                        } else {
                            self.apply_effect_command(target_id, command);
                        }
                    }
                }
                ProjectileEffect::PotionShatter { pos, potion, lingering, direct_hit } => {
                    crate::brewing::shatter(self, &self.players, dim, pos, potion, lingering, direct_hit);
                }
            }
        }
        let mob_griefing = level.rules.mob_griefing();
        for (dim, creeper_id, pos) in explosions {
            mobs::explode_in_dimension(
                dim,
                pos,
                crate::lightning::creeper_radius(creeper_id, mobs::CREEPER_EXPLOSION_RADIUS),
                &self.world,
                &self.players,
                difficulty,
                mob_griefing,
                DamageSource::Explosion,
                Some(crate::combat::Attacker {
                    id: creeper_id,
                    name: "Creeper".to_owned(),
                    pos,
                }),
            );
        }
        self.launch_fireballs(fireball_launches);
        self.handle_fireball_impacts(fireball_impacts, difficulty, mob_griefing, combat_now);
        let do_spawning = level.rules.do_mob_spawning();
        if !do_spawning {
            return;
        }
        let allow_monsters = difficulty != crate::game_state::Difficulty::Peaceful;
        // Natural overworld mob spawning only runs for players in the Overworld.
        let spawns = mobs::plan_natural_spawns(
            now,
            &overworld_players,
            &self.world,
            difficulty,
            day_time,
            do_spawning,
            passive_count,
            hostile_count,
            &mut rand::thread_rng(),
        );
        for (kind, pos) in spawns {
            self.spawn_mob_in(Dimension::Overworld, kind, pos, false);
        }
        for pos in mobs::plan_cod_spawns(now, &overworld_players, &self.world, cod_count, &mut rand::thread_rng()) {
            self.spawn_mob_in(Dimension::Overworld, MobKind::Cod, pos, false);
        }
        // Villagers of generated villages and dungeon monster spawners.
        self.run_structure_spawns(&overworld_players, now, allow_monsters);
        // Nether mobs: natural spawning and blaze spawners only run for Nether players.
        if allow_monsters && !nether_players.is_empty() {
            if now % 20 == 0 {
                self.populate_bastions(&nether_players);
            }
            let nether_spawns = nether_mobs::plan_nether_spawns(
                now,
                &nether_players,
                &self.world,
                difficulty,
                do_spawning,
                nether_count,
                &mut rand::thread_rng(),
            );
            for spawn in &nether_spawns {
                self.spawn_nether_mob(spawn);
            }
            self.run_nether_spawners(&nether_players);
        }
    }

    fn merge_items(&self, inner: &mut Inner) {
        let ids: Vec<i32> = inner.entities.keys().copied().collect();
        for (index, &a) in ids.iter().enumerate() {
            for &b in &ids[index + 1..] {
                let (Some(first), Some(second)) = (inner.entities.get(&a), inner.entities.get(&b)) else {
                    continue;
                };
                if first.dimension != second.dimension {
                    continue;
                }
                let (EntityKind::Item { stack: sa, .. }, EntityKind::Item { stack: sb, .. }) =
                    (&first.kind, &second.kind)
                else {
                    continue;
                };
                if !sa.same_item(*sb)
                    || u16::from(sa.count) + u16::from(sb.count) > u16::from(sa.max())
                    || (first.pos[0] - second.pos[0]).abs() > 0.5
                    || (first.pos[2] - second.pos[2]).abs() > 0.5
                    || (first.pos[1] - second.pos[1]).abs() > 0.5
                {
                    continue;
                }
                // The smaller stack merges into the bigger one.
                let (target, source) = if sa.count >= sb.count { (a, b) } else { (b, a) };
                let Some(Entity {
                    kind: EntityKind::Item { stack, pickup_delay, age },
                    viewers,
                    ..
                }) = inner.entities.remove(&source)
                else {
                    continue;
                };
                let payload = play::encode_remove_entities(&[source]);
                for viewer in &viewers {
                    self.players
                        .send_to_entity(*viewer, Packet::new(play::SERVER_ENTITY_DESTROY_ID, payload.clone()));
                }
                let entity = inner.entities.get_mut(&target).expect("merge target exists");
                if let EntityKind::Item {
                    stack: merged,
                    pickup_delay: delay,
                    age: merged_age,
                } = &mut entity.kind
                {
                    merged.count += stack.count;
                    *delay = (*delay).min(pickup_delay);
                    *merged_age = (*merged_age).min(age);
                    let payload = encode_item_metadata(target, *merged);
                    self.send_viewers(entity, play::SERVER_ENTITY_METADATA_ID, &payload);
                }
                if source == a {
                    break; // `a` is gone
                }
            }
        }
    }

    fn merge_xp_orbs(&self, inner: &mut Inner) {
        let ids: Vec<i32> = inner.entities.keys().copied().collect();
        for (index, &a) in ids.iter().enumerate() {
            for &b in &ids[index + 1..] {
                let (Some(first), Some(second)) = (inner.entities.get(&a), inner.entities.get(&b)) else {
                    continue;
                };
                if first.dimension != second.dimension {
                    continue;
                }
                let (
                    EntityKind::ExperienceOrb { value: va, .. },
                    EntityKind::ExperienceOrb { value: vb, .. },
                ) = (&first.kind, &second.kind)
                else {
                    continue;
                };
                let Some(combined) = va.checked_add(*vb).filter(|&v| v <= experience::ORB_MAX_VALUE) else {
                    continue;
                };
                if (first.pos[0] - second.pos[0]).abs() > experience::ORB_MERGE_RANGE
                    || (first.pos[1] - second.pos[1]).abs() > experience::ORB_MERGE_RANGE
                    || (first.pos[2] - second.pos[2]).abs() > experience::ORB_MERGE_RANGE
                {
                    continue;
                }
                let (target, source) = if va >= vb { (a, b) } else { (b, a) };
                let Some(Entity {
                    kind: EntityKind::ExperienceOrb { age, .. },
                    viewers,
                    ..
                }) = inner.entities.remove(&source)
                else {
                    continue;
                };
                let payload = play::encode_remove_entities(&[source]);
                for viewer in &viewers {
                    self.players
                        .send_to_entity(*viewer, Packet::new(play::SERVER_ENTITY_DESTROY_ID, payload.clone()));
                }
                let entity = inner.entities.get_mut(&target).expect("merge target exists");
                if let EntityKind::ExperienceOrb {
                    value: merged_value,
                    age: merged_age,
                } = &mut entity.kind
                {
                    *merged_value = combined;
                    *merged_age = (*merged_age).min(age);
                    let meta = experience::encode_orb_metadata(target, combined);
                    self.send_viewers(entity, play::SERVER_ENTITY_METADATA_ID, &meta);
                }
                if source == a {
                    break;
                }
            }
        }
    }

    /// Immediately synchronizes entity visibility for `player_id` (spawning all
    /// entities within view distance / tracking range and removing any out of range).
    pub fn sync_viewer(&self, player_id: i32) {
        let Some(player) = self.players.find_by_entity(player_id) else {
            return;
        };
        let mut inner = self.lock();
        let mut to_destroy = Vec::new();
        for entity in inner.entities.values_mut() {
            let ecx = (entity.pos[0].floor() as i32).div_euclid(16);
            let ecz = (entity.pos[2].floor() as i32).div_euclid(16);
            let dx = player.x - entity.pos[0];
            let dz = player.z - entity.pos[2];
            let visible = entity.dimension == player.dimension
                && player.covers_chunk(ecx, ecz)
                && dx * dx + dz * dz <= VIEW_RANGE * VIEW_RANGE;
            if visible {
                if entity.viewers.insert(player_id) {
                    for packet in spawn_packets(entity) {
                        self.players.send_to_entity(player_id, packet);
                    }
                }
            } else if entity.viewers.remove(&player_id) {
                to_destroy.push(entity.id);
            }
        }
        if !to_destroy.is_empty() {
            self.players.send_to_entity(
                player_id,
                Packet::new(
                    play::SERVER_ENTITY_DESTROY_ID,
                    play::encode_remove_entities(&to_destroy),
                ),
            );
        }
    }

    /// Runs [`EntityManager::tick`] at 20 TPS.
    pub fn spawn_tick_task_until(self: &Arc<Self>, shutdown: watch::Receiver<bool>) -> JoinHandle<()> {
        let manager = self.clone();
        crate::schedule::periodic(shutdown, Duration::from_millis(50), true, move || {
            let manager = manager.clone();
            async move {
                // Block lookups may generate terrain, keep them off the reactor.
                let start = std::time::Instant::now();
                if let Err(error) = tokio::task::spawn_blocking(move || {
                    manager.tick();
                    manager.game.entity_stats.record(start);
                }).await {
                    tracing::error!(%error, "entity tick failed");
                }
            }
        })
    }
}

fn spawn_packets(entity: &Entity) -> Vec<Packet> {
    let mut packets = vec![Packet::new(
        play::SERVER_SPAWN_ENTITY_ID,
        encode_spawn_entity_with_data(
            entity.id,
            entity.uuid,
            entity.kind.type_id(),
            entity.pos,
            entity.vel,
            entity.yaw,
            entity.pitch,
            entity.kind.object_data(),
        ),
    )];
    match &entity.kind {
        EntityKind::Item { stack, .. } => packets.push(Packet::new(
            play::SERVER_ENTITY_METADATA_ID,
            encode_item_metadata(entity.id, *stack),
        )),
        EntityKind::Mob(mob) => {
            packets.push(Packet::new(
                play::SERVER_ENTITY_HEAD_ROTATION_ID,
                play::encode_head_rotation(entity.id, entity.yaw),
            ));
            packets.push(Packet::new(
                play::SERVER_ENTITY_METADATA_ID,
                mobs::encode_mob_spawn_metadata(entity.id, mob, entity.health),
            ));
            if let Some(equipment) = nether_mobs::equipment_packet(entity.id, mob) {
                packets.push(equipment);
            }
            if let Some(animal) = mob.animal.as_deref() {
                if let Some(gear) = animals::encode_gear(entity.id, mob.kind, animal) {
                    packets.push(Packet::new(animals::SERVER_SET_EQUIPMENT_ID, gear));
                }
                if let Some(holder) = animal.leash {
                    packets.push(Packet::new(
                        animals::SERVER_SET_ENTITY_LINK_ID,
                        animals::encode_set_entity_link(entity.id, holder),
                    ));
                }
                if let Some(rider) = animal.rider {
                    packets.push(Packet::new(
                        animals::SERVER_SET_PASSENGERS_ID,
                        animals::encode_set_passengers(entity.id, &[rider]),
                    ));
                }
            }
        }
        EntityKind::FallingBlock { .. } => {}
        EntityKind::End(end) => packets.extend(end_ext::spawn_extra_packets(entity, end)),
        EntityKind::Extra(extra) => packets.extend(vehicle_ext::spawn_extra_packets(entity, extra)),
        EntityKind::Fireball(_) => {
            packets.push(Packet::new(
                SERVER_ENTITY_VELOCITY_ID,
                encode_velocity(entity.id, entity.vel),
            ));
        }
        EntityKind::Projectile(proj) => {
            packets.push(Packet::new(
                SERVER_ENTITY_VELOCITY_ID,
                encode_velocity(entity.id, entity.vel),
            ));
            // Thrown potions render the item they carry (coloured by its potion).
            let potion_item = match proj.kind {
                ProjectileKind::SplashPotion => Some(crate::brewing::SPLASH_POTION),
                ProjectileKind::LingeringPotion => Some(crate::brewing::LINGERING_POTION),
                _ => None,
            };
            if let Some(item) = potion_item {
                packets.push(Packet::new(
                    play::SERVER_ENTITY_METADATA_ID,
                    encode_item_metadata(entity.id, crate::brewing::potion_stack(item, proj.potion)),
                ));
            }
        }
        EntityKind::ExperienceOrb { value, .. } => {
            packets.push(Packet::new(
                play::SERVER_ENTITY_METADATA_ID,
                experience::encode_orb_metadata(entity.id, *value),
            ));
        }
    }
    packets
}

fn step_orb_physics(
    pos: &mut [f64; 3],
    vel: &mut [f64; 3],
    on_ground: &mut bool,
    solid: &dyn Fn(i32, i32, i32) -> bool,
) {
    vel[1] -= experience::ORB_GRAVITY;
    let mut grounded = false;
    if vel[1] != 0.0
        && move_axis_box(
            pos,
            1,
            vel[1],
            experience::ORB_HALF_WIDTH,
            experience::ORB_HEIGHT,
            solid,
        )
    {
        if vel[1] < 0.0 {
            grounded = true;
        }
        vel[1] = 0.0;
    }
    for axis in [0, 2] {
        if vel[axis] != 0.0
            && move_axis_box(
                pos,
                axis,
                vel[axis],
                experience::ORB_HALF_WIDTH,
                experience::ORB_HEIGHT,
                solid,
            )
        {
            vel[axis] = 0.0;
        }
    }
    *on_ground = grounded;
    let friction = if *on_ground {
        experience::ORB_GROUND_FRICTION * experience::ORB_DRAG
    } else {
        experience::ORB_DRAG
    };
    vel[0] *= friction;
    vel[1] *= experience::ORB_DRAG;
    vel[2] *= friction;
}

fn in_xp_pickup_range(player: [f64; 3], orb: [f64; 3]) -> bool {
    (orb[0] - player[0]).abs() <= 0.3 + 0.8 + experience::ORB_HALF_WIDTH
        && (orb[2] - player[2]).abs() <= 0.3 + 0.8 + experience::ORB_HALF_WIDTH
        && orb[1] + experience::ORB_HEIGHT >= player[1] - 0.5
        && orb[1] <= player[1] + 1.8 + 0.5
}

fn dist2(a: [f64; 3], b: [f64; 3]) -> f64 {
    (a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)
}

/// Vanilla grows the player box by (1, 0.5, 1) for item pickup.
fn in_pickup_range(player: [f64; 3], item: [f64; 3]) -> bool {
    (item[0] - player[0]).abs() <= 0.3 + 1.0 + HALF_WIDTH
        && (item[2] - player[2]).abs() <= 0.3 + 1.0 + HALF_WIDTH
        && item[1] + HEIGHT >= player[1] - 0.5
        && item[1] <= player[1] + 1.8 + 0.5
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{config::WorldConfig, players::JoinInfo};

    fn manager() -> (Arc<EntityManager>, Arc<PlayerRegistry>) {
        let world = Arc::new(
            World::open(WorldConfig {
                path: std::env::temp_dir().join(format!("rustmc-entities-{}", rand::random::<u64>())),
                ..WorldConfig::default()
            })
            .unwrap(),
        );
        let players = Arc::new(PlayerRegistry::new());
        (EntityManager::new(players.clone(), world), players)
    }

    #[test]
    fn corrupt_entity_files_prevent_startup_and_remain_intact() {
        let (original, players) = manager();
        for name in ["animals.bin", "entities.bin"] {
            let path = original.world.root().join(name);
            std::fs::write(&path, b"broken").unwrap();
            let result = EntityManager::try_with_game(
                players.clone(), original.world.clone(), original.game.clone(),
            );
            assert!(matches!(result, Err(e) if e.kind() == std::io::ErrorKind::InvalidData));
            assert_eq!(std::fs::read(&path).unwrap(), b"broken");
            std::fs::remove_file(path).unwrap();
        }
    }

    fn stone(count: u8) -> ItemStack {
        ItemStack::new(1, count)
    }

    #[test]
    fn piston_moves_items_only_in_its_dimension_and_respects_walls() {
        let (entities, _) = manager();
        let start = [0.75, 300.0, 0.5];
        let id = entities.spawn_item(stone(1), start, [0.0; 3], 0).unwrap();
        let push = |dim| entities.push_by_piston(dim, &[(0, 300, 0)], (1, 0, 0));
        push(Dimension::End);
        assert_eq!(entities.get(id).unwrap().pos, start);
        entities.world.set_block_sync(1, 300, 0, 1).unwrap();
        push(Dimension::Overworld);
        assert_eq!(entities.get(id).unwrap().pos, start);
        entities.world.set_block_sync(1, 300, 0, 0).unwrap();
        push(Dimension::Overworld);
        assert_eq!(entities.get(id).unwrap().pos, [1.0 + HALF_WIDTH, 300.0, 0.5]);
    }

    /// A spot on the generated terrain (dry land): `(x, standing y, z)`.
    fn ground() -> (f64, f64, f64) {
        let (x, z) = crate::terrain::find_spawn(0.5, 0.5);
        (x, crate::terrain::spawn_height(x, z), z)
    }

    #[test]
    fn item_falls_and_lands_on_ground() {
        let (entities, _) = manager();
        let (gx, gy, gz) = ground();
        let id = entities.spawn_item(stone(1), [gx, gy + 5.0, gz], [0.0; 3], 0).unwrap();
        for _ in 0..40 {
            entities.tick();
        }
        let item = entities.get(id).unwrap();
        assert!(item.on_ground);
        assert!((item.pos[1] - gy).abs() < 1e-6, "y = {} expected {gy}", item.pos[1]);
    }

    #[test]
    fn pure_physics_gravity_and_drag() {
        let mut pos = [0.5, 10.0, 0.5];
        let mut vel = [0.0; 3];
        let mut ground = false;
        step_physics(&mut pos, &mut vel, &mut ground, 1, &|_, _, _| false);
        assert!((vel[1] - (-GRAVITY * DRAG)).abs() < 1e-12);
        assert!((pos[1] - (10.0 - GRAVITY)).abs() < 1e-12);
        // a solid floor at y=0 stops it
        let mut pos = [0.5, 1.01, 0.5];
        let mut vel = [0.0, -0.5, 0.0];
        step_physics(&mut pos, &mut vel, &mut ground, 1, &|_, y, _| y <= 0);
        assert_eq!(pos[1], 1.0);
        assert!(ground);
    }

    #[test]
    fn merges_nearby_identical_stacks() {
        let (entities, _) = manager();
        let a = entities.spawn_item(stone(10), [0.5, 65.0, 0.5], [0.0; 3], 0).unwrap();
        let b = entities.spawn_item(stone(5), [0.6, 65.0, 0.6], [0.0; 3], 0).unwrap();
        let far = entities.spawn_item(stone(5), [5.5, 65.0, 0.5], [0.0; 3], 0).unwrap();
        entities.tick();
        entities.tick();
        assert_eq!(entities.len(), 2);
        assert!(entities.get(b).is_none());
        match entities.get(a).unwrap().kind {
            EntityKind::Item { stack, .. } => assert_eq!(stack.count, 15),
            other => panic!("expected item, got {other:?}"),
        }
        assert!(entities.get(far).is_some());
    }

    #[test]
    fn does_not_merge_over_stack_limit() {
        let (entities, _) = manager();
        entities.spawn_item(stone(40), [0.5, 65.0, 0.5], [0.0; 3], 0).unwrap();
        entities.spawn_item(stone(40), [0.5, 65.0, 0.5], [0.0; 3], 0).unwrap();
        entities.tick();
        entities.tick();
        assert_eq!(entities.len(), 2);
    }

    #[test]
    fn despawns_after_6000_ticks() {
        let (entities, _) = manager();
        let id = entities.spawn_item(stone(1), [0.5, 65.0, 0.5], [0.0; 3], 0).unwrap();
        for _ in 0..DESPAWN_AGE - 1 {
            entities.tick();
        }
        assert!(entities.get(id).is_some());
        entities.tick();
        assert!(entities.get(id).is_none());
    }

    #[test]
    fn pickup_adds_to_inventory_and_keeps_remainder() {
        let (entities, _) = manager();
        let mut inventory = Inventory::default();
        // fill everything with full stacks of dirt except one slot with 60 stone
        for index in crate::inventory::HOTBAR.chain(crate::inventory::MAIN) {
            inventory.slots[index] = ItemStack::new(28, 64);
        }
        inventory.slots[crate::inventory::HOTBAR.start] = stone(60);
        let id = entities.spawn_item(stone(10), [0.5, 65.0, 0.5], [0.0; 3], 0).unwrap();
        let changed = entities.pickup(1, [0.5, 65.0, 0.5], &mut inventory);
        assert_eq!(changed, vec![crate::inventory::HOTBAR.start]);
        assert_eq!(inventory.slots[crate::inventory::HOTBAR.start].count, 64);
        match entities.get(id).unwrap().kind {
            EntityKind::Item { stack, .. } => assert_eq!(stack.count, 6),
            other => panic!("expected item, got {other:?}"),
        }
        // full inventory: nothing happens
        assert!(entities.pickup(1, [0.5, 65.0, 0.5], &mut inventory).is_empty());
        // empty inventory takes the rest and the entity disappears
        let mut empty = Inventory::default();
        entities.pickup(1, [0.5, 65.0, 0.5], &mut empty);
        assert!(entities.get(id).is_none());
        assert_eq!(empty.slots[crate::inventory::HOTBAR.start], stone(6));
    }

    #[test]
    fn pickup_respects_delay_and_range() {
        let (entities, _) = manager();
        let mut inventory = Inventory::default();
        let (gx, gy, gz) = ground();
        entities.spawn_item(stone(1), [gx, gy, gz], [0.0; 3], 40).unwrap();
        assert!(entities.pickup(1, [gx, gy, gz], &mut inventory).is_empty());
        entities.spawn_item(stone(1), [gx + 20.0, gy, gz], [0.0; 3], 0).unwrap();
        assert!(entities.pickup(1, [gx, gy, gz], &mut inventory).is_empty());
        for _ in 0..40 {
            entities.tick();
        }
        assert_eq!(entities.pickup(1, [gx, gy, gz], &mut inventory).len(), 1);
    }

    #[test]
    fn damage_remove_nearby_api() {
        let (entities, _) = manager();
        let id = entities.spawn_item(stone(1), [0.5, 65.0, 0.5], [0.0; 3], 0).unwrap();
        entities.spawn_item(stone(1), [30.5, 65.0, 0.5], [0.0; 3], 0).unwrap();
        assert_eq!(entities.nearby([0.0, 65.0, 0.0], 5.0).len(), 1);
        assert!(!entities.damage(id, 2.0));
        assert!(entities.damage(id, 10.0));
        assert!(!entities.remove(id));
    }

    #[test]
    fn viewers_receive_spawn_and_destroy() {
        let (entities, players) = manager();
        let mut rx = players
            .join(JoinInfo {
                entity_id: players.allocate_entity_id(),
                uuid: Uuid::from_u128(1),
                username: "a".into(),
                properties: Vec::new(),
                game_mode: 0,
                x: 0.0,
                y: 65.0,
                z: 0.0,
                yaw: 0.0,
                pitch: 0.0,
            })
            .unwrap();
        let id = entities.spawn_item(stone(3), [1.5, 65.0, 0.5], [0.0; 3], 0).unwrap();
        entities.tick();
        let spawn = rx.try_recv().unwrap();
        assert_eq!(spawn.id, play::SERVER_SPAWN_ENTITY_ID);
        let meta = rx.try_recv().unwrap();
        assert_eq!(meta.id, play::SERVER_ENTITY_METADATA_ID);
        assert_eq!(meta.payload, encode_item_metadata(id, stone(3)));
        entities.remove(id);
        assert_eq!(rx.try_recv().unwrap().id, play::SERVER_ENTITY_DESTROY_ID);
    }

    #[test]
    fn spawn_and_metadata_packet_bytes() {
        let uuid = Uuid::from_u128(0x0102030405060708090a0b0c0d0e0f10);
        let bytes = encode_spawn_entity(5, uuid, ITEM_ENTITY_TYPE, [1.0, 2.0, 3.0], [0.0; 3]);
        let mut expected = vec![5];
        expected.extend_from_slice(&uuid.into_bytes());
        expected.push(71);
        expected.extend_from_slice(&1.0_f64.to_be_bytes());
        expected.extend_from_slice(&2.0_f64.to_be_bytes());
        expected.extend_from_slice(&3.0_f64.to_be_bytes());
        expected.extend_from_slice(&[0, 0, 0, 0, 0]); // zero velocity, pitch, yaw, head, data
        assert_eq!(bytes, expected);
        assert_eq!(
            encode_item_metadata(5, ItemStack::new(1, 3)),
            vec![5, 8, 7, 3, 1, 0, 0, 0xff]
        );
        assert_eq!(encode_take_item(5, 2, 3), vec![5, 2, 3]);
    }

    #[test]
    fn lp_vec3_encoding() {
        let mut w = PacketWriter::new();
        put_lp_vec3(&mut w, [0.0; 3]);
        assert_eq!(w.into_inner(), vec![0]);
        let mut w = PacketWriter::new();
        put_lp_vec3(&mut w, [0.5, 0.0, -0.5]);
        let bytes = w.into_inner();
        assert_eq!(bytes.len(), 6);
        // scale 1, no continuation; x=0.5 -> 24575, y=0 -> 16383, z=-0.5 -> 8191
        let packed = u64::from(bytes[0])
            | (u64::from(bytes[1]) << 8)
            | (u64::from(u32::from_be_bytes([bytes[2], bytes[3], bytes[4], bytes[5]])) << 16);
        assert_eq!(packed & 7, 1);
        assert_eq!((packed >> 3) & 0x7fff, 24575);
        assert_eq!((packed >> 18) & 0x7fff, 16383);
        assert_eq!((packed >> 33) & 0x7fff, 8192);
    }

    #[test]
    fn throw_item_goes_where_the_player_looks() {
        let (entities, _) = manager();
        // yaw 0 faces +z, yaw -90 faces +x
        let id = entities.throw_item(0.0, 65.0, 0.0, -90.0, 0.0, stone(1)).unwrap();
        let item = entities.get(id).unwrap();
        assert!(item.vel[0] > 0.25 && item.vel[2].abs() < 0.05);
        assert!((item.pos[1] - (65.0 + 1.32)).abs() < 1e-9);
        match item.kind {
            EntityKind::Item { pickup_delay, .. } => assert_eq!(pickup_delay, 40),
            other => panic!("expected item, got {other:?}"),
        }
    }

    #[test]
    fn scatter_inventory_empties_it() {
        let (entities, _) = manager();
        let mut inventory = Inventory::default();
        inventory.slots[36] = stone(3);
        inventory.slots[10] = ItemStack::new(28, 5);
        assert_eq!(entities.scatter_inventory(0.0, 65.0, 0.0, &mut inventory), 2);
        assert!(inventory.slots.iter().all(|slot| slot.is_empty()));
        assert_eq!(entities.len(), 2);
    }

    #[test]
    fn mob_death_drops_loot_and_removes_after_20_ticks() {
        let (entities, _) = manager();
        let id = entities.spawn_mob(MobKind::Sheep, [0.5, 65.0, 0.5], true);
        assert_eq!(entities.get(id).unwrap().health, 8.0);
        // Non-lethal hit leaves sheep alive and panicking.
        assert!(!entities.damage(id, 3.0));
        assert_eq!(entities.get(id).unwrap().health, 5.0);
        assert!(!entities.is_dying(id));
        // Lethal hit drops wool + mutton, enters 20-tick death delay, ignores further hits.
        assert!(entities.damage(id, 10.0));
        assert!(entities.is_dying(id));
        assert!(!entities.damage(id, 10.0));
        // At least 2 item drops (wool + mutton) were spawned.
        let drops: Vec<_> = entities
            .nearby([0.5, 65.0, 0.5], 5.0)
            .into_iter()
            .filter(|e| matches!(e.kind, EntityKind::Item { .. }))
            .collect();
        assert_eq!(drops.len(), 2);
        // Still present for 19 ticks, removed on tick 20.
        for _ in 0..19 {
            entities.tick();
            assert!(entities.get(id).is_some());
        }
        entities.tick();
        assert!(entities.get(id).is_none());
    }

    #[test]
    fn mob_physics_steps_up_one_block_ledge() {
        let mut pos = [0.5, 1.0, 0.5];
        let mut vel = [0.0; 3];
        let mut on_ground = true;
        // Solid floor at y<=0, plus a 1-block step at x>=1, y==1.
        let solid = |x: i32, y: i32, _z: i32| y <= 0 || (x >= 1 && y == 1);
        for _ in 0..15 {
            step_mob_physics(&mut pos, &mut vel, &mut on_ground, [0.1, 0.0], 0.3, 1.95, &solid);
        }
        assert!(pos[0] > 1.0, "mob should have stepped onto ledge: pos={pos:?}");
        assert!((pos[1] - 2.0).abs() < 1e-6, "y={}", pos[1]);
    }

    #[test]
    fn peaceful_difficulty_despawns_hostiles_on_tick() {
        let world = Arc::new(
            World::open(WorldConfig {
                path: std::env::temp_dir().join(format!("rustmc-peaceful-{}", rand::random::<u64>())),
                ..WorldConfig::default()
            })
            .unwrap(),
        );
        let players = Arc::new(PlayerRegistry::new());
        let game = GameState::in_memory(LevelState {
            difficulty: crate::game_state::Difficulty::Peaceful,
            ..LevelState::default()
        });
        let entities = EntityManager::with_game(players, world.clone(), game);
        let zombie = entities.spawn_mob(MobKind::Zombie, [0.5, 65.0, 0.5], true);
        let cow = entities.spawn_mob(MobKind::Cow, [2.5, 65.0, 0.5], true);
        entities.tick();
        assert!(entities.get(zombie).is_none());
        assert!(entities.get(cow).is_some());
        let _ = std::fs::remove_dir_all(world.root());
    }

    #[test]
    fn mob_spawn_and_rotation_packets_sent_to_viewers() {
        let (entities, players) = manager();
        let pid = players.allocate_entity_id();
        let mut rx = players
            .join(JoinInfo {
                entity_id: pid,
                uuid: Uuid::from_u128(55),
                username: "Watcher".into(),
                properties: Vec::new(),
                game_mode: 0,
                x: 10.0,
                y: 65.0,
                z: 0.5,
                yaw: 0.0,
                pitch: 0.0,
            })
            .unwrap();
        let zombie = entities.spawn_mob(MobKind::Zombie, [0.5, 65.0, 0.5], true);
        entities.tick();
        // Viewer should receive Spawn Entity, Head Rotation, and Metadata on first tick.
        let mut ids = Vec::new();
        while let Ok(pkt) = rx.try_recv() {
            ids.push(pkt.id);
        }
        assert!(ids.contains(&play::SERVER_SPAWN_ENTITY_ID));
        assert!(ids.contains(&play::SERVER_ENTITY_HEAD_ROTATION_ID));
        assert!(ids.contains(&play::SERVER_ENTITY_METADATA_ID));

        // On subsequent ticks as zombie chases player along +X, viewer receives move/look + head rotation.
        entities.tick();
        let mut move_ids = Vec::new();
        while let Ok(pkt) = rx.try_recv() {
            move_ids.push(pkt.id);
        }
        assert!(
            move_ids.contains(&play::SERVER_ENTITY_MOVE_LOOK_ID)
                || move_ids.contains(&play::SERVER_REL_ENTITY_MOVE_ID)
                || move_ids.contains(&play::SERVER_ENTITY_LOOK_ID),
            "expected movement/rotation packet, got {move_ids:?}"
        );
        let z = entities.get(zombie).unwrap();
        assert!(z.pos[0] > 0.5, "zombie should move toward +X player: pos={:?}", z.pos);
    }

    #[test]
    fn falling_block_spawn_packet_carries_type_51_and_block_state_data() {
        let (entities, players) = manager();
        let pid = players.allocate_entity_id();
        let mut rx = players
            .join(JoinInfo {
                entity_id: pid,
                uuid: Uuid::from_u128(77),
                username: "Watcher".into(),
                properties: Vec::new(),
                game_mode: 0,
                x: 0.5,
                y: 65.0,
                z: 0.5,
                yaw: 0.0,
                pitch: 0.0,
            })
            .unwrap();
        let id = entities.spawn_falling_block(2, 70, 3, crate::blocks::SAND);
        entities.tick();
        let spawn = rx.try_recv().unwrap();
        assert_eq!(spawn.id, play::SERVER_SPAWN_ENTITY_ID);
        // No extra metadata packet is sent for falling_block.
        assert!(rx.try_recv().is_err());
        let mut reader = mc_protocol::codec::PacketReader::new(&spawn.payload);
        assert_eq!(reader.read_varint().unwrap(), id);
        let _uuid = reader.read_uuid().unwrap();
        assert_eq!(reader.read_varint().unwrap(), FALLING_BLOCK_ENTITY_TYPE);
        assert_eq!(reader.read_f64().unwrap(), 2.5);
        assert!((reader.read_f64().unwrap() - (70.0 - GRAVITY)).abs() < 1e-9);
        assert_eq!(reader.read_f64().unwrap(), 3.5);
        // lpVec3 non-zero velocity (6 bytes for scale 1), then pitch, yaw, head_yaw.
        let _vel_b0 = reader.read_u8().unwrap();
        let _vel_b1 = reader.read_u8().unwrap();
        let _vel_i32 = reader.read_i32().unwrap();
        assert_eq!(reader.read_i8().unwrap(), 0);
        assert_eq!(reader.read_i8().unwrap(), 0);
        assert_eq!(reader.read_i8().unwrap(), 0);
        assert_eq!(reader.read_varint().unwrap(), crate::blocks::SAND as i32);
        reader.finish().unwrap();
    }

    #[test]
    fn projectile_spawn_packet_carries_shooter_id_and_velocity() {
        let (entities, players) = manager();
        let pid = players.allocate_entity_id();
        let mut rx = players
            .join(JoinInfo {
                entity_id: pid,
                uuid: Uuid::from_u128(88),
                username: "Archer".into(),
                properties: Vec::new(),
                game_mode: 0,
                x: 0.5,
                y: 65.0,
                z: 0.5,
                yaw: 0.0,
                pitch: 0.0,
            })
            .unwrap();
        let arrow_id = entities.spawn_projectile(
            ProjectileState::arrow(pid, "Archer".into(), true, true, true, projectiles::ARROW_BASE_DAMAGE),
            [0.5, 70.0, 0.5],
            [2.0, 0.0, 0.0],
        );
        entities.tick();
        let spawn = rx.try_recv().unwrap();
        assert_eq!(spawn.id, play::SERVER_SPAWN_ENTITY_ID);
        let vel_pkt = rx.try_recv().unwrap();
        assert_eq!(vel_pkt.id, SERVER_ENTITY_VELOCITY_ID);

        let mut reader = mc_protocol::codec::PacketReader::new(&spawn.payload);
        assert_eq!(reader.read_varint().unwrap(), arrow_id);
        let _uuid = reader.read_uuid().unwrap();
        assert_eq!(reader.read_varint().unwrap(), projectiles::ENTITY_TYPE_ARROW);
        let _x = reader.read_f64().unwrap();
        let _y = reader.read_f64().unwrap();
        let _z = reader.read_f64().unwrap();
        // lpVec3 velocity with scale=2 (6 bytes, no continuation)
        let b0 = reader.read_u8().unwrap();
        assert_ne!(b0, 0);
        let _b1 = reader.read_u8().unwrap();
        let _rest = reader.read_i32().unwrap();
        let _pitch = reader.read_i8().unwrap();
        let _yaw = reader.read_i8().unwrap();
        let _head = reader.read_i8().unwrap();
        assert_eq!(reader.read_varint().unwrap(), pid);
        reader.finish().unwrap();
    }

    #[test]
    fn arrow_hits_mob_deals_damage_and_snowball_knocks_back() {
        let (entities, _) = manager();
        let shooter = 999;
        let cow = entities.spawn_mob(MobKind::Cow, [3.0, 65.0, 0.5], true);
        let arrow = entities.spawn_projectile(
            ProjectileState::arrow(shooter, "Archer".into(), true, false, true, projectiles::ARROW_BASE_DAMAGE),
            [0.5, 65.7, 0.5],
            [3.0, 0.0, 0.0],
        );
        entities.tick();
        assert!(entities.get(arrow).is_none(), "arrow should despawn on hitting cow");
        let after_arrow = entities.get(cow).unwrap();
        assert_eq!(after_arrow.health, 4.0, "10.0 - ceil(3.0 * 2.0) = 4.0");
        assert!(after_arrow.vel[0] > 0.1, "cow should receive +X knockback: {:?}", after_arrow.vel);

        // Snowball deals 0 damage to a separate mob but still applies knockback.
        let pig = entities.spawn_mob(MobKind::Pig, [3.0, 65.0, 10.5], true);
        let sb = entities.spawn_projectile(
            ProjectileState::thrown(ProjectileKind::Snowball, shooter, "Archer".into(), true),
            [1.8, 65.5, 10.5],
            [1.5, 0.0, 0.0],
        );
        entities.tick();
        assert!(entities.get(sb).is_none());
        let after_sb = entities.get(pig).unwrap();
        assert_eq!(after_sb.health, 10.0, "snowball deals 0 damage");
        assert!(after_sb.vel[0] > 0.1, "snowball should knock pig back: {:?}", after_sb.vel);
    }

    #[test]
    fn stuck_arrow_pickup_respects_creative_flag() {
        let (entities, _) = manager();
        // Shoot an arrow straight down into the ground block.
        let (gx, gy, gz) = ground();
        let surv = entities.spawn_projectile(
            ProjectileState::arrow(1, "Surv".into(), true, false, true, projectiles::ARROW_BASE_DAMAGE),
            [gx, gy + 0.5, gz],
            [0.0, -1.0, 0.0],
        );
        let crea = entities.spawn_projectile(
            ProjectileState::arrow(2, "Crea".into(), true, false, false, projectiles::ARROW_BASE_DAMAGE),
            [gx, gy + 0.5, gz],
            [0.0, -1.0, 0.0],
        );
        entities.tick();
        assert!(matches!(
            entities.get(surv).unwrap().kind,
            EntityKind::Projectile(ref p) if p.in_ground
        ));
        assert!(matches!(
            entities.get(crea).unwrap().kind,
            EntityKind::Projectile(ref p) if p.in_ground
        ));

        let mut inv = Inventory::default();
        let changed = entities.pickup(1, [gx, gy, gz], &mut inv);
        assert_eq!(changed.len(), 1);
        assert_eq!(inv.slots[changed[0]], ItemStack::new(projectiles::ITEM_ARROW, 1));
        assert!(entities.get(surv).is_none(), "survival arrow picked up");
        assert!(entities.get(crea).is_some(), "creative arrow cannot be picked up");
    }

    #[test]
    fn ender_pearl_teleports_thrower_and_deals_five_damage() {
        let (entities, players) = manager();
        let (gx, gy, gz) = ground();
        let pid = players.allocate_entity_id();
        let (_pkt_rx, mut cmd_rx) = players
            .join_with_commands(
                JoinInfo {
                    entity_id: pid,
                    uuid: Uuid::from_u128(99),
                    username: "Pearler".into(),
                    properties: Vec::new(),
                    game_mode: 0,
                    x: 0.5,
                    y: 65.0,
                    z: 0.5,
                    yaw: 0.0,
                    pitch: 0.0,
                },
                None,
            )
            .unwrap();
        let pearl = entities.spawn_projectile(
            ProjectileState::thrown(ProjectileKind::EnderPearl, pid, "Pearler".into(), true),
            [gx, gy + 0.5, gz],
            [0.0, -1.0, 0.0],
        );
        entities.tick();
        assert!(entities.get(pearl).is_none());
        let cmd1 = cmd_rx.try_recv().expect("expected Teleport command");
        match cmd1 {
            PlayerCommand::Teleport { x, y, z, .. } => {
                assert!((x - gx).abs() < 1e-6);
                assert!((y - gy).abs() < 1e-6);
                assert!((z - gz).abs() < 1e-6);
            }
            other => panic!("expected Teleport, got {other:?}"),
        }
        let cmd2 = cmd_rx.try_recv().expect("expected Damage command");
        match cmd2 {
            PlayerCommand::Damage { amount, source, .. } => {
                assert_eq!(amount, 5.0);
                assert_eq!(source, DamageSource::EnderPearl);
            }
            other => panic!("expected Damage, got {other:?}"),
        }
    }

    #[test]
    fn skeleton_tick_spawns_arrow_entity() {
        let (entities, players) = manager();
        let pid = players.allocate_entity_id();
        let _rx = players
            .join(JoinInfo {
                entity_id: pid,
                uuid: Uuid::from_u128(100),
                username: "Target".into(),
                properties: Vec::new(),
                game_mode: 0,
                x: 8.5,
                y: 65.0,
                z: 0.5,
                yaw: 0.0,
                pitch: 0.0,
            })
            .unwrap();
        let skel = entities.spawn_mob(MobKind::Skeleton, [0.5, 65.0, 0.5], true);
        entities.tick();
        let arrows: Vec<_> = entities
            .nearby([0.5, 66.0, 0.5], 10.0)
            .into_iter()
            .filter(|e| matches!(e.kind, EntityKind::Projectile(ref p) if p.kind == ProjectileKind::Arrow && p.shooter_id == skel && !p.pickup_allowed))
            .collect();
        assert_eq!(arrows.len(), 1, "skeleton should fire a non-pickup arrow");
    }

    #[test]
    fn xp_orbs_spawn_drift_merge_and_are_picked_up() {
        let (entities, players) = manager();
        let pid = players.allocate_entity_id();
        let mut rx = players
            .join(JoinInfo {
                entity_id: pid,
                uuid: Uuid::from_u128(200),
                username: "Collector".into(),
                properties: Vec::new(),
                game_mode: 0,
                x: 5.0,
                y: 65.0,
                z: 0.5,
                yaw: 0.0,
                pitch: 0.0,
            })
            .unwrap();

        // Two nearby orbs at x=0.5 merge into one orb with combined value and drift toward player at x=5.0.
        let a = entities.spawn_xp_orb([0.5, 65.5, 0.5], [0.0; 3], 7);
        let b = entities.spawn_xp_orb([0.8, 65.5, 0.5], [0.0; 3], 3);
        entities.tick(); // tick 1: spawn packets sent + orbs drift
        let spawn_pkts: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert!(spawn_pkts.iter().any(|p| p.id == play::SERVER_SPAWN_ENTITY_ID));
        assert!(spawn_pkts.iter().any(|p| p.id == play::SERVER_ENTITY_METADATA_ID));

        entities.tick(); // tick 2: merge_xp_orbs runs
        assert_eq!(entities.len(), 1);
        let surviving = entities.get(a).or_else(|| entities.get(b)).expect("merged orb exists");
        match surviving.kind {
            EntityKind::ExperienceOrb { value, .. } => assert_eq!(value, 10),
            other => panic!("expected ExperienceOrb, got {other:?}"),
        }
        assert!(surviving.pos[0] > 0.5, "orb should drift toward player at +X");

        // Move collector right next to the orb and pick it up.
        let gained = entities.pickup_xp(pid, surviving.pos);
        assert_eq!(gained, 10);
        assert!(entities.is_empty());
        let pickup_pkts: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert!(pickup_pkts.iter().any(|p| p.id == SERVER_TAKE_ITEM_ENTITY_ID));
        assert!(pickup_pkts.iter().any(|p| p.id == play::SERVER_ENTITY_DESTROY_ID));
    }

    #[test]
    fn entities_and_natural_spawns_are_isolated_per_dimension() {
        let dir = std::env::temp_dir().join(format!("rustmc-ent-dim-{}", rand::random::<u64>()));
        let world = Arc::new(
            World::open(WorldConfig {
                path: dir.clone(),
                ..WorldConfig::default()
            })
            .unwrap(),
        );
        let players = Arc::new(PlayerRegistry::new());
        let game = GameState::in_memory(LevelState {
            time_of_day: 14_000, // night
            ..LevelState::default()
        });
        let entities = EntityManager::with_game(players.clone(), world, game);

        let ow_pid = players.allocate_entity_id();
        let mut ow_rx = players
            .join_in(
                JoinInfo {
                    entity_id: ow_pid,
                    uuid: Uuid::from_u128(901),
                    username: "Overworlder".into(),
                    properties: Vec::new(),
                    game_mode: 0,
                    x: 0.5,
                    y: 65.0,
                    z: 0.5,
                    yaw: 0.0,
                    pitch: 0.0,
                },
                Dimension::Overworld,
            )
            .unwrap();
        let n_pid = players.allocate_entity_id();
        let mut n_rx = players
            .join_in(
                JoinInfo {
                    entity_id: n_pid,
                    uuid: Uuid::from_u128(902),
                    username: "Netherer".into(),
                    properties: Vec::new(),
                    game_mode: 0,
                    x: 0.5,
                    y: 65.0,
                    z: 0.5,
                    yaw: 0.0,
                    pitch: 0.0,
                },
                Dimension::Nether,
            )
            .unwrap();
        while ow_rx.try_recv().is_ok() {}
        while n_rx.try_recv().is_ok() {}

        let ow_item = entities
            .spawn_item_in(Dimension::Overworld, ItemStack::new(28, 1), [0.5, 65.0, 0.5], [0.0; 3], 0)
            .unwrap();
        let n_item = entities
            .spawn_item_in(Dimension::Nether, ItemStack::new(28, 1), [0.5, 65.0, 0.5], [0.0; 3], 0)
            .unwrap();

        entities.tick();
        assert_eq!(entities.viewers_of(ow_item), vec![ow_pid]);
        assert_eq!(entities.viewers_of(n_item), vec![n_pid]);

        // Cross-dimension pickup is impossible.
        let mut inv = Inventory::default();
        assert!(entities.pickup_in(Dimension::Nether, n_pid, [0.5, 65.0, 0.5], &mut inv).len() == 1);
        assert!(entities.get(n_item).is_none());
        assert!(entities.get(ow_item).is_some(), "overworld item untouched by nether pickup");

        // Remove Overworld player; leave only Nether player and run 200 ticks at night:
        // NO overworld mobs should spawn in the Nether.
        players.leave(ow_pid);
        for _ in 0..200 {
            entities.tick();
        }
        assert!(
            entities.list().iter().all(|e| e.dimension != Dimension::Nether
                || matches!(&e.kind, EntityKind::Mob(m) if nether_mobs::is_nether_kind(m.kind))),
            "overworld mobs must not spawn in the nether (only Nether mobs may)"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn entities_save_and_reload_round_trip_and_preserve_despawn_rules() {
        let dir = std::env::temp_dir().join(format!("rustmc-ent-persist-{}", rand::random::<u64>()));
        let world = Arc::new(
            World::open(WorldConfig {
                path: dir.clone(),
                ..WorldConfig::default()
            })
            .unwrap(),
        );
        let players = Arc::new(PlayerRegistry::new());
        let game = GameState::in_memory(LevelState {
            time_of_day: 18_000, // night so zombie doesn't despawn from daylight
            ..LevelState::default()
        });
        let manager = EntityManager::with_game(players.clone(), world.clone(), game.clone());

        let sheep_id = manager.spawn_mob_in(Dimension::Overworld, MobKind::Sheep, [4.5, 65.0, 2.5], true);
        let zombie_id = manager.spawn_mob_in(Dimension::Overworld, MobKind::Zombie, [10.5, 65.0, 2.5], false);
        let pig_nether_id = manager.spawn_mob_in(Dimension::Nether, MobKind::Pig, [3.5, 64.0, 3.5], true);
        let item_id = manager
            .spawn_item_in(Dimension::Overworld, ItemStack::new(28, 9), [1.5, 65.0, 1.5], [0.0; 3], 15)
            .unwrap();
        // Customize sheep wool color and damage it slightly.
        {
            let mut inner = manager.lock();
            if let Some(sheep) = inner.entities.get_mut(&sheep_id) {
                if let EntityKind::Mob(ref mut m) = sheep.kind {
                    m.wool_color = 11;
                }
                sheep.health = 6.0;
            }
        }
        let sheep_uuid = manager.get(sheep_id).unwrap().uuid;
        let zombie_uuid = manager.get(zombie_id).unwrap().uuid;
        let pig_uuid = manager.get(pig_nether_id).unwrap().uuid;
        let item_uuid = manager.get(item_id).unwrap().uuid;

        // Transient entities (falling block, projectile, xp orb) must be dropped on save.
        manager.spawn_falling_block(2, 70, 2, crate::blocks::SAND);
        manager.spawn_projectile(
            ProjectileState::arrow(0, "test".into(), false, false, false, 2.0),
            [0.5, 68.0, 0.5],
            [0.5, 0.0, 0.0],
        );
        manager.spawn_xp_orb([0.5, 65.0, 0.5], [0.0; 3], 5);

        manager.save().unwrap();
        drop(manager);

        // Reload in a brand-new EntityManager from the same world folder.
        let players2 = Arc::new(PlayerRegistry::new());
        let reloaded = EntityManager::with_game(players2.clone(), world.clone(), game);
        let list = reloaded.list();
        assert_eq!(list.len(), 4, "only mobs and items should reload");

        let sheep = list.iter().find(|e| e.uuid == sheep_uuid).expect("sheep reloaded");
        assert_eq!(sheep.dimension, Dimension::Overworld);
        assert_eq!(sheep.health, 6.0);
        match &sheep.kind {
            EntityKind::Mob(m) => {
                assert_eq!(m.kind, MobKind::Sheep);
                assert!(m.persistent);
                assert_eq!(m.wool_color, 11);
            }
            other => panic!("expected sheep, got {other:?}"),
        }

        let item = list.iter().find(|e| e.uuid == item_uuid).expect("item reloaded");
        match &item.kind {
            EntityKind::Item { stack, pickup_delay, .. } => {
                assert_eq!(*stack, ItemStack::new(28, 9));
                assert_eq!(*pickup_delay, 15);
            }
            other => panic!("expected item, got {other:?}"),
        }

        assert!(list.iter().any(|e| e.uuid == pig_uuid && e.dimension == Dimension::Nether));
        assert!(list.iter().any(|e| e.uuid == zombie_uuid));

        // Distance despawn rules still apply: place a player > 128 blocks from the non-persistent zombie.
        let pid = players2.allocate_entity_id();
        let _rx = players2
            .join(JoinInfo {
                entity_id: pid,
                uuid: Uuid::from_u128(500),
                username: "FarPlayer".into(),
                properties: Vec::new(),
                game_mode: 0,
                x: 300.0,
                y: 65.0,
                z: 0.0,
                yaw: 0.0,
                pitch: 0.0,
            })
            .unwrap();
        reloaded.tick();
        let after = reloaded.list();
        assert!(
            !after.iter().any(|e| e.uuid == zombie_uuid),
            "non-persistent hostile mob >128 blocks from player must still despawn"
        );
        assert!(
            after.iter().any(|e| e.uuid == sheep_uuid),
            "persistent sheep must stay"
        );

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn cod_swims_in_water_and_survives_save_reload() {
        let dir = std::env::temp_dir().join(format!("tsr-cod-{}", rand::random::<u64>()));
        let world = Arc::new(World::open(WorldConfig { path: dir.clone(), ..WorldConfig::default() }).unwrap());
        for x in -1..=4 {
            for z in -1..=1 {
                for y in 150..=151 {
                    world.set_block_sync(x, y, z, crate::blocks::WATER).unwrap();
                }
            }
        }
        let manager = EntityManager::new(Arc::new(PlayerRegistry::new()), world.clone());
        let id = manager.spawn_mob(MobKind::Cod, [0.5, 150.0, 0.5], true);
        {
            let mut inner = manager.lock();
            let entity = inner.entities.get_mut(&id).unwrap();
            if let EntityKind::Mob(mob) = &mut entity.kind {
                mob.wandering = true;
                mob.wander_ticks = 100;
                mob.move_yaw = -90.0;
            }
        }
        manager.tick();
        let fish = manager.get(id).unwrap();
        assert!(fish.pos[0] > 0.5, "cod moves through water");
        assert_eq!(fish.pos[1], 150.0, "water prevents falling");
        assert_eq!(MobKind::Cod.type_id(), crate::aqua_mobs::AquaKind::Cod.type_id());
        let uuid = fish.uuid;
        manager.save().unwrap();
        let loaded = EntityManager::new(Arc::new(PlayerRegistry::new()), world);
        let fish = loaded.list().into_iter().find(|e| e.uuid == uuid).unwrap();
        assert!(matches!(fish.kind, EntityKind::Mob(mob) if mob.kind == MobKind::Cod && mob.persistent));
        assert_eq!(fish.health, 3.0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn loading_persisted_entities_twice_does_not_duplicate_them() {
        let (entities, _) = manager();
        let mob = entities.spawn_mob(MobKind::Pig, [0.5, 65.0, 0.5], true);
        let item = entities.spawn_item(stone(3), [1.5, 65.0, 0.5], [0.0; 3], 0).unwrap();
        entities.save().unwrap();

        assert_eq!(entities.load_persisted().unwrap(), 0);
        assert_eq!(entities.len(), 2);
        entities.remove(mob);
        entities.remove(item);
        assert_eq!(entities.load_persisted().unwrap(), 2);
        assert_eq!(entities.load_persisted().unwrap(), 0);
        assert_eq!(entities.len(), 2);
    }

    #[test]
    fn entity_visibility_respects_player_view_distance() {
        let (entities, players) = manager();
        let pid = players.allocate_entity_id();
        let (mut rx, _cmd) = players
            .join_with_view_distance_in(
                JoinInfo {
                    entity_id: pid,
                    uuid: Uuid::from_u128(777),
                    username: "ShortView".into(),
                    properties: Vec::new(),
                    game_mode: 0,
                    x: 8.0,
                    y: 65.0,
                    z: 8.0,
                    yaw: 0.0,
                    pitch: 0.0,
                },
                Dimension::Overworld,
                2, // covers chunks -2..=2 (x in -32..48)
                None,
            )
            .unwrap();
        while rx.try_recv().is_ok() {}

        let near = entities.spawn_item(stone(1), [20.0, 65.0, 8.0], [0.0; 3], 0).unwrap(); // chunk (1, 0)
        let far = entities.spawn_item(stone(2), [52.0, 65.0, 8.0], [0.0; 3], 0).unwrap(); // chunk (3, 0), < 64 blocks but outside vd=2

        entities.sync_viewer(pid);
        assert_eq!(entities.viewers_of(near), vec![pid]);
        assert!(entities.viewers_of(far).is_empty(), "entity outside view distance chunk must not spawn");

        entities.tick();
        assert_eq!(entities.viewers_of(near), vec![pid]);
        assert!(entities.viewers_of(far).is_empty());

        // Increasing view distance to 4 brings chunk (3, 0) into range.
        players.set_view_distance(pid, 4);
        entities.sync_viewer(pid);
        assert_eq!(entities.viewers_of(far), vec![pid]);
    }
}


