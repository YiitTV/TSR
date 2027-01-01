#![allow(dead_code)]

//! Bone meal, the composter and the farming tools (hoe, shovel, axe, honeycomb) applied by
//! players and dispensers.
//!
//! [`apply_bonemeal`] is the pure rule (vanilla `BoneMealItem.applyBonemeal` + the
//! `BonemealableBlock` implementations); [`use_item_on_block`] is the world-level driver used by
//! the connection for items used on blocks, [`dispense_bonemeal`] by dispensers.

use std::{cell::RefCell, collections::HashMap};

use mc_protocol::codec::PacketWriter;
use rand::Rng;

use crate::{
    farming::*,
    game_state::GameState,
    inventory::ItemStack,
    players::{Packet, PlayerRegistry},
    random_ticks::{PassRules, PassResult, apply_acts_with_protection, with_live_env},
    spawn_protection::SpawnProtection,
    world::{Dimension, World},
    worldgen::features::data as wd,
};

/// Item id of `bone_meal` (`items.json`).
pub const ITEM_BONE_MEAL: u32 = 1082;

/// Level event of bone meal growth particles (`LevelEvent.PARTICLES_AND_SOUND_PLANT_GROWTH`).
pub const EVENT_BONEMEAL: i32 = 1505;

/// `world_event` packet (`protocol.json` 0x2d).
pub fn world_event_packet(effect: i32, pos: Pos, data: i32) -> Packet {
    let mut w = PacketWriter::new();
    w.put_i32(effect);
    w.put_position(pos.0, pos.1, pos.2);
    w.put_i32(data);
    w.put_u8(0);
    Packet::new(crate::end_dragon::SERVER_WORLD_EVENT_ID, w.into_inner())
}

/// Places a double plant (lower + upper half) at `pos`.
fn double_plant(name: &str, pos: Pos) -> Vec<Act> {
    vec![
        Act::Set(pos, st(name, &[("half", "lower")])),
        Act::Set(add(pos, UP), st(name, &[("half", "upper")])),
    ]
}

/// Bone meal on grass-like blocks: scatters grass, tall grass and flowers (vanilla `GrassBlock.performBonemeal`).
fn grass_bonemeal(env: &Env, pos: Pos, rng: &mut impl Rng) -> Vec<Act> {
    let overlay: RefCell<HashMap<Pos, u32>> = RefCell::new(HashMap::new());
    let mut acts = vec![];
    let above = add(pos, UP);
    'outer: for i in 0..128 {
        let mut p = above;
        for _ in 0..(i / 16) {
            p = (
                p.0 + rng.gen_range(0..3) - 1,
                p.1 + (rng.gen_range(0..3) - 1) * rng.gen_range(0..3) / 2,
                p.2 + rng.gen_range(0..3) - 1,
            );
            let (below, here) = overlay_env(env, &overlay, |e| (e.g(add(p, DOWN)), e.g(p)));
            if nm(below) != "grass_block" || is_full_block(here) {
                continue 'outer;
            }
        }
        let bs = overlay_env(env, &overlay, |e| e.g(p));
        if nm(bs) == "short_grass" && rng.gen_range(0..10) == 0 {
            let up_air = overlay_env(env, &overlay, |e| e.air(add(p, UP)));
            if up_air {
                for a in double_plant("tall_grass", p) {
                    if let Act::Set(q, s) = &a {
                        overlay.borrow_mut().insert(*q, *s);
                    }
                    acts.push(a);
                }
            }
        }
        if is_air(bs) && !overlay.borrow().contains_key(&p) {
            let state = if rng.gen_range(0..8) == 0 {
                // Biome flower feature (approximated by the plains mix).
                let flowers = ["dandelion", "poppy", "azure_bluet", "oxeye_daisy", "cornflower"];
                id(flowers[rng.gen_range(0..2)])
            } else {
                id("short_grass")
            };
            overlay.borrow_mut().insert(p, state);
            acts.push(Act::Set(p, state));
        }
    }
    acts
}

fn seagrass_grow(env: &Env, pos: Pos, face: Option<Pos>, rng: &mut impl Rng) -> Vec<Act> {
    let overlay: RefCell<HashMap<Pos, u32>> = RefCell::new(HashMap::new());
    let mut acts = vec![];
    if !is_water_source(env.g(pos)) {
        return acts;
    }
    'outer: for i in 0..128 {
        let mut p = pos;
        for _ in 0..(i / 16) {
            p = (
                p.0 + rng.gen_range(0..3) - 1,
                p.1 + (rng.gen_range(0..3) - 1) * rng.gen_range(0..3) / 2,
                p.2 + rng.gen_range(0..3) - 1,
            );
            if overlay_env(env, &overlay, |e| is_full_block(e.g(p))) {
                continue 'outer;
            }
        }
        let corals = (env.biome)(p).corals;
        let mut state = id("seagrass");
        if corals {
            let wall = wd::lib().raw["block_tags"]["wall_corals"].as_array().cloned().unwrap_or_default();
            let under = wd::lib().raw["block_tags"]["underwater_bonemeals"].as_array().cloned().unwrap_or_default();
            let pick = |list: &[serde_json::Value], rng: &mut dyn rand::RngCore| -> Option<u32> {
                if list.is_empty() {
                    return None;
                }
                let name = list[(rng.next_u32() as usize) % list.len()].as_str()?.trim_start_matches("minecraft:");
                Some(id(name))
            };
            if i == 0 && face.is_some_and(|f| f.1 == 0) {
                if let Some(s) = pick(&wall, rng) {
                    state = pset(s, "facing", dir_name(face.unwrap()));
                }
            } else if rng.gen_range(0..4) == 0 {
                if let Some(s) = pick(&under, rng) {
                    state = s;
                }
            }
        }
        let below = overlay_env(env, &overlay, |e| e.g(add(p, DOWN)));
        let survives = is_full_block(below);
        if survives {
            let cur = overlay_env(env, &overlay, |e| e.g(p));
            if is_water_source(cur) {
                overlay.borrow_mut().insert(p, state);
                acts.push(Act::Set(p, state));
            } else if nm(cur) == "seagrass" && rng.gen_range(0..10) == 0 {
                let up = add(p, UP);
                if overlay_env(env, &overlay, |e| is_water_source(e.g(up))) {
                    for a in double_tall_seagrass(p) {
                        if let Act::Set(q, s) = &a {
                            overlay.borrow_mut().insert(*q, *s);
                        }
                        acts.push(a);
                    }
                }
            }
        }
    }
    acts
}

