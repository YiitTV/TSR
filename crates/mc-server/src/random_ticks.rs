#![allow(dead_code)]

//! Vanilla random ticks: `randomTickSpeed` samples per 16x16x16 section of every chunk near a
//! player, dispatching to the block rules of `farming` (plants) and this module (grass / mycelium
//! spread and decay, leaf decay, ice / snow, copper oxidation, amethyst, dripstone, coral,
//! saplings, weather freezing and snowfall).
//!
//! Rules are pure functions of an [`Env`] returning [`Act`]s; [`RandomTickDriver`] samples the
//! world, builds the `Env` from the live [`World`] and applies the results.

use std::{cell::Cell, collections::HashSet, sync::OnceLock};

use rand::Rng;

use crate::{
    blocks,
    farming::*,
    spawn_protection::SpawnProtection,
    world::{Dimension, World},
    worldgen::features::data as wd,
};

/// Vanilla default of the `randomTickSpeed` game rule.
pub const DEFAULT_SPEED: i64 = 3;
/// Sections per chunk column of the Overworld.
pub const SECTIONS: i32 = 24;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Kind {
    None = 0,
    Crop,
    Pitcher,
    Stem,
    AttachedStem,
    SweetBerry,
    Cocoa,
    SugarCane,
    Cactus,
    Bamboo,
    BambooSapling,
    Grower,
    Vine,
    Mushroom,
    Sapling,
    Propagule,
    Farmland,
    Grass,
    Mycelium,
    Leaves,
    Ice,
    SnowLayer,
    Copper,
    Budding,
    Dripstone,
    Coral,
    CoralBlock,
}

fn kind_table() -> &'static Vec<u8> {
    static T: OnceLock<Vec<u8>> = OnceLock::new();
    T.get_or_init(|| {
        let max = blocks::BLOCKS.iter().map(|b| b.max_state).max().unwrap_or(0) as usize;
        let mut t = vec![0u8; max + 1];
        for b in blocks::BLOCKS {
            let n = b.name;
            let k = match n {
                "wheat" | "carrots" | "potatoes" | "beetroots" | "nether_wart" | "torchflower_crop" => Kind::Crop,
                "pitcher_crop" => Kind::Pitcher,
                "melon_stem" | "pumpkin_stem" => Kind::Stem,
                "attached_melon_stem" | "attached_pumpkin_stem" => Kind::AttachedStem,
                "sweet_berry_bush" => Kind::SweetBerry,
                "cocoa" => Kind::Cocoa,
                "sugar_cane" => Kind::SugarCane,
                "cactus" => Kind::Cactus,
                "bamboo" => Kind::Bamboo,
                "bamboo_sapling" => Kind::BambooSapling,
                "kelp" | "cave_vines" | "weeping_vines" | "twisting_vines" => Kind::Grower,
                "vine" => Kind::Vine,
                "brown_mushroom" | "red_mushroom" => Kind::Mushroom,
                "oak_sapling" | "spruce_sapling" | "birch_sapling" | "jungle_sapling" | "acacia_sapling"
                | "dark_oak_sapling" | "cherry_sapling" | "pale_oak_sapling" => Kind::Sapling,
                "mangrove_propagule" => Kind::Propagule,
                "farmland" => Kind::Farmland,
                "grass_block" => Kind::Grass,
                "mycelium" => Kind::Mycelium,
                "ice" => Kind::Ice,
                "snow" => Kind::SnowLayer,
                "budding_amethyst" => Kind::Budding,
                "pointed_dripstone" => Kind::Dripstone,
                _ if n.ends_with("_leaves") => Kind::Leaves,
                _ if copper_age(n).is_some() => Kind::Copper,
                _ if is_live_coral(n) => Kind::Coral,
                _ if is_live_coral_block(n) => Kind::CoralBlock,
                _ => Kind::None,
            };
            if k != Kind::None {
                for s in b.min_state..=b.max_state {
                    t[s as usize] = k as u8;
                }
            }
        }
        t
    })
}

fn is_live_coral(n: &str) -> bool {
    !n.starts_with("dead_")
        && ["tube", "brain", "bubble", "fire", "horn"].iter().any(|c| {
            n == format!("{c}_coral") || n == format!("{c}_coral_fan") || n == format!("{c}_coral_wall_fan")
        })
}

fn is_live_coral_block(n: &str) -> bool {
    ["tube", "brain", "bubble", "fire", "horn"].iter().any(|c| n == format!("{c}_coral_block"))
}

pub fn kind_of(state: u32) -> Kind {
    let t = kind_table();
    // SAFETY-free transmute replacement: table holds `Kind as u8` discriminants.
    match t.get(state as usize).copied().unwrap_or(0) {
        1 => Kind::Crop,
        2 => Kind::Pitcher,
        3 => Kind::Stem,
        4 => Kind::AttachedStem,
        5 => Kind::SweetBerry,
        6 => Kind::Cocoa,
        7 => Kind::SugarCane,
        8 => Kind::Cactus,
        9 => Kind::Bamboo,
        10 => Kind::BambooSapling,
        11 => Kind::Grower,
        12 => Kind::Vine,
        13 => Kind::Mushroom,
        14 => Kind::Sapling,
        15 => Kind::Propagule,
        16 => Kind::Farmland,
        17 => Kind::Grass,
        18 => Kind::Mycelium,
        19 => Kind::Leaves,
        20 => Kind::Ice,
        21 => Kind::SnowLayer,
        22 => Kind::Copper,
        23 => Kind::Budding,
        24 => Kind::Dripstone,
        25 => Kind::Coral,
        26 => Kind::CoralBlock,
        _ => Kind::None,
    }
}

// ---------------------------------------------------------------------------
// Dispatcher
// ---------------------------------------------------------------------------

/// Runs the random tick of the block at `pos`.
pub fn random_tick(env: &Env, pos: Pos, rng: &mut impl Rng) -> Vec<Act> {
    let s = env.g(pos);
    match kind_of(s) {
        Kind::None => vec![],
        Kind::Crop => crop_random_tick(env, pos, rng),
        Kind::Pitcher => pitcher_random_tick(env, pos, rng),
        Kind::Stem => stem_random_tick(env, pos, rng),
        Kind::AttachedStem => attached_stem_check(env, pos),
        Kind::SweetBerry => berry_random_tick(env, pos, rng),
        Kind::Cocoa => cocoa_random_tick(env, pos, rng),
        Kind::SugarCane => sugar_cane_random_tick(env, pos, rng),
        Kind::Cactus => cactus_random_tick(env, pos, rng),
        Kind::Bamboo => bamboo_random_tick(env, pos, rng),
        Kind::BambooSapling => bamboo_sapling_random_tick(env, pos, rng),
        Kind::Grower => grower_random_tick(env, pos, rng),
        Kind::Vine => vine_random_tick(env, pos, rng),
        Kind::Mushroom => mushroom_random_tick(env, pos, rng),
        Kind::Sapling => sapling_random_tick(env, pos, rng),
        Kind::Propagule => propagule_random_tick(env, pos, rng),
        Kind::Farmland => farmland_random_tick(env, pos, rng),
        Kind::Grass | Kind::Mycelium => spread_random_tick(env, pos, rng),
        Kind::Leaves => leaves_random_tick(env, pos, rng),
        Kind::Ice => ice_random_tick(env, pos),
        Kind::SnowLayer => snow_random_tick(env, pos),
        Kind::Copper => copper_random_tick(env, pos, rng),
        Kind::Budding => budding_random_tick(env, pos, rng),
        Kind::Dripstone => dripstone_random_tick(env, pos, rng),
        Kind::Coral | Kind::CoralBlock => coral_check(env, pos),
    }
}

