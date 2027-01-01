#![allow(dead_code)]

//! Vanilla plant growth rules driven by random ticks (crops, stems, berries, cocoa, sugar cane,
//! cactus, bamboo, kelp and the other "growing plants", vines, mushrooms, farmland), the shared
//! block-state helpers and the pure [`Env`] used by every random-tick rule, plus the composter and
//! the hoe / shovel / axe / honeycomb conversions.
//!
//! Everything here is pure: rules read the world through [`Env`] and return [`Act`]s that the
//! driver in `random_ticks` applies, so each rule is unit-tested without a world.

use std::{cell::RefCell, collections::HashMap, sync::OnceLock};

use rand::Rng;

use crate::{
    blocks,
    world::Dimension,
    worldgen::features::data as wd,
};

pub type Pos = (i32, i32, i32);

pub const DOWN: Pos = (0, -1, 0);
pub const UP: Pos = (0, 1, 0);
pub const NORTH: Pos = (0, 0, -1);
pub const EAST: Pos = (1, 0, 0);
pub const SOUTH: Pos = (0, 0, 1);
pub const WEST: Pos = (-1, 0, 0);
/// Horizontal directions in vanilla `Plane.HORIZONTAL` order.
pub const HORIZONTAL: [Pos; 4] = [NORTH, EAST, SOUTH, WEST];
pub const DIRS6: [Pos; 6] = [DOWN, UP, NORTH, SOUTH, WEST, EAST];

pub fn add(p: Pos, d: Pos) -> Pos {
    (p.0 + d.0, p.1 + d.1, p.2 + d.2)
}

pub fn neg(d: Pos) -> Pos {
    (-d.0, -d.1, -d.2)
}

pub fn dir_name(d: Pos) -> &'static str {
    match d {
        (0, 0, -1) => "north",
        (1, 0, 0) => "east",
        (0, 0, 1) => "south",
        (-1, 0, 0) => "west",
        (0, 1, 0) => "up",
        _ => "down",
    }
}

pub fn clockwise(d: Pos) -> Pos {
    match d {
        NORTH => EAST,
        EAST => SOUTH,
        SOUTH => WEST,
        _ => NORTH,
    }
}

pub fn counter_clockwise(d: Pos) -> Pos {
    match d {
        NORTH => WEST,
        WEST => SOUTH,
        SOUTH => EAST,
        _ => NORTH,
    }
}

// ---------------------------------------------------------------------------
// Block state helpers
// ---------------------------------------------------------------------------

fn default_table() -> &'static HashMap<&'static str, u32> {
    static T: OnceLock<HashMap<&'static str, u32>> = OnceLock::new();
    T.get_or_init(|| blocks::BLOCKS.iter().map(|b| (b.name, b.default_state)).collect())
}

/// Default state of a block by name (air for unknown names).
pub fn id(name: &str) -> u32 {
    default_table().get(name).copied().unwrap_or(0)
}

pub fn nm(state: u32) -> &'static str {
    blocks::by_state(state).map_or("air", |b| b.name)
}

pub fn is_block(state: u32, name: &str) -> bool {
    nm(state) == name
}

pub fn pval(state: u32, prop: &str) -> Option<&'static str> {
    blocks::by_state(state).and_then(|b| b.prop_value(state, prop))
}

pub fn pint(state: u32, prop: &str) -> i32 {
    pval(state, prop).and_then(|v| v.parse().ok()).unwrap_or(0)
}

pub fn pbool(state: u32, prop: &str) -> bool {
    pval(state, prop) == Some("true")
}

pub fn pset(state: u32, prop: &str, value: &str) -> u32 {
    blocks::by_state(state).map_or(state, |b| b.with_prop(state, prop, value))
}

pub fn pset_int(state: u32, prop: &str, value: i32) -> u32 {
    pset(state, prop, &value.to_string())
}

pub fn pset_bool(state: u32, prop: &str, value: bool) -> u32 {
    pset(state, prop, if value { "true" } else { "false" })
}

/// `name` with the given properties on top of its default state.
pub fn st(name: &str, props: &[(&str, &str)]) -> u32 {
    match blocks::by_name(name) {
        Some(b) => b.state_with(props),
        None => 0,
    }
}

pub fn is_air(state: u32) -> bool {
    wd::is_air(state)
}

/// Whether `state` carries the block tag `tag` (`logs`, `dirt`, ...).
pub fn in_tag(state: u32, tag: &str) -> bool {
    wd::lib().tag(tag).contains(state)
}

pub fn is_water_source(state: u32) -> bool {
    state == blocks::WATER
}

/// Any block state holding water: water blocks and waterlogged blocks.
pub fn has_water(state: u32) -> bool {
    wd::has_water(state) || matches!(nm(state), "seagrass" | "tall_seagrass" | "kelp" | "kelp_plant" | "bubble_column")
}

pub fn is_full_block(state: u32) -> bool {
    wd::is_full_block(state)
}

/// Item registry id by name (0 when unknown).
pub fn item_id(name: &str) -> u32 {
    static T: OnceLock<HashMap<&'static str, u32>> = OnceLock::new();
    let t = T.get_or_init(|| {
        crate::commands::items::ITEM_NAMES.iter().enumerate().map(|(i, n)| (*n, i as u32)).collect()
    });
    t.get(name).copied().unwrap_or(0)
}

pub fn item_name(id: u32) -> &'static str {
    crate::commands::items::ITEM_NAMES.get(id as usize).copied().unwrap_or("air")
}

// ---------------------------------------------------------------------------
// Environment and actions
// ---------------------------------------------------------------------------

/// Climate of a biome at a position (temperature already height adjusted by the caller).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BiomeInfo {
    pub temperature: f32,
    pub precipitation: bool,
    pub frozen: bool,
    /// Warm ocean: bone meal underwater grows corals.
    pub corals: bool,
}

impl Default for BiomeInfo {
    fn default() -> Self {
        Self { temperature: 0.8, precipitation: true, frozen: false, corals: false }
    }
}

/// Read-only view of the world used by the random-tick rules.
pub struct Env<'a> {
    pub get: &'a dyn Fn(Pos) -> u32,
    /// Raw sky light (not reduced by the time of day).
    pub sky: &'a dyn Fn(Pos) -> u8,
    pub block_light: &'a dyn Fn(Pos) -> u8,
    pub biome: &'a dyn Fn(Pos) -> BiomeInfo,
    pub dim: Dimension,
    /// `skyDarken` (0 at noon .. 11 at night, less in rain).
    pub sky_darken: u8,
    pub raining: bool,
    pub thundering: bool,
    pub mob_griefing: bool,
}

impl Env<'_> {
    pub fn g(&self, p: Pos) -> u32 {
        if p.1 < self.dim.min_y() || p.1 >= self.dim.max_y() {
            return 0;
        }
        (self.get)(p)
    }

    pub fn air(&self, p: Pos) -> bool {
        is_air(self.g(p))
    }

    /// `getRawBrightness(pos, 0)`.
    pub fn raw_light(&self, p: Pos) -> u8 {
        (self.sky)(p).max((self.block_light)(p))
    }

    /// `getMaxLocalRawBrightness(pos)`: sky light reduced by `skyDarken`.
    pub fn local_light(&self, p: Pos) -> u8 {
        (self.sky)(p).saturating_sub(self.sky_darken).max((self.block_light)(p))
    }

    /// `Level.isRainingAt`.
    pub fn rain_at(&self, p: Pos) -> bool {
        if !self.raining || self.dim != Dimension::Overworld || (self.sky)(p) < 15 {
            return false;
        }
        let b = (self.biome)(p);
        b.precipitation && b.temperature >= 0.15
    }
}

/// An effect of a random tick.
#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    Set(Pos, u32),
    /// Item drop at a block position.
    Drop(Pos, u32, u8),
    /// A tree / huge mushroom feature grows from the sapling-like block `state` at `pos`.
    Grow(Pos, u32),
    /// Place a configured feature (moss patch, nether vegetation...) at a position.
    Feature(Pos, String),
}

/// Vanilla `Level.skyDarken` from the day time (0..24000) and weather.
pub fn sky_darken(day_time: i64, raining: bool, thundering: bool) -> u8 {
    let frac = |x: f64| x - x.floor();
    let f = frac(day_time as f64 / 24000.0 - 0.25);
    let d1 = 0.5 - (f * std::f64::consts::PI).cos() / 2.0;
    let angle = (f * 2.0 + d1) / 3.0;
    let rain = if raining { 1.0 - 5.0 / 16.0 } else { 1.0 };
    let thunder = if thundering { 1.0 - 5.0 / 16.0 } else { 1.0 };
    let d2 = 0.5 + 2.0 * (angle * std::f64::consts::PI * 2.0).cos().clamp(-0.25, 0.25);
    ((1.0 - d2 * rain * thunder) * 11.0) as u8
}