fn double_tall_seagrass(pos: Pos) -> Vec<Act> {
    double_plant("tall_seagrass", pos)
}

/// Result of using bone meal on a block.
#[derive(Debug, PartialEq)]
pub struct Bonemeal {
    pub acts: Vec<Act>,
}

/// Vanilla `BoneMealItem.applyBonemeal`: `None` when the block is not a valid target (the item is
/// not used); otherwise the item is consumed and `acts` holds the growth (empty on a failed roll).
pub fn apply_bonemeal(env: &Env, pos: Pos, rng: &mut impl Rng) -> Option<Bonemeal> {
    let s = env.g(pos);
    let name = nm(s);
    let above = add(pos, UP);
    let ok = |acts: Vec<Act>| Some(Bonemeal { acts });
    match name {
        "wheat" | "carrots" | "potatoes" | "beetroots" => {
            let max = crop_max_age(name)?;
            let age = pint(s, "age");
            if age >= max {
                return None;
            }
            if name == "beetroots" && rng.r#gen::<f32>() >= 0.75 {
                return ok(vec![]);
            }
            let new_age = (age + crop_bonemeal_increase(name, rng)).min(max);
            ok(vec![Act::Set(pos, pset_int(s, "age", new_age))])
        }
        "torchflower_crop" => {
            let age = pint(s, "age");
            if age >= 1 {
                return ok(vec![Act::Set(pos, id("torchflower"))]);
            }
            ok(vec![Act::Set(pos, pset_int(s, "age", age + 1))])
        }
        "melon_stem" | "pumpkin_stem" => {
            if pint(s, "age") >= 7 {
                return None;
            }
            ok(stem_bonemeal(env, pos, rng))
        }
        "sweet_berry_bush" => {
            if pint(s, "age") >= 3 {
                return None;
            }
            ok(vec![Act::Set(pos, pset_int(s, "age", pint(s, "age") + 1))])
        }
        "cocoa" => {
            if pint(s, "age") >= 2 {
                return None;
            }
            ok(vec![Act::Set(pos, pset_int(s, "age", pint(s, "age") + 1))])
        }
        "pitcher_crop" => {
            let lower = if pval(s, "half") == Some("upper") { add(pos, DOWN) } else { pos };
            if pint(env.g(lower), "age") >= 4 {
                return None;
            }
            ok(pitcher_bonemeal(env, pos, rng))
        }
        "oak_sapling" | "spruce_sapling" | "birch_sapling" | "jungle_sapling" | "acacia_sapling"
        | "dark_oak_sapling" | "cherry_sapling" | "pale_oak_sapling" | "azalea" | "flowering_azalea" => {
            if has_water(env.g(above)) {
                return None;
            }
            if rng.r#gen::<f32>() >= 0.45 {
                return ok(vec![]);
            }
            if name.ends_with("azalea") {
                return ok(vec![Act::Grow(pos, s)]);
            }
            ok(crate::random_ticks::advance_tree(pos, s))
        }
        "mangrove_propagule" => {
            if pbool(s, "hanging") {
                if pint(s, "age") >= 4 {
                    return None;
                }
                return ok(vec![Act::Set(pos, pset_int(s, "age", pint(s, "age") + 1))]);
            }
            ok(crate::random_ticks::advance_tree(pos, s))
        }
        "brown_mushroom" | "red_mushroom" => {
            if rng.r#gen::<f32>() >= 0.4 {
                return ok(vec![]);
            }
            ok(vec![Act::Grow(pos, s)])
        }
        "grass_block" => {
            if !env.air(above) {
                return None;
            }
            ok(grass_bonemeal(env, pos, rng))
        }
        "short_grass" | "fern" => {
            if !env.air(above) {
                return None;
            }
            ok(double_plant(if name == "fern" { "large_fern" } else { "tall_grass" }, pos))
        }
        "tall_grass" | "large_fern" | "sunflower" | "lilac" | "rose_bush" | "peony" => {
            ok(vec![Act::Drop(pos, item_id(name), 1)])
        }
        "moss_block" => {
            if !env.air(above) {
                return None;
            }
            ok(vec![Act::Feature(above, "moss_patch_bonemeal".to_owned())])
        }
        "crimson_nylium" | "warped_nylium" => {
            if !env.air(above) {
                return None;
            }
            let mut acts = vec![];
            if name == "crimson_nylium" {
                acts.push(Act::Feature(above, "crimson_forest_vegetation_bonemeal".to_owned()));
            } else {
                acts.push(Act::Feature(above, "warped_forest_vegetation_bonemeal".to_owned()));
                acts.push(Act::Feature(above, "nether_sprouts_bonemeal".to_owned()));
                if rng.gen_range(0..8) == 0 {
                    acts.push(Act::Feature(above, "twisting_vines_bonemeal".to_owned()));
                }
            }
            ok(acts)
        }
        "seagrass" => {
            if !is_water_source(env.g(above)) {
                return None;
            }
            ok(double_tall_seagrass(pos))
        }
        "bamboo" | "bamboo_sapling" => {
            if !env.air(above) && nm(env.g(above)) != "bamboo" {
                return None;
            }
            ok(bamboo_bonemeal(env, pos, rng))
        }
        "kelp" | "kelp_plant" | "weeping_vines" | "weeping_vines_plant" | "twisting_vines" | "twisting_vines_plant" => {
            let (head, g) = grower_head(env, pos)?;
            let target = add(head, g.dir);
            if !(if g.head == "kelp" { wd::is_water_block(env.g(target)) } else { is_air(env.g(target)) }) {
                return None;
            }
            ok(grower_bonemeal(env, pos, rng))
        }
        "cave_vines" | "cave_vines_plant" => {
            if pbool(s, "berries") {
                return None;
            }
            ok(grower_bonemeal(env, pos, rng))
        }
        _ => None,
    }
}

