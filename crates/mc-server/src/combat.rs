#![allow(dead_code)]

//! Melee combat: attack decoding, vanilla damage tables, attack cooldown,
//! critical hits, armor reduction, invulnerability frames and knockback.
//!
//! Flow: the attacker's connection decodes Interact Entity (`0x19`), checks
//! reach / game mode / pvp, computes the raw damage ([`attack_damage`]) and
//! knockback, then either
//! * sends [`crate::players::PlayerCommand::Damage`] to the victim player (the
//!   victim's connection owns health, armor and the death path), or
//! * hurts a non-item entity through [`hurt_entity`].
//!
//! Packets (protocol 774): Interact Entity (serverbound `0x19`), Damage Event
//! (`0x19`, clientbound), Entity Event (`0x22`, status 3 = death), Entity
//! Animation (`0x02`, 4 = critical hit), Set Entity Velocity (`0x63`).

use std::{sync::OnceLock, time::Instant};

use mc_protocol::{
    codec::{CodecError, PacketReader, PacketWriter},
    play,
};

use crate::{
    entities::{EntityKind, EntityManager},
    inventory::{self, Inventory},
    players::{Packet, PlayerCommand, PlayerRegistry},
    survival,
    world::PlayerState,
};

pub const CLIENT_USE_ENTITY_ID: i32 = 0x19;
pub const SERVER_DAMAGE_EVENT_ID: i32 = 0x19;
pub const ENTITY_STATUS_DEATH: i8 = 3;
pub const ANIMATION_CRITICAL_HIT: u8 = 4;

/// Index of `minecraft:arrow` in the synced damage_type registry.
pub const DAMAGE_TYPE_ARROW: i32 = 0;
/// Index of `minecraft:bad_respawn_point` in the synced damage_type registry.
pub const DAMAGE_TYPE_BAD_RESPAWN_POINT: i32 = 1;
/// Index of `minecraft:ender_pearl` in the synced damage_type registry.
pub const DAMAGE_TYPE_ENDER_PEARL: i32 = 8;
/// Index of `minecraft:player_attack` in the synced damage_type registry.
pub const DAMAGE_TYPE_PLAYER_ATTACK: i32 = 34;
/// Index of `minecraft:mob_attack` in the synced damage_type registry.
pub const DAMAGE_TYPE_MOB_ATTACK: i32 = 28;
/// Index of `minecraft:explosion` in the synced damage_type registry.
pub const DAMAGE_TYPE_EXPLOSION: i32 = 9;
/// Index of `minecraft:generic` in the synced damage_type registry.
pub const DAMAGE_TYPE_GENERIC: i32 = 18;
/// Index of `minecraft:thrown` in the synced damage_type registry.
pub const DAMAGE_TYPE_THROWN: i32 = 44;
/// Indices of the fire damage types in the synced damage_type registry.
pub const DAMAGE_TYPE_CAMPFIRE: i32 = 3;
pub const DAMAGE_TYPE_IN_FIRE: i32 = 21;
pub const DAMAGE_TYPE_LAVA: i32 = 24;
pub const DAMAGE_TYPE_ON_FIRE: i32 = 31;
/// `minecraft:lightning_bolt` in the synced damage type registry.
pub const DAMAGE_TYPE_LIGHTNING_BOLT: i32 = 25;

pub const SURVIVAL_REACH: f64 = 4.5;
pub const CREATIVE_REACH: f64 = 6.0;
pub const EYE_HEIGHT: f64 = 1.62;
pub const BASE_KNOCKBACK: f64 = 0.4;
pub const ATTACK_EXHAUSTION: f32 = 0.1;
pub const HURT_EXHAUSTION: f32 = 0.1;
/// Ticks of (partial) invulnerability after being hurt.
pub const INVULNERABLE_TICKS: u64 = 10;

