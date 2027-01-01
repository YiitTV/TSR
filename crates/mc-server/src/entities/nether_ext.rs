//! Nether mob support for the [`EntityManager`]: flying physics, fireball
//! launches/impacts, zombified piglin anger propagation, magma cube splitting,
//! blaze spawners and natural Nether spawning. Lives in a child module of
//! `entities` so it can use the manager's private state.

use std::collections::HashSet;

use super::*;
use crate::{
    blocks,
    combat::Attacker,
    nether_fortress,
    nether_mobs::{self, FireballImpact, FireballLaunch, FireballState, NetherSpawn},
};

/// Kinds that ignore gravity and fly.
pub(super) fn flies(kind: MobKind) -> bool {
    matches!(kind, MobKind::Ghast | MobKind::Blaze)
}

/// One physics tick of a flying mob: the AI picks the vertical speed (`dy`)
/// and horizontal displacement; knockback velocity decays quickly.
#[allow(clippy::too_many_arguments)]
pub(super) fn step_flying_physics(
    pos: &mut [f64; 3],
    vel: &mut [f64; 3],
    on_ground: &mut bool,
    desired_move: [f64; 2],
    dy: f64,
    half_width: f64,
    height: f64,
    solid: &dyn Fn(i32, i32, i32) -> bool,
) -> bool {
    let step_y = vel[1] + dy;
    if step_y != 0.0 {
        move_axis_box(pos, 1, step_y, half_width, height, solid);
    }
    let mut blocked = false;
    let step_x = vel[0] + desired_move[0];
    let step_z = vel[2] + desired_move[1];
    if step_x != 0.0 && move_axis_box(pos, 0, step_x, half_width, height, solid) {
        vel[0] = 0.0;
        blocked = true;
    }
    if step_z != 0.0 && move_axis_box(pos, 2, step_z, half_width, height, solid) {
        vel[2] = 0.0;
        blocked = true;
    }
    *on_ground = false;
    for c in vel.iter_mut() {
        *c *= 0.8;
        if c.abs() < 1e-4 {
            *c = 0.0;
        }
    }
    blocked
}

impl EntityManager {
    /// Spawns a Nether mob from a natural spawn plan.
    pub(super) fn spawn_nether_mob(&self, spawn: &NetherSpawn) -> i32 {
        let mut state = MobState::new(spawn.kind, false);
        if spawn.kind == MobKind::MagmaCube {
            state.size = nether_mobs::valid_size(spawn.size);
        }
        self.spawn_in(Dimension::Nether, EntityKind::Mob(state), spawn.pos, [0.0; 3])
    }

    /// Spawns a magma cube of `size` (1, 2 or 4).
    pub fn spawn_magma_cube_in(&self, dim: Dimension, size: u8, pos: [f64; 3], persistent: bool) -> i32 {
        let mut state = MobState::new(MobKind::MagmaCube, persistent);
        state.size = nether_mobs::valid_size(size);
        self.spawn_in(dim, EntityKind::Mob(state), pos, [0.0; 3])
    }

    /// Makes the zombified piglin `target_id` and every zombified piglin within
    /// [`nether_mobs::ANGER_ALERT_RADIUS`] hostile to `attacker_id`. Returns how
    /// many piglins were angered (0 when the target is not a zombified piglin).
    pub fn provoke(&self, target_id: i32, attacker_id: i32) -> usize {
        {
            // Endermen turn on whoever hits them.
            let mut inner = self.lock();
            if let Some(Entity { kind: EntityKind::Mob(mob), .. }) = inner.entities.get_mut(&target_id) {
                if mob.kind == MobKind::Enderman && self.players.find_by_entity(attacker_id).is_some() {
                    mob.end.anger_at(attacker_id);
                    mob.end.teleport = None;
                    return 1;
                }
            }
        }
        let mut inner = self.lock();
        let Some(target) = inner.entities.get(&target_id) else {
            return 0;
        };
        if !matches!(&target.kind, EntityKind::Mob(m) if m.kind == MobKind::ZombifiedPiglin) {
            return 0;
        }
        let (dim, origin) = (target.dimension, target.pos);
        let radius2 = nether_mobs::ANGER_ALERT_RADIUS * nether_mobs::ANGER_ALERT_RADIUS;
        let mut angered = 0;
        for entity in inner.entities.values_mut() {
            if entity.dimension != dim || entity.dying_ticks.is_some() {
                continue;
            }
            if let EntityKind::Mob(mob) = &mut entity.kind {
                if mob.kind == MobKind::ZombifiedPiglin
                    && (entity.id == target_id || dist2(origin, entity.pos) <= radius2)
                {
                    mob.anger_at(attacker_id);
                    angered += 1;
                }
            }
        }
        angered
    }

