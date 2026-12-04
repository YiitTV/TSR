//! Block predicates (`BlockPredicate`) and ore rule tests (`RuleTest`).

use std::sync::Arc;

use serde_json::Value;

use super::{
    core::{BlockPos, Direction},
    data::{self, StateSet, lib, parse_state},
    rng::JavaRandom,
};

/// Read access to the blocks of a level section (a decoration region, a carver chunk...).
pub trait BlockView {
    fn state(&self, p: BlockPos) -> u32;
    fn min_y(&self) -> i32;
    fn height(&self) -> i32;
    /// Whether `p` may be read / written (inside the generation region).
    fn in_region(&self, p: BlockPos) -> bool;
}

fn ty(v: &Value) -> &str {
    v["type"].as_str().map_or("", |s| s.strip_prefix("minecraft:").unwrap_or(s))
}

fn offset_of(v: &Value) -> [i32; 3] {
    match v.get("offset").and_then(Value::as_array) {
        Some(a) if a.len() == 3 => [
            a[0].as_i64().unwrap_or(0) as i32,
            a[1].as_i64().unwrap_or(0) as i32,
            a[2].as_i64().unwrap_or(0) as i32,
        ],
        _ => [0, 0, 0],
    }
}

#[derive(Clone, Debug)]
pub enum Predicate {
    True,
    AllOf(Vec<Predicate>),
    AnyOf(Vec<Predicate>),
    Not(Box<Predicate>),
    MatchingBlocks(Arc<StateSet>, [i32; 3]),
    /// (water source, flowing water, lava source, flowing lava, empty)
    MatchingFluids([bool; 5], [i32; 3]),
    HasSturdyFace([i32; 3], Direction),
    Solid([i32; 3]),
    Replaceable([i32; 3]),
    WouldSurvive(u32, [i32; 3]),
    InsideWorldBounds([i32; 3]),
    /// Air, water or lava (`ONLY_IN_AIR_OR_WATER_PREDICATE` is built from `AllOf`).
    Unobstructed([i32; 3]),
}

impl Predicate {
    pub fn parse(v: &Value) -> Predicate {
        match ty(v) {
            "true" => Predicate::True,
            "all_of" => Predicate::AllOf(v["predicates"].as_array().unwrap().iter().map(Predicate::parse).collect()),
            "any_of" => Predicate::AnyOf(v["predicates"].as_array().unwrap().iter().map(Predicate::parse).collect()),
            "not" => Predicate::Not(Box::new(Predicate::parse(&v["predicate"]))),
            "matching_blocks" => Predicate::MatchingBlocks(Arc::new(StateSet::from_json(&v["blocks"])), offset_of(v)),
            "matching_block_tag" => {
                Predicate::MatchingBlocks(lib().tag(v["tag"].as_str().unwrap_or("")), offset_of(v))
            }
            "matching_fluids" => {
                let names: Vec<&str> = match &v["fluids"] {
                    Value::String(s) => vec![s.as_str()],
                    Value::Array(a) => a.iter().filter_map(Value::as_str).collect(),
                    _ => vec![],
                };
                let has = |n: &str| names.iter().any(|x| data::strip(x) == n);
                Predicate::MatchingFluids(
                    [has("water"), has("flowing_water"), has("lava"), has("flowing_lava"), has("empty")],
                    offset_of(v),
                )
            }
            "has_sturdy_face" => Predicate::HasSturdyFace(
                offset_of(v),
                Direction::from_name(v["direction"].as_str().unwrap_or("up")).unwrap_or(Direction::Up),
            ),
            "solid" => Predicate::Solid(offset_of(v)),
            "replaceable" => Predicate::Replaceable(offset_of(v)),
            "would_survive" => Predicate::WouldSurvive(parse_state(&v["state"]), offset_of(v)),
            "inside_world_bounds" => Predicate::InsideWorldBounds(offset_of(v)),
            "unobstructed" => Predicate::Unobstructed(offset_of(v)),
            other => panic!("unknown block predicate {other}"),
        }
    }

    /// `ONLY_IN_AIR_PREDICATE`.
    pub fn only_in_air() -> Predicate {
        Predicate::MatchingBlocks(Arc::new(air_set()), [0, 0, 0])
    }

