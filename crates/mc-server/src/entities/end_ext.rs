//! End support for the [`EntityManager`]: the ender dragon fight (dragon,
//! crystals, boss bar, death sequence and exit portal), eye of ender flight,
//! enderman teleporting and natural enderman spawning in the End. Lives in a
//! child module of `entities` so it can use the manager's private state.

use std::collections::HashSet;
use std::path::Path;

use mc_protocol::bossbar;

use super::*;
use crate::{
    blocks,
    combat::{Attacker, Knockback},
    end,
    end_dragon::{self, CrystalState, DragonPhase, DragonState, EndEntity, EndFight, EyeState},
    end_mobs::{self, TeleportRequest},
    text::Text,
};

/// Boss bar id shared by every viewer of the dragon fight.
pub const BOSS_BAR_UUID: Uuid = Uuid::from_u128(0x4544_5241_474f_4e42_4f53_5342_4152_0001);
/// Ender dragon boss bar flags: play boss music + create world fog.
pub const BOSS_BAR_FLAGS: u8 = bossbar::FLAG_BOSS_MUSIC | bossbar::FLAG_WORLD_FOG;

pub(super) struct EndRuntime {
    pub fight: EndFight,
    pub boss_viewers: HashSet<i32>,
    pub boss_health_sent: f32,
}

impl EndRuntime {
    pub(super) fn load(dim_root: &Path) -> Self {
        Self {
            fight: EndFight::load(dim_root),
            boss_viewers: HashSet::new(),
            boss_health_sent: -1.0,
        }
    }
}

/// Work collected while the entity lock is held and run after it is released.
#[derive(Default)]
pub(super) struct EndDeferred {
    pub teleport_sounds: Vec<(Dimension, [f64; 3], [f64; 3])>,
    player_hits: Vec<(i32, f32, Attacker, Vec<Knockback>)>,
    sounds: Vec<(&'static str, sounds::SoundCategory, [f64; 3], f32, f32)>,
    xp: Vec<([f64; 3], i32)>,
    eye_items: Vec<(Dimension, [f64; 3])>,
    eye_breaks: Vec<(Dimension, [f64; 3])>,
    death_finished: Option<bool>,
}

// ---------------------------------------------------------------- packets & targets

/// Projectile hit boxes (feet-centered) for an End entity; dragon parts use `id + offset`.
pub(super) fn projectile_targets(id: i32, pos: [f64; 3], end: &EndEntity) -> Vec<TargetBox> {
    match end {
        EndEntity::Crystal(_) => vec![TargetBox {
            id,
            is_player: false,
            pos,
            half_width: end.half_width(),
            height: end.height(),
        }],
        EndEntity::Dragon(state) => end_dragon::part_boxes(pos, state.heading)
            .iter()
            .map(|part| TargetBox {
                id: id + part.offset,
                is_player: false,
                pos: part.pos,
                half_width: part.width / 2.0,
                height: part.height,
            })
            .collect(),
        EndEntity::Eye(_) => Vec::new(),
    }
}

fn dragon_metadata(id: i32, health: f32, phase: i32) -> Vec<u8> {
    let mut w = PacketWriter::new();
    w.put_varint(id);
    w.put_u8(mobs::META_LIVING_HEALTH);
    w.put_varint(mobs::SERIALIZER_FLOAT);
    w.put_f32(health);
    w.put_u8(end_dragon::META_DRAGON_PHASE);
    w.put_varint(mobs::SERIALIZER_INT);
    w.put_varint(phase);
    w.put_u8(0xff);
    w.into_inner()
}

/// Packets sent after Spawn Entity for End entities.
pub(super) fn spawn_extra_packets(entity: &Entity, end: &EndEntity) -> Vec<Packet> {
    match end {
        EndEntity::Dragon(state) => vec![
            Packet::new(
                play::SERVER_ENTITY_METADATA_ID,
                dragon_metadata(entity.id, entity.health, state.phase.network_id()),
            ),
            Packet::new(play::SERVER_ENTITY_HEAD_ROTATION_ID, play::encode_head_rotation(entity.id, entity.yaw)),
        ],
        // Crystals placed by players (no pillar) hide the bedrock base plate.
        EndEntity::Crystal(c) if c.pillar.is_none() => {
            let mut meta = crate::vehicles::Meta::new(entity.id);
            meta.bool(9, false);
            meta.finish().map(|bytes| vec![Packet::new(play::SERVER_ENTITY_METADATA_ID, bytes)]).unwrap_or_default()
        }
        EndEntity::Crystal(_) => Vec::new(),
        EndEntity::Eye(_) => vec![
            Packet::new(SERVER_ENTITY_VELOCITY_ID, encode_velocity(entity.id, entity.vel)),
            Packet::new(
                play::SERVER_ENTITY_METADATA_ID,
                encode_item_metadata(entity.id, ItemStack::new(end_dragon::ITEM_ENDER_EYE, 1)),
            ),
        ],
    }
}

pub(crate) fn boss_title() -> Vec<u8> {
    Text::translate("entity.minecraft.ender_dragon", Vec::new()).to_nbt()
}

// ---------------------------------------------------------------- enderman

/// Water / rain teleporting and resolving of requested teleports for one
/// enderman. Returns `(from, to)` when it teleported.
#[allow(clippy::too_many_arguments)]
pub(super) fn enderman_post_step(
    world: &World,
    dim: Dimension,
    pos: &mut [f64; 3],
    vel: &mut [f64; 3],
    mob: &mut MobState,
    phase: u64,
    raining: bool,
    rng: &mut impl rand::Rng,
) -> Option<([f64; 3], [f64; 3])> {
    if mob.end.teleport.is_none() && phase % 20 == 0 {
        let (x, y, z) = (pos[0].floor() as i32, pos[1].floor() as i32, pos[2].floor() as i32);
        let wet = [y, y + 1, y + 2].iter().any(|&yy| {
            world
                .block_state_sync_in(dim, x, yy, z)
                .is_ok_and(|s| blocks::by_state(s).is_some_and(|b| b.name == "water"))
        });
        let rained_on = raining && dim == Dimension::Overworld && world.sky_light_sync_in(dim, x, y + 2, z) >= 15;
        if wet || rained_on {
            mob.end.teleport = Some(TeleportRequest::Random);
        }
    }
    let request = mob.end.teleport.take()?;
    let spot = match request {
        TeleportRequest::Random => end_mobs::find_teleport_spot(world, dim, *pos, rng),
        TeleportRequest::Near(target) => end_mobs::find_spot_near(world, dim, target, rng),
    }?;
    let from = *pos;
    *pos = spot;
    *vel = [0.0; 3];
    Some((from, spot))
}

// ---------------------------------------------------------------- manager API

/// Result of a player attack on an End entity.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EndAttack {
    pub accepted: bool,
    pub died: bool,
}

