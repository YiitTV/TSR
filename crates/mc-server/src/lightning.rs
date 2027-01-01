#![allow(dead_code)]

//! Lightning during thunderstorms: target selection (lightning rods, exposed entities, the
//! highest block), the `lightning_bolt` entity packets, fire, entity damage and conversions
//! (pig -> zombified piglin, villager -> witch, creeper -> charged creeper), rod powering and
//! cleaning of copper oxidation.

use std::{
    collections::HashSet,
    sync::{Mutex, OnceLock},
};

use mc_protocol::{codec::PacketWriter, play};
use rand::Rng;
use uuid::Uuid;

use crate::{
    combat::DamageSource,
    entities::{EntityKind, EntityManager},
    farming::*,
    game_state::{Difficulty, GameState},
    mobs::MobKind,
    players::{Packet, PlayerCommand, PlayerRegistry},
    random_ticks::{self, PassResult, PassRules, apply_acts, with_live_env},
    world::{Dimension, World},
    worldgen::features::data as wd,
};

/// `lightning_bolt` in the entity type registry (`entities.json`).
pub const LIGHTNING_ENTITY_TYPE: i32 = 77;
/// Vanilla per-chunk chance denominator of a strike each tick during thunder.
pub const STRIKE_ODDS: u32 = 100_000;
/// Damage dealt to entities hit by a bolt.
pub const BOLT_DAMAGE: f32 = 5.0;
/// Ticks a struck lightning rod stays powered.
pub const ROD_POWER_TICKS: u64 = 8;
/// Sound category id of weather (`SoundSource.WEATHER`).
const SOUND_WEATHER: i32 = 3;
/// Entity metadata: creeper `is_powered` (index 17, boolean serializer 8).
const META_CREEPER_POWERED: u8 = 17;
const SERIALIZER_BOOLEAN: i32 = 8;

struct Pending {
    removals: Vec<(u64, Dimension, i32)>,
    rod_resets: Vec<(u64, Dimension, Pos)>,
}

fn pending() -> &'static Mutex<Pending> {
    static P: OnceLock<Mutex<Pending>> = OnceLock::new();
    P.get_or_init(|| Mutex::new(Pending { removals: vec![], rod_resets: vec![] }))
}

fn charged() -> &'static Mutex<HashSet<i32>> {
    static C: OnceLock<Mutex<HashSet<i32>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashSet::new()))
}

/// Whether the creeper entity was charged by lightning.
pub fn is_charged(entity_id: i32) -> bool {
    charged().lock().unwrap_or_else(|e| e.into_inner()).contains(&entity_id)
}

/// Explosion radius of a creeper (charged creepers explode twice as strong).
pub fn creeper_radius(entity_id: i32, base: f32) -> f32 {
    if is_charged(entity_id) { base * 2.0 } else { base }
}

pub fn forget_entity(entity_id: i32) {
    charged().lock().unwrap_or_else(|e| e.into_inner()).remove(&entity_id);
}

/// Entity Metadata packet marking a creeper as powered.
pub fn encode_powered_metadata(entity_id: i32, powered: bool) -> Vec<u8> {
    let mut w = PacketWriter::new();
    w.put_varint(entity_id);
    w.put_u8(META_CREEPER_POWERED);
    w.put_varint(SERIALIZER_BOOLEAN);
    w.put_bool(powered);
    w.put_u8(0xff);
    w.into_inner()
}

/// Spawn Entity packet of a lightning bolt.
pub fn encode_bolt_spawn(entity_id: i32, uuid: Uuid, pos: [f64; 3]) -> Vec<u8> {
    crate::entities::encode_spawn_entity_with_data(entity_id, uuid, LIGHTNING_ENTITY_TYPE, pos, [0.0; 3], 0.0, 0.0, 0)
}

/// What a mob becomes when struck (vanilla `thunderHit` overrides).
pub fn conversion_for(kind: MobKind, difficulty: Difficulty) -> Option<MobKind> {
    match kind {
        MobKind::Pig => Some(MobKind::ZombifiedPiglin),
        MobKind::Villager if difficulty != Difficulty::Peaceful => Some(MobKind::Witch),
        _ => None,
    }
}

/// Fire placement of a strike (`LightningBolt.spawnFire`): the struck block plus `extra` random
/// neighbors, each only when air with a valid fire location.
pub fn fire_acts(
    world: &World,
    dim: Dimension,
    pos: Pos,
    extra: u32,
    rng: &mut impl Rng,
) -> Vec<(Pos, u32)> {
    let mut out = vec![];
    let mut try_at = |p: Pos| {
        if let Some(state) = crate::fire::ignition_state(world, dim, p) {
            out.push((p, state));
        }
    };
    try_at(pos);
    for _ in 0..extra {
        try_at((pos.0 + rng.gen_range(0..3) - 1, pos.1 + rng.gen_range(0..3) - 1, pos.2 + rng.gen_range(0..3) - 1));
    }
    out
}

