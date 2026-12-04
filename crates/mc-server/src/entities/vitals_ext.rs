//! Mob vitals for the [`EntityManager`]: status effects on mobs (poison,
//! regeneration, slowness, invisibility, ... from splash potions, tipped
//! arrows and `/effect`), drowning of air breathing mobs and the shared entity
//! flags byte (metadata index 0) that the fire and invisibility code write.
//! Lives in a child module of `entities` to use the manager's private state.

use std::collections::HashMap;

use super::*;
use crate::{
    effects::{self, ActiveEffect, ActiveEffects, EffectCommand, EffectType},
    vitals,
};

/// Per-mob state that is not part of the entity record.
#[derive(Default)]
pub(super) struct MobVitals {
    effects: HashMap<i32, ActiveEffects>,
    air: HashMap<i32, i32>,
    flags: HashMap<i32, u8>,
}

/// Mobs that do not drown (undead breathe underwater; the others are fire or
/// slime mobs that this server does not drown).
fn breathes_underwater(kind: &EntityKind) -> bool {
    kind.is_undead()
        || matches!(
            kind,
            EntityKind::Mob(mob)
                if matches!(mob.kind, MobKind::Blaze | MobKind::Ghast | MobKind::MagmaCube)
        )
}

impl EntityManager {
    fn vitals_lock(&self) -> MutexGuard<'_, MobVitals> {
        self.vitals.lock().unwrap_or_else(|error| error.into_inner())
    }

    fn send_to_viewers_of(&self, id: i32, packet_id: i32, payload: &[u8]) {
        for viewer in self.viewers_of(id) {
            self.players
                .send_to_entity(viewer, Packet::new(packet_id, payload.to_vec()));
        }
    }

    /// Current entity flags byte (metadata index 0) tracked for `id`.
    pub fn entity_flags(&self, id: i32) -> u8 {
        self.vitals_lock().flags.get(&id).copied().unwrap_or(0)
    }

    /// Sets or clears flag `bit` (see `vitals::FLAG_*`) on entity `id` and
    /// broadcasts the whole flags byte. The fire code uses this for
    /// `FLAG_ON_FIRE`. Returns whether the byte changed.
    pub fn set_entity_flag(&self, id: i32, bit: u8, on: bool) -> bool {
        if self.get(id).is_none() {
            return false;
        }
        let flags = {
            let mut vitals = self.vitals_lock();
            let entry = vitals.flags.entry(id).or_insert(0);
            let updated = if on { *entry | bit } else { *entry & !bit };
            if updated == *entry {
                return false;
            }
            *entry = updated;
            updated
        };
        let payload = vitals::encode_flags_metadata(id, flags);
        self.send_to_viewers_of(id, play::SERVER_ENTITY_METADATA_ID, &payload);
        true
    }

    /// Whether mob `id` currently has `effect`.
    pub fn has_mob_effect(&self, id: i32, effect: EffectType) -> bool {
        self.vitals_lock().effects.get(&id).is_some_and(|e| e.has(effect))
    }

    /// Remaining ticks of `effect` on mob `id`.
    pub fn mob_effect_duration(&self, id: i32, effect: EffectType) -> Option<i32> {
        self.vitals_lock()
            .effects
            .get(&id)
            .and_then(|e| e.get(effect))
            .map(|active| active.duration_ticks)
    }

    /// Air supply of mob `id` (full when it was never tracked).
    pub fn mob_air(&self, id: i32) -> i32 {
        self.vitals_lock().air.get(&id).copied().unwrap_or(vitals::MAX_AIR)
    }

    /// Applies a potion/`/effect` command to a living mob: instant effects heal
    /// (harm undead) or hurt, everything else becomes a ticking effect that is
    /// announced to the viewers with Entity Effect (`0x82`).
    pub fn apply_effect_command(&self, id: i32, command: EffectCommand) -> bool {
        let Some(entity) = self.get(id) else {
            return false;
        };
        if !matches!(entity.kind, EntityKind::Mob(_)) || self.is_dying(id) {
            return false;
        }
        match command {
            EffectCommand::Clear(which) => {
                let (removed, packets) = {
                    let mut vitals = self.vitals_lock();
                    let Some(active) = vitals.effects.get_mut(&id) else {
                        return false;
                    };
                    let had_invisibility = active.has(EffectType::Invisibility);
                    let (count, packets) = match which {
                        Some(effect) => {
                            let (removed, packets) = active.remove(id, effect);
                            (usize::from(removed), packets)
                        }
                        None => active.clear(id),
                    };
                    let now_invisible = active.has(EffectType::Invisibility);
                    if active.is_empty() {
                        vitals.effects.remove(&id);
                    }
                    (count > 0, (packets, had_invisibility && !now_invisible))
                };
                let (packets, lost_invisibility) = packets;
                for pkt in packets.into_iter().filter(|p| p.id == play::SERVER_REMOVE_ENTITY_EFFECT_ID) {
                    self.send_to_viewers_of(id, pkt.id, &pkt.payload);
                }
                if lost_invisibility {
                    self.set_entity_flag(id, vitals::FLAG_INVISIBLE, false);
                }
                removed
            }
            EffectCommand::Give { effect, duration_ticks, amplifier, hide_particles } => {
                if effect.is_instant() {
                    let intensity = effects::instant_intensity(duration_ticks);
                    let undead = entity.kind.is_undead();
                    let (base, heals) = match effect {
                        EffectType::InstantHealth => (effects::instant_health_amount(amplifier), !undead),
                        _ => (effects::instant_damage_amount(amplifier), undead),
                    };
                    let amount = effects::scaled_instant(base, intensity);
                    if heals {
                        self.heal(id, amount);
                    } else {
                        self.damage(id, amount);
                    }
                    return true;
                }
                let active = ActiveEffect::new(effect, duration_ticks, amplifier, hide_particles);
                let packets = self.vitals_lock().effects.entry(id).or_default().apply(id, active);
                for pkt in packets.into_iter().filter(|p| p.id == play::SERVER_ENTITY_EFFECT_ID) {
                    self.send_to_viewers_of(id, pkt.id, &pkt.payload);
                }
                if effect == EffectType::Invisibility {
                    self.set_entity_flag(id, vitals::FLAG_INVISIBLE, true);
                }
                true
            }
        }
    }

    /// One tick of every mob's effects and air supply. Called by [`EntityManager::tick`].
    pub(super) fn tick_mob_vitals(&self) {
        struct MobProbe {
            id: i32,
            dim: Dimension,
            pos: [f64; 3],
            height: f64,
            breathes: bool,
        }
        let probes: Vec<MobProbe> = {
            let inner = self.lock();
            inner
                .entities
                .values()
                .filter(|e| matches!(e.kind, EntityKind::Mob(_)) && e.dying_ticks.is_none())
                .map(|e| MobProbe {
                    id: e.id,
                    dim: e.dimension,
                    pos: e.pos,
                    height: e.kind.height(),
                    breathes: breathes_underwater(&e.kind),
                })
                .collect()
        };
        let live: std::collections::HashSet<i32> = probes.iter().map(|p| p.id).collect();
        {
            let mut vitals = self.vitals_lock();
            vitals.effects.retain(|id, _| live.contains(id));
            vitals.air.retain(|id, _| live.contains(id));
            vitals.flags.retain(|id, _| live.contains(id));
        }

        // Air supply: only mobs that are (or were) submerged are tracked.
        for probe in &probes {
            let eye_y = probe.pos[1] + probe.height * 0.85;
            let submerged =
                vitals::point_in_water(&self.world, probe.dim, probe.pos[0], eye_y, probe.pos[2]);
            let current = self.vitals_lock().air.get(&probe.id).copied();
            if current.is_none() && !submerged {
                continue;
            }
            let tick = vitals::tick_air(
                current.unwrap_or(vitals::MAX_AIR),
                submerged,
                probe.breathes,
                0,
                0,
            );
            {
                let mut vitals = self.vitals_lock();
                if tick.air >= vitals::MAX_AIR {
                    vitals.air.remove(&probe.id);
                } else {
                    vitals.air.insert(probe.id, tick.air);
                }
            }
            if tick.drown {
                self.damage(probe.id, vitals::DROWN_DAMAGE);
            }
        }

        // Status effects.
        let ids: Vec<i32> = self.vitals_lock().effects.keys().copied().collect();
        for id in ids {
            let Some(snapshot) = self.get(id) else {
                continue;
            };
            // Effect maths runs on a dummy 10 hp so mobs above 20 hp regenerate too.
            let mut dummy = 10.0_f32;
            let (result, lost_invisibility) = {
                let mut vitals = self.vitals_lock();
                let Some(active) = vitals.effects.get_mut(&id) else {
                    continue;
                };
                let had = active.has(EffectType::Invisibility);
                let result = active.tick(id, &mut dummy, true);
                let lost = had && !active.has(EffectType::Invisibility);
                if active.is_empty() {
                    vitals.effects.remove(&id);
                }
                (result, lost)
            };
            for pkt in result
                .packets
                .into_iter()
                .filter(|p| p.id == play::SERVER_REMOVE_ENTITY_EFFECT_ID)
            {
                self.send_to_viewers_of(id, pkt.id, &pkt.payload);
            }
            if lost_invisibility {
                self.set_entity_flag(id, vitals::FLAG_INVISIBLE, false);
            }
            if dummy > 10.0 {
                self.heal(id, dummy - 10.0);
            } else if dummy < 10.0 && snapshot.health > 1.0 {
                // Poison hurts but never kills.
                self.damage(id, (10.0 - dummy).min(snapshot.health - 1.0));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{config::WorldConfig, players::JoinInfo};

    fn manager() -> (Arc<EntityManager>, Arc<PlayerRegistry>) {
        let world = Arc::new(
            World::open(WorldConfig {
                path: std::env::temp_dir().join(format!("rustmc-mobvitals-{}", rand::random::<u64>())),
                ..WorldConfig::default()
            })
            .unwrap(),
        );
        let players = Arc::new(PlayerRegistry::new());
        (EntityManager::new(players.clone(), world), players)
    }

    fn give(effect: EffectType, duration_ticks: i32, amplifier: u8) -> EffectCommand {
        EffectCommand::Give { effect, duration_ticks, amplifier, hide_particles: false }
    }

    /// A still mob on solid ground with a viewer registered.
    fn mob_with_viewer(
        entities: &Arc<EntityManager>,
        players: &Arc<PlayerRegistry>,
        kind: MobKind,
    ) -> (i32, crate::players::PacketReceiver) {
        let receiver = players
            .join(JoinInfo {
                entity_id: 900,
                uuid: Uuid::from_u128(900),
                username: "viewer".to_owned(),
                properties: Vec::new(),
                game_mode: 0,
                x: 0.5,
                y: 65.0,
                z: 0.5,
                yaw: 0.0,
                pitch: 0.0,
            })
            .unwrap();
        let id = entities.spawn_mob(kind, [0.5, 65.0, 0.5], true);
        entities.sync_viewer(900);
        (id, receiver)
    }

    fn drain(receiver: &mut crate::players::PacketReceiver) -> Vec<Packet> {
        let mut out = Vec::new();
        while let Ok(packet) = receiver.try_recv() {
            out.push(packet);
        }
        out
    }

    #[test]
    fn poison_ticks_on_mobs_but_never_kills_and_expires() {
        let (entities, players) = manager();
        let (id, mut rx) = mob_with_viewer(&entities, &players, MobKind::Cow);
        let start = entities.get(id).unwrap().health;
        drain(&mut rx);
        assert!(entities.apply_effect_command(id, give(EffectType::Poison, 100, 0)));
        assert!(entities.has_mob_effect(id, EffectType::Poison));
        let sent = drain(&mut rx);
        assert!(sent.iter().any(|p| p.id == play::SERVER_ENTITY_EFFECT_ID));
        for _ in 0..30 {
            entities.tick_mob_vitals();
        }
        let after = entities.get(id).unwrap().health;
        assert!(after < start, "poison should hurt: {start} -> {after}");
        for _ in 0..200 {
            entities.tick_mob_vitals();
        }
        assert!(!entities.has_mob_effect(id, EffectType::Poison));
        assert!(entities.get(id).unwrap().health >= 1.0, "poison never kills");
        let sent = drain(&mut rx);
        assert!(sent.iter().any(|p| p.id == play::SERVER_REMOVE_ENTITY_EFFECT_ID));
    }

    #[test]
    fn regeneration_heals_a_wounded_mob() {
        let (entities, players) = manager();
        let (id, _rx) = mob_with_viewer(&entities, &players, MobKind::Cow);
        entities.damage(id, 5.0);
        let wounded = entities.get(id).unwrap().health;
        entities.apply_effect_command(id, give(EffectType::Regeneration, 200, 1));
        for _ in 0..100 {
            entities.tick_mob_vitals();
        }
        assert!(entities.get(id).unwrap().health > wounded);
    }

    #[test]
    fn instant_effects_and_clearing() {
        let (entities, players) = manager();
        let (id, _rx) = mob_with_viewer(&entities, &players, MobKind::Pig);
        entities.damage(id, 6.0);
        let hurt = entities.get(id).unwrap().health;
        entities.apply_effect_command(
            id,
            give(EffectType::InstantHealth, effects::instant_intensity_duration(1.0), 0),
        );
        assert!(entities.get(id).unwrap().health > hurt);
        entities.apply_effect_command(id, give(EffectType::Slowness, 400, 0));
        entities.apply_effect_command(id, give(EffectType::Weakness, 400, 0));
        assert!(entities.has_mob_effect(id, EffectType::Slowness));
        assert!(entities.apply_effect_command(id, EffectCommand::Clear(Some(EffectType::Slowness))));
        assert!(!entities.has_mob_effect(id, EffectType::Slowness));
        assert!(entities.has_mob_effect(id, EffectType::Weakness));
        assert!(entities.apply_effect_command(id, EffectCommand::Clear(None)));
        assert!(!entities.has_mob_effect(id, EffectType::Weakness));
    }

    #[test]
    fn invisible_mobs_broadcast_the_flag_bit() {
        let (entities, players) = manager();
        let (id, mut rx) = mob_with_viewer(&entities, &players, MobKind::Zombie);
        drain(&mut rx);
        entities.apply_effect_command(id, give(EffectType::Invisibility, 40, 0));
        assert_eq!(entities.entity_flags(id), vitals::FLAG_INVISIBLE);
        let sent = drain(&mut rx);
        let meta = sent
            .iter()
            .find(|p| p.id == play::SERVER_ENTITY_METADATA_ID)
            .expect("metadata broadcast");
        assert_eq!(meta.payload, vitals::encode_flags_metadata(id, 0x20));
        // Fire shares the same byte.
        assert!(entities.set_entity_flag(id, vitals::FLAG_ON_FIRE, true));
        assert_eq!(entities.entity_flags(id), 0x21);
        assert!(!entities.set_entity_flag(id, vitals::FLAG_ON_FIRE, true));
        for _ in 0..60 {
            entities.tick_mob_vitals();
        }
        assert_eq!(entities.entity_flags(id), vitals::FLAG_ON_FIRE);
    }

    #[test]
    fn invisible_players_broadcast_flag_bytes_to_viewers_and_self() {
        let (_entities, players) = manager();
        let mut watcher = players
            .join(JoinInfo {
                entity_id: 60,
                uuid: Uuid::from_u128(60),
                username: "watcher".to_owned(),
                properties: Vec::new(),
                game_mode: 0,
                x: 0.5,
                y: 65.0,
                z: 0.5,
                yaw: 0.0,
                pitch: 0.0,
            })
            .unwrap();
        let mut ghost = players
            .join(JoinInfo {
                entity_id: 61,
                uuid: Uuid::from_u128(61),
                username: "ghost".to_owned(),
                properties: Vec::new(),
                game_mode: 0,
                x: 2.5,
                y: 65.0,
                z: 0.5,
                yaw: 0.0,
                pitch: 0.0,
            })
            .unwrap();
        drain(&mut watcher);
        drain(&mut ghost);
        assert!(players.set_invisible(61, true));
        assert!(!players.set_invisible(61, true));
        let expect = vitals::encode_flags_metadata(61, 0x20);
        for rx in [&mut watcher, &mut ghost] {
            let meta = drain(rx)
                .into_iter()
                .find(|p| p.id == play::SERVER_ENTITY_METADATA_ID)
                .expect("metadata packet");
            // Pose metadata: id, index 0 flags byte, index 6 pose, terminator.
            assert_eq!(meta.payload[..4], expect[..4]);
            assert_eq!(meta.payload[3], 0x20);
        }
        // Sneaking while invisible keeps both bits.
        players.set_pose(61, true, false);
        let meta = drain(&mut watcher)
            .into_iter()
            .find(|p| p.id == play::SERVER_ENTITY_METADATA_ID)
            .unwrap();
        assert_eq!(meta.payload[3], 0x22);
        players.set_invisible(61, false);
        let meta = drain(&mut watcher)
            .into_iter()
            .find(|p| p.id == play::SERVER_ENTITY_METADATA_ID)
            .unwrap();
        assert_eq!(meta.payload[3], 0x02);
    }

    #[test]
    fn air_breathing_mobs_drown_in_water_and_undead_do_not() {
        let (entities, players) = manager();
        let (cow, _rx) = mob_with_viewer(&entities, &players, MobKind::Cow);
        let zombie = entities.spawn_mob(MobKind::Zombie, [0.5, 65.0, 0.5], true);
        // Flood the column the mobs stand in.
        for y in 65..69 {
            entities.world.set_block_sync_in(Dimension::Overworld, 0, y, 0, crate::blocks::WATER).unwrap();
        }
        let cow_start = entities.get(cow).unwrap().health;
        let zombie_start = entities.get(zombie).unwrap().health;
        for _ in 0..40 {
            entities.tick_mob_vitals();
        }
        assert!(entities.mob_air(cow) < vitals::MAX_AIR);
        assert_eq!(entities.mob_air(zombie), vitals::MAX_AIR);
        assert_eq!(entities.get(cow).unwrap().health, cow_start);
        for _ in 0..330 {
            entities.tick_mob_vitals();
        }
        assert!(entities.get(cow).unwrap().health < cow_start, "the cow drowned a little");
        assert_eq!(entities.get(zombie).unwrap().health, zombie_start);
    }
}
