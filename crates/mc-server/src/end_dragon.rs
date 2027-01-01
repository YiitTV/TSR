//! Ender dragon fight logic: state types, the flight pattern, multi-part
//! hitboxes, crystal healing, eye of ender flight and the persisted fight
//! state. Everything here is pure (no locks, no networking); the entity
//! manager integration lives in `entities/end_ext.rs`.
//!
//! Protocol notes (1.21.11, protocol 774, verified against `entities.json`):
//! * `ender_dragon` = entity type 43 (hitbox 16 x 8), `end_crystal` = 45
//!   (2 x 2), `eye_of_ender` = 50 (0.25 x 0.25).
//! * The client expects the dragon's 8 parts to use entity ids `id + 1 ..= id + 8`
//!   in the order head, neck, body, tail 1-3, wing 1, wing 2 (`EnderDragon.setId`).
//! * Dragon metadata index 16 = phase (varint); the dragon model's front faces
//!   `yaw + 180`, i.e. the head sits at `(+sin(yaw), -cos(yaw)) * 6.5`.

use std::{collections::HashMap, path::Path};

use rand::Rng;

use crate::{combat::Knockback, end, players::PlayerSnapshot};

pub const ENTITY_TYPE_ENDER_DRAGON: i32 = 43;
pub const ENTITY_TYPE_END_CRYSTAL: i32 = 45;
pub const ENTITY_TYPE_EYE_OF_ENDER: i32 = 50;

pub const DRAGON_MAX_HEALTH: f32 = 200.0;
pub const DRAGON_HALF_WIDTH: f64 = 8.0;
pub const DRAGON_HEIGHT: f64 = 8.0;
pub const CRYSTAL_SIZE: f64 = 2.0;
pub const EYE_SIZE: f64 = 0.25;
pub const PART_COUNT: i32 = 8;
pub const META_DRAGON_PHASE: u8 = 16;

/// `EnderDragonPhase` network ids.
pub const PHASE_HOLDING_PATTERN: i32 = 0;
pub const PHASE_CHARGING_PLAYER: i32 = 8;
pub const PHASE_DYING: i32 = 9;

pub const DRAGON_DEATH_TICKS: u8 = 200;
pub const FIRST_KILL_XP: i32 = 12_000;
pub const REPEAT_KILL_XP: i32 = 500;

pub const ORBIT_RADIUS: f64 = 55.0;
pub const ORBIT_HEIGHT: f64 = 92.0;
pub const ORBIT_SPEED: f64 = 1.1;
pub const CHARGE_SPEED: f64 = 1.6;
pub const CHARGE_MAX_TICKS: u16 = 120;
pub const CHARGE_DAMAGE: f32 = 10.0;
pub const CHARGE_HIT_COOLDOWN: u16 = 20;
pub const CRYSTAL_HEAL_RANGE: f64 = 32.0;
pub const CRYSTAL_HEAL_INTERVAL: u8 = 10;
pub const CRYSTAL_EXPLOSION_POWER: f32 = 6.0;
pub const ITEM_ENDER_EYE: u32 = 1128;

// ---------------------------------------------------------------- entity state

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DragonPhase {
    HoldingPattern,
    Charging,
    Dying,
}

