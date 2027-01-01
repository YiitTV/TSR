//! Hostile mobs I (wave 9 D): undead variants, slime, phantom, drowned, cave spider, endermite,
//! bogged, creaking. Self-contained rules; data comes from `hostile_data` (generated from the
//! 1.21.11 jar by `tools/gen_hostile_data.py`). Entity ids / sizes come from `entities.json`.
//! The entity manager calls these helpers; nothing here mutates shared state.

use rand::Rng;

use crate::{
    enchanting::JavaRandom,
    game_state::Difficulty,
    hostile_data::{LootTable, LOOT_TABLES, MONSTER_BIOMES, MONSTER_LISTS},
};

pub const ENTITY_TYPE_BOGGED: i32 = 16;
pub const ENTITY_TYPE_CAVE_SPIDER: i32 = 22;
pub const ENTITY_TYPE_CREAKING: i32 = 31;
pub const ENTITY_TYPE_DROWNED: i32 = 38;
pub const ENTITY_TYPE_ENDERMITE: i32 = 42;
pub const ENTITY_TYPE_HUSK: i32 = 67;
pub const ENTITY_TYPE_PHANTOM: i32 = 99;
pub const ENTITY_TYPE_SLIME: i32 = 117;
pub const ENTITY_TYPE_STRAY: i32 = 128;
pub const ENTITY_TYPE_ZOMBIE_VILLAGER: i32 = 153;

pub const ITEM_GOLDEN_APPLE: u32 = 986;
pub const ITEM_TRIDENT: u32 = 1331;

// ---------------------------------------------------------------------------
// Biome spawner lists
// ---------------------------------------------------------------------------

/// Monster spawn list of a biome (`minecraft:plains` or `plains`).
pub fn monster_spawn_list(biome: &str) -> &'static [crate::hostile_data::SpawnEntry] {
    let name = biome.strip_prefix("minecraft:").unwrap_or(biome);
    MONSTER_BIOMES
        .iter()
        .find(|(b, _)| *b == name)
        .map(|(_, i)| MONSTER_LISTS[*i])
        .unwrap_or(&[])
}

/// Weighted pick from a biome list; returns (entity name, group size).
pub fn pick_monster(biome: &str, rng: &mut impl Rng) -> Option<(&'static str, u8)> {
    let list = monster_spawn_list(biome);
    let total: u32 = list.iter().map(|e| e.1).sum();
    if total == 0 {
        return None;
    }
    let mut roll = rng.gen_range(0..total);
    for &(name, weight, min, max) in list {
        if roll < weight {
            return Some((name, if max > min { rng.gen_range(min..=max) } else { min }));
        }
        roll -= weight;
    }
    None
}

// ---------------------------------------------------------------------------
// Light rules, caps, despawn
// ---------------------------------------------------------------------------

/// `Monster.isDarkEnoughToSpawn`. `monster_light_limit` is the dimension's sampled
/// `monster_spawn_light_level` (overworld: uniform 0..=7; nether 0..=7 too; end 0..=7),
/// `block_limit` the dimension's `monster_spawn_block_light_limit` (overworld 0, nether 15).
pub fn is_dark_enough_to_spawn(
    sky_light: u8,
    block_light: u8,
    thundering: bool,
    block_limit: u8,
    rng: &mut impl Rng,
) -> bool {
    if block_light > block_limit {
        return false;
    }
    if sky_light as i32 > rng.gen_range(0..32) {
        return false;
    }
    let effective = if thundering {
        // Thunder darkens the sky by 10.
        (sky_light.saturating_sub(10)).max(block_light)
    } else {
        sky_light.max(block_light)
    };
    effective as i32 <= rng.gen_range(0..8)
}

/// Monster mob cap: 70 * loaded spawn chunks / 289.
pub fn monster_cap(spawnable_chunks: usize) -> usize {
    70 * spawnable_chunks / 289
}

/// `Mob.checkDespawn` for non-persistent monsters. `idle_ticks` = ticks without a player within
/// 32 blocks (vanilla `noActionTime`).
pub fn should_despawn(dist_to_nearest_player: f64, idle_ticks: u32, rng: &mut impl Rng) -> bool {
    if dist_to_nearest_player > 128.0 {
        return true;
    }
    dist_to_nearest_player > 32.0 && idle_ticks > 600 && rng.gen_range(0..800) == 0
}

