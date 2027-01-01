//! Nether mobs: zombified piglins, ghasts, blazes, magma cubes, wither
//! skeletons (plus simple piglins and hoglins), their AI, loot, metadata,
//! fireball projectiles, natural spawning and blaze spawner timing.
//!
//! Entity type ids and hitboxes come from 1.21.11 `entities.json`
//! (`blaze` 14, `fireball` 52 = ghast large fireball, `ghast` 57, `hoglin` 64,
//! `magma_cube` 80, `piglin` 101, `small_fireball` 118, `wither_skeleton` 146,
//! `zombified_piglin` 154). Metadata indexes (entity 0..7, living 8..14, mob 15,
//! then the first own field at 16): magma cube `size` = 16 (varint), ghast
//! `is_charging` = 16 (boolean, serializer 8), blaze `flags` = 16 (byte, bit 0 =
//! on fire). Equipment uses Set Equipment `0x64`.

use mc_protocol::codec::PacketWriter;
use rand::Rng;

use crate::{
    blocks,
    combat::{Attacker, Knockback},
    game_state::Difficulty,
    inventory::ItemStack,
    mobs::{self, MeleeHit, MobKind, MobState, MobStepOutcome},
    nether_fortress,
    players::{Packet, PlayerSnapshot},
    projectiles::{self, TargetBox},
    world::{Dimension, World},
};

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

pub const ENTITY_TYPE_BLAZE: i32 = 14;
pub const ENTITY_TYPE_FIREBALL: i32 = 52;
pub const ENTITY_TYPE_GHAST: i32 = 57;
pub const ENTITY_TYPE_HOGLIN: i32 = 64;
pub const ENTITY_TYPE_MAGMA_CUBE: i32 = 80;
pub const ENTITY_TYPE_PIGLIN: i32 = 101;
pub const ENTITY_TYPE_SMALL_FIREBALL: i32 = 118;
pub const ENTITY_TYPE_WITHER_SKELETON: i32 = 146;
pub const ENTITY_TYPE_ZOMBIFIED_PIGLIN: i32 = 154;

pub const ITEM_COAL: u32 = 896;
pub const ITEM_GOLD_INGOT: u32 = 908;
pub const ITEM_STONE_SWORD: u32 = 921;
pub const ITEM_GOLDEN_SWORD: u32 = 926;
pub const ITEM_GUNPOWDER: u32 = 950;
pub const ITEM_PORKCHOP: u32 = 983;
pub const ITEM_LEATHER: u32 = 1017;
pub const ITEM_BONE: u32 = 1083;
pub const ITEM_ROTTEN_FLESH: u32 = 1114;
pub const ITEM_BLAZE_ROD: u32 = 1116;
pub const ITEM_GHAST_TEAR: u32 = 1117;
pub const ITEM_GOLD_NUGGET: u32 = 1118;
pub const ITEM_MAGMA_CREAM: u32 = 1125;
pub const ITEM_WITHER_SKELETON_SKULL: u32 = 1234;

/// Size metadata index of slimes / magma cubes (varint).
pub const META_SLIME_SIZE: u8 = 16;
/// `Ghast.is_charging` metadata index (boolean).
pub const META_GHAST_CHARGING: u8 = 16;
/// `Blaze.flags` metadata index (byte, bit 0 = on fire / charging).
pub const META_BLAZE_FLAGS: u8 = 16;
const SERIALIZER_BYTE: i32 = 0;
const SERIALIZER_VARINT: i32 = 1;
const SERIALIZER_BOOLEAN: i32 = 8;
/// Set Equipment packet id (1.21.11).
pub const SERVER_ENTITY_EQUIPMENT_ID: i32 = 0x64;
const EQUIPMENT_SLOT_MAINHAND: u8 = 0;

pub const GHAST_RANGE: f64 = 64.0;
pub const GHAST_CHARGE_TICKS: i32 = 20;
pub const GHAST_COOLDOWN_TICKS: i32 = -40;
pub const BLAZE_RANGE: f64 = 48.0;
pub const BLAZE_VOLLEY_SHOTS: u8 = 3;
pub const BLAZE_SHOT_INTERVAL: u16 = 6;
pub const BLAZE_VOLLEY_COOLDOWN: u16 = 100;
pub const MAGMA_AGGRO_RANGE: f64 = 16.0;
pub const MAGMA_JUMP_VELOCITY: f64 = 0.42;
pub const ANGER_TICKS: u16 = 600;
/// Radius around a hurt zombified piglin in which others join the fight.
pub const ANGER_ALERT_RADIUS: f64 = 32.0;

pub const FIREBALL_ACCELERATION: f64 = 0.1;
pub const FIREBALL_INERTIA: f64 = 0.95;
pub const FIREBALL_MAX_AGE: u32 = 600;
pub const LARGE_FIREBALL_POWER: f32 = 1.0;
pub const LARGE_FIREBALL_HIT_DAMAGE: f32 = 6.0;
pub const SMALL_FIREBALL_DAMAGE: f32 = 5.0;

pub const SPAWNER_ACTIVATION_RANGE: f64 = 16.0;
pub const SPAWNER_MIN_DELAY: i32 = 200;
pub const SPAWNER_MAX_DELAY: i32 = 800;
pub const SPAWNER_SPAWN_COUNT: u8 = 4;
pub const SPAWNER_SPAWN_RANGE: i32 = 4;
pub const SPAWNER_MAX_NEARBY: usize = 6;

pub const NETHER_SPAWN_INTERVAL: u64 = 20;
pub const NETHER_CAP_PER_PLAYER: usize = 15;
const NETHER_MIN_SPAWN_DIST: f64 = 24.0;
const NETHER_MAX_SPAWN_DIST: f64 = 64.0;

// ---------------------------------------------------------------------------
// Kind helpers
// ---------------------------------------------------------------------------

/// All Nether-only mob kinds.
pub const NETHER_KINDS: &[MobKind] = &[
    MobKind::ZombifiedPiglin,
    MobKind::Ghast,
    MobKind::Blaze,
    MobKind::MagmaCube,
    MobKind::WitherSkeleton,
    MobKind::Piglin,
    MobKind::Hoglin,
];

/// Default size of a freshly created magma cube (vanilla picks 1/2/4 at random).
pub const DEFAULT_MAGMA_SIZE: u8 = 2;

/// Whether `kind` is one of the Nether mobs added by this module.
pub fn is_nether_kind(kind: MobKind) -> bool {
    NETHER_KINDS.contains(&kind)
}

/// Valid magma cube sizes.
pub fn valid_size(size: u8) -> u8 {
    match size {
        0 | 1 => 1,
        2 | 3 => 2,
        _ => 4,
    }
}

pub fn magma_health(size: u8) -> f32 {
    let s = f32::from(valid_size(size));
    s * s
}

/// Magma cube melee damage on Normal difficulty (`size + 2`).
pub fn magma_damage(size: u8) -> f32 {
    f32::from(valid_size(size)) + 2.0
}

pub fn mob_xp(kind: MobKind, size: u8, rng: &mut impl Rng) -> i32 {
    match kind {
        MobKind::Blaze => 10,
        MobKind::MagmaCube => i32::from(valid_size(size)),
        k if is_nether_kind(k) => 5,
        k => crate::experience::mob_xp(k, rng),
    }
}