    pub fn test(&self, view: &dyn BlockView, pos: BlockPos) -> bool {
        let at = |o: &[i32; 3]| pos.offset(o[0], o[1], o[2]);
        match self {
            Predicate::True => true,
            Predicate::AllOf(l) => l.iter().all(|p| p.test(view, pos)),
            Predicate::AnyOf(l) => l.iter().any(|p| p.test(view, pos)),
            Predicate::Not(p) => !p.test(view, pos),
            Predicate::MatchingBlocks(set, o) => {
                let p = at(o);
                view.in_region(p) && set.contains(view.state(p))
            }
            Predicate::MatchingFluids(f, o) => {
                let p = at(o);
                if !view.in_region(p) {
                    return false;
                }
                let s = view.state(p);
                let fl = data::flags(s);
                let water_src = (fl & data::F_WATER != 0 && data::prop_value(s, "level") == Some("0"))
                    || fl & data::F_WATERLOGGED != 0;
                let water_flow = fl & data::F_WATER != 0 && data::prop_value(s, "level") != Some("0");
                let lava_src = fl & data::F_LAVA != 0 && data::prop_value(s, "level") == Some("0");
                let lava_flow = fl & data::F_LAVA != 0 && data::prop_value(s, "level") != Some("0");
                let empty = !(water_src || water_flow || lava_src || lava_flow);
                (f[0] && water_src) || (f[1] && water_flow) || (f[2] && lava_src) || (f[3] && lava_flow) || (f[4] && empty)
            }
            Predicate::HasSturdyFace(o, _) => {
                let p = at(o);
                view.in_region(p) && data::is_full_block(view.state(p))
            }
            Predicate::Solid(o) => {
                let p = at(o);
                view.in_region(p) && data::is_solid(view.state(p))
            }
            Predicate::Replaceable(o) => {
                let p = at(o);
                view.in_region(p) && data::is_replaceable(view.state(p))
            }
            Predicate::WouldSurvive(state, o) => would_survive(view, at(o), *state),
            Predicate::InsideWorldBounds(o) => {
                let p = at(o);
                p.y >= view.min_y() && p.y < view.min_y() + view.height()
            }
            Predicate::Unobstructed(o) => {
                let p = at(o);
                view.in_region(p) && {
                    let s = view.state(p);
                    data::is_air(s) || data::is_liquid(s) || data::is_replaceable(s)
                }
            }
        }
    }
}

pub fn air_set() -> StateSet {
    let mut s = StateSet::default();
    for n in ["air", "cave_air", "void_air"] {
        s.add_block(n);
    }
    s
}

/// Block tag lookup cached for the hot `would_survive` path.
pub fn cached_tag(name: &str) -> &'static StateSet {
    use std::{collections::HashMap, sync::OnceLock};
    static M: OnceLock<HashMap<&'static str, Arc<StateSet>>> = OnceLock::new();
    let m = M.get_or_init(|| {
        ["dirt", "sand", "terracotta", "dead_bush_may_place_on", "bamboo_plantable_on", "nylium", "dry_vegetation_may_place_on"]
            .into_iter()
            .map(|n| (n, lib().tag(n)))
            .collect()
    });
    match m.get(name) {
        Some(t) => t,
        None => Box::leak(Box::new((*lib().tag(name)).clone())),
    }
}