/// Mobs carrying items they picked up, named, or leashed never despawn.
pub fn is_persistent(picked_up_item: bool, named: bool, leashed: bool) -> bool {
    picked_up_item || named || leashed
}

// ---------------------------------------------------------------------------
// Slime
// ---------------------------------------------------------------------------

/// Vanilla `WorldgenRandom.seedSlimeChunk` + `nextInt(10) == 0`.
pub fn is_slime_chunk(world_seed: i64, chunk_x: i32, chunk_z: i32) -> bool {
    let a = chunk_x.wrapping_mul(chunk_x).wrapping_mul(4_987_142) as i64;
    let b = chunk_x.wrapping_mul(5_947_611) as i64;
    let c = (chunk_z.wrapping_mul(chunk_z) as i64).wrapping_mul(4_392_871);
    let d = chunk_z.wrapping_mul(389_711) as i64;
    let seed = world_seed.wrapping_add(a).wrapping_add(b).wrapping_add(c).wrapping_add(d) ^ 987_234_911;
    JavaRandom::new(seed).next_int(10) == 0
}

/// Moon brightness by phase (0 = full moon .. 4 = new moon).
pub fn moon_brightness(phase: u8) -> f32 {
    [1.0, 0.75, 0.5, 0.25, 0.0, 0.25, 0.5, 0.75][(phase % 8) as usize]
}

/// `Slime.checkSlimeSpawnRules` (position-dependent part).
pub fn slime_can_spawn(
    in_swamp: bool,
    y: i32,
    slime_chunk: bool,
    moon_phase: u8,
    light: u8,
    rng: &mut impl Rng,
) -> bool {
    if in_swamp && y > 50 && y < 70
        && rng.r#gen::<f32>() < 0.5
        && rng.r#gen::<f32>() < moon_brightness(moon_phase)
        && (light as i32) <= rng.gen_range(0..8)
    {
        return true;
    }
    slime_chunk && y < 40 && rng.gen_range(0..10) == 0
}

/// Random slime size: 1, 2 or 4.
pub fn random_slime_size(rng: &mut impl Rng) -> u8 {
    1 << rng.gen_range(0..3)
}

pub fn slime_max_health(size: u8) -> f32 {
    f32::from(size) * f32::from(size)
}

/// Number of children when a slime of `size` dies (0 for size 1): 2..=4, each of `size / 2`.
pub fn slime_split(size: u8, rng: &mut impl Rng) -> (u8, u8) {
    if size <= 1 {
        return (0, 0);
    }
    (rng.gen_range(2..=4), size / 2)
}

// ---------------------------------------------------------------------------
// Zombie family
// ---------------------------------------------------------------------------

pub const DROWN_CONVERSION_WATER_TICKS: u32 = 600;
pub const DROWN_CONVERSION_DELAY_TICKS: u32 = 300;

/// Zombie / husk ticks under water; returns the new (water ticks, conversion countdown).
/// A countdown of `Some(0)` means convert now (zombie -> drowned, husk -> zombie).
pub fn drowning_step(in_water: bool, water_ticks: u32, countdown: Option<u32>) -> (u32, Option<u32>) {
    match (in_water, countdown) {
        (true, None) => {
            let t = water_ticks + 1;
            if t >= DROWN_CONVERSION_WATER_TICKS {
                (t, Some(DROWN_CONVERSION_DELAY_TICKS))
            } else {
                (t, None)
            }
        }
        (true, Some(c)) => (water_ticks, Some(c.saturating_sub(1))),
        (false, _) => (0, None),
    }
}

/// Chance a spawned zombie is a baby (5%) and, for babies, a chicken jockey (5%).
pub fn zombie_is_baby(rng: &mut impl Rng) -> bool {
    rng.r#gen::<f32>() < 0.05
}

/// Reinforcement spawn: only on hard (the `zombie.spawn_reinforcements` attribute is 0..0.1
/// randomly per zombie; chance scales with it). Returns true when one should spawn.
pub fn zombie_reinforcement(difficulty: Difficulty, reinforcement_chance: f64, rng: &mut impl Rng) -> bool {
    difficulty == Difficulty::Hard && rng.r#gen::<f64>() < reinforcement_chance
}

