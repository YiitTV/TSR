//! Projectiles: arrows (player bows & skeletons), snowballs, eggs, and ender pearls.
//!
//! Entity type ids, item ids, and hitboxes are verified against PrismarineJS
//! minecraft-data `pc/1.21.11` (`entities.json`, `items.json`, `protocol.json`,
//! protocol 774).
//!
//! * Spawn Entity (`0x01`): `objectData` = shooter entity id (0 if none),
//!   velocity encoded in `lpVec3` and followed by Set Entity Velocity (`0x63`).
//! * Stuck arrows send Sync Entity Position (`0x23`) + zero Set Entity Velocity
//!   (`0x63`) when lodging in a block and can be picked up via Take Item Entity
//!   (`0x7a`) unless fired in creative or by a mob.

use rand::Rng;

use crate::{
    combat::{Attacker, DamageSource, Knockback},
    inventory::{self, Inventory},
};

// ---------------------------------------------------------------------------
// Constants (verified against 1.21.11 entities.json & items.json)
// ---------------------------------------------------------------------------

pub const ENTITY_TYPE_ARROW: i32 = 6;
pub const ENTITY_TYPE_EGG: i32 = 39;
pub const ENTITY_TYPE_ENDER_PEARL: i32 = 44;
pub const ENTITY_TYPE_SNOWBALL: i32 = 120;
pub const ENTITY_TYPE_SPLASH_POTION: i32 = 105;
pub const ENTITY_TYPE_LINGERING_POTION: i32 = 106;
/// Thrown potions fall faster than other thrown items (vanilla 0.05).
pub const POTION_GRAVITY: f64 = 0.05;
/// Thrown potion launch speed and upward pitch offset (vanilla 0.5, -20 degrees).
pub const POTION_THROW_SPEED: f64 = 0.5;
pub const POTION_THROW_PITCH_OFFSET: f32 = -20.0;

pub const ITEM_BOW: u32 = 894;
pub const ITEM_ARROW: u32 = 895;
pub const ITEM_SNOWBALL: u32 = 1016;
pub const ITEM_EGG: u32 = 1031;
pub const ITEM_BLUE_EGG: u32 = 1032;
pub const ITEM_BROWN_EGG: u32 = 1033;
pub const ITEM_ENDER_PEARL: u32 = 1115;

pub const ARROW_GRAVITY: f64 = 0.05;
pub const THROWN_GRAVITY: f64 = 0.03;
pub const PROJECTILE_DRAG: f64 = 0.99;

/// Launch speed multiplier for a full-charge bow (`power * 3.0`).
pub const BOW_MAX_SPEED: f64 = 3.0;
/// Minimum bow power to release an arrow (vanilla `f < 0.1` cancels).
pub const BOW_MIN_POWER: f32 = 0.1;
/// Launch speed of snowballs, eggs, and ender pearls (vanilla `1.5`).
pub const THROWN_SPEED: f64 = 1.5;
/// Base damage multiplier of a standard arrow (`ceil(speed * 2.0)`).
pub const ARROW_BASE_DAMAGE: f64 = 2.0;
/// Ender pearl self-damage on teleport (vanilla 5.0 = 2.5 hearts).
pub const ENDER_PEARL_DAMAGE: f32 = 5.0;
/// Default projectile knockback strength.
pub const PROJECTILE_KNOCKBACK: f64 = 0.4;
/// Ticks after launch during which a projectile ignores its own shooter.
pub const SHOOTER_IMMUNITY_TICKS: u32 = 5;
/// Ticks a stuck arrow remains before despawning (vanilla 60 s = 1200 ticks).
pub const ARROW_GROUND_DESPAWN_TICKS: u32 = 1200;
/// Max lifetime ticks for any flying projectile.
pub const PROJECTILE_MAX_AIR_TICKS: u32 = 1200;
/// Hitbox inflation margin for projectile-entity collision (vanilla 0.3).
pub const ENTITY_HIT_MARGIN: f64 = 0.3;

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProjectileKind {
    Arrow,
    Snowball,
    Egg,
    EnderPearl,
    SplashPotion,
    /// Behaves like a splash potion (no lingering cloud entity).
    LingeringPotion,
}

impl ProjectileKind {
    pub fn type_id(self) -> i32 {
        match self {
            Self::Arrow => ENTITY_TYPE_ARROW,
            Self::Snowball => ENTITY_TYPE_SNOWBALL,
            Self::Egg => ENTITY_TYPE_EGG,
            Self::EnderPearl => ENTITY_TYPE_ENDER_PEARL,
            Self::SplashPotion => ENTITY_TYPE_SPLASH_POTION,
            Self::LingeringPotion => ENTITY_TYPE_LINGERING_POTION,
        }
    }

    pub fn gravity(self) -> f64 {
        match self {
            Self::Arrow => ARROW_GRAVITY,
            Self::Snowball | Self::Egg | Self::EnderPearl => THROWN_GRAVITY,
            Self::SplashPotion | Self::LingeringPotion => POTION_GRAVITY,
        }
    }

    pub fn half_width(self) -> f64 {
        match self {
            Self::Arrow => 0.25,
            Self::Snowball | Self::Egg | Self::EnderPearl | Self::SplashPotion | Self::LingeringPotion => 0.125,
        }
    }