// ---------------------------------------------------------------------------
// Saplings
// ---------------------------------------------------------------------------

/// `SaplingBlock.randomTick`.
pub fn sapling_random_tick(env: &Env, pos: Pos, rng: &mut impl Rng) -> Vec<Act> {
    let s = env.g(pos);
    if env.local_light(add(pos, UP)) >= 9 && rng.gen_range(0..7) == 0 {
        return advance_tree(pos, s);
    }
    vec![]
}

/// `SaplingBlock.advanceTree` / `MangrovePropaguleBlock.advanceTree`.
pub fn advance_tree(pos: Pos, s: u32) -> Vec<Act> {
    if pint(s, "stage") == 0 {
        vec![Act::Set(pos, pset_int(s, "stage", 1))]
    } else {
        vec![Act::Grow(pos, s)]
    }
}

pub fn propagule_random_tick(env: &Env, pos: Pos, rng: &mut impl Rng) -> Vec<Act> {
    let s = env.g(pos);
    if !pbool(s, "hanging") {
        if rng.gen_range(0..7) == 0 {
            return advance_tree(pos, s);
        }
    } else if pint(s, "age") < 4 {
        return vec![Act::Set(pos, pset_int(s, "age", pint(s, "age") + 1))];
    }
    vec![]
}

// ---------------------------------------------------------------------------
// Grass / mycelium
// ---------------------------------------------------------------------------

/// `SpreadingSnowyDirtBlock.canBeGrass`.
pub fn can_be_grass(env: &Env, pos: Pos) -> bool {
    let a = env.g(add(pos, UP));
    if nm(a) == "snow" && pint(a, "layers") == 1 {
        return true;
    }
    if is_water_source(a) || (wd::has_water(a) && wd::is_full_block(a)) {
        return false;
    }
    blocks::light_filter(a) < 15
}

fn can_propagate(env: &Env, pos: Pos) -> bool {
    can_be_grass(env, pos) && !has_water(env.g(add(pos, UP)))
}

pub fn spread_random_tick(env: &Env, pos: Pos, rng: &mut impl Rng) -> Vec<Act> {
    let s = env.g(pos);
    let name = nm(s);
    if !matches!(name, "grass_block" | "mycelium") {
        return vec![];
    }
    if !can_be_grass(env, pos) {
        return vec![Act::Set(pos, id("dirt"))];
    }
    let mut acts = vec![];
    if env.local_light(add(pos, UP)) >= 9 {
        for _ in 0..4 {
            let p = (pos.0 + rng.gen_range(0..3) - 1, pos.1 + rng.gen_range(0..5) - 3, pos.2 + rng.gen_range(0..3) - 1);
            if env.g(p) == id("dirt") && can_propagate(env, p) {
                let snowy = nm(env.g(add(p, UP))) == "snow";
                acts.push(Act::Set(p, pset_bool(id(name), "snowy", snowy)));
            }
        }
    }
    acts
}

/// `snowy` state of a grass-like block below `above`.
pub fn snowy_for(above: u32) -> bool {
    in_tag(above, "snow")
}

// ---------------------------------------------------------------------------
// Leaves
// ---------------------------------------------------------------------------

/// Shortest path length through leaves to a log (1..=6), or 7 when none within reach.
pub fn leaf_distance(env: &Env, pos: Pos) -> i32 {
    let mut seen: HashSet<Pos> = HashSet::new();
    seen.insert(pos);
    let mut frontier = vec![pos];
    for depth in 1..=6 {
        let mut next = vec![];
        for p in &frontier {
            for d in DIRS6 {
                let q = add(*p, d);
                if !seen.insert(q) {
                    continue;
                }
                let s = env.g(q);
                if in_tag(s, "logs") {
                    return depth;
                }
                if wd::is_leaves(s) {
                    next.push(q);
                }
            }
        }
        if next.is_empty() {
            break;
        }
        frontier = next;
    }
    7
}

/// Items dropped by decaying leaves (sapling, sticks, apples).
pub fn leaf_drops(name: &str, rng: &mut impl Rng) -> Vec<(u32, u8)> {
    let mut v = vec![];
    let (sapling, chance) = match name {
        "oak_leaves" => ("oak_sapling", 0.05),
        "spruce_leaves" => ("spruce_sapling", 0.05),
        "birch_leaves" => ("birch_sapling", 0.05),
        "jungle_leaves" => ("jungle_sapling", 0.025),
        "acacia_leaves" => ("acacia_sapling", 0.05),
        "dark_oak_leaves" => ("dark_oak_sapling", 0.05),
        "cherry_leaves" => ("cherry_sapling", 0.05),
        "pale_oak_leaves" => ("pale_oak_sapling", 0.05),
        "mangrove_leaves" => ("mangrove_propagule", 0.05),
        "azalea_leaves" | "flowering_azalea_leaves" => ("azalea", 0.05),
        _ => ("", 0.0),
    };
    if !sapling.is_empty() && rng.r#gen::<f64>() < chance {
        v.push((item_id(sapling), 1));
    }
    if rng.r#gen::<f64>() < 0.02 {
        v.push((item_id("stick"), rng.gen_range(1..=2)));
    }
    if matches!(name, "oak_leaves" | "dark_oak_leaves") && rng.r#gen::<f64>() < 0.005 {
        v.push((item_id("apple"), 1));
    }
    v
}

pub fn leaves_random_tick(env: &Env, pos: Pos, rng: &mut impl Rng) -> Vec<Act> {
    let s = env.g(pos);
    if !wd::is_leaves(s) || pbool(s, "persistent") {
        return vec![];
    }
    let d = leaf_distance(env, pos);
    if d >= 7 {
        let mut acts = vec![Act::Set(pos, if pbool(s, "waterlogged") { id("water") } else { 0 })];
        for (item, n) in leaf_drops(nm(s), rng) {
            acts.push(Act::Drop(pos, item, n));
        }
        return acts;
    }
    if pint(s, "distance") != d {
        return vec![Act::Set(pos, pset_int(s, "distance", d))];
    }
    vec![]
}

