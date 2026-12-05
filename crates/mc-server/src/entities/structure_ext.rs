//! Overworld structure support for the [`EntityManager`]: villagers that live
//! in generated villages and monster spawners of dungeons. Child module of
//! `entities` so it can use the manager's private state.

use std::{
    collections::HashSet,
    sync::{Mutex, OnceLock},
};

use super::*;
use crate::{blk, blocks, nether_mobs, structures};

/// How far from a village a player must be for its villagers to be created.
const VILLAGE_ACTIVATION_RANGE: i32 = 80;

/// Chunk radius around a player in which ocean monuments get their guardians.
const MONUMENT_ACTIVATION_CHUNKS: i32 = 8;

/// `(manager address, village id)` of villages whose villagers were created.
fn populated() -> &'static Mutex<HashSet<(usize, (i32, i32))>> {
    static SET: OnceLock<Mutex<HashSet<(usize, (i32, i32))>>> = OnceLock::new();
    SET.get_or_init(|| Mutex::new(HashSet::new()))
}

/// `(manager address, bastion start chunk)` of bastions whose mobs were created.
fn populated_bastions() -> &'static Mutex<HashSet<(usize, (i32, i32))>> {
    static SET: OnceLock<Mutex<HashSet<(usize, (i32, i32))>>> = OnceLock::new();
    SET.get_or_init(|| Mutex::new(HashSet::new()))
}

impl EntityManager {
    /// Creates the villagers of villages near players (once per village and
    /// run; villagers that are already saved in the world are not duplicated)
    /// and ticks the monster spawners of dungeons.
    pub(super) fn run_structure_spawns(
        &self,
        players: &[crate::players::PlayerSnapshot],
        tick: u64,
        allow_monsters: bool,
    ) {
        let active: Vec<_> = players.iter().filter(|p| p.game_mode != 3).collect();
        if active.is_empty() {
            return;
        }
        if tick % 20 == 0 {
            self.populate_villages(&active);
        }
        if tick % 20 == 10 {
            self.populate_monuments(&active);
        }
        if tick % 20 == 10 && allow_monsters {
            self.populate_structure_mobs(&active);
        }
        self.run_dungeon_spawners(&active, allow_monsters);
    }

    /// Creates the piglins and hoglins of bastion remnants near Nether players (once per bastion
    /// and run; mobs saved in the world are not duplicated because a populated area is skipped
    /// when a piglin or hoglin already stands inside it).
    pub(super) fn populate_bastions(&self, nether_players: &[crate::players::PlayerSnapshot]) {
        let me = self as *const EntityManager as usize;
        for player in nether_players.iter().filter(|p| p.game_mode != 3) {
            for (id, mobs) in crate::worldgen::structure::dimstarts::bastion_mobs_near(player.x, player.z, 64.0) {
                if mobs.is_empty() || !populated_bastions().lock().unwrap_or_else(|e| e.into_inner()).insert((me, id)) {
                    continue;
                }
                let existing = {
                    let inner = self.lock();
                    inner
                        .entities
                        .values()
                        .filter(|e| {
                            e.dimension == Dimension::Nether
                                && matches!(&e.kind, EntityKind::Mob(m) if matches!(m.kind, MobKind::Piglin | MobKind::Hoglin))
                                && mobs.iter().any(|(_, at)| (e.pos[0] - at[0]).abs() < 24.0 && (e.pos[2] - at[2]).abs() < 24.0)
                        })
                        .count()
                };
                if existing > 0 {
                    continue;
                }
                for (kind, at) in mobs {
                    self.spawn_mob_in(Dimension::Nether, kind, at, true);
                }
            }
        }
    }

    /// Creates the elder guardians and guardians of ocean monuments near players (once per
    /// monument and run; guardians already saved in the world are not duplicated).
    fn populate_monuments(&self, players: &[&crate::players::PlayerSnapshot]) {
        use crate::worldgen::structure::monument;
        let me = self as *const EntityManager as usize;
        for player in players.iter().filter(|p| p.dimension == Dimension::Overworld) {
            let (cx, cz) = ((player.x.floor() as i32).div_euclid(16), (player.z.floor() as i32).div_euclid(16));
            for m in monument::monuments_near(cx, cz, MONUMENT_ACTIVATION_CHUNKS) {
                if !populated().lock().unwrap_or_else(|e| e.into_inner()).insert((me, (m.chunk.0, m.chunk.1 | 0x4000_0000))) {
                    continue;
                }
                let existing = {
                    let inner = self.lock();
                    inner
                        .entities
                        .values()
                        .filter(|e| {
                            e.dimension == Dimension::Overworld
                                && matches!(&e.kind, EntityKind::Mob(k) if crate::sea_mobs::is_guardian(k.kind))
                                && m.bbox.intersects_xz(e.pos[0].floor() as i32, e.pos[2].floor() as i32, e.pos[0].floor() as i32, e.pos[2].floor() as i32)
                        })
                        .count()
                };
                if existing > 0 {
                    continue;
                }
                for pos in &m.elders {
                    self.spawn_mob_in(Dimension::Overworld, MobKind::ElderGuardian, *pos, true);
                }
                for pos in &m.guardians {
                    self.spawn_mob_in(Dimension::Overworld, MobKind::Guardian, *pos, true);
                }
            }
        }
    }