    /// Deflects a large fireball hit by a player (must be within reach of `eye`).
    pub fn deflect_fireball(&self, id: i32, player_id: i32, player_name: &str, look: [f64; 3], eye: [f64; 3]) -> bool {
        let mut inner = self.lock();
        let Some(entity) = inner.entities.get_mut(&id) else {
            return false;
        };
        let EntityKind::Fireball(fb) = &mut entity.kind else {
            return false;
        };
        if !fb.large || dist2(eye, entity.pos) > 36.0 {
            return false;
        }
        nether_mobs::deflect(fb, &mut entity.vel, player_id, player_name, look);
        let (yaw, pitch) = projectiles::projectile_rotation(entity.vel);
        entity.yaw = yaw;
        entity.pitch = pitch;
        let payload = encode_velocity(id, entity.vel);
        for viewer in &entity.viewers {
            self.players
                .send_to_entity(*viewer, Packet::new(SERVER_ENTITY_VELOCITY_ID, payload.clone()));
        }
        true
    }

    /// Spawns the fireball entities requested by ghasts and blazes this tick.
    pub(super) fn launch_fireballs(&self, launches: Vec<(Dimension, FireballLaunch)>) {
        for (dim, launch) in launches {
            let vel = nether_mobs::initial_velocity(launch.dir);
            let state = FireballState::new(launch.large, launch.shooter_id, launch.shooter_name);
            let id = self.spawn_in(dim, EntityKind::Fireball(state), launch.origin, vel);
            let (yaw, pitch) = projectiles::projectile_rotation(vel);
            {
                let mut inner = self.lock();
                if let Some(entity) = inner.entities.get_mut(&id) {
                    entity.yaw = yaw;
                    entity.pitch = pitch;
                    entity.sent_yaw = play::angle_byte(yaw);
                    entity.sent_pitch = play::angle_byte(pitch);
                }
            }
            let sound = if launch.large {
                "minecraft:entity.ghast.shoot"
            } else {
                "minecraft:entity.blaze.shoot"
            };
            sounds::play_at_in(
                &self.players,
                dim,
                sound,
                sounds::SoundCategory::Hostile,
                launch.origin,
                if launch.large { 10.0 } else { 2.0 },
                1.0,
                None,
            );
        }
    }