// ---------------------------------------------------------------------------
// Ice, snow, weather
// ---------------------------------------------------------------------------

/// `IceBlock.randomTick`.
pub fn ice_random_tick(env: &Env, pos: Pos) -> Vec<Act> {
    let s = env.g(pos);
    if nm(s) != "ice" {
        return vec![];
    }
    if i32::from((env.block_light)(pos)) > 11 - i32::from(blocks::light_filter(s)) {
        return vec![Act::Set(pos, if env.dim == Dimension::Nether { 0 } else { blocks::WATER })];
    }
    vec![]
}

/// `SnowLayerBlock.randomTick`: melts in block light above 11.
pub fn snow_random_tick(env: &Env, pos: Pos) -> Vec<Act> {
    if nm(env.g(pos)) == "snow" && (env.block_light)(pos) > 11 {
        let mut acts = vec![Act::Set(pos, 0)];
        let below = env.g(add(pos, DOWN));
        if matches!(nm(below), "grass_block" | "podzol" | "mycelium") && pbool(below, "snowy") {
            acts.push(Act::Set(add(pos, DOWN), pset_bool(below, "snowy", false)));
        }
        return acts;
    }
    vec![]
}

fn cold_enough_to_snow(b: BiomeInfo) -> bool {
    b.temperature < 0.15
}

/// `Biome.shouldFreeze(level, pos, mustBeSurrounded = true)`.
pub fn should_freeze(env: &Env, pos: Pos) -> bool {
    let b = (env.biome)(pos);
    if !cold_enough_to_snow(b) {
        return false;
    }
    if pos.1 < env.dim.min_y() || pos.1 >= env.dim.max_y() || (env.block_light)(pos) >= 10 {
        return false;
    }
    if !is_water_source(env.g(pos)) {
        return false;
    }
    let surrounded = HORIZONTAL.iter().all(|d| has_water(env.g(add(pos, *d))));
    !surrounded
}

/// `Blocks.SNOW.defaultBlockState().canSurvive`.
pub fn snow_can_survive(env: &Env, pos: Pos) -> bool {
    let below = env.g(add(pos, DOWN));
    if in_tag(below, "snow_layer_cannot_survive_on") {
        return false;
    }
    if in_tag(below, "snow_layer_can_survive_on") {
        return true;
    }
    is_full_block(below) || (nm(below) == "snow" && pint(below, "layers") == 8)
}

/// `Biome.shouldSnow`.
pub fn should_snow(env: &Env, pos: Pos) -> bool {
    let b = (env.biome)(pos);
    if !b.precipitation || !cold_enough_to_snow(b) {
        return false;
    }
    if pos.1 < env.dim.min_y() || pos.1 >= env.dim.max_y() || (env.block_light)(pos) >= 10 {
        return false;
    }
    let s = env.g(pos);
    (is_air(s) || nm(s) == "snow") && snow_can_survive(env, pos)
}

/// Height of the first `MOTION_BLOCKING` block from the top, as the y of the block above it.
pub fn top_motion_blocking(env: &Env, x: i32, z: i32) -> i32 {
    let mut y = env.dim.max_y() - 1;
    while y >= env.dim.min_y() {
        let f = wd::flags(env.g((x, y, z)));
        if f & (wd::F_SOLID | wd::F_WATER | wd::F_LAVA | wd::F_WATERLOGGED) != 0 {
            return y + 1;
        }
        y -= 1;
    }
    env.dim.min_y()
}

/// The per-chunk weather tick of `ServerLevel.tickChunk` (1 in 16 chunks per tick): freezes water
/// and lays a snow layer on one random column.
pub fn chunk_weather_tick(env: &Env, x: i32, z: i32, rng: &mut impl Rng) -> Vec<Act> {
    if env.dim != Dimension::Overworld || rng.gen_range(0..16) != 0 {
        return vec![];
    }
    let pos_y = top_motion_blocking(env, x, z);
    let pos = (x, pos_y, z);
    let below = (x, pos_y - 1, z);
    let mut acts = vec![];
    if should_freeze(env, below) {
        acts.push(Act::Set(below, blocks::ICE));
    }
    if env.raining && should_snow(env, pos) && is_air(env.g(pos)) {
        acts.push(Act::Set(pos, id("snow")));
        let b = env.g(below);
        if matches!(nm(b), "grass_block" | "podzol" | "mycelium") {
            acts.push(Act::Set(below, pset_bool(b, "snowy", true)));
        }
    }
    acts
}

// ---------------------------------------------------------------------------
// Copper
// ---------------------------------------------------------------------------

/// `ChangeOverTimeBlock.onRandomTick` (oxidation).
pub fn copper_random_tick(env: &Env, pos: Pos, rng: &mut impl Rng) -> Vec<Act> {
    let s = env.g(pos);
    let Some((_, age)) = copper_age(nm(s)) else { return vec![] };
    if rng.r#gen::<f32>() >= 0.056_888_89 || age >= 3 {
        return vec![];
    }
    let i = i32::from(age);
    let (mut j, mut k) = (0, 0);
    for dx in -4i32..=4 {
        for dy in -4i32..=4 {
            for dz in -4i32..=4 {
                if dx.abs() + dy.abs() + dz.abs() > 4 || (dx, dy, dz) == (0, 0, 0) {
                    continue;
                }
                let n = env.g((pos.0 + dx, pos.1 + dy, pos.2 + dz));
                if let Some((_, a)) = copper_age(nm(n)) {
                    let m = i32::from(a);
                    if m < i {
                        return vec![];
                    }
                    if m > i {
                        k += 1;
                    } else {
                        j += 1;
                    }
                }
            }
        }
    }
    let f = (k + 1) as f32 / (k + j + 1) as f32;
    let f1 = f * f * if i == 0 { 0.75 } else { 1.0 };
    if rng.r#gen::<f32>() < f1 {
        if let Some(next) = copper_state_at_age(s, age + 1) {
            return vec![Act::Set(pos, next)];
        }
    }
    vec![]
}

/// Lightning cleans oxidation: resets the block and a short random walk of neighbors.
pub fn clear_copper_on_lightning(env: &Env, strike: Pos, rng: &mut impl Rng) -> Vec<Act> {
    let s = env.g(strike);
    let target = if nm(s) == "lightning_rod" {
        let facing = match pval(s, "facing") {
            Some("north") => NORTH,
            Some("east") => EAST,
            Some("south") => SOUTH,
            Some("west") => WEST,
            Some("up") => UP,
            _ => DOWN,
        };
        add(strike, neg(facing))
    } else {
        strike
    };
    let ts = env.g(target);
    if copper_age(nm(ts)).is_none() {
        return vec![];
    }
    let mut acts = vec![];
    let mut current: std::collections::HashMap<Pos, u32> = std::collections::HashMap::new();
    if let Some(first) = copper_state_at_age(ts, 0) {
        current.insert(target, first);
    }
    let walks = rng.gen_range(0..3) + 3;
    for _ in 0..walks {
        let steps = rng.gen_range(0..8) + 1;
        let mut p = target;
        for _ in 0..steps {
            let d = DIRS6[rng.gen_range(0..6)];
            let q = add(p, d);
            let qs = current.get(&q).copied().unwrap_or_else(|| env.g(q));
            if copper_age(nm(qs)).is_none() {
                break;
            }
            p = q;
            if let Some(clean) = copper_state_at_age(qs, 0) {
                current.insert(q, clean);
            }
        }
    }
    for (p, s) in current {
        acts.push(Act::Set(p, s));
    }
    acts
}

