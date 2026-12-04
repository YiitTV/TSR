//! Burning mobs for the [`EntityManager`]: igniting (fire aspect, flame arrows,
//! fireballs) and applying fire damage after the tick released its lock.

use super::*;
use crate::fire::FireDamage;

impl EntityManager {
    /// Sets a living mob on fire for at least `ticks`. `false` when the entity is
    /// not a mob or is immune (blazes, ghasts, magma cubes, zombified piglins, wither skeletons).
    pub fn ignite_mob(&self, id: i32, ticks: i32) -> bool {
        let mut inner = self.lock();
        let Some(entity) = inner.entities.get_mut(&id) else {
            return false;
        };
        if entity.dying_ticks.is_some() {
            return false;
        }
        match &mut entity.kind {
            EntityKind::Mob(mob) if !crate::fire::mob_fire_immune(mob.kind) => {
                mob.fire.ignite(ticks);
                true
            }
            _ => false,
        }
    }

    /// Whether the mob is currently burning.
    pub fn is_burning(&self, id: i32) -> bool {
        let inner = self.lock();
        matches!(
            inner.entities.get(&id).map(|e| &e.kind),
            Some(EntityKind::Mob(mob)) if mob.fire.on_fire()
        )
    }

    /// Hurts mobs with fire damage (`in_fire`, `on_fire`, `lava`, `campfire`) and
    /// tells viewers about the damage and deaths.
    pub(super) fn apply_fire_hurts(&self, hurts: Vec<(i32, FireDamage, f32)>, now: u64) {
        for (id, kind, amount) in hurts {
            let Some(hit) = crate::combat::hurt_entity(self, id, amount, now) else {
                continue;
            };
            let _ = hit.applied;
            let damage_event = crate::combat::encode_damage_event(id, kind.source(), None);
            let status = play::encode_entity_status(id, crate::combat::ENTITY_STATUS_DEATH);
            for viewer in self.viewers_of(id) {
                self.players.send_to_entity(
                    viewer,
                    Packet::new(crate::combat::SERVER_DAMAGE_EVENT_ID, damage_event.clone()),
                );
                if hit.died {
                    self.players.send_to_entity(viewer, Packet::new(play::SERVER_ENTITY_STATUS_ID, status.clone()));
                }
            }
        }
    }
}