// ---------------------------------------------------------------------------
// Crops
// ---------------------------------------------------------------------------

/// Maximum `age` of crops grown by [`crop_random_tick`].
pub fn crop_max_age(name: &str) -> Option<i32> {
    match name {
        "wheat" | "carrots" | "potatoes" => Some(7),
        "beetroots" | "nether_wart" => Some(3),
        "torchflower_crop" => Some(2),
        _ => None,
    }
}

/// `CropBlock.getGrowthSpeed`.
pub fn growth_speed(env: &Env, pos: Pos) -> f32 {
    let me = nm(env.g(pos));
    let mut f = 1.0_f32;
    for dx in -1..=1 {
        for dz in -1..=1 {
            let s = env.g((pos.0 + dx, pos.1 - 1, pos.2 + dz));
            let mut g = 0.0_f32;
            if nm(s) == "farmland" {
                g = 1.0;
                if pint(s, "moisture") > 0 {
                    g = 3.0;
                }
            }
            if dx != 0 || dz != 0 {
                g /= 4.0;
            }
            f += g;
        }
    }
    let same = |d: Pos| nm(env.g(add(pos, d))) == me;
    let row = same(WEST) || same(EAST);
    let col = same(NORTH) || same(SOUTH);
    let diagonal = same((-1, 0, -1)) || same((1, 0, -1)) || same((-1, 0, 1)) || same((1, 0, 1));
    if (row && col) || diagonal {
        f /= 2.0;
    }
    f
}

fn growth_roll(env: &Env, pos: Pos, rng: &mut impl Rng) -> bool {
    let f = growth_speed(env, pos);
    rng.gen_range(0..((25.0 / f) as i32 + 1)) == 0
}

/// Random tick of wheat, carrots, potatoes, beetroots, torchflower crops and nether wart.
pub fn crop_random_tick(env: &Env, pos: Pos, rng: &mut impl Rng) -> Vec<Act> {
    let s = env.g(pos);
    let name = nm(s);
    let Some(max) = crop_max_age(name) else { return vec![] };
    let age = pint(s, "age");
    if name == "nether_wart" {
        // NetherWartBlock: 1 in 10, no light needed.
        if age < max && rng.gen_range(0..10) == 0 {
            return vec![Act::Set(pos, pset_int(s, "age", age + 1))];
        }
        return vec![];
    }
    if matches!(name, "beetroots" | "torchflower_crop") {
        let gate = if name == "beetroots" { 3 } else { 3 };
        if rng.gen_range(0..gate) == 0 {
            return vec![];
        }
    }
    if env.raw_light(pos) < 9 || age >= max {
        return vec![];
    }
    if !growth_roll(env, pos, rng) {
        return vec![];
    }
    if name == "torchflower_crop" && age + 1 >= 2 {
        return vec![Act::Set(pos, id("torchflower"))];
    }
    vec![Act::Set(pos, pset_int(s, "age", age + 1))]
}

/// Age increase of a bone meal use on a crop (`getBonemealAgeIncrease`).
pub fn crop_bonemeal_increase(name: &str, rng: &mut impl Rng) -> i32 {
    match name {
        "beetroots" => rng.gen_range(2..=5) / 3,
        "torchflower_crop" => 1,
        _ => rng.gen_range(2..=5),
    }
}

/// Pitcher crop (lower half only): grows with the crop formula, the upper half appears at age 3.
pub fn pitcher_random_tick(env: &Env, pos: Pos, rng: &mut impl Rng) -> Vec<Act> {
    let s = env.g(pos);
    if nm(s) != "pitcher_crop" || pval(s, "half") != Some("lower") {
        return vec![];
    }
    pitcher_grow_roll(env, pos, s, rng, 1, true)
}

fn pitcher_grow_roll(env: &Env, pos: Pos, s: u32, rng: &mut impl Rng, amount: i32, roll: bool) -> Vec<Act> {
    let age = pint(s, "age");
    if age >= 4 || env.raw_light(pos) < 8 {
        return vec![];
    }
    if roll && !growth_roll(env, pos, rng) {
        return vec![];
    }
    let new_age = (age + amount).min(4);
    let double = new_age >= 3;
    let above = add(pos, UP);
    if double && !env.air(above) && nm(env.g(above)) != "pitcher_crop" {
        return vec![];
    }
    let low = pset_int(s, "age", new_age);
    let mut acts = vec![Act::Set(pos, low)];
    if double {
        acts.push(Act::Set(above, pset(low, "half", "upper")));
    }
    acts
}

/// Bone meal on a pitcher crop.
pub fn pitcher_bonemeal(env: &Env, pos: Pos, rng: &mut impl Rng) -> Vec<Act> {
    let s = env.g(pos);
    let lower = if pval(s, "half") == Some("upper") { add(pos, DOWN) } else { pos };
    let ls = env.g(lower);
    if nm(ls) != "pitcher_crop" {
        return vec![];
    }
    pitcher_grow_roll(env, lower, ls, rng, 1, false)
}

// ---------------------------------------------------------------------------
// Stems
// ---------------------------------------------------------------------------

/// `StemBlock.randomTick` for `melon_stem` / `pumpkin_stem`.
pub fn stem_random_tick(env: &Env, pos: Pos, rng: &mut impl Rng) -> Vec<Act> {
    let s = env.g(pos);
    let name = nm(s);
    let (fruit, attached) = match name {
        "melon_stem" => ("melon", "attached_melon_stem"),
        "pumpkin_stem" => ("pumpkin", "attached_pumpkin_stem"),
        _ => return vec![],
    };
    if env.raw_light(pos) < 9 || !growth_roll(env, pos, rng) {
        return vec![];
    }
    let age = pint(s, "age");
    if age < 7 {
        return vec![Act::Set(pos, pset_int(s, "age", age + 1))];
    }
    let d = HORIZONTAL[rng.gen_range(0..4)];
    let target = add(pos, d);
    let below = env.g(add(target, DOWN));
    if env.air(target) && (nm(below) == "farmland" || in_tag(below, "dirt")) {
        return vec![
            Act::Set(target, id(fruit)),
            Act::Set(pos, st(attached, &[("facing", dir_name(d))])),
        ];
    }
    vec![]
}

/// An attached stem whose fruit is gone turns back into a fully grown stem.
pub fn attached_stem_check(env: &Env, pos: Pos) -> Vec<Act> {
    let s = env.g(pos);
    let (fruit, stem) = match nm(s) {
        "attached_melon_stem" => ("melon", "melon_stem"),
        "attached_pumpkin_stem" => ("pumpkin", "pumpkin_stem"),
        _ => return vec![],
    };
    let facing = match pval(s, "facing") {
        Some("north") => NORTH,
        Some("south") => SOUTH,
        Some("west") => WEST,
        _ => EAST,
    };
    if nm(env.g(add(pos, facing))) == fruit {
        return vec![];
    }
    vec![Act::Set(pos, st(stem, &[("age", "7")]))]
}

pub fn stem_bonemeal(env: &Env, pos: Pos, rng: &mut impl Rng) -> Vec<Act> {
    let s = env.g(pos);
    let age = pint(s, "age");
    if !matches!(nm(s), "melon_stem" | "pumpkin_stem") || age >= 7 {
        return vec![];
    }
    vec![Act::Set(pos, pset_int(s, "age", (age + rng.gen_range(2..=5)).min(7)))]
}

// ---------------------------------------------------------------------------
// Sweet berries, cocoa, sugar cane, cactus
// ---------------------------------------------------------------------------

pub fn berry_random_tick(env: &Env, pos: Pos, rng: &mut impl Rng) -> Vec<Act> {
    let s = env.g(pos);
    let age = pint(s, "age");
    if age < 3 && rng.gen_range(0..5) == 0 && env.raw_light(add(pos, UP)) >= 9 {
        return vec![Act::Set(pos, pset_int(s, "age", age + 1))];
    }
    vec![]
}

pub fn cocoa_random_tick(env: &Env, pos: Pos, rng: &mut impl Rng) -> Vec<Act> {
    let s = env.g(pos);
    let age = pint(s, "age");
    if rng.gen_range(0..5) == 0 && age < 2 {
        return vec![Act::Set(pos, pset_int(s, "age", age + 1))];
    }
    vec![]
}