// ---------------------------------------------------------------------------
// Amethyst
// ---------------------------------------------------------------------------

pub fn budding_random_tick(env: &Env, pos: Pos, rng: &mut impl Rng) -> Vec<Act> {
    if rng.gen_range(0..5) != 0 {
        return vec![];
    }
    let d = DIRS6[rng.gen_range(0..6)];
    let p = add(pos, d);
    let bs = env.g(p);
    let facing_ok = pval(bs, "facing") == Some(dir_name(d));
    let block = if is_air(bs) || is_water_source(bs) {
        Some("small_amethyst_bud")
    } else if nm(bs) == "small_amethyst_bud" && facing_ok {
        Some("medium_amethyst_bud")
    } else if nm(bs) == "medium_amethyst_bud" && facing_ok {
        Some("large_amethyst_bud")
    } else if nm(bs) == "large_amethyst_bud" && facing_ok {
        Some("amethyst_cluster")
    } else {
        None
    };
    match block {
        Some(b) => {
            let waterlogged = is_water_source(bs) || pbool(bs, "waterlogged");
            vec![Act::Set(p, st(b, &[("facing", dir_name(d)), ("waterlogged", if waterlogged { "true" } else { "false" })]))]
        }
        None => vec![],
    }
}

// ---------------------------------------------------------------------------
// Pointed dripstone
// ---------------------------------------------------------------------------

fn ds(state: u32) -> bool {
    nm(state) == "pointed_dripstone"
}

fn ds_dir(state: u32) -> Pos {
    if pval(state, "vertical_direction") == Some("up") { UP } else { DOWN }
}

fn ds_with_dir(state: u32, dir: Pos) -> bool {
    ds(state) && ds_dir(state) == dir
}

fn ds_unmerged_tip(state: u32, dir: Pos) -> bool {
    ds_with_dir(state, dir) && pval(state, "thickness") == Some("tip")
}

fn ds_thickness(get: &dyn Fn(Pos) -> u32, pos: Pos, dir: Pos, merge: bool) -> &'static str {
    let opp = neg(dir);
    let front = get(add(pos, dir));
    if ds_with_dir(front, opp) {
        return if !merge && pval(front, "thickness") != Some("tip_merge") { "tip" } else { "tip_merge" };
    }
    if !ds_with_dir(front, dir) {
        return "tip";
    }
    let t = pval(front, "thickness");
    if t == Some("tip") || t == Some("tip_merge") {
        return "frustum";
    }
    let back = get(add(pos, opp));
    if !ds_with_dir(back, dir) { "base" } else { "middle" }
}

fn ds_state(dir: Pos, thickness: &str, waterlogged: bool) -> u32 {
    st(
        "pointed_dripstone",
        &[
            ("vertical_direction", if dir == UP { "up" } else { "down" }),
            ("thickness", thickness),
            ("waterlogged", if waterlogged { "true" } else { "false" }),
        ],
    )
}

fn ds_tip_can_grow(env: &Env, state: u32, pos: Pos) -> bool {
    let dir = ds_dir(state);
    let bs = env.g(add(pos, dir));
    if has_water(bs) {
        return false;
    }
    is_air(bs) || ds_unmerged_tip(bs, neg(dir))
}

/// `PointedDripstoneBlock.grow`: extends the column from `pos` in `dir` (places the new tip at `pos + dir`).
fn ds_grow(env: &Env, pos: Pos, dir: Pos) -> Vec<Act> {
    let p1 = add(pos, dir);
    let bs = env.g(p1);
    if ds_unmerged_tip(bs, neg(dir)) {
        // createMergedTips
        let (stalactite, stalagmite) = if ds_dir(bs) == UP { (add(p1, UP), p1) } else { (p1, add(p1, DOWN)) };
        let wl = |p: Pos| has_water(env.g(p));
        return vec![
            Act::Set(stalactite, ds_state(DOWN, "tip_merge", wl(stalactite))),
            Act::Set(stalagmite, ds_state(UP, "tip_merge", wl(stalagmite))),
        ];
    }
    if is_air(bs) || is_water_source(bs) {
        let new = ds_state(dir, "tip", is_water_source(bs));
        let overlay = |q: Pos| if q == p1 { new } else { env.g(q) };
        let mut acts = vec![Act::Set(p1, new)];
        // Re-derive the thickness of the column behind the new tip.
        let mut q = pos;
        for _ in 0..8 {
            let s = overlay(q);
            if !ds_with_dir(s, dir) {
                break;
            }
            let t = ds_thickness(&overlay, q, dir, false);
            acts.push(Act::Set(q, pset(s, "thickness", t)));
            q = add(q, neg(dir));
        }
        return acts;
    }
    vec![]
}

fn ds_can_drip_through(state: u32) -> bool {
    is_air(state) || (!wd::is_solid(state) && !has_water(state) && !wd::is_liquid(state))
}

fn ds_valid_placement(env: &Env, pos: Pos, dir: Pos) -> bool {
    let support = add(pos, neg(dir));
    let bs = env.g(support);
    is_full_block(bs) || ds_with_dir(bs, dir)
}

fn ds_grow_stalagmite_below(env: &Env, pos: Pos) -> Vec<Act> {
    let mut m = pos;
    for _ in 0..10 {
        m = add(m, DOWN);
        let bs = env.g(m);
        if has_water(bs) || wd::is_liquid(bs) {
            return vec![];
        }
        if ds_unmerged_tip(bs, UP) && ds_tip_can_grow(env, bs, m) {
            return ds_grow(env, m, UP);
        }
        if ds_valid_placement(env, m, UP) && !has_water(env.g(add(m, DOWN))) && is_air(bs) {
            return ds_grow(env, add(m, DOWN), UP);
        }
        if !ds_can_drip_through(bs) {
            return vec![];
        }
    }
    vec![]
}