    fn populate_villages(&self, players: &[&crate::players::PlayerSnapshot]) {
        let me = self as *const EntityManager as usize;
        for player in players {
            for village in structures::villages_near(player.x.floor() as i32, player.z.floor() as i32, VILLAGE_ACTIVATION_RANGE) {
                let id = structures::village_id(&village);
                if !populated().lock().unwrap_or_else(|e| e.into_inner()).insert((me, id)) {
                    continue;
                }
                let existing = {
                    let inner = self.lock();
                    inner
                        .entities
                        .values()
                        .filter(|e| {
                            e.dimension == Dimension::Overworld
                                && matches!(&e.kind, EntityKind::Mob(m) if m.kind == MobKind::Villager)
                                && village.contains_xz(e.pos[0].floor() as i32, e.pos[2].floor() as i32)
                        })
                        .count()
                };
                if existing > 0 {
                    continue;
                }
                for pos in village.villagers.iter().take(12) {
                    self.spawn_mob_in(Dimension::Overworld, MobKind::Villager, *pos, true);
                }
            }
        }
    }

    /// Creates the witches and illagers that live in swamp huts and woodland mansions near players
    /// (once per mob and run; a mob that is already standing in the structure is not duplicated).
    fn populate_structure_mobs(&self, players: &[&crate::players::PlayerSnapshot]) {
        static SPAWNED: OnceLock<Mutex<HashSet<(usize, &'static str, (i32, i32), usize)>>> = OnceLock::new();
        let spawned = SPAWNED.get_or_init(|| Mutex::new(HashSet::new()));
        let me = self as *const EntityManager as usize;
        for player in players {
            for (structure, chunk, index, name, pos) in
                structures::structure_mobs_near(player.x.floor() as i32, player.z.floor() as i32, VILLAGE_ACTIVATION_RANGE)
            {
                let Some(kind) = crate::illager_mobs::kind_of(name) else { continue };
                if !spawned.lock().unwrap_or_else(|e| e.into_inner()).insert((me, structure, chunk, index)) {
                    continue;
                }
                let exists = {
                    let inner = self.lock();
                    inner.entities.values().any(|e| {
                        e.dimension == Dimension::Overworld
                            && matches!(&e.kind, EntityKind::Mob(m) if m.kind == kind)
                            && (e.pos[0] - pos[0]).abs() < 12.0
                            && (e.pos[1] - pos[1]).abs() < 12.0
                            && (e.pos[2] - pos[2]).abs() < 12.0
                    })
                };
                if !exists {
                    self.spawn_mob_in(Dimension::Overworld, kind, pos, true);
                }
            }
        }
    }

    fn run_dungeon_spawners(&self, players: &[&crate::players::PlayerSnapshot], allow_monsters: bool) {
        let mut candidates: HashSet<([i32; 3], MobKind)> = HashSet::new();
        for player in players {
            for spot in structures::spawners_near(player.x, player.z, nether_mobs::SPAWNER_ACTIVATION_RANGE) {
                let d2 = (player.x - (f64::from(spot.pos[0]) + 0.5)).powi(2)
                    + (player.y - (f64::from(spot.pos[1]) + 0.5)).powi(2)
                    + (player.z - (f64::from(spot.pos[2]) + 0.5)).powi(2);
                if d2 <= nether_mobs::SPAWNER_ACTIVATION_RANGE * nether_mobs::SPAWNER_ACTIVATION_RANGE {
                    candidates.insert((spot.pos, spot.mob));
                }
            }
        }
        if candidates.is_empty() {
            return;
        }
        let spawner_state = blk!("spawner");
        let mut timers = self.spawner_timers.lock().unwrap_or_else(|e| e.into_inner());
        let mut rng = rand::thread_rng();
        let mut to_spawn: Vec<(MobKind, [f64; 3])> = Vec::new();
        for (pos, mob) in candidates {
            let intact = self
                .world
                .block_state_sync_in(Dimension::Overworld, pos[0], pos[1], pos[2])
                .is_ok_and(|s| s == spawner_state);
            if !intact {
                timers.remove(&pos);
                continue;
            }
            let timer = timers.entry(pos).or_default();
            let Some(attempts) = timer.tick(true, &mut rng) else {
                continue;
            };
            if !allow_monsters {
                continue;
            }
            let world = &self.world;
            let free = |x: i32, y: i32, z: i32| {
                world
                    .block_state_sync_in(Dimension::Overworld, x, y, z)
                    .is_ok_and(|s| s == blocks::AIR)
            };
            let mut nearby = {
                let inner = self.lock();
                inner
                    .entities
                    .values()
                    .filter(|e| {
                        e.dimension == Dimension::Overworld
                            && matches!(&e.kind, EntityKind::Mob(m) if m.kind == mob)
                            && (e.pos[0] - f64::from(pos[0])).abs() <= 8.0
                            && (e.pos[2] - f64::from(pos[2])).abs() <= 8.0
                            && (e.pos[1] - f64::from(pos[1])).abs() <= 4.0
                    })
                    .count()
            };
            for at in nether_mobs::spawner_positions(pos, attempts, &free, &mut rng) {
                if nearby >= nether_mobs::SPAWNER_MAX_NEARBY {
                    break;
                }
                to_spawn.push((mob, at));
                nearby += 1;
            }
        }
        drop(timers);
        for (mob, at) in to_spawn {
            self.spawn_mob_in(Dimension::Overworld, mob, at, false);
        }
    }
}