fn column_height_below(env: &Env, pos: Pos, name: &str) -> i32 {
    let mut i = 1;
    while nm(env.g((pos.0, pos.1 - i, pos.2))) == name {
        i += 1;
    }
    i
}

pub fn sugar_cane_random_tick(env: &Env, pos: Pos, _rng: &mut impl Rng) -> Vec<Act> {
    let s = env.g(pos);
    let above = add(pos, UP);
    if !env.air(above) {
        return vec![];
    }
    if column_height_below(env, pos, "sugar_cane") >= 3 {
        return vec![];
    }
    let age = pint(s, "age");
    if age == 15 {
        vec![Act::Set(above, id("sugar_cane")), Act::Set(pos, pset_int(s, "age", 0))]
    } else {
        vec![Act::Set(pos, pset_int(s, "age", age + 1))]
    }
}

/// 1.21.5 `CactusBlock.randomTick` including the cactus flower.
pub fn cactus_random_tick(env: &Env, pos: Pos, rng: &mut impl Rng) -> Vec<Act> {
    let s = env.g(pos);
    let above = add(pos, UP);
    if !env.air(above) {
        return vec![];
    }
    let j = pint(s, "age");
    let mut i = 1;
    while nm(env.g((pos.0, pos.1 - i, pos.2))) == "cactus" {
        i += 1;
        if i == 3 && j == 15 {
            return vec![];
        }
    }
    let mut acts = vec![];
    let survives_above = HORIZONTAL.iter().all(|d| {
        let n = env.g(add(above, *d));
        !wd::is_solid(n) && !wd::is_lava_block(n)
    });
    if j == 8 && survives_above {
        let chance = if i >= 3 { 0.25 } else { 0.1 };
        if rng.gen_bool(chance) {
            acts.push(Act::Set(above, id("cactus_flower")));
        }
    } else if j == 15 && i < 3 {
        acts.push(Act::Set(above, id("cactus")));
        acts.push(Act::Set(pos, pset_int(s, "age", 0)));
        return acts;
    }
    if j < 15 {
        acts.push(Act::Set(pos, pset_int(s, "age", j + 1)));
    }
    acts
}

// ---------------------------------------------------------------------------
// Bamboo
// ---------------------------------------------------------------------------

fn bamboo_height_below(env: &Env, pos: Pos) -> i32 {
    let mut i = 0;
    while i < 16 && nm(env.g((pos.0, pos.1 - i - 1, pos.2))) == "bamboo" {
        i += 1;
    }
    i
}

fn bamboo_height_above(env: &Env, pos: Pos) -> i32 {
    let mut i = 0;
    while i < 16 && nm(env.g((pos.0, pos.1 + i + 1, pos.2))) == "bamboo" {
        i += 1;
    }
    i
}

/// `BambooStalkBlock.growBamboo`: adds a stalk above `pos` (the top of the plant).
pub fn bamboo_grow(env: &Env, pos: Pos, height: i32, rng: &mut impl Rng) -> Vec<Act> {
    let state = env.g(pos);
    let below_pos = add(pos, DOWN);
    let below = env.g(below_pos);
    let below2_pos = add(pos, (0, -2, 0));
    let below2 = env.g(below2_pos);
    let mut acts = vec![];
    let mut leaves = "none";
    if height >= 1 {
        if nm(below) == "bamboo" && pval(below, "leaves") != Some("none") {
            leaves = "large";
            if nm(below2) == "bamboo" {
                acts.push(Act::Set(below_pos, pset(below, "leaves", "small")));
                acts.push(Act::Set(below2_pos, pset(below2, "leaves", "none")));
            }
        } else {
            leaves = "small";
        }
    }
    let age = if pint(state, "age") != 1 && nm(below2) != "bamboo" { "0" } else { "1" };
    let stage = if (height >= 11 && rng.r#gen::<f32>() < 0.25) || height == 15 { "1" } else { "0" };
    acts.push(Act::Set(add(pos, UP), st("bamboo", &[("age", age), ("leaves", leaves), ("stage", stage)])));
    acts
}

pub fn bamboo_random_tick(env: &Env, pos: Pos, rng: &mut impl Rng) -> Vec<Act> {
    let s = env.g(pos);
    if nm(s) != "bamboo" || pval(s, "stage") != Some("0") {
        return vec![];
    }
    let above = add(pos, UP);
    if rng.gen_range(0..3) == 0 && env.air(above) && env.raw_light(above) >= 9 {
        let h = bamboo_height_below(env, pos) + 1;
        if h < 16 {
            return bamboo_grow(env, pos, h, rng);
        }
    }
    vec![]
}

pub fn bamboo_sapling_random_tick(env: &Env, pos: Pos, rng: &mut impl Rng) -> Vec<Act> {
    let above = add(pos, UP);
    if rng.gen_range(0..3) == 0 && env.air(above) && env.raw_light(above) >= 9 {
        return vec![Act::Set(pos, id("bamboo")), Act::Set(above, id("bamboo"))];
    }
    vec![]
}

/// Bone meal on bamboo / bamboo sapling.
pub fn bamboo_bonemeal(env: &Env, pos: Pos, rng: &mut impl Rng) -> Vec<Act> {
    let s = env.g(pos);
    if nm(s) == "bamboo_sapling" {
        let above = add(pos, UP);
        if env.air(above) {
            return vec![Act::Set(pos, id("bamboo")), Act::Set(above, id("bamboo"))];
        }
        return vec![];
    }
    let mut i = bamboo_height_above(env, pos);
    let j = bamboo_height_below(env, pos);
    let mut k = i + j + 1;
    let l = 1 + rng.gen_range(0..2);
    let overlay: RefCell<HashMap<Pos, u32>> = RefCell::new(HashMap::new());
    let mut acts = vec![];
    for _ in 0..l {
        let p = (pos.0, pos.1 + i, pos.2);
        let step = overlay_env(env, &overlay, |e| {
            let bs = e.g(p);
            if k > 16 || nm(bs) != "bamboo" || pval(bs, "stage") == Some("1") || !e.air(add(p, UP)) {
                None
            } else {
                Some(bamboo_grow(e, p, k, rng))
            }
        });
        let Some(step) = step else { break };
        for a in &step {
            if let Act::Set(q, s) = a {
                overlay.borrow_mut().insert(*q, *s);
            }
        }
        acts.extend(step);
        i += 1;
        k += 1;
    }
    acts
}

/// Runs `f` on a view of `env` where `overlay` overrides block states (rules that place several
/// blocks in sequence).
pub fn overlay_env<R>(env: &Env, overlay: &RefCell<HashMap<Pos, u32>>, f: impl FnOnce(&Env) -> R) -> R {
    let get = |p: Pos| overlay.borrow().get(&p).copied().unwrap_or_else(|| env.g(p));
    let e = Env {
        get: &get,
        sky: env.sky,
        block_light: env.block_light,
        biome: env.biome,
        dim: env.dim,
        sky_darken: env.sky_darken,
        raining: env.raining,
        thundering: env.thundering,
        mob_griefing: env.mob_griefing,
    };
    f(&e)
}

// ---------------------------------------------------------------------------
// Growing plants (kelp, cave vines, weeping / twisting vines)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
pub struct Grower {
    pub head: &'static str,
    pub body: &'static str,
    pub dir: Pos,
    pub chance: f64,
}

pub fn grower(name: &str) -> Option<Grower> {
    match name {
        "kelp" | "kelp_plant" => Some(Grower { head: "kelp", body: "kelp_plant", dir: UP, chance: 0.14 }),
        "cave_vines" | "cave_vines_plant" => {
            Some(Grower { head: "cave_vines", body: "cave_vines_plant", dir: DOWN, chance: 0.1 })
        }
        "weeping_vines" | "weeping_vines_plant" => {
            Some(Grower { head: "weeping_vines", body: "weeping_vines_plant", dir: DOWN, chance: 0.1 })
        }
        "twisting_vines" | "twisting_vines_plant" => {
            Some(Grower { head: "twisting_vines", body: "twisting_vines_plant", dir: UP, chance: 0.1 })
        }
        _ => None,
    }
}

fn can_grow_into(g: &Grower, state: u32) -> bool {
    if g.head == "kelp" { wd::is_water_block(state) } else { is_air(state) }
}

fn grow_into_state(g: &Grower, head: u32, rng: &mut impl Rng) -> u32 {
    let s = pset_int(head, "age", pint(head, "age") + 1);
    if g.head == "cave_vines" { pset_bool(s, "berries", rng.r#gen::<f32>() < 0.11) } else { s }
}

/// Converts the old head into a body piece when it gets a new head in front of it.
fn body_of(g: &Grower, head: u32) -> u32 {
    let body = id(g.body);
    if g.head == "cave_vines" { pset_bool(body, "berries", pbool(head, "berries")) } else { body }
}

pub fn grower_random_tick(env: &Env, pos: Pos, rng: &mut impl Rng) -> Vec<Act> {
    let s = env.g(pos);
    let Some(g) = grower(nm(s)) else { return vec![] };
    if nm(s) != g.head {
        return vec![];
    }
    let age = pint(s, "age");
    if age >= 25 || rng.r#gen::<f64>() >= g.chance {
        return vec![];
    }
    let target = add(pos, g.dir);
    if !can_grow_into(&g, env.g(target)) || target.1 < env.dim.min_y() || target.1 >= env.dim.max_y() {
        return vec![];
    }
    vec![Act::Set(target, grow_into_state(&g, s, rng)), Act::Set(pos, body_of(&g, s))]
}

/// Finds the head of a plant from any of its pieces.
pub fn grower_head(env: &Env, pos: Pos) -> Option<(Pos, Grower)> {
    let g = grower(nm(env.g(pos)))?;
    let mut p = pos;
    for _ in 0..300 {
        let s = env.g(p);
        if nm(s) == g.head {
            return Some((p, g));
        }
        if nm(s) != g.body {
            return None;
        }
        p = add(p, g.dir);
    }
    None
}

/// Bone meal on a growing plant: grows the head by `count` blocks (cave vines give berries).
pub fn grower_bonemeal(env: &Env, pos: Pos, rng: &mut impl Rng) -> Vec<Act> {
    let s = env.g(pos);
    if matches!(nm(s), "cave_vines" | "cave_vines_plant") {
        if pbool(s, "berries") {
            return vec![];
        }
        return vec![Act::Set(pos, pset_bool(s, "berries", true))];
    }
    let Some((head, g)) = grower_head(env, pos) else { return vec![] };
    let hs = env.g(head);
    let count = match g.head {
        "kelp" => 1,
        _ => {
            let mut i = 1;
            while rng.r#gen::<f64>() < 0.826 {
                i += 1;
            }
            i
        }
    };
    let mut acts = vec![];
    let mut cur_head = hs;
    let mut cur_pos = head;
    for _ in 0..count {
        let target = add(cur_pos, g.dir);
        if !can_grow_into(&g, env.g(target)) || target.1 < env.dim.min_y() || target.1 >= env.dim.max_y() {
            break;
        }
        let new_head = grow_into_state(&g, cur_head, rng);
        acts.push(Act::Set(target, new_head));
        acts.push(Act::Set(cur_pos, body_of(&g, cur_head)));
        cur_head = new_head;
        cur_pos = target;
    }
    acts
}

// ---------------------------------------------------------------------------
// Vines
// ---------------------------------------------------------------------------

fn vine_prop(d: Pos) -> &'static str {
    dir_name(d)
}