/// Zombies break doors only on hard.
pub fn can_break_doors(difficulty: Difficulty) -> bool {
    difficulty == Difficulty::Hard
}

/// Villager killed by a zombie becomes a zombie villager: easy never, normal 50%, hard always.
pub fn villager_converts(difficulty: Difficulty, rng: &mut impl Rng) -> bool {
    match difficulty {
        Difficulty::Hard => true,
        Difficulty::Normal => rng.gen_bool(0.5),
        _ => false,
    }
}

/// Zombie villager curing: weakness active + golden apple.
pub fn can_start_curing(has_weakness: bool, item: u32, converting: bool) -> bool {
    has_weakness && item == ITEM_GOLDEN_APPLE && !converting
}

/// Curing countdown in ticks: 3600 + nextInt(2401) (3 to 5 minutes).
pub fn cure_duration(rng: &mut impl Rng) -> u32 {
    3600 + rng.gen_range(0..2401)
}

/// Each nearby iron bars / bed block speeds up the cure (vanilla: up to 14 blocks, one extra
/// tick per ~ 1% chance); approximated as 1 extra tick when a bed or bars count is positive.
pub fn cure_tick(remaining: u32, boost_blocks: u32, rng: &mut impl Rng) -> u32 {
    let mut dec = 1;
    if boost_blocks > 0 && rng.r#gen::<f32>() < 0.01 {
        dec += (boost_blocks as f32 / 14.0).ceil().max(1.0) as u32;
    }
    remaining.saturating_sub(dec)
}

/// Drowned: 6.25% (trident-wielding chance 1/16 for spawn when `rand < 0.0625`), nautilus
/// shell off-hand 3%. Returns (trident, nautilus).
pub fn drowned_equipment(rng: &mut impl Rng) -> (bool, bool) {
    (rng.r#gen::<f32>() < 0.0625, rng.r#gen::<f32>() < 0.03)
}

/// Drowned / husk / zombie burn in sunlight (not drowned while wet; husk burns not at all —
/// husks do not burn in vanilla).
pub fn burns_in_sun(entity: &str) -> bool {
    matches!(entity, "zombie" | "zombie_villager" | "skeleton" | "stray" | "bogged" | "drowned")
}

// ---------------------------------------------------------------------------
// Arrow effects, spider
// ---------------------------------------------------------------------------

/// (effect name, duration ticks) applied by an arrow shot by this skeleton variant.
pub fn arrow_effect(entity: &str) -> Option<(&'static str, i32)> {
    match entity {
        "stray" => Some(("slowness", 600)),
        "bogged" => Some(("poison", 100)),
        "parched" => Some(("weakness", 600)),
        _ => None,
    }
}

/// Cave spider bite: poison seconds by difficulty (easy none, normal 7 s, hard 15 s).
pub fn cave_spider_poison_seconds(difficulty: Difficulty) -> u32 {
    match difficulty {
        Difficulty::Hard => 15,
        Difficulty::Normal => 7,
        _ => 0,
    }
}

/// Spiders turn neutral in bright light: when brightness >= 0.5 they drop the target with
/// 1% chance per tick.
pub fn spider_loses_target(brightness: f32, rng: &mut impl Rng) -> bool {
    brightness >= 0.5 && rng.gen_range(0..100) == 0
}

/// Skeleton strafing: backs off inside 4 blocks, approaches beyond 15, else strafes.
pub fn skeleton_strafe(dist: f64) -> (i8, i8) {
    // (forward, sideways)
    if dist < 4.0 {
        (-1, 1)
    } else if dist > 15.0 {
        (1, 0)
    } else {
        (0, 1)
    }
}

// ---------------------------------------------------------------------------
// Phantom
// ---------------------------------------------------------------------------

pub const INSOMNIA_TICKS: i64 = 72_000;

/// Phantom insomnia spawn attempt for one player (vanilla `PhantomSpawner`). `ticks_since_rest`
/// is the player's `time_since_rest` statistic. Returns the number to spawn.
pub fn phantom_spawn_count(
    difficulty: Difficulty,
    ticks_since_rest: i64,
    sky_visible: bool,
    above_sea_level: bool,
    is_night: bool,
    rng: &mut impl Rng,
) -> u32 {
    if !is_night || !sky_visible || !above_sea_level || difficulty == Difficulty::Peaceful {
        return 0;
    }
    let bound = ticks_since_rest.clamp(1, i32::MAX as i64) as i32;
    if rng.gen_range(0..bound) < INSOMNIA_TICKS as i32 {
        return 0;
    }
    // `difficulty.isHarderThan(random.nextFloat() * 3.0)`: id > roll.
    if f32::from(difficulty.id()) <= rng.r#gen::<f32>() * 3.0 {
        return 0;
    }
    1 + rng.gen_range(0..=i32::from(difficulty.id())) as u32
}