/// Bone meal used on the face of a block that is not itself bonemealable: grows seagrass and
/// corals in the water in front of it (vanilla `growWaterPlant`).
pub fn bonemeal_underwater(env: &Env, clicked: Pos, face: Pos, rng: &mut impl Rng) -> Option<Bonemeal> {
    if !is_full_block(env.g(clicked)) {
        return None;
    }
    let target = add(clicked, face);
    if !is_water_source(env.g(target)) {
        return None;
    }
    Some(Bonemeal { acts: seagrass_grow(env, target, Some(face), rng) })
}

// ---------------------------------------------------------------------------
// Item use on blocks (hoe, shovel, axe, honeycomb, bone meal, composter)
// ---------------------------------------------------------------------------

/// Items touched by a use; the caller sends `changes` to the acting client.
pub struct UseResult {
    pub changes: Vec<(i32, i32, i32, u32)>,
    /// Whether the item in hand was used (a failed bone meal roll still consumes it).
    pub used: bool,
}

fn damage_or_shrink(stack: &mut ItemStack, game_mode: u8, damage: bool, consume: bool) {
    if game_mode == 1 {
        return;
    }
    if consume {
        stack.count = stack.count.saturating_sub(1);
        if stack.count == 0 {
            *stack = ItemStack::EMPTY;
        }
    }
    if damage {
        crate::enchant::damage_item(stack, 1, &mut rand::thread_rng());
    }
}

fn center(p: Pos) -> [f64; 3] {
    [f64::from(p.0) + 0.5, f64::from(p.1) + 0.5, f64::from(p.2) + 0.5]
}

#[allow(clippy::too_many_arguments)]
fn finish(
    world: &World,
    players: &PlayerRegistry,
    entities: &crate::entities::EntityManager,
    dim: Dimension,
    acts: Vec<Act>,
    except: Option<i32>,
    protection: SpawnProtection,
) -> Vec<(i32, i32, i32, u32)> {
    let mut out = PassResult::default();
    apply_acts_with_protection(world, dim, acts, &mut out, protection);
    if !out.changes.is_empty() {
        players.broadcast_block_changes_in(dim, &out.changes, except);
    }
    for (p, item, n) in out.drops {
        entities.drop_block_item_in(dim, p.0, p.1, p.2, ItemStack::new(item, n));
    }
    out.changes
}