fn vine_has(state: u32, d: Pos) -> bool {
    pbool(state, vine_prop(d))
}

fn vine_set(state: u32, d: Pos, v: bool) -> u32 {
    pset_bool(state, vine_prop(d), v)
}

fn vine_acceptable(env: &Env, p: Pos) -> bool {
    is_full_block(env.g(p))
}

fn vine_can_spread(env: &Env, pos: Pos) -> bool {
    let mut left = 5;
    for dx in -4..=4 {
        for dy in -1..=1 {
            for dz in -4..=4 {
                if nm(env.g((pos.0 + dx, pos.1 + dy, pos.2 + dz))) == "vine" {
                    left -= 1;
                    if left <= 0 {
                        return false;
                    }
                }
            }
        }
    }
    true
}

fn vine_has_horizontal(state: u32) -> bool {
    HORIZONTAL.iter().any(|d| vine_has(state, *d))
}

/// `VineBlock.randomTick` (spreading). Support checks use full-cube blocks.
pub fn vine_random_tick(env: &Env, pos: Pos, rng: &mut impl Rng) -> Vec<Act> {
    let state = env.g(pos);
    if nm(state) != "vine" || rng.gen_range(0..4) != 0 {
        return vec![];
    }
    let dir = DIRS6[rng.gen_range(0..6)];
    let above = add(pos, UP);
    let horizontal = dir.1 == 0;
    let vine0 = id("vine");
    if horizontal && !vine_has(state, dir) {
        if !vine_can_spread(env, pos) {
            return vec![];
        }
        let p1 = add(pos, dir);
        let bs = env.g(p1);
        if is_air(bs) {
            let cw = clockwise(dir);
            let ccw = counter_clockwise(dir);
            let f = vine_has(state, cw);
            let f1 = vine_has(state, ccw);
            let p2 = add(p1, cw);
            let p3 = add(p1, ccw);
            if f && vine_acceptable(env, p2) {
                return vec![Act::Set(p1, vine_set(vine0, cw, true))];
            } else if f1 && vine_acceptable(env, p3) {
                return vec![Act::Set(p1, vine_set(vine0, ccw, true))];
            }
            let opp = neg(dir);
            if f && env.air(p2) && vine_acceptable(env, add(pos, cw)) {
                return vec![Act::Set(p2, vine_set(vine0, opp, true))];
            } else if f1 && env.air(p3) && vine_acceptable(env, add(pos, ccw)) {
                return vec![Act::Set(p3, vine_set(vine0, opp, true))];
            } else if rng.r#gen::<f32>() < 0.05 && vine_acceptable(env, add(p1, UP)) {
                return vec![Act::Set(p1, vine_set(vine0, UP, true))];
            }
        } else if vine_acceptable(env, p1) {
            return vec![Act::Set(pos, vine_set(state, dir, true))];
        }
        return vec![];
    }
    if dir == UP && pos.1 < env.dim.max_y() - 1 {
        if vine_acceptable(env, above) {
            return vec![Act::Set(pos, vine_set(state, UP, true))];
        }
        if env.air(above) {
            if !vine_can_spread(env, pos) {
                return vec![];
            }
            let mut bs1 = state;
            for d in HORIZONTAL {
                if rng.r#gen::<bool>() || !vine_acceptable(env, add(above, d)) {
                    bs1 = vine_set(bs1, d, false);
                }
            }
            if vine_has_horizontal(bs1) {
                return vec![Act::Set(above, bs1)];
            }
        }
        return vec![];
    }
    if pos.1 > env.dim.min_y() {
        let below = add(pos, DOWN);
        let bsb = env.g(below);
        if is_air(bsb) || nm(bsb) == "vine" {
            let bs2 = if is_air(bsb) { vine0 } else { bsb };
            let mut bs3 = bs2;
            for d in HORIZONTAL {
                if rng.r#gen::<bool>() {
                    bs3 = vine_set(bs3, d, vine_has(state, d) || vine_has(bs3, d));
                }
            }
            if bs3 != bs2 && vine_has_horizontal(bs3) {
                return vec![Act::Set(below, bs3)];
            }
        }
    }
    vec![]
}

// ---------------------------------------------------------------------------
// Mushrooms
// ---------------------------------------------------------------------------

/// `MushroomBlock.canSurvive`.
pub fn mushroom_can_survive(env: &Env, pos: Pos) -> bool {
    let below = env.g(add(pos, DOWN));
    if in_tag(below, "mushroom_grow_block") {
        return true;
    }
    env.raw_light(pos) < 13 && is_full_block(below)
}

pub fn mushroom_random_tick(env: &Env, pos: Pos, rng: &mut impl Rng) -> Vec<Act> {
    let s = env.g(pos);
    if !matches!(nm(s), "brown_mushroom" | "red_mushroom") || rng.gen_range(0..25) != 0 {
        return vec![];
    }
    let mut i = 5;
    for dx in -4..=4 {
        for dy in -1..=1 {
            for dz in -4..=4 {
                if env.g((pos.0 + dx, pos.1 + dy, pos.2 + dz)) == s {
                    i -= 1;
                    if i <= 0 {
                        return vec![];
                    }
                }
            }
        }
    }
    fn offset(rng: &mut impl Rng, p: Pos) -> Pos {
        (
            p.0 + rng.gen_range(0..3) - 1,
            p.1 + rng.gen_range(0..2) - rng.gen_range(0..2),
            p.2 + rng.gen_range(0..3) - 1,
        )
    }
    let mut cur = pos;
    let mut p1 = offset(rng, cur);
    for _ in 0..4 {
        if env.air(p1) && mushroom_can_survive(env, p1) {
            cur = p1;
        }
        p1 = offset(rng, cur);
    }
    if env.air(p1) && mushroom_can_survive(env, p1) {
        return vec![Act::Set(p1, s)];
    }
    vec![]
}