// ---------------------------------------------------------------------------
// Interact Entity
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum InteractKind {
    Interact { hand: i32 },
    Attack,
    InteractAt { x: f32, y: f32, z: f32, hand: i32 },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UseEntity {
    pub target: i32,
    pub kind: InteractKind,
    pub sneaking: bool,
}

impl UseEntity {
    pub fn decode(payload: &[u8]) -> Result<Self, CodecError> {
        let mut reader = PacketReader::new(payload);
        let target = reader.read_varint()?;
        let kind = match reader.read_varint()? {
            0 => InteractKind::Interact { hand: reader.read_varint()? },
            1 => InteractKind::Attack,
            2 => {
                let x = reader.read_f32()?;
                let y = reader.read_f32()?;
                let z = reader.read_f32()?;
                InteractKind::InteractAt { x, y, z, hand: reader.read_varint()? }
            }
            _ => return Err(CodecError::InvalidValue("unknown interact type")),
        };
        let sneaking = reader.read_bool()?;
        reader.finish()?;
        Ok(Self { target, kind, sneaking })
    }
}

// ---------------------------------------------------------------------------
// Damage tables
// ---------------------------------------------------------------------------

/// Attack damage and attack speed (attacks per second) of an item.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AttackStats {
    pub damage: f32,
    pub speed: f32,
}

pub const FIST: AttackStats = AttackStats { damage: 1.0, speed: 4.0 };

/// Vanilla 1.21.11 melee stats of the item with this id.
pub fn attack_stats(item_id: u32) -> AttackStats {
    if !(911..=945).contains(&item_id) {
        return match item_id {
            1223 => AttackStats { damage: 6.0, speed: 0.6 }, // mace
            1331 => AttackStats { damage: 9.0, speed: 1.1 }, // trident
            _ => FIST,
        };
    }
    // Ids 911..=945 are 7 tiers (wooden, copper, stone, golden, iron, diamond,
    // netherite) of 5 tools (sword, shovel, pickaxe, axe, hoe).
    let tier = ((item_id - 911) / 5) as usize;
    let tool = (item_id - 911) % 5;
    let sword = [4.0, 5.0, 5.0, 4.0, 6.0, 7.0, 8.0][tier];
    let axe = [7.0, 9.0, 9.0, 7.0, 9.0, 9.0, 10.0][tier];
    let pick = [2.0, 3.0, 3.0, 2.0, 4.0, 5.0, 6.0][tier];
    let shovel = [2.5, 3.5, 3.5, 2.5, 4.5, 5.5, 6.5][tier];
    let axe_speed = [0.8, 0.8, 0.8, 1.0, 0.9, 1.0, 1.0][tier];
    let hoe_speed = [1.0, 2.0, 2.0, 1.0, 3.0, 4.0, 4.0][tier];
    match tool {
        0 => AttackStats { damage: sword, speed: 1.6 },
        1 => AttackStats { damage: shovel, speed: 1.0 },
        2 => AttackStats { damage: pick, speed: 1.2 },
        3 => AttackStats { damage: axe, speed: axe_speed },
        _ => AttackStats { damage: 1.0, speed: hoe_speed },
    }
}

/// Fraction (0..=1) of the attack cooldown that has recharged.
pub fn attack_strength(ticks_since_attack: u64, speed: f32) -> f32 {
    let full = 20.0 / speed.max(0.01);
    ((ticks_since_attack as f32 + 0.5) / full).clamp(0.0, 1.0)
}

/// Damage multiplier for a given cooldown strength.
pub fn cooldown_scale(strength: f32) -> f32 {
    0.2 + strength * strength * 0.8
}

/// Everything the attacker contributes to a hit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AttackOutcome {
    pub damage: f32,
    pub critical: bool,
    /// Sprint knockback bonus applies (sprinting and a charged swing).
    pub sprint_knockback: bool,
}

pub fn attack_damage(
    item_id: u32,
    ticks_since_attack: u64,
    falling: bool,
    on_ground: bool,
    sprinting: bool,
) -> AttackOutcome {
    attack_damage_with_bonus(item_id, 0.0, ticks_since_attack, falling, on_ground, sprinting)
}

pub fn attack_damage_with_bonus(
    item_id: u32,
    damage_bonus: f32,
    ticks_since_attack: u64,
    falling: bool,
    on_ground: bool,
    sprinting: bool,
) -> AttackOutcome {
    let stats = attack_stats(item_id);
    let strength = attack_strength(ticks_since_attack, stats.speed);
    let mut damage = (stats.damage + damage_bonus) * cooldown_scale(strength);
    let charged = strength > 0.9;
    let critical = charged && falling && !on_ground && !sprinting;
    if critical {
        damage *= 1.5;
    }
    AttackOutcome { damage, critical, sprint_knockback: charged && sprinting }
}

// ---------------------------------------------------------------------------
// Armor
// ---------------------------------------------------------------------------