/// Y of the first block (from the top) that blocks motion or holds fluid, plus one.
pub fn surface_y(world: &World, dim: Dimension, x: i32, z: i32) -> i32 {
    let mut y = dim.max_y() - 1;
    while y >= dim.min_y() {
        let s = world.block_state_sync_in(dim, x, y, z).unwrap_or(0);
        if wd::flags(s) & (wd::F_SOLID | wd::F_WATER | wd::F_LAVA | wd::F_WATERLOGGED) != 0 {
            return y + 1;
        }
        y -= 1;
    }
    dim.min_y()
}

/// The closest exposed lightning rod within 128 blocks, in vanilla `findLightningRod` terms.
pub fn find_rod(world: &World, dim: Dimension, x: i32, z: i32) -> Option<Pos> {
    let mut best: Option<(i64, Pos)> = None;
    for (rx, ry, rz, _) in world.find_modified_blocks_in_radius(dim, x, z, 128, |s| nm(s) == "lightning_rod") {
        if ry != surface_y(world, dim, rx, rz) - 1 {
            continue;
        }
        let d = i64::from(rx - x).pow(2) + i64::from(rz - z).pow(2);
        if best.is_none_or(|(bd, _)| d < bd) {
            best = Some((d, (rx, ry, rz)));
        }
    }
    best.map(|(_, p)| p)
}

/// `ServerLevel.findLightningTargetAround`: rod, else a living entity out in the open, else the
/// highest block of the column. Returns the position of the bolt.
pub fn find_target(
    world: &World,
    players: &PlayerRegistry,
    entities: &EntityManager,
    dim: Dimension,
    x: i32,
    z: i32,
    rng: &mut impl Rng,
) -> Pos {
    let top = surface_y(world, dim, x, z);
    if let Some(rod) = find_rod(world, dim, x, z) {
        return (rod.0, rod.1 + 1, rod.2);
    }
    let mut exposed: Vec<Pos> = vec![];
    let sees_sky = |p: Pos| p.1 >= dim.min_y() && p.1 < dim.max_y() && world.sky_light_sync_in(dim, p.0, p.1, p.2) >= 15;
    for pl in players.list_in(dim) {
        if pl.game_mode == 3 {
            continue;
        }
        let p = (pl.x.floor() as i32, pl.y.floor() as i32, pl.z.floor() as i32);
        if (p.0 - x).abs() <= 3 && (p.2 - z).abs() <= 3 && sees_sky(p) {
            exposed.push(p);
        }
    }
    for e in entities.nearby_in(dim, [f64::from(x) + 0.5, f64::from(top), f64::from(z) + 0.5], 6.0) {
        if !matches!(e.kind, EntityKind::Mob(_)) || e.health <= 0.0 {
            continue;
        }
        let p = (e.pos[0].floor() as i32, e.pos[1].floor() as i32, e.pos[2].floor() as i32);
        if (p.0 - x).abs() <= 3 && (p.2 - z).abs() <= 3 && sees_sky(p) {
            exposed.push(p);
        }
    }
    if !exposed.is_empty() {
        return exposed[rng.gen_range(0..exposed.len())];
    }
    if top == dim.min_y() {
        return (x, top + 2, z);
    }
    (x, top, z)
}

fn weather_sound(players: &PlayerRegistry, dim: Dimension, name: &str, pos: [f64; 3], volume: f32, pitch: f32) {
    let payload = play::encode_sound_effect(name, SOUND_WEATHER, pos[0], pos[1], pos[2], volume, pitch, rand::random());
    players.broadcast_in_dimension(dim, Packet::new(play::SERVER_SOUND_EFFECT_ID, payload), None);
}