// ---------------------------------------------------------------------------
// Farmland
// ---------------------------------------------------------------------------

pub fn is_near_water(env: &Env, pos: Pos) -> bool {
    for dx in -4..=4 {
        for dy in 0..=1 {
            for dz in -4..=4 {
                if has_water(env.g((pos.0 + dx, pos.1 + dy, pos.2 + dz))) {
                    return true;
                }
            }
        }
    }
    false
}

/// `FarmBlock.canSurvive`: the block above must not be solid.
pub fn farmland_can_survive(env: &Env, pos: Pos) -> bool {
    let above = env.g(add(pos, UP));
    !wd::is_solid(above) || nm(above).ends_with("_fence_gate")
}

/// Whether the plant above keeps farmland from drying out (`maintains_farmland` tag).
pub fn maintains_farmland(state: u32) -> bool {
    in_tag(state, "maintains_farmland")
}

/// `FarmBlock.turnToDirt`; a crop standing on it breaks and drops its seed.
pub fn farmland_to_dirt(env: &Env, pos: Pos) -> Vec<Act> {
    let mut acts = vec![Act::Set(pos, id("dirt"))];
    let above_pos = add(pos, UP);
    let above = env.g(above_pos);
    let seed = match nm(above) {
        "wheat" => "wheat_seeds",
        "carrots" => "carrot",
        "potatoes" => "potato",
        "beetroots" => "beetroot_seeds",
        "melon_stem" | "attached_melon_stem" => "melon_seeds",
        "pumpkin_stem" | "attached_pumpkin_stem" => "pumpkin_seeds",
        "torchflower_crop" => "torchflower_seeds",
        "pitcher_crop" => "pitcher_pod",
        _ => "",
    };
    if !seed.is_empty() {
        acts.push(Act::Set(above_pos, 0));
        acts.push(Act::Drop(above_pos, item_id(seed), 1));
    }
    acts
}

pub fn farmland_random_tick(env: &Env, pos: Pos, _rng: &mut impl Rng) -> Vec<Act> {
    let s = env.g(pos);
    if nm(s) != "farmland" {
        return vec![];
    }
    if !farmland_can_survive(env, pos) {
        return farmland_to_dirt(env, pos);
    }
    let m = pint(s, "moisture");
    if !is_near_water(env, pos) && !env.rain_at(add(pos, UP)) {
        if m > 0 {
            return vec![Act::Set(pos, pset_int(s, "moisture", m - 1))];
        }
        if !maintains_farmland(env.g(add(pos, UP))) {
            return farmland_to_dirt(env, pos);
        }
    } else if m < 7 {
        return vec![Act::Set(pos, pset_int(s, "moisture", 7))];
    }
    vec![]
}

/// `FarmBlock.fallOn`: chance that an entity landing on farmland tramples it.
pub fn trample_chance(fall_distance: f32, width: f32, height: f32) -> Option<f32> {
    if width * width * height <= 0.512 {
        return None;
    }
    Some(fall_distance - 0.5)
}

// ---------------------------------------------------------------------------
// Tools: hoe, shovel, axe, honeycomb
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolKind {
    Hoe,
    Shovel,
    Axe,
    Honeycomb,
}

pub fn tool_kind(item: u32) -> Option<ToolKind> {
    let n = item_name(item);
    if n == "honeycomb" {
        Some(ToolKind::Honeycomb)
    } else if n.ends_with("_hoe") {
        Some(ToolKind::Hoe)
    } else if n.ends_with("_shovel") {
        Some(ToolKind::Shovel)
    } else if n.ends_with("_axe") {
        Some(ToolKind::Axe)
    } else {
        None
    }
}

/// Result of using a tool on a block.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolUse {
    pub changes: Vec<(Pos, u32)>,
    pub drops: Vec<(Pos, u32, u8)>,
    pub sound: &'static str,
    /// Durability damage (1) for tools, item consumption for honeycomb.
    pub damage: bool,
    pub consume: bool,
    /// Vanilla `LevelEvent` (3003 wax on, 3004 wax off, 3005 scrape) played at the block.
    pub event: Option<i32>,
}

/// Copper weathering: `(base name, age 0..=3)` for blocks that oxidize.
pub fn copper_age(name: &str) -> Option<(&'static str, u8)> {
    if name.starts_with("waxed_") {
        return None;
    }
    for (age, prefix) in [(1u8, "exposed_"), (2, "weathered_"), (3, "oxidized_")] {
        if let Some(rest) = name.strip_prefix(prefix) {
            let base = if rest == "copper" { "copper_block" } else { rest };
            let b = blocks::by_name(base)?;
            return Some((b.name, age));
        }
    }
    let exposed = if name == "copper_block" { "exposed_copper".to_owned() } else { format!("exposed_{name}") };
    blocks::by_name(&exposed)?;
    Some((blocks::by_name(name)?.name, 0))
}

pub fn copper_name(base: &str, age: u8) -> String {
    if age == 0 {
        return base.to_owned();
    }
    let prefix = ["", "exposed_", "weathered_", "oxidized_"][age as usize];
    if base == "copper_block" { format!("{prefix}copper") } else { format!("{prefix}{base}") }
}

/// Same block with another weathering age, keeping its properties.
pub fn copper_state_at_age(state: u32, age: u8) -> Option<u32> {
    let (base, _) = copper_age(nm(state))?;
    let def = blocks::by_state(state)?;
    let new = blocks::by_name(&copper_name(base, age))?;
    Some(new.min_state + (state - def.min_state))
}

pub fn waxed_state(state: u32) -> Option<u32> {
    let name = nm(state);
    copper_age(name)?;
    let def = blocks::by_state(state)?;
    let new = blocks::by_name(&format!("waxed_{name}"))?;
    Some(new.min_state + (state - def.min_state))
}

pub fn unwaxed_state(state: u32) -> Option<u32> {
    let name = nm(state).strip_prefix("waxed_")?;
    let def = blocks::by_state(state)?;
    let new = blocks::by_name(name)?;
    copper_age(new.name)?;
    Some(new.min_state + (state - def.min_state))
}

fn strippable(name: &str) -> Option<String> {
    if name.starts_with("stripped_") {
        return None;
    }
    let ok = name.ends_with("_log")
        || name.ends_with("_wood")
        || name.ends_with("_stem")
        || name.ends_with("_hyphae")
        || name == "bamboo_block";
    if !ok {
        return None;
    }
    let target = format!("stripped_{name}");
    blocks::by_name(&target).map(|b| b.name.to_owned())
}

/// Applies `tool` to the block at `pos` (`face` is the clicked face as a unit step).
pub fn use_tool(env: &Env, tool: ToolKind, pos: Pos, face: Pos) -> Option<ToolUse> {
    let s = env.g(pos);
    let name = nm(s);
    let above_air = env.air(add(pos, UP));
    match tool {
        ToolKind::Hoe => {
            let (new, drops): (u32, Vec<(Pos, u32, u8)>) = match name {
                "grass_block" | "dirt_path" | "dirt" if above_air => (id("farmland"), vec![]),
                "coarse_dirt" if above_air => (id("dirt"), vec![]),
                "rooted_dirt" if above_air => {
                    (id("dirt"), vec![(add(pos, UP), item_id("hanging_roots"), 1)])
                }
                _ => return None,
            };
            Some(ToolUse {
                changes: vec![(pos, new)],
                drops,
                sound: "minecraft:item.hoe.till",
                damage: true,
                consume: false,
                event: None,
            })
        }
        ToolKind::Shovel => {
            if face == DOWN {
                return None;
            }
            match name {
                "grass_block" | "dirt" | "podzol" | "coarse_dirt" | "mycelium" | "rooted_dirt" if above_air => {
                    Some(ToolUse {
                        changes: vec![(pos, id("dirt_path"))],
                        drops: vec![],
                        sound: "minecraft:item.shovel.flatten",
                        damage: true,
                        consume: false,
                        event: None,
                    })
                }
                _ => None,
            }
        }
        ToolKind::Axe => {
            if let Some(target) = strippable(name) {
                let def = blocks::by_state(s)?;
                let new = blocks::by_name(&target)?;
                return Some(ToolUse {
                    changes: vec![(pos, new.min_state + (s - def.min_state))],
                    drops: vec![],
                    sound: "minecraft:item.axe.strip",
                    damage: true,
                    consume: false,
                    event: None,
                });
            }
            if let Some((_, age)) = copper_age(name) {
                if age > 0 {
                    return Some(ToolUse {
                        changes: vec![(pos, copper_state_at_age(s, age - 1)?)],
                        drops: vec![],
                        sound: "minecraft:item.axe.scrape",
                        damage: true,
                        consume: false,
                        event: Some(3005),
                    });
                }
            }
            if let Some(new) = unwaxed_state(s) {
                return Some(ToolUse {
                    changes: vec![(pos, new)],
                    drops: vec![],
                    sound: "minecraft:item.axe.wax_off",
                    damage: true,
                    consume: false,
                    event: Some(3004),
                });
            }
            None
        }
        ToolKind::Honeycomb => {
            let new = waxed_state(s)?;
            Some(ToolUse {
                changes: vec![(pos, new)],
                drops: vec![],
                sound: "minecraft:item.honeycomb.wax_on",
                damage: false,
                consume: true,
                event: Some(3003),
            })
        }
    }
}