impl EntityManager {
    fn end_lock(&self) -> MutexGuard<'_, EndRuntime> {
        self.end.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Current (persisted) fight state.
    pub fn end_fight(&self) -> EndFight {
        self.end_lock().fight.clone()
    }

    fn end_save(&self, rt: &EndRuntime) {
        if let Err(error) = rt.fight.save(&self.world.dim_root(Dimension::End)) {
            tracing::warn!(%error, "could not save the dragon fight state");
        }
    }

    /// Save the live dragon's health along with the fight state during world saves.
    pub(super) fn save_end_fight(&self) -> std::io::Result<()> {
        let health = self.lock().entities.values().find_map(|e| {
            (e.dimension == Dimension::End && e.dying_ticks.is_none()
                && matches!(e.kind, EntityKind::End(EndEntity::Dragon(_))))
                .then_some(e.health)
        });
        let mut rt = self.end_lock();
        if let Some(health) = health {
            rt.fight.dragon_health_bits = Some(health.to_bits());
        }
        rt.fight.save(&self.world.dim_root(Dimension::End))
    }

    /// Spawns the pillar crystals and (unless it was already killed) the dragon
    /// the first time a player is in the End during this server run.
    pub(super) fn end_ensure_initialized(&self) {
        let (spawn_dragon, crystals, health) = {
            let mut rt = self.end_lock();
            if rt.fight.initialized {
                return;
            }
            rt.fight.initialized = true;
            let crystals: Vec<(usize, [f64; 3])> = end::pillars()
                .iter()
                .filter(|p| rt.fight.crystal_alive(p.index))
                .map(|p| (p.index, p.crystal_pos()))
                .collect();
            (!rt.fight.killed, crystals, rt.fight.dragon_health_bits.map(f32::from_bits))
        };
        let existing = self.end_entity_ids();
        for (index, pos) in crystals {
            if !existing.iter().any(|(_, kind_pillar, _)| *kind_pillar == Some(index)) {
                self.spawn_end_crystal(pos, Some(index));
            }
        }
        if spawn_dragon && !existing.iter().any(|(_, _, is_dragon)| *is_dragon) {
            let id = self.spawn_ender_dragon(true);
            if let Some(health) = health {
                if let Some(dragon) = self.lock().entities.get_mut(&id) {
                    dragon.health = health;
                }
            }
        }
    }

    /// `(entity id, crystal pillar, is dragon)` of live End dragon fight entities.
    fn end_entity_ids(&self) -> Vec<(i32, Option<usize>, bool)> {
        self.lock()
            .entities
            .values()
            .filter(|e| e.dimension == Dimension::End)
            .filter_map(|e| match &e.kind {
                EntityKind::End(EndEntity::Crystal(c)) => Some((e.id, c.pillar, false)),
                EntityKind::End(EndEntity::Dragon(_)) => Some((e.id, None, true)),
                _ => None,
            })
            .collect()
    }

    fn insert_entity(&self, id: i32, dim: Dimension, kind: EntityKind, pos: [f64; 3], vel: [f64; 3], yaw: f32) {
        let health = kind.max_health();
        let mut inner = self.lock();
        let tick = inner.tick;
        inner.entities.insert(
            id,
            Entity {
                id,
                uuid: Uuid::from_u128(rand::random::<u128>()),
                kind,
                dimension: dim,
                pos,
                vel,
                yaw,
                pitch: 0.0,
                on_ground: false,
                health,
                dying_ticks: None,
                blocked_horizontally: false,
                viewers: HashSet::new(),
                sent_q: quantize(pos),
                sent_yaw: play::angle_byte(yaw),
                sent_pitch: 0,
                last_sync: tick,
                spawned_tick: tick,
            },
        );
    }