/// Simplified `BlockState.canSurvive` for the blocks worldgen asks about.
pub fn would_survive(view: &dyn BlockView, pos: BlockPos, state: u32) -> bool {
    if !view.in_region(pos) || !view.in_region(pos.below()) {
        return false;
    }
    let name = data::name_of(state);
    let below = view.state(pos.below());
    let tag = |t: &str| cached_tag(t).contains(below);
    let dirt_like = || tag("dirt") || data::is_block(below, "farmland");
    match name {
        "cactus" => {
            tag("sand")
                && Direction::HORIZONTAL.iter().all(|d| {
                    let s = view.state(pos.relative(*d));
                    !data::is_solid(s) && !data::is_block(s, "lava")
                })
        }
        "dead_bush" => tag("dead_bush_may_place_on") || tag("sand") || tag("terracotta") || dirt_like(),
        "sugar_cane" => {
            if data::is_block(below, "sugar_cane") {
                return true;
            }
            (dirt_like() || tag("sand"))
                && Direction::HORIZONTAL.iter().any(|d| {
                    let s = view.state(pos.below().relative(*d));
                    data::has_water(s) || data::is_block(s, "frosted_ice")
                })
        }
        "snow" => snow_survives(below),
        "bamboo" | "bamboo_sapling" => tag("bamboo_plantable_on"),
        "lily_pad" => data::is_water_block(below),
        "seagrass" | "tall_seagrass" | "kelp" => {
            data::is_solid(below) && data::is_water_block(view.state(pos)) || data::is_solid(below)
        }
        "sea_pickle" => data::is_solid(below),
        "moss_carpet" | "pale_moss_carpet" => !data::is_air(below),
        "brown_mushroom" | "red_mushroom" => data::is_solid(below),
        "crimson_roots" | "warped_roots" | "nether_sprouts" | "crimson_fungus" | "warped_fungus" => {
            tag("nylium") || tag("dirt") || data::is_block(below, "soul_soil")
        }
        n if n.ends_with("_sapling") || n == "mangrove_propagule" || n == "azalea" || n == "flowering_azalea" => dirt_like(),
        n if matches!(
            n,
            "short_grass" | "fern" | "tall_grass" | "large_fern" | "dandelion" | "poppy" | "blue_orchid" | "allium"
                | "azure_bluet" | "red_tulip" | "orange_tulip" | "white_tulip" | "pink_tulip" | "oxeye_daisy"
                | "cornflower" | "lily_of_the_valley" | "sunflower" | "lilac" | "rose_bush" | "peony" | "torchflower"
                | "pitcher_plant" | "wildflowers" | "pink_petals" | "leaf_litter" | "bush" | "firefly_bush"
                | "short_dry_grass" | "tall_dry_grass" | "closed_eyeblossom" | "open_eyeblossom"
                | "sweet_berry_bush" | "wither_rose"
        ) =>
        {
            dirt_like()
        }
        _ => true,
    }
}

/// `SnowLayerBlock.canSurvive` on top of `below`.
pub fn snow_survives(below: u32) -> bool {
    if matches!(data::name_of(below), "ice" | "packed_ice" | "barrier") {
        return false;
    }
    if matches!(data::name_of(below), "honey_block" | "soul_sand" | "mud") {
        return true;
    }
    data::is_full_block(below) || data::is_leaves(below)
}

// ------------------------------------------------------------------------- rule tests

#[derive(Clone, Debug)]
pub enum RuleTest {
    AlwaysTrue,
    BlockMatch(Arc<StateSet>),
    BlockStateMatch(u32),
    TagMatch(Arc<StateSet>),
    RandomBlockMatch(Arc<StateSet>, f32),
    RandomBlockStateMatch(u32, f32),
}

impl RuleTest {
    pub fn parse(v: &Value) -> RuleTest {
        let kind = v["predicate_type"].as_str().map_or("", data::strip);
        match kind {
            "always_true" => RuleTest::AlwaysTrue,
            "block_match" => RuleTest::BlockMatch(Arc::new(StateSet::from_json(&v["block"]))),
            "blockstate_match" => RuleTest::BlockStateMatch(parse_state(&v["block_state"])),
            "tag_match" => RuleTest::TagMatch(lib().tag(v["tag"].as_str().unwrap_or(""))),
            "random_block_match" => RuleTest::RandomBlockMatch(
                Arc::new(StateSet::from_json(&v["block"])),
                v["probability"].as_f64().unwrap_or(1.0) as f32,
            ),
            "random_blockstate_match" => RuleTest::RandomBlockStateMatch(
                parse_state(&v["block_state"]),
                v["probability"].as_f64().unwrap_or(1.0) as f32,
            ),
            other => panic!("unknown rule test {other}"),
        }
    }

    pub fn test(&self, state: u32, rng: &mut JavaRandom) -> bool {
        match self {
            RuleTest::AlwaysTrue => true,
            RuleTest::BlockMatch(s) | RuleTest::TagMatch(s) => s.contains(state),
            RuleTest::BlockStateMatch(s) => *s == state,
            RuleTest::RandomBlockMatch(s, p) => s.contains(state) && rng.next_float() < *p,
            RuleTest::RandomBlockStateMatch(s, p) => *s == state && rng.next_float() < *p,
        }
    }
}