/// (armor points, toughness) of an armor item.
pub fn armor_item_stats(item_id: u32) -> (f32, f32) {
    // First item id, points for (head, chest, legs, feet), toughness per piece.
    const SETS: &[(u32, [f32; 4], f32)] = &[
        (954, [1.0, 3.0, 2.0, 1.0], 0.0), // leather
        (958, [2.0, 4.0, 3.0, 1.0], 0.0), // copper
        (962, [2.0, 5.0, 4.0, 1.0], 0.0), // chainmail
        (966, [2.0, 6.0, 5.0, 2.0], 0.0), // iron
        (970, [3.0, 8.0, 6.0, 3.0], 2.0), // diamond
        (974, [2.0, 5.0, 3.0, 1.0], 0.0), // golden
        (978, [3.0, 8.0, 6.0, 3.0], 3.0), // netherite
    ];
    if item_id == 887 {
        return (2.0, 0.0); // turtle shell
    }
    for &(first, points, toughness) in SETS {
        if (first..first + 4).contains(&item_id) {
            return (points[(item_id - first) as usize], toughness);
        }
    }
    (0.0, 0.0)
}

/// Total (armor, toughness) worn in the inventory's armor slots.
pub fn worn_armor(inventory: &Inventory) -> (f32, f32) {
    inventory.slots[inventory::ARMOR]
        .iter()
        .filter(|stack| !stack.is_empty())
        .map(|stack| armor_item_stats(stack.item_id))
        .fold((0.0, 0.0), |acc, v| (acc.0 + v.0, acc.1 + v.1))
}

/// Vanilla armor formula (`CombatRules.getDamageAfterAbsorb`).
pub fn reduce_damage(damage: f32, armor: f32, toughness: f32) -> f32 {
    let f = 2.0 + toughness / 4.0;
    let effective = (armor - damage / f).clamp(armor * 0.2, 20.0);
    damage * (1.0 - effective / 25.0)
}

// ---------------------------------------------------------------------------
// Invulnerability
// ---------------------------------------------------------------------------

/// Server tick counter (50 ms units) used by hurt timers and attack cooldowns.
pub fn now_tick() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    (START.get_or_init(Instant::now).elapsed().as_millis() / 50) as u64
}

/// Hurt timer: for [`INVULNERABLE_TICKS`] after a hit only damage above the
/// previous hit's amount goes through (vanilla `invulnerableTime`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Invulnerability {
    hurt_at: Option<u64>,
    last_damage: f32,
}

impl Invulnerability {
    /// Returns the damage that actually applies (before armor), or `None`.
    /// Zero-damage hits (snowballs, eggs) are accepted outside invulnerability
    /// so they still trigger knockback and hurt feedback without blocking
    /// subsequent positive damage.
    pub fn try_hurt(&mut self, now: u64, amount: f32) -> Option<f32> {
        if amount < 0.0 || !amount.is_finite() {
            return None;
        }
        if let Some(at) = self.hurt_at {
            if now.saturating_sub(at) < INVULNERABLE_TICKS {
                if amount <= self.last_damage {
                    return None;
                }
                let extra = amount - self.last_damage;
                self.last_damage = amount;
                return Some(extra);
            }
        }
        self.hurt_at = Some(now);
        self.last_damage = amount;
        Some(amount)
    }

    pub fn is_expired(&self, now: u64) -> bool {
        self.hurt_at.is_none_or(|at| now.saturating_sub(at) >= INVULNERABLE_TICKS)
    }

    /// Forget the last hit (respawn).
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

// ---------------------------------------------------------------------------
// Knockback
// ---------------------------------------------------------------------------

/// One knockback impulse: pushes the victim along `-normalize(dx, dz)`, so
/// `(dx, dz)` points from the victim towards the push source.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Knockback {
    pub strength: f64,
    pub dx: f64,
    pub dz: f64,
}

/// Vanilla `LivingEntity.knockback`.
pub fn knockback_velocity(vel: [f64; 3], k: Knockback, on_ground: bool) -> [f64; 3] {
    if k.strength <= 0.0 {
        return vel;
    }
    let len = k.dx.hypot(k.dz);
    let (nx, nz) = if len < 1e-5 {
        (0.0, 0.0)
    } else {
        (k.dx / len * k.strength, k.dz / len * k.strength)
    };
    let y = if on_ground { (vel[1] / 2.0 + k.strength).min(0.4) } else { vel[1] };
    [vel[0] / 2.0 - nx, y, vel[2] / 2.0 - nz]
}