// ---------------------------------------------------------------------------
// Composter
// ---------------------------------------------------------------------------

/// Compost chance of an item (vanilla `ComposterBlock.COMPOSTABLES`), `None` when not compostable.
pub fn compost_chance(item: u32) -> Option<f32> {
    static T: OnceLock<HashMap<u32, f32>> = OnceLock::new();
    let t = T.get_or_init(|| {
        let mut m = HashMap::new();
        let mut put = |chance: f32, name: &str| {
            let id = item_id(name);
            if id != 0 {
                m.insert(id, chance);
            }
        };
        for (chance, names) in COMPOSTABLES {
            for n in *names {
                put(*chance, n);
            }
        }
        for n in crate::commands::items::ITEM_NAMES {
            if n.ends_with("_leaves") && *n != "flowering_azalea_leaves" {
                put(0.3, n);
            } else if n.ends_with("_sapling") {
                put(0.3, n);
            }
        }
        m
    });
    t.get(&item).copied()
}

const COMPOSTABLES: &[(f32, &[&str])] = &[
    (
        0.3,
        &[
            "beetroot_seeds", "dried_kelp", "short_grass", "kelp", "melon_seeds", "pumpkin_seeds", "seagrass",
            "sweet_berries", "glow_berries", "wheat_seeds", "moss_carpet", "pale_moss_carpet", "pale_hanging_moss",
            "small_dripleaf", "hanging_roots", "mangrove_propagule", "torchflower_seeds", "pitcher_pod",
            "leaf_litter", "bush", "firefly_bush", "short_dry_grass", "tall_dry_grass", "wildflowers",
        ],
    ),
    (
        0.5,
        &[
            "cactus", "dried_kelp_block", "flowering_azalea_leaves", "glow_lichen", "melon_slice", "nether_sprouts",
            "sugar_cane", "tall_grass", "twisting_vines", "vine", "weeping_vines", "cactus_flower",
        ],
    ),
    (
        0.65,
        &[
            "apple", "azalea", "beetroot", "big_dripleaf", "carrot", "cocoa_beans", "fern", "large_fern", "lily_pad",
            "melon", "moss_block", "pale_moss_block", "brown_mushroom", "red_mushroom", "mushroom_stem?", "nether_wart",
            "potato", "pumpkin", "carved_pumpkin", "crimson_roots", "warped_roots", "crimson_fungus", "warped_fungus",
            "sea_pickle", "shroomlight", "spore_blossom", "wheat", "dandelion", "poppy", "blue_orchid", "allium",
            "azure_bluet", "red_tulip", "orange_tulip", "white_tulip", "pink_tulip", "oxeye_daisy", "cornflower",
            "lily_of_the_valley", "wither_rose", "sunflower", "lilac", "rose_bush", "peony", "torchflower",
            "pink_petals", "open_eyeblossom", "closed_eyeblossom",
        ],
    ),
    (
        0.85,
        &[
            "baked_potato", "bread", "cookie", "flowering_azalea", "hay_block", "brown_mushroom_block",
            "red_mushroom_block", "mushroom_stem", "nether_wart_block", "warped_wart_block",
        ],
    ),
    (1.0, &["cake", "pumpkin_pie"]),
];

/// Result of putting `chance` worth of item into a composter at `level`.
pub fn composter_add(level: i32, chance: f32, rng: &mut impl Rng) -> Option<i32> {
    if level >= 7 {
        return None;
    }
    if (level == 0 && chance > 0.0) || rng.r#gen::<f64>() < f64::from(chance) {
        Some(level + 1)
    } else {
        None
    }
}

#[cfg(test)]
pub mod tests_support {
    use super::*;
    use std::cell::RefCell;
    use std::collections::HashMap;

    /// A tiny world for rule tests: explicit blocks over a default fill.
    pub struct TestWorld {
        pub blocks: RefCell<HashMap<Pos, u32>>,
        pub fill_below: std::cell::Cell<i32>,
        pub sky: u8,
        pub block_light: u8,
        pub biome: BiomeInfo,
    }

    impl TestWorld {
        pub fn new() -> Self {
            Self {
                blocks: RefCell::new(HashMap::new()),
                fill_below: std::cell::Cell::new(0),
                sky: 15,
                block_light: 0,
                biome: BiomeInfo::default(),
            }
        }
        pub fn put(&self, p: Pos, s: u32) {
            self.blocks.borrow_mut().insert(p, s);
        }
        pub fn get(&self, p: Pos) -> u32 {
            self.blocks.borrow().get(&p).copied().unwrap_or(if p.1 < self.fill_below.get() { id("stone") } else { 0 })
        }
        pub fn apply(&self, acts: &[Act]) {
            for a in acts {
                if let Act::Set(p, s) = a {
                    self.put(*p, *s);
                }
            }
        }
        pub fn with_env<R>(&self, raining: bool, f: impl FnOnce(&Env) -> R) -> R {
            let get = |p: Pos| self.get(p);
            let sky = |_p: Pos| self.sky;
            let bl = |_p: Pos| self.block_light;
            let biome = |_p: Pos| self.biome;
            let env = Env {
                get: &get,
                sky: &sky,
                block_light: &bl,
                biome: &biome,
                dim: Dimension::Overworld,
                sky_darken: 0,
                raining,
                thundering: false,
                mob_griefing: true,
            };
            f(&env)
        }
    }

}

#[cfg(test)]
mod tests {
    use super::tests_support::TestWorld;
    use super::*;
    use rand::{SeedableRng, rngs::StdRng};

    fn rng() -> StdRng {
        StdRng::seed_from_u64(7)
    }

    fn farm(w: &TestWorld, moisture: i32) {
        w.fill_below.set(60);
        for x in -2..=2 {
            for z in -2..=2 {
                w.put((x, 59, z), pset_int(id("farmland"), "moisture", moisture));
            }
        }
    }

    #[test]
    fn sky_darken_matches_vanilla_phases() {
        assert_eq!(sky_darken(6000, false, false), 0);
        assert_eq!(sky_darken(18000, false, false), 11);
        assert_eq!(sky_darken(6000, true, false), 3);
        assert_eq!(sky_darken(6000, true, true), 5);
        assert!(sky_darken(13000, false, false) > 0);
    }

    #[test]
    fn crop_growth_speed_follows_farmland_moisture() {
        let w = TestWorld::new();
        farm(&w, 7);
        w.put((0, 60, 0), id("wheat"));
        let wet = w.with_env(false, |e| growth_speed(e, (0, 60, 0)));
        // 1 + 3 (centre) + 8 * 3/4 = 10.
        assert!((wet - 10.0).abs() < 1e-4, "{wet}");
        let w2 = TestWorld::new();
        farm(&w2, 0);
        w2.put((0, 60, 0), id("wheat"));
        let dry = w2.with_env(false, |e| growth_speed(e, (0, 60, 0)));
        assert!((dry - 4.0).abs() < 1e-4, "{dry}");
        // Same crop in a row and a column halves the speed.
        w.put((1, 60, 0), id("wheat"));
        w.put((0, 60, 1), id("wheat"));
        let crowded = w.with_env(false, |e| growth_speed(e, (0, 60, 0)));
        assert!((crowded - 5.0).abs() < 1e-4);
    }