    /// Spawns an end crystal at `pos`.
    pub fn spawn_end_crystal(&self, pos: [f64; 3], pillar: Option<usize>) -> i32 {
        self.spawn_in(
            Dimension::End,
            EntityKind::End(EndEntity::Crystal(CrystalState { pillar })),
            pos,
            [0.0; 3],
        )
    }

    /// Spawns the ender dragon at the start of its orbit. Reserves the 8 part
    /// ids following the dragon's id. Returns the dragon id.
    pub fn spawn_ender_dragon(&self, first_kill: bool) -> i32 {
        let id = self.players.allocate_entity_id_block(end_dragon::PART_COUNT + 1);
        let pos = [end_dragon::ORBIT_RADIUS, end_dragon::ORBIT_HEIGHT, 0.0];
        let mut state = DragonState::new(first_kill);
        state.angle = 0.0;
        self.insert_entity(id, Dimension::End, EntityKind::End(EndEntity::Dragon(state)), pos, [0.0; 3], 180.0);
        id
    }

    /// Throws an eye of ender from `origin` toward `target`.
    pub fn spawn_eye_of_ender(&self, dim: Dimension, origin: [f64; 3], target: [f64; 3], survive: bool) -> i32 {
        let (state, vel) = EyeState::signal_to(origin, target, survive);
        self.spawn_in(dim, EntityKind::End(EndEntity::Eye(state)), origin, vel)
    }

    fn dragon_ids(&self) -> Vec<i32> {
        self.lock()
            .entities
            .values()
            .filter(|e| matches!(e.kind, EntityKind::End(EndEntity::Dragon(_))))
            .map(|e| e.id)
            .collect()
    }

    /// Hurts the dragon with `final_damage` (already reduced for non-head parts).
    /// Returns `Some(died)` when the dragon took the hit.
    fn hurt_dragon(&self, id: i32, final_damage: f32, source: DamageSource, attacker: Option<i32>) -> Option<bool> {
        if final_damage < 0.01 {
            return Some(false);
        }
        let (dim, pos, died, viewers, meta_health) = {
            let mut inner = self.lock();
            let entity = inner.entities.get_mut(&id)?;
            let EntityKind::End(EndEntity::Dragon(state)) = &mut entity.kind else {
                return None;
            };
            if entity.dying_ticks.is_some() || state.phase == DragonPhase::Dying {
                return None;
            }
            entity.health = (entity.health - final_damage).max(0.0);
            let died = entity.health <= 0.0;
            if died {
                state.phase = DragonPhase::Dying;
                state.phase_sent = state.phase.network_id();
                entity.dying_ticks = Some(end_dragon::DRAGON_DEATH_TICKS);
                entity.vel = [0.0; 3];
            }
            let viewers: Vec<i32> = entity.viewers.iter().copied().collect();
            (
                entity.dimension,
                entity.pos,
                died,
                viewers,
                dragon_metadata(id, entity.health, state.phase.network_id()),
            )
        };
        let damage_event = crate::combat::encode_damage_event(id, source, attacker);
        let status = play::encode_entity_status(id, crate::combat::ENTITY_STATUS_DEATH);
        for viewer in viewers {
            self.players
                .send_to_entity(viewer, Packet::new(play::SERVER_ENTITY_METADATA_ID, meta_health.clone()));
            self.players.send_to_entity(
                viewer,
                Packet::new(crate::combat::SERVER_DAMAGE_EVENT_ID, damage_event.clone()),
            );
            if died {
                self.players
                    .send_to_entity(viewer, Packet::new(play::SERVER_ENTITY_STATUS_ID, status.clone()));
            }
        }
        let pitch = rand::Rng::gen_range(&mut rand::thread_rng(), 0.8..=1.2);
        if died {
            sounds::play_at_in(
                &self.players,
                dim,
                "minecraft:entity.ender_dragon.death",
                sounds::SoundCategory::Hostile,
                pos,
                5.0,
                1.0,
                None,
            );
        } else {
            sounds::play_at_in(
                &self.players,
                dim,
                "minecraft:entity.ender_dragon.hurt",
                sounds::SoundCategory::Hostile,
                pos,
                2.0,
                pitch,
                None,
            );
        }
        Some(died)
    }

    /// Destroys an end crystal: it explodes with power 6, hurts the dragon and
    /// neighbouring crystals, and is marked as destroyed in the fight state.
    pub fn destroy_crystal(&self, id: i32, attacker: Option<Attacker>) -> bool {
        self.destroy_crystal_depth(id, attacker, 0)
    }