/// Applies every impulse in order starting from `vel`.
pub fn apply_knockbacks(mut vel: [f64; 3], list: &[Knockback], on_ground: bool) -> [f64; 3] {
    for k in list {
        vel = knockback_velocity(vel, *k, on_ground);
    }
    vel
}

/// Impulses for a hit by an attacker at `attacker_pos` facing `yaw` (degrees).
pub fn attack_knockbacks(
    attacker_pos: [f64; 3],
    victim_pos: [f64; 3],
    yaw: f32,
    sprint_bonus: bool,
) -> Vec<Knockback> {
    let mut list = vec![Knockback {
        strength: BASE_KNOCKBACK,
        dx: attacker_pos[0] - victim_pos[0],
        dz: attacker_pos[2] - victim_pos[2],
    }];
    if sprint_bonus {
        let yaw = f64::from(yaw).to_radians();
        list.push(Knockback { strength: 0.5, dx: yaw.sin(), dz: -yaw.cos() });
    }
    list
}

/// Adds the knockback enchantment's extra push (0.5 per level, along the
/// attacker's look direction like the sprint bonus).
pub fn add_enchant_knockback(list: &mut Vec<Knockback>, yaw: f32, level: f32) {
    if level > 0.0 {
        let yaw = f64::from(yaw).to_radians();
        list.push(Knockback { strength: 0.5 * f64::from(level), dx: yaw.sin(), dz: -yaw.cos() });
    }
}

// ---------------------------------------------------------------------------
// Damage sources, reach, packets
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DamageSource {
    Arrow,
    BadRespawnPoint,
    EnderPearl,
    PlayerAttack,
    MobAttack,
    Explosion,
    Generic,
    Thrown,
    InFire,
    OnFire,
    Lava,
    Campfire,
    Lightning,
}

