//! Beds, sleeping, night-skip (`playersSleepingPercentage`), monster safety
//! checks, and bed respawn point resolution.

use mc_protocol::play;

use crate::{
    blocks,
    combat::DamageSource,
    entities::{EntityKind, EntityManager},
    game_state::{GameState, LevelState, TICKS_PER_DAY, WeatherKind},
    mobs,
    placement,
    players::{Packet, PlayerCommand, PlayerRegistry, PlayerSnapshot},
    text::Text,
    world::{Dimension, World},
};

/// Ticks a player sleeps before night skips (vanilla = 100 ticks / 5 s).
pub const SLEEP_SKIP_TICKS: u16 = 100;
/// Radius in blocks around the bed head checked for hostile mobs.
pub const MONSTER_CHECK_RADIUS: f64 = 8.0;
/// Explosion radius when a player tries to use a bed in the Nether (vanilla = 5.0).
pub const BED_EXPLOSION_RADIUS: f32 = 5.0;

pub const MSG_NOT_SAFE: &str = "block.minecraft.bed.not_safe";
pub const MSG_NO_SLEEP: &str = "block.minecraft.bed.no_sleep";
pub const MSG_OCCUPIED: &str = "block.minecraft.bed.occupied";
pub const MSG_SET_SPAWN: &str = "block.minecraft.set_spawn";
pub const MSG_SPAWN_NOT_VALID: &str = "block.minecraft.spawn.not_valid";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BedParts {
    pub head: (i32, i32, i32),
    pub foot: (i32, i32, i32),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SleepAttempt {
    NotABed,
    Exploded {
        head: (i32, i32, i32),
        foot: (i32, i32, i32),
    },
    Blocked {
        reason_key: &'static str,
        head: (i32, i32, i32),
        respawn_updated: bool,
    },
    Started {
        head: (i32, i32, i32),
        respawn_updated: bool,
    },
}

/// Whether `state` is any of the 16 colored bed blocks.
pub fn is_bed_state(state: u32) -> bool {
    blocks::by_state(state).is_some_and(|b| b.name.ends_with("_bed"))
}

/// Resolves the head and foot block positions for a bed block at `(x, y, z)` in the Overworld.
pub fn bed_parts(world: &World, x: i32, y: i32, z: i32) -> Option<BedParts> {
    bed_parts_in(world, Dimension::Overworld, x, y, z)
}

/// Resolves the head and foot block positions for a bed block at `(x, y, z)` in `dim`.
pub fn bed_parts_in(world: &World, dim: Dimension, x: i32, y: i32, z: i32) -> Option<BedParts> {
    let state = world.block_state_sync_in(dim, x, y, z).ok()?;
    let block = blocks::by_state(state)?;
    if !block.name.ends_with("_bed") {
        return None;
    }
    let facing = block.prop_value(state, "facing")?;
    let part = block.prop_value(state, "part")?;
    let (dx, _, dz) = placement::dir_offset(facing);
    let (head, foot) = if part == "head" {
        ((x, y, z), (x - dx, y, z - dz))
    } else {
        ((x + dx, y, z + dz), (x, y, z))
    };
    Some(BedParts { head, foot })
}

/// Vanilla sleeping time check: night or thunderstorm.
pub fn can_sleep_now(level: &LevelState) -> bool {
    if level.weather.thundering {
        return true;
    }
    let day_time = level.day_time();
    if level.weather.raining {
        (12_010..=23_991).contains(&day_time)
    } else {
        (12_542..=23_459).contains(&day_time)
    }
}

/// Returns `true` if any living hostile mob is within 8 blocks of `head`.
pub fn monsters_nearby(entities: &EntityManager, head: (i32, i32, i32)) -> bool {
    let center = [
        f64::from(head.0) + 0.5,
        f64::from(head.1) + 0.5,
        f64::from(head.2) + 0.5,
    ];
    entities.nearby(center, MONSTER_CHECK_RADIUS).into_iter().any(|e| {
        !entities.is_dying(e.id) && matches!(e.kind, EntityKind::Mob(ref m) if m.kind.is_hostile())
    })
}

/// Evaluates whether enough online non-spectator players are sleeping according
/// to the `playersSleepingPercentage` game rule.
pub fn enough_players_sleeping(players: &[PlayerSnapshot], sleeping_percentage: i64) -> bool {
    if sleeping_percentage > 100 {
        return false;
    }
    let mut eligible = 0_usize;
    let mut sleeping = 0_usize;
    for p in players {
        if p.game_mode == 3 {
            continue;
        }
        eligible += 1;
        if p.sleeping.is_some() {
            sleeping += 1;
        }
    }
    if eligible == 0 || sleeping == 0 {
        return false;
    }
    if sleeping_percentage <= 0 {
        return sleeping >= 1;
    }
    let required = (eligible * sleeping_percentage as usize).div_ceil(100).max(1);
    sleeping >= required
}

/// Returns the tick timestamp of the next morning (`day_time == 0`).
pub fn next_morning_time(time_of_day: i64) -> i64 {
    (time_of_day.div_euclid(TICKS_PER_DAY) + 1) * TICKS_PER_DAY
}

/// Sets the `occupied` property on both halves of the bed at `head` (when still present)
/// and broadcasts the block updates.
pub fn set_bed_occupied(
    world: &World,
    players: &PlayerRegistry,
    head: (i32, i32, i32),
    occupied: bool,
) {
    let Some(parts) = bed_parts(world, head.0, head.1, head.2) else {
        return;
    };
    let val = if occupied { "true" } else { "false" };
    let mut changes = Vec::new();
    for pos in [parts.head, parts.foot] {
        if let Ok(state) = world.block_state_sync(pos.0, pos.1, pos.2) {
            if let Some(block) = blocks::by_state(state).filter(|b| b.name.ends_with("_bed")) {
                let updated = block.with_prop(state, "occupied", val);
                if updated != state && world.set_block_sync(pos.0, pos.1, pos.2, updated).is_ok() {
                    changes.push((pos.0, pos.1, pos.2, updated));
                }
            }
        }
    }
    if !changes.is_empty() {
        players.broadcast_block_changes(&changes, None);
    }
}

/// Handles a player right-clicking `(x, y, z)` in the Overworld.
#[allow(dead_code, clippy::too_many_arguments)]
pub fn try_use_bed(
    world: &World,
    players: &PlayerRegistry,
    entities: &EntityManager,
    game: &GameState,
    current_respawn: Option<(i32, i32, i32)>,
    x: i32,
    y: i32,
    z: i32,
) -> SleepAttempt {
    try_use_bed_in(
        world,
        Dimension::Overworld,
        players,
        entities,
        game,
        current_respawn,
        x,
        y,
        z,
    )
}

/// Handles a player right-clicking `(x, y, z)` in `dim`.
/// In the Nether, using a bed removes it and causes a radius-5 explosion!
#[allow(clippy::too_many_arguments)]
pub fn try_use_bed_in(
    world: &World,
    dim: Dimension,
    players: &PlayerRegistry,
    entities: &EntityManager,
    game: &GameState,
    current_respawn: Option<(i32, i32, i32)>,
    x: i32,
    y: i32,
    z: i32,
) -> SleepAttempt {
    let Some(parts) = bed_parts_in(world, dim, x, y, z) else {
        return SleepAttempt::NotABed;
    };
    let head = parts.head;
    if dim.is_nether() {
        let mut removed = Vec::new();
        for pos in [parts.head, parts.foot] {
            if world.set_block_sync_in(dim, pos.0, pos.1, pos.2, blocks::AIR).is_ok() {
                removed.push((pos.0, pos.1, pos.2, blocks::AIR));
            }
        }
        if !removed.is_empty() {
            players.broadcast_block_changes_in(dim, &removed, None);
        }
        let center = [
            f64::from(head.0) + 0.5,
            f64::from(head.1) + 0.5,
            f64::from(head.2) + 0.5,
        ];
        mobs::explode_in_dimension(
            dim,
            center,
            BED_EXPLOSION_RADIUS,
            world,
            players,
            game.difficulty(),
            true,
            DamageSource::BadRespawnPoint,
            None,
        );
        return SleepAttempt::Exploded {
            head: parts.head,
            foot: parts.foot,
        };
    }

    let respawn_updated = current_respawn != Some(head);
    let level = game.snapshot();

    let occupied_by_other = players
        .list_in(dim)
        .iter()
        .any(|p| p.sleeping == Some(head));
    if occupied_by_other {
        return SleepAttempt::Blocked {
            reason_key: MSG_OCCUPIED,
            head,
            respawn_updated,
        };
    }
    if !can_sleep_now(&level) {
        return SleepAttempt::Blocked {
            reason_key: MSG_NO_SLEEP,
            head,
            respawn_updated,
        };
    }
    if monsters_nearby(entities, head) {
        return SleepAttempt::Blocked {
            reason_key: MSG_NOT_SAFE,
            head,
            respawn_updated,
        };
    }
    SleepAttempt::Started {
        head,
        respawn_updated,
    }
}

/// If enough online non-spectator players in the Overworld are sleeping during
/// night/thunder, skips time to next morning, clears weather, and wakes all sleeping players.
pub fn try_skip_night(players: &PlayerRegistry, game: &GameState) -> bool {
    let level = game.snapshot();
    if !can_sleep_now(&level) {
        return false;
    }
    let list = players.list_in(Dimension::Overworld);
    if !enough_players_sleeping(&list, level.rules.players_sleeping_percentage()) {
        return false;
    }
    game.set_time(next_morning_time(level.time_of_day));
    if level.weather.raining || level.weather.thundering {
        game.set_weather(WeatherKind::Clear, None);
    }
    for player in list {
        if player.sleeping.is_some() {
            players.send_command(player.entity_id, PlayerCommand::WakeUp);
        }
    }
    true
}

/// Resolves a safe respawn position at a bed head if the bed still exists in `world`.
/// Returns `None` if the bed block was broken (caller should use world spawn).
pub fn find_respawn_position(world: &World, head: (i32, i32, i32)) -> Option<[f64; 3]> {
    let state = world.block_state_sync(head.0, head.1, head.2).ok()?;
    if !is_bed_state(state) {
        return None;
    }
    const OFFSETS: &[(i32, i32)] = &[
        (1, 0),
        (-1, 0),
        (0, 1),
        (0, -1),
        (1, 1),
        (1, -1),
        (-1, 1),
        (-1, -1),
    ];
    for &(dx, dz) in OFFSETS {
        let (x, y, z) = (head.0 + dx, head.1, head.2 + dz);
        let feet = world.block_state_sync(x, y, z).ok().is_some_and(|s| !blocks::is_solid(s));
        let above = world.block_state_sync(x, y + 1, z).ok().is_some_and(|s| !blocks::is_solid(s));
        let floor = world.block_state_sync(x, y - 1, z).ok().is_some_and(blocks::is_solid);
        if feet && above && floor {
            return Some([f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5]);
        }
    }
    Some([
        f64::from(head.0) + 0.5,
        f64::from(head.1) + 0.6,
        f64::from(head.2) + 0.5,
    ])
}

/// Encodes a translated action bar message (`System Chat` `0x77` with `action_bar = true`).
pub fn action_bar_translate(key: &str) -> Packet {
    let nbt = Text::translate(key, vec![]).to_nbt();
    Packet::new(
        play::SERVER_SYSTEM_CHAT_ID,
        play::encode_system_chat_nbt(&nbt, true),
    )
}

/// Encodes a translated chat message (`System Chat` `0x77` with `action_bar = false`).
pub fn chat_translate(key: &str) -> Packet {
    let nbt = Text::translate(key, vec![]).to_nbt();
    Packet::new(
        play::SERVER_SYSTEM_CHAT_ID,
        play::encode_system_chat_nbt(&nbt, false),
    )
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use uuid::Uuid;

    use super::*;
    use crate::{
        config::WorldConfig,
        game_state::LevelState,
        mobs::MobKind,
        players::JoinInfo,
    };

    fn test_world() -> (Arc<World>, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("rustmc-beds-{}", rand::random::<u64>()));
        let world = Arc::new(
            World::open(WorldConfig {
                path: dir.clone(),
                ..WorldConfig::default()
            })
            .unwrap(),
        );
        (world, dir)
    }

    fn place_bed(world: &World, x: i32, y: i32, z: i32) -> (i32, i32, i32) {
        let bed = blocks::by_name("red_bed").unwrap();
        let foot = bed.state_with(&[("facing", "north"), ("part", "foot"), ("occupied", "false")]);
        let head = bed.state_with(&[("facing", "north"), ("part", "head"), ("occupied", "false")]);
        world.set_block_sync(x, y, z, foot).unwrap();
        world.set_block_sync(x, y, z - 1, head).unwrap();
        (x, y, z - 1)
    }

    fn join_player(
        reg: &PlayerRegistry,
        name: &str,
        seed: u128,
        game_mode: u8,
    ) -> (i32, crate::players::CommandReceiver) {
        let id = reg.allocate_entity_id();
        let (_pkt, cmd) = reg
            .join_with_commands(
                JoinInfo {
                    entity_id: id,
                    uuid: Uuid::from_u128(seed),
                    username: name.into(),
                    properties: Vec::new(),
                    game_mode,
                    x: 0.0,
                    y: 65.0,
                    z: 0.0,
                    yaw: 0.0,
                    pitch: 0.0,
                },
                None,
            )
            .unwrap();
        (id, cmd)
    }

    #[test]
    fn sleep_time_and_percentage_rules() {
        let mut level = LevelState::default();
        level.time_of_day = 6_000; // noon
        assert!(!can_sleep_now(&level));
        level.weather.set(WeatherKind::Thunder, 1000);
        assert!(can_sleep_now(&level));
        level.weather.set(WeatherKind::Clear, 1000);
        level.time_of_day = 13_000; // night
        assert!(can_sleep_now(&level));

        assert_eq!(next_morning_time(13_000), 24_000);
        assert_eq!(next_morning_time(37_000), 48_000);

        let reg = PlayerRegistry::new();
        let (a, _cmd_a) = join_player(&reg, "Alice", 1, 0);
        let (b, _cmd_b) = join_player(&reg, "Bob", 2, 0);
        let (_spec, _cmd_s) = join_player(&reg, "Spec", 3, 3);

        // Nobody sleeping.
        assert!(!enough_players_sleeping(&reg.list(), 100));

        // 1 of 2 eligible sleeping: passes 50% and 0%, fails 100%.
        reg.set_sleeping(a, Some((0, 65, 0)));
        assert!(!enough_players_sleeping(&reg.list(), 100));
        assert!(enough_players_sleeping(&reg.list(), 50));
        assert!(enough_players_sleeping(&reg.list(), 0));
        assert!(!enough_players_sleeping(&reg.list(), 101));

        // Both non-spectator players sleeping: passes 100% (spectator ignored).
        reg.set_sleeping(b, Some((2, 65, 0)));
        assert!(enough_players_sleeping(&reg.list(), 100));
    }

    #[test]
    fn night_skip_advances_morning_clears_weather_and_wakes_players() {
        let reg = PlayerRegistry::new();
        let (a, mut cmd_a) = join_player(&reg, "Alice", 1, 0);
        let game = GameState::in_memory(LevelState {
            time_of_day: 14_000,
            ..LevelState::default()
        });
        game.set_weather(WeatherKind::Thunder, Some(2000));

        assert!(!try_skip_night(&reg, &game));
        reg.set_sleeping(a, Some((5, 65, 5)));
        assert!(try_skip_night(&reg, &game));

        let snap = game.snapshot();
        assert_eq!(snap.time_of_day, 24_000);
        assert_eq!(snap.weather.kind(), WeatherKind::Clear);
        assert!(matches!(cmd_a.try_recv().unwrap(), PlayerCommand::WakeUp));
    }

    #[test]
    fn monster_check_and_respawn_at_bed_or_fallback() {
        let (world, dir) = test_world();
        let reg = Arc::new(PlayerRegistry::new());
        let game = GameState::in_memory(LevelState {
            time_of_day: 14_000,
            ..LevelState::default()
        });
        let entities = EntityManager::with_game(reg.clone(), world.clone(), game.clone());

        // Terrain is not flat: put the bed on the column's surface and clear the space around it.
        let by = crate::terrain::column(0, 0).height + 1;
        for dx in -2..=5 {
            for dy in 0..3 {
                world.set_block_sync(dx, by + dy, 0, blocks::AIR).unwrap();
                world.set_block_sync(dx, by + dy, 1, blocks::AIR).unwrap();
            }
        }
        let head = place_bed(&world, 0, by, 0);
        // Clicking the foot resolves to the head block.
        assert_eq!(
            try_use_bed(&world, &reg, &entities, &game, None, 0, by, 0),
            SleepAttempt::Started {
                head,
                respawn_updated: true,
            }
        );

        // Passive mob nearby is fine; hostile mob within 8 blocks blocks with not_safe.
        entities.spawn_mob(MobKind::Sheep, [2.0, f64::from(by), 0.0], true);
        assert!(matches!(
            try_use_bed(&world, &reg, &entities, &game, Some(head), 0, by, 0),
            SleepAttempt::Started { respawn_updated: false, .. }
        ));
        entities.spawn_mob(MobKind::Zombie, [4.0, f64::from(by), 0.0], true);
        assert_eq!(
            try_use_bed(&world, &reg, &entities, &game, Some(head), 0, by, 0),
            SleepAttempt::Blocked {
                reason_key: MSG_NOT_SAFE,
                head,
                respawn_updated: false,
            }
        );

        // Respawn at bed when intact, None when broken.
        let pos = find_respawn_position(&world, head).expect("bed exists");
        assert!((pos[1] - f64::from(by)).abs() <= 1.0);
        world.set_block_sync(head.0, head.1, head.2, blocks::AIR).unwrap();
        assert!(find_respawn_position(&world, head).is_none());

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn using_a_bed_in_the_nether_explodes_and_damages_nether_players_only() {
        let (world, dir) = test_world();
        let reg = Arc::new(PlayerRegistry::new());
        let game = GameState::in_memory(LevelState::default());
        let entities = EntityManager::with_game(reg.clone(), world.clone(), game.clone());

        // Place a bed on netherrack in the Nether.
        world
            .set_block_sync_in(Dimension::Nether, 0, 150, 0, blocks::NETHERRACK)
            .unwrap();
        world
            .set_block_sync_in(Dimension::Nether, 0, 150, -1, blocks::NETHERRACK)
            .unwrap();
        let bed = blocks::by_name("red_bed").unwrap();
        let foot = bed.state_with(&[("facing", "north"), ("part", "foot"), ("occupied", "false")]);
        let head = bed.state_with(&[("facing", "north"), ("part", "head"), ("occupied", "false")]);
        world.set_block_sync_in(Dimension::Nether, 0, 151, 0, foot).unwrap();
        world.set_block_sync_in(Dimension::Nether, 0, 151, -1, head).unwrap();

        let n_id = reg.allocate_entity_id();
        let (mut n_pkt, mut n_cmd) = reg
            .join_with_commands_in(
                JoinInfo {
                    entity_id: n_id,
                    uuid: Uuid::from_u128(501),
                    username: "NetherPlayer".into(),
                    properties: Vec::new(),
                    game_mode: 0,
                    x: 1.5,
                    y: 151.0,
                    z: 0.5,
                    yaw: 0.0,
                    pitch: 0.0,
                },
                Dimension::Nether,
                None,
            )
            .unwrap();
        let ow_id = reg.allocate_entity_id();
        let (mut ow_pkt, mut ow_cmd) = reg
            .join_with_commands_in(
                JoinInfo {
                    entity_id: ow_id,
                    uuid: Uuid::from_u128(502),
                    username: "OverworldPlayer".into(),
                    properties: Vec::new(),
                    game_mode: 0,
                    x: 1.5,
                    y: 151.0,
                    z: 0.5,
                    yaw: 0.0,
                    pitch: 0.0,
                },
                Dimension::Overworld,
                None,
            )
            .unwrap();
        while n_pkt.try_recv().is_ok() {}
        while ow_pkt.try_recv().is_ok() {}

        let result = try_use_bed_in(&world, Dimension::Nether, &reg, &entities, &game, None, 0, 151, 0);
        assert_eq!(
            result,
            SleepAttempt::Exploded {
                head: (0, 151, -1),
                foot: (0, 151, 0),
            }
        );
        // Bed and nearby netherrack destroyed.
        assert_eq!(world.block_state_sync_in(Dimension::Nether, 0, 151, 0).unwrap(), blocks::AIR);
        assert_eq!(world.block_state_sync_in(Dimension::Nether, 0, 150, 0).unwrap(), blocks::AIR);

        // Nether player receives explosion packet & damage; Overworld player gets neither.
        let mut saw_explosion = false;
        while let Ok(p) = n_pkt.try_recv() {
            if p.id == play::SERVER_EXPLOSION_ID {
                saw_explosion = true;
            }
        }
        assert!(saw_explosion);
        assert!(matches!(
            n_cmd.try_recv().unwrap(),
            PlayerCommand::Damage {
                source: DamageSource::BadRespawnPoint,
                ..
            }
        ));
        assert!(ow_pkt.try_recv().is_err());
        assert!(ow_cmd.try_recv().is_err());

        let _ = std::fs::remove_dir_all(dir);
    }
}