/// Handles `stack` used on the block at `pos` (clicked on `face`). Returns `None` when the item
/// and block do not interact, so normal block placement can proceed.
#[allow(clippy::too_many_arguments)]
pub fn use_item_on_block(
    world: &World,
    players: &PlayerRegistry,
    entities: &crate::entities::EntityManager,
    game: &GameState,
    dim: Dimension,
    pos: Pos,
    face: Pos,
    stack: &mut ItemStack,
    game_mode: u8,
    sneaking: bool,
    actor: Option<i32>,
    protection: SpawnProtection,
) -> Option<UseResult> {
    if protection.contains(pos) {
        return Some(UseResult { changes: Vec::new(), used: false });
    }
    let rules = PassRules::from_level(&game.snapshot());
    let clicked = world.block_state_sync_in(dim, pos.0, pos.1, pos.2).ok()?;
    let mut rng = rand::thread_rng();

    // Composter.
    if nm(clicked) == "composter" && (!sneaking || stack.is_empty()) {
        let level = pint(clicked, "level");
        if level == 8 {
            let empty = pset_int(clicked, "level", 0);
            let changes = finish(world, players, entities, dim, vec![Act::Set(pos, empty)], actor, protection);
            entities.drop_block_item_in(dim, pos.0, pos.1 + 1, pos.2, ItemStack::new(item_id("bone_meal"), 1));
            crate::sounds::play_at_in(players, dim, "minecraft:block.composter.empty", crate::sounds::SoundCategory::Blocks, center(pos), 1.0, 1.0, actor);
            return Some(UseResult { changes, used: false });
        }
        if level < 7 && !stack.is_empty() {
            let chance = compost_chance(stack.item_id)?;
            let result = composter_add(level, chance, &mut rng);
            let acts = match result {
                Some(new) => vec![Act::Set(pos, pset_int(clicked, "level", new))],
                None => vec![],
            };
            let changes = finish(world, players, entities, dim, acts, actor, protection);
            damage_or_shrink(stack, game_mode, false, true);
            let sound = if result.is_some() { "minecraft:block.composter.fill_success" } else { "minecraft:block.composter.fill" };
            crate::sounds::play_at_in(players, dim, sound, crate::sounds::SoundCategory::Blocks, center(pos), 1.0, 1.0, actor);
            return Some(UseResult { changes, used: true });
        }
        return None;
    }

    if stack.is_empty() {
        return None;
    }

    // Bone meal.
    if stack.item_id == ITEM_BONE_MEAL {
        let outcome = with_live_env(world, dim, &rules, |env| {
            apply_bonemeal(env, pos, &mut rng).or_else(|| bonemeal_underwater(env, pos, face, &mut rng))
        })?;
        if affects_protected_block(&outcome.acts, protection) {
            return Some(UseResult { changes: Vec::new(), used: false });
        }
        let changes = finish(world, players, entities, dim, outcome.acts, actor, protection);
        damage_or_shrink(stack, game_mode, false, true);
        let target = if changes.is_empty() { pos } else { pos };
        players.broadcast_near(dim, f64::from(target.0), f64::from(target.2), world_event_packet(EVENT_BONEMEAL, target, 15), None);
        return Some(UseResult { changes, used: true });
    }

    // Tools.
    let tool = tool_kind(stack.item_id)?;
    let use_ = with_live_env(world, dim, &rules, |env| use_tool(env, tool, pos, face))?;
    let acts: Vec<Act> = use_
        .changes
        .iter()
        .map(|(p, s)| Act::Set(*p, *s))
        .chain(use_.drops.iter().map(|(p, i, n)| Act::Drop(*p, *i, *n)))
        .collect();
    if affects_protected_block(&acts, protection) {
        return Some(UseResult { changes: Vec::new(), used: false });
    }
    let changes = finish(world, players, entities, dim, acts, actor, protection);
    damage_or_shrink(stack, game_mode, use_.damage, use_.consume);
    crate::sounds::play_at_in(players, dim, use_.sound, crate::sounds::SoundCategory::Blocks, center(pos), 1.0, 1.0, actor);
    if let Some(ev) = use_.event {
        players.broadcast_near(dim, f64::from(pos.0), f64::from(pos.2), world_event_packet(ev, pos, 0), None);
    }
    Some(UseResult { changes, used: true })
}

fn affects_protected_block(acts: &[Act], protection: SpawnProtection) -> bool {
    acts.iter().any(|act| match act {
        Act::Set(pos, _) | Act::Drop(pos, _, _) | Act::Grow(pos, _) | Act::Feature(pos, _) => {
            protection.contains(*pos)
        }
    })
}

/// A dispenser using bone meal on the block in front of it. Returns whether it grew something.
pub fn dispense_bonemeal(
    world: &World,
    players: &PlayerRegistry,
    entities: &crate::entities::EntityManager,
    dim: Dimension,
    target: Pos,
) -> bool {
    let rules = PassRules { speed: 3, day_time: 6000, raining: false, thundering: false, mob_griefing: true };
    let mut rng = rand::thread_rng();
    let outcome = with_live_env(world, dim, &rules, |env| {
        apply_bonemeal(env, target, &mut rng).or_else(|| {
            // Without a face: grows water plants if the target itself is water.
            if is_water_source(env.g(target)) {
                Some(Bonemeal { acts: seagrass_grow(env, target, None, &mut rng) })
            } else {
                None
            }
        })
    });
    let Some(outcome) = outcome else { return false };
    finish(world, players, entities, dim, outcome.acts, None, SpawnProtection::default());
    players.broadcast_near(dim, f64::from(target.0), f64::from(target.2), world_event_packet(EVENT_BONEMEAL, target, 15), None);
    true
}

/// Composter tick at level 7: ready after 20 ticks.
pub fn composter_ready(state: u32) -> Option<u32> {
    if nm(state) == "composter" && pint(state, "level") == 7 { Some(pset_int(state, "level", 8)) } else { None }
}

/// State of a composter filled by a hopper above it: tries to insert `item`; returns the new state.
pub fn composter_insert(state: u32, item: u32, rng: &mut impl Rng) -> Option<(u32, bool)> {
    if nm(state) != "composter" {
        return None;
    }
    let level = pint(state, "level");
    if level >= 7 {
        return None;
    }
    let chance = compost_chance(item)?;
    match composter_add(level, chance, rng) {
        Some(new) => Some((pset_int(state, "level", new), true)),
        None => Some((state, false)),
    }
}