impl DragonPhase {
    pub fn network_id(self) -> i32 {
        match self {
            Self::HoldingPattern => PHASE_HOLDING_PATTERN,
            Self::Charging => PHASE_CHARGING_PLAYER,
            Self::Dying => PHASE_DYING,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct DragonState {
    pub phase: DragonPhase,
    /// Orbit angle (radians) around the island center.
    pub angle: f64,
    /// Standard Minecraft heading (yaw the dragon travels along); the entity
    /// yaw sent to clients is `heading + 180`.
    pub heading: f32,
    pub charge_ticks: u16,
    pub charge_target: [f64; 3],
    pub charge_cooldown: u16,
    pub heal_timer: u8,
    /// Phase last sent to clients (-1 = nothing sent yet).
    pub phase_sent: i32,
    /// Ticks until a player (entity id) can be hit by the dragon again.
    pub hit_cooldowns: HashMap<i32, u16>,
    /// Whether this dragon grants the first-kill reward.
    pub first_kill: bool,
}

impl DragonState {
    pub fn new(first_kill: bool) -> Self {
        Self {
            phase: DragonPhase::HoldingPattern,
            angle: 0.0,
            heading: 0.0,
            charge_ticks: 0,
            charge_target: [0.0; 3],
            charge_cooldown: 400,
            heal_timer: 0,
            phase_sent: -1,
            hit_cooldowns: HashMap::new(),
            first_kill,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct CrystalState {
    /// Index of the pillar this crystal stands on, if any.
    pub pillar: Option<usize>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EyeState {
    pub target: [f64; 3],
    pub life: u16,
    /// 80% of thrown eyes drop as an item when they finish, the rest break.
    pub survive: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum EndEntity {
    Dragon(DragonState),
    Crystal(CrystalState),
    Eye(EyeState),
}

impl EndEntity {
    pub fn type_id(&self) -> i32 {
        match self {
            Self::Dragon(_) => ENTITY_TYPE_ENDER_DRAGON,
            Self::Crystal(_) => ENTITY_TYPE_END_CRYSTAL,
            Self::Eye(_) => ENTITY_TYPE_EYE_OF_ENDER,
        }
    }

    pub fn half_width(&self) -> f64 {
        match self {
            Self::Dragon(_) => DRAGON_HALF_WIDTH,
            Self::Crystal(_) => CRYSTAL_SIZE / 2.0,
            Self::Eye(_) => EYE_SIZE / 2.0,
        }
    }

    pub fn height(&self) -> f64 {
        match self {
            Self::Dragon(_) => DRAGON_HEIGHT,
            Self::Crystal(_) => CRYSTAL_SIZE,
            Self::Eye(_) => EYE_SIZE,
        }
    }

    pub fn max_health(&self) -> f32 {
        match self {
            Self::Dragon(_) => DRAGON_MAX_HEALTH,
            Self::Crystal(_) | Self::Eye(_) => 1.0,
        }
    }

    pub fn type_name(&self) -> &'static str {
        match self {
            Self::Dragon(_) => "ender_dragon",
            Self::Crystal(_) => "end_crystal",
            Self::Eye(_) => "eye_of_ender",
        }
    }

    pub fn display_name(&self) -> &'static str {
        match self {
            Self::Dragon(_) => "Ender Dragon",
            Self::Crystal(_) => "End Crystal",
            Self::Eye(_) => "Eye of Ender",
        }
    }
}

// ---------------------------------------------------------------- geometry

fn dist3(a: [f64; 3], b: [f64; 3]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

fn wrap_degrees(mut deg: f64) -> f64 {
    deg %= 360.0;
    if deg >= 180.0 {
        deg -= 360.0;
    } else if deg < -180.0 {
        deg += 360.0;
    }
    deg
}

/// Standard yaw (0 = +z, -90 = +x) of a horizontal direction.
pub fn heading_of(dx: f64, dz: f64) -> f32 {
    (-dx).atan2(dz).to_degrees() as f32
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PartBox {
    /// 1-based offset from the dragon id (`id + offset` is the part's entity id).
    pub offset: i32,
    pub name: &'static str,
    /// Bottom-center of the box.
    pub pos: [f64; 3],
    pub width: f64,
    pub height: f64,
}

impl PartBox {
    pub fn is_head(&self) -> bool {
        self.offset == 1
    }

    pub fn center(&self) -> [f64; 3] {
        [self.pos[0], self.pos[1] + self.height / 2.0, self.pos[2]]
    }

    /// Whether `point` is inside the box inflated by `margin` on every side.
    pub fn contains(&self, point: [f64; 3], margin: f64) -> bool {
        let half = self.width / 2.0 + margin;
        (point[0] - self.pos[0]).abs() <= half
            && (point[2] - self.pos[2]).abs() <= half
            && point[1] >= self.pos[1] - margin
            && point[1] <= self.pos[1] + self.height + margin
    }
}

/// The 8 sub-hitboxes of a dragon at `pos` travelling along `heading` (standard yaw).
pub fn part_boxes(pos: [f64; 3], heading: f32) -> [PartBox; 8] {
    let h = f64::from(heading).to_radians();
    let fwd = [-h.sin(), h.cos()];
    let right = [h.cos(), h.sin()];
    let at = |along: f64, lateral: f64, dy: f64| {
        [pos[0] + fwd[0] * along + right[0] * lateral, pos[1] + dy, pos[2] + fwd[1] * along + right[1] * lateral]
    };
    let part = |offset, name, p, width, height| PartBox { offset, name, pos: p, width, height };
    [
        part(1, "head", at(6.5, 0.0, 1.0), 1.0, 1.0),
        part(2, "neck", at(5.0, 0.0, 0.5), 3.0, 3.0),
        part(3, "body", at(0.0, 0.0, -0.5), 5.0, 3.0),
        part(4, "tail", at(-4.5, 0.0, 0.0), 2.0, 2.0),
        part(5, "tail", at(-7.0, 0.0, 0.0), 2.0, 2.0),
        part(6, "tail", at(-9.5, 0.0, 0.0), 2.0, 2.0),
        part(7, "wing", at(0.0, -4.5, 2.0), 4.0, 2.0),
        part(8, "wing", at(0.0, 4.5, 2.0), 4.0, 2.0),
    ]
}

/// Maps a client-visible part id to `(dragon id, part offset)` given the dragon ids alive.
pub fn dragon_for_part(part_id: i32, dragon_ids: impl IntoIterator<Item = i32>) -> Option<(i32, i32)> {
    dragon_ids.into_iter().find_map(|id| {
        let offset = part_id - id;
        (1..=PART_COUNT).contains(&offset).then_some((id, offset))
    })
}

/// Vanilla `EnderDragon.hurt(part, ...)`: only the head takes full damage.
pub fn part_damage(raw: f32, is_head: bool) -> f32 {
    if is_head { raw } else { raw / 4.0 + raw.min(1.0) }
}

/// Damage a crystal explosion deals to the dragon body at `dist` blocks from
/// the blast center (explosion power 6 -> radius 12), after the non-head
/// reduction. Zero beyond the blast radius.
pub fn crystal_explosion_damage(dist: f64) -> f32 {
    let diameter = f64::from(CRYSTAL_EXPLOSION_POWER) * 2.0;
    if dist >= diameter {
        return 0.0;
    }
    let impact = 1.0 - dist / diameter;
    let raw = ((impact * impact + impact) / 2.0 * 7.0 * diameter + 1.0) as f32;
    part_damage(raw, false)
}

// ---------------------------------------------------------------- flight

#[derive(Clone, Debug, PartialEq)]
pub struct DragonStep {
    /// Entity yaw to send to clients (`heading + 180`).
    pub yaw: f32,
    pub pitch: f32,
    /// New phase id when the phase changed this tick (to sync metadata).
    pub phase_changed: Option<i32>,
    pub charge_started: bool,
}

fn orbit_target(angle: f64) -> [f64; 3] {
    let lead = angle + 0.3;
    [
        ORBIT_RADIUS * lead.cos(),
        ORBIT_HEIGHT + 4.0 * (angle * 2.0).sin(),
        ORBIT_RADIUS * lead.sin(),
    ]
}

/// Advances the dragon one tick: circling the pillars, occasionally swooping
/// at the nearest player. Does not apply damage (see [`contact_hits`]).
pub fn step_dragon(
    state: &mut DragonState,
    pos: &mut [f64; 3],
    vel: &mut [f64; 3],
    players: &[PlayerSnapshot],
    rng: &mut impl Rng,
) -> DragonStep {
    let mut charge_started = false;
    state.hit_cooldowns.retain(|_, ticks| {
        *ticks = ticks.saturating_sub(1);
        *ticks > 0
    });
    let (target, speed) = match state.phase {
        DragonPhase::Dying => {
            *vel = [vel[0] * 0.9, vel[1] * 0.9, vel[2] * 0.9];
            return DragonStep { yaw: state.heading + 180.0, pitch: 0.0, phase_changed: None, charge_started };
        }
        DragonPhase::Charging => {
            state.charge_ticks += 1;
            if dist3(*pos, state.charge_target) < 1.5 || state.charge_ticks > CHARGE_MAX_TICKS {
                state.phase = DragonPhase::HoldingPattern;
                state.charge_cooldown = rng.gen_range(300..=700);
                state.angle = pos[2].atan2(pos[0]);
                (orbit_target(state.angle), ORBIT_SPEED)
            } else {
                (state.charge_target, CHARGE_SPEED)
            }
        }
        DragonPhase::HoldingPattern => {
            state.angle = (state.angle + ORBIT_SPEED / ORBIT_RADIUS).rem_euclid(std::f64::consts::TAU);
            state.charge_cooldown = state.charge_cooldown.saturating_sub(1);
            if state.charge_cooldown == 0 {
                let nearest = players
                    .iter()
                    .filter(|p| matches!(p.game_mode, 0 | 2))
                    .map(|p| {
                        // Aim the body short of the player so the head (6.5 ahead) arrives at them.
                        let (dx, dz) = (p.x - pos[0], p.z - pos[2]);
                        let h = dx.hypot(dz).max(1e-6);
                        ([p.x - dx / h * 6.0, p.y - 0.5, p.z - dz / h * 6.0], dist3(*pos, [p.x, p.y, p.z]))
                    })
                    .filter(|(_, d)| *d < 160.0)
                    .min_by(|a, b| a.1.total_cmp(&b.1));
                match nearest {
                    Some((target, _)) => {
                        state.phase = DragonPhase::Charging;
                        state.charge_ticks = 0;
                        state.charge_target = target;
                        charge_started = true;
                    }
                    None => state.charge_cooldown = 100,
                }
            }
            if state.phase == DragonPhase::Charging {
                (state.charge_target, CHARGE_SPEED)
            } else {
                (orbit_target(state.angle), ORBIT_SPEED)
            }
        }
    };
    let d = [target[0] - pos[0], target[1] - pos[1], target[2] - pos[2]];
    let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt().max(1e-6);
    for i in 0..3 {
        vel[i] = vel[i] * 0.85 + d[i] / len * speed * 0.15;
        pos[i] += vel[i];
    }
    if vel[0].hypot(vel[2]) > 0.05 {
        let want = f64::from(heading_of(vel[0], vel[2]));
        let diff = wrap_degrees(want - f64::from(state.heading)).clamp(-6.0, 6.0);
        state.heading = wrap_degrees(f64::from(state.heading) + diff) as f32;
    }
    let phase_id = state.phase.network_id();
    let phase_changed = (state.phase_sent != phase_id).then_some(phase_id);
    if phase_changed.is_some() {
        state.phase_sent = phase_id;
    }
    DragonStep {
        yaw: (f64::from(state.heading) + 180.0).rem_euclid(360.0) as f32,
        pitch: (-vel[1] * 20.0).clamp(-30.0, 30.0) as f32,
        phase_changed,
        charge_started,
    }
}

/// Players hit by the dragon this tick: `(player id, damage, knockback)`.
/// Only the head and neck hurt ([`CHARGE_DAMAGE`]) with knockback.
pub fn contact_hits(
    state: &mut DragonState,
    pos: [f64; 3],
    players: &[PlayerSnapshot],
) -> Vec<(i32, f32, Knockback)> {
    let parts = part_boxes(pos, state.heading);
    let mut out = Vec::new();
    for player in players {
        if !matches!(player.game_mode, 0 | 2) || state.hit_cooldowns.contains_key(&player.entity_id) {
            continue;
        }
        let body = [player.x, player.y + 0.9, player.z];
        let Some(_part) = parts.iter().filter(|p| p.offset <= 2).find(|p| p.contains(body, 1.5)) else {
            continue;
        };
        let damage = CHARGE_DAMAGE;
        state.hit_cooldowns.insert(player.entity_id, CHARGE_HIT_COOLDOWN);
        out.push((
            player.entity_id,
            damage,
            Knockback { strength: 1.3, dx: pos[0] - player.x, dz: pos[2] - player.z },
        ));
    }
    out
}

/// Heals the dragon by 1 every [`CRYSTAL_HEAL_INTERVAL`] ticks while an end
/// crystal is within [`CRYSTAL_HEAL_RANGE`]. Returns the new health.
pub fn crystal_heal(state: &mut DragonState, health: f32, pos: [f64; 3], crystals: &[[f64; 3]]) -> f32 {
    state.heal_timer = state.heal_timer.saturating_add(1);
    if state.heal_timer < CRYSTAL_HEAL_INTERVAL {
        return health;
    }
    state.heal_timer = 0;
    if health < DRAGON_MAX_HEALTH && crystals.iter().any(|c| dist3(*c, pos) <= CRYSTAL_HEAL_RANGE) {
        (health + 1.0).min(DRAGON_MAX_HEALTH)
    } else {
        health
    }
}

/// XP burst schedule while the dragon dies, indexed by ticks since death
/// started (`0..200`): 8% of the total on every fifth tick from 155 to 195.
pub fn death_xp_burst(elapsed: u32, total_xp: i32) -> i32 {
    if elapsed > 150 && elapsed < 200 && elapsed % 5 == 0 {
        (f64::from(total_xp) * 0.08).floor() as i32
    } else {
        0
    }
}

/// Total reward for a kill.
pub fn kill_xp(first_kill: bool) -> i32 {
    if first_kill { FIRST_KILL_XP } else { REPEAT_KILL_XP }
}

// ---------------------------------------------------------------- eye of ender

pub const EYE_MAX_LIFE: u16 = 80;
pub const EYE_INITIAL_SPEED: f64 = 0.5;

impl EyeState {
    /// Vanilla `EyeOfEnder.signalTo`: aims at `target`, but when it is more than
    /// 12 blocks away only 12 blocks horizontally and 8 up.
    pub fn signal_to(pos: [f64; 3], target: [f64; 3], survive: bool) -> (Self, [f64; 3]) {
        let (dx, dz) = (target[0] - pos[0], target[2] - pos[2]);
        let d = dx.hypot(dz);
        let (tx, ty, tz) = if d > 12.0 {
            (pos[0] + dx / d * 12.0, pos[1] + 8.0, pos[2] + dz / d * 12.0)
        } else {
            (target[0], target[1], target[2])
        };
        let dir = if d > 1e-6 { [dx / d, dz / d] } else { [0.0, 0.0] };
        let vel = [dir[0] * EYE_INITIAL_SPEED, 0.2, dir[1] * EYE_INITIAL_SPEED];
        (Self { target: [tx, ty, tz], life: 0, survive }, vel)
    }
}

/// Moves the eye one tick (vanilla `EyeOfEnder.tick`). Returns true when it is finished.
pub fn step_eye(state: &mut EyeState, pos: &mut [f64; 3], vel: &mut [f64; 3]) -> bool {
    for i in 0..3 {
        pos[i] += vel[i];
    }
    let (dx, dz) = (state.target[0] - pos[0], state.target[2] - pos[2]);
    let f = dx.hypot(dz);
    let angle = dz.atan2(dx);
    let horizontal = vel[0].hypot(vel[2]);
    let mut d = horizontal + (f - horizontal) * 0.0025;
    let mut e = vel[1];
    if f < 1.0 {
        d *= 0.8;
        e *= 0.8;
    }
    let sign = if pos[1] < state.target[1] { 1.0 } else { -1.0 };
    *vel = [angle.cos() * d, e + (sign - e) * 0.015, angle.sin() * d];
    state.life += 1;
    state.life > EYE_MAX_LIFE
}

/// World Event (`0x2d`) payload for the eye-of-ender break effect (event 2003).
pub fn eye_break_event(pos: [f64; 3]) -> Vec<u8> {
    let mut w = mc_protocol::codec::PacketWriter::new();
    w.put_i32(2003);
    w.put_position(pos[0].floor() as i32, pos[1].floor() as i32, pos[2].floor() as i32);
    w.put_i32(0);
    w.put_bool(false);
    w.into_inner()
}

pub const SERVER_WORLD_EVENT_ID: i32 = 0x2d;

// ---------------------------------------------------------------- persisted fight state

/// State of the dragon fight that survives restarts (stored in `DIM1/dragon_fight.txt`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EndFight {
    /// Crystals / dragon spawned for this server run (not persisted).
    pub initialized: bool,
    /// The dragon has been killed at least once.
    pub killed: bool,
    /// Bit `i` set = the crystal on pillar `i` still exists.
    pub crystal_mask: u16,
    /// The exit portal has been activated.
    pub portal_active: bool,
    /// Saved health bits for a live dragon; absent in older saves.
    pub dragon_health_bits: Option<u32>,
}

impl Default for EndFight {
    fn default() -> Self {
        Self { initialized: false, killed: false, crystal_mask: (1 << end::PILLAR_COUNT) - 1, portal_active: false, dragon_health_bits: None }
    }
}

const FIGHT_FILE: &str = "dragon_fight.txt";

impl EndFight {
    pub fn load(dim_root: &Path) -> Self {
        let mut fight = Self::default();
        let Ok(text) = std::fs::read_to_string(dim_root.join(FIGHT_FILE)) else {
            return fight;
        };
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else { continue };
            match key.trim() {
                "killed" => fight.killed = value.trim() == "1",
                "portal_active" => fight.portal_active = value.trim() == "1",
                "dragon_health_bits" => {
                    fight.dragon_health_bits = value.trim().parse::<u32>().ok().filter(|bits| {
                        let health = f32::from_bits(*bits);
                        health.is_finite() && health > 0.0 && health <= DRAGON_MAX_HEALTH
                    });
                }
                "crystals" => {
                    if let Ok(mask) = value.trim().parse::<u16>() {
                        fight.crystal_mask = mask & ((1 << end::PILLAR_COUNT) - 1);
                    }
                }
                _ => {}
            }
        }
        fight
    }

    pub fn save(&self, dim_root: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(dim_root)?;
        let mut text = format!(
            "killed={}\nportal_active={}\ncrystals={}\n",
            u8::from(self.killed),
            u8::from(self.portal_active),
            self.crystal_mask
        );
        if let Some(bits) = self.dragon_health_bits {
            text.push_str(&format!("dragon_health_bits={bits}\n"));
        }
        let tmp = dim_root.join(format!("{FIGHT_FILE}.tmp"));
        std::fs::write(&tmp, text)?;
        std::fs::rename(tmp, dim_root.join(FIGHT_FILE))
    }

    pub fn crystal_alive(&self, pillar: usize) -> bool {
        self.crystal_mask & (1 << pillar) != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::Dimension;
    use uuid::Uuid;

    fn player(id: i32, pos: [f64; 3]) -> PlayerSnapshot {
        PlayerSnapshot {
            entity_id: id,
            uuid: Uuid::nil(),
            username: "p".into(),
            game_mode: 0,
            x: pos[0],
            y: pos[1],
            z: pos[2],
            yaw: 0.0,
            pitch: 0.0,
            on_ground: false,
            sneaking: false,
            sprinting: false,
            sleeping: None,
            dimension: Dimension::End,
            view_distance: 8,
        }
    }

    #[test]
    fn parts_use_ids_after_the_dragon_and_head_leads_the_movement() {
        let parts = part_boxes([0.0, 100.0, 0.0], 0.0);
        assert_eq!(parts.iter().map(|p| p.offset).collect::<Vec<_>>(), (1..=8).collect::<Vec<_>>());
        assert_eq!(parts[0].name, "head");
        // Heading 0 travels along +z: head ahead (+z), tails behind (-z).
        assert!(parts[0].pos[2] > 5.0 && parts[3].pos[2] < -3.0);
        // Heading -90 travels along +x.
        let east = part_boxes([0.0, 100.0, 0.0], -90.0);
        assert!(east[0].pos[0] > 5.0 && east[0].pos[2].abs() < 1e-9);
        // Wings are on opposite sides.
        assert!(parts[6].pos[0] * parts[7].pos[0] < 0.0);
        assert_eq!(dragon_for_part(1005, [1000, 2000]), Some((1000, 5)));
        assert_eq!(dragon_for_part(1000, [1000]), None);
        assert_eq!(dragon_for_part(1009, [1000]), None);
        assert_eq!(dragon_for_part(2001, [1000, 2000]), Some((2000, 1)));
    }

    #[test]
    fn damage_is_reduced_unless_the_head_is_hit() {
        assert_eq!(part_damage(10.0, true), 10.0);
        assert_eq!(part_damage(10.0, false), 3.5);
        assert_eq!(part_damage(0.5, false), 0.625);
        assert!(crystal_explosion_damage(2.0) > crystal_explosion_damage(8.0));
        assert_eq!(crystal_explosion_damage(12.0), 0.0);
        assert!((5.0..=30.0).contains(&crystal_explosion_damage(3.0)));
    }

    #[test]
    fn dragon_circles_the_pillars_at_height() {
        let mut state = DragonState::new(true);
        state.charge_cooldown = u16::MAX;
        let mut pos = [ORBIT_RADIUS, ORBIT_HEIGHT, 0.0];
        let mut vel = [0.0; 3];
        let mut rng = rand::thread_rng();
        let mut min_r = f64::MAX;
        let mut max_r = 0.0_f64;
        let mut swept = 0.0;
        let mut last_angle = pos[2].atan2(pos[0]);
        let mut first_phase = None;
        for tick in 0..1200 {
            let step = step_dragon(&mut state, &mut pos, &mut vel, &[], &mut rng);
            if first_phase.is_none() {
                first_phase = step.phase_changed;
            }
            if tick > 100 {
                let r = pos[0].hypot(pos[2]);
                min_r = min_r.min(r);
                max_r = max_r.max(r);
                assert!((80.0..=105.0).contains(&pos[1]), "flies above the pillars: {pos:?}");
            }
            let a = pos[2].atan2(pos[0]);
            let mut da = a - last_angle;
            if da > std::f64::consts::PI { da -= std::f64::consts::TAU; }
            if da < -std::f64::consts::PI { da += std::f64::consts::TAU; }
            swept += da;
            last_angle = a;
        }
        assert_eq!(first_phase, Some(PHASE_HOLDING_PATTERN));
        assert!(min_r > 45.0 && max_r < 70.0, "radius {min_r}..{max_r}");
        assert!(swept.abs() > std::f64::consts::TAU * 2.0, "completes laps: {swept}");
    }

    #[test]
    fn dragon_swoops_at_a_player_and_hits_with_head() {
        let mut state = DragonState::new(true);
        state.charge_cooldown = 1;
        let victim = player(9, [30.0, 70.0, 0.0]);
        let mut pos = [ORBIT_RADIUS, ORBIT_HEIGHT, 0.0];
        let mut vel = [0.0; 3];
        let mut rng = rand::thread_rng();
        let mut charged = false;
        let mut damage_taken = 0.0;
        let mut knockback = None;
        for _ in 0..200 {
            let step = step_dragon(&mut state, &mut pos, &mut vel, std::slice::from_ref(&victim), &mut rng);
            if step.charge_started {
                charged = true;
                assert_eq!(state.phase, DragonPhase::Charging);
                assert_eq!(step.phase_changed, Some(PHASE_CHARGING_PLAYER));
            }
            for (id, dmg, kb) in contact_hits(&mut state, pos, std::slice::from_ref(&victim)) {
                assert_eq!(id, 9);
                damage_taken += dmg;
                knockback = Some(kb);
            }
            if damage_taken > 0.0 {
                break;
            }
        }
        assert!(charged, "dragon starts a charge when a player is near");
        assert_eq!(damage_taken, CHARGE_DAMAGE);
        assert!(knockback.unwrap().strength > 0.0);
        // A hit cooldown prevents repeated damage on the very next tick.
        assert!(contact_hits(&mut state, pos, std::slice::from_ref(&victim)).is_empty());
    }

    #[test]
    fn charge_ends_and_returns_to_the_orbit() {
        let mut state = DragonState::new(true);
        state.phase = DragonPhase::Charging;
        state.charge_target = [0.0, 60.0, 0.0];
        let mut pos = [50.0, 90.0, 0.0];
        let mut vel = [0.0; 3];
        let mut rng = rand::thread_rng();
        for _ in 0..300 {
            step_dragon(&mut state, &mut pos, &mut vel, &[], &mut rng);
            if state.phase == DragonPhase::HoldingPattern {
                break;
            }
        }
        assert_eq!(state.phase, DragonPhase::HoldingPattern);
        assert!(state.charge_cooldown >= 300);
    }

    #[test]
    fn crystals_heal_the_dragon_in_range_only() {
        let mut state = DragonState::new(true);
        let pos = [0.0, 90.0, 0.0];
        let near = [[10.0, 80.0, 0.0]];
        let far = [[100.0, 80.0, 0.0]];
        let mut health = 100.0;
        for _ in 0..30 {
            health = crystal_heal(&mut state, health, pos, &near);
        }
        assert_eq!(health, 103.0, "1 hp every 10 ticks");
        for _ in 0..30 {
            health = crystal_heal(&mut state, health, pos, &far);
        }
        assert_eq!(health, 103.0, "no healing when the crystals are out of range");
        let mut full = DRAGON_MAX_HEALTH;
        for _ in 0..30 {
            full = crystal_heal(&mut state, full, pos, &near);
        }
        assert_eq!(full, DRAGON_MAX_HEALTH);
    }

    #[test]
    fn death_rewards() {
        assert_eq!(kill_xp(true), 12_000);
        assert_eq!(kill_xp(false), 500);
        let total: i32 = (0..200).map(|t| death_xp_burst(t, 12_000)).sum();
        assert_eq!(death_xp_burst(155, 12_000), 960);
        assert_eq!(death_xp_burst(150, 12_000), 0);
        assert_eq!(total, 960 * 9);
    }

    #[test]
    fn eye_flies_toward_the_target_then_ends() {
        let start = [0.0, 65.0, 0.0];
        let (mut state, mut vel) = EyeState::signal_to(start, [1000.0, 30.0, 0.0], true);
        assert_eq!(state.target, [12.0, 73.0, 0.0], "clamped to 12 blocks away and 8 up");
        let mut pos = start;
        let mut finished_at = None;
        let mut max_x = 0.0_f64;
        for tick in 1..=200 {
            let done = step_eye(&mut state, &mut pos, &mut vel);
            max_x = max_x.max(pos[0]);
            if done {
                finished_at = Some(tick);
                break;
            }
        }
        assert_eq!(finished_at, Some(81));
        assert!(pos[0] > 8.0 && pos[0] < 16.0, "hovers around the target: {pos:?}");
        assert!(pos[1] > 66.0, "rises: {pos:?}");
        // Near targets are used as is.
        let (state, _) = EyeState::signal_to(start, [5.0, 20.0, 0.0], false);
        assert_eq!(state.target, [5.0, 20.0, 0.0]);
        assert_eq!(eye_break_event([1.5, 64.2, -3.5]).len(), 4 + 8 + 4 + 1);
    }

    #[test]
    fn fight_state_roundtrip() {
        let dir = std::env::temp_dir().join(format!("tsr-end-fight-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(EndFight::load(&dir), EndFight::default());
        let fight = EndFight { initialized: true, killed: true, crystal_mask: 0b10_0000_0101, portal_active: true, dragon_health_bits: None };
        fight.save(&dir).unwrap();
        let loaded = EndFight::load(&dir);
        assert!(loaded.killed && loaded.portal_active && !loaded.initialized);
        assert_eq!(loaded.crystal_mask, 0b10_0000_0101);
        assert!(loaded.crystal_alive(0) && !loaded.crystal_alive(1) && loaded.crystal_alive(9));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn end_entity_metadata_matches_the_entity_table() {
        let dragon = EndEntity::Dragon(DragonState::new(true));
        assert_eq!((dragon.type_id(), dragon.half_width() * 2.0, dragon.height()), (43, 16.0, 8.0));
        assert_eq!(dragon.max_health(), 200.0);
        let crystal = EndEntity::Crystal(CrystalState { pillar: None });
        assert_eq!((crystal.type_id(), crystal.half_width() * 2.0, crystal.height()), (45, 2.0, 2.0));
        let (eye, _) = EyeState::signal_to([0.0; 3], [1.0, 0.0, 0.0], true);
        assert_eq!(EndEntity::Eye(eye).type_id(), 50);
    }
}
