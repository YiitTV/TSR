//! Witch, vindicator and evoker (swamp huts and woodland mansions): simple hostile mobs.
//! Vindicators and evokers use the generic melee AI of `mobs`; witches keep their distance and throw
//! splash potions of harming / poison / slowness through the thrown potion projectile.

use rand::Rng;

use crate::{
    brewing,
    inventory::ItemStack,
    game_state::Difficulty,
    mobs::{MobKind, MobState, MobStepOutcome, RangedShot},
};

pub const ENTITY_TYPE_EVOKER: i32 = 46;
pub const ENTITY_TYPE_VINDICATOR: i32 = 140;
pub const ENTITY_TYPE_WITCH: i32 = 144;

/// Witches throw one potion every 60 ticks (vanilla `RangedAttackGoal(1.0, 60, 10.0)`).
pub const WITCH_COOLDOWN: u16 = 60;
pub const WITCH_RANGE: f64 = 10.0;
pub const POTION_SPEED: f64 = 0.75;

pub fn is_illager_kind(kind: MobKind) -> bool {
    matches!(kind, MobKind::Witch | MobKind::Vindicator | MobKind::Evoker)
}

/// Mob kind of a structure mob marker (`witch`, `vindicator`, `evoker`).
pub fn kind_of(name: &str) -> Option<MobKind> {
    match name {
        "witch" => Some(MobKind::Witch),
        "vindicator" => Some(MobKind::Vindicator),
        "evoker" => Some(MobKind::Evoker),
        _ => None,
    }
}

/// A thrown potion is encoded in a [`RangedShot`] as a negative `base_damage` of `-(potion id)`.
pub fn shot_potion(shot: &RangedShot) -> Option<u8> {
    (shot.base_damage < 0.0).then(|| (-shot.base_damage) as u8)
}

#[allow(clippy::too_many_arguments)]
pub fn step_witch_target(
    mob: &mut MobState,
    mob_id: i32,
    pos: [f64; 3],
    eye_from: [f64; 3],
    target_pos: [f64; 3],
    dist: f64,
    yaw: f32,
    pitch: f32,
    difficulty: Difficulty,
    rng: &mut impl Rng,
) -> MobStepOutcome {
    let speed = mob.kind.walk_speed();
    let horiz = (target_pos[0] - pos[0]).hypot(target_pos[2] - pos[2]);
    let desired_move = if horiz > 1e-4 {
        let (dx, dz) = ((target_pos[0] - pos[0]) / horiz, (target_pos[2] - pos[2]) / horiz);
        if dist > WITCH_RANGE - 2.0 {
            [dx * speed, dz * speed]
        } else if dist < 4.0 {
            [-dx * speed * 0.8, -dz * speed * 0.8]
        } else {
            [0.0, 0.0]
        }
    } else {
        [0.0, 0.0]
    };
    let ranged_attack = if dist <= WITCH_RANGE && mob.attack_cooldown == 0 && difficulty != Difficulty::Peaceful {
        mob.attack_cooldown = WITCH_COOLDOWN;
        let potion = if dist >= 8.0 && rng.gen_bool(0.5) { brewing::id::POISON } else { brewing::id::HARMING };
        let dx = target_pos[0] - eye_from[0];
        let dz = target_pos[2] - eye_from[2];
        let dy = (target_pos[1] + 1.1) - eye_from[1] + dx.hypot(dz) * 0.2;
        let len = (dx * dx + dy * dy + dz * dz).sqrt().max(1e-6);
        Some(RangedShot {
            shooter_id: mob_id,
            shooter_name: mob.kind.display_name().to_owned(),
            origin: eye_from,
            vel: [dx / len * POTION_SPEED, dy / len * POTION_SPEED, dz / len * POTION_SPEED],
            base_damage: -f64::from(potion),
        })
    } else {
        None
    };
    MobStepOutcome { desired_move, yaw, pitch, melee_attack: None, ranged_attack, swell_changed: None, explode: false }
}

/// Death loot (witch: sticks, bottles and potion ingredients; illagers drop nothing without raids).
pub fn roll_loot(kind: MobKind, rng: &mut impl Rng) -> Vec<ItemStack> {
    let mut out = Vec::new();
    if kind == MobKind::Witch {
        for (name, max) in [("stick", 2), ("glass_bottle", 2), ("glowstone_dust", 2), ("gunpowder", 2), ("redstone", 2), ("spider_eye", 2), ("sugar", 2)] {
            if rng.gen_bool(0.4) {
                if let Some((id, _)) = crate::commands::items::resolve_item(name) {
                    out.push(ItemStack::new(id, rng.gen_range(1..=max)));
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::{SeedableRng, rngs::StdRng};

    #[test]
    fn witch_throws_harming_or_poison_when_in_range() {
        let mut rng = StdRng::seed_from_u64(1);
        let mut mob = MobState::new(MobKind::Witch, false);
        let out = step_witch_target(&mut mob, 5, [0.0, 64.0, 0.0], [0.0, 65.6, 0.0], [6.0, 64.0, 0.0], 6.0, 0.0, 0.0, Difficulty::Normal, &mut rng);
        let shot = out.ranged_attack.expect("witch throws");
        let potion = shot_potion(&shot).unwrap();
        assert!(potion == brewing::id::HARMING || potion == brewing::id::POISON);
        assert!(shot.vel[0] > 0.0 && mob.attack_cooldown == WITCH_COOLDOWN);
        // Cooldown prevents a second throw.
        let again = step_witch_target(&mut mob, 5, [0.0, 64.0, 0.0], [0.0, 65.6, 0.0], [6.0, 64.0, 0.0], 6.0, 0.0, 0.0, Difficulty::Normal, &mut rng);
        assert!(again.ranged_attack.is_none());
    }

    #[test]
    fn kinds_have_vanilla_ids() {
        assert_eq!(MobKind::Witch.type_id(), 144);
        assert_eq!(MobKind::Vindicator.type_id(), 140);
        assert_eq!(MobKind::Evoker.type_id(), 46);
        assert_eq!(kind_of("witch"), Some(MobKind::Witch));
        assert!(MobKind::Vindicator.is_hostile() && MobKind::Vindicator.base_melee_damage() > 0.0);
    }
}