pub fn dripstone_random_tick(env: &Env, pos: Pos, rng: &mut impl Rng) -> Vec<Act> {
    let s = env.g(pos);
    if rng.r#gen::<f32>() >= 0.011_377_778 {
        return vec![];
    }
    // Stalactite start: points down, nothing pointed above it.
    if !ds_with_dir(s, DOWN) || ds(env.g(add(pos, UP))) {
        return vec![];
    }
    let b1 = env.g(add(pos, UP));
    let b2 = env.g(add(pos, (0, 2, 0)));
    let _ = b1;
    // The stalactite hangs from dripstone_block below water: pos + 1 is a dripstone block, pos + 2 water.
    if nm(env.g(add(pos, UP))) != "dripstone_block" || !is_water_source(b2) {
        return vec![];
    }
    // Find the tip of the stalactite (up to 7 blocks).
    let mut tip = None;
    if pval(s, "thickness") == Some("tip") {
        tip = Some(pos);
    } else {
        let mut p = pos;
        for _ in 0..7 {
            p = add(p, DOWN);
            let ps = env.g(p);
            if !ds_with_dir(ps, DOWN) {
                break;
            }
            if pval(ps, "thickness") == Some("tip") {
                tip = Some(p);
                break;
            }
        }
    }
    let Some(tip) = tip else { return vec![] };
    let ts = env.g(tip);
    if !ds_tip_can_grow(env, ts, tip) {
        return vec![];
    }
    if rng.r#gen::<bool>() { ds_grow(env, tip, DOWN) } else { ds_grow_stalagmite_below(env, tip) }
}

// ---------------------------------------------------------------------------
// Coral
// ---------------------------------------------------------------------------

/// Corals die when they have no adjacent water (vanilla schedules the check; random ticks sample it).
pub fn coral_check(env: &Env, pos: Pos) -> Vec<Act> {
    let s = env.g(pos);
    let name = nm(s);
    let waterlogged_self = pbool(s, "waterlogged");
    if waterlogged_self || DIRS6.iter().any(|d| has_water(env.g(add(pos, *d)))) {
        return vec![];
    }
    let dead = format!("dead_{name}");
    let Some(def) = blocks::by_name(&dead) else { return vec![] };
    let cur = blocks::by_state(s).map_or(0, |b| b.min_state);
    vec![Act::Set(pos, def.min_state + (s - cur))]
}

// ---------------------------------------------------------------------------
// Driver
// ---------------------------------------------------------------------------

/// Result of a tick pass for one dimension: block changes to broadcast and item drops to spawn.
#[derive(Default)]
pub struct PassResult {
    pub changes: Vec<(i32, i32, i32, u32)>,
    pub drops: Vec<(Pos, u32, u8)>,
}

fn biome_info_at(dim: Dimension, pos: Pos) -> BiomeInfo {
    if dim != Dimension::Overworld {
        return BiomeInfo { temperature: if dim == Dimension::Nether { 2.0 } else { 0.5 }, precipitation: false, frozen: false, corals: false };
    }
    let b = crate::worldgen::biome_source::biome_at(pos.0, pos.1, pos.2);
    let idx = crate::worldgen::features::overworld::lib_index(b);
    let data = &wd::lib().biomes[idx];
    let mut temp = data.temperature;
    let above_snowline = pos.1 - (dim.sea_level() + 17);
    if above_snowline > 0 {
        temp -= above_snowline as f32 * 0.05 / 40.0;
    }
    let precipitation = wd::lib().raw["biomes"][data.name.as_str()]["has_precipitation"].as_bool().unwrap_or(true);
    BiomeInfo { temperature: temp, precipitation, frozen: data.frozen_modifier, corals: data.name == "warm_ocean" }
}

/// Inputs of a pass that do not depend on the position.
#[derive(Clone, Copy, Debug)]
pub struct PassRules {
    pub speed: i64,
    pub day_time: i64,
    pub raining: bool,
    pub thundering: bool,
    pub mob_griefing: bool,
}

impl PassRules {
    pub fn from_level(level: &crate::game_state::LevelState) -> Self {
        Self {
            speed: match level.rules.get(crate::game_state::RULE_RANDOM_TICK_SPEED) {
                Some(crate::game_state::GameRuleValue::Int(v)) => v,
                _ => DEFAULT_SPEED,
            },
            day_time: level.day_time(),
            raining: level.weather.raining || level.weather.thundering,
            thundering: level.weather.thundering,
            mob_griefing: level.rules.mob_griefing(),
        }
    }

    fn env<'a>(
        self,
        dim: Dimension,
        get: &'a dyn Fn(Pos) -> u32,
        sky: &'a dyn Fn(Pos) -> u8,
        block_light: &'a dyn Fn(Pos) -> u8,
        biome: &'a dyn Fn(Pos) -> BiomeInfo,
    ) -> Env<'a> {
        Env {
            get,
            sky,
            block_light,
            biome,
            dim,
            sky_darken: if dim == Dimension::Overworld {
                sky_darken(self.day_time, self.raining, self.thundering)
            } else {
                0
            },
            raining: self.raining,
            thundering: self.thundering,
            mob_griefing: self.mob_griefing,
        }
    }
}

/// Builds an [`Env`] over the live world and runs `f`.
pub fn with_live_env<R>(world: &World, dim: Dimension, rules: &PassRules, f: impl FnOnce(&Env) -> R) -> R {
    let get = |p: Pos| world.block_state_sync_in(dim, p.0, p.1, p.2).unwrap_or(0);
    let sky = |p: Pos| {
        if p.1 < dim.min_y() || p.1 >= dim.max_y() { 0 } else { world.sky_light_sync_in(dim, p.0, p.1, p.2) }
    };
    let bl = |p: Pos| {
        if p.1 < dim.min_y() || p.1 >= dim.max_y() { 0 } else { world.block_light_sync_in(dim, p.0, p.1, p.2) }
    };
    let biome = |p: Pos| world.with_generation_seed(|| biome_info_at(dim, p));
    f(&rules.env(dim, &get, &sky, &bl, &biome))
}

/// Applies acts to the world; returns the resulting block changes and drops. `Grow` acts run the
/// tree / mushroom features.
pub fn apply_acts(world: &World, dim: Dimension, acts: Vec<Act>, out: &mut PassResult) {
    apply_acts_with_protection(world, dim, acts, out, SpawnProtection::default());
}

pub(crate) fn apply_acts_with_protection(
    world: &World,
    dim: Dimension,
    acts: Vec<Act>,
    out: &mut PassResult,
    protection: SpawnProtection,
) {
    for act in acts {
        match act {
            Act::Set(p, s) => {
                if p.1 < dim.min_y() || p.1 >= dim.max_y() {
                    continue;
                }
                if let Ok(prev) = world.set_block_sync_in(dim, p.0, p.1, p.2, s) {
                    if prev != s {
                        out.changes.push((p.0, p.1, p.2, s));
                    }
                }
            }
            Act::Drop(p, item, n) => out.drops.push((p, item, n)),
            Act::Grow(p, s) => {
                if let Some(changes) = crate::tree_grow::grow_at(world, dim, p, s, protection) {
                    out.changes.extend(changes);
                }
            }
            Act::Feature(p, name) => {
                if let Some(changes) = crate::tree_grow::place_feature(world, dim, &name, p, &[], rand::random(), protection) {
                    out.changes.extend(changes);
                }
            }
        }
    }
}

