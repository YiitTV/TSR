//! Vanilla experience level math, experience orb constants/metadata, ore/mob/furnace
//! XP sources, and player XP mutation helpers.

use mc_protocol::codec::PacketWriter;
use rand::Rng;

use crate::{mobs::MobKind, world::PlayerState};

/// Registry id of `minecraft:experience_orb` in 1.21.11 (`entities.json`).
pub const EXPERIENCE_ORB_ENTITY_TYPE: i32 = 49;
/// Metadata index of `value` on `experience_orb` (`entities.json`: index 8).
pub const ORB_METADATA_VALUE_INDEX: u8 = 8;
/// Metadata serializer id for `int` (`varint`) in protocol 774.
pub const METADATA_INT: i32 = 1;

pub const ORB_HALF_WIDTH: f64 = 0.25;
pub const ORB_HEIGHT: f64 = 0.5;
pub const ORB_GRAVITY: f64 = 0.03;
pub const ORB_DRAG: f64 = 0.98;
pub const ORB_GROUND_FRICTION: f64 = 0.8;
pub const ORB_FOLLOW_RANGE: f64 = 8.0;
pub const ORB_MERGE_RANGE: f64 = 1.0;
pub const ORB_MAX_VALUE: i32 = 32_767;

/// Action sent via `PlayerCommand::Experience` by `/xp` and `/experience`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum XpAction {
    AddPoints(i32),
    AddLevels(i32),
    SetPoints(i32),
    SetLevels(i32),
}

/// Set Entity Metadata (`0x61`) carrying an experience orb's XP value (index 8, varint).
pub fn encode_orb_metadata(entity_id: i32, value: i32) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_varint(entity_id);
    writer.put_u8(ORB_METADATA_VALUE_INDEX);
    writer.put_varint(METADATA_INT);
    writer.put_varint(value.max(1));
    writer.put_u8(0xff);
    writer.into_inner()
}

/// Vanilla XP needed to advance from `level` to `level + 1`.
pub fn xp_for_next_level(level: i32) -> i32 {
    let level = level.max(0);
    if level >= 30 {
        112 + (level - 30) * 9
    } else if level >= 15 {
        37 + (level - 15) * 5
    } else {
        7 + level * 2
    }
}

/// Vanilla cumulative XP required to reach the start of `level`.
pub fn total_xp_for_level(level: i32) -> i32 {
    let l = i64::from(level.max(0));
    let total = if l <= 16 {
        l * l + 6 * l
    } else if l <= 31 {
        (5 * l * l - 81 * l) / 2 + 360
    } else {
        (9 * l * l - 325 * l) / 2 + 2220
    };
    total.min(i64::from(i32::MAX)) as i32
}

/// Converts a cumulative XP total into `(level, bar_progress)`.
pub fn level_and_bar_from_total(total: i32) -> (i32, f32) {
    let mut remaining = total.max(0);
    let mut level = 0_i32;
    loop {
        let needed = xp_for_next_level(level);
        if remaining < needed {
            let bar = (remaining as f32 / needed as f32).clamp(0.0, 1.0);
            return (level, bar);
        }
        remaining -= needed;
        level = level.saturating_add(1);
    }
}

/// Recomputes `xp_total` consistently from `xp_level` and `xp_progress`.
pub fn recompute_total(level: i32, progress: f32) -> i32 {
    let level = level.max(0);
    let base = total_xp_for_level(level);
    let in_level = (progress.clamp(0.0, 1.0) * xp_for_next_level(level) as f32).round() as i32;
    base.saturating_add(in_level.clamp(0, xp_for_next_level(level) - 1))
}

/// Adds (or subtracts, if negative) experience points on `state`.
/// Returns `true` when the player crossed a multiple of 5 levels upward (levelup chime).
pub fn add_points(state: &mut PlayerState, points: i32) -> bool {
    let prev_level = state.xp_level;
    let current_total = recompute_total(state.xp_level, state.xp_progress);
    let new_total = (i64::from(current_total) + i64::from(points))
        .clamp(0, i64::from(i32::MAX)) as i32;
    let (level, bar) = level_and_bar_from_total(new_total);
    state.xp_level = level;
    state.xp_progress = bar;
    state.xp_total = new_total;
    crossed_levelup_sound(prev_level, level)
}

/// Adds (or subtracts) experience levels, preserving current bar progress when
/// the resulting level is `>= 0`. Returns `true` when crossing a multiple-of-5 milestone.
pub fn add_levels(state: &mut PlayerState, levels: i32) -> bool {
    let prev_level = state.xp_level;
    let next_level = i64::from(state.xp_level) + i64::from(levels);
    if next_level < 0 {
        reset(state);
        return false;
    }
    let level = next_level.min(i64::from(i32::MAX)) as i32;
    state.xp_level = level;
    state.xp_total = recompute_total(state.xp_level, state.xp_progress);
    crossed_levelup_sound(prev_level, level)
}