    fn destroy_crystal_depth(&self, id: i32, attacker: Option<Attacker>, depth: u8) -> bool {
        let (pos, pillar) = {
            let mut inner = self.lock();
            let Some(entity) = inner.entities.get(&id) else {
                return false;
            };
            let EntityKind::End(EndEntity::Crystal(crystal)) = &entity.kind else {
                return false;
            };
            let (pos, pillar) = (entity.pos, crystal.pillar);
            self.remove_locked(&mut inner, id);
            (pos, pillar)
        };
        if let Some(index) = pillar {
            let mut rt = self.end_lock();
            rt.fight.crystal_mask &= !(1 << index);
            self.end_save(&rt);
        }
        let center = [pos[0], pos[1] + 1.0, pos[2]];
        let level = self.game.snapshot();
        mobs::explode_in_dimension(
            Dimension::End,
            center,
            end_dragon::CRYSTAL_EXPLOSION_POWER,
            &self.world,
            &self.players,
            level.difficulty,
            true,
            DamageSource::Explosion,
            attacker.clone(),
        );
        // The blast hurts the dragon (through its body) and sets off crystals nearby.
        let victims: Vec<(i32, [f64; 3], bool)> = self
            .lock()
            .entities
            .values()
            .filter(|e| e.dimension == Dimension::End && e.dying_ticks.is_none())
            .filter_map(|e| match &e.kind {
                EntityKind::End(EndEntity::Dragon(state)) => {
                    let body = end_dragon::part_boxes(e.pos, state.heading)[2].center();
                    Some((e.id, body, true))
                }
                EntityKind::End(EndEntity::Crystal(_)) => Some((e.id, [e.pos[0], e.pos[1] + 1.0, e.pos[2]], false)),
                _ => None,
            })
            .collect();
        for (victim, at, is_dragon) in victims {
            let d = dist2(center, at).sqrt();
            if is_dragon {
                let damage = end_dragon::crystal_explosion_damage(d);
                self.hurt_dragon(victim, damage, DamageSource::Explosion, attacker.as_ref().map(|a| a.id));
            } else if d <= 6.0 && depth < 4 {
                self.destroy_crystal_depth(victim, attacker.clone(), depth + 1);
            }
        }
        true
    }

    /// Handles a player melee/ranged hit on an End entity or a dragon part id.
    /// `None` when `target_id` is not an End entity (the caller falls back to
    /// the normal path).
    pub fn attack_end_entity(
        &self,
        eye: [f64; 3],
        creative: bool,
        target_id: i32,
        damage: f32,
        attacker: Attacker,
    ) -> Option<EndAttack> {
        enum Target {
            Crystal([f64; 3]),
            Eye,
            Dragon { id: i32, offset: i32, boxes: [end_dragon::PartBox; 8] },
        }
        let target = {
            let inner = self.lock();
            if let Some(e) = inner.entities.get(&target_id) {
                match &e.kind {
                    EntityKind::End(EndEntity::Crystal(_)) => Target::Crystal(e.pos),
                    EntityKind::End(EndEntity::Eye(_)) => Target::Eye,
                    EntityKind::End(EndEntity::Dragon(state)) => Target::Dragon {
                        id: e.id,
                        offset: 3,
                        boxes: end_dragon::part_boxes(e.pos, state.heading),
                    },
                    _ => return None,
                }
            } else {
                let dragons = inner
                    .entities
                    .values()
                    .filter(|e| matches!(e.kind, EntityKind::End(EndEntity::Dragon(_))));
                let found = dragons.into_iter().find_map(|e| {
                    let offset = target_id - e.id;
                    ((1..=end_dragon::PART_COUNT).contains(&offset)).then(|| {
                        let EntityKind::End(EndEntity::Dragon(state)) = &e.kind else { unreachable!() };
                        Target::Dragon { id: e.id, offset, boxes: end_dragon::part_boxes(e.pos, state.heading) }
                    })
                });
                found?
            }
        };
        match target {
            Target::Eye => Some(EndAttack { accepted: false, died: false }),
            Target::Crystal(pos) => {
                if !crate::combat::within_reach_box(eye, pos, 1.0, 2.0, creative) {
                    return Some(EndAttack { accepted: false, died: false });
                }
                let died = self.destroy_crystal(target_id, Some(attacker));
                Some(EndAttack { accepted: true, died })
            }
            Target::Dragon { id, offset, boxes } => {
                let part = boxes[(offset - 1) as usize];
                // The client positions the parts itself, so allow a generous margin.
                if !crate::combat::within_reach_box(
                    eye,
                    part.pos,
                    part.width / 2.0 + 3.0,
                    part.height + 3.0,
                    creative,
                ) {
                    return Some(EndAttack { accepted: false, died: false });
                }
                let final_damage = end_dragon::part_damage(damage, part.is_head());
                let died = self
                    .hurt_dragon(id, final_damage, DamageSource::PlayerAttack, Some(attacker.id))
                    .unwrap_or(false);
                Some(EndAttack { accepted: true, died })
            }
        }
    }

    /// Projectile hit on an End entity / dragon part. True when handled here.
    pub(super) fn end_projectile_hit(&self, target_id: i32, amount: f32, shooter_id: Option<i32>) -> bool {
        enum Hit {
            Crystal,
            Dragon { id: i32, head: bool },
        }
        let hit = {
            let inner = self.lock();
            if let Some(e) = inner.entities.get(&target_id) {
                match &e.kind {
                    EntityKind::End(EndEntity::Crystal(_)) => Hit::Crystal,
                    _ => return false,
                }
            } else {
                let found = inner.entities.values().find_map(|e| {
                    let offset = target_id - e.id;
                    (matches!(e.kind, EntityKind::End(EndEntity::Dragon(_)))
                        && (1..=end_dragon::PART_COUNT).contains(&offset))
                    .then_some(Hit::Dragon { id: e.id, head: offset == 1 })
                });
                match found {
                    Some(h) => h,
                    None => return false,
                }
            }
        };
        let attacker = shooter_id.and_then(|id| self.players.find_by_entity(id));
        match hit {
            Hit::Crystal => {
                let attacker = attacker.map(|p| Attacker { id: p.entity_id, name: p.username, pos: [p.x, p.y, p.z] });
                self.destroy_crystal(target_id, attacker);
            }
            Hit::Dragon { id, head } => {
                // Only players' projectiles hurt the dragon.
                if let Some(player) = attacker {
                    self.hurt_dragon(
                        id,
                        end_dragon::part_damage(amount, head),
                        DamageSource::Arrow,
                        Some(player.entity_id),
                    );
                }
            }
        }
        true
    }