/// Carries out a lightning strike at block position `pos` (the bolt's position; the struck block
/// is the one below). `visual_only` skips damage and fire.
#[allow(clippy::too_many_arguments)]
pub fn strike(
    world: &World,
    players: &PlayerRegistry,
    entities: &EntityManager,
    game: &GameState,
    dim: Dimension,
    pos: Pos,
    visual_only: bool,
    now_tick: u64,
    rng: &mut impl Rng,
) {
    let level = game.snapshot();
    let bolt_pos = [f64::from(pos.0) + 0.5, f64::from(pos.1), f64::from(pos.2) + 0.5];
    let bolt_id = players.allocate_entity_id();
    players.broadcast_in_dimension(
        dim,
        Packet::new(play::SERVER_SPAWN_ENTITY_ID, encode_bolt_spawn(bolt_id, Uuid::from_u128(rand::random()), bolt_pos)),
        None,
    );
    let flashes = rng.gen_range(0..3) + 1;
    pending().lock().unwrap_or_else(|e| e.into_inner()).removals.push((now_tick + 4 + 2 * flashes as u64, dim, bolt_id));
    weather_sound(players, dim, "minecraft:entity.lightning_bolt.thunder", bolt_pos, 10000.0, 0.8 + rng.r#gen::<f32>() * 0.2);
    weather_sound(players, dim, "minecraft:entity.lightning_bolt.impact", bolt_pos, 2.0, 0.5 + rng.r#gen::<f32>() * 0.2);

    let rules = PassRules::from_level(&level);
    let strike_pos = (pos.0, pos.1 - 1, pos.2);
    let mut result = PassResult::default();

    // Fire, rods and oxidation (life == 2 in vanilla).
    if !visual_only && level.rules.do_fire_tick() && matches!(level.difficulty, Difficulty::Normal | Difficulty::Hard) {
        let acts: Vec<Act> = fire_acts(world, dim, pos, 4, rng).into_iter().map(|(p, s)| Act::Set(p, s)).collect();
        apply_acts(world, dim, acts, &mut result);
    }
    let struck = world.block_state_sync_in(dim, strike_pos.0, strike_pos.1, strike_pos.2).unwrap_or(0);
    if nm(struck) == "lightning_rod" {
        let powered = pset_bool(struck, "powered", true);
        apply_acts(world, dim, vec![Act::Set(strike_pos, powered)], &mut result);
        pending().lock().unwrap_or_else(|e| e.into_inner()).rod_resets.push((now_tick + ROD_POWER_TICKS, dim, strike_pos));
    }
    let clean = with_live_env(world, dim, &rules, |env| random_ticks::clear_copper_on_lightning(env, strike_pos, rng));
    apply_acts(world, dim, clean, &mut result);
    if !result.changes.is_empty() {
        players.broadcast_block_changes_in(dim, &result.changes, None);
    }
    if visual_only {
        return;
    }

    // Entities within 3 blocks horizontally, 3 below and 9 above.
    for pl in players.list_in(dim) {
        if pl.game_mode == 1 || pl.game_mode == 3 {
            continue;
        }
        if (pl.x - bolt_pos[0]).abs() <= 3.0 && (pl.z - bolt_pos[2]).abs() <= 3.0 && pl.y >= bolt_pos[1] - 3.0 && pl.y <= bolt_pos[1] + 9.0 {
            players.send_command(pl.entity_id, PlayerCommand::Ignite { ticks: 160 });
            players.send_command(
                pl.entity_id,
                PlayerCommand::Damage { amount: BOLT_DAMAGE, source: DamageSource::Lightning, attacker: None, knockback: vec![] },
            );
        }
    }
    for e in entities.nearby_in(dim, bolt_pos, 9.5) {
        let EntityKind::Mob(ref mob) = e.kind else { continue };
        if e.health <= 0.0
            || (e.pos[0] - bolt_pos[0]).abs() > 3.0
            || (e.pos[2] - bolt_pos[2]).abs() > 3.0
            || e.pos[1] < bolt_pos[1] - 3.0
            || e.pos[1] > bolt_pos[1] + 9.0
        {
            continue;
        }
        if let Some(to) = conversion_for(mob.kind, level.difficulty) {
            entities.remove(e.id);
            entities.spawn_mob_in(dim, to, e.pos, true);
            continue;
        }
        if mob.kind == MobKind::Creeper {
            charged().lock().unwrap_or_else(|e| e.into_inner()).insert(e.id);
            players.broadcast_in_dimension(
                dim,
                Packet::new(play::SERVER_ENTITY_METADATA_ID, encode_powered_metadata(e.id, true)),
                None,
            );
            continue;
        }
        entities.damage(e.id, BOLT_DAMAGE);
    }
}

/// Per-tick lightning: random strikes in thunderstorms around players, bolt entity removal and
/// lightning rod reset.
pub fn tick(
    world: &World,
    players: &PlayerRegistry,
    entities: &EntityManager,
    game: &GameState,
    now_tick: u64,
    chunks: &HashSet<(i32, i32)>,
    rng: &mut impl Rng,
) {
    // Expire bolts and reset rods.
    let (removals, resets) = {
        let mut p = pending().lock().unwrap_or_else(|e| e.into_inner());
        let (due_r, keep_r): (Vec<_>, Vec<_>) = p.removals.drain(..).partition(|(t, _, _)| *t <= now_tick);
        p.removals = keep_r;
        let (due_s, keep_s): (Vec<_>, Vec<_>) = p.rod_resets.drain(..).partition(|(t, _, _)| *t <= now_tick);
        p.rod_resets = keep_s;
        (due_r, due_s)
    };
    for (_, dim, id) in removals {
        players.broadcast_in_dimension(dim, Packet::new(play::SERVER_ENTITY_DESTROY_ID, play::encode_remove_entities(&[id])), None);
    }
    for (_, dim, pos) in resets {
        let s = world.block_state_sync_in(dim, pos.0, pos.1, pos.2).unwrap_or(0);
        if nm(s) == "lightning_rod" && pbool(s, "powered") {
            if world.set_block_sync_in(dim, pos.0, pos.1, pos.2, pset_bool(s, "powered", false)).is_ok() {
                players.broadcast_block_changes_in(dim, &[(pos.0, pos.1, pos.2, pset_bool(s, "powered", false))], None);
            }
        }
    }

    let level = game.snapshot();
    if !(level.weather.raining && level.weather.thundering) {
        return;
    }
    for &(cx, cz) in chunks {
        if rng.gen_range(0..STRIKE_ODDS) != 0 {
            continue;
        }
        let (x, z) = (cx * 16 + rng.gen_range(0..16), cz * 16 + rng.gen_range(0..16));
        let pos = find_target(world, players, entities, Dimension::Overworld, x, z, rng);
        strike(world, players, entities, game, Dimension::Overworld, pos, false, now_tick, rng);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blocks;

    #[test]
    fn bolt_spawn_packet_layout() {
        let p = encode_bolt_spawn(7, Uuid::nil(), [1.5, 64.0, -2.5]);
        // id(1) uuid(16) type(1) xyz(24) vel(1) pitch/yaw/head(3) data(1)
        assert_eq!(p.len(), 1 + 16 + 1 + 24 + 1 + 3 + 1);
        assert_eq!(p[0], 7);
        assert_eq!(p[17], LIGHTNING_ENTITY_TYPE as u8);
    }

    #[test]
    fn powered_metadata_layout() {
        let m = encode_powered_metadata(5, true);
        assert_eq!(m, vec![5, META_CREEPER_POWERED, SERIALIZER_BOOLEAN as u8, 1, 0xff]);
    }

    #[test]
    fn conversions() {
        assert_eq!(conversion_for(MobKind::Pig, Difficulty::Normal), Some(MobKind::ZombifiedPiglin));
        assert_eq!(conversion_for(MobKind::Villager, Difficulty::Normal), Some(MobKind::Witch));
        assert_eq!(conversion_for(MobKind::Villager, Difficulty::Peaceful), None);
        assert_eq!(conversion_for(MobKind::Cow, Difficulty::Hard), None);
    }

    #[test]
    fn charged_creepers_double_the_blast() {
        charged().lock().unwrap().insert(9001);
        assert_eq!(creeper_radius(9001, 3.0), 6.0);
        assert_eq!(creeper_radius(9002, 3.0), 3.0);
        forget_entity(9001);
        assert_eq!(creeper_radius(9001, 3.0), 3.0);
    }

    #[test]
    fn rods_attract_strikes_and_fire_needs_air() {
        let dir = std::env::temp_dir().join(format!("tsr-bolt-{}", rand::random::<u64>()));
        let world = World::open(crate::config::WorldConfig { path: dir.clone(), ..Default::default() }).unwrap();
        let dim = Dimension::Overworld;
        // A rod on a high platform far above the terrain.
        let y = 250;
        world.set_block_sync_in(dim, 40, y, 40, blocks::STONE).unwrap();
        world.set_block_sync_in(dim, 40, y + 1, 40, st("lightning_rod", &[("facing", "up")])).unwrap();
        assert_eq!(find_rod(&world, dim, 30, 30), Some((40, y + 1, 40)));
        assert_eq!(find_rod(&world, dim, 400, 400), None);
        // Covered rods are ignored.
        world.set_block_sync_in(dim, 40, y + 2, 40, blocks::STONE).unwrap();
        assert_eq!(find_rod(&world, dim, 30, 30), None);
        world.set_block_sync_in(dim, 40, y + 2, 40, 0).unwrap();
        // Fire appears on air with a flammable-or-solid base.
        let mut rng = rand::thread_rng();
        let fires = fire_acts(&world, dim, (40, y + 1, 41), 0, &mut rng);
        assert!(fires.is_empty() || nm(fires[0].1).contains("fire"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