// ---------------------------------------------------------------------------
// Per-mob runtime state
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct FireballLaunch {
    pub large: bool,
    pub origin: [f64; 3],
    /// Not necessarily normalized; the fireball starts at `0.1` blocks/tick along it.
    pub dir: [f64; 3],
    pub shooter_id: i32,
    pub shooter_name: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct NetherMobState {
    pub anger_target: Option<i32>,
    pub anger_ticks: u16,
    /// Vertical speed requested by flying AI (blocks/tick).
    pub fly_dy: f64,
    /// Jump velocity requested by hopping AI (applied when on the ground).
    pub jump_velocity: Option<f64>,
    pub hop_cooldown: u16,
    /// Ticks left during which a hopping cube moves horizontally.
    pub airborne_ticks: u16,
    pub wander_target: Option<[f64; 3]>,
    pub wander_ticks: u16,
    pub charge_ticks: i32,
    pub volley_left: u8,
    pub volley_timer: u16,
    pub volley_cooldown: u16,
    /// Visual flag (ghast charging / blaze on fire) and the last value sent to clients.
    pub flag: bool,
    pub flag_sent: bool,
    pub launches: Vec<FireballLaunch>,
}

impl MobState {
    /// Size of slime-like mobs (1 for everything else).
    pub fn effective_size(&self) -> u8 {
        if self.kind == MobKind::MagmaCube {
            valid_size(self.size)
        } else {
            1
        }
    }

    pub fn half_width(&self) -> f64 {
        if self.kind == MobKind::MagmaCube {
            self.kind.half_width() * f64::from(self.effective_size())
        } else {
            self.kind.half_width() * crate::animals::size_scale(self)
        }
    }

    pub fn height(&self) -> f64 {
        if self.kind == MobKind::MagmaCube {
            self.kind.height() * f64::from(self.effective_size())
        } else {
            self.kind.height() * crate::animals::size_scale(self)
        }
    }

    pub fn max_health(&self) -> f32 {
        if self.kind == MobKind::MagmaCube {
            magma_health(self.size)
        } else {
            self.kind.max_health()
        }
    }

    /// Makes this mob hostile to `attacker_id` (a player entity id).
    pub fn anger_at(&mut self, attacker_id: i32) {
        self.nether.anger_target = Some(attacker_id);
        self.nether.anger_ticks = ANGER_TICKS;
    }

    pub fn is_angry(&self) -> bool {
        self.nether.anger_target.is_some() && self.nether.anger_ticks > 0
    }
}

// ---------------------------------------------------------------------------
// Loot
// ---------------------------------------------------------------------------

/// Rolls death loot for a Nether mob (assumes the mob was killed by a player,
/// which the blaze rod and skull drops require in vanilla).
pub fn roll_loot(kind: MobKind, size: u8, rng: &mut impl Rng) -> Vec<ItemStack> {
    let mut out = Vec::new();
    let mut push = |item: u32, min: u8, max: u8| {
        let count = if min == max { min } else { rng.gen_range(min..=max) };
        if count > 0 {
            out.push(ItemStack::new(item, count));
        }
    };
    match kind {
        MobKind::ZombifiedPiglin => {
            push(ITEM_ROTTEN_FLESH, 0, 1);
            push(ITEM_GOLD_NUGGET, 0, 1);
        }
        MobKind::Ghast => {
            push(ITEM_GHAST_TEAR, 0, 1);
            push(ITEM_GUNPOWDER, 0, 2);
        }
        MobKind::Blaze => push(ITEM_BLAZE_ROD, 0, 1),
        MobKind::MagmaCube => {
            if valid_size(size) > 1 {
                push(ITEM_MAGMA_CREAM, 0, 1);
            }
        }
        MobKind::WitherSkeleton => {
            push(ITEM_COAL, 0, 1);
            push(ITEM_BONE, 0, 2);
        }
        MobKind::Piglin => {}
        MobKind::Hoglin => {
            push(ITEM_PORKCHOP, 2, 4);
            push(ITEM_LEATHER, 0, 1);
        }
        _ => {}
    }
    // Rare drops: 2.5% gold ingot (zombified piglin), 2.5% wither skeleton skull, 8.5% golden sword (piglin).
    let rare: Option<(u32, f64)> = match kind {
        MobKind::ZombifiedPiglin => Some((ITEM_GOLD_INGOT, 0.025)),
        MobKind::WitherSkeleton => Some((ITEM_WITHER_SKELETON_SKULL, 0.025)),
        MobKind::Piglin => Some((ITEM_GOLDEN_SWORD, 0.085)),
        _ => None,
    };
    if let Some((item, chance)) = rare {
        if rng.gen_bool(chance) {
            out.push(ItemStack::new(item, 1));
        }
    }
    out
}

/// Roll loot for any mob (delegates to the overworld table for old kinds).
pub fn roll_mob_loot(mob: &MobState, rng: &mut impl Rng) -> Vec<ItemStack> {
    if is_nether_kind(mob.kind) {
        roll_loot(mob.kind, mob.size, rng)
    } else {
        mobs::roll_loot(mob.kind, rng)
    }
}

/// Children produced when a magma cube of `size` dies: `(count, child_size)`.
pub fn split_children(size: u8, rng: &mut impl Rng) -> Option<(u8, u8)> {
    let size = valid_size(size);
    if size <= 1 {
        return None;
    }
    Some((rng.gen_range(2..=4), size / 2))
}

// ---------------------------------------------------------------------------
// Metadata and equipment
// ---------------------------------------------------------------------------

/// Appends kind-specific initial metadata entries (without terminator).
pub fn put_spawn_metadata(writer: &mut PacketWriter, mob: &MobState) {
    match mob.kind {
        MobKind::MagmaCube => {
            writer.put_u8(META_SLIME_SIZE);
            writer.put_varint(SERIALIZER_VARINT);
            writer.put_varint(i32::from(valid_size(mob.size)));
        }
        MobKind::Ghast if mob.nether.flag => {
            writer.put_u8(META_GHAST_CHARGING);
            writer.put_varint(SERIALIZER_BOOLEAN);
            writer.put_bool(true);
        }
        MobKind::Blaze if mob.nether.flag => {
            writer.put_u8(META_BLAZE_FLAGS);
            writer.put_varint(SERIALIZER_BYTE);
            writer.put_i8(1);
        }
        _ => {}
    }
}

/// Metadata packet payload when the visual flag changed since last sent.
pub fn take_metadata_update(id: i32, mob: &mut MobState) -> Option<Vec<u8>> {
    if mob.nether.flag == mob.nether.flag_sent {
        return None;
    }
    mob.nether.flag_sent = mob.nether.flag;
    let on = mob.nether.flag;
    let mut writer = PacketWriter::new();
    writer.put_varint(id);
    match mob.kind {
        MobKind::Ghast => {
            writer.put_u8(META_GHAST_CHARGING);
            writer.put_varint(SERIALIZER_BOOLEAN);
            writer.put_bool(on);
        }
        MobKind::Blaze => {
            writer.put_u8(META_BLAZE_FLAGS);
            writer.put_varint(SERIALIZER_BYTE);
            writer.put_i8(i8::from(on));
        }
        _ => return None,
    }
    writer.put_u8(0xff);
    Some(writer.into_inner())
}

/// Main-hand item a mob spawns with.
pub fn held_item(kind: MobKind) -> Option<u32> {
    match kind {
        MobKind::ZombifiedPiglin | MobKind::Piglin => Some(ITEM_GOLDEN_SWORD),
        MobKind::WitherSkeleton => Some(ITEM_STONE_SWORD),
        _ => None,
    }
}

/// Set Equipment payload: entity id, then `(slot, item)` entries; the top bit
/// of the slot byte means "another entry follows".
pub fn encode_equipment_mainhand(id: i32, item_id: u32) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_varint(id);
    writer.put_u8(EQUIPMENT_SLOT_MAINHAND);
    mc_protocol::slot::put_slot_data(
        &mut writer,
        &crate::enchant::to_slot(&ItemStack::new(item_id, 1)),
    );
    writer.into_inner()
}

pub fn equipment_packet(id: i32, mob: &MobState) -> Option<Packet> {
    held_item(mob.kind)
        .map(|item| Packet::new(SERVER_ENTITY_EQUIPMENT_ID, encode_equipment_mainhand(id, item)))
}

// ---------------------------------------------------------------------------
// AI
// ---------------------------------------------------------------------------