/// Sets total experience points, updating level and bar accordingly.
pub fn set_points(state: &mut PlayerState, points: i32) {
    let total = points.max(0);
    let (level, bar) = level_and_bar_from_total(total);
    state.xp_level = level;
    state.xp_progress = bar;
    state.xp_total = total;
}

/// Sets experience level (resetting bar progress to 0 and updating total XP).
pub fn set_levels(state: &mut PlayerState, levels: i32) {
    let level = levels.max(0);
    state.xp_level = level;
    state.xp_progress = 0.0;
    state.xp_total = total_xp_for_level(level);
}

/// Applies an [`XpAction`] from `/xp` or `/experience`. Returns `true` if a levelup sound applies.
pub fn apply_action(state: &mut PlayerState, action: XpAction) -> bool {
    match action {
        XpAction::AddPoints(n) => add_points(state, n),
        XpAction::AddLevels(n) => add_levels(state, n),
        XpAction::SetPoints(n) => {
            set_points(state, n);
            false
        }
        XpAction::SetLevels(n) => {
            set_levels(state, n);
            false
        }
    }
}

/// Resets a player's experience to 0 (e.g. on death without `keepInventory`).
pub fn reset(state: &mut PlayerState) {
    state.xp_level = 0;
    state.xp_progress = 0.0;
    state.xp_total = 0;
}

/// Vanilla XP dropped when a player dies: `min(7 * level, 100)`.
pub fn death_drop_xp(level: i32) -> i32 {
    level.max(0).saturating_mul(7).min(100)
}

fn crossed_levelup_sound(prev_level: i32, new_level: i32) -> bool {
    new_level > prev_level && (new_level / 5) > (prev_level / 5)
}

/// Splits a total XP drop into vanilla orb sizes.
pub fn split_orb_values(mut total: i32) -> Vec<i32> {
    const SIZES: &[i32] = &[2477, 1237, 617, 307, 149, 73, 37, 17, 7, 3, 1];
    let mut orbs = Vec::new();
    while total > 0 {
        let size = SIZES.iter().copied().find(|&s| total >= s).unwrap_or(1);
        orbs.push(size);
        total -= size;
    }
    orbs
}

/// Vanilla mob kill XP: passive 1..=3, hostile 5.
pub fn mob_xp(kind: MobKind, rng: &mut impl Rng) -> i32 {
    if kind.is_hostile() {
        5
    } else {
        rng.gen_range(1..=3)
    }
}

/// Vanilla ore mining XP ranges (inclusive).
pub fn ore_xp_range(block_name: &str) -> Option<(i32, i32)> {
    match block_name {
        "coal_ore" | "deepslate_coal_ore" => Some((0, 2)),
        "diamond_ore" | "deepslate_diamond_ore" => Some((3, 7)),
        "emerald_ore" | "deepslate_emerald_ore" => Some((3, 7)),
        "lapis_ore" | "deepslate_lapis_ore" => Some((2, 5)),
        "redstone_ore" | "deepslate_redstone_ore" => Some((1, 5)),
        "nether_quartz_ore" => Some((2, 5)),
        _ => None,
    }
}

pub fn roll_ore_xp(block_name: &str, rng: &mut impl Rng) -> i32 {
    let Some((min, max)) = ore_xp_range(block_name) else {
        return 0;
    };
    rng.gen_range(min..=max)
}

/// Converts accumulated fractional furnace XP to an integer amount using vanilla
/// rounding (`floor(xp) + (roll < frac(xp))`).
pub fn furnace_xp_amount(stored_xp: f32, roll: f32) -> i32 {
    if !stored_xp.is_finite() || stored_xp <= 0.0 {
        return 0;
    }
    let whole = stored_xp.floor() as i32;
    let frac = stored_xp - whole as f32;
    whole + i32::from(frac > 0.0 && roll < frac)
}

#[cfg(test)]
mod tests {
    use mc_protocol::codec::PacketReader;
    use rand::{SeedableRng, rngs::StdRng};

    use super::*;
    use crate::{config::WorldConfig, world::World};

    fn fresh_player() -> PlayerState {
        let dir = std::env::temp_dir().join(format!("rustmc-xp-{}", rand::random::<u64>()));
        let world = World::open(WorldConfig {
            path: dir.clone(),
            ..WorldConfig::default()
        })
        .unwrap();
        let state = world.spawn_state();
        let _ = std::fs::remove_dir_all(dir);
        state
    }