/// Union of player view areas limited by the server's simulation distance.
pub fn tick_chunks(
    players: impl IntoIterator<Item = ((i32, i32), u8)>,
    simulation_distance: u8,
) -> HashSet<(i32, i32)> {
    let mut set = HashSet::new();
    for ((cx, cz), view_distance) in players {
        let radius = i32::from(simulation_distance.min(view_distance));
        for dx in -radius..=radius {
            for dz in -radius..=radius {
                set.insert((cx + dx, cz + dz));
            }
        }
    }
    set
}

/// One tick of random ticks over `chunks` of `dim`.
pub fn run_pass(
    world: &World,
    dim: Dimension,
    chunks: &HashSet<(i32, i32)>,
    rules: &PassRules,
    rng: &mut impl Rng,
) -> PassResult {
    let mut acts = Vec::new();
    let missing = Cell::new(false);
    with_live_env(world, dim, rules, |env| {
        for &chunk in chunks {
            sample_chunk(env, chunk, rules.speed, rng, &missing, &mut acts);
        }
    });
    let mut out = PassResult::default();
    apply_acts(world, dim, acts, &mut out);
    out
}

/// Background tick over resident chunks. Leaves only sampled chunks for weather events.
pub fn run_cached_pass(
    world: &World,
    dim: Dimension,
    chunks: &mut HashSet<(i32, i32)>,
    rules: &PassRules,
    rng: &mut impl Rng,
) -> PassResult {
    let mut acts = Vec::new();
    let biome = |p: Pos| world.with_generation_seed(|| biome_info_at(dim, p));
    let missing = Cell::new(false);
    chunks.retain(|&chunk| {
        world
            .with_cached_chunk(dim, chunk, |cache| {
                let cell = |p: Pos| {
                    cache.cell(p).unwrap_or_else(|| {
                        missing.set(true);
                        (blocks::AIR, 0, 0)
                    })
                };
                let get = |p| cell(p).0;
                let sky = |p| cell(p).1;
                let block_light = |p| cell(p).2;
                let env = rules.env(dim, &get, &sky, &block_light, &biome);
                sample_chunk(&env, chunk, rules.speed, rng, &missing, &mut acts);
            })
            .is_some()
    });
    // Running effects outside the cache guard allows edits to update cached light.
    let mut out = PassResult::default();
    apply_acts(world, dim, acts, &mut out);
    out
}