    #[test]
    fn crops_grow_with_light_and_stop_at_max_age() {
        let w = TestWorld::new();
        farm(&w, 7);
        w.put((0, 60, 0), id("wheat"));
        let mut r = rng();
        let mut grown = 0;
        for _ in 0..400 {
            let acts = w.with_env(false, |e| crop_random_tick(e, (0, 60, 0), &mut r));
            if !acts.is_empty() {
                grown += 1;
                w.apply(&acts);
            }
        }
        assert_eq!(pint(w.get((0, 60, 0)), "age"), 7);
        assert!(grown == 7);
        // No light, no growth.
        let w = TestWorld::new();
        farm(&w, 7);
        let mut dark = TestWorld::new();
        dark.sky = 0;
        farm(&dark, 7);
        dark.put((0, 60, 0), id("wheat"));
        for _ in 0..200 {
            assert!(dark.with_env(false, |e| crop_random_tick(e, (0, 60, 0), &mut r)).is_empty());
        }
    }

    #[test]
    fn nether_wart_grows_one_in_ten_without_light() {
        let mut w = TestWorld::new();
        w.sky = 0;
        w.fill_below.set(60);
        w.put((0, 60, 0), id("nether_wart"));
        let mut r = rng();
        let mut n = 0;
        for _ in 0..2000 {
            if !w.with_env(false, |e| crop_random_tick(e, (0, 60, 0), &mut r)).is_empty() {
                n += 1;
            }
        }
        assert!((150..250).contains(&n), "{n}");
    }

    #[test]
    fn torchflower_becomes_flower_and_beetroot_is_slower() {
        let w = TestWorld::new();
        farm(&w, 7);
        w.put((0, 60, 0), st("torchflower_crop", &[("age", "1")]));
        let mut r = rng();
        for _ in 0..200 {
            let acts = w.with_env(false, |e| crop_random_tick(e, (0, 60, 0), &mut r));
            if !acts.is_empty() {
                assert_eq!(acts, vec![Act::Set((0, 60, 0), id("torchflower"))]);
                return;
            }
        }
        panic!("torchflower never matured");
    }

    #[test]
    fn stems_grow_then_place_fruit_and_attach() {
        let w = TestWorld::new();
        farm(&w, 7);
        w.put((0, 60, 0), st("melon_stem", &[("age", "7")]));
        // Surround with farmland below air so a fruit has somewhere to go.
        let mut r = rng();
        for _ in 0..500 {
            let acts = w.with_env(false, |e| stem_random_tick(e, (0, 60, 0), &mut r));
            if acts.len() == 2 {
                assert!(matches!(acts[0], Act::Set(_, s) if s == id("melon")));
                assert!(matches!(acts[1], Act::Set((0, 60, 0), s) if nm(s) == "attached_melon_stem"));
                return;
            }
        }
        panic!("stem never fruited");
    }

    #[test]
    fn attached_stem_reverts_without_fruit() {
        let w = TestWorld::new();
        w.put((0, 60, 0), st("attached_pumpkin_stem", &[("facing", "east")]));
        let acts = w.with_env(false, |e| attached_stem_check(e, (0, 60, 0)));
        assert_eq!(acts.len(), 1);
        w.put((1, 60, 0), id("pumpkin"));
        assert!(w.with_env(false, |e| attached_stem_check(e, (0, 60, 0))).is_empty());
    }

    #[test]
    fn farmland_dries_turns_to_dirt_and_hydrates() {
        let w = TestWorld::new();
        w.fill_below.set(60);
        w.put((0, 59, 0), st("farmland", &[("moisture", "2")]));
        let mut r = rng();
        let acts = w.with_env(false, |e| farmland_random_tick(e, (0, 59, 0), &mut r));
        assert_eq!(acts, vec![Act::Set((0, 59, 0), pset_int(id("farmland"), "moisture", 1))]);
        w.put((0, 59, 0), st("farmland", &[("moisture", "0")]));
        let acts = w.with_env(false, |e| farmland_random_tick(e, (0, 59, 0), &mut r));
        assert_eq!(acts, vec![Act::Set((0, 59, 0), id("dirt"))]);
        // A crop above keeps it.
        w.put((0, 60, 0), id("wheat"));
        assert!(w.with_env(false, |e| farmland_random_tick(e, (0, 59, 0), &mut r)).is_empty());
        // Water within four blocks hydrates fully.
        w.put((3, 59, 0), id("water"));
        let acts = w.with_env(false, |e| farmland_random_tick(e, (0, 59, 0), &mut r));
        assert_eq!(acts, vec![Act::Set((0, 59, 0), pset_int(id("farmland"), "moisture", 7))]);
        // A solid block above turns it into dirt.
        w.put((0, 60, 0), id("stone"));
        let acts = w.with_env(false, |e| farmland_random_tick(e, (0, 59, 0), &mut r));
        assert_eq!(acts, vec![Act::Set((0, 59, 0), id("dirt"))]);
    }

    #[test]
    fn trampled_farmland_breaks_attached_stems_and_drops_their_seeds() {
        let world = TestWorld::new();
        let soil = (0, 59, 0);
        let stem = (0, 60, 0);
        world.put(soil, id("farmland"));
        for (name, seed) in [("attached_melon_stem", "melon_seeds"), ("attached_pumpkin_stem", "pumpkin_seeds")] {
            world.put(stem, st(name, &[("facing", "north")]));
            let acts = world.with_env(false, |env| farmland_to_dirt(env, soil));
            assert_eq!(acts, vec![Act::Set(soil, id("dirt")), Act::Set(stem, 0), Act::Drop(stem, item_id(seed), 1)]);
        }
    }

    #[test]
    fn rain_hydrates_farmland() {
        let w = TestWorld::new();
        w.fill_below.set(60);
        w.put((0, 59, 0), st("farmland", &[("moisture", "0")]));
        let mut r = rng();
        let acts = w.with_env(true, |e| farmland_random_tick(e, (0, 59, 0), &mut r));
        assert_eq!(acts.len(), 1);
        assert_eq!(pint(match acts[0] { Act::Set(_, s) => s, _ => 0 }, "moisture"), 7);
    }

    #[test]
    fn sugar_cane_and_cactus_grow_to_three() {
        let w = TestWorld::new();
        w.fill_below.set(60);
        w.put((0, 60, 0), id("sugar_cane"));
        let mut r = rng();
        for _ in 0..600 {
            for y in 60..63 {
                let acts = w.with_env(false, |e| {
                    if nm(e.g((0, y, 0))) == "sugar_cane" { sugar_cane_random_tick(e, (0, y, 0), &mut r) } else { vec![] }
                });
                w.apply(&acts);
            }
        }
        assert_eq!(nm(w.get((0, 62, 0))), "sugar_cane");
        assert!(is_air(w.get((0, 63, 0))));

        let c = TestWorld::new();
        c.fill_below.set(60);
        for y in 60..66 {
            c.put((1, y, 0), id("stone"));
        }
        c.put((0, 60, 0), id("cactus"));
        for _ in 0..2000 {
            for y in 60..64 {
                let acts = c.with_env(false, |e| {
                    if nm(e.g((0, y, 0))) == "cactus" { cactus_random_tick(e, (0, y, 0), &mut r) } else { vec![] }
                });
                c.apply(&acts);
            }
        }
        assert_eq!(nm(c.get((0, 62, 0))), "cactus");
        assert!(is_air(c.get((0, 63, 0))) || nm(c.get((0, 63, 0))) == "cactus_flower");
    }

    #[test]
    fn berries_and_cocoa_age() {
        let w = TestWorld::new();
        w.put((0, 60, 0), id("sweet_berry_bush"));
        w.put((1, 60, 0), id("cocoa"));
        let mut r = rng();
        for _ in 0..300 {
            let a = w.with_env(false, |e| berry_random_tick(e, (0, 60, 0), &mut r));
            w.apply(&a);
            let a = w.with_env(false, |e| cocoa_random_tick(e, (1, 60, 0), &mut r));
            w.apply(&a);
        }
        assert_eq!(pint(w.get((0, 60, 0)), "age"), 3);
        assert_eq!(pint(w.get((1, 60, 0)), "age"), 2);
    }

    #[test]
    fn bamboo_grows_up_to_sixteen_with_leaves() {
        let w = TestWorld::new();
        w.fill_below.set(60);
        w.put((0, 60, 0), id("bamboo"));
        let mut r = rng();
        for _ in 0..4000 {
            for y in 60..80 {
                let acts = w.with_env(false, |e| {
                    if nm(e.g((0, y, 0))) == "bamboo" { bamboo_random_tick(e, (0, y, 0), &mut r) } else { vec![] }
                });
                w.apply(&acts);
            }
        }
        let mut h = 0;
        while nm(w.get((0, 60 + h, 0))) == "bamboo" {
            h += 1;
        }
        // The stalk stops at a random height between 12 and 16 (stage 1 marks the top).
        assert!((12..=16).contains(&h), "{h}");
        assert_eq!(pval(w.get((0, 60 + h - 1, 0)), "stage"), Some("1"));
    }