/// A hopper above pushes one compostable item into the composter below it.
pub fn hopper_push_into_composter(
    world: &World,
    stores: &crate::hopper::Stores,
    dim: Dimension,
    hopper: Pos,
    composter: Pos,
    state: u32,
) -> bool {
    use crate::hopper::{HOPPER_SIZE, Target};
    let mut rng = rand::thread_rng();
    for slot in 0..HOPPER_SIZE {
        let item = stores.with_slots(Target::Hopper(hopper), |slots| slots[slot]);
        if item.is_empty() || compost_chance(item.item_id).is_none() {
            continue;
        }
        let Some((new, _)) = composter_insert(state, item.item_id, &mut rng) else { return false };
        stores.with_slots(Target::Hopper(hopper), |slots| slots[slot].shrink(1));
        if new != state {
            let _ = world.set_block_sync_in(dim, composter.0, composter.1, composter.2, new);
        }
        return true;
    }
    false
}

/// A hopper below takes the bone meal out of a ready (level 8) composter.
pub fn hopper_pull_from_composter(
    world: &World,
    stores: &crate::hopper::Stores,
    dim: Dimension,
    hopper: Pos,
    composter: Pos,
    state: u32,
) -> bool {
    use crate::hopper::{Face, Target};
    if nm(state) != "composter" || pint(state, "level") != 8 {
        return false;
    }
    let meal = ItemStack::new(ITEM_BONE_MEAL, 1);
    if !stores.insert(Target::Hopper(hopper), Face::Top, meal).is_empty() {
        return false;
    }
    let _ = world.set_block_sync_in(dim, composter.0, composter.1, composter.2, pset_int(state, "level", 0));
    true
}

