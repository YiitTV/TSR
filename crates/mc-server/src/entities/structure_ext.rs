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

/// `(manager address, village id)` of villages whose villagers were created.
fn populated() -> &'static Mutex<HashSet<(usize, (i32, i32))>> {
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
        self.run_dungeon_spawners(&active, allow_monsters);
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