    // ------------------------------------------------------------ per-tick

    /// Runs the dragon, eyes of ender and the death sequence while the entity lock is held.
    pub(super) fn end_step_locked(
        &self,
        inner: &mut Inner,
        end_players: &[crate::players::PlayerSnapshot],
        _now: u64,
        deferred: &mut EndDeferred,
        rng: &mut impl rand::Rng,
    ) {
        let crystals: Vec<[f64; 3]> = inner
            .entities
            .values()
            .filter(|e| {
                e.dimension == Dimension::End
                    && e.dying_ticks.is_none()
                    && matches!(e.kind, EntityKind::End(EndEntity::Crystal(_)))
            })
            .map(|e| [e.pos[0], e.pos[1] + 1.0, e.pos[2]])
            .collect();
        let mut removals = Vec::new();
        for entity in inner.entities.values_mut() {
            let (id, dim, dying) = (entity.id, entity.dimension, entity.dying_ticks);
            let EntityKind::End(end_kind) = &mut entity.kind else {
                continue;
            };
            match end_kind {
                EndEntity::Eye(state) => {
                    if end_dragon::step_eye(state, &mut entity.pos, &mut entity.vel) {
                        removals.push(id);
                        if state.survive {
                            deferred.eye_items.push((dim, entity.pos));
                        } else {
                            deferred.eye_breaks.push((dim, entity.pos));
                        }
                    }
                }
                EndEntity::Crystal(_) => {}
                EndEntity::Dragon(state) => {
                    if let Some(left) = dying {
                        let elapsed = u32::from(end_dragon::DRAGON_DEATH_TICKS.saturating_sub(left));
                        let total = end_dragon::kill_xp(state.first_kill);
                        let burst = end_dragon::death_xp_burst(elapsed, total);
                        if burst > 0 {
                            deferred.xp.push((entity.pos, burst));
                        }
                        if left == 1 {
                            let paid: i32 = (0..end_dragon::DRAGON_DEATH_TICKS)
                                .map(|t| end_dragon::death_xp_burst(u32::from(t), total))
                                .sum();
                            deferred.xp.push((entity.pos, total - paid));
                            deferred.death_finished = Some(state.first_kill);
                        }
                        continue;
                    }
                    if end_players.is_empty() {
                        continue;
                    }
                    let step = end_dragon::step_dragon(state, &mut entity.pos, &mut entity.vel, end_players, rng);
                    entity.yaw = step.yaw;
                    entity.pitch = step.pitch;
                    let mut meta_dirty = step.phase_changed.is_some();
                    let healed = end_dragon::crystal_heal(state, entity.health, entity.pos, &crystals);
                    if healed != entity.health {
                        entity.health = healed;
                        meta_dirty = true;
                    }
                    if meta_dirty {
                        let meta = dragon_metadata(id, entity.health, state.phase.network_id());
                        for viewer in &entity.viewers {
                            self.players
                                .send_to_entity(*viewer, Packet::new(play::SERVER_ENTITY_METADATA_ID, meta.clone()));
                        }
                    }
                    if step.charge_started {
                        deferred.sounds.push((
                            "minecraft:entity.ender_dragon.growl",
                            sounds::SoundCategory::Hostile,
                            entity.pos,
                            5.0,
                            1.0,
                        ));
                    }
                    let attacker = Attacker { id, name: "Ender Dragon".to_owned(), pos: entity.pos };
                    for (pid, damage, knockback) in end_dragon::contact_hits(state, entity.pos, end_players) {
                        if damage > 0.0 {
                            deferred.player_hits.push((pid, damage, attacker.clone(), vec![knockback]));
                        }
                    }
                    if rand::Rng::gen_ratio(rng, 1, 160) {
                        deferred.sounds.push((
                            "minecraft:entity.ender_dragon.ambient",
                            sounds::SoundCategory::Hostile,
                            entity.pos,
                            5.0,
                            1.0,
                        ));
                    }
                }
            }
        }
        for id in removals {
            self.remove_locked(inner, id);
        }
    }