/// A player landing on farmland after a fall may trample it into dirt (`FarmBlock.fallOn`).
pub fn trample_farmland(
    world: &World,
    players: &PlayerRegistry,
    entities: &crate::entities::EntityManager,
    dim: Dimension,
    pos: [f64; 3],
    fall_distance: f64,
) -> bool {
    let (bx, bz) = (pos[0].floor() as i32, pos[2].floor() as i32);
    for by in [pos[1].floor() as i32, pos[1].floor() as i32 - 1] {
        let Ok(s) = world.block_state_sync_in(dim, bx, by, bz) else { continue };
        if nm(s) != "farmland" {
            continue;
        }
        // Players are 0.6 x 1.8 (volume above the 0.512 threshold).
        let Some(chance) = trample_chance(fall_distance as f32, 0.6, 1.8) else { return false };
        if rand::random::<f32>() >= chance {
            return false;
        }
        let rules = PassRules { speed: 3, day_time: 6000, raining: false, thundering: false, mob_griefing: true };
        let acts = with_live_env(world, dim, &rules, |env| farmland_to_dirt(env, (bx, by, bz)));
        finish(world, players, entities, dim, acts, None, SpawnProtection::default());
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::farming::tests_support::TestWorld;
    use rand::{SeedableRng, rngs::StdRng};

    fn rng() -> StdRng {
        StdRng::seed_from_u64(5)
    }

    fn farm(w: &TestWorld) {
        w.fill_below.set(60);
        for x in -4..=4 {
            for z in -4..=4 {
                w.put((x, 59, z), id("farmland"));
            }
        }
    }

    #[test]
    fn bonemeal_ages_crops_by_two_to_five() {
        let w = TestWorld::new();
        farm(&w);
        let mut r = rng();
        for _ in 0..50 {
            w.put((0, 60, 0), st("wheat", &[("age", "0")]));
            let res = w.with_env(false, |e| apply_bonemeal(e, (0, 60, 0), &mut r)).unwrap();
            let Act::Set(_, s) = res.acts[0] else { panic!() };
            assert!((2..=5).contains(&pint(s, "age")));
        }
        w.put((0, 60, 0), st("wheat", &[("age", "7")]));
        assert!(w.with_env(false, |e| apply_bonemeal(e, (0, 60, 0), &mut r)).is_none());
        w.put((0, 60, 0), st("sweet_berry_bush", &[("age", "3")]));
        assert!(w.with_env(false, |e| apply_bonemeal(e, (0, 60, 0), &mut r)).is_none());
        w.put((0, 60, 0), st("cocoa", &[("age", "1")]));
        let res = w.with_env(false, |e| apply_bonemeal(e, (0, 60, 0), &mut r)).unwrap();
        assert_eq!(res.acts.len(), 1);
    }

    #[test]
    fn bonemeal_on_saplings_has_a_45_percent_chance() {
        let w = TestWorld::new();
        w.put((0, 60, 0), id("oak_sapling"));
        let mut r = rng();
        let n = (0..2000)
            .filter(|_| !w.with_env(false, |e| apply_bonemeal(e, (0, 60, 0), &mut r)).unwrap().acts.is_empty())
            .count();
        assert!((800..1000).contains(&n), "{n}");
        // Stage 1 sapling grows a tree.
        w.put((0, 60, 0), st("oak_sapling", &[("stage", "1")]));
        let grew = (0..100).any(|_| {
            w.with_env(false, |e| apply_bonemeal(e, (0, 60, 0), &mut r))
                .unwrap()
                .acts
                .iter()
                .any(|a| matches!(a, Act::Grow(..)))
        });
        assert!(grew);
    }

    #[test]
    fn bonemeal_on_grass_scatters_plants() {
        let w = TestWorld::new();
        w.fill_below.set(60);
        for x in -8..=8 {
            for z in -8..=8 {
                w.put((x, 59, z), id("grass_block"));
            }
        }
        let mut r = rng();
        let res = w.with_env(false, |e| apply_bonemeal(e, (0, 59, 0), &mut r)).unwrap();
        let grass = res.acts.iter().filter(|a| matches!(a, Act::Set(_, s) if nm(*s) == "short_grass")).count();
        assert!(grass > 5, "{grass}");
        // Everything lands on top of grass.
        for a in &res.acts {
            if let Act::Set(p, _) = a {
                assert!(p.1 == 60 || p.1 == 61);
            }
        }
        // Blocked above: invalid target.
        w.put((0, 60, 0), id("stone"));
        assert!(w.with_env(false, |e| apply_bonemeal(e, (0, 59, 0), &mut r)).is_none());
    }

    #[test]
    fn bonemeal_short_grass_becomes_tall_grass() {
        let w = TestWorld::new();
        w.put((0, 60, 0), id("short_grass"));
        let mut r = rng();
        let res = w.with_env(false, |e| apply_bonemeal(e, (0, 60, 0), &mut r)).unwrap();
        assert_eq!(res.acts.len(), 2);
        assert!(matches!(res.acts[1], Act::Set((0, 61, 0), s) if nm(s) == "tall_grass" && pval(s, "half") == Some("upper")));
    }

    #[test]
    fn bonemeal_grows_kelp_and_berries_and_mushrooms() {
        let w = TestWorld::new();
        w.put((0, 60, 0), id("kelp"));
        w.put((0, 61, 0), id("water"));
        let mut r = rng();
        let res = w.with_env(false, |e| apply_bonemeal(e, (0, 60, 0), &mut r)).unwrap();
        assert_eq!(res.acts.len(), 2);
        // Cave vines get berries instead of growing.
        w.put((5, 60, 0), st("cave_vines", &[("berries", "false")]));
        let res = w.with_env(false, |e| apply_bonemeal(e, (5, 60, 0), &mut r)).unwrap();
        assert!(matches!(res.acts[0], Act::Set(_, s) if pbool(s, "berries")));
        w.put((5, 60, 0), st("cave_vines", &[("berries", "true")]));
        assert!(w.with_env(false, |e| apply_bonemeal(e, (5, 60, 0), &mut r)).is_none());
        // Mushrooms grow into huge mushrooms 40% of the time.
        w.put((9, 60, 0), id("red_mushroom"));
        let n = (0..1000)
            .filter(|_| !w.with_env(false, |e| apply_bonemeal(e, (9, 60, 0), &mut r)).unwrap().acts.is_empty())
            .count();
        assert!((300..500).contains(&n), "{n}");
    }

    #[test]
    fn bonemeal_on_moss_and_nylium_places_features() {
        let w = TestWorld::new();
        w.put((0, 60, 0), id("moss_block"));
        w.put((5, 60, 0), id("warped_nylium"));
        let mut r = rng();
        let res = w.with_env(false, |e| apply_bonemeal(e, (0, 60, 0), &mut r)).unwrap();
        assert_eq!(res.acts, vec![Act::Feature((0, 61, 0), "moss_patch_bonemeal".into())]);
        let res = w.with_env(false, |e| apply_bonemeal(e, (5, 60, 0), &mut r)).unwrap();
        assert!(res.acts.len() >= 2);
        for a in res.acts {
            let Act::Feature(_, name) = a else { panic!() };
            assert!(crate::worldgen::features::feature::configured(&name).is_some(), "{name}");
        }
        assert!(crate::worldgen::features::feature::configured("moss_patch_bonemeal").is_some());
    }

    #[test]
    fn bonemeal_underwater_grows_seagrass_on_floor_faces() {
        let w = TestWorld::new();
        w.fill_below.set(50);
        for x in -6..=6 {
            for z in -6..=6 {
                for y in 50..60 {
                    w.put((x, y, z), id("water"));
                }
            }
        }
        let mut r = rng();
        let res = w.with_env(false, |e| bonemeal_underwater(e, (0, 49, 0), UP, &mut r)).unwrap();
        assert!(res.acts.iter().any(|a| matches!(a, Act::Set(_, s) if nm(*s) == "seagrass")));
        // Standing seagrass becomes tall seagrass.
        w.put((0, 50, 0), id("seagrass"));
        let res = w.with_env(false, |e| apply_bonemeal(e, (0, 50, 0), &mut r)).unwrap();
        assert_eq!(res.acts.len(), 2);
    }

    #[test]
    fn bamboo_bonemeal_grows_up() {
        let w = TestWorld::new();
        w.fill_below.set(60);
        w.put((0, 60, 0), id("bamboo"));
        let mut r = rng();
        let res = w.with_env(false, |e| apply_bonemeal(e, (0, 60, 0), &mut r)).unwrap();
        assert!(res.acts.iter().any(|a| matches!(a, Act::Set((0, 61, 0), s) if nm(*s) == "bamboo")));
    }

    #[test]
    fn composter_insert_levels() {
        let mut r = rng();
        let (s, ok) = composter_insert(st("composter", &[("level", "0")]), item_id("wheat_seeds"), &mut r).unwrap();
        assert!(ok);
        assert_eq!(pint(s, "level"), 1);
        assert!(composter_insert(st("composter", &[("level", "7")]), item_id("wheat_seeds"), &mut r).is_none());
        assert!(composter_insert(id("composter"), item_id("diamond"), &mut r).is_none());
        assert_eq!(pint(composter_ready(st("composter", &[("level", "7")])).unwrap(), "level"), 8);
        assert!(composter_ready(st("composter", &[("level", "3")])).is_none());
    }

    #[test]
    fn bone_meal_item_id_is_right() {
        assert_eq!(ITEM_BONE_MEAL, item_id("bone_meal"));
    }

    #[test]
    fn world_event_packet_layout() {
        let p = world_event_packet(1505, (1, 64, 2), 15);
        assert_eq!(p.id, crate::end_dragon::SERVER_WORLD_EVENT_ID);
        // effect(4) + position(8) + data(4) + global(1)
        assert_eq!(p.payload.len(), 17);
        assert_eq!(&p.payload[..4], &1505i32.to_be_bytes());
        assert_eq!(&p.payload[12..16], &15i32.to_be_bytes());
    }

    // ---- world-level tests ----

    use std::sync::Arc;

    struct Rig {
        world: Arc<World>,
        players: Arc<PlayerRegistry>,
        entities: Arc<crate::entities::EntityManager>,
        game: Arc<GameState>,
        dir: std::path::PathBuf,
    }

    impl Rig {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("tsr-bonemeal-{}", rand::random::<u64>()));
            let world = Arc::new(
                World::open(crate::config::WorldConfig { path: dir.clone(), ..Default::default() }).unwrap(),
            );
            let players = Arc::new(PlayerRegistry::new());
            let entities = crate::entities::EntityManager::new(players.clone(), world.clone());
            let game = GameState::in_memory(crate::game_state::LevelState::default());
            // Grass platform high above the terrain, air above it.
            for x in 0..8 {
                for z in 0..8 {
                    world.set_block_sync_in(Dimension::Overworld, x, 200, z, id("grass_block")).unwrap();
                }
            }
            Rig { world, players, entities, game, dir }
        }

        fn set(&self, p: Pos, s: u32) {
            self.world.set_block_sync_in(Dimension::Overworld, p.0, p.1, p.2, s).unwrap();
        }

        fn get(&self, p: Pos) -> u32 {
            self.world.block_state_sync_in(Dimension::Overworld, p.0, p.1, p.2).unwrap()
        }

        fn use_item(&self, item: &str, count: u8, pos: Pos, sneaking: bool) -> (Option<UseResult>, ItemStack) {
            let mut stack = if count == 0 { ItemStack::EMPTY } else { ItemStack::new(item_id(item), count) };
            let r = use_item_on_block(
                &self.world,
                &self.players,
                &self.entities,
                &self.game,
                Dimension::Overworld,
                pos,
                UP,
                &mut stack,
                0,
                sneaking,
                None,
                SpawnProtection::default(),
            );
            (r, stack)
        }
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn hoe_tills_grass_and_wears_out() {
        let rig = Rig::new();
        let (r, stack) = rig.use_item("diamond_hoe", 1, (1, 200, 1), false);
        let r = r.expect("hoe used");
        assert_eq!(r.changes, vec![(1, 200, 1, id("farmland"))]);
        assert_eq!(nm(rig.get((1, 200, 1))), "farmland");
        assert_eq!(stack.meta.damage, 1);
        // A hoe on stone does nothing.
        rig.set((2, 200, 2), id("stone"));
        assert!(rig.use_item("diamond_hoe", 1, (2, 200, 2), false).0.is_none());
    }

    #[test]
    fn shovel_makes_paths_and_axe_strips_and_scrapes() {
        let rig = Rig::new();
        let (r, _) = rig.use_item("iron_shovel", 1, (1, 200, 1), false);
        assert_eq!(nm(rig.get((1, 200, 1))), "dirt_path");
        assert!(r.is_some());
        rig.set((3, 201, 3), st("oak_log", &[("axis", "x")]));
        rig.use_item("iron_axe", 1, (3, 201, 3), false).0.expect("stripped");
        let s = rig.get((3, 201, 3));
        assert_eq!(nm(s), "stripped_oak_log");
        assert_eq!(pval(s, "axis"), Some("x"));
        rig.set((4, 201, 4), id("weathered_copper"));
        rig.use_item("iron_axe", 1, (4, 201, 4), false).0.expect("scraped");
        assert_eq!(nm(rig.get((4, 201, 4))), "exposed_copper");
    }

    #[test]
    fn honeycomb_waxes_copper_and_is_consumed() {
        let rig = Rig::new();
        rig.set((1, 201, 1), id("exposed_cut_copper"));
        let (r, stack) = rig.use_item("honeycomb", 3, (1, 201, 1), false);
        assert!(r.is_some());
        assert_eq!(stack.count, 2);
        assert_eq!(nm(rig.get((1, 201, 1))), "waxed_exposed_cut_copper");
        let (r, _) = rig.use_item("honeycomb", 3, (1, 201, 1), false);
        assert!(r.is_none(), "already waxed");
        // Axe removes the wax again.
        rig.use_item("diamond_axe", 1, (1, 201, 1), false).0.expect("wax off");
        assert_eq!(nm(rig.get((1, 201, 1))), "exposed_cut_copper");
    }

    #[test]
    fn bone_meal_item_grows_crops_and_is_consumed() {
        let rig = Rig::new();
        rig.set((1, 200, 1), id("farmland"));
        rig.set((1, 201, 1), st("wheat", &[("age", "0")]));
        let (r, stack) = rig.use_item("bone_meal", 5, (1, 201, 1), false);
        let r = r.unwrap();
        assert!(r.used);
        assert_eq!(stack.count, 4);
        assert!(pint(rig.get((1, 201, 1)), "age") >= 2);
        // Fully grown wheat: not a target, the item is kept.
        rig.set((1, 201, 1), st("wheat", &[("age", "7")]));
        assert!(rig.use_item("bone_meal", 5, (1, 201, 1), false).0.is_none());
    }

    #[test]
    fn bone_meal_makes_a_sapling_into_a_tree_on_the_live_world() {
        let rig = Rig::new();
        for x in 0..8 {
            for z in 0..8 {
                for y in 201..230 {
                    rig.set((x, y, z), 0);
                }
            }
        }
        rig.set((4, 201, 4), st("oak_sapling", &[("stage", "1")]));
        let mut grown = false;
        for _ in 0..200 {
            let (r, _) = rig.use_item("bone_meal", 64, (4, 201, 4), false);
            assert!(r.is_some());
            if nm(rig.get((4, 201, 4))).ends_with("_log") {
                grown = true;
                break;
            }
        }
        assert!(grown, "oak never grew");
        assert!(nm(rig.get((4, 202, 4))).ends_with("_log") || nm(rig.get((4, 203, 4))).ends_with("_log"));
    }

    #[test]
    fn composter_fills_ripens_and_empties() {
        let rig = Rig::new();
        rig.set((1, 201, 1), id("composter"));
        let (r, stack) = rig.use_item("wheat_seeds", 10, (1, 201, 1), false);
        assert!(r.unwrap().used);
        assert_eq!(stack.count, 9);
        assert_eq!(pint(rig.get((1, 201, 1)), "level"), 1, "level 0 always accepts a compostable item");
        // A sneaking player holding an item places a block instead of composting.
        assert!(rig.use_item("wheat_seeds", 10, (1, 201, 1), true).0.is_none());
        // Non compostables are ignored.
        assert!(rig.use_item("diamond", 1, (1, 201, 1), false).0.is_none());
        // Ripe composter gives bone meal to an empty hand.
        rig.set((1, 201, 1), st("composter", &[("level", "8")]));
        let (r, _) = rig.use_item("air", 0, (1, 201, 1), false);
        assert!(r.is_some());
        assert_eq!(pint(rig.get((1, 201, 1)), "level"), 0);
        let items = rig.entities.list();
        assert!(items.iter().any(|e| matches!(e.kind, crate::entities::EntityKind::Item { stack, .. } if stack.item_id == ITEM_BONE_MEAL)));
    }

    #[test]
    fn trampling_turns_farmland_to_dirt() {
        let rig = Rig::new();
        rig.set((1, 200, 1), id("farmland"));
        rig.set((1, 201, 1), id("wheat"));
        let mut hit = false;
        for _ in 0..50 {
            rig.set((1, 200, 1), id("farmland"));
            rig.set((1, 201, 1), id("wheat"));
            if trample_farmland(&rig.world, &rig.players, &rig.entities, Dimension::Overworld, [1.5, 200.94, 1.5], 3.0) {
                hit = true;
                assert_eq!(nm(rig.get((1, 200, 1))), "dirt");
                assert_eq!(nm(rig.get((1, 201, 1))), "air", "the crop breaks");
                break;
            }
        }
        assert!(hit);
        // A tiny fall never tramples.
        rig.set((1, 200, 1), id("farmland"));
        for _ in 0..100 {
            assert!(!trample_farmland(&rig.world, &rig.players, &rig.entities, Dimension::Overworld, [1.5, 200.94, 1.5], 0.4));
        }
    }

    #[test]
    fn random_tick_pass_grows_wheat_and_dries_farmland_in_a_real_world() {
        use crate::random_ticks::{PassRules, run_pass};
        let rig = Rig::new();
        rig.set((2, 200, 2), st("farmland", &[("moisture", "7")]));
        rig.set((2, 200, 3), id("water"));
        rig.set((2, 201, 2), st("wheat", &[("age", "0")]));
        let rules = PassRules { speed: 800, day_time: 6000, raining: false, thundering: false, mob_griefing: true };
        let chunks: std::collections::HashSet<(i32, i32)> = [(0, 0)].into_iter().collect();
        let mut rng = rand::thread_rng();
        for _ in 0..2000 {
            run_pass(&rig.world, Dimension::Overworld, &chunks, &rules, &mut rng);
            if pint(rig.get((2, 201, 2)), "age") == 7 {
                break;
            }
        }
        assert_eq!(pint(rig.get((2, 201, 2)), "age"), 7);
        assert_eq!(nm(rig.get((2, 200, 2))), "farmland");
    }
}