    pub fn height(self) -> f64 {
        match self {
            Self::Arrow => 0.5,
            Self::Snowball | Self::Egg | Self::EnderPearl | Self::SplashPotion | Self::LingeringPotion => 0.25,
        }
    }

    /// Maps a throwable item id to its projectile kind.
    pub fn from_thrown_item(item_id: u32) -> Option<Self> {
        match item_id {
            ITEM_SNOWBALL => Some(Self::Snowball),
            ITEM_EGG | ITEM_BLUE_EGG | ITEM_BROWN_EGG => Some(Self::Egg),
            ITEM_ENDER_PEARL => Some(Self::EnderPearl),
            crate::brewing::SPLASH_POTION => Some(Self::SplashPotion),
            crate::brewing::LINGERING_POTION => Some(Self::LingeringPotion),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProjectileState {
    pub kind: ProjectileKind,
    /// Entity id of the shooter (also sent as Spawn Entity `objectData`).
    pub shooter_id: i32,
    pub shooter_name: String,
    pub shooter_is_player: bool,
    pub age: u32,
    /// Arrow-only: lodged inside a block.
    pub in_ground: bool,
    pub stuck_block: Option<(i32, i32, i32)>,
    pub in_ground_ticks: u32,
    /// Arrow-only: full charge critical arrow.
    pub critical: bool,
    /// Arrow-only: can be picked up by players once stuck in a block.
    pub pickup_allowed: bool,
    /// Arrow-only: vanilla base damage multiplier (2.0 for standard arrows).
    pub base_damage: f64,
    /// Arrow-only: punch enchantment level of the bow that shot it.
    pub punch: u8,
    /// Arrow-only: shot from a bow with Flame (sets targets on fire).
    pub flame: bool,
    /// Potions only: potion registry id carried by the thrown potion.
    pub potion: u8,
}

impl ProjectileState {
    pub fn arrow(
        shooter_id: i32,
        shooter_name: String,
        shooter_is_player: bool,
        critical: bool,
        pickup_allowed: bool,
        base_damage: f64,
    ) -> Self {
        Self {
            kind: ProjectileKind::Arrow,
            shooter_id,
            shooter_name,
            shooter_is_player,
            age: 0,
            in_ground: false,
            stuck_block: None,
            in_ground_ticks: 0,
            critical,
            pickup_allowed,
            base_damage,
            punch: 0,
            flame: false,
            potion: 0,
        }
    }

    pub fn thrown(
        kind: ProjectileKind,
        shooter_id: i32,
        shooter_name: String,
        shooter_is_player: bool,
    ) -> Self {
        Self {
            kind,
            shooter_id,
            shooter_name,
            shooter_is_player,
            age: 0,
            in_ground: false,
            stuck_block: None,
            in_ground_ticks: 0,
            critical: false,
            pickup_allowed: false,
            base_damage: 0.0,
            punch: 0,
            flame: false,
            potion: 0,
        }
    }
}

// ---------------------------------------------------------------------------
// Bow & arrow formulas
// ---------------------------------------------------------------------------

/// Vanilla bow power curve (`BowItem.getPowerForTime`).
/// Reaches 1.0 at 20 charge ticks (1 second).
pub fn bow_power(charge_ticks: u32) -> f32 {
    let f = charge_ticks as f32 / 20.0;
    let f = (f * f + f * 2.0) / 3.0;
    f.min(1.0)
}

/// Vanilla-like arrow base damage: `ceil(speed * base_damage)`.
pub fn arrow_base_damage(speed: f64, base_damage: f64) -> f32 {
    (speed * base_damage).clamp(0.0, 2.14e9).ceil() as f32
}

/// Arrow damage with vanilla critical bonus (`0..=(base/2 + 1)`) at full charge.
pub fn arrow_damage(speed: f64, base_damage: f64, critical: bool, rng: &mut impl Rng) -> f32 {
    let mut dmg = arrow_base_damage(speed, base_damage) as i32;
    if critical && dmg > 0 {
        let bonus = rng.gen_range(0..=(dmg / 2 + 1));
        dmg = dmg.saturating_add(bonus);
    }
    dmg as f32
}

/// Unit look vector from Minecraft `(yaw, pitch)` in degrees.
/// Yaw 0 faces +Z, yaw -90 faces +X; positive pitch looks down.
pub fn look_direction(yaw: f32, pitch: f32) -> [f64; 3] {
    let yr = f64::from(yaw).to_radians();
    let pr = f64::from(pitch).to_radians();
    [-yr.sin() * pr.cos(), -pr.sin(), yr.cos() * pr.cos()]
}

/// Vanilla projectile `(yaw, pitch)` in degrees from velocity vector.
/// Note that Minecraft projectile renderers use `atan2(vx, vz)` and `atan2(vy, horiz)`.
pub fn projectile_rotation(vel: [f64; 3]) -> (f32, f32) {
    let horiz = vel[0].hypot(vel[2]);
    if horiz < 1e-7 && vel[1].abs() < 1e-7 {
        return (0.0, 0.0);
    }
    let yaw = vel[0].atan2(vel[2]).to_degrees() as f32;
    let pitch = vel[1].atan2(horiz).to_degrees() as f32;
    (yaw, pitch)
}

/// Eye-level spawn origin for a player-fired projectile.
pub fn player_launch_origin(x: f64, y: f64, z: f64) -> [f64; 3] {
    [x, y + 1.62 - 0.1, z]
}

/// Initial velocity for a bow shot along `(yaw, pitch)` at `power`.
pub fn bow_launch_velocity(yaw: f32, pitch: f32, power: f32) -> [f64; 3] {
    let dir = look_direction(yaw, pitch);
    let speed = f64::from(power) * BOW_MAX_SPEED;
    [dir[0] * speed, dir[1] * speed, dir[2] * speed]
}

/// Initial velocity for a thrown item (snowball, egg, ender pearl).
/// Launch velocity of a thrown potion (slower, aimed 20 degrees upwards).
pub fn potion_launch_velocity(yaw: f32, pitch: f32) -> [f64; 3] {
    let dir = look_direction(yaw, pitch + POTION_THROW_PITCH_OFFSET);
    [dir[0] * POTION_THROW_SPEED, dir[1] * POTION_THROW_SPEED, dir[2] * POTION_THROW_SPEED]
}

pub fn thrown_launch_velocity(yaw: f32, pitch: f32) -> [f64; 3] {
    let dir = look_direction(yaw, pitch);
    [dir[0] * THROWN_SPEED, dir[1] * THROWN_SPEED, dir[2] * THROWN_SPEED]
}

/// Finds the first arrow slot in the player's inventory (offhand, hotbar, main).
pub fn find_arrow_slot(inventory: &Inventory) -> Option<usize> {
    let offhand = inventory.slots[inventory::OFFHAND];
    if !offhand.is_empty() && (offhand.item_id == ITEM_ARROW || offhand.item_id == crate::brewing::TIPPED_ARROW) {
        return Some(inventory::OFFHAND);
    }
    for slot in inventory::HOTBAR.chain(inventory::MAIN) {
        let stack = inventory.slots[slot];
        if !stack.is_empty() && (stack.item_id == ITEM_ARROW || stack.item_id == crate::brewing::TIPPED_ARROW) {
            return Some(slot);
        }
    }
    None
}

/// Consumes one arrow in survival/adventure. Returns `Some(changed_slot)` on
/// survival consumption, or `None` in creative (no slot modified). Returns `Err`
/// when a non-creative player has no arrows.
pub fn consume_arrow(inventory: &mut Inventory, creative: bool) -> Result<Option<usize>, ()> {
    if creative {
        return Ok(None);
    }
    let Some(slot) = find_arrow_slot(inventory) else {
        return Err(());
    };
    inventory.slots[slot].shrink(1);
    Ok(Some(slot))
}

/// Consumes one held throwable item in survival/adventure. Returns the
/// projectile kind and optional changed slot to sync.
pub fn consume_thrown_item(
    inventory: &mut Inventory,
    creative: bool,
) -> Option<(ProjectileKind, Option<usize>)> {
    let slot = inventory.selected_index();
    let held = inventory.slots[slot];
    if held.is_empty() {
        return None;
    }
    let kind = ProjectileKind::from_thrown_item(held.item_id)?;
    let changed = if creative {
        None
    } else {
        inventory.slots[slot].shrink(1);
        Some(slot)
    };
    Some((kind, changed))
}

// ---------------------------------------------------------------------------
// Segment collision (blocks & entities)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BlockHit {
    pub block: (i32, i32, i32),
    pub pos: [f64; 3],
    pub normal: [i32; 3],
    pub t: f64,
}

/// Exact 3D voxel DDA traversal from `start` to `end`.
/// Returns the first solid block intersected along `[0.0, 1.0]`.
pub fn raycast_blocks(
    start: [f64; 3],
    end: [f64; 3],
    solid: &dyn Fn(i32, i32, i32) -> bool,
) -> Option<BlockHit> {
    let d = [end[0] - start[0], end[1] - start[1], end[2] - start[2]];
    let mut cell = [
        start[0].floor() as i32,
        start[1].floor() as i32,
        start[2].floor() as i32,
    ];
    if solid(cell[0], cell[1], cell[2]) {
        return Some(BlockHit {
            block: (cell[0], cell[1], cell[2]),
            pos: start,
            normal: [0, 0, 0],
            t: 0.0,
        });
    }

    let mut step = [0_i32; 3];
    let mut t_max = [f64::INFINITY; 3];
    let mut t_delta = [f64::INFINITY; 3];
    for i in 0..3 {
        if d[i] > 1e-12 {
            step[i] = 1;
            t_max[i] = (f64::from(cell[i] + 1) - start[i]) / d[i];
            t_delta[i] = 1.0 / d[i];
        } else if d[i] < -1e-12 {
            step[i] = -1;
            t_max[i] = (f64::from(cell[i]) - start[i]) / d[i];
            t_delta[i] = -1.0 / d[i];
        }
    }

    for _ in 0..256 {
        let axis = if t_max[0] <= t_max[1] && t_max[0] <= t_max[2] {
            0
        } else if t_max[1] <= t_max[2] {
            1
        } else {
            2
        };
        let t = t_max[axis];
        if !t.is_finite() || t > 1.0 {
            return None;
        }
        cell[axis] += step[axis];
        t_max[axis] += t_delta[axis];
        if solid(cell[0], cell[1], cell[2]) {
            let mut normal = [0; 3];
            normal[axis] = -step[axis];
            let pos = [
                start[0] + d[0] * t,
                start[1] + d[1] * t,
                start[2] + d[2] * t,
            ];
            return Some(BlockHit {
                block: (cell[0], cell[1], cell[2]),
                pos,
                normal,
                t,
            });
        }
    }
    None
}

/// Simple line-of-sight check between two points (true when no solid block lies
/// along the segment).
pub fn has_line_of_sight(
    from: [f64; 3],
    to: [f64; 3],
    solid: &dyn Fn(i32, i32, i32) -> bool,
) -> bool {
    raycast_blocks(from, to, solid).is_none()
}

/// Ray-AABB slab intersection on `t in [0.0, max_t]`.
pub fn raycast_aabb(
    start: [f64; 3],
    end: [f64; 3],
    min: [f64; 3],
    max: [f64; 3],
    max_t: f64,
) -> Option<f64> {
    let mut tmin = 0.0_f64;
    let mut tmax = max_t;
    for i in 0..3 {
        let d = end[i] - start[i];
        if d.abs() < 1e-12 {
            if start[i] < min[i] || start[i] > max[i] {
                return None;
            }
        } else {
            let inv = 1.0 / d;
            let mut t1 = (min[i] - start[i]) * inv;
            let mut t2 = (max[i] - start[i]) * inv;
            if t1 > t2 {
                std::mem::swap(&mut t1, &mut t2);
            }
            tmin = tmin.max(t1);
            tmax = tmax.min(t2);
            if tmin > tmax {
                return None;
            }
        }
    }
    Some(tmin)
}

/// Computes a safe position on the open side of a block hit for teleporting a
/// player or spawning a mob of size `(2 * half_width, height)`.
pub fn safe_hit_pos(hit: &BlockHit, half_width: f64, height: f64) -> [f64; 3] {
    let mut p = hit.pos;
    if hit.normal[0] != 0 {
        p[0] += f64::from(hit.normal[0]) * half_width;
    }
    if hit.normal[2] != 0 {
        p[2] += f64::from(hit.normal[2]) * half_width;
    }
    if hit.normal[1] < 0 {
        p[1] -= height;
    }
    p
}

// ---------------------------------------------------------------------------
// Per-tick stepping
// ---------------------------------------------------------------------------

/// Lightweight hitbox snapshot for entity/player collision checks.
#[derive(Clone, Copy, Debug)]
pub struct TargetBox {
    pub id: i32,
    pub is_player: bool,
    pub pos: [f64; 3],
    pub half_width: f64,
    pub height: f64,
}

/// Side effect produced when a projectile hits a target or block, executed
/// outside the `EntityManager` lock.
#[derive(Clone, Debug, PartialEq)]
pub enum ProjectileEffect {
    HitPlayer {
        target_id: i32,
        amount: f32,
        source: DamageSource,
        attacker: Option<Attacker>,
        knockback: Vec<Knockback>,
        critical: bool,
    },
    HitMob {
        target_id: i32,
        amount: f32,
        source: DamageSource,
        shooter_id: Option<i32>,
        knockback: Vec<Knockback>,
        critical: bool,
    },
    /// Sets a hit target on fire (flame arrows).
    Ignite {
        target_id: i32,
        is_player: bool,
        ticks: i32,
    },
    EnderPearlTeleport {
        thrower_id: i32,
        pos: [f64; 3],
    },
    SpawnChicken {
        pos: [f64; 3],
    },
    /// A tipped arrow hit a living target: apply its potion (1/8 duration).
    ArrowPotion {
        target_id: i32,
        is_player: bool,
        potion: u8,
    },
    /// A thrown splash/lingering potion broke at `pos`.
    PotionShatter {
        pos: [f64; 3],
        potion: u8,
        lingering: bool,
        direct_hit: Option<i32>,
    },
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProjectileStepOutcome {
    pub remove: bool,
    /// True on the tick an arrow lodges into a block (triggers position+zero-vel sync).
    pub just_stuck: bool,
    pub effects: Vec<ProjectileEffect>,
}

/// Advances one projectile entity by a single 50 ms server tick.
#[allow(clippy::too_many_arguments)]
pub fn step_projectile(
    proj: &mut ProjectileState,
    pos: &mut [f64; 3],
    vel: &mut [f64; 3],
    yaw: &mut f32,
    pitch: &mut f32,
    on_ground: &mut bool,
    targets: &[TargetBox],
    solid: &dyn Fn(i32, i32, i32) -> bool,
    rng: &mut impl Rng,
) -> ProjectileStepOutcome {
    let mut outcome = ProjectileStepOutcome::default();
    proj.age = proj.age.saturating_add(1);

    if pos[1] < -128.0 {
        outcome.remove = true;
        return outcome;
    }

    // Arrow already stuck in a block.
    if proj.in_ground {
        if let Some((bx, by, bz)) = proj.stuck_block {
            if !solid(bx, by, bz) {
                // Supporting block was broken; unstick and fall.
                proj.in_ground = false;
                proj.stuck_block = None;
                proj.in_ground_ticks = 0;
                *on_ground = false;
                vel[1] = -ARROW_GRAVITY;
            } else {
                proj.in_ground_ticks = proj.in_ground_ticks.saturating_add(1);
                if proj.in_ground_ticks >= ARROW_GROUND_DESPAWN_TICKS {
                    outcome.remove = true;
                }
                return outcome;
            }
        }
    }

    if proj.age >= PROJECTILE_MAX_AIR_TICKS {
        outcome.remove = true;
        return outcome;
    }

    let start = *pos;
    let next = [start[0] + vel[0], start[1] + vel[1], start[2] + vel[2]];

    // 1. Segment collision against solid blocks.
    let block_hit = raycast_blocks(start, next, solid);
    let max_t = block_hit.map_or(1.0, |h| h.t);

    // 2. Segment collision against living entities and players up to `max_t`.
    let mut entity_hit: Option<(f64, TargetBox)> = None;
    for target in targets {
        if target.id == proj.shooter_id && proj.age < SHOOTER_IMMUNITY_TICKS {
            continue;
        }
        let min = [
            target.pos[0] - target.half_width - ENTITY_HIT_MARGIN,
            target.pos[1] - ENTITY_HIT_MARGIN,
            target.pos[2] - target.half_width - ENTITY_HIT_MARGIN,
        ];
        let max = [
            target.pos[0] + target.half_width + ENTITY_HIT_MARGIN,
            target.pos[1] + target.height + ENTITY_HIT_MARGIN,
            target.pos[2] + target.half_width + ENTITY_HIT_MARGIN,
        ];
        if let Some(t) = raycast_aabb(start, next, min, max, max_t) {
            if entity_hit.is_none_or(|(best_t, _)| t < best_t) {
                entity_hit = Some((t, *target));
            }
        }
    }

    // 3. Resolve closest impact.
    if let Some((t, target)) = entity_hit {
        let hit_pos = [
            start[0] + vel[0] * t,
            start[1] + vel[1] * t,
            start[2] + vel[2] * t,
        ];
        *pos = hit_pos;
        outcome.remove = true;

        let speed = (vel[0] * vel[0] + vel[1] * vel[1] + vel[2] * vel[2]).sqrt();
        let (amount, source, critical) = match proj.kind {
            ProjectileKind::Arrow => (
                arrow_damage(speed, proj.base_damage, proj.critical, rng),
                DamageSource::Arrow,
                proj.critical,
            ),
            ProjectileKind::Snowball
            | ProjectileKind::Egg
            | ProjectileKind::EnderPearl
            | ProjectileKind::SplashPotion
            | ProjectileKind::LingeringPotion => (0.0, DamageSource::Thrown, false),
        };
        if matches!(proj.kind, ProjectileKind::SplashPotion | ProjectileKind::LingeringPotion) {
            outcome.effects.push(ProjectileEffect::PotionShatter {
                pos: hit_pos,
                potion: proj.potion,
                lingering: proj.kind == ProjectileKind::LingeringPotion,
                direct_hit: Some(target.id),
            });
            return outcome;
        }
        let knockback = vec![Knockback {
            strength: PROJECTILE_KNOCKBACK + 0.6 * f64::from(proj.punch),
            dx: -vel[0],
            dz: -vel[2],
        }];
        let attacker = (proj.shooter_id > 0).then(|| Attacker {
            id: proj.shooter_id,
            name: proj.shooter_name.clone(),
            pos: hit_pos,
        });

        if target.is_player {
            outcome.effects.push(ProjectileEffect::HitPlayer {
                target_id: target.id,
                amount,
                source,
                attacker,
                knockback,
                critical,
            });
        } else {
            outcome.effects.push(ProjectileEffect::HitMob {
                target_id: target.id,
                amount,
                source,
                shooter_id: (proj.shooter_id > 0).then_some(proj.shooter_id),
                knockback,
                critical,
            });
        }
        if proj.kind == ProjectileKind::Arrow && proj.potion != 0 {
            outcome.effects.push(ProjectileEffect::ArrowPotion {
                target_id: target.id,
                is_player: target.is_player,
                potion: proj.potion,
            });
        }

        if proj.kind == ProjectileKind::Arrow && proj.flame {
            outcome.effects.push(ProjectileEffect::Ignite {
                target_id: target.id,
                is_player: target.is_player,
                ticks: crate::fire::FLAME_ARROW_TICKS,
            });
        }
        if proj.kind == ProjectileKind::Egg && rng.gen_range(0..8) == 0 {
            outcome.effects.push(ProjectileEffect::SpawnChicken { pos: hit_pos });
        } else if proj.kind == ProjectileKind::EnderPearl && proj.shooter_is_player {
            outcome.effects.push(ProjectileEffect::EnderPearlTeleport {
                thrower_id: proj.shooter_id,
                pos: hit_pos,
            });
        }
        return outcome;
    }

    if let Some(hit) = block_hit {
        match proj.kind {
            ProjectileKind::Arrow => {
                *pos = hit.pos;
                *vel = [0.0, 0.0, 0.0];
                *on_ground = true;
                proj.in_ground = true;
                proj.stuck_block = Some(hit.block);
                proj.in_ground_ticks = 0;
                proj.critical = false;
                outcome.just_stuck = true;
            }
            ProjectileKind::Snowball => {
                *pos = hit.pos;
                outcome.remove = true;
            }
            ProjectileKind::Egg => {
                *pos = hit.pos;
                outcome.remove = true;
                if rng.gen_range(0..8) == 0 {
                    outcome.effects.push(ProjectileEffect::SpawnChicken {
                        pos: safe_hit_pos(&hit, 0.2, 0.7),
                    });
                }
            }
            ProjectileKind::SplashPotion | ProjectileKind::LingeringPotion => {
                *pos = hit.pos;
                outcome.remove = true;
                outcome.effects.push(ProjectileEffect::PotionShatter {
                    pos: hit.pos,
                    potion: proj.potion,
                    lingering: proj.kind == ProjectileKind::LingeringPotion,
                    direct_hit: None,
                });
            }
            ProjectileKind::EnderPearl => {
                *pos = hit.pos;
                outcome.remove = true;
                if proj.shooter_is_player {
                    outcome.effects.push(ProjectileEffect::EnderPearlTeleport {
                        thrower_id: proj.shooter_id,
                        pos: safe_hit_pos(&hit, 0.3, 1.8),
                    });
                }
            }
        }
        return outcome;
    }

    // 4. Unobstructed flight: advance position, apply drag and gravity, update rotation.
    *pos = next;
    vel[0] *= PROJECTILE_DRAG;
    vel[1] *= PROJECTILE_DRAG;
    vel[2] *= PROJECTILE_DRAG;
    vel[1] -= proj.kind.gravity();
    let (new_yaw, new_pitch) = projectile_rotation(*vel);
    *yaw = new_yaw;
    *pitch = new_pitch;
    outcome
}

#[cfg(test)]
mod tests {
    use rand::{SeedableRng, rngs::StdRng};

    use super::*;
    use crate::inventory::ItemStack;

    #[test]
    fn projectile_type_ids_match_entities_json() {
        assert_eq!(ProjectileKind::Arrow.type_id(), 6);
        assert_eq!(ProjectileKind::Egg.type_id(), 39);
        assert_eq!(ProjectileKind::EnderPearl.type_id(), 44);
        assert_eq!(ProjectileKind::Snowball.type_id(), 120);
        assert_eq!(ProjectileKind::from_thrown_item(ITEM_SNOWBALL), Some(ProjectileKind::Snowball));
        assert_eq!(ProjectileKind::from_thrown_item(ITEM_EGG), Some(ProjectileKind::Egg));
        assert_eq!(ProjectileKind::from_thrown_item(ITEM_ENDER_PEARL), Some(ProjectileKind::EnderPearl));
        assert_eq!(ProjectileKind::from_thrown_item(ITEM_BOW), None);
    }

    #[test]
    fn bow_power_curve_matches_vanilla() {
        assert_eq!(bow_power(0), 0.0);
        assert!(bow_power(2) < BOW_MIN_POWER);
        assert!(bow_power(3) >= BOW_MIN_POWER);
        // Half charge (10 ticks): f=0.5 -> (0.25 + 1.0)/3 = 0.416667
        assert!((bow_power(10) - 5.0 / 12.0).abs() < 1e-6);
        // Full charge at 20 ticks and beyond clamps at 1.0.
        assert_eq!(bow_power(20), 1.0);
        assert_eq!(bow_power(40), 1.0);
    }

    #[test]
    fn arrow_consumption_respects_survival_and_creative() {
        let mut inv = Inventory::default();
        // No arrows: survival fails, creative succeeds.
        assert!(consume_arrow(&mut inv, false).is_err());
        assert_eq!(consume_arrow(&mut inv, true), Ok(None));

        // Arrows in main inventory: survival consumes one and reports slot.
        inv.slots[12] = ItemStack::new(ITEM_ARROW, 2);
        assert_eq!(consume_arrow(&mut inv, false), Ok(Some(12)));
        assert_eq!(inv.slots[12], ItemStack::new(ITEM_ARROW, 1));
        assert_eq!(consume_arrow(&mut inv, false), Ok(Some(12)));
        assert!(inv.slots[12].is_empty());
        assert!(consume_arrow(&mut inv, false).is_err());

        // Offhand arrows take priority over hotbar/main.
        inv.slots[inventory::HOTBAR.start] = ItemStack::new(ITEM_ARROW, 5);
        inv.slots[inventory::OFFHAND] = ItemStack::new(ITEM_ARROW, 1);
        assert_eq!(consume_arrow(&mut inv, false), Ok(Some(inventory::OFFHAND)));
        assert!(inv.slots[inventory::OFFHAND].is_empty());
        assert_eq!(inv.slots[inventory::HOTBAR.start].count, 5);
    }

    #[test]
    fn arrow_trajectory_applies_drag_and_gravity() {
        let mut rng = StdRng::seed_from_u64(1);
        let mut proj = ProjectileState::arrow(1, "Alice".into(), true, true, true, ARROW_BASE_DAMAGE);
        let mut pos = [0.0, 100.0, 0.0];
        let mut vel = bow_launch_velocity(-90.0, 0.0, 1.0); // +X at 3.0 blocks/tick
        assert!((vel[0] - 3.0).abs() < 1e-9);
        let (mut yaw, mut pitch) = projectile_rotation(vel);
        let mut on_ground = false;

        let out = step_projectile(&mut proj, &mut pos, &mut vel, &mut yaw, &mut pitch, &mut on_ground, &[], &|_, _, _| false, &mut rng);
        assert!(!out.remove && !out.just_stuck);
        assert!((pos[0] - 3.0).abs() < 1e-9);
        assert!((pos[1] - 100.0).abs() < 1e-9);
        assert!((vel[0] - 3.0 * PROJECTILE_DRAG).abs() < 1e-9);
        assert!((vel[1] - (-ARROW_GRAVITY)).abs() < 1e-9);

        // Next tick drops below 100.0 due to gravity.
        step_projectile(&mut proj, &mut pos, &mut vel, &mut yaw, &mut pitch, &mut on_ground, &[], &|_, _, _| false, &mut rng);
        assert!(pos[1] < 100.0);
        assert!(pos[0] > 5.9);
        assert!(pitch < 0.0, "pitch should tilt downward as arrow falls: {pitch}");
    }

    #[test]
    fn thrown_potions_shatter_on_blocks_and_entities() {
        let mut rng = StdRng::seed_from_u64(3);
        let wall = |x: i32, _y: i32, _z: i32| x >= 5;
        let mut potion = ProjectileState::thrown(ProjectileKind::SplashPotion, 1, "Alice".into(), true);
        potion.potion = 24;
        assert_eq!(ProjectileKind::from_thrown_item(1291), Some(ProjectileKind::SplashPotion));
        assert_eq!(ProjectileKind::from_thrown_item(1294), Some(ProjectileKind::LingeringPotion));
        assert_eq!(ProjectileKind::SplashPotion.type_id(), 105);
        assert_eq!(ProjectileKind::LingeringPotion.type_id(), 106);
        let (mut yaw, mut pitch, mut ground) = (0.0, 0.0, false);
        let mut pos = [4.0, 70.5, 0.5];
        let mut vel = [1.0, 0.0, 0.0];
        let out = step_projectile(&mut potion, &mut pos, &mut vel, &mut yaw, &mut pitch, &mut ground, &[], &wall, &mut rng);
        assert!(out.remove);
        let [ProjectileEffect::PotionShatter { potion: id, lingering, direct_hit, .. }] = out.effects.as_slice() else {
            panic!("expected one shatter effect, got {:?}", out.effects);
        };
        assert_eq!((*id, *lingering, *direct_hit), (24, false, None));
        // a direct entity hit carries the entity id
        let mut lingering_potion = ProjectileState::thrown(ProjectileKind::LingeringPotion, 1, "Alice".into(), true);
        let target = TargetBox { id: 9, is_player: false, pos: [3.0, 70.0, 0.5], half_width: 0.3, height: 1.8 };
        let mut pos = [0.5, 70.5, 0.5];
        let mut vel = [2.0, 0.0, 0.0];
        let out = step_projectile(
            &mut lingering_potion, &mut pos, &mut vel, &mut yaw, &mut pitch, &mut ground, &[target], &|_, _, _| false, &mut rng,
        );
        assert!(out.remove);
        assert!(matches!(
            out.effects.as_slice(),
            [ProjectileEffect::PotionShatter { lingering: true, direct_hit: Some(9), .. }]
        ));
        // thrown slower and higher than other items
        let v = potion_launch_velocity(0.0, 0.0);
        assert!(v[1] > 0.1 && v[1] < 0.2 && v[2] > 0.4 && v[2] < 0.5);
        assert_eq!(ProjectileKind::SplashPotion.gravity(), POTION_GRAVITY);
    }

    #[test]
    fn block_hit_stops_arrow_and_breaks_thrown_items() {
        let mut rng = StdRng::seed_from_u64(2);
        let wall = |x: i32, _y: i32, _z: i32| x >= 5;

        // Arrow sticks in wall at x = 5.
        let mut arrow = ProjectileState::arrow(1, "Alice".into(), true, true, true, ARROW_BASE_DAMAGE);
        let mut pos = [0.5, 70.5, 0.5];
        let mut vel = [3.0, 0.0, 0.0];
        let (mut yaw, mut pitch) = projectile_rotation(vel);
        let mut on_ground = false;
        let out1 = step_projectile(&mut arrow, &mut pos, &mut vel, &mut yaw, &mut pitch, &mut on_ground, &[], &wall, &mut rng);
        assert!(!out1.just_stuck && !arrow.in_ground);
        let out2 = step_projectile(&mut arrow, &mut pos, &mut vel, &mut yaw, &mut pitch, &mut on_ground, &[], &wall, &mut rng);
        assert!(out2.just_stuck);
        assert!(arrow.in_ground);
        assert_eq!(arrow.stuck_block, Some((5, 70, 0)));
        assert!((pos[0] - 5.0).abs() < 1e-6);
        assert_eq!(vel, [0.0, 0.0, 0.0]);
        assert!(on_ground);
        assert!(!arrow.critical);

        // Subsequent tick keeps arrow stationary while wall exists.
        let stuck_pos = pos;
        step_projectile(&mut arrow, &mut pos, &mut vel, &mut yaw, &mut pitch, &mut on_ground, &[], &wall, &mut rng);
        assert_eq!(pos, stuck_pos);

        // Breaking the wall unsticks the arrow.
        step_projectile(&mut arrow, &mut pos, &mut vel, &mut yaw, &mut pitch, &mut on_ground, &[], &|_, _, _| false, &mut rng);
        assert!(!arrow.in_ground);
        assert!(!on_ground);

        // Snowball breaks on hitting the wall.
        let mut sb = ProjectileState::thrown(ProjectileKind::Snowball, 1, "Alice".into(), true);
        let mut spos = [4.0, 70.5, 0.5];
        let mut svel = [1.5, 0.0, 0.0];
        let mut sground = false;
        let sout = step_projectile(&mut sb, &mut spos, &mut svel, &mut yaw, &mut pitch, &mut sground, &[], &wall, &mut rng);
        assert!(sout.remove);
    }

    #[test]
    fn tipped_arrows_add_a_potion_effect_on_hit() {
        let mut rng = StdRng::seed_from_u64(7);
        let mut arrow = ProjectileState::arrow(1, "Alice".into(), true, false, true, ARROW_BASE_DAMAGE);
        arrow.potion = crate::brewing::id::POISON;
        let mut pos = [0.5, 66.0, 0.5];
        let mut vel = [3.0, 0.0, 0.0];
        let (mut yaw, mut pitch) = projectile_rotation(vel);
        let mut on_ground = false;
        let targets = [TargetBox { id: 99, is_player: false, pos: [2.0, 65.0, 0.5], half_width: 0.3, height: 1.95 }];
        let out = step_projectile(&mut arrow, &mut pos, &mut vel, &mut yaw, &mut pitch, &mut on_ground, &targets, &|_, _, _| false, &mut rng);
        assert_eq!(out.effects.len(), 2);
        assert_eq!(
            out.effects[1],
            ProjectileEffect::ArrowPotion { target_id: 99, is_player: false, potion: crate::brewing::id::POISON }
        );
        // The potion applies at 1/8 of its duration (poison 45 s -> 113 ticks).
        let commands = crate::brewing::effect_commands(crate::brewing::id::POISON, 1.0, 0.125);
        assert_eq!(commands.len(), 1);
        assert!(matches!(
            commands[0],
            crate::effects::EffectCommand::Give { effect: crate::effects::EffectType::Poison, duration_ticks: 113, amplifier: 0, .. }
        ));
    }

    #[test]
    fn entity_hit_damage_and_crit_bonus() {
        let mut rng = StdRng::seed_from_u64(42);
        // Base damage: ceil(3.0 * 2.0) = 6.0; ceil(1.6 * 2.0) = 4.0.
        assert_eq!(arrow_base_damage(3.0, ARROW_BASE_DAMAGE), 6.0);
        assert_eq!(arrow_base_damage(1.6, ARROW_BASE_DAMAGE), 4.0);
        // Crit bonus adds 0..=(6/2 + 1) = 0..=4 -> total 6..=10, and strictly > 6 on at least some rolls.
        let mut saw_bonus = false;
        for _ in 0..50 {
            let d = arrow_damage(3.0, ARROW_BASE_DAMAGE, true, &mut rng);
            assert!((6.0..=10.0).contains(&d));
            if d > 6.0 {
                saw_bonus = true;
            }
        }
        assert!(saw_bonus);

        // Segment collision hits a mob hitbox along the arrow's path.
        let mut arrow = ProjectileState::arrow(1, "Alice".into(), true, false, true, ARROW_BASE_DAMAGE);
        let mut pos = [0.5, 66.0, 0.5];
        let mut vel = [3.0, 0.0, 0.0];
        let (mut yaw, mut pitch) = projectile_rotation(vel);
        let mut on_ground = false;
        let targets = [TargetBox {
            id: 99,
            is_player: false,
            pos: [2.0, 65.0, 0.5],
            half_width: 0.3,
            height: 1.95,
        }];
        let out = step_projectile(&mut arrow, &mut pos, &mut vel, &mut yaw, &mut pitch, &mut on_ground, &targets, &|_, _, _| false, &mut rng);
        assert!(out.remove);
        assert_eq!(out.effects.len(), 1);
        match &out.effects[0] {
            ProjectileEffect::HitMob { target_id, amount, source, knockback, .. } => {
                assert_eq!(*target_id, 99);
                assert_eq!(*amount, 6.0);
                assert_eq!(*source, DamageSource::Arrow);
                // Arrow moving +X produces dx < 0 so knockback pushes victim toward +X.
                assert!(knockback[0].dx < 0.0);
            }
            other => panic!("expected HitMob, got {other:?}"),
        }
    }

    #[test]
    fn ender_pearl_produces_teleport_effect_on_safe_side_of_wall() {
        let mut rng = StdRng::seed_from_u64(7);
        let wall = |x: i32, _y: i32, _z: i32| x >= 10;
        let mut pearl = ProjectileState::thrown(ProjectileKind::EnderPearl, 5, "Steve".into(), true);
        let mut pos = [9.0, 65.5, 0.5];
        let mut vel = [1.5, 0.0, 0.0];
        let (mut yaw, mut pitch) = projectile_rotation(vel);
        let mut on_ground = false;
        let out = step_projectile(&mut pearl, &mut pos, &mut vel, &mut yaw, &mut pitch, &mut on_ground, &[], &wall, &mut rng);
        assert!(out.remove);
        assert_eq!(out.effects.len(), 1);
        match out.effects[0] {
            ProjectileEffect::EnderPearlTeleport { thrower_id, pos: tp } => {
                assert_eq!(thrower_id, 5);
                // Wall is at x=10, normal is (-1, 0, 0), safe pos backs off by 0.3 -> x=9.7.
                assert!((tp[0] - 9.7).abs() < 1e-6, "tp={tp:?}");
                assert!((tp[1] - 65.5).abs() < 1e-6);
            }
            ref other => panic!("expected EnderPearlTeleport, got {other:?}"),
        }
    }
}