    /// Dispatches the deferred End work (damage, sounds, xp, portal, boss bar, spawns).
    pub(super) fn end_dispatch(
        &self,
        deferred: EndDeferred,
        end_players: &[crate::players::PlayerSnapshot],
        now: u64,
        level: &LevelState,
        end_count: usize,
    ) {
        for (dim, from, to) in deferred.teleport_sounds {
            for pos in [from, to] {
                sounds::play_at_in(
                    &self.players,
                    dim,
                    "minecraft:entity.enderman.teleport",
                    sounds::SoundCategory::Hostile,
                    pos,
                    1.0,
                    1.0,
                    None,
                );
            }
        }
        for (pid, amount, attacker, knockback) in deferred.player_hits {
            self.players.send_command(
                pid,
                PlayerCommand::Damage {
                    amount,
                    source: DamageSource::MobAttack,
                    attacker: Some(attacker),
                    knockback,
                },
            );
        }
        for (sound, category, pos, volume, pitch) in deferred.sounds {
            sounds::play_at_in(&self.players, Dimension::End, sound, category, pos, volume, pitch, None);
        }
        for (pos, amount) in deferred.xp {
            if amount > 0 {
                self.spawn_xp_orbs_in(Dimension::End, [pos[0], pos[1] + 0.3, pos[2]], amount);
            }
        }
        for (dim, pos) in deferred.eye_items {
            self.spawn_item_in(dim, ItemStack::new(end_dragon::ITEM_ENDER_EYE, 1), pos, [0.0; 3], 10);
        }
        for (dim, pos) in deferred.eye_breaks {
            let payload = end_dragon::eye_break_event(pos);
            self.players.broadcast_near(
                dim,
                pos[0],
                pos[2],
                Packet::new(end_dragon::SERVER_WORLD_EVENT_ID, payload),
                None,
            );
            sounds::play_at_in(
                &self.players,
                dim,
                "minecraft:entity.ender_eye.death",
                sounds::SoundCategory::Neutral,
                pos,
                1.0,
                1.0,
                None,
            );
        }
        if let Some(first_kill) = deferred.death_finished {
            self.finish_dragon_death(first_kill);
        }
        self.sync_boss_bar(end_players);
        // Endermen are the only natural spawn in the End.
        if !end_players.is_empty() {
            let spots = end_mobs::plan_end_spawns(
                now,
                end_players,
                level.difficulty,
                level.rules.do_mob_spawning(),
                end_count,
                &mut rand::thread_rng(),
            );
            for spot in spots {
                self.spawn_mob_in(Dimension::End, MobKind::Enderman, spot, false);
            }
        }
    }

    /// Activates the exit portal, places the dragon egg on the first kill and persists the result.
    fn finish_dragon_death(&self, first_kill: bool) {
        let mut changes: Vec<(i32, i32, i32, u32)> = Vec::new();
        for (x, y, z) in end::exit_portal_positions() {
            if self.world.set_block_sync_in(Dimension::End, x, y, z, end::END_PORTAL).is_ok() {
                changes.push((x, y, z, end::END_PORTAL));
            }
        }
        if first_kill {
            let (x, y, z) = end::dragon_egg_pos();
            if self.world.set_block_sync_in(Dimension::End, x, y, z, end::DRAGON_EGG).is_ok() {
                changes.push((x, y, z, end::DRAGON_EGG));
            }
        }
        if !changes.is_empty() {
            self.players.broadcast_block_changes_in(Dimension::End, &changes, None);
        }
        let mut rt = self.end_lock();
        rt.fight.killed = true;
        rt.fight.portal_active = true;
        rt.fight.dragon_health_bits = None;
        self.end_save(&rt);
    }

    /// Adds / updates / removes the dragon boss bar for players in the End.
    fn sync_boss_bar(&self, end_players: &[crate::players::PlayerSnapshot]) {
        let dragon_health = self
            .lock()
            .entities
            .values()
            .find(|e| e.dimension == Dimension::End && matches!(e.kind, EntityKind::End(EndEntity::Dragon(_))))
            .map(|e| e.health);
        let wanted: HashSet<i32> = if dragon_health.is_some() {
            end_players.iter().map(|p| p.entity_id).collect()
        } else {
            HashSet::new()
        };
        let fraction = dragon_health.map_or(0.0, |h| (h / end_dragon::DRAGON_MAX_HEALTH).clamp(0.0, 1.0));
        let mut rt = self.end_lock();
        for &player in wanted.difference(&rt.boss_viewers.clone()) {
            let payload = bossbar::encode_add(
                BOSS_BAR_UUID,
                &boss_title(),
                fraction,
                bossbar::COLOR_PINK,
                bossbar::DIVISION_NONE,
                BOSS_BAR_FLAGS,
            );
            self.players
                .send_to_entity(player, Packet::new(bossbar::SERVER_BOSS_BAR_ID, payload));
        }
        for &player in rt.boss_viewers.clone().difference(&wanted) {
            self.players.send_to_entity(
                player,
                Packet::new(bossbar::SERVER_BOSS_BAR_ID, bossbar::encode_remove(BOSS_BAR_UUID)),
            );
        }
        let existing: Vec<i32> = wanted.intersection(&rt.boss_viewers).copied().collect();
        if (fraction - rt.boss_health_sent).abs() > 1e-4 {
            for player in existing {
                self.players.send_to_entity(
                    player,
                    Packet::new(bossbar::SERVER_BOSS_BAR_ID, bossbar::encode_update_health(BOSS_BAR_UUID, fraction)),
                );
            }
        }
        rt.boss_health_sent = fraction;
        rt.boss_viewers = wanted;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{config::WorldConfig, players::JoinInfo};

    fn setup() -> (Arc<EntityManager>, Arc<PlayerRegistry>, Arc<World>, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("tsr-endfight-{}", rand::random::<u64>()));
        let world = Arc::new(World::open(WorldConfig { path: dir.clone(), ..WorldConfig::default() }).unwrap());
        let players = Arc::new(PlayerRegistry::new());
        let entities = EntityManager::new(players.clone(), world.clone());
        (entities, players, world, dir)
    }

