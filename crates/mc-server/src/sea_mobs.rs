//! Guardians and elder guardians (ocean monuments) and silverfish (stronghold spawners).
//!
//! Entity ids, sizes and item ids come from 1.21.11 `entities.json` / `items.json`.
//! Guardians swim (flying physics confined to water by the entity manager), lock a laser beam
//! on a player in sight (metadata index 17 = beam target entity id) and hurt it when the beam is
//! charged. Elder guardians additionally curse nearby players with Mining Fatigue III every
//! minute. Silverfish use the generic hostile melee AI.

use mc_protocol::codec::PacketWriter;
use rand::Rng;

use crate::{
    combat::Attacker,
    game_state::Difficulty,
    inventory::ItemStack,
    mobs::{self, MeleeHit, MobKind, MobState, MobStepOutcome},
    players::PlayerSnapshot,
};

pub const ENTITY_TYPE_ELDER_GUARDIAN: i32 = 40;
pub const ENTITY_TYPE_GUARDIAN: i32 = 63;
pub const ENTITY_TYPE_SILVERFISH: i32 = 114;

pub const ITEM_WET_SPONGE: u32 = 194;
pub const ITEM_COD: u32 = 1057;
pub const ITEM_PRISMARINE_SHARD: u32 = 1247;
pub const ITEM_PRISMARINE_CRYSTALS: u32 = 1248;

/// `Guardian` beam target metadata index (varint, serializer 1; 0 = none).
pub const META_GUARDIAN_BEAM_TARGET: u8 = 17;

/// Players within this many blocks of an elder guardian get the curse.
pub const CURSE_RANGE: f64 = 50.0;
pub const CURSE_INTERVAL_TICKS: u32 = 1200;
/// Mining Fatigue III for five minutes.
pub const CURSE_DURATION_TICKS: i32 = 6000;
pub const CURSE_AMPLIFIER: u8 = 2;
/// `ClientboundGameEventPacket.GUARDIAN_ELDER_EFFECT` (shows the elder guardian apparition).
pub const GAME_EVENT_ELDER_GUARDIAN: u8 = 10;

const SIGHT_RANGE: f64 = 16.0;
const MIN_ATTACK_DISTANCE: f64 = 3.0;
const SWIM_SPEED: f64 = 0.04;
const CHASE_SPEED: f64 = 0.09;

pub fn is_sea_mob(kind: MobKind) -> bool {
    matches!(kind, MobKind::Guardian | MobKind::ElderGuardian | MobKind::Silverfish)
}

pub fn is_guardian(kind: MobKind) -> bool {
    matches!(kind, MobKind::Guardian | MobKind::ElderGuardian)
}

/// Mobs that swim: flying physics inside water instead of gravity.
pub fn swims(kind: MobKind) -> bool {
    is_guardian(kind)
}

/// Runtime state of guardians.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SeaMobState {
    /// Entity id the beam is aimed at.
    pub beam_target: Option<i32>,
    /// Last beam target sent to viewers.
    pub beam_sent: Option<i32>,
    /// Ticks the beam has been locked on a target.
    pub beam_ticks: u16,
    /// Ticks until the next elder guardian curse (0 = not started).
    pub curse_timer: u32,
}

/// Beam charge time in ticks (guardian 80, elder 60).
pub fn beam_duration(kind: MobKind) -> u16 {
    if kind == MobKind::ElderGuardian { 60 } else { 80 }
}

/// Damage of a fully charged beam on Normal (magic 1 (+2 elder) plus the 6 / 8 attack).
pub fn beam_damage(kind: MobKind, difficulty: Difficulty) -> f32 {
    let base = if kind == MobKind::ElderGuardian { 11.0 } else { 7.0 };
    let scaled = mobs::scale_mob_damage(base, difficulty);
    if difficulty == Difficulty::Hard { scaled + 2.0 } else { scaled }
}