fn sample_chunk(
    env: &Env,
    (cx, cz): (i32, i32),
    speed: i64,
    rng: &mut impl Rng,
    missing: &Cell<bool>,
    acts: &mut Vec<Act>,
) {
    let sections = (env.dim.max_y() - env.dim.min_y()) / 16;
    for section in 0..sections {
        for _ in 0..speed.max(0) {
            let p = (
                cx * 16 + rng.gen_range(0..16),
                env.dim.min_y() + section * 16 + rng.gen_range(0..16),
                cz * 16 + rng.gen_range(0..16),
            );
            if kind_of(env.g(p)) != Kind::None {
                let sampled = random_tick(env, p, rng);
                // A rule may interpret a missing neighbor as air. Discard that sample.
                if !missing.replace(false) {
                    acts.extend(sampled);
                }
            }
        }
    }
    let (x, z) = (cx * 16 + rng.gen_range(0..16), cz * 16 + rng.gen_range(0..16));
    let sampled = chunk_weather_tick(env, x, z, rng);
    if !missing.replace(false) {
        acts.extend(sampled);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::farming::tests_support::TestWorld;
    use rand::{SeedableRng, rngs::StdRng};

    fn rng() -> StdRng {
        StdRng::seed_from_u64(11)
    }

    #[test]
    fn kind_table_classifies_blocks() {
        assert_eq!(kind_of(id("wheat")), Kind::Crop);
        assert_eq!(kind_of(id("oak_leaves")), Kind::Leaves);
        assert_eq!(kind_of(id("grass_block")), Kind::Grass);
        assert_eq!(kind_of(id("exposed_copper")), Kind::Copper);
        assert_eq!(kind_of(id("waxed_copper_block")), Kind::None);
        assert_eq!(kind_of(id("tube_coral")), Kind::Coral);
        assert_eq!(kind_of(id("dead_tube_coral")), Kind::None);
        assert_eq!(kind_of(id("stone")), Kind::None);
        assert_eq!(kind_of(id("kelp_plant")), Kind::None);
    }

    #[test]
    fn grass_spreads_and_decays() {
        let w = TestWorld::new();
        w.fill_below.set(60);
        for x in -1..=1 {
            for z in -1..=1 {
                w.put((x, 59, z), id("dirt"));
            }
        }
        w.put((0, 59, 0), id("grass_block"));
        let mut r = rng();
        let mut spread = false;
        for _ in 0..50 {
            let acts = w.with_env(false, |e| spread_random_tick(e, (0, 59, 0), &mut r));
            if !acts.is_empty() {
                spread = true;
                assert!(acts.iter().all(|a| matches!(a, Act::Set(_, s) if nm(*s) == "grass_block")));
                break;
            }
        }
        assert!(spread);
        // Buried under stone it turns to dirt.
        w.put((0, 60, 0), id("stone"));
        let acts = w.with_env(false, |e| spread_random_tick(e, (0, 59, 0), &mut r));
        assert_eq!(acts, vec![Act::Set((0, 59, 0), id("dirt"))]);
        // Under a single snow layer it survives.
        w.put((0, 60, 0), id("snow"));
        assert!(w.with_env(false, |e| spread_random_tick(e, (0, 59, 0), &mut r)).iter().all(|a| !matches!(a, Act::Set((0, 59, 0), _))));
    }

    #[test]
    fn mycelium_spreads_only_over_dirt() {
        let w = TestWorld::new();
        w.fill_below.set(60);
        w.put((0, 59, 0), id("mycelium"));
        w.put((1, 59, 0), id("dirt"));
        w.put((-1, 59, 0), id("stone"));
        let mut r = rng();
        let mut targets = HashSet::new();
        for _ in 0..400 {
            for a in w.with_env(false, |e| spread_random_tick(e, (0, 59, 0), &mut r)) {
                if let Act::Set(p, s) = a {
                    assert_eq!(nm(s), "mycelium");
                    targets.insert(p);
                }
            }
        }
        assert!(targets.contains(&(1, 59, 0)));
        assert!(!targets.contains(&(-1, 59, 0)));
    }

    #[test]
    fn leaves_decay_without_logs_and_keep_with_them() {
        let w = TestWorld::new();
        w.put((0, 70, 0), st("oak_leaves", &[("distance", "1"), ("persistent", "false")]));
        let mut r = rng();
        let acts = w.with_env(false, |e| leaves_random_tick(e, (0, 70, 0), &mut r));
        assert_eq!(acts[0], Act::Set((0, 70, 0), 0), "decays with no log nearby");
        // Persistent leaves never decay.
        w.put((0, 70, 0), st("oak_leaves", &[("distance", "7"), ("persistent", "true")]));
        assert!(w.with_env(false, |e| leaves_random_tick(e, (0, 70, 0), &mut r)).is_empty());
        // A log within reach through leaves keeps them and fixes the distance.
        w.put((0, 70, 0), st("oak_leaves", &[("distance", "7"), ("persistent", "false")]));
        w.put((1, 70, 0), st("oak_leaves", &[("distance", "2"), ("persistent", "false")]));
        w.put((2, 70, 0), id("oak_log"));
        let acts = w.with_env(false, |e| leaves_random_tick(e, (0, 70, 0), &mut r));
        assert_eq!(acts, vec![Act::Set((0, 70, 0), st("oak_leaves", &[("distance", "2"), ("persistent", "false")]))]);
        // Six leaves away from the log is too far (distance 7).
        for x in 1..=6 {
            w.put((x, 70, 0), st("oak_leaves", &[("distance", "1"), ("persistent", "false")]));
        }
        w.put((7, 70, 0), id("oak_log"));
        let acts = w.with_env(false, |e| leaves_random_tick(e, (0, 70, 0), &mut r));
        assert_eq!(acts[0], Act::Set((0, 70, 0), 0));
    }

    #[test]
    fn leaf_drops_are_rare_items() {
        let mut r = rng();
        let mut saplings = 0;
        for _ in 0..4000 {
            if leaf_drops("oak_leaves", &mut r).iter().any(|(i, _)| *i == item_id("oak_sapling")) {
                saplings += 1;
            }
        }
        assert!((100..300).contains(&saplings), "{saplings}");
    }

    #[test]
    fn ice_melts_in_light_and_freezing_needs_cold_exposed_water() {
        let mut w = TestWorld::new();
        w.fill_below.set(60);
        w.put((0, 60, 0), id("ice"));
        assert!(w.with_env(false, |e| ice_random_tick(e, (0, 60, 0))).is_empty());
        w.block_light = 12;
        assert_eq!(w.with_env(false, |e| ice_random_tick(e, (0, 60, 0))), vec![Act::Set((0, 60, 0), blocks::WATER)]);
        w.block_light = 0;
        // Freezing: cold biome, water source with one non-water side.
        w.biome = BiomeInfo { temperature: 0.0, precipitation: true, frozen: false, corals: false };
        w.put((0, 59, 0), id("water"));
        assert!(w.with_env(false, |e| should_freeze(e, (0, 59, 0))));
        for d in HORIZONTAL {
            w.put(add((0, 59, 0), d), id("water"));
        }
        assert!(!w.with_env(false, |e| should_freeze(e, (0, 59, 0))), "fully surrounded water stays liquid");
        w.biome = BiomeInfo::default();
        w.put((0, 59, 1), id("stone"));
        assert!(!w.with_env(false, |e| should_freeze(e, (0, 59, 0))), "warm biome never freezes");
    }

    #[test]
    fn snow_layer_forms_in_cold_rain_and_melts_with_light() {
        let mut w = TestWorld::new();
        w.fill_below.set(60);
        w.put((0, 59, 0), id("grass_block"));
        w.biome = BiomeInfo { temperature: -0.5, precipitation: true, frozen: false, corals: false };
        let mut r = rng();
        let mut placed = false;
        for _ in 0..400 {
            let acts = w.with_env(true, |e| chunk_weather_tick(e, 0, 0, &mut r));
            if acts.iter().any(|a| matches!(a, Act::Set((0, 60, 0), s) if nm(*s) == "snow")) {
                placed = true;
                assert!(acts.iter().any(|a| matches!(a, Act::Set((0, 59, 0), s) if pbool(*s, "snowy"))));
                break;
            }
        }
        assert!(placed);
        // Dry weather: no new snow.
        for _ in 0..200 {
            let acts = w.with_env(false, |e| chunk_weather_tick(e, 0, 0, &mut r));
            assert!(acts.iter().all(|a| !matches!(a, Act::Set((0, 60, 0), _))));
        }
        w.put((0, 60, 0), id("snow"));
        w.block_light = 12;
        let acts = w.with_env(false, |e| snow_random_tick(e, (0, 60, 0)));
        assert_eq!(acts[0], Act::Set((0, 60, 0), 0));
    }

    #[test]
    fn copper_oxidizes_in_order_and_waxed_never() {
        let w = TestWorld::new();
        w.put((0, 60, 0), id("copper_block"));
        let mut r = rng();
        let mut steps = 0;
        for _ in 0..20000 {
            let acts = w.with_env(false, |e| copper_random_tick(e, (0, 60, 0), &mut r));
            if let Some(Act::Set(_, s)) = acts.first() {
                assert_eq!(nm(*s), "exposed_copper");
                steps += 1;
                break;
            }
        }
        assert_eq!(steps, 1);
        w.put((0, 60, 0), id("waxed_copper_block"));
        for _ in 0..2000 {
            assert!(w.with_env(false, |e| random_tick(e, (0, 60, 0), &mut r)).is_empty());
        }
        // A less oxidized neighbor blocks the change entirely.
        w.put((0, 60, 0), id("weathered_copper"));
        w.put((1, 60, 0), id("copper_block"));
        for _ in 0..5000 {
            assert!(w.with_env(false, |e| copper_random_tick(e, (0, 60, 0), &mut r)).is_empty());
        }
    }

    #[test]
    fn lightning_cleans_copper() {
        let w = TestWorld::new();
        w.put((0, 60, 0), id("oxidized_copper"));
        w.put((1, 60, 0), id("weathered_copper"));
        let mut r = rng();
        let acts = w.with_env(false, |e| clear_copper_on_lightning(e, (0, 60, 0), &mut r));
        assert!(acts.iter().any(|a| matches!(a, Act::Set((0, 60, 0), s) if nm(*s) == "copper_block")));
        // A rod strikes the block it is attached to.
        w.put((5, 60, 0), id("oxidized_copper"));
        w.put((5, 61, 0), st("lightning_rod", &[("facing", "up")]));
        let acts = w.with_env(false, |e| clear_copper_on_lightning(e, (5, 61, 0), &mut r));
        assert!(acts.iter().any(|a| matches!(a, Act::Set((5, 60, 0), s) if nm(*s) == "copper_block")));
    }

    #[test]
    fn budding_amethyst_grows_buds_in_stages() {
        let w = TestWorld::new();
        w.put((0, 60, 0), id("budding_amethyst"));
        let mut r = rng();
        let mut stages = vec![];
        for _ in 0..4000 {
            let acts = w.with_env(false, |e| budding_random_tick(e, (0, 60, 0), &mut r));
            if let Some(Act::Set(p, s)) = acts.first() {
                if *p == (0, 61, 0) {
                    stages.push(nm(*s));
                    w.put(*p, *s);
                    if nm(*s) == "amethyst_cluster" {
                        break;
                    }
                }
            }
        }
        assert_eq!(stages, ["small_amethyst_bud", "medium_amethyst_bud", "large_amethyst_bud", "amethyst_cluster"]);
        assert_eq!(pval(w.get((0, 61, 0)), "facing"), Some("up"));
    }

    #[test]
    fn dripstone_column_grows_a_stalactite() {
        let w = TestWorld::new();
        w.put((0, 70, 0), id("water"));
        w.put((0, 69, 0), id("dripstone_block"));
        w.put((0, 68, 0), ds_state(DOWN, "tip", false));
        let mut r = rng();
        let mut grew = false;
        for _ in 0..40000 {
            let acts = w.with_env(false, |e| dripstone_random_tick(e, (0, 68, 0), &mut r));
            if !acts.is_empty() {
                w.apply(&acts);
                grew = true;
                break;
            }
        }
        assert!(grew);
        // Either a stalactite grew down (68 -> 67) or a stalagmite appeared on the ground below.
        let down = nm(w.get((0, 67, 0))) == "pointed_dripstone";
        assert!(down || w.blocks.borrow().values().filter(|s| nm(**s) == "pointed_dripstone").count() >= 2);
    }

    #[test]
    fn dripstone_needs_water_above_dripstone_block() {
        let w = TestWorld::new();
        w.put((0, 69, 0), id("dripstone_block"));
        w.put((0, 68, 0), ds_state(DOWN, "tip", false));
        let mut r = rng();
        for _ in 0..30000 {
            assert!(w.with_env(false, |e| dripstone_random_tick(e, (0, 68, 0), &mut r)).is_empty());
        }
    }

    #[test]
    fn coral_dies_out_of_water() {
        let w = TestWorld::new();
        w.put((0, 60, 0), st("tube_coral", &[("waterlogged", "false")]));
        let acts = w.with_env(false, |e| coral_check(e, (0, 60, 0)));
        assert!(matches!(acts[0], Act::Set(_, s) if nm(s) == "dead_tube_coral"));
        w.put((1, 60, 0), id("water"));
        assert!(w.with_env(false, |e| coral_check(e, (0, 60, 0))).is_empty());
        w.put((5, 60, 0), id("brain_coral_block"));
        let acts = w.with_env(false, |e| coral_check(e, (5, 60, 0)));
        assert!(matches!(acts[0], Act::Set(_, s) if nm(s) == "dead_brain_coral_block"));
    }

    #[test]
    fn sapling_stage_then_grow() {
        let w = TestWorld::new();
        w.put((0, 60, 0), id("oak_sapling"));
        let mut r = rng();
        let mut seen_stage = false;
        for _ in 0..500 {
            let acts = w.with_env(false, |e| sapling_random_tick(e, (0, 60, 0), &mut r));
            match acts.first() {
                Some(Act::Set(p, s)) => {
                    assert_eq!(pint(*s, "stage"), 1);
                    w.put(*p, *s);
                    seen_stage = true;
                }
                Some(Act::Grow(p, _)) => {
                    assert!(seen_stage);
                    assert_eq!(*p, (0, 60, 0));
                    return;
                }
                _ => {}
            }
        }
        panic!("sapling never grew");
    }

    #[test]
    fn saplings_need_light() {
        let mut w = TestWorld::new();
        w.sky = 3;
        w.put((0, 60, 0), id("oak_sapling"));
        let mut r = rng();
        for _ in 0..500 {
            assert!(w.with_env(false, |e| sapling_random_tick(e, (0, 60, 0), &mut r)).is_empty());
        }
    }

    #[test]
    fn propagule_hanging_ages_and_planted_grows() {
        let w = TestWorld::new();
        w.put((0, 60, 0), st("mangrove_propagule", &[("hanging", "true"), ("age", "0")]));
        let mut r = rng();
        for _ in 0..6 {
            let acts = w.with_env(false, |e| propagule_random_tick(e, (0, 60, 0), &mut r));
            w.apply(&acts);
        }
        assert_eq!(pint(w.get((0, 60, 0)), "age"), 4);
        w.put((1, 60, 0), st("mangrove_propagule", &[("hanging", "false")]));
        let mut grew = false;
        for _ in 0..300 {
            let acts = w.with_env(false, |e| propagule_random_tick(e, (1, 60, 0), &mut r));
            if matches!(acts.first(), Some(Act::Grow(..))) {
                grew = true;
                break;
            }
            w.apply(&acts);
        }
        assert!(grew);
    }

    #[test]
    fn tick_chunks_respect_each_view_and_the_simulation_distance() {
        let chunks = tick_chunks([((-3, -2), 2), ((10, 10), 8)], 3);
        assert_eq!(chunks.len(), 25 + 49);
        assert!(chunks.contains(&(-5, -4)));
        assert!(chunks.contains(&(13, 13)));
        assert!(!chunks.contains(&(-6, -2)));
        assert!(!chunks.contains(&(14, 10)));
    }

    #[test]
    fn tick_chunks_deduplicate_overlapping_views() {
        let chunks = tick_chunks([((0, 0), 2), ((1, 0), 2)], 8);
        assert_eq!(chunks.len(), 30);
    }

    #[test]
    fn cached_pass_skips_cold_chunks_and_neighbor_reads_leave_them_cold() {
        let config = crate::config::WorldConfig {
            path: std::env::temp_dir().join(format!("tsr-random-ticks-{}", rand::random::<u64>())),
            ..Default::default()
        };
        let world = World::open(config).unwrap();
        let dim = Dimension::End;
        world.chunk_packet_sync_in(dim, 0, 0).unwrap();
        let mut chunks = HashSet::from([(0, 0), (1, 0)]);
        let rules = PassRules {
            speed: DEFAULT_SPEED,
            day_time: 0,
            raining: false,
            thundering: false,
            mob_griefing: true,
        };
        run_cached_pass(&world, dim, &mut chunks, &rules, &mut rng());
        assert_eq!(chunks, HashSet::from([(0, 0)]));
        world.with_cached_chunk(dim, (0, 0), |cache| {
            assert!(cache.cell((15, 64, 0)).is_some());
            assert!(cache.cell((16, 64, 0)).is_none());
        }).unwrap();
        assert!(world.with_cached_chunk(dim, (1, 0), |_| ()).is_none());
        std::fs::remove_dir_all(world.root()).unwrap();
    }
}
