#![allow(dead_code)]

//! Fire: the `fire` / `soul_fire` blocks (ageing, burn-out, spreading, rain
//! extinction, lava ignition) and burning entities (players and mobs).
//!
//! Block side (vanilla `FireBlock`, 1.21.11):
//! * every fire block gets a scheduled tick `30 + rand(10)` ticks after it
//!   appears ([`FireSim`] remembers the due tick so cheap "shape" updates
//!   triggered by neighbor changes do not speed fire up);
//! * a tick ages the fire (`age += rand(3) / 2`), removes it when it has no
//!   fuel, may consume flammable neighbors (`burn odds`) and may ignite air
//!   blocks around it (`ignite odds`), see [`tick_fire`];
//! * rain removes exposed fire, netherrack / magma blocks burn forever;
//! * lava randomly ignites flammable blocks above and around it
//!   ([`lava_pass`]);
//! * the `doFireTick` game rule disables ticking, spreading and burn-out.
//!
//! Entity side: [`FireTicks`] is the per-entity burning counter. Standing in
//! fire / lava ignites, water or rain extinguishes, burning deals 1 damage per
//! second (`on_fire`), fire blocks 1 (`in_fire`, 2 for soul fire) and lava 4
//! (`lava`) every 10 ticks. Entity Metadata index 0 (byte) bit `0x01` is the
//! client "on fire" flag.

use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
};

use mc_protocol::{codec::PacketWriter, play};
use rand::Rng;

use crate::{
    blocks::{self, BlockDef},
    combat::DamageSource,
    game_state::LevelState,
    mobs::{self, MobKind},
    players::{Packet, PlayerCommand, PlayerRegistry},
    world::{Dimension, World},
};

pub type Pos = (i32, i32, i32);

/// First / last block state id of `minecraft:fire` (`blocks.json`).
pub const FIRE_FIRST: u32 = 3174;
pub const FIRE_LAST: u32 = 3685;
/// `minecraft:soul_fire` (single state).
pub const SOUL_FIRE: u32 = 3686;

/// Fire flag of Entity Metadata index 0 (`Entity` shared flags).
pub const FLAG_ON_FIRE: i8 = 0x01;
pub const FLAG_SNEAKING: i8 = 0x02;
pub const FLAG_SPRINTING: i8 = 0x08;

/// Ticks of burning set by fire blocks / sun (8 s).
pub const BURN_TICKS_FIRE: i32 = 160;
/// Ticks of burning set by lava (15 s).
pub const BURN_TICKS_LAVA: i32 = 300;
/// Ticks between two hits from fire / lava / campfire blocks.
pub const BLOCK_HURT_INTERVAL: u8 = 10;

// ---------------------------------------------------------------------------
// Block helpers
// ---------------------------------------------------------------------------

pub const fn is_fire(state: u32) -> bool {
    state >= FIRE_FIRST && state <= FIRE_LAST
}

pub const fn is_soul_fire(state: u32) -> bool {
    state == SOUL_FIRE
}

pub const fn is_any_fire(state: u32) -> bool {
    is_fire(state) || is_soul_fire(state)
}

fn fire_def() -> &'static BlockDef {
    static DEF: OnceLock<&'static BlockDef> = OnceLock::new();
    DEF.get_or_init(|| blocks::by_name("fire").expect("fire block exists"))
}

pub fn fire_age(state: u32) -> u8 {
    fire_def()
        .prop_value(state, "age")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0)
}

/// Fire block state with the given age and side faces `[east, north, south, up, west]`.
pub fn fire_state(age: u8, faces: [bool; 5]) -> u32 {
    let b = |v: bool| if v { "true" } else { "false" };
    let age = age.min(15).to_string();
    fire_def().state_with(&[
        ("age", age.as_str()),
        ("east", b(faces[0])),
        ("north", b(faces[1])),
        ("south", b(faces[2])),
        ("up", b(faces[3])),
        ("west", b(faces[4])),
    ])
}

fn with_age(state: u32, age: u8) -> u32 {
    fire_def().with_prop(state, "age", &age.min(15).to_string())
}

fn block_name(state: u32) -> &'static str {
    blocks::by_state(state).map_or("", |b| b.name)
}

pub fn is_air_state(state: u32) -> bool {
    state == blocks::AIR || matches!(block_name(state), "air" | "cave_air" | "void_air")
}

const WOODS: &[&str] = &[
    "oak", "spruce", "birch", "jungle", "acacia", "dark_oak", "mangrove", "cherry", "pale_oak", "bamboo",
];

fn is_wooden_base(base: &str) -> bool {
    WOODS.contains(&base) || base == "bamboo_mosaic"
}

const FLAMMABLE_PLANTS: &[&str] = &[
    "short_grass",
    "fern",
    "dead_bush",
    "tall_grass",
    "large_fern",
    "sunflower",
    "lilac",
    "rose_bush",
    "peony",
    "dandelion",
    "poppy",
    "blue_orchid",
    "allium",
    "azure_bluet",
    "red_tulip",
    "orange_tulip",
    "white_tulip",
    "pink_tulip",
    "oxeye_daisy",
    "cornflower",
    "lily_of_the_valley",
    "wither_rose",
    "torchflower",
    "pitcher_plant",
    "big_dripleaf",
    "small_dripleaf",
    "spore_blossom",
];

/// Vanilla `FireBlock.bootStrap` table: `(ignite odds, burn odds)` by block name.
/// Ignite odds ("encouragement") drive spreading to air blocks next to the
/// block, burn odds ("flammability") drive the block being consumed.
pub fn flammability_of_name(name: &str) -> Option<(u32, u32)> {
    match name {
        "tnt" => return Some((15, 100)),
        "bookshelf" | "chiseled_bookshelf" | "lectern" | "bee_nest" | "beehive" => return Some((30, 20)),
        "composter" => return Some((5, 20)),
        "target" => return Some((15, 20)),
        "hay_block" => return Some((60, 20)),
        "coal_block" | "bamboo_block" | "stripped_bamboo_block" => return Some((5, 5)),
        "dried_kelp_block" | "azalea" | "flowering_azalea" | "hanging_roots" => return Some((30, 60)),
        "scaffolding" | "bamboo" => return Some((60, 60)),
        "vine" | "weeping_vines" | "twisting_vines" | "glow_lichen" => return Some((15, 100)),
        "moss_block" | "pale_moss_block" | "moss_carpet" | "pale_moss_carpet" => return Some((5, 100)),
        _ => {}
    }
    if FLAMMABLE_PLANTS.contains(&name) {
        return Some((60, 100));
    }
    if name.ends_with("_leaves") {
        return Some((30, 60));
    }
    if name.ends_with("_wool") {
        return Some((30, 60));
    }
    if name.ends_with("_carpet") {
        return Some((60, 20));
    }
    for suffix in ["_planks", "_slab", "_stairs", "_fence_gate", "_fence"] {
        if let Some(base) = name.strip_suffix(suffix) {
            if is_wooden_base(base) {
                return Some((5, 20));
            }
        }
    }
    for suffix in ["_log", "_wood"] {
        if let Some(base) = name.strip_suffix(suffix) {
            if is_wooden_base(base.strip_prefix("stripped_").unwrap_or(base)) {
                return Some((5, 5));
            }
        }
    }
    None
}

/// Ignite odds ("encouragement") of the block state; `0` when it cannot burn.
pub fn ignite_odds(state: u32) -> u32 {
    flammability_of_name(block_name(state)).map_or(0, |f| f.0)
}

/// Burn odds ("flammability") of the block state; `0` when it cannot burn.
pub fn burn_odds(state: u32) -> u32 {
    flammability_of_name(block_name(state)).map_or(0, |f| f.1)
}

pub fn can_burn(state: u32) -> bool {
    ignite_odds(state) > 0
}

/// Blocks fire burns forever on (`#minecraft:infiniburn_*`).
pub fn is_infiniburn(dim: Dimension, below: u32) -> bool {
    match block_name(below) {
        "netherrack" | "magma_block" => true,
        "bedrock" => dim == Dimension::End,
        _ => false,
    }
}

pub fn is_soul_fire_base(state: u32) -> bool {
    matches!(block_name(state), "soul_sand" | "soul_soil")
}

const SIDE_DIRS: [(i32, i32, i32); 4] = [(1, 0, 0), (0, 0, -1), (0, 0, 1), (-1, 0, 0)]; // east north south west
const ALL_DIRS: [(i32, i32, i32); 6] = [(1, 0, 0), (-1, 0, 0), (0, 1, 0), (0, -1, 0), (0, 0, 1), (0, 0, -1)];

fn add(p: Pos, d: (i32, i32, i32)) -> Pos {
    (p.0 + d.0, p.1 + d.1, p.2 + d.2)
}

/// Whether any neighbor can burn (vanilla `isValidFireLocation`).
fn is_valid_fire_location(get: &dyn Fn(Pos) -> u32, pos: Pos) -> bool {
    ALL_DIRS.iter().any(|d| can_burn(get(add(pos, *d))))
}

/// Whether a fire block can exist at `pos` (vanilla `FireBlock.canSurvive`).
pub fn can_survive(get: &dyn Fn(Pos) -> u32, pos: Pos) -> bool {
    blocks::is_solid(get(add(pos, (0, -1, 0)))) && !is_air_state(get(add(pos, (0, -1, 0))))
        || is_valid_fire_location(get, pos)
}