/// Sleeping in a bed (or dying) resets the insomnia counter.
pub fn reset_insomnia(ticks_since_rest: &mut i64) {
    *ticks_since_rest = 0;
}

/// Time between phantom spawn checks: 60 s + up to 60 s.
pub fn phantom_check_interval(rng: &mut impl Rng) -> u32 {
    (60 + rng.gen_range(0..60)) * 20
}

// ---------------------------------------------------------------------------
// Endermite, silverfish, creaking
// ---------------------------------------------------------------------------

/// A thrown ender pearl landing spawns an endermite with 5% chance.
pub fn pearl_spawns_endermite(rng: &mut impl Rng) -> bool {
    rng.r#gen::<f32>() < 0.05
}

/// Infested blocks spawn a silverfish when broken (without silk touch).
pub fn is_infested_block(name: &str) -> bool {
    matches!(
        name.strip_prefix("minecraft:").unwrap_or(name),
        "infested_stone"
            | "infested_cobblestone"
            | "infested_stone_bricks"
            | "infested_mossy_stone_bricks"
            | "infested_cracked_stone_bricks"
            | "infested_chiseled_stone_bricks"
            | "infested_deepslate"
    )
}

/// Creaking is frozen while any player looks at it. Vanilla uses
/// `Player.isLookingAtMe(creaking, 0.025, false, true, ...)`: dot(look, dir) > 1 - 0.025 / dist.
/// Approximated without the line-of-sight occlusion test (`has_sight` supplies it).
pub fn creaking_frozen_by(eye: [f64; 3], look: [f64; 3], creaking_eye: [f64; 3], has_sight: bool) -> bool {
    let d = [creaking_eye[0] - eye[0], creaking_eye[1] - eye[1], creaking_eye[2] - eye[2]];
    let dist = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    if dist < 1e-6 || dist > 32.0 {
        return false;
    }
    let ll = (look[0] * look[0] + look[1] * look[1] + look[2] * look[2]).sqrt();
    if ll < 1e-6 {
        return false;
    }
    let dot = (look[0] * d[0] + look[1] * d[1] + look[2] * d[2]) / (ll * dist);
    has_sight && dot > 1.0 - 0.025 / dist
}

/// Creaking is active only at night / thunder or in darkness around a creaking heart.
pub fn creaking_can_move(frozen_by_any_player: bool) -> bool {
    !frozen_by_any_player
}

// ---------------------------------------------------------------------------
// Equipment
// ---------------------------------------------------------------------------

/// Armor tier names by index (vanilla order).
pub const ARMOR_TIERS: [&str; 5] = ["leather", "golden", "chainmail", "iron", "diamond"];

/// `Mob.populateDefaultEquipmentSlots` armor tier; `None` = no armor.
pub fn random_armor_tier(difficulty: Difficulty, rng: &mut impl Rng) -> Option<usize> {
    let chance = if difficulty == Difficulty::Hard { 0.1 } else { 0.05 };
    if rng.r#gen::<f32>() >= chance {
        return None;
    }
    let mut tier = rng.gen_range(0..2usize);
    let step = if difficulty == Difficulty::Hard { 0.1 } else { 0.25 };
    for _ in 0..3 {
        if rng.r#gen::<f32>() < step {
            tier += 1;
        }
    }
    Some(tier.min(4))
}