    #[test]
    fn vanilla_level_formulas_are_exact_and_continuous() {
        assert_eq!(xp_for_next_level(0), 7);
        assert_eq!(xp_for_next_level(15), 37);
        assert_eq!(xp_for_next_level(16), 42);
        assert_eq!(xp_for_next_level(30), 112);
        assert_eq!(xp_for_next_level(31), 121);

        assert_eq!(total_xp_for_level(0), 0);
        assert_eq!(total_xp_for_level(1), 7);
        assert_eq!(total_xp_for_level(15), 315);
        assert_eq!(total_xp_for_level(16), 352);
        assert_eq!(total_xp_for_level(17), 394);
        assert_eq!(total_xp_for_level(30), 1395);
        assert_eq!(total_xp_for_level(31), 1507);
        assert_eq!(total_xp_for_level(32), 1628);

        // Verify cumulative sum matches closed-form formula across all three regimes.
        let mut sum = 0;
        for lvl in 0..50 {
            assert_eq!(total_xp_for_level(lvl), sum, "mismatch at level {lvl}");
            let (computed_lvl, bar) = level_and_bar_from_total(sum);
            assert_eq!(computed_lvl, lvl);
            assert!(bar.abs() < 1e-6);
            sum += xp_for_next_level(lvl);
        }
    }

    #[test]
    fn add_set_reset_and_death_drop_rules() {
        let mut p = fresh_player();
        // Level 0 -> 1 needs 7 points.
        assert!(!add_points(&mut p, 7));
        assert_eq!(p.xp_level, 1);
        assert!(p.xp_progress.abs() < 1e-6);
        assert_eq!(p.xp_total, 7);

        // Reaching level 5 triggers levelup chime.
        assert!(add_levels(&mut p, 4));
        assert_eq!(p.xp_level, 5);
        assert_eq!(p.xp_total, total_xp_for_level(5));

        // Subtracting below 0 clamps cleanly.
        assert!(!add_points(&mut p, -10_000));
        assert_eq!((p.xp_level, p.xp_total), (0, 0));

        set_levels(&mut p, 10);
        assert_eq!(p.xp_level, 10);
        assert_eq!(p.xp_total, 160);
        assert_eq!(death_drop_xp(p.xp_level), 70);
        assert_eq!(death_drop_xp(20), 100);
        assert_eq!(death_drop_xp(0), 0);

        set_points(&mut p, 352 + 21); // level 16 + half of 42
        assert_eq!(p.xp_level, 16);
        assert!((p.xp_progress - 0.5).abs() < 1e-5);
        reset(&mut p);
        assert_eq!((p.xp_level, p.xp_progress, p.xp_total), (0, 0.0, 0));
    }

    #[test]
    fn ore_ranges_mob_xp_furnace_xp_and_orb_splitting() {
        assert_eq!(ore_xp_range("coal_ore"), Some((0, 2)));
        assert_eq!(ore_xp_range("deepslate_coal_ore"), Some((0, 2)));
        assert_eq!(ore_xp_range("diamond_ore"), Some((3, 7)));
        assert_eq!(ore_xp_range("deepslate_diamond_ore"), Some((3, 7)));
        assert_eq!(ore_xp_range("emerald_ore"), Some((3, 7)));
        assert_eq!(ore_xp_range("deepslate_emerald_ore"), Some((3, 7)));
        assert_eq!(ore_xp_range("lapis_ore"), Some((2, 5)));
        assert_eq!(ore_xp_range("deepslate_lapis_ore"), Some((2, 5)));
        assert_eq!(ore_xp_range("redstone_ore"), Some((1, 5)));
        assert_eq!(ore_xp_range("deepslate_redstone_ore"), Some((1, 5)));
        assert_eq!(ore_xp_range("nether_quartz_ore"), Some((2, 5)));
        assert_eq!(ore_xp_range("iron_ore"), None);
        assert_eq!(ore_xp_range("stone"), None);

        let mut rng = StdRng::seed_from_u64(99);
        for _ in 0..50 {
            let d = roll_ore_xp("diamond_ore", &mut rng);
            assert!((3..=7).contains(&d));
            let c = roll_ore_xp("coal_ore", &mut rng);
            assert!((0..=2).contains(&c));
            assert!((1..=3).contains(&mob_xp(MobKind::Cow, &mut rng)));
            assert_eq!(mob_xp(MobKind::Zombie, &mut rng), 5);
        }

        assert_eq!(furnace_xp_amount(0.7, 0.2), 1);
        assert_eq!(furnace_xp_amount(0.7, 0.8), 0);
        assert_eq!(furnace_xp_amount(3.0, 0.5), 3);

        assert_eq!(split_orb_values(20), vec![17, 3]);
        assert_eq!(split_orb_values(5), vec![3, 1, 1]);
        assert_eq!(split_orb_values(0), Vec::<i32>::new());

        let meta = encode_orb_metadata(9, 17);
        let mut r = PacketReader::new(&meta);
        assert_eq!(r.read_varint().unwrap(), 9);
        assert_eq!(r.read_u8().unwrap(), ORB_METADATA_VALUE_INDEX);
        assert_eq!(r.read_varint().unwrap(), METADATA_INT);
        assert_eq!(r.read_varint().unwrap(), 17);
        assert_eq!(r.read_u8().unwrap(), 0xff);
        r.finish().unwrap();
    }
}