/// Fire block state for placing fire at `pos` (vanilla `getStateForPlacement`):
/// floor fire when standing on something sturdy or flammable, otherwise the
/// side faces that touch flammable neighbors. Soul fire on soul sand / soil.
pub fn placement_state(get: &dyn Fn(Pos) -> u32, pos: Pos, age: u8) -> u32 {
    let below = get(add(pos, (0, -1, 0)));
    if is_soul_fire_base(below) {
        return SOUL_FIRE;
    }
    if can_burn(below) || (blocks::is_solid(below) && !is_air_state(below)) {
        return fire_state(age, [false; 5]);
    }
    let flam = |d: (i32, i32, i32)| can_burn(get(add(pos, d)));
    fire_state(
        age,
        [flam((1, 0, 0)), flam((0, 0, -1)), flam((0, 0, 1)), flam((0, 1, 0)), flam((-1, 0, 0))],
    )
}

/// New state after a neighbor update (vanilla `updateShape`): `Some(AIR)` when the
/// fire lost its support, `Some(state)` when side faces changed, `None` otherwise.
pub fn shape_update(get: &dyn Fn(Pos) -> u32, pos: Pos, state: u32) -> Option<u32> {
    if is_soul_fire(state) {
        let below = get(add(pos, (0, -1, 0)));
        return (!is_soul_fire_base(below)).then_some(blocks::AIR);
    }
    if !is_fire(state) {
        return None;
    }
    if !can_survive(get, pos) {
        return Some(blocks::AIR);
    }
    let wanted = placement_state(get, pos, fire_age(state));
    (wanted != state).then_some(wanted)
}

// ---------------------------------------------------------------------------
// Fire tick (pure)
// ---------------------------------------------------------------------------

/// Environment of a fire tick. `get` reads block states (air for out of range),
/// `rain_at` tells whether rain falls on the block position.
pub struct FireTickCtx<'a> {
    pub get: &'a dyn Fn(Pos) -> u32,
    pub rain_at: &'a dyn Fn(Pos) -> bool,
    pub dim: Dimension,
    /// Difficulty id (0 peaceful .. 3 hard).
    pub difficulty: u8,
    /// Swamp-like biome (`increased_fire_burnout`): fire burns out faster.
    pub high_burnout: bool,
}

#[derive(Debug, Default, PartialEq)]
pub struct FireOutcome {
    /// Block changes in application order.
    pub sets: Vec<(Pos, u32)>,
    /// TNT blocks set alight.
    pub ignite_tnt: Vec<Pos>,
    pub rained_out: bool,
}

/// Number of non-air neighbors that make `pos` (an air block) ignitable:
/// the highest ignite odds among its neighbors (vanilla `getIgniteOdds`).
fn ignite_odds_at(get: &dyn Fn(Pos) -> u32, pos: Pos) -> u32 {
    if !is_air_state(get(pos)) {
        return 0;
    }
    ALL_DIRS.iter().map(|d| ignite_odds(get(add(pos, *d)))).max().unwrap_or(0)
}

fn near_rain(ctx: &FireTickCtx<'_>, pos: Pos) -> bool {
    (ctx.rain_at)(pos) || SIDE_DIRS.iter().any(|d| (ctx.rain_at)(add(pos, *d)))
}

fn check_burn_out(
    ctx: &FireTickCtx<'_>,
    pos: Pos,
    chance: i32,
    age: u8,
    rng: &mut impl Rng,
    out: &mut FireOutcome,
) {
    let state = (ctx.get)(pos);
    let odds = burn_odds(state) as i32;
    if odds <= 0 || rng.gen_range(0..chance.max(1)) >= odds {
        return;
    }
    if block_name(state) == "tnt" {
        out.ignite_tnt.push(pos);
        return;
    }
    if rng.gen_range(0..i32::from(age) + 10) < 5 && !(ctx.rain_at)(pos) {
        let new_age = (i32::from(age) + rng.gen_range(0..5) / 4).min(15) as u8;
        out.sets.push((pos, placement_state(ctx.get, pos, new_age)));
    } else {
        out.sets.push((pos, blocks::AIR));
    }
}

/// One scheduled tick of a (non-soul) fire block at `pos` (vanilla `FireBlock.tick`).
/// Does nothing when `doFireTick` handling is the caller's job.
pub fn tick_fire(ctx: &FireTickCtx<'_>, pos: Pos, rng: &mut impl Rng) -> FireOutcome {
    let mut out = FireOutcome::default();
    let state = (ctx.get)(pos);
    if !is_fire(state) {
        return out;
    }
    if !can_survive(ctx.get, pos) {
        out.sets.push((pos, blocks::AIR));
        return out;
    }
    let below_pos = add(pos, (0, -1, 0));
    let below = (ctx.get)(below_pos);
    let infiniburn = is_infiniburn(ctx.dim, below);
    let age = fire_age(state);
    if !infiniburn && near_rain(ctx, pos) && rng.gen_range(0.0_f32..1.0) < 0.2 + f32::from(age) * 0.03 {
        out.sets.push((pos, blocks::AIR));
        out.rained_out = true;
        return out;
    }
    let new_age = (i32::from(age) + rng.gen_range(0..3) / 2).min(15) as u8;
    if new_age != age {
        out.sets.push((pos, with_age(state, new_age)));
    }
    if !infiniburn {
        if !is_valid_fire_location(ctx.get, pos) {
            if !(blocks::is_solid(below) && !is_air_state(below)) || age > 3 {
                out.sets.push((pos, blocks::AIR));
            }
            return out;
        }
        if age == 15 && rng.gen_range(0..4) == 0 && !can_burn(below) {
            out.sets.push((pos, blocks::AIR));
            return out;
        }
    }
    let offset = if ctx.high_burnout { -50 } else { 0 };
    check_burn_out(ctx, add(pos, (1, 0, 0)), 300 + offset, age, rng, &mut out);
    check_burn_out(ctx, add(pos, (-1, 0, 0)), 300 + offset, age, rng, &mut out);
    check_burn_out(ctx, add(pos, (0, -1, 0)), 250 + offset, age, rng, &mut out);
    check_burn_out(ctx, add(pos, (0, 1, 0)), 250 + offset, age, rng, &mut out);
    check_burn_out(ctx, add(pos, (0, 0, -1)), 300 + offset, age, rng, &mut out);
    check_burn_out(ctx, add(pos, (0, 0, 1)), 300 + offset, age, rng, &mut out);

    let (min_y, max_y) = (ctx.dim.min_y(), ctx.dim.max_y());
    for dx in -1..=1 {
        for dz in -1..=1 {
            for dy in -1..=4 {
                if dx == 0 && dy == 0 && dz == 0 {
                    continue;
                }
                let mut rate = 100;
                if dy > 1 {
                    rate += (dy - 1) * 100;
                }
                let p = (pos.0 + dx, pos.1 + dy, pos.2 + dz);
                if p.1 < min_y || p.1 >= max_y {
                    continue;
                }
                let odds = ignite_odds_at(ctx.get, p) as i32;
                if odds <= 0 {
                    continue;
                }
                let mut o = (odds + 40 + i32::from(ctx.difficulty) * 7) / (i32::from(age) + 30);
                if ctx.high_burnout {
                    o /= 2;
                }
                if o > 0 && rng.gen_range(0..rate) <= o && !near_rain(ctx, p) {
                    let new_fire_age = (i32::from(age) + rng.gen_range(0..5) / 4).min(15) as u8;
                    out.sets.push((p, placement_state(ctx.get, p, new_fire_age)));
                }
            }
        }
    }
    out
}