/// Equipment drop chance: 8.5% base plus 1% per looting level (player kill only).
pub fn equipment_drop_chance(looting: i32) -> f32 {
    0.085 + 0.01 * looting.max(0) as f32
}

// ---------------------------------------------------------------------------
// Loot
// ---------------------------------------------------------------------------

pub fn loot_table(entity: &str) -> Option<&'static LootTable> {
    LOOT_TABLES.iter().find(|t| t.entity == entity)
}

/// Rolls a hostile loot table. Returns (item id, count, potion name). `slime_size` filters the
/// slime pool; `burning` applies `furnace_smelt`.
pub fn roll_hostile_loot(
    entity: &str,
    killed_by_player: bool,
    looting: i32,
    slime_size: u8,
    burning: bool,
    rng: &mut impl Rng,
) -> Vec<(u32, i32, &'static str)> {
    let Some(table) = loot_table(entity) else { return Vec::new() };
    let mut out = Vec::new();
    for pool in table.pools {
        if pool.killed_by_player && !killed_by_player {
            continue;
        }
        if let Some(size) = pool.size {
            if slime_size != size {
                continue;
            }
        }
        if let Some((base, ench, per)) = pool.chance {
            let p = if looting > 0 { ench + per * (looting - 1) as f32 } else { base };
            if rng.r#gen::<f32>() >= p {
                continue;
            }
        }
        if pool.entries.is_empty() {
            continue;
        }
        let e = &pool.entries[rng.gen_range(0..pool.entries.len())];
        let mut count = if e.max > e.min { rng.gen_range(e.min..=e.max) } else { e.min };
        if looting > 0 && (e.l_min != 0.0 || e.l_max != 0.0) {
            let v = if e.l_max > e.l_min { rng.gen_range(e.l_min..=e.l_max) } else { e.l_min };
            count += (v * looting as f32).round() as i32;
        }
        if e.l_limit > 0 {
            count = count.min(e.l_limit);
        }
        if count <= 0 {
            continue;
        }
        let id = if burning && e.smelt_id != 0 { e.smelt_id } else { e.item_id };
        out.push((id, count, e.potion));
    }
    out
}

#[cfg(test)]
mod tests {
    use rand::{rngs::StdRng, SeedableRng};

    use super::*;

    fn rng() -> StdRng {
        StdRng::seed_from_u64(42)
    }

    #[test]
    fn slime_chunk_formula_is_deterministic_and_about_ten_percent() {
        assert_eq!(is_slime_chunk(12345, 3, -7), is_slime_chunk(12345, 3, -7));
        let mut n = 0;
        for x in -50..50 {
            for z in -50..50 {
                if is_slime_chunk(8675309, x, z) {
                    n += 1;
                }
            }
        }
        assert!((800..1200).contains(&n), "got {n}");
    }

    #[test]
    fn slime_spawn_and_split() {
        let mut r = rng();
        assert!(!slime_can_spawn(false, 60, true, 0, 0, &mut r));
        assert!((0..200).any(|_| slime_can_spawn(false, 20, true, 0, 0, &mut r)));
        assert!(!(0..200).any(|_| slime_can_spawn(true, 60, false, 4, 0, &mut r)));
        assert_eq!(slime_split(1, &mut r), (0, 0));
        let (n, s) = slime_split(4, &mut r);
        assert!((2..=4).contains(&n) && s == 2);
        assert_eq!(slime_max_health(4), 16.0);
    }

    #[test]
    fn light_rules() {
        let mut r = rng();
        assert!(!(0..100).any(|_| is_dark_enough_to_spawn(15, 0, false, 0, &mut r)));
        assert!(!(0..100).any(|_| is_dark_enough_to_spawn(0, 5, false, 0, &mut r)));
        assert!((0..100).any(|_| is_dark_enough_to_spawn(0, 0, false, 0, &mut r)));
        assert_eq!(monster_cap(289), 70);
        assert!(should_despawn(200.0, 0, &mut r));
        assert!(!should_despawn(20.0, 10_000, &mut r));
    }

    #[test]
    fn drowned_conversion_after_30s_underwater() {
        let (mut w, mut c) = (0, None);
        for _ in 0..600 {
            (w, c) = drowning_step(true, w, c);
        }
        assert_eq!(c, Some(300));
        for _ in 0..300 {
            (w, c) = drowning_step(true, w, c);
        }
        assert_eq!(c, Some(0));
        assert_eq!(drowning_step(false, w, c), (0, None));
    }