fn dist(a: [f64; 3], b: [f64; 3]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

/// Guardian AI. Returns `None` for other kinds. The vertical swim speed is written to
/// `mob.nether.fly_dy` (read by the flying physics step).
#[allow(clippy::too_many_arguments)]
pub fn step_sea_ai(
    mob: &mut MobState,
    mob_id: i32,
    pos: [f64; 3],
    current_yaw: f32,
    players: &[PlayerSnapshot],
    difficulty: Difficulty,
    blocked: bool,
    solid: &dyn Fn(i32, i32, i32) -> bool,
    rng: &mut impl Rng,
) -> Option<MobStepOutcome> {
    if !is_guardian(mob.kind) {
        return None;
    }
    let center = [pos[0], pos[1] + mob.kind.height() * 0.5, pos[2]];
    let target = if difficulty == Difficulty::Peaceful {
        None
    } else {
        mobs::find_hostile_target(center, players, SIGHT_RANGE).filter(|t| dist(center, [t.x, t.y, t.z]) > MIN_ATTACK_DISTANCE)
    };
    if let Some(t) = target {
        let eye_to = [t.x, t.y + 1.0, t.z];
        let d = dist(center, eye_to);
        let los = crate::projectiles::has_line_of_sight(center, eye_to, solid);
        let (yaw, pitch) = mobs::look_at(center, eye_to);
        let mut melee_attack = None;
        if los {
            mob.sea.beam_target = Some(t.entity_id);
            mob.sea.beam_ticks += 1;
            if mob.sea.beam_ticks >= beam_duration(mob.kind) {
                mob.sea.beam_ticks = 0;
                melee_attack = Some(MeleeHit {
                    target_entity_id: t.entity_id,
                    amount: beam_damage(mob.kind, difficulty),
                    attacker: Attacker { id: mob_id, name: mob.kind.display_name().to_owned(), pos },
                    knockback: Vec::new(),
                });
            }
        } else {
            mob.sea.beam_target = None;
            mob.sea.beam_ticks = 0;
        }
        // Close in until about six blocks away, then hold position and keep the beam on.
        let (mut mx, mut my, mut mz) = (0.0, 0.0, 0.0);
        if d > 6.0 || !los {
            let n = d.max(1e-6);
            mx = (eye_to[0] - center[0]) / n * CHASE_SPEED;
            my = (eye_to[1] - center[1]) / n * CHASE_SPEED;
            mz = (eye_to[2] - center[2]) / n * CHASE_SPEED;
        }
        mob.nether.fly_dy = my;
        return Some(MobStepOutcome {
            desired_move: [mx, mz],
            yaw,
            pitch,
            melee_attack,
            ranged_attack: None,
            swell_changed: None,
            explode: false,
        });
    }
    mob.sea.beam_target = None;
    mob.sea.beam_ticks = 0;
    // Wander: pick a heading and a gentle vertical drift, switch when blocked or time is up.
    if mob.wander_ticks == 0 || blocked {
        mob.move_yaw = if blocked { current_yaw + rng.gen_range(110.0..250.0) } else { rng.gen_range(-180.0_f32..180.0_f32) };
        mob.nether.fly_dy = rng.gen_range(-0.02..0.02);
        mob.wander_ticks = rng.gen_range(40..=100);
    } else {
        mob.wander_ticks -= 1;
    }
    let rad = f64::from(mob.move_yaw).to_radians();
    Some(MobStepOutcome {
        desired_move: [-rad.sin() * SWIM_SPEED, rad.cos() * SWIM_SPEED],
        yaw: mob.move_yaw,
        pitch: 0.0,
        melee_attack: None,
        ranged_attack: None,
        swell_changed: None,
        explode: false,
    })
}

/// Elder guardian curse: returns the entity ids of players that should receive Mining Fatigue III
/// now (once per [`CURSE_INTERVAL_TICKS`], players within [`CURSE_RANGE`] in Survival/Adventure).
pub fn elder_curse_targets(mob: &mut MobState, mob_id: i32, pos: [f64; 3], players: &[PlayerSnapshot]) -> Vec<i32> {
    if mob.kind != MobKind::ElderGuardian {
        return Vec::new();
    }
    if mob.sea.curse_timer == 0 {
        mob.sea.curse_timer = 1 + mob_id.unsigned_abs() % CURSE_INTERVAL_TICKS;
    }
    mob.sea.curse_timer -= 1;
    if mob.sea.curse_timer > 0 {
        return Vec::new();
    }
    mob.sea.curse_timer = CURSE_INTERVAL_TICKS;
    players
        .iter()
        .filter(|p| matches!(p.game_mode, 0 | 2) && dist(pos, [p.x, p.y, p.z]) <= CURSE_RANGE)
        .map(|p| p.entity_id)
        .collect()
}

/// Metadata packet payload when the beam target changed since it was last sent.
pub fn take_metadata_update(id: i32, mob: &mut MobState) -> Option<Vec<u8>> {
    if !is_guardian(mob.kind) || mob.sea.beam_target == mob.sea.beam_sent {
        return None;
    }
    mob.sea.beam_sent = mob.sea.beam_target;
    let mut writer = PacketWriter::new();
    writer.put_varint(id);
    writer.put_u8(META_GUARDIAN_BEAM_TARGET);
    writer.put_varint(mobs::SERIALIZER_INT);
    writer.put_varint(mob.sea.beam_target.unwrap_or(0));
    writer.put_u8(0xff);
    Some(writer.into_inner())
}

/// Death loot: guardians drop prismarine shards, cod and sometimes crystals; elder guardians
/// also a wet sponge.
pub fn roll_loot(kind: MobKind, rng: &mut impl Rng) -> Vec<ItemStack> {
    let mut out = Vec::new();
    if !is_guardian(kind) {
        return out;
    }
    let shards = rng.gen_range(0..=2);
    if shards > 0 {
        out.push(ItemStack::new(ITEM_PRISMARINE_SHARD, shards));
    }
    if rng.gen_bool(0.5) {
        out.push(ItemStack::new(ITEM_COD, 1));
    }
    if rng.gen_ratio(1, 3) {
        out.push(ItemStack::new(ITEM_PRISMARINE_CRYSTALS, 1));
    }
    if kind == MobKind::ElderGuardian {
        out.push(ItemStack::new(ITEM_WET_SPONGE, 1));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::Dimension;
    use rand::{SeedableRng, rngs::StdRng};

    fn player(id: i32, x: f64, y: f64, z: f64, mode: u8) -> PlayerSnapshot {
        PlayerSnapshot {
            entity_id: id,
            uuid: uuid::Uuid::nil(),
            username: "p".into(),
            game_mode: mode,
            x,
            y,
            z,
            yaw: 0.0,
            pitch: 0.0,
            on_ground: false,
            sneaking: false,
            sprinting: false,
            sleeping: None,
            dimension: Dimension::Overworld,
            view_distance: 8,
        }
    }

    #[test]
    fn kinds_have_the_vanilla_ids_and_sizes() {
        assert_eq!(MobKind::Guardian.type_id(), 63);
        assert_eq!(MobKind::ElderGuardian.type_id(), 40);
        assert_eq!(MobKind::Silverfish.type_id(), 114);
        assert_eq!((MobKind::Guardian.width(), MobKind::Guardian.height()), (0.85, 0.85));
        assert_eq!(MobKind::ElderGuardian.max_health(), 80.0);
        assert_eq!(MobKind::parse("minecraft:elder_guardian"), Some(MobKind::ElderGuardian));
        assert!(MobKind::Guardian.is_hostile() && MobKind::Silverfish.is_hostile());
    }

    #[test]
    fn guardian_wanders_and_locks_a_beam_that_hurts_after_charging() {
        let mut rng = StdRng::seed_from_u64(1);
        let mut mob = MobState::new(MobKind::Guardian, false);
        let none: &dyn Fn(i32, i32, i32) -> bool = &|_, _, _| false;
        let o = step_sea_ai(&mut mob, 7, [0.0, 40.0, 0.0], 0.0, &[], Difficulty::Normal, false, none, &mut rng).unwrap();
        assert!(o.desired_move[0].hypot(o.desired_move[1]) > 0.0 && o.melee_attack.is_none());
        let players = [player(9, 8.0, 40.0, 0.0, 0)];
        let mut hits = 0;
        for _ in 0..200 {
            let o = step_sea_ai(&mut mob, 7, [0.0, 40.0, 0.0], 0.0, &players, Difficulty::Normal, false, none, &mut rng).unwrap();
            if let Some(h) = o.melee_attack {
                hits += 1;
                assert_eq!((h.target_entity_id, h.amount), (9, 7.0));
            }
        }
        assert_eq!(hits, 2, "one hit per 80 ticks");
        assert_eq!(mob.sea.beam_target, Some(9));
        // The beam metadata is sent once, then again when it ends.
        let meta = take_metadata_update(7, &mut mob).unwrap();
        assert_eq!(meta, vec![7, 17, 1, 9, 0xff]);
        assert!(take_metadata_update(7, &mut mob).is_none());
        // A wall between guardian and player blocks the beam.
        let wall: &dyn Fn(i32, i32, i32) -> bool = &|x, _, _| x == 4;
        let mut shielded = MobState::new(MobKind::Guardian, false);
        for _ in 0..200 {
            let o = step_sea_ai(&mut shielded, 7, [0.0, 40.0, 0.0], 0.0, &players, Difficulty::Normal, false, wall, &mut rng).unwrap();
            assert!(o.melee_attack.is_none());
        }
        // Peaceful: no target.
        let o = step_sea_ai(&mut mob, 7, [0.0, 40.0, 0.0], 0.0, &players, Difficulty::Peaceful, false, none, &mut rng).unwrap();
        assert!(o.melee_attack.is_none() && mob.sea.beam_target.is_none());
        assert_eq!(take_metadata_update(7, &mut mob).unwrap(), vec![7, 17, 1, 0, 0xff]);
    }

    #[test]
    fn elder_curse_hits_survival_players_in_range_once_a_minute() {
        let mut mob = MobState::new(MobKind::ElderGuardian, true);
        let players = [player(1, 10.0, 40.0, 0.0, 0), player(2, 60.0, 40.0, 0.0, 0), player(3, 5.0, 40.0, 0.0, 1), player(4, 0.0, 40.0, 30.0, 2)];
        let mut cursed = Vec::new();
        let mut ticks = 0;
        for _ in 0..(2 * CURSE_INTERVAL_TICKS + 5) {
            ticks += 1;
            let t = elder_curse_targets(&mut mob, 33, [0.0, 40.0, 0.0], &players);
            if !t.is_empty() {
                cursed.push((ticks, t));
            }
        }
        assert_eq!(cursed.len(), 2);
        assert_eq!(cursed[0].1, vec![1, 4]);
        assert_eq!(cursed[1].0 - cursed[0].0, CURSE_INTERVAL_TICKS);
        assert!(elder_curse_targets(&mut MobState::new(MobKind::Guardian, false), 1, [0.0; 3], &players).is_empty());
    }

    #[test]
    fn loot_is_prismarine_and_elder_adds_a_sponge() {
        let mut rng = StdRng::seed_from_u64(5);
        let mut saw_crystals = false;
        for _ in 0..100 {
            for s in roll_loot(MobKind::Guardian, &mut rng) {
                assert!([ITEM_PRISMARINE_SHARD, ITEM_COD, ITEM_PRISMARINE_CRYSTALS].contains(&s.item_id));
                saw_crystals |= s.item_id == ITEM_PRISMARINE_CRYSTALS;
            }
            assert!(roll_loot(MobKind::ElderGuardian, &mut rng).iter().any(|s| s.item_id == ITEM_WET_SPONGE));
        }
        assert!(saw_crystals);
        assert!(roll_loot(MobKind::Silverfish, &mut rng).is_empty());
        assert!(mobs::roll_loot(MobKind::ElderGuardian, &mut rng).iter().any(|s| s.item_id == ITEM_WET_SPONGE));
    }
}