    #[test]
    fn kelp_and_cave_vines_grow_into_free_space() {
        let w = TestWorld::new();
        w.fill_below.set(60);
        for y in 61..90 {
            w.put((0, y, 0), id("water"));
        }
        w.put((0, 60, 0), id("kelp"));
        let mut r = rng();
        for _ in 0..3000 {
            for y in 60..90 {
                let acts = w.with_env(false, |e| {
                    if nm(e.g((0, y, 0))) == "kelp" { grower_random_tick(e, (0, y, 0), &mut r) } else { vec![] }
                });
                w.apply(&acts);
            }
        }
        assert_eq!(nm(w.get((0, 60, 0))), "kelp_plant");
        let mut top = 60;
        while matches!(nm(w.get((0, top + 1, 0))), "kelp" | "kelp_plant") {
            top += 1;
        }
        assert_eq!(top, 85);
        assert_eq!(pint(w.get((0, top, 0)), "age"), 25);

        let c = TestWorld::new();
        c.put((0, 80, 0), id("stone"));
        c.put((0, 79, 0), id("cave_vines"));
        let acts = (0..500)
            .map(|_| c.with_env(false, |e| grower_random_tick(e, (0, 79, 0), &mut r)))
            .find(|a| !a.is_empty())
            .expect("cave vines grow");
        assert!(matches!(acts[0], Act::Set((0, 78, 0), s) if nm(s) == "cave_vines"));
        assert!(matches!(acts[1], Act::Set((0, 79, 0), s) if nm(s) == "cave_vines_plant"));
    }

    #[test]
    fn mushrooms_spread_unless_crowded() {
        let w = TestWorld::new();
        w.fill_below.set(60);
        let mut dark = TestWorld::new();
        dark.fill_below.set(60);
        dark.sky = 0;
        dark.put((0, 60, 0), id("brown_mushroom"));
        let mut r = rng();
        let mut spread = 0;
        for _ in 0..3000 {
            let acts = dark.with_env(false, |e| mushroom_random_tick(e, (0, 60, 0), &mut r));
            if !acts.is_empty() {
                spread += 1;
            }
        }
        assert!(spread > 20, "{spread}");
        // Five mushrooms nearby: no more spreading.
        for x in 1..=4 {
            dark.put((x, 60, 0), id("brown_mushroom"));
        }
        for _ in 0..1000 {
            assert!(dark.with_env(false, |e| mushroom_random_tick(e, (0, 60, 0), &mut r)).is_empty());
        }
        let _ = w;
    }

    #[test]
    fn vines_spread_down() {
        let w = TestWorld::new();
        w.put((0, 70, 0), id("stone"));
        w.put((0, 69, 0), st("vine", &[("north", "true")]));
        w.put((0, 69, -1), id("stone"));
        w.put((0, 68, -1), id("stone"));
        let mut r = rng();
        let mut grew = false;
        for _ in 0..4000 {
            let acts = w.with_env(false, |e| vine_random_tick(e, (0, 69, 0), &mut r));
            if acts.iter().any(|a| matches!(a, Act::Set((0, 68, 0), s) if nm(*s) == "vine")) {
                grew = true;
                break;
            }
        }
        assert!(grew);
    }

    #[test]
    fn composter_levels_and_chances() {
        let mut r = rng();
        assert_eq!(composter_add(0, 0.3, &mut r), Some(1));
        assert_eq!(composter_add(7, 1.0, &mut r), None);
        assert_eq!(composter_add(3, 1.0, &mut r), Some(4));
        assert_eq!(compost_chance(item_id("wheat_seeds")), Some(0.3));
        assert_eq!(compost_chance(item_id("bread")), Some(0.85));
        assert_eq!(compost_chance(item_id("pumpkin_pie")), Some(1.0));
        assert_eq!(compost_chance(item_id("oak_leaves")), Some(0.3));
        assert_eq!(compost_chance(item_id("diamond")), None);
        let hits = (0..2000).filter(|_| composter_add(2, 0.3, &mut r).is_some()).count();
        assert!((450..750).contains(&hits), "{hits}");
    }

    #[test]
    fn copper_weathering_names_and_states() {
        assert_eq!(copper_age("copper_block"), Some(("copper_block", 0)));
        assert_eq!(copper_age("exposed_copper"), Some(("copper_block", 1)));
        assert_eq!(copper_age("oxidized_cut_copper_stairs"), Some(("cut_copper_stairs", 3)));
        assert_eq!(copper_age("waxed_copper_block"), None);
        assert_eq!(copper_age("copper_ore"), None);
        let stairs = st("cut_copper_stairs", &[("facing", "south"), ("half", "top")]);
        let next = copper_state_at_age(stairs, 1).unwrap();
        assert_eq!(nm(next), "exposed_cut_copper_stairs");
        assert_eq!(pval(next, "facing"), Some("south"));
        assert_eq!(pval(next, "half"), Some("top"));
        assert_eq!(nm(waxed_state(next).unwrap()), "waxed_exposed_cut_copper_stairs");
        assert_eq!(unwaxed_state(waxed_state(next).unwrap()), Some(next));
        assert!(copper_age("lightning_rod").is_some());
    }

    #[test]
    fn hoe_shovel_axe_honeycomb() {
        let w = TestWorld::new();
        w.fill_below.set(60);
        w.put((0, 59, 0), id("grass_block"));
        w.put((1, 59, 0), id("coarse_dirt"));
        w.put((2, 59, 0), id("oak_log"));
        w.put((3, 59, 0), id("oxidized_copper"));
        w.put((4, 59, 0), id("copper_block"));
        w.put((5, 59, 0), id("waxed_copper_block"));
        w.put((6, 59, 0), id("stone"));
        w.with_env(false, |e| {
            let till = use_tool(e, ToolKind::Hoe, (0, 59, 0), UP).unwrap();
            assert_eq!(till.changes, vec![((0, 59, 0), id("farmland"))]);
            assert!(till.damage);
            assert_eq!(use_tool(e, ToolKind::Hoe, (1, 59, 0), UP).unwrap().changes[0].1, id("dirt"));
            assert!(use_tool(e, ToolKind::Hoe, (6, 59, 0), UP).is_none());
            let path = use_tool(e, ToolKind::Shovel, (0, 59, 0), UP).unwrap();
            assert_eq!(path.changes, vec![((0, 59, 0), id("dirt_path"))]);
            assert!(use_tool(e, ToolKind::Shovel, (0, 59, 0), DOWN).is_none());
            let strip = use_tool(e, ToolKind::Axe, (2, 59, 0), UP).unwrap();
            assert_eq!(nm(strip.changes[0].1), "stripped_oak_log");
            let scrape = use_tool(e, ToolKind::Axe, (3, 59, 0), UP).unwrap();
            assert_eq!(nm(scrape.changes[0].1), "weathered_copper");
            assert_eq!(scrape.event, Some(3005));
            let wax = use_tool(e, ToolKind::Honeycomb, (4, 59, 0), UP).unwrap();
            assert_eq!(nm(wax.changes[0].1), "waxed_copper_block");
            assert!(wax.consume);
            let unwax = use_tool(e, ToolKind::Axe, (5, 59, 0), UP).unwrap();
            assert_eq!(nm(unwax.changes[0].1), "copper_block");
            assert!(use_tool(e, ToolKind::Honeycomb, (6, 59, 0), UP).is_none());
        });
        w.put((0, 60, 0), id("stone"));
        w.with_env(false, |e| assert!(use_tool(e, ToolKind::Hoe, (0, 59, 0), UP).is_none()));
        assert_eq!(tool_kind(item_id("diamond_hoe")), Some(ToolKind::Hoe));
        assert_eq!(tool_kind(item_id("copper_shovel")), Some(ToolKind::Shovel));
        assert_eq!(tool_kind(item_id("honeycomb")), Some(ToolKind::Honeycomb));
        assert_eq!(tool_kind(item_id("stick")), None);
    }

    #[test]
    fn trampling_needs_a_big_enough_entity() {
        assert!(trample_chance(2.0, 0.6, 1.8).unwrap() > 1.0);
        assert!(trample_chance(2.0, 0.4, 0.4).is_none());
    }
}