fn outcome(desired_move: [f64; 2], yaw: f32, pitch: f32) -> MobStepOutcome {
    MobStepOutcome {
        desired_move,
        yaw,
        pitch,
        melee_attack: None,
        ranged_attack: None,
        swell_changed: None,
        explode: false,
    }
}

fn normalize(v: [f64; 3]) -> [f64; 3] {
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    if len < 1e-9 {
        [0.0, 0.0, 0.0]
    } else {
        [v[0] / len, v[1] / len, v[2] / len]
    }
}

fn dist3(a: [f64; 3], b: [f64; 3]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

fn melee_hit(mob: &MobState, mob_id: i32, pos: [f64; 3], target: &PlayerSnapshot, amount: f32) -> MeleeHit {
    MeleeHit {
        target_entity_id: target.entity_id,
        amount,
        attacker: Attacker {
            id: mob_id,
            name: mob.kind.display_name().to_owned(),
            pos,
        },
        knockback: vec![Knockback {
            strength: 0.4,
            dx: pos[0] - target.x,
            dz: pos[2] - target.z,
        }],
    }
}

/// One AI tick for the custom Nether kinds. `None` for kinds that use the
/// generic hostile melee AI. The attack cooldown has already been decremented.
#[allow(clippy::too_many_arguments)]
pub fn step_nether_ai(
    mob: &mut MobState,
    mob_id: i32,
    pos: [f64; 3],
    current_yaw: f32,
    players: &[PlayerSnapshot],
    difficulty: Difficulty,
    blocked_horizontally: bool,
    solid: &dyn Fn(i32, i32, i32) -> bool,
    rng: &mut impl Rng,
) -> Option<MobStepOutcome> {
    match mob.kind {
        MobKind::ZombifiedPiglin => Some(step_zombified_piglin(
            mob,
            mob_id,
            pos,
            current_yaw,
            players,
            difficulty,
            blocked_horizontally,
            rng,
        )),
        MobKind::Ghast => Some(step_ghast(mob, mob_id, pos, current_yaw, players, difficulty, solid, rng)),
        MobKind::Blaze => Some(step_blaze(mob, mob_id, pos, current_yaw, players, difficulty, solid, rng)),
        MobKind::MagmaCube => Some(step_magma_cube(mob, mob_id, pos, current_yaw, players, difficulty, rng)),
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn step_zombified_piglin(
    mob: &mut MobState,
    mob_id: i32,
    pos: [f64; 3],
    current_yaw: f32,
    players: &[PlayerSnapshot],
    difficulty: Difficulty,
    blocked: bool,
    rng: &mut impl Rng,
) -> MobStepOutcome {
    if mob.nether.anger_ticks > 0 {
        mob.nether.anger_ticks -= 1;
        if mob.nether.anger_ticks == 0 {
            mob.nether.anger_target = None;
        }
    }
    let target = mob
        .nether
        .anger_target
        .and_then(|id| players.iter().find(|p| p.entity_id == id && matches!(p.game_mode, 0 | 2)));
    let Some(target) = target else {
        return mobs::step_wander(mob, current_yaw, blocked, rng);
    };
    let eye_from = [pos[0], pos[1] + mob.kind.height() * 0.85, pos[2]];
    let (yaw, pitch) = mobs::look_at(eye_from, [target.x, target.y + 1.4, target.z]);
    let dist = dist3(pos, [target.x, target.y, target.z]);
    let horiz = (target.x - pos[0]).hypot(target.z - pos[2]);
    let melee_range = mob.kind.melee_range();
    let desired = if dist > melee_range * 0.7 && horiz > 1e-4 {
        let speed = mob.kind.walk_speed() * 1.25;
        [(target.x - pos[0]) / horiz * speed, (target.z - pos[2]) / horiz * speed]
    } else {
        [0.0, 0.0]
    };
    let mut out = outcome(desired, yaw, pitch);
    if dist <= melee_range && mob.attack_cooldown == 0 {
        let amount = mob.kind.melee_damage(difficulty);
        if amount > 0.0 {
            mob.attack_cooldown = mobs::ATTACK_COOLDOWN_TICKS;
            out.melee_attack = Some(melee_hit(mob, mob_id, pos, target, amount));
        }
    }
    out
}

/// Picks a new random fly target around `pos` that has a clear path.
fn pick_fly_target(
    pos: [f64; 3],
    horiz: f64,
    vert: f64,
    solid: &dyn Fn(i32, i32, i32) -> bool,
    rng: &mut impl Rng,
) -> Option<[f64; 3]> {
    for _ in 0..4 {
        let angle = rng.gen_range(0.0..std::f64::consts::TAU);
        let d = rng.gen_range(horiz * 0.3..=horiz);
        let candidate = [
            pos[0] + angle.cos() * d,
            (pos[1] + rng.gen_range(-vert..=vert)).clamp(36.0, 105.0),
            pos[2] + angle.sin() * d,
        ];
        if projectiles::has_line_of_sight(pos, candidate, solid) {
            return Some(candidate);
        }
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn step_ghast(
    mob: &mut MobState,
    mob_id: i32,
    pos: [f64; 3],
    current_yaw: f32,
    players: &[PlayerSnapshot],
    difficulty: Difficulty,
    solid: &dyn Fn(i32, i32, i32) -> bool,
    rng: &mut impl Rng,
) -> MobStepOutcome {
    let center = [pos[0], pos[1] + 2.0, pos[2]];
    let st = &mut mob.nether;

    // Wander over a large area.
    let reached = st.wander_target.is_some_and(|t| dist3(center, t) < 2.0);
    if st.wander_ticks == 0 || reached || st.wander_target.is_none() {
        st.wander_target = pick_fly_target(center, 24.0, 8.0, solid, rng);
        st.wander_ticks = rng.gen_range(80..=200);
    } else {
        st.wander_ticks -= 1;
    }
    let (mut mv, mut dy) = ([0.0, 0.0], 0.0);
    let mut yaw = current_yaw;
    if let Some(t) = st.wander_target {
        let dir = normalize([t[0] - center[0], t[1] - center[1], t[2] - center[2]]);
        mv = [dir[0] * 0.07, dir[2] * 0.07];
        dy = dir[1] * 0.05;
        if dir[0].abs() + dir[2].abs() > 1e-6 {
            yaw = (-dir[0]).atan2(dir[2]).to_degrees() as f32;
        }
    }

    let mut pitch = 0.0;
    let target = mobs::find_hostile_target(pos, players, GHAST_RANGE).filter(|p| {
        projectiles::has_line_of_sight(center, [p.x, p.y + 1.0, p.z], solid)
    });
    match target {
        Some(p) if difficulty != Difficulty::Peaceful => {
            let (ty, tp) = mobs::look_at(center, [p.x, p.y + 1.0, p.z]);
            yaw = ty;
            pitch = tp;
            st.charge_ticks += 1;
            if st.charge_ticks >= GHAST_CHARGE_TICKS / 2 {
                st.flag = true;
            }
            if st.charge_ticks >= GHAST_CHARGE_TICKS {
                let dir = normalize([p.x - center[0], p.y + 1.0 - center[1], p.z - center[2]]);
                st.launches.push(FireballLaunch {
                    large: true,
                    origin: [
                        center[0] + dir[0] * 3.0,
                        center[1] + 0.5 + dir[1] * 3.0,
                        center[2] + dir[2] * 3.0,
                    ],
                    dir,
                    shooter_id: mob_id,
                    shooter_name: "Ghast".to_owned(),
                });
                st.charge_ticks = GHAST_COOLDOWN_TICKS;
                st.flag = false;
            }
        }
        _ => {
            if st.charge_ticks > 0 {
                st.charge_ticks -= 1;
            } else if st.charge_ticks < 0 {
                st.charge_ticks += 1;
            }
            if st.charge_ticks < GHAST_CHARGE_TICKS / 2 {
                st.flag = false;
            }
        }
    }
    st.fly_dy = dy;
    outcome(mv, yaw, pitch)
}

#[allow(clippy::too_many_arguments)]
fn step_blaze(
    mob: &mut MobState,
    mob_id: i32,
    pos: [f64; 3],
    current_yaw: f32,
    players: &[PlayerSnapshot],
    difficulty: Difficulty,
    solid: &dyn Fn(i32, i32, i32) -> bool,
    rng: &mut impl Rng,
) -> MobStepOutcome {
    let eye = [pos[0], pos[1] + 0.9, pos[2]];
    let st = &mut mob.nether;
    st.volley_cooldown = st.volley_cooldown.saturating_sub(1);
    let Some(target) = mobs::find_hostile_target(pos, players, BLAZE_RANGE) else {
        // Idle: hover gently above the floor, drift randomly.
        st.volley_left = 0;
        st.flag = false;
        st.fly_dy = if solid(pos[0].floor() as i32, (pos[1] - 2.0).floor() as i32, pos[2].floor() as i32) {
            0.03
        } else {
            rng.gen_range(-0.02..=0.02)
        };
        let mut o = outcome([0.0, 0.0], current_yaw, 0.0);
        if rng.gen_ratio(1, 40) {
            let a = rng.gen_range(0.0..std::f64::consts::TAU);
            o.desired_move = [a.cos() * 0.05, a.sin() * 0.05];
        }
        return o;
    };
    let target_eye = [target.x, target.y + 1.0, target.z];
    let (yaw, pitch) = mobs::look_at(eye, target_eye);
    let dist = dist3(pos, [target.x, target.y, target.z]);
    let horiz = (target.x - pos[0]).hypot(target.z - pos[2]).max(1e-4);
    let (dx, dz) = ((target.x - pos[0]) / horiz, (target.z - pos[2]) / horiz);
    // Hover roughly 1-2 blocks above the target and keep a medium distance.
    st.fly_dy = ((target.y + 1.5 - pos[1]) * 0.1).clamp(-0.1, 0.1);
    let desired = if horiz > 10.0 {
        [dx * mob.kind.walk_speed(), dz * mob.kind.walk_speed()]
    } else if horiz < 5.0 {
        [-dx * mob.kind.walk_speed() * 0.8, -dz * mob.kind.walk_speed() * 0.8]
    } else {
        [-dz * 0.03, dx * 0.03] // strafe
    };

    let los = projectiles::has_line_of_sight(eye, target_eye, solid);
    if st.volley_left == 0 && st.volley_cooldown == 0 && los && difficulty != Difficulty::Peaceful {
        st.volley_left = BLAZE_VOLLEY_SHOTS;
        st.volley_timer = 0;
    }
    if st.volley_left > 0 {
        st.flag = true;
        if st.volley_timer == 0 {
            if los {
                let spread = dist.sqrt().sqrt() * 0.5;
                // Vanilla: triangle(0, 2.297) * sqrt(sqrt(distance)) * 0.5 horizontal inaccuracy.
                let jitter_x = (rng.gen_range(0.0..1.0_f64) - rng.gen_range(0.0..1.0_f64)) * 2.297 * spread;
                let jitter_z = (rng.gen_range(0.0..1.0_f64) - rng.gen_range(0.0..1.0_f64)) * 2.297 * spread;
                let dir = [
                    target_eye[0] - eye[0] + jitter_x,
                    target_eye[1] - eye[1],
                    target_eye[2] - eye[2] + jitter_z,
                ];
                st.launches.push(FireballLaunch {
                    large: false,
                    origin: [eye[0], pos[1] + 0.5 * mob.kind.height() + 0.5, eye[2]],
                    dir,
                    shooter_id: mob_id,
                    shooter_name: "Blaze".to_owned(),
                });
            }
            st.volley_left -= 1;
            st.volley_timer = BLAZE_SHOT_INTERVAL;
            if st.volley_left == 0 {
                st.volley_cooldown = BLAZE_VOLLEY_COOLDOWN;
                st.flag = false;
            }
        } else {
            st.volley_timer -= 1;
        }
    } else {
        st.flag = false;
    }
    // Blazes also melee when something is on top of them.
    let mut out = outcome(desired, yaw, pitch);
    if dist <= 2.0 && mob.attack_cooldown == 0 {
        let amount = mobs::scale_mob_damage(6.0, difficulty);
        if amount > 0.0 {
            mob.attack_cooldown = mobs::ATTACK_COOLDOWN_TICKS;
            out.melee_attack = Some(melee_hit(mob, mob_id, pos, target, amount));
        }
    }
    out
}

fn step_magma_cube(
    mob: &mut MobState,
    mob_id: i32,
    pos: [f64; 3],
    current_yaw: f32,
    players: &[PlayerSnapshot],
    difficulty: Difficulty,
    rng: &mut impl Rng,
) -> MobStepOutcome {
    let size = mob.effective_size();
    let target = mobs::find_hostile_target(pos, players, MAGMA_AGGRO_RANGE);
    let st = &mut mob.nether;
    st.hop_cooldown = st.hop_cooldown.saturating_sub(1);
    st.airborne_ticks = st.airborne_ticks.saturating_sub(1);
    let mut yaw = current_yaw;
    let mut pitch = 0.0;
    let mut dir = None;
    if let Some(p) = target {
        let (ty, tp) = mobs::look_at([pos[0], pos[1] + 0.3, pos[2]], [p.x, p.y + 1.0, p.z]);
        yaw = ty;
        pitch = tp;
        let horiz = (p.x - pos[0]).hypot(p.z - pos[2]).max(1e-4);
        dir = Some([(p.x - pos[0]) / horiz, (p.z - pos[2]) / horiz]);
    }
    if st.hop_cooldown == 0 {
        st.jump_velocity = Some(MAGMA_JUMP_VELOCITY + f64::from(size) * 0.02);
        st.airborne_ticks = 12;
        st.hop_cooldown = if target.is_some() { rng.gen_range(10..=20) } else { rng.gen_range(20..=60) };
        if dir.is_none() {
            let a = rng.gen_range(0.0..std::f64::consts::TAU);
            st.wander_target = Some([-a.sin(), 0.0, a.cos()]);
            yaw = (a.to_degrees() as f32) % 360.0;
        }
    }
    let heading = dir.or_else(|| st.wander_target.map(|t| [t[0], t[2]]));
    let desired = match heading {
        Some(d) if st.airborne_ticks > 0 => [d[0] * 0.11, d[1] * 0.11],
        _ => [0.0, 0.0],
    };
    let mut out = outcome(desired, yaw, pitch);
    if let Some(p) = target {
        let reach = mob.half_width() + 0.6 + 0.3;
        let d = dist3([pos[0], pos[1] + mob.height() * 0.5, pos[2]], [p.x, p.y + 0.9, p.z]);
        if d <= reach + 0.5 && mob.attack_cooldown == 0 {
            let amount = mobs::scale_mob_damage(magma_damage(size), difficulty);
            if amount > 0.0 {
                mob.attack_cooldown = mobs::ATTACK_COOLDOWN_TICKS;
                out.melee_attack = Some(melee_hit(mob, mob_id, pos, p, amount));
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Fireballs
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct FireballState {
    pub large: bool,
    pub shooter_id: i32,
    pub shooter_name: String,
    pub age: u32,
    /// Explosion radius of a large fireball.
    pub power: f32,
}

impl FireballState {
    pub fn new(large: bool, shooter_id: i32, shooter_name: String) -> Self {
        Self {
            large,
            shooter_id,
            shooter_name,
            age: 0,
            power: if large { LARGE_FIREBALL_POWER } else { 0.0 },
        }
    }

    pub fn type_id(&self) -> i32 {
        if self.large { ENTITY_TYPE_FIREBALL } else { ENTITY_TYPE_SMALL_FIREBALL }
    }

    pub fn half_width(&self) -> f64 {
        if self.large { 0.5 } else { 0.15625 }
    }

    pub fn height(&self) -> f64 {
        if self.large { 1.0 } else { 0.3125 }
    }

    pub fn type_name(&self) -> &'static str {
        if self.large { "fireball" } else { "small_fireball" }
    }

    pub fn display_name(&self) -> &'static str {
        if self.large { "Fireball" } else { "Small Fireball" }
    }
}

#[derive(Clone, Debug)]
pub struct FireballImpact {
    pub pos: [f64; 3],
    pub target: Option<TargetBox>,
}

#[derive(Clone, Debug, Default)]
pub struct FireballStep {
    pub remove: bool,
    pub impact: Option<FireballImpact>,
}

/// Velocity of a freshly shot fireball (`0.1` blocks/tick along `dir`).
pub fn initial_velocity(dir: [f64; 3]) -> [f64; 3] {
    let d = normalize(dir);
    [d[0] * FIREBALL_ACCELERATION, d[1] * FIREBALL_ACCELERATION, d[2] * FIREBALL_ACCELERATION]
}

/// Advances a fireball one tick: no gravity, straight line, `v = (v + v̂ * 0.1) * 0.95`
/// after every step. Impact with a block or living target ends the flight.
#[allow(clippy::too_many_arguments)]
pub fn step_fireball(
    state: &mut FireballState,
    pos: &mut [f64; 3],
    vel: &mut [f64; 3],
    yaw: &mut f32,
    pitch: &mut f32,
    targets: &[TargetBox],
    solid: &dyn Fn(i32, i32, i32) -> bool,
) -> FireballStep {
    state.age += 1;
    let mut step = FireballStep::default();
    if state.age > FIREBALL_MAX_AGE || pos[1] < -128.0 || pos[1] > 400.0 {
        step.remove = true;
        return step;
    }
    let start = *pos;
    let next = [start[0] + vel[0], start[1] + vel[1], start[2] + vel[2]];
    let block_hit = projectiles::raycast_blocks(start, next, solid);
    let max_t = block_hit.map_or(1.0, |h| h.t);
    let margin = projectiles::ENTITY_HIT_MARGIN + state.half_width();
    let mut best: Option<(f64, TargetBox)> = None;
    for target in targets {
        if target.id == state.shooter_id {
            continue;
        }
        let min = [
            target.pos[0] - target.half_width - margin,
            target.pos[1] - margin,
            target.pos[2] - target.half_width - margin,
        ];
        let max = [
            target.pos[0] + target.half_width + margin,
            target.pos[1] + target.height + margin,
            target.pos[2] + target.half_width + margin,
        ];
        if let Some(t) = projectiles::raycast_aabb(start, next, min, max, max_t) {
            if best.is_none_or(|(bt, _)| t < bt) {
                best = Some((t, *target));
            }
        }
    }
    if let Some((t, target)) = best {
        let hit = [start[0] + vel[0] * t, start[1] + vel[1] * t, start[2] + vel[2] * t];
        *pos = hit;
        step.remove = true;
        step.impact = Some(FireballImpact { pos: hit, target: Some(target) });
        return step;
    }
    if let Some(hit) = block_hit {
        *pos = hit.pos;
        step.remove = true;
        step.impact = Some(FireballImpact { pos: hit.pos, target: None });
        return step;
    }
    *pos = next;
    let speed = (vel[0] * vel[0] + vel[1] * vel[1] + vel[2] * vel[2]).sqrt();
    if speed > 1e-9 {
        for c in vel.iter_mut() {
            *c = (*c + *c / speed * FIREBALL_ACCELERATION) * FIREBALL_INERTIA;
        }
    }
    let (y, p) = projectiles::projectile_rotation(*vel);
    *yaw = y;
    *pitch = p;
    step
}

/// Reflects a fireball hit by a player: it flies along the player's look
/// direction and now belongs to that player.
pub fn deflect(state: &mut FireballState, vel: &mut [f64; 3], player_id: i32, player_name: &str, look: [f64; 3]) {
    let speed = (vel[0] * vel[0] + vel[1] * vel[1] + vel[2] * vel[2]).sqrt().max(FIREBALL_ACCELERATION);
    let dir = normalize(look);
    *vel = [dir[0] * speed, dir[1] * speed, dir[2] * speed];
    state.shooter_id = player_id;
    state.shooter_name = player_name.to_owned();
    state.age = 0;
}

// ---------------------------------------------------------------------------
// Blaze spawner timing
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpawnerTimer {
    /// Ticks until the next spawn attempt (`-1` = not yet scheduled).
    pub delay: i32,
}

impl Default for SpawnerTimer {
    fn default() -> Self {
        Self { delay: -1 }
    }
}

impl SpawnerTimer {
    /// Advances the timer. Only counts down while a player is within range.
    /// Returns the number of spawn attempts when it fires.
    pub fn tick(&mut self, player_in_range: bool, rng: &mut impl Rng) -> Option<u8> {
        if !player_in_range {
            return None;
        }
        if self.delay < 0 {
            self.delay = rng.gen_range(SPAWNER_MIN_DELAY..=SPAWNER_MAX_DELAY);
        }
        self.delay -= 1;
        if self.delay > 0 {
            return None;
        }
        self.delay = rng.gen_range(SPAWNER_MIN_DELAY..=SPAWNER_MAX_DELAY);
        Some(SPAWNER_SPAWN_COUNT)
    }
}

/// Picks spawn positions around a spawner; `free(x, y, z)` tells whether a block is passable.
pub fn spawner_positions(
    spawner: [i32; 3],
    attempts: u8,
    free: &dyn Fn(i32, i32, i32) -> bool,
    rng: &mut impl Rng,
) -> Vec<[f64; 3]> {
    let mut out = Vec::new();
    for _ in 0..attempts {
        let x = spawner[0] + rng.gen_range(-SPAWNER_SPAWN_RANGE..=SPAWNER_SPAWN_RANGE);
        let y = spawner[1] + rng.gen_range(-1..=1);
        let z = spawner[2] + rng.gen_range(-SPAWNER_SPAWN_RANGE..=SPAWNER_SPAWN_RANGE);
        if free(x, y, z) && free(x, y + 1, z) && free(x, y + 2, z) {
            out.push([f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5]);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Natural spawning (Nether only)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct NetherSpawn {
    pub kind: MobKind,
    pub pos: [f64; 3],
    pub size: u8,
}

/// Blazes and wither skeletons only spawn inside fortress bounds.
pub fn spawn_allowed(kind: MobKind, pos: [f64; 3]) -> bool {
    match kind {
        MobKind::Blaze | MobKind::WitherSkeleton => {
            nether_fortress::inside_fortress(pos[0].floor() as i32, pos[1].floor() as i32, pos[2].floor() as i32)
        }
        _ => true,
    }
}

pub fn nether_cap(player_count: usize) -> usize {
    player_count.saturating_mul(NETHER_CAP_PER_PLAYER)
}

fn state(world: &World, x: i32, y: i32, z: i32) -> u32 {
    // Unloadable positions count as solid so nothing spawns there.
    world.block_state_sync_in(Dimension::Nether, x, y, z).unwrap_or(blocks::BEDROCK)
}

fn is_open(world: &World, x: i32, y: i32, z: i32) -> bool {
    state(world, x, y, z) == blocks::AIR
}

fn is_floor(world: &World, x: i32, y: i32, z: i32) -> bool {
    let s = state(world, x, y, z);
    s != blocks::LAVA && blocks::is_solid(s)
}

/// Feet-level `y` values with two free blocks above a solid floor in column `(x, z)`.
fn floors_in_column(world: &World, x: i32, z: i32) -> Vec<i32> {
    let mut out = Vec::new();
    for y in (33..=118).rev() {
        if is_open(world, x, y, z) && is_open(world, x, y + 1, z) && is_floor(world, x, y - 1, z) {
            out.push(y);
        }
    }
    out
}

fn open_box(world: &World, cx: i32, cy: i32, cz: i32, half: i32) -> bool {
    for dy in -half..=half {
        for dz in -half..=half {
            for dx in -half..=half {
                if !is_open(world, cx + dx, cy + dy, cz + dz) {
                    return false;
                }
            }
        }
    }
    true
}

fn too_close_to_players(players: &[PlayerSnapshot], x: f64, z: f64) -> bool {
    let min2 = NETHER_MIN_SPAWN_DIST * NETHER_MIN_SPAWN_DIST;
    players.iter().any(|p| (p.x - x).powi(2) + (p.z - z).powi(2) < min2)
}

/// Plans Nether natural spawns for this tick (one group per player at most).
/// `nether_count` is the number of Nether mobs currently alive.
#[allow(clippy::too_many_arguments)]
pub fn plan_nether_spawns(
    tick: u64,
    players: &[PlayerSnapshot],
    world: &World,
    difficulty: Difficulty,
    do_mob_spawning: bool,
    nether_count: usize,
    rng: &mut impl Rng,
) -> Vec<NetherSpawn> {
    let mut out = Vec::new();
    if !do_mob_spawning
        || difficulty == Difficulty::Peaceful
        || players.is_empty()
        || tick % NETHER_SPAWN_INTERVAL != 0
        || nether_count >= nether_cap(players.len())
    {
        return out;
    }
    let mut remaining = nether_cap(players.len()) - nether_count;
    for anchor in players {
        if remaining == 0 {
            break;
        }
        let group = if rng.gen_ratio(1, 3) {
            plan_fortress_group(anchor, players, rng)
        } else {
            plan_surface_group(anchor, players, world, rng)
        };
        for spawn in group {
            if remaining == 0 {
                break;
            }
            if spawn_allowed(spawn.kind, spawn.pos) {
                out.push(spawn);
                remaining -= 1;
            }
        }
    }
    out
}

fn random_magma_size(rng: &mut impl Rng) -> u8 {
    [1, 2, 4][rng.gen_range(0..3)]
}

fn plan_fortress_group(
    anchor: &PlayerSnapshot,
    players: &[PlayerSnapshot],
    rng: &mut impl Rng,
) -> Vec<NetherSpawn> {
    let mut candidates: Vec<[i32; 3]> = Vec::new();
    for fortress in nether_fortress::fortresses_near(anchor.x, anchor.z, NETHER_MAX_SPAWN_DIST) {
        for cell in &fortress.walkable {
            let (cx, cz) = (f64::from(cell[0]) + 0.5, f64::from(cell[2]) + 0.5);
            let d2 = (anchor.x - cx).powi(2) + (anchor.z - cz).powi(2);
            if d2 >= NETHER_MIN_SPAWN_DIST.powi(2)
                && d2 <= NETHER_MAX_SPAWN_DIST.powi(2)
                && !too_close_to_players(players, cx, cz)
            {
                candidates.push(*cell);
            }
        }
    }
    if candidates.is_empty() {
        return Vec::new();
    }
    let cell = candidates[rng.gen_range(0..candidates.len())];
    let kind = match rng.gen_range(0..23) {
        0..=9 => MobKind::Blaze,
        10..=17 => MobKind::WitherSkeleton,
        18..=20 => MobKind::ZombifiedPiglin,
        _ => MobKind::MagmaCube,
    };
    let size = if kind == MobKind::MagmaCube { random_magma_size(rng) } else { 1 };
    vec![NetherSpawn {
        kind,
        pos: [f64::from(cell[0]) + 0.5, f64::from(cell[1]), f64::from(cell[2]) + 0.5],
        size,
    }]
}

fn plan_surface_group(
    anchor: &PlayerSnapshot,
    players: &[PlayerSnapshot],
    world: &World,
    rng: &mut impl Rng,
) -> Vec<NetherSpawn> {
    let angle = rng.gen_range(0.0..std::f64::consts::TAU);
    let dist = rng.gen_range(NETHER_MIN_SPAWN_DIST..=NETHER_MAX_SPAWN_DIST);
    let x = (anchor.x + angle.cos() * dist).floor() as i32;
    let z = (anchor.z + angle.sin() * dist).floor() as i32;
    if too_close_to_players(players, f64::from(x) + 0.5, f64::from(z) + 0.5) {
        return Vec::new();
    }
    // Ghasts need a big open cave.
    if rng.gen_ratio(1, 6) {
        let y = rng.gen_range(45..=100);
        if open_box(world, x, y, z, 2) {
            return vec![NetherSpawn {
                kind: MobKind::Ghast,
                pos: [f64::from(x) + 0.5, f64::from(y) - 2.0, f64::from(z) + 0.5],
                size: 1,
            }];
        }
        return Vec::new();
    }
    let floors = floors_in_column(world, x, z);
    if floors.is_empty() {
        return Vec::new();
    }
    let leader_y = floors[rng.gen_range(0..floors.len())];
    let (kind, group_min, group_max) = match rng.gen_range(0..100) {
        0..=69 => (MobKind::ZombifiedPiglin, 2, 4),
        70..=84 => (MobKind::MagmaCube, 2, 4),
        85..=94 => (MobKind::Piglin, 1, 2),
        _ => (MobKind::Hoglin, 1, 2),
    };
    let count = rng.gen_range(group_min..=group_max);
    let mut spawns = Vec::new();
    for i in 0..count {
        let (gx, gz) = if i == 0 { (x, z) } else { (x + rng.gen_range(-3..=3), z + rng.gen_range(-3..=3)) };
        let Some(&y) = floors_in_column(world, gx, gz).iter().find(|&&fy| (fy - leader_y).abs() <= 3) else {
            continue;
        };
        if !is_open(world, gx, y + 2, gz) && kind == MobKind::Hoglin {
            continue;
        }
        let size = if kind == MobKind::MagmaCube { random_magma_size(rng) } else { 1 };
        spawns.push(NetherSpawn {
            kind,
            pos: [f64::from(gx) + 0.5, f64::from(y), f64::from(gz) + 0.5],
            size,
        });
    }
    spawns
}

#[cfg(test)]
mod tests {
    use rand::{SeedableRng, rngs::StdRng};

    use super::*;
    use crate::config::WorldConfig;

    fn open_world() -> World {
        World::open(WorldConfig {
            path: std::env::temp_dir().join(format!("rustmc-nether-mobs-{}", rand::random::<u64>())),
            ..WorldConfig::default()
        })
        .unwrap()
    }

    fn nether_player(id: i32, pos: [f64; 3]) -> PlayerSnapshot {
        PlayerSnapshot {
            entity_id: id,
            uuid: uuid::Uuid::from_u128(id as u128),
            username: format!("P{id}"),
            game_mode: 0,
            x: pos[0],
            y: pos[1],
            z: pos[2],
            yaw: 0.0,
            pitch: 0.0,
            on_ground: true,
            sneaking: false,
            sprinting: false,
            sleeping: None,
            dimension: Dimension::Nether,
            view_distance: crate::players::DEFAULT_VIEW_DISTANCE,
        }
    }

    fn count(items: &[ItemStack], id: u32) -> u8 {
        items.iter().find(|s| s.item_id == id).map_or(0, |s| s.count)
    }

    #[test]
    fn entity_type_ids_match_entities_json() {
        assert_eq!(MobKind::ZombifiedPiglin.type_id(), 154);
        assert_eq!(MobKind::Ghast.type_id(), 57);
        assert_eq!(MobKind::Blaze.type_id(), 14);
        assert_eq!(MobKind::MagmaCube.type_id(), 80);
        assert_eq!(MobKind::WitherSkeleton.type_id(), 146);
        assert_eq!(MobKind::Piglin.type_id(), 101);
        assert_eq!(MobKind::Hoglin.type_id(), 64);
        assert_eq!(FireballState::new(true, 1, "g".into()).type_id(), 52);
        assert_eq!(FireballState::new(false, 1, "b".into()).type_id(), 118);
        assert_eq!(MobKind::Ghast.max_health(), 10.0);
        assert_eq!(MobKind::Blaze.max_health(), 20.0);
        assert_eq!(MobKind::Ghast.width(), 4.0);
        assert_eq!(MobKind::Ghast.height(), 4.0);
        assert_eq!(MobKind::parse("minecraft:zombified_piglin"), Some(MobKind::ZombifiedPiglin));
        for kind in NETHER_KINDS {
            assert!(!MobKind::HOSTILE.contains(kind) && !MobKind::PASSIVE.contains(kind));
            assert!(MobKind::ALL.contains(kind));
        }
    }

    #[test]
    fn loot_ranges() {
        let mut rng = StdRng::seed_from_u64(7);
        let mut saw_ingot = false;
        let mut saw_skull = false;
        for _ in 0..4000 {
            let zp = roll_loot(MobKind::ZombifiedPiglin, 1, &mut rng);
            assert!(count(&zp, ITEM_ROTTEN_FLESH) <= 1 && count(&zp, ITEM_GOLD_NUGGET) <= 1);
            saw_ingot |= count(&zp, ITEM_GOLD_INGOT) == 1;
            let g = roll_loot(MobKind::Ghast, 1, &mut rng);
            assert!(count(&g, ITEM_GHAST_TEAR) <= 1 && count(&g, ITEM_GUNPOWDER) <= 2);
            assert!(count(&roll_loot(MobKind::Blaze, 1, &mut rng), ITEM_BLAZE_ROD) <= 1);
            let ws = roll_loot(MobKind::WitherSkeleton, 1, &mut rng);
            assert!(count(&ws, ITEM_COAL) <= 1 && count(&ws, ITEM_BONE) <= 2);
            saw_skull |= count(&ws, ITEM_WITHER_SKELETON_SKULL) == 1;
            assert_eq!(count(&roll_loot(MobKind::MagmaCube, 1, &mut rng), ITEM_MAGMA_CREAM), 0);
            assert!(count(&roll_loot(MobKind::MagmaCube, 4, &mut rng), ITEM_MAGMA_CREAM) <= 1);
            let h = roll_loot(MobKind::Hoglin, 1, &mut rng);
            assert!((2..=4).contains(&count(&h, ITEM_PORKCHOP)));
        }
        assert!(saw_ingot, "rare gold ingot should drop sometimes");
        assert!(saw_skull, "rare skull should drop sometimes");
        // Blaze rods and tears do drop at least once in 4000 tries.
        let rods = (0..200).any(|_| count(&roll_loot(MobKind::Blaze, 1, &mut rng), ITEM_BLAZE_ROD) == 1);
        assert!(rods);
    }

    #[test]
    fn magma_cube_sizes_health_and_splitting() {
        let mut rng = StdRng::seed_from_u64(3);
        assert_eq!(magma_health(1), 1.0);
        assert_eq!(magma_health(2), 4.0);
        assert_eq!(magma_health(4), 16.0);
        assert_eq!(magma_damage(1), 3.0);
        assert_eq!(magma_damage(4), 6.0);
        let mut cube = MobState::new(MobKind::MagmaCube, true);
        cube.size = 4;
        assert!((cube.half_width() - 0.52 * 4.0 * 0.5).abs() < 1e-9);
        assert_eq!(cube.max_health(), 16.0);
        assert_eq!(split_children(1, &mut rng), None);
        for _ in 0..50 {
            let (n, s) = split_children(4, &mut rng).unwrap();
            assert!((2..=4).contains(&n) && s == 2);
            let (n, s) = split_children(2, &mut rng).unwrap();
            assert!((2..=4).contains(&n) && s == 1);
        }
        // Metadata carries the size at index 16 as a varint.
        let mut w = PacketWriter::new();
        put_spawn_metadata(&mut w, &cube);
        assert_eq!(w.into_inner(), vec![16, 1, 4]);
    }

    #[test]
    fn ghast_fireball_trajectory_accelerates_and_explodes_on_impact() {
        let mut state = FireballState::new(true, 9, "Ghast".into());
        let dir = normalize([1.0, 0.0, 0.0]);
        let mut vel = initial_velocity(dir);
        assert!((vel[0] - 0.1).abs() < 1e-12);
        let mut pos = [0.5, 70.5, 0.5];
        let (mut yaw, mut pitch) = (0.0, 0.0);
        let wall = |x: i32, _y: i32, _z: i32| x >= 40;
        let mut last_speed = 0.0;
        let mut impact = None;
        for tick in 0..200 {
            let before = pos;
            let r = step_fireball(&mut state, &mut pos, &mut vel, &mut yaw, &mut pitch, &[], &wall);
            // Straight line along +x, no gravity.
            assert!((pos[1] - 70.5).abs() < 1e-9 && (pos[2] - 0.5).abs() < 1e-9);
            assert!(pos[0] > before[0]);
            if let Some(i) = r.impact {
                impact = Some((tick, i));
                assert!(r.remove);
                break;
            }
            let speed = vel[0];
            assert!(speed >= last_speed - 1e-12, "fireball accelerates toward ~1.9");
            assert!(speed < 1.95);
            last_speed = speed;
        }
        let (_, hit) = impact.expect("fireball hits the wall");
        assert!((hit.pos[0] - 40.0).abs() < 1e-6);
        assert!(hit.target.is_none());
        assert!(last_speed > 0.5);
        // It never hits its shooter but hits other targets in the way.
        let mut state = FireballState::new(true, 9, "Ghast".into());
        let mut vel = initial_velocity([1.0, 0.0, 0.0]);
        let mut pos = [0.5, 70.5, 0.5];
        let targets = [
            TargetBox { id: 9, is_player: false, pos: [2.0, 70.0, 0.5], half_width: 1.0, height: 3.0 },
            TargetBox { id: 5, is_player: true, pos: [6.0, 70.0, 0.5], half_width: 0.3, height: 1.8 },
        ];
        let mut hit = None;
        for _ in 0..100 {
            let r = step_fireball(&mut state, &mut pos, &mut vel, &mut yaw, &mut pitch, &targets, &|_, _, _| false);
            if r.impact.is_some() {
                hit = r.impact;
                break;
            }
        }
        assert_eq!(hit.unwrap().target.unwrap().id, 5);
    }

    #[test]
    fn deflect_reverses_ownership_and_direction() {
        let mut state = FireballState::new(true, 9, "Ghast".into());
        let mut vel = [0.5, 0.0, 0.0];
        deflect(&mut state, &mut vel, 3, "Steve", [-1.0, 0.0, 0.0]);
        assert_eq!(state.shooter_id, 3);
        assert!((vel[0] + 0.5).abs() < 1e-9);
    }

    #[test]
    fn ghast_charges_then_launches_fireball_at_player_in_los() {
        let mut rng = StdRng::seed_from_u64(5);
        let mut ghast = MobState::new(MobKind::Ghast, true);
        let players = vec![nether_player(2, [30.0, 70.0, 0.0])];
        let pos = [0.0, 70.0, 0.0];
        let mut launched = Vec::new();
        let mut saw_charging = false;
        for _ in 0..40 {
            ghast.attack_cooldown = 0;
            step_nether_ai(&mut ghast, 1, pos, 0.0, &players, Difficulty::Normal, false, &|_, _, _| false, &mut rng)
                .unwrap();
            saw_charging |= ghast.nether.flag;
            launched.extend(std::mem::take(&mut ghast.nether.launches));
        }
        assert!(saw_charging);
        assert_eq!(launched.len(), 1, "one fireball per charge cycle: {launched:?}");
        assert!(launched[0].large);
        assert!(launched[0].dir[0] > 0.9, "aimed at the player");
        // Out of range (> 64): never fires.
        let mut far = MobState::new(MobKind::Ghast, true);
        let players = vec![nether_player(2, [90.0, 70.0, 0.0])];
        for _ in 0..60 {
            step_nether_ai(&mut far, 1, pos, 0.0, &players, Difficulty::Normal, false, &|_, _, _| false, &mut rng);
            assert!(far.nether.launches.is_empty());
        }
        // Behind a wall: never fires.
        let mut blocked = MobState::new(MobKind::Ghast, true);
        let players = vec![nether_player(2, [30.0, 70.0, 0.0])];
        for _ in 0..60 {
            step_nether_ai(&mut blocked, 1, pos, 0.0, &players, Difficulty::Normal, false, &|x, _, _| x == 10, &mut rng);
            assert!(blocked.nether.launches.is_empty());
        }
    }

    #[test]
    fn blaze_fires_three_shot_volleys_then_cools_down() {
        let mut rng = StdRng::seed_from_u64(11);
        let mut blaze = MobState::new(MobKind::Blaze, true);
        let players = vec![nether_player(2, [8.0, 70.0, 0.0])];
        let pos = [0.0, 70.0, 0.0];
        let mut shots = Vec::new();
        for tick in 0..100 {
            step_nether_ai(&mut blaze, 1, pos, 0.0, &players, Difficulty::Normal, false, &|_, _, _| false, &mut rng);
            for l in std::mem::take(&mut blaze.nether.launches) {
                assert!(!l.large);
                shots.push(tick);
            }
        }
        assert_eq!(shots.len(), 3, "one volley of three within the first cooldown window: {shots:?}");
        assert_eq!(shots[1] - shots[0], usize::from(BLAZE_SHOT_INTERVAL) + 1);
        assert_eq!(shots[2] - shots[1], usize::from(BLAZE_SHOT_INTERVAL) + 1);
        // After the cooldown (100 ticks) the next volley starts.
        for tick in 100..130 {
            step_nether_ai(&mut blaze, 1, pos, 0.0, &players, Difficulty::Normal, false, &|_, _, _| false, &mut rng);
            if !std::mem::take(&mut blaze.nether.launches).is_empty() {
                assert!(tick >= 114, "second volley only after the cooldown: {tick}");
            }
        }
    }

    #[test]
    fn zombified_piglin_is_neutral_until_angered() {
        let mut rng = StdRng::seed_from_u64(1);
        let mut zp = MobState::new(MobKind::ZombifiedPiglin, true);
        let victim = vec![nether_player(10, [1.0, 70.0, 0.0])];
        let calm = step_nether_ai(&mut zp, 1, [0.0, 70.0, 0.0], 0.0, &victim, Difficulty::Normal, false, &|_, _, _| false, &mut rng).unwrap();
        assert!(calm.melee_attack.is_none());
        zp.anger_at(10);
        assert!(zp.is_angry());
        let hit = step_nether_ai(&mut zp, 1, [0.0, 70.0, 0.0], 0.0, &victim, Difficulty::Normal, false, &|_, _, _| false, &mut rng)
            .unwrap()
            .melee_attack
            .expect("angry piglin attacks");
        assert_eq!(hit.target_entity_id, 10);
        assert_eq!(hit.amount, 5.0);
        // Anger expires.
        for _ in 0..ANGER_TICKS {
            step_nether_ai(&mut zp, 1, [0.0, 70.0, 0.0], 0.0, &[], Difficulty::Normal, false, &|_, _, _| false, &mut rng);
        }
        assert!(!zp.is_angry());
    }

    #[test]
    fn spawner_timer_waits_for_player_and_fires_between_10_and_40_seconds() {
        let mut rng = StdRng::seed_from_u64(2);
        let mut timer = SpawnerTimer::default();
        for _ in 0..2000 {
            assert_eq!(timer.tick(false, &mut rng), None);
        }
        assert_eq!(timer.delay, -1, "no countdown without a player");
        for _ in 0..20 {
            let mut ticks = 0;
            let fired = loop {
                ticks += 1;
                if let Some(n) = timer.tick(true, &mut rng) {
                    break n;
                }
                assert!(ticks <= SPAWNER_MAX_DELAY, "must fire within 40 s");
            };
            assert_eq!(fired, SPAWNER_SPAWN_COUNT);
            assert!(ticks >= SPAWNER_MIN_DELAY - 1, "no earlier than ~10 s: {ticks}");
        }
        let free = |_: i32, _: i32, _: i32| true;
        let positions = spawner_positions([0, 70, 0], 4, &free, &mut rng);
        assert_eq!(positions.len(), 4);
        assert!(positions.iter().all(|p| p[0].abs() <= 5.0 && p[2].abs() <= 5.0));
        assert!(spawner_positions([0, 70, 0], 4, &|_, _, _| false, &mut rng).is_empty());
    }

    #[test]
    fn natural_spawns_are_nether_only_and_fortress_gated() {
        // Overworld planners never create Nether kinds.
        for kind in MobKind::HOSTILE.iter().chain(MobKind::PASSIVE) {
            assert!(!is_nether_kind(*kind));
        }
        let fortress = nether_fortress::fortress_for_region(0, 0);
        assert!(spawn_allowed(MobKind::Blaze, [f64::from(fortress.nodes[0].cx), f64::from(fortress.y0 + 1), f64::from(fortress.nodes[0].cz)]));
        assert!(!spawn_allowed(MobKind::Blaze, [fortress.bounds.min[0] as f64 - 20.0, 70.0, fortress.bounds.min[2] as f64 - 20.0]));
        assert!(!spawn_allowed(MobKind::WitherSkeleton, [fortress.nodes[0].cx as f64, 120.0, fortress.nodes[0].cz as f64]));
        assert!(spawn_allowed(MobKind::Ghast, [0.0, 0.0, 0.0]));

        let world = open_world();
        let players = vec![nether_player(1, [fortress.nodes[0].cx as f64 + 30.0, fortress.y0 as f64 + 1.0, fortress.nodes[0].cz as f64])];
        let mut rng = StdRng::seed_from_u64(77);
        let mut all = Vec::new();
        for step in 1..=150_u64 {
            all.extend(plan_nether_spawns(step * NETHER_SPAWN_INTERVAL, &players, &world, Difficulty::Normal, true, 0, &mut rng));
        }
        assert!(!all.is_empty());
        for s in &all {
            assert!(is_nether_kind(s.kind));
            assert!(spawn_allowed(s.kind, s.pos), "{:?} at {:?} not allowed", s.kind, s.pos);
            if matches!(s.kind, MobKind::Blaze | MobKind::WitherSkeleton) {
                assert!(nether_fortress::inside_fortress(s.pos[0].floor() as i32, s.pos[1].floor() as i32, s.pos[2].floor() as i32));
            }
            if s.kind == MobKind::MagmaCube {
                assert!([1, 2, 4].contains(&s.size));
            }
        }
        assert!(all.iter().any(|s| s.kind == MobKind::Blaze || s.kind == MobKind::WitherSkeleton));
        assert!(all.iter().any(|s| s.kind == MobKind::ZombifiedPiglin));
        // Respects cap, peaceful, and gamerule.
        assert!(plan_nether_spawns(20, &players, &world, Difficulty::Normal, true, 15, &mut rng).is_empty());
        assert!(plan_nether_spawns(20, &players, &world, Difficulty::Peaceful, true, 0, &mut rng).is_empty());
        assert!(plan_nether_spawns(20, &players, &world, Difficulty::Normal, false, 0, &mut rng).is_empty());
    }

    #[test]
    fn equipment_packet_layout() {
        let mob = MobState::new(MobKind::ZombifiedPiglin, true);
        let packet = equipment_packet(0x12, &mob).unwrap();
        assert_eq!(packet.id, SERVER_ENTITY_EQUIPMENT_ID);
        // entity id, slot 0 (mainhand, no continuation bit), count 1, item id 926 (varint), ...
        assert_eq!(&packet.payload[..4], &[0x12, 0x00, 0x01, (926 & 0x7f) as u8 | 0x80]);
        assert!(equipment_packet(1, &MobState::new(MobKind::Ghast, true)).is_none());
        assert_eq!(held_item(MobKind::WitherSkeleton), Some(ITEM_STONE_SWORD));
    }
}
