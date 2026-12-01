//! Enderman: neutral mob that turns hostile when a player looks at its head,
//! teleports when hurt / when it stands in water or rain, drops ender pearls
//! and spawns commonly in the End (rarely in the Overworld at night).
//!
//! Entity type 41, hitbox 0.6 x 2.9 (verified against 1.21.11 `entities.json`).
//! Metadata (indexes follow `Entity` 0..7, `LivingEntity` 8..14, `Mob` 15):
//! 16 = carried block (unused), 17 = `is_screaming` (boolean, serializer 8).

use mc_protocol::codec::PacketWriter;
use rand::Rng;

use crate::{
    combat::{Attacker, Knockback},
    end,
    game_state::Difficulty,
    mobs::{ATTACK_COOLDOWN_TICKS, MeleeHit, MobState, MobStepOutcome, look_at, step_wander},
    players::PlayerSnapshot,
    world::{Dimension, World},
};

pub const ENTITY_TYPE_ENDERMAN: i32 = 41;
pub const META_ENDERMAN_SCREAMING: u8 = 17;
const SERIALIZER_BOOLEAN: i32 = 8;
pub const ITEM_ENDER_PEARL: u32 = 1115;

/// Enderman eye height above its feet.
pub const EYE_HEIGHT: f64 = 2.55;
/// Players further away never provoke an enderman.
pub const STARE_RANGE: f64 = 64.0;
/// Angry endermen lose interest beyond this distance.
pub const LOSE_TARGET_RANGE: f64 = 64.0;
/// Teleport search radius (blocks) for a random teleport.
pub const TELEPORT_RANGE: f64 = 32.0;
pub const END_SPAWN_INTERVAL: u64 = 40;
pub const END_MIN_SPAWN_DIST: f64 = 24.0;
pub const END_MAX_SPAWN_DIST: f64 = 64.0;
pub const END_CAP_PER_PLAYER: usize = 10;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TeleportRequest {
    /// Random spot within [`TELEPORT_RANGE`].
    Random,
    /// A spot close to this position (used to close in on a target).
    Near([f64; 3]),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct EndMobState {
    /// Entity id of the player this enderman is hostile to.
    pub angry_at: Option<i32>,
    /// Teleport the manager should resolve against the world this tick.
    pub teleport: Option<TeleportRequest>,
    /// Mouth-open visual flag (shown while hostile) and the last value sent.
    pub screaming: bool,
    pub screaming_sent: bool,
}

impl EndMobState {
    /// Makes the enderman hostile to `player_id`.
    pub fn anger_at(&mut self, player_id: i32) {
        self.angry_at = Some(player_id);
        self.screaming = true;
    }
}

/// Eye height of a player (sneaking lowers it).
pub fn player_eye_height(player: &PlayerSnapshot) -> f64 {
    if player.sneaking { 1.27 } else { 1.62 }
}

/// Unit look vector for Minecraft yaw / pitch (degrees).
pub fn look_vector(yaw: f32, pitch: f32) -> [f64; 3] {
    let (yaw, pitch) = (f64::from(yaw).to_radians(), f64::from(pitch).to_radians());
    [-yaw.sin() * pitch.cos(), -pitch.sin(), yaw.cos() * pitch.cos()]
}

/// Vanilla `EnderMan.isLookingAtMe` angle test (without the pumpkin and line of
/// sight checks): `dot(look, direction to the enderman's eyes) > 1 - 0.025 / distance`.
pub fn is_stared_at(player_eye: [f64; 3], yaw: f32, pitch: f32, enderman_pos: [f64; 3]) -> bool {
    let look = look_vector(yaw, pitch);
    let to = [
        enderman_pos[0] - player_eye[0],
        enderman_pos[1] + EYE_HEIGHT - player_eye[1],
        enderman_pos[2] - player_eye[2],
    ];
    let dist = (to[0] * to[0] + to[1] * to[1] + to[2] * to[2]).sqrt();
    if dist < 1e-6 {
        return true;
    }
    let dot = (look[0] * to[0] + look[1] * to[1] + look[2] * to[2]) / dist;
    dot > 1.0 - 0.025 / dist
}

/// Whether the straight segment between two points is free of solid blocks.
pub fn has_line_of_sight(solid: &dyn Fn(i32, i32, i32) -> bool, from: [f64; 3], to: [f64; 3]) -> bool {
    let d = [to[0] - from[0], to[1] - from[1], to[2] - from[2]];
    let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    let steps = (len / 0.5).ceil() as i32;
    for i in 1..steps {
        let t = f64::from(i) / f64::from(steps);
        let (x, y, z) = (from[0] + d[0] * t, from[1] + d[1] * t, from[2] + d[2] * t);
        if solid(x.floor() as i32, y.floor() as i32, z.floor() as i32) {
            return false;
        }
    }
    true
}

fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

/// One AI tick for the enderman. `None` for every other kind. The attack
/// cooldown has already been decremented by the caller.
#[allow(clippy::too_many_arguments)]
pub fn step_end_ai(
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
    if mob.kind != crate::mobs::MobKind::Enderman {
        return None;
    }
    let eyes = [pos[0], pos[1] + EYE_HEIGHT, pos[2]];

    // Drop an invalid target.
    if let Some(target_id) = mob.end.angry_at {
        let valid = players.iter().find(|p| p.entity_id == target_id).is_some_and(|p| {
            matches!(p.game_mode, 0 | 2) && dist(pos, [p.x, p.y, p.z]) <= LOSE_TARGET_RANGE
        });
        if !valid {
            mob.end.angry_at = None;
            mob.end.screaming = false;
        }
    }

    // Provocation: a survival/adventure player staring at the head.
    if mob.end.angry_at.is_none() && difficulty != Difficulty::Peaceful {
        for player in players {
            if !matches!(player.game_mode, 0 | 2) {
                continue;
            }
            let player_eye = [player.x, player.y + player_eye_height(player), player.z];
            if dist(player_eye, eyes) > STARE_RANGE {
                continue;
            }
            if is_stared_at(player_eye, player.yaw, player.pitch, pos)
                && has_line_of_sight(solid, player_eye, eyes)
            {
                mob.end.anger_at(player.entity_id);
                break;
            }
        }
    }

    let Some(target_id) = mob.end.angry_at else {
        return Some(step_wander(mob, current_yaw, blocked_horizontally, rng));
    };
    let target = players.iter().find(|p| p.entity_id == target_id)?;
    let target_pos = [target.x, target.y, target.z];
    let (yaw, pitch) = look_at(eyes, [target.x, target.y + 1.4, target.z]);
    let d = dist(pos, target_pos);
    if d > 16.0 && rng.gen_ratio(1, 40) && mob.end.teleport.is_none() {
        mob.end.teleport = Some(TeleportRequest::Near(target_pos));
    }
    let horiz = (target.x - pos[0]).hypot(target.z - pos[2]);
    let melee_range = mob.kind.melee_range();
    let desired_move = if d > melee_range * 0.7 && horiz > 1e-4 {
        let speed = mob.kind.walk_speed();
        [(target.x - pos[0]) / horiz * speed, (target.z - pos[2]) / horiz * speed]
    } else {
        [0.0, 0.0]
    };
    let melee_attack = if d <= melee_range && mob.attack_cooldown == 0 {
        let amount = mob.kind.melee_damage(difficulty);
        if amount > 0.0 {
            mob.attack_cooldown = ATTACK_COOLDOWN_TICKS;
            Some(MeleeHit {
                target_entity_id: target.entity_id,
                amount,
                attacker: Attacker { id: mob_id, name: mob.kind.display_name().to_owned(), pos },
                knockback: vec![Knockback { strength: 0.4, dx: pos[0] - target.x, dz: pos[2] - target.z }],
            })
        } else {
            None
        }
    } else {
        None
    };
    Some(MobStepOutcome {
        desired_move,
        yaw,
        pitch,
        melee_attack,
        ranged_attack: None,
        swell_changed: None,
        explode: false,
    })
}

/// Initial metadata entries for a spawning enderman (screaming flag).
pub fn put_spawn_metadata(writer: &mut PacketWriter, mob: &MobState) {
    if mob.kind == crate::mobs::MobKind::Enderman && mob.end.screaming {
        writer.put_u8(META_ENDERMAN_SCREAMING);
        writer.put_varint(SERIALIZER_BOOLEAN);
        writer.put_bool(true);
    }
}

/// Metadata packet payload when the screaming flag changed since last sent.
pub fn take_metadata_update(id: i32, mob: &mut MobState) -> Option<Vec<u8>> {
    if mob.kind != crate::mobs::MobKind::Enderman || mob.end.screaming == mob.end.screaming_sent {
        return None;
    }
    mob.end.screaming_sent = mob.end.screaming;
    let mut writer = PacketWriter::new();
    writer.put_varint(id);
    writer.put_u8(META_ENDERMAN_SCREAMING);
    writer.put_varint(SERIALIZER_BOOLEAN);
    writer.put_bool(mob.end.screaming);
    writer.put_u8(0xff);
    Some(writer.into_inner())
}

/// Whether the standing position `(x, y, z)` (feet) is a valid enderman spot:
/// solid ground, two free non-liquid blocks above... three for the 2.9 tall body.
fn standable(world: &World, dim: Dimension, x: i32, y: i32, z: i32) -> bool {
    let state = |dy: i32| world.block_state_sync_in(dim, x, y + dy, z).ok();
    let Some(ground) = state(-1) else { return false };
    if !crate::blocks::is_solid(ground) || is_liquid(ground) {
        return false;
    }
    (0..3).all(|dy| state(dy).is_some_and(|s| !crate::blocks::is_solid(s) && !is_liquid(s)))
}

fn is_liquid(state: u32) -> bool {
    matches!(crate::blocks::by_state(state).map(|b| b.name), Some("water" | "lava"))
}

/// Finds ground near `(x, z)` by scanning down from `from_y + 8` (a few blocks).
fn settle(world: &World, dim: Dimension, x: i32, from_y: i32, z: i32) -> Option<[f64; 3]> {
    let top = (from_y + 8).min(dim.max_y() - 4);
    let bottom = (from_y - 24).max(dim.min_y() + 1);
    (bottom..=top)
        .rev()
        .find(|&y| standable(world, dim, x, y, z))
        .map(|y| [f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5])
}

/// Picks a random teleport destination within [`TELEPORT_RANGE`] of `from`.
pub fn find_teleport_spot(world: &World, dim: Dimension, from: [f64; 3], rng: &mut impl Rng) -> Option<[f64; 3]> {
    for _ in 0..16 {
        let x = (from[0] + rng.gen_range(-TELEPORT_RANGE..=TELEPORT_RANGE)).floor() as i32;
        let z = (from[2] + rng.gen_range(-TELEPORT_RANGE..=TELEPORT_RANGE)).floor() as i32;
        let y = from[1].floor() as i32 + rng.gen_range(-8..=8);
        if let Some(spot) = settle(world, dim, x, y, z) {
            return Some(spot);
        }
    }
    None
}

/// Picks a teleport destination 2-4 blocks away from `target`.
pub fn find_spot_near(world: &World, dim: Dimension, target: [f64; 3], rng: &mut impl Rng) -> Option<[f64; 3]> {
    for _ in 0..16 {
        let angle = rng.gen_range(0.0..std::f64::consts::TAU);
        let radius = rng.gen_range(2.0..4.0);
        let x = (target[0] + angle.cos() * radius).floor() as i32;
        let z = (target[2] + angle.sin() * radius).floor() as i32;
        if let Some(spot) = settle(world, dim, x, target[1].floor() as i32, z) {
            return Some(spot);
        }
    }
    None
}

/// Spawn positions for endermen near End players: groups of 1-4 on the island
/// surface, capped per player, every [`END_SPAWN_INTERVAL`] ticks.
pub fn plan_end_spawns(
    tick: u64,
    players: &[PlayerSnapshot],
    difficulty: Difficulty,
    do_mob_spawning: bool,
    current_count: usize,
    rng: &mut impl Rng,
) -> Vec<[f64; 3]> {
    let cap = players.len() * END_CAP_PER_PLAYER;
    if !do_mob_spawning
        || difficulty == Difficulty::Peaceful
        || players.is_empty()
        || tick % END_SPAWN_INTERVAL != 0
        || current_count >= cap
    {
        return Vec::new();
    }
    let mut remaining = cap - current_count;
    let mut out = Vec::new();
    for anchor in players {
        let angle = rng.gen_range(0.0..std::f64::consts::TAU);
        let distance = rng.gen_range(END_MIN_SPAWN_DIST..=END_MAX_SPAWN_DIST);
        let (cx, cz) = (anchor.x + angle.cos() * distance, anchor.z + angle.sin() * distance);
        let group = rng.gen_range(1..=4);
        for _ in 0..group {
            if remaining == 0 {
                return out;
            }
            let x = (cx + rng.gen_range(-3.0..=3.0)).floor() as i32;
            let z = (cz + rng.gen_range(-3.0..=3.0)).floor() as i32;
            let Some((_, top)) = end::island_extent(x, z) else { continue };
            let too_close = players.iter().any(|p| {
                (p.x - f64::from(x) - 0.5).powi(2) + (p.z - f64::from(z) - 0.5).powi(2)
                    < END_MIN_SPAWN_DIST * END_MIN_SPAWN_DIST
            });
            if too_close || end::generated_block(x, top + 1, z) != crate::blocks::AIR {
                continue;
            }
            out.push([f64::from(x) + 0.5, f64::from(top + 1), f64::from(z) + 0.5]);
            remaining -= 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mobs::MobKind;
    use uuid::Uuid;

    fn player(id: i32, pos: [f64; 3], yaw: f32, pitch: f32) -> PlayerSnapshot {
        PlayerSnapshot {
            entity_id: id,
            uuid: Uuid::nil(),
            username: "p".into(),
            game_mode: 0,
            x: pos[0],
            y: pos[1],
            z: pos[2],
            yaw,
            pitch,
            on_ground: true,
            sneaking: false,
            sprinting: false,
            sleeping: None,
            dimension: Dimension::End,
            view_distance: 8,
        }
    }

    #[test]
    fn stare_angle_check_matches_vanilla_threshold() {
        let eye = [0.0, 1.62, 0.0];
        let enderman = [0.0, 0.0, 10.0]; // directly along +z; head at y = 2.55
        // Looking straight at the head: pitch = -atan((2.55 - 1.62) / 10).
        let pitch = -((EYE_HEIGHT - 1.62) / 10.0_f64).atan().to_degrees() as f32;
        assert!(is_stared_at(eye, 0.0, pitch, enderman));
        // A small error is tolerated at range 10 (threshold 1 - 0.0025) ...
        assert!(is_stared_at(eye, 1.0, pitch, enderman));
        // ... but looking 10 degrees away is not enough, nor is looking behind.
        assert!(!is_stared_at(eye, 10.0, pitch, enderman));
        assert!(!is_stared_at(eye, 180.0, pitch, enderman));
        // The tolerance shrinks with distance (the cone is narrower far away).
        let far = [0.0, 0.0, 60.0];
        assert!(!is_stared_at(eye, 2.0, 0.0, far));
        assert!(is_stared_at(eye, 2.0, pitch, enderman));
        // Yaw -90 looks toward +x.
        assert!(is_stared_at(eye, -90.0, 0.0, [10.0, -0.93, 0.0]));
    }

    #[test]
    fn staring_makes_enderman_hostile_and_it_attacks() {
        let mut mob = MobState::new(MobKind::Enderman, false);
        let pos = [0.0, 0.0, 10.0];
        let pitch = -((EYE_HEIGHT - 1.62) / 10.0_f64).atan().to_degrees() as f32;
        let looking = player(7, [0.0, 0.0, 0.0], 0.0, pitch);
        let away = player(8, [0.0, 0.0, 0.0], 180.0, 0.0);
        let mut rng = rand::thread_rng();
        // Not provoked by a player looking away.
        let out = step_end_ai(&mut mob, 1, pos, 0.0, &[away.clone()], Difficulty::Normal, false, &|_, _, _| false, &mut rng).unwrap();
        assert!(mob.end.angry_at.is_none() && out.melee_attack.is_none());
        // Provoked by the stare, walks toward the player.
        let out = step_end_ai(&mut mob, 1, pos, 0.0, &[looking.clone()], Difficulty::Normal, false, &|_, _, _| false, &mut rng).unwrap();
        assert_eq!(mob.end.angry_at, Some(7));
        assert!(mob.end.screaming);
        assert!(out.desired_move[1] < 0.0, "walks toward -z, the player");
        // A wall in between prevents the provocation.
        let mut calm = MobState::new(MobKind::Enderman, false);
        step_end_ai(&mut calm, 2, pos, 0.0, &[looking.clone()], Difficulty::Normal, false, &|_, _, z| z == 5, &mut rng).unwrap();
        assert!(calm.end.angry_at.is_none());
        // Peaceful: never angry.
        let mut peaceful = MobState::new(MobKind::Enderman, false);
        step_end_ai(&mut peaceful, 3, pos, 0.0, &[looking.clone()], Difficulty::Peaceful, false, &|_, _, _| false, &mut rng).unwrap();
        assert!(peaceful.end.angry_at.is_none());
        // Adjacent target: melee hit for 7 on Normal, then cooldown.
        let near = player(7, [0.0, 0.0, 9.0], 0.0, 0.0);
        let out = step_end_ai(&mut mob, 1, pos, 0.0, &[near.clone()], Difficulty::Normal, false, &|_, _, _| false, &mut rng).unwrap();
        let hit = out.melee_attack.expect("adjacent angry enderman hits");
        assert_eq!((hit.target_entity_id, hit.amount), (7, 7.0));
        let out = step_end_ai(&mut mob, 1, pos, 0.0, &[near], Difficulty::Normal, false, &|_, _, _| false, &mut rng).unwrap();
        assert!(out.melee_attack.is_none(), "attack cooldown");
        // Target out of range or in creative: forgotten.
        let mut creative = player(7, [0.0, 0.0, 9.0], 0.0, 0.0);
        creative.game_mode = 1;
        step_end_ai(&mut mob, 1, pos, 0.0, &[creative], Difficulty::Normal, false, &|_, _, _| false, &mut rng).unwrap();
        assert!(mob.end.angry_at.is_none() && !mob.end.screaming);
    }

    #[test]
    fn other_kinds_are_not_handled() {
        let mut cow = MobState::new(MobKind::Cow, false);
        let mut rng = rand::thread_rng();
        assert!(step_end_ai(&mut cow, 1, [0.0; 3], 0.0, &[], Difficulty::Normal, false, &|_, _, _| false, &mut rng).is_none());
    }

    #[test]
    fn screaming_metadata_packet() {
        let mut mob = MobState::new(MobKind::Enderman, false);
        assert!(take_metadata_update(5, &mut mob).is_none());
        mob.end.anger_at(1);
        let payload = take_metadata_update(5, &mut mob).unwrap();
        assert_eq!(payload, vec![5, 17, 8, 1, 0xff]);
        assert!(take_metadata_update(5, &mut mob).is_none());
        let mut w = PacketWriter::new();
        put_spawn_metadata(&mut w, &mob);
        assert_eq!(w.into_inner(), vec![17, 8, 1]);
    }

    #[test]
    fn end_spawn_plan_is_capped_and_on_the_island() {
        let players = [player(1, [0.0, 64.0, 0.0], 0.0, 0.0)];
        let mut rng = rand::thread_rng();
        assert!(plan_end_spawns(1, &players, Difficulty::Normal, true, 0, &mut rng).is_empty(), "interval");
        assert!(plan_end_spawns(40, &players, Difficulty::Peaceful, true, 0, &mut rng).is_empty());
        assert!(plan_end_spawns(40, &players, Difficulty::Normal, true, 10, &mut rng).is_empty(), "cap");
        let mut total = 0;
        for _ in 0..50 {
            for spot in plan_end_spawns(40, &players, Difficulty::Normal, true, 0, &mut rng) {
                total += 1;
                let (x, z) = (spot[0].floor() as i32, spot[2].floor() as i32);
                let (_, top) = end::island_extent(x, z).unwrap();
                assert_eq!(spot[1], f64::from(top + 1));
                assert_ne!(end::generated_block(x, top, z), crate::blocks::AIR);
            }
        }
        assert!(total > 0);
    }
}