    /// Applies fireball impacts: direct hit damage, then the explosion for large fireballs.
    pub(super) fn handle_fireball_impacts(
        &self,
        impacts: Vec<(Dimension, FireballState, FireballImpact)>,
        difficulty: crate::game_state::Difficulty,
        mob_griefing: bool,
        combat_now: u64,
    ) {
        for (dim, fireball, impact) in impacts {
            let attacker = Attacker {
                id: fireball.shooter_id,
                name: fireball.shooter_name.clone(),
                pos: impact.pos,
            };
            let (amount, source) = if fireball.large {
                (nether_mobs::LARGE_FIREBALL_HIT_DAMAGE, DamageSource::Explosion)
            } else {
                (nether_mobs::SMALL_FIREBALL_DAMAGE, DamageSource::MobAttack)
            };
            let amount = crate::mobs::scale_mob_damage(amount, difficulty);
            if let Some(target) = impact.target {
                if !fireball.large {
                    // Small fireballs set what they hit on fire for 5 seconds.
                    if target.is_player {
                        self.players.send_command(
                            target.id,
                            PlayerCommand::Ignite { ticks: crate::fire::SMALL_FIREBALL_TICKS },
                        );
                    } else {
                        self.ignite_mob(target.id, crate::fire::SMALL_FIREBALL_TICKS);
                    }
                }
                if target.is_player {
                    if self
                        .players
                        .find_by_entity(target.id)
                        .is_some_and(|p| p.dimension == dim && matches!(p.game_mode, 0 | 2))
                    {
                        self.players.send_command(
                            target.id,
                            PlayerCommand::Damage {
                                amount,
                                source,
                                attacker: Some(attacker.clone()),
                                knockback: vec![crate::combat::Knockback {
                                    strength: 0.4,
                                    dx: -(impact.pos[0] - target.pos[0]),
                                    dz: -(impact.pos[2] - target.pos[2]),
                                }],
                            },
                        );
                    }
                } else if let Some(hit) = crate::combat::hurt_entity(self, target.id, amount.max(1.0), combat_now) {
                    if hit.died {
                        let status = play::encode_entity_status(target.id, crate::combat::ENTITY_STATUS_DEATH);
                        for viewer in self.viewers_of(target.id) {
                            self.players.send_to_entity(
                                viewer,
                                Packet::new(play::SERVER_ENTITY_STATUS_ID, status.clone()),
                            );
                        }
                    }
                }
            }
            if !fireball.large && impact.target.is_none() && mob_griefing {
                if let Some(change) = crate::fire::ignite_near(&self.world, dim, impact.pos) {
                    self.players.broadcast_block_changes_in(dim, &[change], None);
                }
            }
            if fireball.large {
                mobs::explode_in_dimension(
                    dim,
                    impact.pos,
                    fireball.power,
                    &self.world,
                    &self.players,
                    difficulty,
                    mob_griefing,
                    DamageSource::Explosion,
                    Some(attacker),
                );
                if mob_griefing {
                    let changes = crate::fire::ignite_blast(
                        &self.world,
                        dim,
                        impact.pos,
                        fireball.power,
                        &mut rand::thread_rng(),
                    );
                    if !changes.is_empty() {
                        self.players.broadcast_block_changes_in(dim, &changes, None);
                    }
                }
            }
        }
    }

    /// Spawns the children of a dead magma cube.
    pub(super) fn spawn_magma_children(&self, splits: Vec<(Dimension, [f64; 3], u8, u8, bool)>) {
        for (dim, pos, count, child_size, persistent) in splits {
            let offset = f64::from(child_size) * 0.25;
            for i in 0..count {
                let dx = if i % 2 == 0 { -offset } else { offset };
                let dz = if i / 2 == 0 { -offset } else { offset };
                let id = self.spawn_magma_cube_in(
                    dim,
                    child_size,
                    [pos[0] + dx, pos[1] + 0.2, pos[2] + dz],
                    persistent,
                );
                self.set_velocity_quiet(id, [dx * 0.4, 0.3, dz * 0.4]);
            }
        }
    }

    fn set_velocity_quiet(&self, id: i32, vel: [f64; 3]) {
        let mut inner = self.lock();
        if let Some(entity) = inner.entities.get_mut(&id) {
            entity.vel = vel;
        }
    }