/// Vanilla `LavaFluid.randomTick` fire part for the lava block at `pos`:
/// returns the position and state of a fire block to place.
pub fn lava_random_tick(get: &dyn Fn(Pos) -> u32, pos: Pos, rng: &mut impl Rng) -> Option<(Pos, u32)> {
    let i = rng.gen_range(0..3);
    if i > 0 {
        let mut p = pos;
        for _ in 0..i {
            p = (p.0 + rng.gen_range(-1..=1), p.1 + 1, p.2 + rng.gen_range(-1..=1));
            let s = get(p);
            if is_air_state(s) {
                if ALL_DIRS.iter().any(|d| can_burn(get(add(p, *d)))) {
                    return Some((p, placement_state(get, p, 0)));
                }
            } else if blocks::is_solid(s) {
                return None;
            }
        }
    } else {
        for _ in 0..3 {
            let p = (pos.0 + rng.gen_range(-1..=1), pos.1, pos.2 + rng.gen_range(-1..=1));
            let up = add(p, (0, 1, 0));
            if is_air_state(get(up)) && can_burn(get(p)) {
                return Some((up, placement_state(get, up, 0)));
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// World driver
// ---------------------------------------------------------------------------

/// World-level inputs of a fire tick.
#[derive(Clone, Copy, Debug)]
pub struct FireRules {
    pub do_fire_tick: bool,
    pub raining: bool,
    pub difficulty: u8,
}

impl Default for FireRules {
    fn default() -> Self {
        Self { do_fire_tick: true, raining: false, difficulty: 2 }
    }
}

impl FireRules {
    pub fn from_level(level: &LevelState) -> Self {
        Self {
            do_fire_tick: level.rules.do_fire_tick(),
            raining: level.weather.raining || level.weather.thundering,
            difficulty: level.difficulty.id(),
        }
    }
}

fn read(world: &World, dim: Dimension, p: Pos) -> u32 {
    if p.1 < dim.min_y() || p.1 >= dim.max_y() {
        return blocks::AIR;
    }
    world.block_state_sync_in(dim, p.0, p.1, p.2).unwrap_or(blocks::AIR)
}

/// Whether rain reaches `p`.
pub fn rain_reaches(world: &World, dim: Dimension, rules: &FireRules, p: Pos) -> bool {
    rules.raining
        && dim == Dimension::Overworld
        && p.1 >= dim.min_y()
        && p.1 < dim.max_y()
        && world.sky_light_sync_in(dim, p.0, p.1, p.2) >= 15
}

fn apply(world: &World, dim: Dimension, p: Pos, state: u32, changed: &mut Vec<(i32, i32, i32, u32)>) {
    if p.1 < dim.min_y() || p.1 >= dim.max_y() {
        return;
    }
    if let Ok(prev) = world.set_block_sync_in(dim, p.0, p.1, p.2, state) {
        if prev != state {
            changed.push((p.0, p.1, p.2, state));
        }
    }
}

/// Tracks the next natural tick of every fire block.
#[derive(Default)]
pub struct FireSim {
    due: Mutex<HashMap<(u8, Pos), u64>>,
}

impl FireSim {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a fire block seen by the neighbor-update scan; returns the delay
    /// of its first natural tick when it was not tracked yet.
    pub fn register(&self, now: u64, dim: Dimension, pos: Pos) -> Option<u64> {
        let mut due = self.due.lock().unwrap_or_else(|e| e.into_inner());
        if due.contains_key(&(dim.id(), pos)) {
            return None;
        }
        let delay = 30 + rand::thread_rng().gen_range(0..10u64);
        due.insert((dim.id(), pos), now + delay);
        Some(delay)
    }

    pub fn tracked(&self) -> usize {
        self.due.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    /// Processes a scheduled tick at `pos`: neighbor-driven shape update always,
    /// the natural fire tick when due. Returns the delay of the next natural tick.
    pub fn process(
        &self,
        world: &World,
        dim: Dimension,
        pos: Pos,
        now: u64,
        rules: &FireRules,
        changed: &mut Vec<(i32, i32, i32, u32)>,
        rng: &mut impl Rng,
    ) -> Option<u64> {
        let key = (dim.id(), pos);
        let mut state = read(world, dim, pos);
        if !is_any_fire(state) {
            self.due.lock().unwrap_or_else(|e| e.into_inner()).remove(&key);
            return None;
        }
        let get = |p: Pos| read(world, dim, p);
        if let Some(new_state) = shape_update(&get, pos, state) {
            apply(world, dim, pos, new_state, changed);
            if !is_any_fire(new_state) {
                self.due.lock().unwrap_or_else(|e| e.into_inner()).remove(&key);
                return None;
            }
            state = new_state;
        }
        if is_soul_fire(state) {
            self.due.lock().unwrap_or_else(|e| e.into_inner()).remove(&key);
            return None;
        }
        let natural = {
            let mut due = self.due.lock().unwrap_or_else(|e| e.into_inner());
            match due.get(&key).copied() {
                Some(at) if at > now => return None,
                _ => {
                    let delay = 30 + rng.gen_range(0..10u64);
                    due.insert(key, now + delay);
                    delay
                }
            }
        };
        if rules.do_fire_tick {
            let rain_at = |p: Pos| rain_reaches(world, dim, rules, p);
            let ctx = FireTickCtx {
                get: &get,
                rain_at: &rain_at,
                dim,
                difficulty: rules.difficulty,
                high_burnout: false,
            };
            let outcome = tick_fire(&ctx, pos, rng);
            for (p, s) in &outcome.sets {
                apply(world, dim, *p, *s, changed);
            }
            for p in &outcome.ignite_tnt {
                crate::redstone::ignite_tnt(world, dim, *p);
            }
        }
        if is_any_fire(read(world, dim, pos)) {
            Some(natural)
        } else {
            self.due.lock().unwrap_or_else(|e| e.into_inner()).remove(&key);
            None
        }
    }
}

/// Random-tick emulation for lava: samples random blocks around every player and
/// lets lava ignite flammable blocks. Call every [`LAVA_PASS_INTERVAL`] ticks.
pub const LAVA_PASS_INTERVAL: u64 = 10;
/// Random samples per player per pass (3 random ticks per 16^3 section per tick).
pub const LAVA_PASS_SAMPLES: usize = 1000;

pub fn lava_pass(
    world: &World,
    players: &PlayerRegistry,
    rules: &FireRules,
    samples: usize,
    rng: &mut impl Rng,
) -> Vec<(Dimension, Vec<(i32, i32, i32, u32)>)> {
    let mut result: Vec<(Dimension, Vec<(i32, i32, i32, u32)>)> = Vec::new();
    if !rules.do_fire_tick {
        return result;
    }
    for player in players.list() {
        if player.game_mode == 3 {
            continue;
        }
        let dim = player.dimension;
        let (cx, cy, cz) = (player.x.floor() as i32, player.y.floor() as i32, player.z.floor() as i32);
        let mut changed = Vec::new();
        // 3 random ticks per 16^3 section per tick over a 64 x 32 x 64 volume, 10 ticks at a time.
        for _ in 0..samples {
            let p = (
                cx + rng.gen_range(-32..32),
                (cy + rng.gen_range(-16..16)).clamp(dim.min_y(), dim.max_y() - 1),
                cz + rng.gen_range(-32..32),
            );
            let ignition = world.with_cached_chunk(dim, (p.0.div_euclid(16), p.2.div_euclid(16)), |cache| {
                let s = cache.cell(p).map(|cell| cell.0).unwrap_or(blocks::AIR);
                if !crate::block_ticks::fluid_of(s).is_some_and(|(k, _)| k == crate::block_ticks::FluidKind::Lava) {
                    return None;
                }
                let missing = std::cell::Cell::new(false);
                let get = |q: Pos| cache.cell(q).map(|cell| cell.0).unwrap_or_else(|| {
                    missing.set(true);
                    blocks::AIR
                });
                let ignition = lava_random_tick(&get, p, rng);
                if missing.get() { None } else { ignition }
            }).flatten();
            if let Some((fp, fs)) = ignition {
                apply(world, dim, fp, fs, &mut changed);
            }
        }
        if !changed.is_empty() {
            result.push((dim, changed));
        }
    }
    result
}

// ---------------------------------------------------------------------------
// Placing fire (flint and steel, fire charge, fireballs)
// ---------------------------------------------------------------------------

/// State to place when lighting fire at `pos` (air), or `None` when fire cannot stand there.
pub fn ignition_state(world: &World, dim: Dimension, pos: Pos) -> Option<u32> {
    if pos.1 < dim.min_y() || pos.1 >= dim.max_y() {
        return None;
    }
    let get = |p: Pos| read(world, dim, p);
    if !is_air_state(get(pos)) {
        return None;
    }
    let state = placement_state(&get, pos, 0);
    if is_soul_fire(state) || can_survive(&get, pos) {
        Some(state)
    } else {
        None
    }
}

/// Lights fire in or next to the block containing `point` (fireball impact):
/// the nearest air block where fire can stand. Returns the placed change.
pub fn ignite_near(world: &World, dim: Dimension, point: [f64; 3]) -> Option<(i32, i32, i32, u32)> {
    let base = (point[0].floor() as i32, point[1].floor() as i32, point[2].floor() as i32);
    let mut candidates = vec![base];
    candidates.extend(ALL_DIRS.iter().map(|d| add(base, *d)));
    candidates.sort_by(|a, b| {
        let d = |p: &Pos| {
            (f64::from(p.0) + 0.5 - point[0]).powi(2)
                + (f64::from(p.1) + 0.5 - point[1]).powi(2)
                + (f64::from(p.2) + 0.5 - point[2]).powi(2)
        };
        d(a).total_cmp(&d(b))
    });
    for p in candidates {
        if let Some(state) = ignition_state(world, dim, p) {
            if world.set_block_sync_in(dim, p.0, p.1, p.2, state).is_ok() {
                return Some((p.0, p.1, p.2, state));
            }
        }
    }
    None
}

/// Fire placed around a ghast fireball explosion (`mobGriefing`): each sampled
/// position of the blast has a 1 in 3 chance of becoming fire.
pub fn ignite_blast(
    world: &World,
    dim: Dimension,
    center: [f64; 3],
    radius: f32,
    rng: &mut impl Rng,
) -> Vec<(i32, i32, i32, u32)> {
    let r = f64::from(radius.max(1.0)) + 1.0;
    let mut changes = Vec::new();
    for _ in 0..(radius.max(1.0) as usize * 8) {
        if rng.gen_range(0..3) != 0 {
            continue;
        }
        let p = (
            (center[0] + rng.gen_range(-r..=r)).floor() as i32,
            (center[1] + rng.gen_range(-r..=r)).floor() as i32,
            (center[2] + rng.gen_range(-r..=r)).floor() as i32,
        );
        if let Some(state) = ignition_state(world, dim, p) {
            if world.set_block_sync_in(dim, p.0, p.1, p.2, state).is_ok() {
                changes.push((p.0, p.1, p.2, state));
            }
        }
    }
    changes
}

// ---------------------------------------------------------------------------
// Burning entities
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FireDamage {
    InFire,
    OnFire,
    Lava,
    Campfire,
}

impl FireDamage {
    pub fn source(self) -> DamageSource {
        match self {
            Self::InFire => DamageSource::InFire,
            Self::OnFire => DamageSource::OnFire,
            Self::Lava => DamageSource::Lava,
            Self::Campfire => DamageSource::Campfire,
        }
    }
}

/// What the body of an entity touches this tick.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BodyEnv {
    /// Inside a fire block: `Some(false)` fire, `Some(true)` soul fire.
    pub in_fire: Option<bool>,
    pub in_lava: bool,
    /// In water or standing in rain.
    pub wet: bool,
    /// Standing on a lit campfire: `Some(false)` campfire, `Some(true)` soul campfire.
    pub campfire: Option<bool>,
    /// Burns in sunlight this tick (already filtered by mob kind and conditions).
    pub sun_burn: bool,
    /// Immune to fire (fire resistance, nether mobs, creative players).
    pub immune: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FireStep {
    pub damages: [Option<(FireDamage, f32)>; 3],
    /// Whether the entity is burning after this tick.
    pub on_fire: bool,
}

/// Per-entity burning state.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FireTicks {
    /// Remaining burning ticks.
    pub ticks: i32,
    burn_counter: u8,
    hurt_cooldown: u8,
    /// Metadata flag byte last sent (None = nothing sent yet).
    pub sent_flags: Option<i8>,
    age: u32,
    sky_cached: bool,
}

impl FireTicks {
    pub fn on_fire(&self) -> bool {
        self.ticks > 0
    }

    /// Sets the entity on fire for at least `ticks`.
    pub fn ignite(&mut self, ticks: i32) {
        if self.ticks < ticks {
            self.ticks = ticks;
        }
    }

    pub fn extinguish(&mut self) {
        self.ticks = 0;
        self.burn_counter = 0;
    }

    /// One 50 ms tick of burning logic.
    pub fn step(&mut self, env: &BodyEnv) -> FireStep {
        let mut step = FireStep::default();
        self.hurt_cooldown = self.hurt_cooldown.saturating_sub(1);
        if env.immune {
            self.extinguish();
            return step;
        }
        if env.wet {
            self.extinguish();
        }
        let mut n = 0;
        let mut hit = |kind: FireDamage, amount: f32, step: &mut FireStep| {
            step.damages[n] = Some((kind, amount));
            n += 1;
        };
        if env.in_lava {
            self.ignite(BURN_TICKS_LAVA);
            if self.hurt_cooldown == 0 {
                self.hurt_cooldown = BLOCK_HURT_INTERVAL;
                hit(FireDamage::Lava, 4.0, &mut step);
            }
        } else if let Some(soul) = env.in_fire {
            if !env.wet {
                // Refresh only when the counter ran low so the 1 s burn cadence is kept.
                if self.ticks < BURN_TICKS_FIRE - 19 {
                    self.ticks = BURN_TICKS_FIRE;
                }
                if self.hurt_cooldown == 0 {
                    self.hurt_cooldown = BLOCK_HURT_INTERVAL;
                    hit(FireDamage::InFire, if soul { 2.0 } else { 1.0 }, &mut step);
                }
            }
        } else if let Some(soul) = env.campfire {
            if self.hurt_cooldown == 0 {
                self.hurt_cooldown = BLOCK_HURT_INTERVAL;
                hit(FireDamage::Campfire, if soul { 2.0 } else { 1.0 }, &mut step);
            }
        }
        if env.sun_burn && !env.wet && self.ticks <= 0 {
            self.ticks = BURN_TICKS_FIRE;
        }
        if self.ticks > 0 {
            self.burn_counter += 1;
            if self.burn_counter >= 20 {
                self.burn_counter = 0;
                if !env.in_lava {
                    hit(FireDamage::OnFire, 1.0, &mut step);
                }
            }
            self.ticks -= 1;
            if self.ticks == 0 {
                self.burn_counter = 0;
            }
        }
        step.on_fire = self.ticks > 0;
        step
    }
}

/// Mobs that never burn.
pub fn mob_fire_immune(kind: MobKind) -> bool {
    matches!(
        kind,
        MobKind::Blaze | MobKind::Ghast | MobKind::MagmaCube | MobKind::ZombifiedPiglin | MobKind::WitherSkeleton
    )
}

/// Vanilla `isSunBurnTick` conditions for undead (zombies, skeletons).
pub fn sun_burns(
    kind: MobKind,
    dim: Dimension,
    day_time: i64,
    raining: bool,
    sky_exposed: bool,
    wet: bool,
    helmet: bool,
) -> bool {
    kind.burns_in_daylight()
        && dim == Dimension::Overworld
        && mobs::is_daytime(day_time)
        && !raining
        && sky_exposed
        && !wet
        && !helmet
}

fn campfire_kind(state: u32) -> Option<bool> {
    let name = block_name(state);
    if !matches!(name, "campfire" | "soul_campfire") {
        return None;
    }
    let lit = blocks::by_state(state).and_then(|d| d.prop_value(state, "lit")) == Some("true");
    lit.then_some(name == "soul_campfire")
}

/// Samples the blocks touching an entity body at `pos` (feet position).
pub fn sample_body(get: &dyn Fn(Pos) -> u32, pos: [f64; 3], half_width: f64, height: f64) -> BodyEnv {
    let mut env = BodyEnv::default();
    let (x0, x1) = ((pos[0] - half_width).floor() as i32, (pos[0] + half_width).floor() as i32);
    let (z0, z1) = ((pos[2] - half_width).floor() as i32, (pos[2] + half_width).floor() as i32);
    let y0 = pos[1].floor() as i32;
    let y1 = ((pos[1] + height - 0.001).floor() as i32).min(y0 + 3);
    for x in x0..=x1 {
        for z in z0..=z1 {
            for y in y0..=y1 {
                let s = get((x, y, z));
                if is_fire(s) {
                    env.in_fire = Some(env.in_fire.unwrap_or(false));
                } else if is_soul_fire(s) {
                    env.in_fire = Some(true);
                } else if let Some((kind, _)) = crate::block_ticks::fluid_of(s) {
                    match kind {
                        crate::block_ticks::FluidKind::Lava => env.in_lava = true,
                        crate::block_ticks::FluidKind::Water => env.wet = true,
                    }
                }
            }
        }
    }
    let cx = pos[0].floor() as i32;
    let cz = pos[2].floor() as i32;
    env.campfire = campfire_kind(get((cx, y0, cz)));
    env
}

fn body_env(world: &World, dim: Dimension, pos: [f64; 3], half_width: f64, height: f64) -> BodyEnv {
    let get = |p: Pos| read(world, dim, p);
    sample_body(&get, pos, half_width, height)
}

/// Entity Metadata (`0x61`) carrying only the shared flags byte (index 0).
pub fn encode_flags_metadata(entity_id: i32, flags: i8) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_varint(entity_id);
    writer.put_u8(0);
    writer.put_varint(0); // byte serializer
    writer.put_i8(flags);
    writer.put_u8(0xff);
    writer.into_inner()
}

/// Flags byte of a mob (only the fire bit is used).
pub fn mob_flags(on_fire: bool) -> i8 {
    if on_fire {
        FLAG_ON_FIRE
    } else {
        0
    }
}

/// Result of a mob fire step for the entity manager.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MobFireStep {
    pub damages: Vec<(FireDamage, f32)>,
    /// New flags byte to broadcast when the burning state changed.
    pub new_flags: Option<i8>,
}

/// Inputs of a mob fire step.
pub struct MobFireInput<'a> {
    pub world: &'a World,
    pub dim: Dimension,
    pub pos: [f64; 3],
    pub kind: MobKind,
    pub day_time: i64,
    pub raining: bool,
    /// Per-entity salt used to stagger sky-light lookups.
    pub salt: u64,
}

/// One tick of fire logic for a mob; call from the entity tick.
pub fn step_mob(fire: &mut FireTicks, input: &MobFireInput<'_>) -> MobFireStep {
    let mut result = MobFireStep::default();
    let kind = input.kind;
    fire.age = fire.age.wrapping_add(1);
    let immune = mob_fire_immune(kind);
    let mut env = body_env(input.world, input.dim, input.pos, kind.half_width(), kind.height());
    env.immune = immune;
    // Expensive sky exposure lookup only when it matters, every 10 ticks.
    let needs_sky = !immune
        && input.dim == Dimension::Overworld
        && (kind.burns_in_daylight() && mobs::is_daytime(input.day_time) || fire.on_fire() && input.raining);
    if needs_sky {
        if (u64::from(fire.age).wrapping_add(input.salt)) % 10 == 0 {
            let head = (
                input.pos[0].floor() as i32,
                (input.pos[1] + kind.height() - 0.2).floor() as i32,
                input.pos[2].floor() as i32,
            );
            fire.sky_cached = head.1 >= input.dim.min_y()
                && head.1 < input.dim.max_y()
                && input.world.sky_light_sync_in(input.dim, head.0, head.1, head.2) >= 15;
        }
        if input.raining && fire.sky_cached {
            env.wet = true;
        }
    } else {
        fire.sky_cached = false;
    }
    env.sun_burn = sun_burns(kind, input.dim, input.day_time, input.raining, fire.sky_cached, env.wet, false);
    let step = fire.step(&env);
    for d in step.damages.iter().flatten() {
        result.damages.push(*d);
    }
    let flags = mob_flags(step.on_fire);
    if fire.sent_flags.unwrap_or(0) != flags {
        fire.sent_flags = Some(flags);
        result.new_flags = Some(flags);
    }
    result
}

/// Ticks the burning logic of a player connection: sends damage to itself (so
/// armor, invulnerability frames and death messages go through the regular
/// damage path) and keeps the "on fire" metadata flag in sync for viewers.
#[allow(clippy::too_many_arguments)]
pub fn tick_player(
    fire: &mut FireTicks,
    world: &World,
    players: &PlayerRegistry,
    entity_id: i32,
    dim: Dimension,
    pos: [f64; 3],
    game_mode: u8,
    alive: bool,
    fire_resistant: bool,
    level: &LevelState,
) {
    fire.age = fire.age.wrapping_add(1);
    if !alive {
        fire.extinguish();
        return;
    }
    let mut env = body_env(world, dim, pos, 0.3, 1.8);
    env.immune = fire_resistant || game_mode == 1 || game_mode == 3;
    let raining = level.weather.raining || level.weather.thundering;
    if fire.on_fire() && raining && dim == Dimension::Overworld {
        if fire.age % 10 == 0 {
            fire.sky_cached = world.sky_light_sync_in(dim, pos[0].floor() as i32, (pos[1] + 1.5).floor() as i32, pos[2].floor() as i32) >= 15;
        }
        if fire.sky_cached {
            env.wet = true;
        }
    }
    let step = fire.step(&env);
    for (kind, amount) in step.damages.iter().flatten() {
        players.send_command(
            entity_id,
            PlayerCommand::Damage { amount: *amount, source: kind.source(), attacker: None, knockback: Vec::new() },
        );
    }
    let Some(snapshot) = players.find_by_entity(entity_id) else {
        return;
    };
    let mut flags = 0_i8;
    if snapshot.sneaking && snapshot.sleeping.is_none() {
        flags |= FLAG_SNEAKING;
    }
    if snapshot.sprinting && snapshot.sleeping.is_none() {
        flags |= FLAG_SPRINTING;
    }
    if step.on_fire {
        flags |= FLAG_ON_FIRE;
    }
    let refresh = step.on_fire && fire.age % 40 == 0;
    if fire.sent_flags != Some(flags) && !(fire.sent_flags.is_none() && flags == 0) || refresh {
        fire.sent_flags = Some(flags);
        players.broadcast_near(
            dim,
            pos[0],
            pos[2],
            Packet::new(play::SERVER_ENTITY_METADATA_ID, encode_flags_metadata(entity_id, flags)),
            None,
        );
    }
}

/// Ticks of burning from fire aspect level `level` (4 seconds per level).
pub const fn fire_aspect_ticks(level: u8) -> i32 {
    level as i32 * 4 * 20
}

/// Ticks of burning from a flame arrow (5 seconds).
pub const FLAME_ARROW_TICKS: i32 = 5 * 20;
/// Ticks of burning from a blaze small fireball (5 seconds).
pub const SMALL_FIREBALL_TICKS: i32 = 5 * 20;

#[cfg(test)]
mod tests {
    use super::*;
    use rand::{rngs::StdRng, SeedableRng};
    use std::collections::HashMap;

    fn st(name: &str) -> u32 {
        blocks::by_name(name).unwrap().default_state
    }

    struct Grid(HashMap<Pos, u32>);
    impl Grid {
        fn new() -> Self {
            Grid(HashMap::new())
        }
        fn put(&mut self, p: Pos, s: u32) {
            self.0.insert(p, s);
        }
        fn floor(&mut self, y: i32, r: i32, name: &str) {
            for x in -r..=r {
                for z in -r..=r {
                    self.put((x, y, z), st(name));
                }
            }
        }
        fn get(&self, p: Pos) -> u32 {
            self.0.get(&p).copied().unwrap_or(blocks::AIR)
        }
    }

    fn run(grid: &Grid, pos: Pos, rng: &mut StdRng, raining: bool, difficulty: u8) -> FireOutcome {
        let get = |p: Pos| grid.get(p);
        let rain = |_p: Pos| raining;
        let ctx = FireTickCtx { get: &get, rain_at: &rain, dim: Dimension::Overworld, difficulty, high_burnout: false };
        tick_fire(&ctx, pos, rng)
    }

    #[test]
    fn block_ids_match_data() {
        assert_eq!(blocks::by_name("fire").unwrap().min_state, FIRE_FIRST);
        assert_eq!(blocks::by_name("fire").unwrap().max_state, FIRE_LAST);
        assert_eq!(blocks::by_name("soul_fire").unwrap().default_state, SOUL_FIRE);
        assert!(is_fire(blocks::FIRE));
        assert_eq!(fire_age(blocks::FIRE), 0);
        let s = fire_state(7, [true, false, false, true, false]);
        assert_eq!(fire_age(s), 7);
        assert_eq!(fire_def().prop_value(s, "east"), Some("true"));
        assert_eq!(fire_def().prop_value(s, "north"), Some("false"));
        assert_eq!(fire_def().prop_value(s, "up"), Some("true"));
        assert_eq!(fire_state(0, [false; 5]), blocks::FIRE);
    }

    #[test]
    fn flammability_table_matches_vanilla() {
        assert_eq!(flammability_of_name("oak_planks"), Some((5, 20)));
        assert_eq!(flammability_of_name("spruce_slab"), Some((5, 20)));
        assert_eq!(flammability_of_name("birch_fence"), Some((5, 20)));
        assert_eq!(flammability_of_name("oak_fence_gate"), Some((5, 20)));
        assert_eq!(flammability_of_name("oak_log"), Some((5, 5)));
        assert_eq!(flammability_of_name("stripped_oak_log"), Some((5, 5)));
        assert_eq!(flammability_of_name("dark_oak_wood"), Some((5, 5)));
        assert_eq!(flammability_of_name("oak_leaves"), Some((30, 60)));
        assert_eq!(flammability_of_name("red_wool"), Some((30, 60)));
        assert_eq!(flammability_of_name("white_carpet"), Some((60, 20)));
        assert_eq!(flammability_of_name("tnt"), Some((15, 100)));
        assert_eq!(flammability_of_name("bookshelf"), Some((30, 20)));
        assert_eq!(flammability_of_name("short_grass"), Some((60, 100)));
        assert_eq!(flammability_of_name("vine"), Some((15, 100)));
        assert_eq!(flammability_of_name("hay_block"), Some((60, 20)));
        assert_eq!(flammability_of_name("coal_block"), Some((5, 5)));
        // Nether woods, doors and stone do not burn.
        assert_eq!(flammability_of_name("crimson_planks"), None);
        assert_eq!(flammability_of_name("oak_door"), None);
        assert_eq!(flammability_of_name("stone"), None);
        assert_eq!(flammability_of_name("netherrack"), None);
        assert!(blocks::by_name("tnt").is_some() && ignite_odds(st("tnt")) == 15);
        assert_eq!(burn_odds(st("oak_planks")), 20);
    }

    #[test]
    fn fire_without_fuel_burns_out() {
        // Fire on bare stone with no flammable neighbors: removed once age > 3 only
        // for non-sturdy floors, but stone floor keeps it until it can't survive.
        let mut g = Grid::new();
        g.floor(0, 3, "stone");
        let pos = (0, 1, 0);
        g.put(pos, blocks::FIRE);
        let mut rng = StdRng::seed_from_u64(1);
        // Stone below is sturdy: survives, but there is no fuel so (age <= 3) it stays...
        let o = run(&g, pos, &mut rng, false, 2);
        assert!(!o.sets.iter().any(|(p, s)| *p == pos && *s == blocks::AIR));
        // ...and once aged past 3 it burns out.
        g.put(pos, fire_state(4, [false; 5]));
        let o = run(&g, pos, &mut rng, false, 2);
        assert!(o.sets.contains(&(pos, blocks::AIR)));
    }

    #[test]
    fn fire_over_air_is_removed() {
        let mut g = Grid::new();
        let pos = (0, 5, 0);
        g.put(pos, blocks::FIRE);
        let mut rng = StdRng::seed_from_u64(2);
        let o = run(&g, pos, &mut rng, false, 2);
        assert_eq!(o.sets, vec![(pos, blocks::AIR)]);
    }

    #[test]
    fn netherrack_fire_never_burns_out() {
        let mut g = Grid::new();
        g.floor(0, 3, "netherrack");
        let pos = (0, 1, 0);
        for seed in 0..200 {
            g.put(pos, fire_state(15, [false; 5]));
            let mut rng = StdRng::seed_from_u64(seed);
            let o = run(&g, pos, &mut rng, false, 2);
            assert!(!o.sets.contains(&(pos, blocks::AIR)), "seed {seed}");
        }
    }

    #[test]
    fn rain_extinguishes_exposed_fire() {
        let mut g = Grid::new();
        g.floor(0, 3, "stone");
        let pos = (0, 1, 0);
        let mut rained = 0;
        for seed in 0..400 {
            g.put(pos, fire_state(15, [false; 5]));
            let mut rng = StdRng::seed_from_u64(seed);
            let o = run(&g, pos, &mut rng, true, 2);
            if o.rained_out {
                rained += 1;
                assert_eq!(o.sets, vec![(pos, blocks::AIR)]);
            }
        }
        // age 15: 0.2 + 15 * 0.03 = 0.65
        assert!((200..320).contains(&rained), "rained out {rained}/400");
        // No rain: never.
        g.put(pos, fire_state(15, [false; 5]));
        let mut rng = StdRng::seed_from_u64(5);
        assert!(!run(&g, pos, &mut rng, false, 2).rained_out);
        // Netherrack fire is immune to rain.
        g.floor(0, 3, "netherrack");
        g.put(pos, fire_state(15, [false; 5]));
        for seed in 0..100 {
            let mut rng = StdRng::seed_from_u64(seed);
            assert!(!run(&g, pos, &mut rng, true, 2).rained_out);
        }
    }

    #[test]
    fn spread_probability_matches_formula() {
        // Fire (age 0) on a stone floor next to a wool block: the air block above the
        // floor at (1, 1, 0) is the fire's neighbor; wool at (2, 1, 0) gives ignite odds 30
        // to the air block (1, 1, 0)... measure the empirical ignition rate of (1,1,0)
        // against the vanilla formula: P = (odds + 40 + diff*7)/(age+30) -> / rate(100).
        let mut g = Grid::new();
        g.floor(0, 4, "stone");
        let pos = (0, 1, 0);
        g.put(pos, blocks::FIRE);
        g.put((2, 1, 0), st("white_wool"));
        g.put((2, 2, 0), st("white_wool"));
        g.put((0, 2, 0), st("oak_planks")); // adjacent fuel keeps the fire alive and spreading
        let target = (1, 1, 0);
        let n = 5000;
        let mut hits = 0;
        for seed in 0..n {
            let mut rng = StdRng::seed_from_u64(seed);
            let o = run(&g, pos, &mut rng, false, 2);
            if o.sets.iter().any(|(p, s)| *p == target && is_fire(*s)) {
                hits += 1;
            }
        }
        // odds = 30 (wool neighbor), o = (30 + 40 + 14) / 30 = 2 (integer), rate 100:
        // P(rand(100) <= 2) = 3 / 100 = 0.03.
        let rate = f64::from(hits) / f64::from(n as u32);
        assert!((rate - 0.03).abs() < 0.006, "rate {rate}");
        // Harder difficulty never lowers the chance.
        let mut hard = 0;
        for seed in 0..n {
            let mut rng = StdRng::seed_from_u64(seed);
            if run(&g, pos, &mut rng, false, 3).sets.iter().any(|(p, s)| *p == target && is_fire(*s)) {
                hard += 1;
            }
        }
        assert!(hard >= hits - 100);
    }

    #[test]
    fn fire_consumes_flammable_neighbors() {
        // Leaves (burn odds 60): chance per tick = 60 / 300 for horizontal neighbors.
        let mut g = Grid::new();
        g.floor(0, 4, "stone");
        let pos = (0, 1, 0);
        g.put(pos, blocks::FIRE);
        g.put((1, 1, 0), st("oak_leaves"));
        let mut burnt = 0;
        let n = 10000;
        for seed in 0..n {
            let mut rng = StdRng::seed_from_u64(seed);
            let o = run(&g, pos, &mut rng, false, 2);
            if o.sets.iter().any(|(p, _)| *p == (1, 1, 0)) {
                burnt += 1;
            }
        }
        let rate = f64::from(burnt) / f64::from(n as u32);
        assert!((rate - 60.0 / 300.0).abs() < 0.02, "rate {rate}");
    }

    #[test]
    fn fire_ignites_tnt() {
        let mut g = Grid::new();
        g.floor(0, 4, "stone");
        let pos = (0, 1, 0);
        g.put(pos, blocks::FIRE);
        g.put((1, 1, 0), st("tnt"));
        let mut ignited = false;
        for seed in 0..200 {
            let mut rng = StdRng::seed_from_u64(seed);
            let o = run(&g, pos, &mut rng, false, 2);
            if o.ignite_tnt.contains(&(1, 1, 0)) {
                ignited = true;
                // TNT is primed, not replaced by fire or air.
                assert!(!o.sets.iter().any(|(p, _)| *p == (1, 1, 0)));
            }
        }
        assert!(ignited);
    }

    #[test]
    fn placement_state_sets_faces_from_neighbors() {
        let mut g = Grid::new();
        // Wall of planks to the east, nothing below the fire position.
        let pos = (0, 5, 0);
        g.put((1, 5, 0), st("oak_planks"));
        g.put((0, 6, 0), st("oak_planks"));
        let get = |p: Pos| g.get(p);
        let s = placement_state(&get, pos, 3);
        assert_eq!(fire_age(s), 3);
        assert_eq!(fire_def().prop_value(s, "east"), Some("true"));
        assert_eq!(fire_def().prop_value(s, "up"), Some("true"));
        assert_eq!(fire_def().prop_value(s, "west"), Some("false"));
        // On a solid floor: plain floor fire.
        g.put((0, 4, 0), st("stone"));
        let get = |p: Pos| g.get(p);
        assert_eq!(placement_state(&get, pos, 0), blocks::FIRE);
        // Soul sand gives soul fire.
        g.put((0, 4, 0), st("soul_sand"));
        let get = |p: Pos| g.get(p);
        assert_eq!(placement_state(&get, pos, 0), SOUL_FIRE);
    }

    #[test]
    fn shape_update_drops_unsupported_fire() {
        let mut g = Grid::new();
        let pos = (0, 5, 0);
        g.put(pos, blocks::FIRE);
        let get = |p: Pos| g.get(p);
        assert_eq!(shape_update(&get, pos, blocks::FIRE), Some(blocks::AIR));
        let mut g2 = Grid::new();
        g2.put(pos, blocks::FIRE);
        g2.put((0, 6, 0), st("oak_planks"));
        let get2 = |p: Pos| g2.get(p);
        let new = shape_update(&get2, pos, blocks::FIRE).unwrap();
        assert_eq!(fire_def().prop_value(new, "up"), Some("true"));
    }

    #[test]
    fn lava_ignites_flammable_blocks_above() {
        let mut g = Grid::new();
        let lava = (0, 5, 0);
        g.put(lava, blocks::LAVA);
        g.put((0, 6, 0), st("oak_planks"));
        g.put((1, 5, 0), st("oak_planks"));
        let mut lit = false;
        for seed in 0..300 {
            let mut rng = StdRng::seed_from_u64(seed);
            let get = |p: Pos| g.get(p);
            if let Some((p, s)) = lava_random_tick(&get, lava, &mut rng) {
                assert!(is_any_fire(s));
                assert!(p.1 >= 5);
                lit = true;
            }
        }
        assert!(lit);
    }

    fn lava_env() -> BodyEnv {
        BodyEnv { in_lava: true, ..BodyEnv::default() }
    }

    #[test]
    fn standing_in_fire_ignites_and_burns() {
        let mut f = FireTicks::default();
        let env = BodyEnv { in_fire: Some(false), ..BodyEnv::default() };
        let mut total = 0.0;
        let mut kinds = Vec::new();
        for _ in 0..60 {
            let s = f.step(&env);
            for (k, a) in s.damages.iter().flatten() {
                total += a;
                kinds.push(*k);
            }
        }
        assert!(f.on_fire());
        assert!(kinds.contains(&FireDamage::InFire));
        assert!(kinds.contains(&FireDamage::OnFire));
        // 6 in_fire hits (every 10 ticks) + 3 on_fire ticks (every 20 ticks).
        assert!((8.0..=10.0).contains(&total), "total {total}");
    }

    #[test]
    fn soul_fire_hurts_twice_as_much() {
        let mut f = FireTicks::default();
        let s = f.step(&BodyEnv { in_fire: Some(true), ..BodyEnv::default() });
        assert_eq!(s.damages[0], Some((FireDamage::InFire, 2.0)));
    }

    #[test]
    fn lava_deals_four_and_sets_fire_for_15_seconds() {
        let mut f = FireTicks::default();
        let s = f.step(&lava_env());
        assert_eq!(s.damages[0], Some((FireDamage::Lava, 4.0)));
        assert!(f.ticks >= BURN_TICKS_LAVA - 1);
        // Next hit only after the interval.
        for _ in 0..(BLOCK_HURT_INTERVAL - 1) {
            assert!(f.step(&lava_env()).damages[0].is_none());
        }
        assert!(f.step(&lava_env()).damages[0].is_some());
    }

    #[test]
    fn burning_entity_takes_one_damage_per_second_then_stops() {
        let mut f = FireTicks::default();
        f.ignite(60);
        let mut dmg = 0.0;
        for _ in 0..80 {
            for (k, a) in f.step(&BodyEnv::default()).damages.iter().flatten() {
                assert_eq!(*k, FireDamage::OnFire);
                dmg += a;
            }
        }
        assert_eq!(dmg, 3.0);
        assert!(!f.on_fire());
    }

    #[test]
    fn water_and_rain_extinguish() {
        let mut f = FireTicks::default();
        f.ignite(200);
        let s = f.step(&BodyEnv { wet: true, ..BodyEnv::default() });
        assert!(!s.on_fire);
        assert_eq!(f.ticks, 0);
        // Wet entities do not ignite from sun or fire blocks.
        let s = f.step(&BodyEnv { wet: true, in_fire: Some(false), sun_burn: true, ..BodyEnv::default() });
        assert!(!s.on_fire);
        assert!(s.damages.iter().all(Option::is_none));
    }

    #[test]
    fn fire_resistance_prevents_damage_and_ignition() {
        let mut f = FireTicks::default();
        f.ignite(200);
        for _ in 0..100 {
            let s = f.step(&BodyEnv { in_lava: true, in_fire: Some(false), immune: true, ..BodyEnv::default() });
            assert!(s.damages.iter().all(Option::is_none));
            assert!(!s.on_fire);
        }
        assert!(!mob_fire_immune(MobKind::Zombie));
        assert!(mob_fire_immune(MobKind::Blaze));
        assert!(mob_fire_immune(MobKind::WitherSkeleton));
    }

    #[test]
    fn campfire_hurts_without_igniting() {
        let mut f = FireTicks::default();
        let s = f.step(&BodyEnv { campfire: Some(false), ..BodyEnv::default() });
        assert_eq!(s.damages[0], Some((FireDamage::Campfire, 1.0)));
        assert!(!f.on_fire());
    }

    #[test]
    fn undead_burn_in_daylight_only_when_exposed() {
        let o = Dimension::Overworld;
        assert!(sun_burns(MobKind::Zombie, o, 1000, false, true, false, false));
        assert!(sun_burns(MobKind::Skeleton, o, 1000, false, true, false, false));
        assert!(!sun_burns(MobKind::Zombie, o, 18_000, false, true, false, false), "night");
        assert!(!sun_burns(MobKind::Zombie, o, 1000, true, true, false, false), "rain");
        assert!(!sun_burns(MobKind::Zombie, o, 1000, false, false, false, false), "under a roof");
        assert!(!sun_burns(MobKind::Zombie, o, 1000, false, true, true, false), "in water");
        assert!(!sun_burns(MobKind::Zombie, o, 1000, false, true, false, true), "helmet");
        assert!(!sun_burns(MobKind::Spider, o, 1000, false, true, false, false));
        assert!(!sun_burns(MobKind::Zombie, Dimension::Nether, 1000, false, true, false, false));
        // Sun burning ignites for 8 seconds and then hurts once a second.
        let mut f = FireTicks::default();
        let env = BodyEnv { sun_burn: true, ..BodyEnv::default() };
        let mut dmg = 0.0;
        for _ in 0..100 {
            dmg += f.step(&env).damages.iter().flatten().map(|d| d.1).sum::<f32>();
        }
        assert_eq!(dmg, 5.0);
        assert!(f.on_fire());
    }

    #[test]
    fn fire_aspect_ticks_are_four_seconds_per_level() {
        assert_eq!(fire_aspect_ticks(1), 80);
        assert_eq!(fire_aspect_ticks(2), 160);
    }

    #[test]
    fn metadata_packet_layout() {
        let bytes = encode_flags_metadata(5, FLAG_ON_FIRE);
        assert_eq!(bytes, vec![5, 0, 0, 1, 0xff]);
        assert_eq!(mob_flags(true), 1);
        assert_eq!(mob_flags(false), 0);
    }

    #[test]
    fn damage_type_ids_match_registry() {
        let (_, entries) = mc_protocol::registries::SYNCED_REGISTRIES
            .iter()
            .find(|(name, _)| *name == "minecraft:damage_type")
            .unwrap();
        for (source, name) in [
            (DamageSource::InFire, "minecraft:in_fire"),
            (DamageSource::OnFire, "minecraft:on_fire"),
            (DamageSource::Lava, "minecraft:lava"),
            (DamageSource::Campfire, "minecraft:campfire"),
        ] {
            assert_eq!(entries[source.type_id() as usize], name);
        }
    }

    #[test]
    fn body_sampling_detects_fire_lava_water() {
        let mut g = Grid::new();
        g.put((0, 5, 0), blocks::FIRE);
        let get = |p: Pos| g.get(p);
        assert_eq!(sample_body(&get, [0.5, 5.0, 0.5], 0.3, 1.8).in_fire, Some(false));
        assert_eq!(sample_body(&get, [5.5, 5.0, 0.5], 0.3, 1.8).in_fire, None);
        g.put((0, 5, 0), SOUL_FIRE);
        let get = |p: Pos| g.get(p);
        assert_eq!(sample_body(&get, [0.5, 5.0, 0.5], 0.3, 1.8).in_fire, Some(true));
        g.put((0, 6, 0), blocks::LAVA);
        g.put((3, 5, 0), blocks::WATER);
        let get = |p: Pos| g.get(p);
        assert!(sample_body(&get, [0.5, 5.0, 0.5], 0.3, 1.8).in_lava);
        assert!(sample_body(&get, [3.5, 5.0, 0.5], 0.3, 1.8).wet);
    }
}

#[cfg(test)]
mod integration_tests {
    use std::sync::Arc;

    use uuid::Uuid;

    use super::*;
    use crate::{
        block_ticks::BlockTickManager,
        combat::{self, AttackerState},
        config::WorldConfig,
        entities::EntityManager,
        game_state::{GameState, LevelState},
        inventory::ItemStack,
        players::JoinInfo,
    };

    const FLOOR_Y: i32 = 150;

    struct H {
        world: Arc<World>,
        players: Arc<PlayerRegistry>,
        entities: Arc<EntityManager>,
        ticks: Arc<BlockTickManager>,
    }

    impl H {
        fn new(level: LevelState) -> Self {
            let world = Arc::new(
                World::open(WorldConfig {
                    path: std::env::temp_dir().join(format!("rustmc-fire-{}", rand::random::<u64>())),
                    ..WorldConfig::default()
                })
                .unwrap(),
            );
            let players = Arc::new(PlayerRegistry::new());
            let game = GameState::in_memory(level);
            let entities = EntityManager::with_game(players.clone(), world.clone(), game.clone());
            let ticks = BlockTickManager::new(world.clone(), players.clone(), entities.clone());
            ticks.set_game(game);
            let h = Self { world, players, entities, ticks };
            for x in -8..=8 {
                for z in -8..=8 {
                    h.put(x, FLOOR_Y, z, blocks::STONE);
                }
            }
            h
        }

        fn put(&self, x: i32, y: i32, z: i32, s: u32) {
            self.world.set_block_sync(x, y, z, s).unwrap();
        }

        fn at(&self, x: i32, y: i32, z: i32) -> u32 {
            self.world.block_state_sync(x, y, z).unwrap()
        }

        fn run(&self, ticks: usize) {
            for _ in 0..ticks {
                self.ticks.tick();
            }
        }
    }

    impl Drop for H {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(self.world.root());
        }
    }

    fn wool() -> u32 {
        blocks::by_name("white_wool").unwrap().default_state
    }

    #[test]
    fn fire_spreads_to_and_consumes_wool_in_the_world() {
        let h = H::new(LevelState::default());
        let y = FLOOR_Y + 1;
        for x in 1..=3 {
            h.put(x, y, 0, wool());
        }
        h.put(0, y, 0, blocks::FIRE);
        h.run(4000);
        let changed = (1..=3).filter(|x| h.at(*x, y, 0) != wool()).count();
        assert!(changed >= 1, "fire never touched the wool");
    }

    #[test]
    fn do_fire_tick_false_freezes_fire() {
        let mut level = LevelState::default();
        level.rules.set("doFireTick", "false").unwrap();
        let h = H::new(level);
        let y = FLOOR_Y + 1;
        for x in 1..=3 {
            h.put(x, y, 0, wool());
        }
        h.put(0, y, 0, blocks::FIRE);
        h.run(4000);
        assert!((1..=3).all(|x| h.at(x, y, 0) == wool()));
        assert!(is_fire(h.at(0, y, 0)));
    }

    #[test]
    fn unsupported_fire_disappears_and_sides_follow_neighbors() {
        let h = H::new(LevelState::default());
        let y = FLOOR_Y + 5;
        h.put(0, y, 0, blocks::FIRE);
        h.run(5);
        assert_eq!(h.at(0, y, 0), blocks::AIR, "fire floating in the air is removed");
        // Fire against a plank wall (nothing below) gets its side face set by the neighbor scan.
        let planks = blocks::by_name("oak_planks").unwrap().default_state;
        h.put(2, FLOOR_Y + 3, 0, planks);
        h.put(1, FLOOR_Y + 3, 0, blocks::FIRE);
        h.run(3);
        let s = h.at(1, FLOOR_Y + 3, 0);
        assert!(is_fire(s));
        assert_eq!(fire_def().prop_value(s, "east"), Some("true"));
        assert_eq!(fire_def().prop_value(s, "west"), Some("false"));
    }

    #[test]
    fn fire_ignites_tnt_in_the_world() {
        let h = H::new(LevelState::default());
        let y = FLOOR_Y + 1;
        let tnt = blocks::by_name("tnt").unwrap().default_state;
        h.put(1, y, 0, tnt);
        h.put(0, y, 0, blocks::FIRE);
        let mut lit = false;
        for _ in 0..3000 {
            h.ticks.tick();
            if h.ticks.redstone().primed_tnt_count() > 0 || h.at(1, y, 0) != tnt {
                lit = true;
                break;
            }
        }
        assert!(lit, "TNT next to fire was never ignited");
    }

    #[test]
    fn netherrack_fire_survives_and_flint_placement_sets_state() {
        let h = H::new(LevelState::default());
        let y = FLOOR_Y + 1;
        h.put(0, FLOOR_Y, 0, blocks::NETHERRACK);
        h.put(0, y, 0, fire_state(15, [false; 5]));
        h.run(2000);
        assert!(is_fire(h.at(0, y, 0)), "netherrack fire burns forever");
        // Igniter state: soul sand -> soul fire, planks wall -> side face.
        h.put(3, FLOOR_Y, 3, blocks::SOUL_SAND);
        assert_eq!(ignition_state(&h.world, Dimension::Overworld, (3, y, 3)), Some(SOUL_FIRE));
        assert_eq!(ignition_state(&h.world, Dimension::Overworld, (5, y, 5)), Some(blocks::FIRE));
        assert_eq!(ignition_state(&h.world, Dimension::Overworld, (5, y + 5, 5)), None);
    }

    #[test]
    fn lava_pass_ignites_flammable_blocks_next_to_lava() {
        let h = H::new(LevelState::default());
        let id = h.players.allocate_entity_id();
        let _rx = h
            .players
            .join(JoinInfo {
                entity_id: id,
                uuid: Uuid::from_u128(77),
                username: "Lavaman".into(),
                properties: Vec::new(),
                game_mode: 0,
                x: 8.5,
                y: f64::from(FLOOR_Y + 1),
                z: 8.5,
                yaw: 0.0,
                pitch: 0.0,
            })
            .unwrap();
        let y = FLOOR_Y + 1;
        h.put(8, y, 8, blocks::LAVA);
        let planks = blocks::by_name("oak_planks").unwrap().default_state;
        h.put(8, y + 1, 8, blocks::AIR);
        h.put(9, y + 1, 8, planks);
        h.world.chunk_packet_sync_in(Dimension::Overworld, 0, 0).unwrap();
        // Midpoint draws select the player's block, then one step straight up.
        let mut rng = rand::rngs::mock::StepRng::new(0x8000_0000, 0);
        let off = FireRules { do_fire_tick: false, ..FireRules::default() };
        assert!(lava_pass(&h.world, &h.players, &off, 1, &mut rng).is_empty());
        let result = lava_pass(&h.world, &h.players, &FireRules::default(), 1, &mut rng);
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].0, Dimension::Overworld);
        assert!(matches!(result[0].1.as_slice(), [(8, fy, 8, s)] if *fy == y + 1 && is_any_fire(*s)));
    }

    #[test]
    fn lava_pass_does_not_load_cold_sampled_chunks() {
        let h = H::new(LevelState::default());
        let id = h.players.allocate_entity_id();
        let _rx = h.players.join(JoinInfo {
            entity_id: id, uuid: Uuid::from_u128(78), username: "ColdLava".into(),
            properties: Vec::new(), game_mode: 0, x: 1024.5,
            y: f64::from(FLOOR_Y + 1), z: 1024.5, yaw: 0.0, pitch: 0.0,
        }).unwrap();
        let dim = Dimension::Overworld;
        let mut rng = rand::rngs::mock::StepRng::new(0x8000_0000, 0);
        assert!(lava_pass(&h.world, &h.players, &FireRules::default(), 1, &mut rng).is_empty());
        assert!(h.world.with_cached_chunk(dim, (64, 64), |_| ()).is_none());
    }

    fn level_at(time: i64) -> LevelState {
        LevelState { time_of_day: time, ..LevelState::default() }
    }

    #[test]
    fn zombie_burns_in_daylight_and_not_at_night_and_does_not_despawn() {
        let day = H::new(level_at(1000));
        let z = day.entities.spawn_mob(crate::mobs::MobKind::Zombie, [0.5, f64::from(FLOOR_Y + 1), 0.5], false);
        let before = day.entities.get(z).unwrap().health;
        for _ in 0..80 {
            day.entities.tick();
        }
        let snap = day.entities.get(z).expect("zombies no longer despawn at dawn");
        assert!(snap.health < before, "zombie should have taken burn damage");
        assert!(day.entities.is_burning(z));

        let night = H::new(level_at(18_000));
        let z = night.entities.spawn_mob(crate::mobs::MobKind::Zombie, [0.5, f64::from(FLOOR_Y + 1), 0.5], true);
        let before = night.entities.get(z).unwrap().health;
        for _ in 0..80 {
            night.entities.tick();
        }
        assert_eq!(night.entities.get(z).unwrap().health, before);
        assert!(!night.entities.is_burning(z));
    }

    #[test]
    fn mob_standing_in_fire_burns_and_blaze_does_not() {
        let h = H::new(level_at(18_000));
        let y = FLOOR_Y + 1;
        h.put(0, y, 0, blocks::FIRE);
        let cow = h.entities.spawn_mob(crate::mobs::MobKind::Cow, [0.5, f64::from(y), 0.5], true);
        let before = h.entities.get(cow).unwrap().health;
        for _ in 0..30 {
            h.entities.tick();
        }
        assert!(h.entities.get(cow).unwrap().health < before);
        assert!(h.entities.is_burning(cow));
        let blaze = h.entities.spawn_mob(crate::mobs::MobKind::Blaze, [0.5, f64::from(y), 0.5], true);
        assert!(!h.entities.ignite_mob(blaze, 100));
    }

    #[test]
    fn fire_aspect_sets_attacked_mob_on_fire() {
        let h = H::new(level_at(18_000));
        let y = FLOOR_Y + 1;
        let cow = h.entities.spawn_mob(crate::mobs::MobKind::Cow, [0.5, f64::from(y), 2.5], true);
        let mut state = h.world.spawn_state();
        state.x = 0.5;
        state.y = f64::from(y);
        state.z = 0.5;
        state.game_mode = 0;
        let mut sword = ItemStack::new(911, 1);
        assert!(sword.set_enchant(crate::enchant::ids::FIRE_ASPECT, 2));
        *state.inventory.selected_slot_mut() = sword;
        let mut sprinting = false;
        let mut last_attack = 0;
        let ok = combat::handle_attack(
            &h.players,
            &h.entities,
            true,
            AttackerState {
                entity_id: 999_999,
                name: "Tester",
                state: &mut state,
                sprinting: &mut sprinting,
                fall_distance: 0.0,
                last_attack_tick: &mut last_attack,
                damage_bonus: 0.0,
            },
            cow,
            100,
        );
        assert!(ok);
        assert!(h.entities.is_burning(cow));
        // And without fire aspect nothing burns.
        let cow2 = h.entities.spawn_mob(crate::mobs::MobKind::Cow, [3.5, f64::from(y), 2.5], true);
        state.x = 3.5;
        *state.inventory.selected_slot_mut() = ItemStack::new(911, 1);
        combat::handle_attack(
            &h.players,
            &h.entities,
            true,
            AttackerState {
                entity_id: 999_999,
                name: "Tester",
                state: &mut state,
                sprinting: &mut sprinting,
                fall_distance: 0.0,
                last_attack_tick: &mut last_attack,
                damage_bonus: 0.0,
            },
            cow2,
            200,
        );
        assert!(!h.entities.is_burning(cow2));
    }

    #[test]
    fn burning_mob_metadata_is_broadcast_and_included_on_spawn() {
        let h = H::new(level_at(18_000));
        let y = FLOOR_Y + 1;
        let id = h.players.allocate_entity_id();
        let mut rx = h
            .players
            .join(JoinInfo {
                entity_id: id,
                uuid: Uuid::from_u128(78),
                username: "Watcher".into(),
                properties: Vec::new(),
                game_mode: 0,
                x: 6.5,
                y: f64::from(y),
                z: 0.5,
                yaw: 0.0,
                pitch: 0.0,
            })
            .unwrap();
        let cow = h.entities.spawn_mob(crate::mobs::MobKind::Cow, [0.5, f64::from(y), 0.5], true);
        h.entities.tick();
        assert!(h.entities.ignite_mob(cow, 100));
        h.entities.tick();
        let expected = encode_flags_metadata(cow, FLAG_ON_FIRE);
        let mut saw = false;
        while let Ok(p) = rx.try_recv() {
            saw |= p.id == play::SERVER_ENTITY_METADATA_ID && p.payload == expected;
        }
        assert!(saw, "viewers must receive the on-fire flag");
    }
}