impl DamageSource {
    pub fn type_id(self) -> i32 {
        match self {
            DamageSource::Arrow => DAMAGE_TYPE_ARROW,
            DamageSource::BadRespawnPoint => DAMAGE_TYPE_BAD_RESPAWN_POINT,
            DamageSource::EnderPearl => DAMAGE_TYPE_ENDER_PEARL,
            DamageSource::PlayerAttack => DAMAGE_TYPE_PLAYER_ATTACK,
            DamageSource::MobAttack => DAMAGE_TYPE_MOB_ATTACK,
            DamageSource::Explosion => DAMAGE_TYPE_EXPLOSION,
            DamageSource::Generic => DAMAGE_TYPE_GENERIC,
            DamageSource::Thrown => DAMAGE_TYPE_THROWN,
            DamageSource::InFire => DAMAGE_TYPE_IN_FIRE,
            DamageSource::OnFire => DAMAGE_TYPE_ON_FIRE,
            DamageSource::Lava => DAMAGE_TYPE_LAVA,
            DamageSource::Campfire => DAMAGE_TYPE_CAMPFIRE,
            DamageSource::Lightning => DAMAGE_TYPE_LIGHTNING_BOLT,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Attacker {
    pub id: i32,
    pub name: String,
    pub pos: [f64; 3],
}

/// Whether `target` (feet position, `2*half_width` x `height` box) is within reach of `eye`.
pub fn within_reach_box(
    eye: [f64; 3],
    target: [f64; 3],
    half_width: f64,
    height: f64,
    creative: bool,
) -> bool {
    let limit = if creative { CREATIVE_REACH } else { SURVIVAL_REACH };
    let nx = eye[0].clamp(target[0] - half_width, target[0] + half_width);
    let ny = eye[1].clamp(target[1], target[1] + height);
    let nz = eye[2].clamp(target[2] - half_width, target[2] + half_width);
    let d = (eye[0] - nx).powi(2) + (eye[1] - ny).powi(2) + (eye[2] - nz).powi(2);
    d <= limit * limit
}

/// Whether `target` (feet position, 0.6 x 1.8 box) is within reach of `eye`.
pub fn within_reach(eye: [f64; 3], target: [f64; 3], creative: bool) -> bool {
    within_reach_box(eye, target, 0.3, 1.8, creative)
}

/// Damage Event (`0x19`).
pub fn encode_damage_event(victim: i32, source: DamageSource, attacker: Option<i32>) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_varint(victim);
    writer.put_varint(source.type_id());
    let cause = attacker.map_or(0, |id| id + 1);
    writer.put_varint(cause);
    writer.put_varint(cause);
    writer.put_bool(false);
    writer.into_inner()
}

// ---------------------------------------------------------------------------
// Non-player entities
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EntityHit {
    pub applied: f32,
    pub died: bool,
}

/// Hurts a non-item entity with the invulnerability rules. `None` when the
/// entity does not exist, is an item, or the hit was absorbed.
pub fn hurt_entity(entities: &EntityManager, id: i32, amount: f32, now: u64) -> Option<EntityHit> {
    let snapshot = entities.get(id)?;
    if matches!(
        snapshot.kind,
        EntityKind::Item { .. }
            | EntityKind::FallingBlock { .. }
            | EntityKind::Projectile(_)
            | EntityKind::Fireball(_)
            | EntityKind::End(_)
            | EntityKind::Extra(_)
            | EntityKind::ExperienceOrb { .. }
    ) || entities.is_dying(id)
    {
        return None;
    }
    let applied = {
        let mut map = entities.hurt.lock().unwrap_or_else(|e| e.into_inner());
        map.retain(|_, v| !v.is_expired(now));
        map.entry(id).or_default().try_hurt(now, amount)?
    };
    let died = entities.damage(id, applied);
    if died {
        entities.hurt.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
    }
    Some(EntityHit { applied, died })
}

// ---------------------------------------------------------------------------
// Attack entry point
// ---------------------------------------------------------------------------

/// Per-connection attacker inputs for [`handle_attack`].
pub struct AttackerState<'a> {
    pub entity_id: i32,
    pub name: &'a str,
    pub state: &'a mut PlayerState,
    pub sprinting: &'a mut bool,
    pub fall_distance: f64,
    /// Tick of the last attack or item switch (cooldown start).
    pub last_attack_tick: &'a mut u64,
    /// Flat melee damage bonus (e.g. from Strength status effect).
    pub damage_bonus: f32,
}

/// Handles an Interact Entity "attack" from a player. Returns true when the
/// attack was accepted (reach, game mode, pvp), even if the victim absorbed it.
pub fn handle_attack(
    players: &PlayerRegistry,
    entities: &EntityManager,
    pvp: bool,
    attacker: AttackerState<'_>,
    target: i32,
    now: u64,
) -> bool {
    let AttackerState {
        entity_id,
        name,
        state,
        sprinting,
        fall_distance,
        last_attack_tick,
        damage_bonus,
    } = attacker;
    if state.health <= 0.0 || state.game_mode == 3 || target == entity_id {
        return false;
    }
    let eye = [state.x, state.y + EYE_HEIGHT, state.z];
    let creative = state.game_mode == 1;
    let origin = [state.x, state.y, state.z];
    let weapon = state.inventory.selected_slot();
    let item_id = weapon.item_id;
    let ticks = now.saturating_sub(*last_attack_tick);
    let cooldown = attack_strength(ticks, attack_stats(item_id).speed);
    let enchant_knockback = crate::enchant::knockback_bonus(&weapon);
    let outcome = attack_damage_with_bonus(
        item_id,
        damage_bonus,
        ticks,
        fall_distance > 0.0,
        state.on_ground,
        *sprinting,
    );

    if let Some(victim) = players.find_by_entity(target) {
        if !pvp
            || victim.dimension != state.dimension
            || !within_reach(eye, [victim.x, victim.y, victim.z], creative)
        {
            return false;
        }
        if !matches!(victim.game_mode, 1 | 3) {
            players.send_command(
                target,
                PlayerCommand::Damage {
                    amount: outcome.damage + crate::enchant::melee_bonus(&weapon, crate::enchant::MobTag::None) * cooldown,
                    source: DamageSource::PlayerAttack,
                    attacker: Some(Attacker { id: entity_id, name: name.to_string(), pos: origin }),
                    knockback: {
                        let mut list = attack_knockbacks(
                            origin,
                            [victim.x, victim.y, victim.z],
                            state.yaw,
                            outcome.sprint_knockback,
                        );
                        add_enchant_knockback(&mut list, state.yaw, enchant_knockback);
                        list
                    },
                },
            );
            let fire_aspect = weapon.enchant_level(crate::enchant::ids::FIRE_ASPECT);
            if fire_aspect > 0 {
                players.send_command(
                    target,
                    PlayerCommand::Ignite { ticks: crate::fire::fire_aspect_ticks(fire_aspect) },
                );
            }
            if outcome.critical {
                players.broadcast_near(
                    state.dimension,
                    victim.x,
                    victim.z,
                    Packet::new(
                        play::SERVER_ANIMATION_ID,
                        play::encode_entity_animation(target, ANIMATION_CRITICAL_HIT),
                    ),
                    None,
                );
            }
        }
    } else if entities.get(target).is_some_and(|e| {
        matches!(&e.kind, EntityKind::Fireball(f) if f.large) && e.dimension == state.dimension
    }) {
        // Hitting a ghast fireball sends it back along the player's look direction.
        let look = crate::projectiles::look_direction(state.yaw, state.pitch);
        if !entities.deflect_fireball(target, entity_id, name, look, eye) {
            return false;
        }
    } else if let Some(result) = entities.attack_end_entity(
        eye,
        creative,
        target,
        outcome.damage + crate::enchant::melee_bonus(&weapon, crate::enchant::MobTag::None) * cooldown,
        Attacker { id: entity_id, name: name.to_string(), pos: origin },
    ) {
        // Ender dragon parts and end crystals.
        if !result.accepted {
            return false;
        }
    } else if let Some(accepted) = entities.attack_extra(
        target,
        state.dimension,
        eye,
        creative,
        outcome.damage + crate::enchant::melee_bonus(&weapon, crate::enchant::MobTag::None) * cooldown,
        entity_id,
        now,
    ) {
        // Boats, minecarts, item frames, paintings, armor stands.
        if !accepted {
            return false;
        }
    } else if let Some(entity) = entities.get(target) {
        if entity.dimension != state.dimension
            || matches!(
                entity.kind,
                EntityKind::Item { .. }
                    | EntityKind::FallingBlock { .. }
                    | EntityKind::Projectile(_)
                    | EntityKind::Fireball(_)
                    | EntityKind::ExperienceOrb { .. }
            )
            || entities.is_dying(target)
            || !within_reach_box(
                eye,
                entity.pos,
                entity.kind.half_width(),
                entity.kind.height(),
                creative,
            )
        {
            return false;
        }
        let viewers = entities.viewers_of(target);
        let tag = match &entity.kind {
            EntityKind::Mob(mob) => crate::enchant::mob_tag(mob.kind),
            _ => crate::enchant::MobTag::None,
        };
        let damage = outcome.damage + crate::enchant::melee_bonus(&weapon, tag) * cooldown;
        crate::enchant::note_looting(target, crate::enchant::looting_level(&weapon));
        entities.provoke(target, entity_id);
        if let Some(hit) = hurt_entity(entities, target, damage, now) {
            let fire_aspect = weapon.enchant_level(crate::enchant::ids::FIRE_ASPECT);
            if fire_aspect > 0 && !hit.died {
                entities.ignite_mob(target, crate::fire::fire_aspect_ticks(fire_aspect));
            }
            let damage_event = encode_damage_event(target, DamageSource::PlayerAttack, Some(entity_id));
            let status = play::encode_entity_status(target, ENTITY_STATUS_DEATH);
            let crit = play::encode_entity_animation(target, ANIMATION_CRITICAL_HIT);
            for viewer in viewers {
                players.send_to_entity(viewer, Packet::new(SERVER_DAMAGE_EVENT_ID, damage_event.clone()));
                if outcome.critical {
                    players.send_to_entity(viewer, Packet::new(play::SERVER_ANIMATION_ID, crit.clone()));
                }
                if hit.died {
                    players.send_to_entity(viewer, Packet::new(play::SERVER_ENTITY_STATUS_ID, status.clone()));
                }
            }
            if !hit.died {
                let mut list = attack_knockbacks(origin, entity.pos, state.yaw, outcome.sprint_knockback);
                add_enchant_knockback(&mut list, state.yaw, enchant_knockback);
                entities.set_velocity(target, apply_knockbacks(entity.vel, &list, entity.on_ground));
            }
        }
    } else {
        return false;
    }

    if !creative {
        let wear = crate::enchant::attack_wear(item_id);
        if wear > 0 && !weapon.is_empty() {
            let index = state.inventory.selected_index();
            if crate::enchant::damage_item(&mut state.inventory.slots[index], wear, &mut rand::thread_rng()) {
                crate::sounds::play_at_in(
                    players,
                    state.dimension,
                    "minecraft:entity.item.break",
                    crate::sounds::SoundCategory::Players,
                    origin,
                    0.8,
                    0.8 + rand::random::<f32>() * 0.4,
                    None,
                );
            }
        }
    }
    *last_attack_tick = now;
    survival::add_exhaustion(state, ATTACK_EXHAUSTION);
    if outcome.sprint_knockback {
        *sprinting = false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inventory::ItemStack;

    #[test]
    fn decodes_interact_entity() {
        let mut w = PacketWriter::new();
        w.put_varint(7);
        w.put_varint(1);
        w.put_bool(true);
        let packet = UseEntity::decode(&w.into_inner()).unwrap();
        assert_eq!(packet, UseEntity { target: 7, kind: InteractKind::Attack, sneaking: true });

        let mut w = PacketWriter::new();
        w.put_varint(300);
        w.put_varint(2);
        w.put_f32(0.5);
        w.put_f32(1.0);
        w.put_f32(-0.5);
        w.put_varint(1);
        w.put_bool(false);
        let packet = UseEntity::decode(&w.into_inner()).unwrap();
        assert_eq!(packet.target, 300);
        assert_eq!(packet.kind, InteractKind::InteractAt { x: 0.5, y: 1.0, z: -0.5, hand: 1 });

        let mut w = PacketWriter::new();
        w.put_varint(1);
        w.put_varint(0);
        w.put_varint(0);
        w.put_bool(false);
        assert_eq!(UseEntity::decode(&w.into_inner()).unwrap().kind, InteractKind::Interact { hand: 0 });

        let mut w = PacketWriter::new();
        w.put_varint(1);
        w.put_varint(5);
        w.put_bool(false);
        assert!(UseEntity::decode(&w.into_inner()).is_err());
    }

    #[test]
    fn vanilla_damage_table() {
        let d = |id| attack_stats(id).damage;
        assert_eq!(d(0), 1.0);
        assert_eq!(d(911), 4.0); // wooden sword
        assert_eq!(d(926), 4.0); // golden sword
        assert_eq!(d(921), 5.0);
        assert_eq!(d(931), 6.0);
        assert_eq!(d(936), 7.0);
        assert_eq!(d(941), 8.0);
        assert_eq!(d(914), 7.0); // wooden axe
        assert_eq!(d(929), 7.0); // golden axe
        assert_eq!(d(924), 9.0);
        assert_eq!(d(934), 9.0);
        assert_eq!(d(939), 9.0);
        assert_eq!(d(944), 10.0);
        assert_eq!(d(913), 2.0); // wooden pickaxe
        assert_eq!(d(938), 5.0);
        assert_eq!(d(912), 2.5);
        assert_eq!(d(940), 1.0); // hoe
        assert_eq!(attack_stats(931).speed, 1.6);
        assert_eq!(attack_stats(934).speed, 0.9);
    }

    #[test]
    fn cooldown_scales_damage() {
        // Fist: 5 ticks to recharge.
        let fresh = attack_damage(0, 0, false, true, false).damage;
        assert!((fresh - cooldown_scale(0.5 / 5.0)).abs() < 1e-6);
        assert!(fresh < 0.3);
        assert_eq!(attack_damage(0, 100, false, true, false).damage, 1.0);
        // Sword needs 12.5 ticks.
        let half = attack_damage(931, 6, false, true, false).damage;
        assert!(half > 1.2 && half < 6.0);
        assert_eq!(attack_damage(931, 13, false, true, false).damage, 6.0);
        assert!((cooldown_scale(0.0) - 0.2).abs() < 1e-6 && (cooldown_scale(1.0) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn critical_and_sprint_rules() {
        let crit = attack_damage(931, 100, true, false, false);
        assert!(crit.critical);
        assert_eq!(crit.damage, 9.0);
        assert!(!attack_damage(931, 100, true, true, false).critical);
        assert!(!attack_damage(931, 100, true, false, true).critical);
        assert!(!attack_damage(931, 1, true, false, false).critical);
        assert!(attack_damage(931, 100, false, true, true).sprint_knockback);
        assert!(!attack_damage(931, 1, false, true, true).sprint_knockback);
    }

    #[test]
    fn armor_formula() {
        // Full diamond (20 armor, 8 toughness), damage 10: effective 17.5 -> 3.0.
        assert!((reduce_damage(10.0, 20.0, 8.0) - 3.0).abs() < 1e-5);
        // Armor 10, damage 5: effective 7.5 -> 3.5.
        assert!((reduce_damage(5.0, 10.0, 0.0) - 3.5).abs() < 1e-5);
        // Huge damage: effective floor is armor / 5.
        assert!((reduce_damage(100.0, 10.0, 0.0) - 100.0 * (1.0 - 2.0 / 25.0)).abs() < 1e-3);
        assert_eq!(reduce_damage(4.0, 0.0, 0.0), 4.0);
        let mut inv = Inventory::default();
        for (i, id) in [970, 971, 972, 973].into_iter().enumerate() {
            inv.slots[inventory::ARMOR.start + i] = ItemStack::new(id, 1);
        }
        assert_eq!(worn_armor(&inv), (20.0, 8.0));
        inv.slots[inventory::ARMOR.start] = ItemStack::new(978, 1);
        assert_eq!(worn_armor(&inv), (20.0, 9.0));
    }

    #[test]
    fn invulnerability_window() {
        let mut inv = Invulnerability::default();
        assert_eq!(inv.try_hurt(100, 4.0), Some(4.0));
        assert_eq!(inv.try_hurt(103, 3.0), None);
        assert_eq!(inv.try_hurt(104, 4.0), None);
        assert_eq!(inv.try_hurt(105, 6.0), Some(2.0));
        assert_eq!(inv.try_hurt(106, 6.0), None);
        // 10 ticks after the first hit the window is over.
        assert_eq!(inv.try_hurt(110, 3.0), Some(3.0));
        assert!(inv.is_expired(120));
    }

    #[test]
    fn knockback_vector() {
        // Attacker at +x of the victim pushes it towards -x with 0.4 and a hop.
        let list = attack_knockbacks([1.0, 64.0, 0.0], [0.0, 64.0, 0.0], 0.0, false);
        let v = apply_knockbacks([0.0; 3], &list, true);
        assert!((v[0] + 0.4).abs() < 1e-9 && v[2].abs() < 1e-9);
        assert!((v[1] - 0.4).abs() < 1e-9);
        // Airborne: y unchanged.
        let v = apply_knockbacks([0.0, -0.3, 0.0], &list, false);
        assert_eq!(v[1], -0.3);
        // Sprint bonus along the attacker's facing (yaw 0 faces +z).
        let list = attack_knockbacks([0.0, 64.0, -1.0], [0.0, 64.0, 0.0], 0.0, true);
        assert_eq!(list.len(), 2);
        let v = apply_knockbacks([0.0; 3], &list, true);
        assert!(v[2] > 0.0);
        let still = Knockback { strength: 0.0, dx: 1.0, dz: 0.0 };
        assert_eq!(knockback_velocity([1.0, 0.0, 1.0], still, true), [1.0, 0.0, 1.0]);
    }

    #[test]
    fn reach_check() {
        let eye = [0.0, 1.62, 0.0];
        assert!(within_reach(eye, [0.0, 0.0, 3.0], false));
        assert!(!within_reach(eye, [0.0, 0.0, 6.0], false));
        assert!(within_reach(eye, [0.0, 0.0, 5.5], true));
        assert!(!within_reach(eye, [0.0, 0.0, 7.0], true));
    }

    #[test]
    fn damage_event_layout() {
        assert_eq!(
            encode_damage_event(5, DamageSource::PlayerAttack, Some(9)),
            vec![5, 34, 10, 10, 0]
        );
        assert_eq!(encode_damage_event(5, DamageSource::Generic, None), vec![5, 18, 0, 0, 0]);
    }

    #[test]
    fn damage_type_ids_match_registry() {
        let (_, entries) = mc_protocol::registries::SYNCED_REGISTRIES
            .iter()
            .find(|(name, _)| *name == "minecraft:damage_type")
            .unwrap();
        assert_eq!(entries[DAMAGE_TYPE_ARROW as usize], "minecraft:arrow");
        assert_eq!(entries[DAMAGE_TYPE_ENDER_PEARL as usize], "minecraft:ender_pearl");
        assert_eq!(entries[DAMAGE_TYPE_PLAYER_ATTACK as usize], "minecraft:player_attack");
        assert_eq!(entries[DAMAGE_TYPE_MOB_ATTACK as usize], "minecraft:mob_attack");
        assert_eq!(entries[DAMAGE_TYPE_EXPLOSION as usize], "minecraft:explosion");
        assert_eq!(entries[DAMAGE_TYPE_GENERIC as usize], "minecraft:generic");
        assert_eq!(entries[DAMAGE_TYPE_THROWN as usize], "minecraft:thrown");
    }
}