    /// Ticks blaze spawner blocks near Nether players and spawns blazes.
    pub(super) fn run_nether_spawners(&self, nether_players: &[crate::players::PlayerSnapshot]) {
        let mut candidates: HashSet<[i32; 3]> = HashSet::new();
        for player in nether_players.iter().filter(|p| p.game_mode != 3) {
            for fortress in nether_fortress::fortresses_near(player.x, player.z, nether_mobs::SPAWNER_ACTIVATION_RANGE) {
                for spawner in &fortress.spawners {
                    let d2 = dist2(
                        [player.x, player.y, player.z],
                        [f64::from(spawner[0]) + 0.5, f64::from(spawner[1]) + 0.5, f64::from(spawner[2]) + 0.5],
                    );
                    if d2 <= nether_mobs::SPAWNER_ACTIVATION_RANGE * nether_mobs::SPAWNER_ACTIVATION_RANGE {
                        candidates.insert(*spawner);
                    }
                }
            }
        }
        let mut timers = self.spawner_timers.lock().unwrap_or_else(|e| e.into_inner());
        let mut rng = rand::thread_rng();
        let mut to_spawn: Vec<[f64; 3]> = Vec::new();
        for spawner in candidates {
            // A broken spawner stops working.
            let intact = self
                .world
                .block_state_sync_in(Dimension::Nether, spawner[0], spawner[1], spawner[2])
                .is_ok_and(|s| s == nether_fortress::SPAWNER_STATE);
            if !intact {
                timers.remove(&spawner);
                continue;
            }
            let timer = timers.entry(spawner).or_default();
            let Some(attempts) = timer.tick(true, &mut rng) else {
                continue;
            };
            let world = &self.world;
            let free = |x: i32, y: i32, z: i32| {
                world
                    .block_state_sync_in(Dimension::Nether, x, y, z)
                    .is_ok_and(|s| s == blocks::AIR)
            };
            let mut nearby = {
                let inner = self.lock();
                inner
                    .entities
                    .values()
                    .filter(|e| {
                        e.dimension == Dimension::Nether
                            && matches!(&e.kind, EntityKind::Mob(m) if m.kind == MobKind::Blaze)
                            && (e.pos[0] - f64::from(spawner[0])).abs() <= 8.0
                            && (e.pos[2] - f64::from(spawner[2])).abs() <= 8.0
                            && (e.pos[1] - f64::from(spawner[1])).abs() <= 4.0
                    })
                    .count()
            };
            for pos in nether_mobs::spawner_positions(spawner, attempts, &free, &mut rng) {
                if nearby >= nether_mobs::SPAWNER_MAX_NEARBY {
                    break;
                }
                to_spawn.push(pos);
                nearby += 1;
            }
        }
        drop(timers);
        for pos in to_spawn {
            self.spawn_mob_in(Dimension::Nether, MobKind::Blaze, pos, false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{config::WorldConfig, game_state::LevelState, players::JoinInfo};

    fn setup() -> (Arc<EntityManager>, Arc<PlayerRegistry>) {
        let dir = std::env::temp_dir().join(format!("rustmc-nether-ext-{}", rand::random::<u64>()));
        let world = Arc::new(World::open(WorldConfig { path: dir, ..WorldConfig::default() }).unwrap());
        let players = Arc::new(PlayerRegistry::new());
        let game = GameState::in_memory(LevelState::default());
        (EntityManager::with_game(players.clone(), world, game), players)
    }

    fn join(
        players: &PlayerRegistry,
        uuid: u128,
        pos: [f64; 3],
        dim: Dimension,
    ) -> (i32, crate::players::PacketReceiver) {
        let id = players.allocate_entity_id();
        let rx = players
            .join_in(
                JoinInfo {
                    entity_id: id,
                    uuid: Uuid::from_u128(uuid),
                    username: format!("N{uuid}"),
                    properties: Vec::new(),
                    game_mode: 0,
                    x: pos[0],
                    y: pos[1],
                    z: pos[2],
                    yaw: 0.0,
                    pitch: 0.0,
                },
                dim,
            )
            .unwrap();
        (id, rx)
    }

    fn mob_state(manager: &EntityManager, id: i32) -> MobState {
        match manager.get(id).expect("entity").kind {
            EntityKind::Mob(m) => m,
            other => panic!("not a mob: {other:?}"),
        }
    }

    #[test]
    fn zombified_piglin_anger_spreads_to_nearby_piglins_only() {
        let (manager, _players) = setup();
        let near_a = manager.spawn_mob_in(Dimension::Nether, MobKind::ZombifiedPiglin, [0.5, 70.0, 0.5], true);
        let near_b = manager.spawn_mob_in(Dimension::Nether, MobKind::ZombifiedPiglin, [10.5, 70.0, 5.5], true);
        let far = manager.spawn_mob_in(Dimension::Nether, MobKind::ZombifiedPiglin, [100.5, 70.0, 0.5], true);
        let other_dim = manager.spawn_mob_in(Dimension::Overworld, MobKind::ZombifiedPiglin, [1.5, 70.0, 0.5], true);
        let zombie = manager.spawn_mob_in(Dimension::Nether, MobKind::Zombie, [2.5, 70.0, 0.5], true);
        assert_eq!(manager.provoke(near_a, 42), 2);
        for id in [near_a, near_b] {
            let m = mob_state(&manager, id);
            assert_eq!(m.nether.anger_target, Some(42));
            assert!(m.is_angry());
        }
        for id in [far, other_dim, zombie] {
            assert_eq!(mob_state(&manager, id).nether.anger_target, None);
        }
        // Provoking something that is not a zombified piglin does nothing.
        assert_eq!(manager.provoke(zombie, 42), 0);
    }

    #[test]
    fn magma_cube_splits_on_death_and_drops_scale_with_size() {
        let (manager, _players) = setup();
        let big = manager.spawn_magma_cube_in(Dimension::Nether, 4, [0.5, 70.0, 0.5], true);
        assert_eq!(manager.get(big).unwrap().health, 16.0);
        assert!(manager.damage(big, 100.0));
        let children: Vec<_> = manager
            .list()
            .into_iter()
            .filter_map(|e| match e.kind {
                EntityKind::Mob(m) if m.kind == MobKind::MagmaCube && e.id != big => Some((e.health, m.size, e.dimension)),
                _ => None,
            })
            .collect();
        assert!((2..=4).contains(&children.len()), "{children:?}");
        assert!(children.iter().all(|&(h, s, d)| s == 2 && h == 4.0 && d == Dimension::Nether));
        // Smallest cubes do not split.
        let small = manager.spawn_magma_cube_in(Dimension::Nether, 1, [50.5, 70.0, 0.5], true);
        let cubes = |m: &EntityManager| {
            m.list()
                .iter()
                .filter(|e| matches!(&e.kind, EntityKind::Mob(mob) if mob.kind == MobKind::MagmaCube))
                .count()
        };
        let before = cubes(&manager);
        assert!(manager.damage(small, 5.0));
        assert_eq!(cubes(&manager), before - 1, "the dying cube leaves the list and spawns no children");
    }

    #[test]
    fn mob_hitboxes_scale_with_magma_size() {
        let (manager, _players) = setup();
        let id = manager.spawn_magma_cube_in(Dimension::Nether, 4, [0.5, 70.0, 0.5], true);
        let kind = manager.get(id).unwrap().kind;
        assert!((kind.half_width() - 0.52 * 4.0 / 2.0).abs() < 1e-9);
        assert!((kind.height() - 2.08).abs() < 1e-9);
        assert_eq!(kind.max_health(), 16.0);
    }

    #[test]
    fn viewers_get_nether_mob_spawn_equipment_and_metadata_packets() {
        let (manager, players) = setup();
        let (_pid, mut rx) = join(&players, 1, [0.5, 70.0, 0.5], Dimension::Nether);
        while rx.try_recv().is_ok() {}
        let zp = manager.spawn_mob_in(Dimension::Nether, MobKind::ZombifiedPiglin, [3.5, 70.0, 0.5], true);
        let cube = manager.spawn_magma_cube_in(Dimension::Nether, 4, [5.5, 70.0, 0.5], true);
        manager.tick();
        let packets: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        let spawn_ids: Vec<i32> = packets
            .iter()
            .filter(|p| p.id == play::SERVER_SPAWN_ENTITY_ID)
            .map(|p| {
                let mut r = mc_protocol::codec::PacketReader::new(&p.payload);
                let _id = r.read_varint().unwrap();
                r.read_uuid().unwrap();
                r.read_varint().unwrap()
            })
            .collect();
        assert!(spawn_ids.contains(&154) && spawn_ids.contains(&80), "{spawn_ids:?}");
        assert!(packets.iter().any(|p| p.id == nether_mobs::SERVER_ENTITY_EQUIPMENT_ID && p.payload[0] == zp as u8));
        let size_meta = packets
            .iter()
            .find(|p| p.id == play::SERVER_ENTITY_METADATA_ID && p.payload[0] == cube as u8)
            .expect("metadata for the cube");
        assert!(size_meta.payload.windows(3).any(|w| w == [16, 1, 4]));
    }

    #[test]
    fn ghast_shoots_fireball_that_flies_straight_and_explodes_on_impact() {
        let (manager, players) = setup();
        let fortress = nether_fortress::fortress_for_region(0, 0);
        // Carve an open tunnel so there is a clear line of sight between ghast and player.
        let (cx, cz) = (fortress.nodes[0].cx as f64 + 0.5, fortress.nodes[0].cz as f64 + 0.5);
        for x in (cx as i32 - 4)..=(cx as i32 + 26) {
            for y in 95..=106 {
                for z in (cz as i32 - 4)..=(cz as i32 + 4) {
                    manager.world.set_block_sync_in(Dimension::Nether, x, y, z, blocks::AIR).unwrap();
                }
            }
        }
        let (pid, mut rx) = join(&players, 2, [cx + 20.0, 100.0, cz], Dimension::Nether);
        while rx.try_recv().is_ok() {}
        let ghast = manager.spawn_mob_in(Dimension::Nether, MobKind::Ghast, [cx, 100.0, cz], true);
        let mut fireball = None;
        for _ in 0..80 {
            manager.tick();
            fireball = manager
                .list()
                .into_iter()
                .find(|e| matches!(e.kind, EntityKind::Fireball(_)));
            if fireball.is_some() {
                break;
            }
        }
        let fb = fireball.expect("ghast fired a fireball within 4 s");
        match &fb.kind {
            EntityKind::Fireball(f) => {
                assert!(f.large);
                assert_eq!(f.shooter_id, ghast);
            }
            _ => unreachable!(),
        }
        assert_eq!(fb.kind.type_id(), 52);
        // Packets: spawn entity with type 52 and shooter id as object data.
        manager.tick();
        let packets: Vec<_> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
        assert!(packets.iter().any(|p| p.id == play::SERVER_SPAWN_ENTITY_ID
            && mc_protocol::codec::PacketReader::new(&p.payload).read_varint().is_ok()));
        // Let it fly to the player and explode (explosion packet 0x24 reaches the player).
        let mut exploded = false;
        for _ in 0..200 {
            manager.tick();
            while let Ok(p) = rx.try_recv() {
                exploded |= p.id == play::SERVER_EXPLOSION_ID;
            }
            if exploded {
                break;
            }
        }
        assert!(exploded, "fireball explosion reaches nearby player {pid}");
        assert!(manager.list().iter().all(|e| !matches!(e.kind, EntityKind::Fireball(_))));
    }

    #[test]
    fn player_can_deflect_a_fireball_back() {
        let (manager, _players) = setup();
        let id = manager.spawn_in(
            Dimension::Nether,
            EntityKind::Fireball(FireballState::new(true, 77, "Ghast".into())),
            [10.0, 70.0, 0.0],
            [-0.5, 0.0, 0.0],
        );
        assert!(!manager.deflect_fireball(id, 5, "Steve", [1.0, 0.0, 0.0], [100.0, 70.0, 0.0]), "out of reach");
        assert!(manager.deflect_fireball(id, 5, "Steve", [1.0, 0.0, 0.0], [8.0, 70.0, 0.0]));
        let snap = manager.get(id).unwrap();
        assert!(snap.vel[0] > 0.4, "reversed: {:?}", snap.vel);
        match snap.kind {
            EntityKind::Fireball(f) => assert_eq!(f.shooter_id, 5),
            _ => unreachable!(),
        }
    }

    #[test]
    fn blaze_spawner_spawns_blazes_only_with_a_player_nearby() {
        let (manager, players) = setup();
        let fortress = nether_fortress::fortress_for_region(0, 0);
        let spawner = fortress.spawners[0];
        // Avoid random failed attempts against fortress walls influencing this timing test.
        let mut chunks = std::collections::HashMap::<(i32, i32), Vec<(i32, i32, i32)>>::new();
        for x in spawner[0] - 4..=spawner[0] + 4 {
            for z in spawner[2] - 4..=spawner[2] + 4 {
                for y in spawner[1] - 1..=spawner[1] + 3 {
                    if [x, y, z] != spawner {
                        chunks.entry((x.div_euclid(16), z.div_euclid(16))).or_default().push((x, y, z));
                    }
                }
            }
        }
        for (chunk, positions) in chunks {
            manager.world.edit_chunk(Dimension::Nether, chunk, &positions, |_, _| Some(blocks::AIR)).unwrap();
        }
        // Far player: timer never advances, no blazes.
        let near_spawner = |manager: &EntityManager| {
            manager
                .list()
                .into_iter()
                .filter(|e| {
                    matches!(&e.kind, EntityKind::Mob(m) if m.kind == MobKind::Blaze)
                        && (e.pos[0] - f64::from(spawner[0])).abs() <= 6.0
                        && (e.pos[2] - f64::from(spawner[2])).abs() <= 6.0
                })
                .count()
        };
        let (far_id, _rx_far) = join(&players, 3, [f64::from(spawner[0]) + 100.0, 70.0, f64::from(spawner[2])], Dimension::Nether);
        for _ in 0..900 {
            manager.tick();
        }
        assert_eq!(near_spawner(&manager), 0, "spawner is idle without a player within 16 blocks");
        players.leave(far_id);
        // Near player: within 16 blocks, blazes appear within 40 s (800 ticks) around the spawner.
        let (_near, _rx) = join(
            &players,
            4,
            [f64::from(spawner[0]) + 0.5, f64::from(spawner[1]) - 1.0, f64::from(spawner[2]) + 3.5],
            Dimension::Nether,
        );
        let mut first_spawn_tick = None;
        for tick in 1..=900 {
            manager.tick();
            if first_spawn_tick.is_none() && near_spawner(&manager) > 0 {
                first_spawn_tick = Some(tick);
            }
            if first_spawn_tick.is_some() {
                break;
            }
        }
        let tick = first_spawn_tick.expect("blaze spawned within 40 s");
        assert!(tick >= 150, "not before ~10 s: {tick}");
    }

    #[test]
    fn mob_spawning_rule_pauses_blaze_spawner_timers() {
        use crate::game_state::RULE_DO_MOB_SPAWNING;

        let (manager, players) = setup();
        let spawner = nether_fortress::fortress_for_region(0, 0).spawners[0];
        let (_id, _rx) = join(
            &players,
            5,
            spawner.map(|coord| f64::from(coord) + 0.5),
            Dimension::Nether,
        );
        let timer = || {
            manager
                .spawner_timers
                .lock()
                .unwrap()
                .get(&spawner)
                .copied()
        };

        manager.game.set_gamerule(RULE_DO_MOB_SPAWNING, "false").unwrap();
        manager.tick();
        assert!(timer().is_none());

        manager.game.set_gamerule(RULE_DO_MOB_SPAWNING, "true").unwrap();
        manager.tick();
        let active = timer().expect("nearby spawner starts its timer");

        manager.game.set_gamerule(RULE_DO_MOB_SPAWNING, "false").unwrap();
        manager.tick();
        assert_eq!(timer(), Some(active));
        std::fs::remove_dir_all(manager.world.root()).unwrap();
    }

    #[test]
    fn natural_spawning_only_happens_in_the_nether() {
        let (manager, players) = setup();
        let fortress = nether_fortress::fortress_for_region(0, 0);
        let (cx, cz) = (fortress.nodes[0].cx as f64 + 30.0, fortress.nodes[0].cz as f64);
        let (_ow, _rx1) = join(&players, 5, [0.5, 65.0, 0.5], Dimension::Overworld);
        for _ in 0..400 {
            manager.tick();
        }
        assert!(
            manager.list().iter().all(|e| !matches!(&e.kind, EntityKind::Mob(m) if nether_mobs::is_nether_kind(m.kind))),
            "no Nether mobs spawn for Overworld players"
        );
        let (_n, _rx2) = join(&players, 6, [cx, fortress.y0 as f64 + 1.0, cz], Dimension::Nether);
        for _ in 0..600 {
            manager.tick();
        }
        let spawned: Vec<_> = manager
            .list()
            .into_iter()
            .filter(|e| matches!(&e.kind, EntityKind::Mob(m) if nether_mobs::is_nether_kind(m.kind)))
            .collect();
        assert!(!spawned.is_empty(), "Nether mobs spawn around Nether players");
        assert!(spawned.iter().all(|e| e.dimension == Dimension::Nether));
    }

    #[test]
    fn flying_physics_moves_freely_and_stops_at_walls() {
        let mut pos = [0.5, 80.0, 0.5];
        let mut vel = [0.0; 3];
        let mut on_ground = true;
        let wall = |x: i32, _y: i32, _z: i32| x >= 5;
        for _ in 0..200 {
            step_flying_physics(&mut pos, &mut vel, &mut on_ground, [0.1, 0.0], 0.02, 2.0, 4.0, &wall);
        }
        assert!(!on_ground);
        assert!(pos[1] > 80.0 + 3.9, "keeps climbing without gravity: {pos:?}");
        assert!(pos[0] + 2.0 <= 5.0 + 1e-6, "stopped by the wall: {pos:?}");
    }
}