    fn join(players: &PlayerRegistry, dim: Dimension, pos: [f64; 3], n: u128) -> (i32, crate::players::PacketReceiver) {
        let id = players.allocate_entity_id();
        let rx = players
            .join_in(
                JoinInfo {
                    entity_id: id,
                    uuid: Uuid::from_u128(n),
                    username: format!("p{n}"),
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

    fn drain(rx: &mut crate::players::PacketReceiver) -> Vec<Packet> {
        std::iter::from_fn(|| rx.try_recv().ok()).collect()
    }

    #[test]
    fn boss_bar_only_tracks_dragons_in_the_end() {
        let (entities, players, _world, dir) = setup();
        let (_, mut rx) = join(&players, Dimension::End, [0.5, 66.0, 20.5], 42);
        drain(&mut rx);
        entities.spawn_in(
            Dimension::Overworld,
            EntityKind::End(EndEntity::Dragon(DragonState::new(true))),
            [0.0, 70.0, 0.0],
            [0.0; 3],
        );
        entities.sync_boss_bar(&players.list());
        assert!(drain(&mut rx).iter().all(|p| p.id != bossbar::SERVER_BOSS_BAR_ID));

        entities.spawn_ender_dragon(true);
        entities.sync_boss_bar(&players.list());
        assert!(drain(&mut rx).iter().any(|p| p.id == bossbar::SERVER_BOSS_BAR_ID && p.payload[16] == 0));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn dragon_health_survives_entity_manager_restart() {
        let (entities, _players, world, dir) = setup();
        entities.end_ensure_initialized();
        let dragon = entities.end_entity_ids().into_iter().find(|(_, _, dragon)| *dragon).unwrap().0;
        assert_eq!(entities.hurt_dragon(dragon, 45.0, DamageSource::PlayerAttack, None), Some(false));
        entities.save().unwrap();
        let players = Arc::new(PlayerRegistry::new());
        let reopened = EntityManager::new(players, world.clone());
        reopened.end_ensure_initialized();
        let restored = reopened.list().into_iter().find(|e| matches!(e.kind, EntityKind::End(EndEntity::Dragon(_)))).unwrap();
        assert_eq!(restored.health, 155.0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_end_fight_is_isolated_shows_a_boss_bar_and_ends_with_the_exit_portal() {
        let (entities, players, world, dir) = setup();
        let (ow, mut ow_rx) = join(&players, Dimension::Overworld, [0.5, 70.0, 0.5], 1);
        let (end_player, mut end_rx) = join(&players, Dimension::End, [0.5, 66.0, 20.5], 2);
        drain(&mut ow_rx);
        drain(&mut end_rx);
        entities.tick();
        entities.tick();

        // 10 crystals and the dragon exist, with 8 reserved part ids after the dragon.
        let all = entities.list();
        let crystals = all.iter().filter(|e| matches!(e.kind, EntityKind::End(EndEntity::Crystal(_)))).count();
        assert_eq!(crystals, 10);
        let dragon = all.iter().find(|e| matches!(e.kind, EntityKind::End(EndEntity::Dragon(_)))).unwrap().clone();
        assert_eq!(dragon.health, 200.0);
        assert!(all.iter().all(|e| !(e.id > dragon.id && e.id <= dragon.id + 8)), "part ids are reserved");
        assert!(dragon.dimension == Dimension::End);

        // Boss bar goes to the End player only; the Overworld player sees nothing of it.
        let end_packets = drain(&mut end_rx);
        let bar: Vec<_> = end_packets.iter().filter(|p| p.id == bossbar::SERVER_BOSS_BAR_ID).collect();
        assert_eq!(bar.len(), 1);
        assert_eq!(&bar[0].payload[..16], BOSS_BAR_UUID.as_bytes());
        assert_eq!(bar[0].payload[16], 0, "add action");
        assert!(end_packets.iter().any(|p| p.id == play::SERVER_SPAWN_ENTITY_ID));
        let ow_packets = drain(&mut ow_rx);
        assert!(ow_packets.iter().all(|p| p.id != bossbar::SERVER_BOSS_BAR_ID));
        assert!(ow_packets.iter().all(|p| p.id != play::SERVER_SPAWN_ENTITY_ID), "no End entities leak to the Overworld");
        let _ = ow;

        // A body hit does reduced damage; the head does full damage and updates the bar.
        let attacker = Attacker { id: end_player, name: "p2".into(), pos: [0.0; 3] };
        let parts = end_dragon::part_boxes(dragon.pos, entities.get(dragon.id).map(|_| match entities.get(dragon.id).unwrap().kind {
            EntityKind::End(EndEntity::Dragon(s)) => s.heading,
            _ => 0.0,
        }).unwrap());
        let eye = [parts[2].pos[0], parts[2].pos[1] + 1.0, parts[2].pos[2]];
        let r = entities.attack_end_entity(eye, true, dragon.id + 3, 10.0, attacker.clone()).unwrap();
        assert!(r.accepted && !r.died);
        assert_eq!(entities.get(dragon.id).unwrap().health, 200.0 - 3.5);
        let eye = [parts[0].pos[0], parts[0].pos[1] + 1.0, parts[0].pos[2]];
        let r = entities.attack_end_entity(eye, true, dragon.id + 1, 10.0, attacker.clone()).unwrap();
        assert!(r.accepted);
        assert_eq!(entities.get(dragon.id).unwrap().health, 200.0 - 13.5);
        // Out of reach is rejected; non-End targets fall through.
        assert!(!entities.attack_end_entity([0.0, 0.0, 0.0], false, dragon.id + 1, 10.0, attacker.clone()).unwrap().accepted);
        assert!(entities.attack_end_entity(eye, true, 999_999, 1.0, attacker.clone()).is_none());
        entities.tick();
        let updates = drain(&mut end_rx);
        assert!(updates.iter().any(|p| p.id == bossbar::SERVER_BOSS_BAR_ID && p.payload[16] == 2), "health update");

        // Destroying a crystal explodes it, clears its bit and persists.
        let crystal = all.iter().find(|e| matches!(e.kind, EntityKind::End(EndEntity::Crystal(_)))).unwrap();
        let EntityKind::End(EndEntity::Crystal(c)) = &crystal.kind else { unreachable!() };
        let pillar = c.pillar.unwrap();
        assert!(entities.destroy_crystal(crystal.id, None));
        assert!(entities.get(crystal.id).is_none());
        assert!(!entities.end_fight().crystal_alive(pillar));
        assert!(!EndFight::load(&world.dim_root(Dimension::End)).crystal_alive(pillar));

        // Kill the dragon: death animation, then portal, egg and reward.
        let r = entities.attack_end_entity(eye, true, dragon.id + 1, 500.0, attacker).unwrap();
        assert!(r.died);
        assert_eq!(
            world.block_state_sync_in(Dimension::End, 1, end::podium_y(), 0).unwrap(),
            blocks::AIR,
            "portal stays inactive while the dragon dies"
        );
        for _ in 0..205 {
            entities.tick();
        }
        assert!(entities.get(dragon.id).is_none());
        for (x, y, z) in end::exit_portal_positions() {
            assert_eq!(world.block_state_sync_in(Dimension::End, x, y, z).unwrap(), end::END_PORTAL);
        }
        let (ex, ey, ez) = end::dragon_egg_pos();
        assert_eq!(world.block_state_sync_in(Dimension::End, ex, ey, ez).unwrap(), end::DRAGON_EGG);
        let fight = entities.end_fight();
        assert!(fight.killed && fight.portal_active);
        let loaded = EndFight::load(&world.dim_root(Dimension::End));
        assert!(loaded.killed && loaded.portal_active);
        let xp: i32 = entities
            .list()
            .iter()
            .filter_map(|e| match e.kind {
                EntityKind::ExperienceOrb { value, .. } => Some(value),
                _ => None,
            })
            .sum();
        assert_eq!(xp, 12_000, "first kill pays 12000 xp");
        let tail = drain(&mut end_rx);
        assert!(tail.iter().any(|p| p.id == bossbar::SERVER_BOSS_BAR_ID && p.payload[16] == 1), "boss bar removed");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn eye_of_ender_entity_flies_and_drops_or_breaks() {
        let (entities, players, _world, dir) = setup();
        let (_id, mut rx) = join(&players, Dimension::Overworld, [0.5, 70.0, 0.5], 3);
        let eye = entities.spawn_eye_of_ender(Dimension::Overworld, [0.5, 70.0, 0.5], [900.0, 20.0, 0.5], true);
        entities.tick();
        let spawn = drain(&mut rx);
        assert!(spawn.iter().any(|p| p.id == play::SERVER_SPAWN_ENTITY_ID));
        let start = entities.get(eye).unwrap().pos;
        for _ in 0..30 {
            entities.tick();
        }
        let mid = entities.get(eye).unwrap().pos;
        assert!(mid[0] > start[0] + 5.0 && mid[1] > start[1]);
        for _ in 0..60 {
            entities.tick();
        }
        assert!(entities.get(eye).is_none());
        assert!(
            entities.list().iter().any(|e| matches!(&e.kind, EntityKind::Item { stack, .. } if stack.item_id == end_dragon::ITEM_ENDER_EYE)),
            "surviving eye drops as an item"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn endermen_spawn_in_the_end_and_teleport_when_hurt() {
        let (entities, players, _world, dir) = setup();
        let (_id, _rx) = join(&players, Dimension::End, [0.5, 64.0, 0.5], 4);
        for _ in 0..400 {
            entities.tick();
        }
        let endermen: Vec<_> = entities
            .list()
            .into_iter()
            .filter(|e| matches!(&e.kind, EntityKind::Mob(m) if m.kind == MobKind::Enderman))
            .collect();
        assert!(!endermen.is_empty(), "endermen spawn in the End");
        assert!(endermen.iter().all(|e| e.dimension == Dimension::End));
        let victim = &endermen[0];
        let before = victim.pos;
        {
            let mut inner = entities.lock();
            if let EntityKind::Mob(m) = &mut inner.entities.get_mut(&victim.id).unwrap().kind {
                m.end.teleport = Some(TeleportRequest::Random);
            }
        }
        entities.tick();
        let after = entities.get(victim.id).unwrap().pos;
        assert_ne!(before, after, "requested teleport moves the enderman");
        let _ = std::fs::remove_dir_all(dir);
    }
}