    #[test]
    fn zombie_villager_curing() {
        let mut r = rng();
        assert!(can_start_curing(true, ITEM_GOLDEN_APPLE, false));
        assert!(!can_start_curing(false, ITEM_GOLDEN_APPLE, false));
        assert!(!can_start_curing(true, 1, false));
        let d = cure_duration(&mut r);
        assert!((3600..=6000).contains(&d));
        assert_eq!(cure_tick(10, 0, &mut r), 9);
        assert!(villager_converts(Difficulty::Hard, &mut r));
        assert!(!villager_converts(Difficulty::Easy, &mut r));
        assert!(can_break_doors(Difficulty::Hard) && !can_break_doors(Difficulty::Normal));
    }

    #[test]
    fn phantom_insomnia() {
        let mut r = rng();
        // Rested players never attract phantoms.
        assert_eq!(phantom_spawn_count(Difficulty::Hard, 1000, true, true, true, &mut r), 0);
        // Insomniac players do (eventually), only at night with sky access.
        let hits: u32 = (0..200)
            .map(|_| phantom_spawn_count(Difficulty::Hard, 2_000_000, true, true, true, &mut r))
            .sum();
        assert!(hits > 0);
        assert_eq!(phantom_spawn_count(Difficulty::Hard, 2_000_000, false, true, true, &mut r), 0);
        assert_eq!(phantom_spawn_count(Difficulty::Hard, 2_000_000, true, true, false, &mut r), 0);
        let mut t = 99;
        reset_insomnia(&mut t);
        assert_eq!(t, 0);
    }

    #[test]
    fn creaking_freezes_when_watched() {
        let eye = [0.0, 1.62, 0.0];
        let target = [0.0, 1.62, 10.0];
        assert!(creaking_frozen_by(eye, [0.0, 0.0, 1.0], target, true));
        assert!(!creaking_frozen_by(eye, [0.0, 0.0, -1.0], target, true));
        assert!(!creaking_frozen_by(eye, [0.0, 0.0, 1.0], target, false));
        assert!(!creaking_can_move(true));
    }

    #[test]
    fn loot_with_looting() {
        let mut r = rng();
        let zombie = roll_hostile_loot("zombie", false, 0, 0, false, &mut r);
        assert!(zombie.iter().all(|(id, c, _)| *id == 1114 && (1..=2).contains(c)));
        // Looting III adds up to 3 extra rotten flesh.
        let max = (0..300)
            .map(|_| roll_hostile_loot("zombie", false, 3, 0, false, &mut r).iter().map(|e| e.1).sum::<i32>())
            .max()
            .unwrap();
        assert!(max > 2 && max <= 5);
        // Player-only pools are skipped for non-player kills.
        assert!((0..300).all(|_| roll_hostile_loot("stray", false, 0, 0, false, &mut r).iter().all(|e| e.0 != 1293)));
        assert!((0..300).any(|_| roll_hostile_loot("stray", true, 1, 0, false, &mut r).iter().any(|e| e.0 == 1293 && e.2 == "slowness")));
        // Slime balls only from size-1 slimes.
        assert!((0..100).all(|_| roll_hostile_loot("slime", true, 0, 2, false, &mut r).is_empty()));
        assert!((0..100).any(|_| !roll_hostile_loot("slime", true, 0, 1, false, &mut r).is_empty()));
    }

    #[test]
    fn biome_spawn_lists() {
        let mut r = rng();
        assert!(monster_spawn_list("minecraft:plains").iter().any(|e| e.0 == "zombie"));
        assert!(monster_spawn_list("desert").iter().any(|e| e.0 == "husk"));
        assert!(monster_spawn_list("snowy_plains").iter().any(|e| e.0 == "stray"));
        assert!(pick_monster("plains", &mut r).is_some());
        assert!(pick_monster("nonexistent", &mut r).is_none());
        assert_eq!(arrow_effect("stray"), Some(("slowness", 600)));
        assert_eq!(cave_spider_poison_seconds(Difficulty::Hard), 15);
    }
}
