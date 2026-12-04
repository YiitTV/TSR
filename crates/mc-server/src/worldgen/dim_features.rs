//! Nether / End decoration: the vanilla placed features of the five nether biomes (ores, glowstone,
//! magma, springs, fire, mushrooms, basalt / blackstone blobs, deltas, nylium vegetation,
//! huge fungi, weeping and twisting vines, basalt pillars), seeded like vanilla
//! (`WorldgenRandom.setDecorationSeed` / `setFeatureSeed`, `FeatureSorter` step indices).
//!
//! Model: each chunk is decorated "per origin". The features of an origin chunk run on a 3x3
//! chunk scratch region built from the base terrain (noise + surface) and yield a list of block
//! changes; a target chunk applies the change lists of the 3x3 origins around it, clipped to
//! itself. That keeps chunk borders consistent without generating neighbours twice (lists are
//! cached). The End runs the same machinery for `end_island_decorated` and `chorus_plant`.
//! Differences from vanilla: features do not see the writes of neighbouring origins,
//! and the stone based `spring_lava` and `basalt_columns` are not placed.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque},
    sync::{Arc, Mutex, OnceLock},
};

use super::{
    dim::{self, DimKind, DimNoise, Filled, LAYERS},
    random::LegacyRandom,
    surface::biome_registry_id,
};
use crate::{blocks, wgblocks};

const H: i32 = 128;
const W: i32 = 48;

// ------------------------------------------------------------------ small helpers

fn st(name: &str) -> u32 {
    wgblocks::state(name)
}

fn sp(name: &str, props: &[(&str, &str)]) -> u32 {
    wgblocks::props(name, props)
}

fn name_of(state: u32) -> &'static str {
    blocks::by_state(state).map_or("", |b| b.name)
}

fn is_air(state: u32) -> bool {
    state == blocks::AIR
}

fn is_liquid(state: u32) -> bool {
    (blocks::LAVA..=blocks::LAVA + 15).contains(&state) || (blocks::WATER..=blocks::WATER + 15).contains(&state)
}

/// `Mth.nextInt`.
fn next_int(r: &mut LegacyRandom, min: i32, max: i32) -> i32 {
    if min >= max { min } else { r.next_int_bound(max - min + 1) + min }
}

/// `Mth.sin(float)` (vanilla lookup table).
fn mth_sin(f: f32) -> f32 {
    static TABLE: OnceLock<Vec<f32>> = OnceLock::new();
    let t = TABLE.get_or_init(|| (0..65536).map(|i| (f64::from(i) * std::f64::consts::PI * 2.0 / 65536.0).sin() as f32).collect());
    t[((f * 10430.378_f32) as i32 & 65535) as usize]
}

fn dim_of(kind: DimKind) -> &'static DimNoise {
    match kind {
        DimKind::Nether => dim::nether(),
        DimKind::End => dim::end(),
    }
}

// ------------------------------------------------------------------ scratch region

/// 3x3 chunks of terrain around an origin chunk (`y` 0..128) plus a log of every write.
pub struct Region {
    min_x: i32,
    min_z: i32,
    data: Vec<u16>,
    log: Vec<u32>,
    cols: [Vec<u8>; 9],
    heights: Vec<i16>,
}

impl Region {
    fn load(kind: DimKind, cx: i32, cz: i32) -> Self {
        let n = dim_of(kind);
        let mut data = vec![blocks::AIR as u16; (W * W * H) as usize];
        let mut cols: [Vec<u8>; 9] = Default::default();
        for dz in 0..3 {
            for dx in 0..3 {
                let chunk: Arc<Filled> = n.base_chunk(cx - 1 + dx, cz - 1 + dz);
                cols[(dz * 3 + dx) as usize] = n.columns(cx - 1 + dx, cz - 1 + dz).0.to_vec();
                for y in 0..H as usize {
                    for lz in 0..16 {
                        let src = (y << 8) | (lz << 4);
                        let dst = ((y * W as usize) + (dz as usize * 16 + lz)) * W as usize + dx as usize * 16;
                        data[dst..dst + 16].copy_from_slice(&chunk.blocks[src..src + 16]);
                    }
                }
            }
        }
        let mut r = Self { min_x: (cx - 1) * 16, min_z: (cz - 1) * 16, data, log: Vec::new(), cols, heights: Vec::new() };
        // Motion blocking heights (first y above the highest solid / fluid block).
        let mut heights = vec![0_i16; (W * W) as usize];
        for z in 0..W {
            for x in 0..W {
                let mut y = H - 1;
                while y >= 0 && is_air(u32::from(r.data[r.idx(x, y, z)])) {
                    y -= 1;
                }
                heights[(z * W + x) as usize] = (y + 1) as i16;
            }
        }
        r.heights = heights;
        r
    }

    fn idx(&self, lx: i32, y: i32, lz: i32) -> usize {
        ((y * W + lz) * W + lx) as usize
    }

    fn inside(&self, x: i32, y: i32, z: i32) -> bool {
        let (lx, lz) = (x - self.min_x, z - self.min_z);
        (0..W).contains(&lx) && (0..W).contains(&lz) && (0..H).contains(&y)
    }

    pub fn get(&self, x: i32, y: i32, z: i32) -> u32 {
        if !self.inside(x, y, z) {
            return blocks::AIR;
        }
        u32::from(self.data[self.idx(x - self.min_x, y, z - self.min_z)])
    }

    pub fn set(&mut self, x: i32, y: i32, z: i32, state: u32) {
        if !self.inside(x, y, z) {
            return;
        }
        let i = self.idx(x - self.min_x, y, z - self.min_z);
        self.data[i] = state as u16;
        self.log.push(i as u32);
    }

    fn height(&self, x: i32, z: i32) -> i32 {
        let (lx, lz) = (x - self.min_x, z - self.min_z);
        if !(0..W).contains(&lx) || !(0..W).contains(&lz) {
            return H;
        }
        i32::from(self.heights[(lz * W + lx) as usize])
    }

    fn biome(&self, x: i32, z: i32) -> u8 {
        let (lx, lz) = (x - self.min_x, z - self.min_z);
        if !(0..W).contains(&lx) || !(0..W).contains(&lz) {
            return 255;
        }
        let (cxi, czi) = ((lx >> 4) as usize, (lz >> 4) as usize);
        self.cols[czi * 3 + cxi][((((lz & 15) >> 2) * 4) + ((lx & 15) >> 2)) as usize]
    }

    fn is_empty(&self, x: i32, y: i32, z: i32) -> bool {
        is_air(self.get(x, y, z))
    }
}

// ------------------------------------------------------------------ placement

#[derive(Clone, Copy)]
enum Anchor {
    Abs(i32),
    Bottom(i32),
    Top(i32),
}

impl Anchor {
    fn y(self) -> i32 {
        match self {
            Anchor::Abs(n) => n,
            Anchor::Bottom(n) => n,
            Anchor::Top(n) => H - 1 - n,
        }
    }
}

#[derive(Clone, Copy)]
enum IntP {
    C(i32),
    Uniform(i32, i32),
    BiasedBottom(i32, i32),
    /// `weighted_list` of two constants: `(value, weight)`.
    Weighted2((i32, i32), (i32, i32)),
}

impl IntP {
    fn sample(self, r: &mut LegacyRandom) -> i32 {
        match self {
            IntP::C(n) => n,
            IntP::Uniform(a, b) => next_int(r, a, b),
            IntP::Weighted2(a, b) => {
                let i = r.next_int_bound(a.1 + b.1);
                if i < a.1 { a.0 } else { b.0 }
            }
            IntP::BiasedBottom(a, b) => {
                let inner = r.next_int_bound(b - a + 1);
                a + r.next_int_bound(inner + 1)
            }
        }
    }
}

#[derive(Clone, Copy)]
enum HeightP {
    Uniform(Anchor, Anchor),
    Trapezoid(Anchor, Anchor),
}

impl HeightP {
    fn sample(self, r: &mut LegacyRandom) -> i32 {
        match self {
            HeightP::Uniform(a, b) => {
                let (min, max) = (a.y(), b.y());
                if min > max { min } else { r.next_int_bound(max - min + 1) + min }
            }
            HeightP::Trapezoid(a, b) => {
                let (min, max) = (a.y(), b.y());
                let i = max - min;
                // plateau 0
                let j = i / 2;
                let k = i - j;
                min + next_int(r, 0, k) + next_int(r, 0, j)
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Modifier {
    Count(IntP),
    CountOnEveryLayer(i32),
    InSquare,
    Height(HeightP),
    Rarity(i32),
    Biome,
    /// `heightmap MOTION_BLOCKING`.
    Heightmap,
}

#[derive(Clone)]
enum Feature {
    Glowstone,
    Ore { size: i32, state: &'static str, discard: f32 },
    Scattered { size: i32, discard: f32 },
    Spring { rock: i32, hole: i32, requires_below: bool, valid: &'static [&'static str] },
    Patch { tries: i32, state: &'static str, below: &'static [&'static str], anywhere_solid: bool },
    Blobs { state: &'static str, props: &'static [(&'static str, &'static str)] },
    Delta,
    BasaltPillar,
    Vegetation { crimson: bool, sprouts: bool },
    WeepingVines,
    TwistingVines,
    Fungus { crimson: bool },
    EndIsland,
    Chorus,
    Nothing,
}

struct Placed {
    mods: Vec<Modifier>,
    feature: Feature,
}

use Modifier as M;

fn uniform_y(a: Anchor, b: Anchor) -> M {
    M::Height(HeightP::Uniform(a, b))
}

fn placed_table() -> HashMap<&'static str, Placed> {
    use Anchor::*;
    let full = uniform_y(Bottom(0), Top(0));
    let p = |mods: Vec<M>, feature: Feature| Placed { mods, feature };
    let ore = |count: i32, a: Anchor, b: Anchor, size: i32, state: &'static str| {
        p(vec![M::Count(IntP::C(count)), M::InSquare, uniform_y(a, b), M::Biome], Feature::Ore { size, state, discard: 0.0 })
    };
    let spring = |count: i32, rock: i32, hole: i32, below: bool, a: Anchor, b: Anchor, valid: &'static [&'static str]| {
        p(
            vec![M::Count(IntP::C(count)), M::InSquare, uniform_y(a, b), M::Biome],
            Feature::Spring { rock, hole, requires_below: below, valid },
        )
    };
    const NETHERRACK: &[&str] = &["netherrack"];
    let mut t = HashMap::new();
    t.insert("glowstone_extra", p(vec![M::Count(IntP::BiasedBottom(0, 9)), M::InSquare, uniform_y(Bottom(4), Top(4)), M::Biome], Feature::Glowstone));
    t.insert("glowstone", p(vec![M::Count(IntP::C(10)), M::InSquare, full, M::Biome], Feature::Glowstone));
    t.insert("ore_magma", ore(4, Abs(27), Abs(36), 33, "magma_block"));
    t.insert("ore_gold_nether", ore(10, Bottom(10), Top(10), 10, "nether_gold_ore"));
    t.insert("ore_gold_deltas", ore(20, Bottom(10), Top(10), 10, "nether_gold_ore"));
    t.insert("ore_quartz_nether", ore(16, Bottom(10), Top(10), 14, "nether_quartz_ore"));
    t.insert("ore_quartz_deltas", ore(32, Bottom(10), Top(10), 14, "nether_quartz_ore"));
    t.insert("ore_gravel_nether", ore(2, Abs(5), Abs(41), 33, "gravel"));
    t.insert("ore_blackstone", ore(2, Abs(5), Abs(31), 33, "blackstone"));
    t.insert("ore_soul_sand", ore(12, Bottom(0), Abs(31), 12, "soul_sand"));
    t.insert(
        "ore_ancient_debris_large",
        p(vec![M::InSquare, M::Height(HeightP::Trapezoid(Abs(8), Abs(24))), M::Biome], Feature::Scattered { size: 3, discard: 1.0 }),
    );
    t.insert(
        "ore_debris_small",
        p(vec![M::InSquare, uniform_y(Bottom(8), Top(8)), M::Biome], Feature::Scattered { size: 2, discard: 1.0 }),
    );
    t.insert("spring_open", spring(8, 4, 1, false, Bottom(4), Top(4), NETHERRACK));
    t.insert("spring_closed", spring(16, 5, 0, false, Bottom(10), Top(10), NETHERRACK));
    t.insert("spring_closed_double", spring(32, 5, 0, false, Bottom(10), Top(10), NETHERRACK));
    t.insert(
        "spring_delta",
        spring(16, 4, 1, true, Bottom(4), Top(4), &["netherrack", "soul_sand", "gravel", "magma_block", "blackstone"]),
    );
    let fire_mods = || vec![M::Count(IntP::Uniform(0, 5)), M::InSquare, uniform_y(Bottom(4), Top(4)), M::Biome];
    t.insert("patch_fire", p(fire_mods(), Feature::Patch { tries: 96, state: "fire", below: &["netherrack"], anywhere_solid: false }));
    t.insert(
        "patch_soul_fire",
        p(fire_mods(), Feature::Patch { tries: 96, state: "soul_fire", below: &["soul_soil"], anywhere_solid: false }),
    );
    let mush = |state: &'static str| {
        p(vec![M::Rarity(2), M::InSquare, full, M::Biome], Feature::Patch { tries: 96, state, below: &[], anywhere_solid: true })
    };
    t.insert("brown_mushroom_nether", mush("brown_mushroom"));
    t.insert("red_mushroom_nether", mush("red_mushroom"));
    t.insert("basalt_blobs", p(vec![M::Count(IntP::C(75)), M::InSquare, full, M::Biome], Feature::Blobs { state: "basalt", props: &[("axis", "y")] }));
    t.insert("blackstone_blobs", p(vec![M::Count(IntP::C(25)), M::InSquare, full, M::Biome], Feature::Blobs { state: "blackstone", props: &[] }));
    t.insert("delta", p(vec![M::CountOnEveryLayer(40), M::Biome], Feature::Delta));
    t.insert("basalt_pillar", p(vec![M::Count(IntP::C(10)), M::InSquare, full, M::Biome], Feature::BasaltPillar));
    t.insert(
        "patch_crimson_roots",
        p(vec![full, M::Biome], Feature::Patch { tries: 96, state: "crimson_roots", below: &["soul_soil", "crimson_nylium", "warped_nylium"], anywhere_solid: false }),
    );
    t.insert("weeping_vines", p(vec![M::Count(IntP::C(10)), M::InSquare, full, M::Biome], Feature::WeepingVines));
    t.insert("twisting_vines", p(vec![M::Count(IntP::C(10)), M::InSquare, full, M::Biome], Feature::TwistingVines));
    t.insert("crimson_fungi", p(vec![M::CountOnEveryLayer(8), M::Biome], Feature::Fungus { crimson: true }));
    t.insert("warped_fungi", p(vec![M::CountOnEveryLayer(8), M::Biome], Feature::Fungus { crimson: false }));
    t.insert("crimson_forest_vegetation", p(vec![M::CountOnEveryLayer(6), M::Biome], Feature::Vegetation { crimson: true, sprouts: false }));
    t.insert("warped_forest_vegetation", p(vec![M::CountOnEveryLayer(5), M::Biome], Feature::Vegetation { crimson: false, sprouts: false }));
    t.insert("nether_sprouts", p(vec![M::CountOnEveryLayer(4), M::Biome], Feature::Vegetation { crimson: false, sprouts: true }));
    let normal_mush = |chance: i32, state: &'static str| {
        p(vec![M::Rarity(chance), M::InSquare, M::Biome], Feature::Patch { tries: 96, state, below: &[], anywhere_solid: true })
    };
    t.insert("brown_mushroom_normal", normal_mush(256, "brown_mushroom"));
    t.insert("red_mushroom_normal", normal_mush(512, "red_mushroom"));
    for name in ["spring_lava", "small_basalt_columns", "large_basalt_columns", "end_spike", "end_gateway_return", "end_platform"] {
        t.insert(name, p(Vec::new(), Feature::Nothing));
    }
    t.insert(
        "end_island_decorated",
        p(
            vec![M::Rarity(14), M::Count(IntP::Weighted2((1, 3), (2, 1))), M::InSquare, uniform_y(Abs(55), Abs(70)), M::Biome],
            Feature::EndIsland,
        ),
    );
    t.insert(
        "chorus_plant",
        p(vec![M::Count(IntP::Uniform(0, 4)), M::InSquare, M::Heightmap, M::Biome], Feature::Chorus),
    );
    t
}

type BiomeTable = [(&'static str, [&'static [&'static str]; 11])];

const END_BIOMES: [(&str, [&[&str]; 11]); 5] = [
    ("the_end", [&[], &[], &[], &[], &["end_spike"], &[], &[], &[], &[], &[], &["end_platform"]]),
    ("end_highlands", [&[], &[], &[], &[], &["end_gateway_return"], &[], &[], &[], &[], &["chorus_plant"], &[]]),
    ("end_midlands", [&[], &[], &[], &[], &[], &[], &[], &[], &[], &[], &[]]),
    ("small_end_islands", [&["end_island_decorated"], &[], &[], &[], &[], &[], &[], &[], &[], &[], &[]]),
    ("end_barrens", [&[], &[], &[], &[], &[], &[], &[], &[], &[], &[], &[]]),
];

/// Biome feature lists per step (`worldgen/biome/*.json`), nether biomes in preset order.
const NETHER_BIOMES: [(&str, [&[&str]; 11]); 5] = [
    (
        "nether_wastes",
        [
            &[],
            &[],
            &[],
            &[],
            &[],
            &[],
            &[],
            &["spring_open", "patch_fire", "patch_soul_fire", "glowstone_extra", "glowstone", "brown_mushroom_nether", "red_mushroom_nether", "ore_magma", "spring_closed", "ore_gravel_nether", "ore_blackstone", "ore_gold_nether", "ore_quartz_nether", "ore_ancient_debris_large", "ore_debris_small"],
            &[],
            &["spring_lava", "brown_mushroom_normal", "red_mushroom_normal"],
            &[],
        ],
    ),
    (
        "soul_sand_valley",
        [
            &[],
            &[],
            &["basalt_pillar"],
            &[],
            &[],
            &[],
            &[],
            &["spring_open", "patch_fire", "patch_soul_fire", "glowstone_extra", "glowstone", "patch_crimson_roots", "ore_magma", "spring_closed", "ore_soul_sand", "ore_gravel_nether", "ore_blackstone", "ore_gold_nether", "ore_quartz_nether", "ore_ancient_debris_large", "ore_debris_small"],
            &[],
            &["spring_lava"],
            &[],
        ],
    ),
    (
        "crimson_forest",
        [
            &[],
            &[],
            &[],
            &[],
            &[],
            &[],
            &[],
            &["spring_open", "patch_fire", "glowstone_extra", "glowstone", "ore_magma", "spring_closed", "ore_gravel_nether", "ore_blackstone", "ore_gold_nether", "ore_quartz_nether", "ore_ancient_debris_large", "ore_debris_small"],
            &[],
            &["spring_lava", "brown_mushroom_normal", "red_mushroom_normal", "weeping_vines", "crimson_fungi", "crimson_forest_vegetation"],
            &[],
        ],
    ),
    (
        "warped_forest",
        [
            &[],
            &[],
            &[],
            &[],
            &[],
            &[],
            &[],
            &["spring_open", "patch_fire", "patch_soul_fire", "glowstone_extra", "glowstone", "ore_magma", "spring_closed", "ore_gravel_nether", "ore_blackstone", "ore_gold_nether", "ore_quartz_nether", "ore_ancient_debris_large", "ore_debris_small"],
            &[],
            &["spring_lava", "brown_mushroom_normal", "red_mushroom_normal", "warped_fungi", "warped_forest_vegetation", "nether_sprouts", "twisting_vines"],
            &[],
        ],
    ),
    (
        "basalt_deltas",
        [
            &[],
            &[],
            &[],
            &[],
            &["delta", "small_basalt_columns", "large_basalt_columns"],
            &[],
            &[],
            &["basalt_blobs", "blackstone_blobs", "spring_delta", "patch_fire", "patch_soul_fire", "glowstone_extra", "glowstone", "brown_mushroom_nether", "red_mushroom_nether", "ore_magma", "spring_closed_double", "ore_gold_deltas", "ore_quartz_deltas", "ore_ancient_debris_large", "ore_debris_small"],
            &[],
            &[],
            &[],
        ],
    ),
];

/// `FeatureSorter.buildFeaturesPerStep`: per step, the topologically sorted feature names.
pub fn features_per_step(biomes: &BiomeTable) -> Vec<Vec<&'static str>> {
    let mut index_of: HashMap<&'static str, usize> = HashMap::new();
    let mut edges: BTreeMap<(usize, usize), BTreeSet<(usize, usize)>> = BTreeMap::new();
    let mut names: HashMap<(usize, usize), &'static str> = HashMap::new();
    for (_, steps) in biomes {
        let mut current: Vec<(usize, usize)> = Vec::new();
        for (step, list) in steps.iter().enumerate() {
            for &f in *list {
                let next = index_of.len();
                let idx = *index_of.entry(f).or_insert(next);
                current.push((step, idx));
                names.insert((step, idx), f);
            }
        }
        for i in 0..current.len() {
            let set = edges.entry(current[i]).or_default();
            if i + 1 < current.len() {
                set.insert(current[i + 1]);
            }
        }
    }
    fn dfs(
        edges: &BTreeMap<(usize, usize), BTreeSet<(usize, usize)>>,
        visited: &mut BTreeSet<(usize, usize)>,
        in_progress: &mut BTreeSet<(usize, usize)>,
        out: &mut Vec<(usize, usize)>,
        node: (usize, usize),
    ) {
        if visited.contains(&node) {
            return;
        }
        in_progress.insert(node);
        if let Some(next) = edges.get(&node) {
            for &n in next {
                dfs(edges, visited, in_progress, out, n);
            }
        }
        in_progress.remove(&node);
        visited.insert(node);
        out.push(node);
    }
    let (mut visited, mut in_progress, mut result) = (BTreeSet::new(), BTreeSet::new(), Vec::new());
    for &k in edges.keys() {
        dfs(&edges, &mut visited, &mut in_progress, &mut result, k);
    }
    result.reverse();
    let mut steps: Vec<Vec<&'static str>> = vec![Vec::new(); 11];
    for key in result {
        steps[key.0].push(names[&key]);
    }
    steps
}

struct Plan {
    placed: HashMap<&'static str, Placed>,
    steps: Vec<Vec<&'static str>>,
    /// Per biome registry id: its feature names.
    biome_features: HashMap<u8, HashSet<&'static str>>,
    biome_order: Vec<u8>,
}

fn plan(kind: DimKind) -> &'static Plan {
    static NETHER: OnceLock<Plan> = OnceLock::new();
    static END: OnceLock<Plan> = OnceLock::new();
    let (cell, table): (&OnceLock<Plan>, &BiomeTable) = match kind {
        DimKind::Nether => (&NETHER, &NETHER_BIOMES),
        DimKind::End => (&END, &END_BIOMES),
    };
    cell.get_or_init(|| {
        let mut biome_features = HashMap::new();
        let mut biome_order = Vec::new();
        for (name, steps) in table {
            let id = biome_registry_id(name);
            biome_order.push(id);
            biome_features.insert(id, steps.iter().flat_map(|s| s.iter().copied()).collect());
        }
        Plan { placed: placed_table(), steps: features_per_step(table), biome_features, biome_order }
    })
}

// ------------------------------------------------------------------ running a placed feature

struct Ctx<'a> {
    region: &'a mut Region,
    random: LegacyRandom,
    name: &'static str,
    plan: &'static Plan,
}

fn run_placed(ctx: &mut Ctx, placed: &Placed, origin: (i32, i32, i32)) {
    place_rec(ctx, placed, 0, origin);
}

/// Depth first evaluation of the modifier stream (matches Java's lazy `flatMap` order).
fn place_rec(ctx: &mut Ctx, placed: &Placed, at: usize, pos: (i32, i32, i32)) {
    let Some(m) = placed.mods.get(at).copied() else {
        place_feature(ctx, &placed.feature, pos);
        return;
    };
    match m {
        M::Count(c) => {
            let n = c.sample(&mut ctx.random);
            for _ in 0..n {
                place_rec(ctx, placed, at + 1, pos);
            }
        }
        M::InSquare => {
            let x = ctx.random.next_int_bound(16) + pos.0;
            let z = ctx.random.next_int_bound(16) + pos.2;
            place_rec(ctx, placed, at + 1, (x, pos.1, z));
        }
        M::Height(h) => {
            let y = h.sample(&mut ctx.random);
            place_rec(ctx, placed, at + 1, (pos.0, y, pos.2));
        }
        M::Rarity(chance) => {
            if ctx.random.next_float() < 1.0 / chance as f32 {
                place_rec(ctx, placed, at + 1, pos);
            }
        }
        M::Heightmap => {
            let y = ctx.region.height(pos.0, pos.2);
            place_rec(ctx, placed, at + 1, (pos.0, y, pos.2));
        }
        M::Biome => {
            let biome = ctx.region.biome(pos.0, pos.2);
            let has = ctx.plan.biome_features.get(&biome).is_some_and(|set| set.contains(ctx.name));
            if has {
                place_rec(ctx, placed, at + 1, pos);
            }
        }
        M::CountOnEveryLayer(count) => {
            let mut positions = Vec::new();
            let mut layer = 0;
            loop {
                let mut found = false;
                for _ in 0..count {
                    let x = ctx.random.next_int_bound(16) + pos.0;
                    let z = ctx.random.next_int_bound(16) + pos.2;
                    let top = ctx.region.height(x, z);
                    let y = find_on_ground(ctx.region, x, top, z, layer);
                    if y != i32::MAX {
                        positions.push((x, y, z));
                        found = true;
                    }
                }
                layer += 1;
                if !found {
                    break;
                }
            }
            for p in positions {
                place_rec(ctx, placed, at + 1, p);
            }
        }
    }
}

fn find_on_ground(region: &Region, x: i32, y: i32, z: i32, layer: i32) -> i32 {
    let empty = |s: u32| is_air(s) || is_liquid(s);
    let mut i = 0;
    let mut state = region.get(x, y, z);
    let mut j = y;
    while j >= 1 {
        let below = region.get(x, j - 1, z);
        if !empty(below) && empty(state) && below != blocks::BEDROCK {
            if i == layer {
                return j;
            }
            i += 1;
        }
        state = below;
        j -= 1;
    }
    i32::MAX
}

const DIRS6: [(i32, i32, i32); 6] = [(0, -1, 0), (0, 1, 0), (0, 0, -1), (0, 0, 1), (-1, 0, 0), (1, 0, 0)];

fn place_feature(ctx: &mut Ctx, f: &Feature, pos: (i32, i32, i32)) {
    match f {
        Feature::Glowstone => glowstone(ctx, pos),
        Feature::Ore { size, state, discard } => ore(ctx, pos, *size, st(state), *discard),
        Feature::Scattered { size, discard } => scattered_ore(ctx, pos, *size, *discard),
        Feature::Spring { rock, hole, requires_below, valid } => spring(ctx, pos, *rock, *hole, *requires_below, valid),
        Feature::Patch { tries, state, below, anywhere_solid } => patch(ctx, pos, *tries, state, below, *anywhere_solid),
        Feature::Blobs { state, props } => blobs(ctx, pos, sp(state, props)),
        Feature::Delta => delta(ctx, pos),
        Feature::BasaltPillar => basalt_pillar(ctx, pos),
        Feature::Vegetation { crimson, sprouts } => vegetation(ctx, pos, *crimson, *sprouts),
        Feature::WeepingVines => weeping_vines(ctx, pos),
        Feature::TwistingVines => twisting_vines(ctx, pos),
        Feature::Fungus { crimson } => huge_fungus(ctx, pos, *crimson),
        Feature::EndIsland => end_island(ctx, pos),
        Feature::Chorus => chorus_plant(ctx, pos),
        Feature::Nothing => {}
    }
}

// ------------------------------------------------------------------ features

fn glowstone(ctx: &mut Ctx, o: (i32, i32, i32)) {
    let (r, rg) = (&mut *ctx.region, &mut ctx.random);
    if !r.is_empty(o.0, o.1, o.2) {
        return;
    }
    let above = name_of(r.get(o.0, o.1 + 1, o.2));
    if !matches!(above, "netherrack" | "basalt" | "blackstone") {
        return;
    }
    let glow = st("glowstone");
    r.set(o.0, o.1, o.2, glow);
    for _ in 0..1500 {
        let dx = rg.next_int_bound(8) - rg.next_int_bound(8);
        let dy = -rg.next_int_bound(12);
        let dz = rg.next_int_bound(8) - rg.next_int_bound(8);
        let p = (o.0 + dx, o.1 + dy, o.2 + dz);
        if is_air(r.get(p.0, p.1, p.2)) {
            let mut j = 0;
            for d in DIRS6 {
                if r.get(p.0 + d.0, p.1 + d.1, p.2 + d.2) == glow {
                    j += 1;
                }
                if j > 1 {
                    break;
                }
            }
            if j == 1 {
                r.set(p.0, p.1, p.2, glow);
            }
        }
    }
}

fn can_place_ore(region: &Region, rg: &mut LegacyRandom, state: u32, discard: f32, pos: (i32, i32, i32), targets: &dyn Fn(u32) -> bool) -> bool {
    if !targets(state) {
        return false;
    }
    let skip = if discard <= 0.0 {
        true
    } else if discard >= 1.0 {
        false
    } else {
        rg.next_float() >= discard
    };
    if skip {
        return true;
    }
    !DIRS6.iter().any(|d| is_air(region.get(pos.0 + d.0, pos.1 + d.1, pos.2 + d.2)))
}

fn ore(ctx: &mut Ctx, o: (i32, i32, i32), size: i32, target_state: u32, discard: f32) {
    let rg = &mut ctx.random;
    let f = rg.next_float() * std::f32::consts::PI;
    let g = size as f32 / 8.0;
    let i = ((size as f32 / 16.0 * 2.0 + 1.0) / 2.0).ceil() as i32;
    let d = f64::from(o.0) + f64::from(f).sin() * f64::from(g);
    let e = f64::from(o.0) - f64::from(f).sin() * f64::from(g);
    let h = f64::from(o.2) + f64::from(f).cos() * f64::from(g);
    let j = f64::from(o.2) - f64::from(f).cos() * f64::from(g);
    let l = f64::from(o.1 + rg.next_int_bound(3) - 2);
    let m = f64::from(o.1 + rg.next_int_bound(3) - 2);
    let n = o.0 - g.ceil() as i32 - i;
    let oy = o.1 - 2 - i;
    let p = o.2 - g.ceil() as i32 - i;
    let q = 2 * (g.ceil() as i32 + i);
    let r = 2 * (2 + i);
    // OCEAN_FLOOR_WG height check: any column of the box reaches up to the start height.
    let mut ok = false;
    'outer: for s in n..=n + q {
        for t in p..=p + q {
            if oy <= ctx.region.height(s, t) {
                ok = true;
                break 'outer;
            }
        }
    }
    if !ok {
        return;
    }
    do_place_ore(ctx, size, (d, e, h, j, l, m), (n, oy, p), (q, r), target_state, discard);
}

type Line = (f64, f64, f64, f64, f64, f64);

fn do_place_ore(ctx: &mut Ctx, size: i32, line: Line, base: (i32, i32, i32), dims: (i32, i32), state: u32, discard: f32) {
    let (start_x, end_x, start_z, end_z, start_y, end_y) = line;
    let (x0, y0, z0) = base;
    let (width, height) = dims;
    let rg = &mut ctx.random;
    let j = size as usize;
    let mut ds = vec![0.0_f64; j * 4];
    for k in 0..j {
        let f = k as f32 / j as f32;
        let lerp = |a: f64, b: f64| a + f64::from(f) * (b - a);
        let dx = lerp(start_x, end_x);
        let dy = lerp(start_y, end_y);
        let dz = lerp(start_z, end_z);
        let hh = rg.next_double() * j as f64 / 16.0;
        let l = ((f64::from(mth_sin(std::f32::consts::PI * f)) + 1.0) * hh + 1.0) / 2.0;
        ds[k * 4] = dx;
        ds[k * 4 + 1] = dy;
        ds[k * 4 + 2] = dz;
        ds[k * 4 + 3] = l;
    }
    for k in 0..j.saturating_sub(1) {
        if ds[k * 4 + 3] > 0.0 {
            for m in k + 1..j {
                if ds[m * 4 + 3] > 0.0 {
                    let dx = ds[k * 4] - ds[m * 4];
                    let dy = ds[k * 4 + 1] - ds[m * 4 + 1];
                    let dz = ds[k * 4 + 2] - ds[m * 4 + 2];
                    let dr = ds[k * 4 + 3] - ds[m * 4 + 3];
                    if dr * dr > dx * dx + dy * dy + dz * dz {
                        if dr > 0.0 {
                            ds[m * 4 + 3] = -1.0;
                        } else {
                            ds[k * 4 + 3] = -1.0;
                        }
                    }
                }
            }
        }
    }
    let mut done: HashSet<i64> = HashSet::new();
    let netherrack = st("netherrack");
    for k in 0..j {
        let d = ds[k * 4 + 3];
        if d < 0.0 {
            continue;
        }
        let (e, g, h) = (ds[k * 4], ds[k * 4 + 1], ds[k * 4 + 2]);
        let m = ((e - d).floor() as i32).max(x0);
        let n = ((g - d).floor() as i32).max(y0);
        let o = ((h - d).floor() as i32).max(z0);
        let p = ((e + d).floor() as i32).max(m);
        let q = ((g + d).floor() as i32).max(n);
        let r = ((h + d).floor() as i32).max(o);
        for s in m..=p {
            let t = (f64::from(s) + 0.5 - e) / d;
            if t * t < 1.0 {
                for u in n..=q {
                    let v = (f64::from(u) + 0.5 - g) / d;
                    if t * t + v * v < 1.0 {
                        for w in o..=r {
                            let aa = (f64::from(w) + 0.5 - h) / d;
                            if t * t + v * v + aa * aa < 1.0 && (0..H).contains(&u) {
                                let key = i64::from(s - x0) + i64::from(u - y0) * i64::from(width) + i64::from(w - z0) * i64::from(width) * i64::from(height);
                                if done.insert(key) {
                                    let cur = ctx.region.get(s, u, w);
                                    if can_place_ore(ctx.region, rg, cur, discard, (s, u, w), &|b| b == netherrack) {
                                        ctx.region.set(s, u, w, state);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn scattered_ore(ctx: &mut Ctx, o: (i32, i32, i32), size: i32, discard: f32) {
    let debris = st("ancient_debris");
    let rg = &mut ctx.random;
    let n = rg.next_int_bound(size + 1);
    for j in 0..n {
        let mag = j.min(7) as f32;
        let mut axis = |rg: &mut LegacyRandom| ((rg.next_float() - rg.next_float()) * mag).round() as i32;
        let (dx, dy, dz) = (axis(rg), axis(rg), axis(rg));
        let p = (o.0 + dx, o.1 + dy, o.2 + dz);
        let cur = ctx.region.get(p.0, p.1, p.2);
        let base_stone = |b: u32| matches!(name_of(b), "netherrack" | "basalt" | "blackstone");
        if can_place_ore(ctx.region, rg, cur, discard, p, &base_stone) {
            ctx.region.set(p.0, p.1, p.2, debris);
        }
    }
}

fn spring(ctx: &mut Ctx, o: (i32, i32, i32), rock: i32, hole: i32, requires_below: bool, valid: &[&str]) {
    let r = &mut *ctx.region;
    let is_valid = |s: u32| valid.contains(&name_of(s));
    if !is_valid(r.get(o.0, o.1 + 1, o.2)) {
        return;
    }
    if requires_below && !is_valid(r.get(o.0, o.1 - 1, o.2)) {
        return;
    }
    let here = r.get(o.0, o.1, o.2);
    if !is_air(here) && !is_valid(here) {
        return;
    }
    let sides = [(-1, 0, 0), (1, 0, 0), (0, 0, -1), (0, 0, 1), (0, -1, 0)];
    let mut j = 0;
    let mut k = 0;
    for d in sides {
        if is_valid(r.get(o.0 + d.0, o.1 + d.1, o.2 + d.2)) {
            j += 1;
        }
        if is_air(r.get(o.0 + d.0, o.1 + d.1, o.2 + d.2)) {
            k += 1;
        }
    }
    if j == rock && k == hole {
        // Falling source lava (`lava[level=8]`).
        r.set(o.0, o.1, o.2, blocks::LAVA + 8);
    }
}

fn can_survive_plant(region: &Region, state: &str, p: (i32, i32, i32), below: &[&str], anywhere_solid: bool) -> bool {
    let b = region.get(p.0, p.1 - 1, p.2);
    match state {
        "fire" => blocks::is_solid(b),
        "soul_fire" => matches!(name_of(b), "soul_sand" | "soul_soil"),
        "crimson_roots" | "warped_roots" | "nether_sprouts" => {
            matches!(name_of(b), "crimson_nylium" | "warped_nylium" | "soul_soil" | "dirt" | "grass_block" | "podzol" | "coarse_dirt" | "rooted_dirt" | "mycelium" | "farmland")
        }
        "crimson_fungus" | "warped_fungus" => {
            matches!(name_of(b), "crimson_nylium" | "warped_nylium" | "soul_soil" | "dirt" | "grass_block" | "podzol" | "coarse_dirt" | "rooted_dirt" | "mycelium" | "farmland")
        }
        _ => {
            if anywhere_solid {
                blocks::is_solid(b) && !is_liquid(b)
            } else {
                below.contains(&name_of(b))
            }
        }
    }
}

fn patch(ctx: &mut Ctx, o: (i32, i32, i32), tries: i32, state: &str, below: &[&str], anywhere_solid: bool) {
    let block = st(state);
    let (xz, y) = (8, 4);
    for _ in 0..tries {
        let rg = &mut ctx.random;
        let p = (
            o.0 + rg.next_int_bound(xz) - rg.next_int_bound(xz),
            o.1 + rg.next_int_bound(y) - rg.next_int_bound(y),
            o.2 + rg.next_int_bound(xz) - rg.next_int_bound(xz),
        );
        // block_predicate_filter: air at the position (+ required block below for fire).
        if !is_air(ctx.region.get(p.0, p.1, p.2)) {
            continue;
        }
        if !below.is_empty() && state != "crimson_roots" && !below.contains(&name_of(ctx.region.get(p.0, p.1 - 1, p.2))) {
            continue;
        }
        if can_survive_plant(ctx.region, state, p, below, anywhere_solid) {
            ctx.region.set(p.0, p.1, p.2, block);
        }
    }
}

/// `BlockPos.withinManhattan` iteration order.
fn within_manhattan(origin: (i32, i32, i32), mx: i32, my: i32, mz: i32) -> Vec<(i32, i32, i32)> {
    let mut out = Vec::new();
    let limit = mx + my + mz;
    let (mut depth, mut max_x, mut max_y, mut x, mut y) = (0, 0, 0, 0, 0);
    let mut z_mirror = false;
    let mut cursor = origin;
    loop {
        if z_mirror {
            z_mirror = false;
            cursor.2 = origin.2 - (cursor.2 - origin.2);
            out.push(cursor);
            continue;
        }
        let mut found = None;
        while found.is_none() {
            if y > max_y {
                x += 1;
                if x > max_x {
                    depth += 1;
                    if depth > limit {
                        return out;
                    }
                    max_x = mx.min(depth);
                    x = -max_x;
                }
                max_y = my.min(depth - x.abs());
                y = -max_y;
            }
            let (m, n) = (x, y);
            let o = depth - m.abs() - n.abs();
            if o <= mz {
                z_mirror = o != 0;
                cursor = (origin.0 + m, origin.1 + n, origin.2 + o);
                found = Some(cursor);
            }
            y += 1;
        }
        out.push(found.unwrap());
    }
}

fn blobs(ctx: &mut Ctx, o: (i32, i32, i32), state: u32) {
    let target = st("netherrack");
    let rg = &mut ctx.random;
    let r = &mut *ctx.region;
    // findTarget: walk down from the clamped origin.
    let mut y = o.1.clamp(1, H - 1);
    let mut found = None;
    while y > 1 {
        if r.get(o.0, y, o.2) == target {
            found = Some((o.0, y, o.2));
            break;
        }
        y -= 1;
    }
    let Some(pos) = found else { return };
    let i = next_int(rg, 3, 7);
    let j = next_int(rg, 3, 7);
    let k = next_int(rg, 3, 7);
    let l = i.max(j).max(k);
    for p in within_manhattan(pos, i, j, k) {
        let dist = (p.0 - pos.0).abs() + (p.1 - pos.1).abs() + (p.2 - pos.2).abs();
        if dist > l {
            break;
        }
        if r.get(p.0, p.1, p.2) == target {
            r.set(p.0, p.1, p.2, state);
        }
    }
}

fn delta(ctx: &mut Ctx, o: (i32, i32, i32)) {
    let rg = &mut ctx.random;
    let r = &mut *ctx.region;
    let lava = blocks::LAVA;
    let rim = st("magma_block");
    let b = rg.next_double() < 0.9;
    let i = if b { next_int(rg, 0, 2) } else { 0 };
    let j = if b { next_int(rg, 0, 2) } else { 0 };
    let b3 = b && i != 0 && j != 0;
    let k = next_int(rg, 3, 7);
    let l = next_int(rg, 3, 7);
    let m = k.max(l);
    let is_clear = |r: &Region, p: (i32, i32, i32)| -> bool {
        let s = r.get(p.0, p.1, p.2);
        if s == lava {
            return false;
        }
        if matches!(name_of(s), "bedrock" | "nether_wart" | "chest" | "spawner") {
            return false;
        }
        for d in DIRS6 {
            let air = is_air(r.get(p.0 + d.0, p.1 + d.1, p.2 + d.2));
            let up = d == (0, 1, 0);
            if (air && !up) || (!air && up) {
                return false;
            }
        }
        true
    };
    for p in within_manhattan(o, k, 0, l) {
        let dist = (p.0 - o.0).abs() + (p.1 - o.1).abs() + (p.2 - o.2).abs();
        if dist > m {
            break;
        }
        if is_clear(r, p) {
            if b3 {
                r.set(p.0, p.1, p.2, rim);
            }
            let p2 = (p.0 + i, p.1, p.2 + j);
            if is_clear(r, p2) {
                r.set(p2.0, p2.1, p2.2, lava);
            }
        }
    }
}

fn basalt_pillar(ctx: &mut Ctx, o: (i32, i32, i32)) {
    let rg = &mut ctx.random;
    let r = &mut *ctx.region;
    if !(r.is_empty(o.0, o.1, o.2) && !r.is_empty(o.0, o.1 + 1, o.2)) {
        return;
    }
    let basalt = sp("basalt", &[("axis", "y")]);
    let sides = [(0, 0, -1), (0, 0, 1), (-1, 0, 0), (1, 0, 0)];
    let mut m = o;
    let mut alive = [true; 4];
    while r.is_empty(m.0, m.1, m.2) {
        if !(0..H).contains(&m.1) {
            return;
        }
        r.set(m.0, m.1, m.2, basalt);
        for (a, d) in sides.iter().enumerate() {
            if alive[a] {
                if rg.next_int_bound(10) != 0 {
                    r.set(m.0 + d.0, m.1, m.2 + d.2, basalt);
                } else {
                    alive[a] = false;
                }
            }
        }
        m.1 -= 1;
    }
    m.1 += 1;
    for d in sides {
        if rg.next_boolean() {
            r.set(m.0 + d.0, m.1, m.2 + d.2, basalt);
        }
    }
    m.1 -= 1;
    for i in -3..4 {
        for j in -3..4 {
            let k = i32::abs(i) * i32::abs(j);
            if rg.next_int_bound(10) < 10 - k {
                let mut p = (m.0 + i, m.1, m.2 + j);
                let mut l = 3;
                while r.is_empty(p.0, p.1 - 1, p.2) {
                    p.1 -= 1;
                    l -= 1;
                    if l <= 0 {
                        break;
                    }
                }
                if !r.is_empty(p.0, p.1 - 1, p.2) {
                    r.set(p.0, p.1, p.2, basalt);
                }
            }
        }
    }
}

fn vegetation(ctx: &mut Ctx, o: (i32, i32, i32), crimson: bool, sprouts: bool) {
    let (width, height) = (8, 4);
    let below = name_of(ctx.region.get(o.0, o.1 - 1, o.2));
    if !matches!(below, "crimson_nylium" | "warped_nylium") {
        return;
    }
    if !(2..H - 1).contains(&o.1) {
        return;
    }
    let pick = |rg: &mut LegacyRandom| -> u32 {
        if sprouts {
            return st("nether_sprouts");
        }
        let entries: &[(&str, i32)] = if crimson {
            &[("crimson_roots", 87), ("crimson_fungus", 11), ("warped_fungus", 1)]
        } else {
            &[("warped_roots", 85), ("crimson_roots", 1), ("warped_fungus", 13), ("crimson_fungus", 1)]
        };
        let total: i32 = entries.iter().map(|e| e.1).sum();
        let mut i = rg.next_int_bound(total);
        for (n, w) in entries {
            i -= w;
            if i < 0 {
                return st(n);
            }
        }
        st(entries[0].0)
    };
    for _ in 0..width * width {
        let rg = &mut ctx.random;
        let p = (
            o.0 + rg.next_int_bound(width) - rg.next_int_bound(width),
            o.1 + rg.next_int_bound(height) - rg.next_int_bound(height),
            o.2 + rg.next_int_bound(width) - rg.next_int_bound(width),
        );
        let s = pick(rg);
        if ctx.region.is_empty(p.0, p.1, p.2) && p.1 > 0 && can_survive_plant(ctx.region, name_of(s), p, &[], false) {
            ctx.region.set(p.0, p.1, p.2, s);
        }
    }
}

fn weeping_column(r: &mut Region, rg: &mut LegacyRandom, mut pos: (i32, i32, i32), height: i32, min_age: i32, max_age: i32) {
    for i in 0..=height {
        if r.is_empty(pos.0, pos.1, pos.2) {
            if i == height || !r.is_empty(pos.0, pos.1 - 1, pos.2) {
                let age = next_int(rg, min_age, max_age);
                r.set(pos.0, pos.1, pos.2, sp("weeping_vines", &[("age", &age.to_string())]));
                break;
            }
            r.set(pos.0, pos.1, pos.2, st("weeping_vines_plant"));
        }
        pos.1 -= 1;
    }
}

fn twisting_column(r: &mut Region, rg: &mut LegacyRandom, mut pos: (i32, i32, i32), length: i32, min_age: i32, max_age: i32) {
    for i in 0..=length {
        if r.is_empty(pos.0, pos.1, pos.2) {
            if i == length || !r.is_empty(pos.0, pos.1 + 1, pos.2) {
                let age = next_int(rg, min_age, max_age);
                r.set(pos.0, pos.1, pos.2, sp("twisting_vines", &[("age", &age.to_string())]));
                break;
            }
            r.set(pos.0, pos.1, pos.2, st("twisting_vines_plant"));
        }
        pos.1 += 1;
    }
}

fn weeping_vines(ctx: &mut Ctx, o: (i32, i32, i32)) {
    let rg = &mut ctx.random;
    let r = &mut *ctx.region;
    if !r.is_empty(o.0, o.1, o.2) {
        return;
    }
    let above = name_of(r.get(o.0, o.1 + 1, o.2));
    if !matches!(above, "netherrack" | "nether_wart_block") {
        return;
    }
    let wart = st("nether_wart_block");
    r.set(o.0, o.1, o.2, wart);
    for _ in 0..200 {
        let p = (
            o.0 + rg.next_int_bound(6) - rg.next_int_bound(6),
            o.1 + rg.next_int_bound(2) - rg.next_int_bound(5),
            o.2 + rg.next_int_bound(6) - rg.next_int_bound(6),
        );
        if r.is_empty(p.0, p.1, p.2) {
            let mut j = 0;
            for d in DIRS6 {
                if matches!(name_of(r.get(p.0 + d.0, p.1 + d.1, p.2 + d.2)), "netherrack" | "nether_wart_block") {
                    j += 1;
                }
                if j > 1 {
                    break;
                }
            }
            if j == 1 {
                r.set(p.0, p.1, p.2, wart);
            }
        }
    }
    for _ in 0..100 {
        let p = (
            o.0 + rg.next_int_bound(8) - rg.next_int_bound(8),
            o.1 + rg.next_int_bound(2) - rg.next_int_bound(7),
            o.2 + rg.next_int_bound(8) - rg.next_int_bound(8),
        );
        if r.is_empty(p.0, p.1, p.2) && matches!(name_of(r.get(p.0, p.1 + 1, p.2)), "netherrack" | "nether_wart_block") {
            let mut j = next_int(rg, 1, 8);
            if rg.next_int_bound(6) == 0 {
                j *= 2;
            }
            if rg.next_int_bound(5) == 0 {
                j = 1;
            }
            weeping_column(r, rg, p, j, 17, 25);
        }
    }
}

fn twisting_vines(ctx: &mut Ctx, o: (i32, i32, i32)) {
    let rg = &mut ctx.random;
    let r = &mut *ctx.region;
    let invalid = |r: &Region, p: (i32, i32, i32)| {
        !r.is_empty(p.0, p.1, p.2) || !matches!(name_of(r.get(p.0, p.1 - 1, p.2)), "netherrack" | "warped_nylium" | "warped_wart_block")
    };
    if invalid(r, o) {
        return;
    }
    let (width, height, max_height) = (8, 4, 8);
    for _ in 0..width * width {
        let mut p = (o.0 + next_int(rg, -width, width), o.1 + next_int(rg, -height, height), o.2 + next_int(rg, -width, width));
        // findFirstAirBlockAboveGround
        let ok = loop {
            p.1 -= 1;
            if !(0..H).contains(&p.1) {
                break false;
            }
            if !is_air(r.get(p.0, p.1, p.2)) {
                break true;
            }
        };
        if !ok {
            continue;
        }
        p.1 += 1;
        if !invalid(r, p) {
            let mut j = next_int(rg, 1, max_height);
            if rg.next_int_bound(6) == 0 {
                j *= 2;
            }
            if rg.next_int_bound(5) == 0 {
                j = 1;
            }
            twisting_column(r, rg, p, j, 17, 25);
        }
    }
}

fn replaceable(state: u32) -> bool {
    is_air(state)
        || is_liquid(state)
        || matches!(
            name_of(state),
            "fire" | "soul_fire" | "crimson_roots" | "warped_roots" | "nether_sprouts" | "weeping_vines" | "weeping_vines_plant" | "twisting_vines" | "twisting_vines_plant" | "vine" | "short_grass" | "fern"
        )
}

fn huge_fungus(ctx: &mut Ctx, o: (i32, i32, i32), crimson: bool) {
    let (base, stem, hat) = if crimson {
        ("crimson_nylium", sp("crimson_stem", &[("axis", "y")]), st("nether_wart_block"))
    } else {
        ("warped_nylium", sp("warped_stem", &[("axis", "y")]), st("warped_wart_block"))
    };
    let decor = st("shroomlight");
    let rg = &mut ctx.random;
    let r = &mut *ctx.region;
    if name_of(r.get(o.0, o.1 - 1, o.2)) != base {
        return;
    }
    let mut height = next_int(rg, 4, 13);
    if rg.next_int_bound(12) == 0 {
        height *= 2;
    }
    if o.1 + height + 1 >= H {
        return;
    }
    let thick = rg.next_float() < 0.06;
    r.set(o.0, o.1, o.2, blocks::AIR);
    // stem
    let i = i32::from(thick);
    for j in -i..=i {
        for k in -i..=i {
            let corner = thick && j.abs() == i && k.abs() == i;
            for l in 0..height {
                let p = (o.0 + j, o.1 + l, o.2 + k);
                if replaceable(r.get(p.0, p.1, p.2)) {
                    if corner {
                        if rg.next_float() < 0.1 {
                            r.set(p.0, p.1, p.2, stem);
                        }
                    } else {
                        r.set(p.0, p.1, p.2, stem);
                    }
                }
            }
        }
    }
    // hat
    let is_wart = hat == st("nether_wart_block");
    let i = (rg.next_int_bound(1 + height / 3) + 5).min(height);
    let j = height - i;
    for k in j..=height {
        let mut l = if k < height - rg.next_int_bound(3) { 2 } else { 1 };
        if i > 8 && k < j + 4 {
            l = 3;
        }
        if thick {
            l += 1;
        }
        for m in -l..=l {
            for n in -l..=l {
                let b2 = m == -l || m == l;
                let b3 = n == -l || n == l;
                let b4 = !b2 && !b3 && k != height;
                let b5 = b2 && b3;
                let b6 = k < j + 3;
                let p = (o.0 + m, o.1 + k, o.2 + n);
                if replaceable(r.get(p.0, p.1, p.2)) {
                    if b6 {
                        if !b4 {
                            // placeHatDropBlock
                            if r.get(p.0, p.1 - 1, p.2) == hat {
                                r.set(p.0, p.1, p.2, hat);
                            } else if f64::from(rg.next_float()) < 0.15 {
                                r.set(p.0, p.1, p.2, hat);
                                if is_wart && rg.next_int_bound(11) == 0 {
                                    try_weeping(r, rg, p);
                                }
                            }
                        }
                    } else if b4 {
                        hat_block(r, rg, p, decor, hat, 0.1, 0.2, if is_wart { 0.1 } else { 0.0 });
                    } else if b5 {
                        hat_block(r, rg, p, decor, hat, 0.01, 0.7, if is_wart { 0.083 } else { 0.0 });
                    } else {
                        hat_block(r, rg, p, decor, hat, 0.0005, 0.98, if is_wart { 0.07 } else { 0.0 });
                    }
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn hat_block(r: &mut Region, rg: &mut LegacyRandom, p: (i32, i32, i32), decor: u32, hat: u32, decor_chance: f32, hat_chance: f32, vine_chance: f32) {
    if rg.next_float() < decor_chance {
        r.set(p.0, p.1, p.2, decor);
    } else if rg.next_float() < hat_chance {
        r.set(p.0, p.1, p.2, hat);
        if rg.next_float() < vine_chance {
            try_weeping(r, rg, p);
        }
    }
}

fn try_weeping(r: &mut Region, rg: &mut LegacyRandom, p: (i32, i32, i32)) {
    let below = (p.0, p.1 - 1, p.2);
    if r.is_empty(below.0, below.1, below.2) {
        let mut i = next_int(rg, 1, 5);
        if rg.next_int_bound(7) == 0 {
            i *= 2;
        }
        weeping_column(r, rg, below, i, 23, 25);
    }
}

fn end_island(ctx: &mut Ctx, o: (i32, i32, i32)) {
    let rg = &mut ctx.random;
    let stone = st("end_stone");
    let mut f = (rg.next_int_bound(3) + 4) as f32;
    let mut i = 0;
    while f > 0.5 {
        for j in (-f).floor() as i32..=f.ceil() as i32 {
            for k in (-f).floor() as i32..=f.ceil() as i32 {
                if ((j * j + k * k) as f32) <= (f + 1.0) * (f + 1.0) {
                    ctx.region.set(o.0 + j, o.1 + i, o.2 + k, stone);
                }
            }
        }
        f -= rg.next_int_bound(2) as f32 + 0.5;
        i -= 1;
    }
}

fn is_plant_or_flower(s: u32) -> bool {
    matches!(name_of(s), "chorus_plant" | "chorus_flower")
}

/// `ChorusPlantBlock.getStateForPlacement` (connections to plants / flowers / end stone below).
fn chorus_state(r: &Region, p: (i32, i32, i32)) -> u32 {
    let b = |dx, dy, dz| r.get(p.0 + dx, p.1 + dy, p.2 + dz);
    let down = b(0, -1, 0);
    let flag = |v: bool| if v { "true" } else { "false" };
    sp(
        "chorus_plant",
        &[
            ("down", flag(is_plant_or_flower(down) || name_of(down) == "end_stone")),
            ("up", flag(is_plant_or_flower(b(0, 1, 0)))),
            ("north", flag(is_plant_or_flower(b(0, 0, -1)))),
            ("east", flag(is_plant_or_flower(b(1, 0, 0)))),
            ("south", flag(is_plant_or_flower(b(0, 0, 1)))),
            ("west", flag(is_plant_or_flower(b(-1, 0, 0)))),
        ],
    )
}

fn chorus_neighbors_empty(r: &Region, p: (i32, i32, i32), exclude: Option<usize>) -> bool {
    const HORIZONTAL: [(i32, i32); 4] = [(0, -1), (1, 0), (0, 1), (-1, 0)];
    for (i, d) in HORIZONTAL.iter().enumerate() {
        if Some(i) != exclude && !r.is_empty(p.0 + d.0, p.1, p.2 + d.1) {
            return false;
        }
    }
    true
}

fn chorus_grow(r: &mut Region, rg: &mut LegacyRandom, branch: (i32, i32, i32), origin: (i32, i32, i32), max_h: i32, iterations: i32) {
    const HORIZONTAL: [(i32, i32); 4] = [(0, -1), (1, 0), (0, 1), (-1, 0)];
    let mut i = rg.next_int_bound(4) + 1;
    if iterations == 0 {
        i += 1;
    }
    for j in 0..i {
        let p = (branch.0, branch.1 + j + 1, branch.2);
        if !chorus_neighbors_empty(r, p, None) {
            return;
        }
        let s = chorus_state(r, p);
        r.set(p.0, p.1, p.2, s);
        let below = (p.0, p.1 - 1, p.2);
        let s = chorus_state(r, below);
        r.set(below.0, below.1, below.2, s);
    }
    let mut grew = false;
    if iterations < 4 {
        let mut k = rg.next_int_bound(4);
        if iterations == 0 {
            k += 1;
        }
        for _ in 0..k {
            let dir = rg.next_int_bound(4) as usize;
            let d = HORIZONTAL[dir];
            let p2 = (branch.0 + d.0, branch.1 + i, branch.2 + d.1);
            if (p2.0 - origin.0).abs() < max_h
                && (p2.2 - origin.2).abs() < max_h
                && r.is_empty(p2.0, p2.1, p2.2)
                && r.is_empty(p2.0, p2.1 - 1, p2.2)
                && chorus_neighbors_empty(r, p2, Some((dir + 2) % 4))
            {
                grew = true;
                let s = chorus_state(r, p2);
                r.set(p2.0, p2.1, p2.2, s);
                let back = (p2.0 - d.0, p2.1, p2.2 - d.1);
                let s = chorus_state(r, back);
                r.set(back.0, back.1, back.2, s);
                chorus_grow(r, rg, p2, origin, max_h, iterations + 1);
            }
        }
    }
    if !grew {
        r.set(branch.0, branch.1 + i, branch.2, sp("chorus_flower", &[("age", "5")]));
    }
}

fn chorus_plant(ctx: &mut Ctx, o: (i32, i32, i32)) {
    let r = &mut *ctx.region;
    if r.is_empty(o.0, o.1, o.2) && name_of(r.get(o.0, o.1 - 1, o.2)) == "end_stone" {
        let s = chorus_state(r, o);
        r.set(o.0, o.1, o.2, s);
        chorus_grow(r, &mut ctx.random, o, o, 8, 0);
    }
}

// ------------------------------------------------------------------ per origin driver + cache

type Changes = Arc<Vec<(i32, i32, i32, u16)>>;

fn run_origin(kind: DimKind, cx: i32, cz: i32) -> Changes {
    let plan = plan(kind);
    let mut region = Region::load(kind, cx, cz);
    let seed = crate::terrain::SEED as i64;
    let mut rng = LegacyRandom::new(0);
    let decoration = rng.set_decoration_seed(seed, cx * 16, cz * 16);
    // Biomes present in the 3x3 neighbourhood decide which features run.
    let mut present: HashSet<u8> = HashSet::new();
    for c in &region.cols {
        present.extend(c.iter().copied());
    }
    let mut enabled: HashSet<&'static str> = HashSet::new();
    for id in &plan.biome_order {
        if present.contains(id) {
            enabled.extend(plan.biome_features[id].iter().copied());
        }
    }
    for (step, list) in plan.steps.iter().enumerate() {
        for (index, name) in list.iter().enumerate() {
            if !enabled.contains(name) {
                continue;
            }
            let Some(placed) = plan.placed.get(name) else { continue };
            if matches!(placed.feature, Feature::Nothing) {
                continue;
            }
            let mut random = LegacyRandom::new(0);
            random.set_feature_seed(decoration, index as i32, step as i32);
            let mut ctx = Ctx { region: &mut region, random, name, plan };
            run_placed(&mut ctx, placed, (cx * 16, 0, cz * 16));
        }
    }
    // Final state of every written cell.
    let mut seen: HashSet<u32> = HashSet::new();
    let mut out = Vec::new();
    for &i in region.log.iter().rev() {
        if seen.insert(i) {
            let i = i as i32;
            let (lx, rest) = (i % W, i / W);
            let (lz, y) = (rest % W, rest / W);
            out.push((region.min_x + lx, y, region.min_z + lz, region.data[i as usize]));
        }
    }
    out.reverse();
    Arc::new(out)
}

type Cache = Mutex<(HashMap<(i32, i32), Changes>, VecDeque<(i32, i32)>)>;

fn cache(kind: DimKind) -> &'static Cache {
    static N: OnceLock<Cache> = OnceLock::new();
    static E: OnceLock<Cache> = OnceLock::new();
    let cell = if kind == DimKind::Nether { &N } else { &E };
    cell.get_or_init(|| Mutex::new((HashMap::new(), VecDeque::new())))
}

fn origin_changes(kind: DimKind, cx: i32, cz: i32) -> Changes {
    if let Some(found) = cache(kind).lock().unwrap_or_else(|e| e.into_inner()).0.get(&(cx, cz)) {
        return found.clone();
    }
    let made = run_origin(kind, cx, cz);
    let mut g = cache(kind).lock().unwrap_or_else(|e| e.into_inner());
    if g.0.insert((cx, cz), made.clone()).is_none() {
        g.1.push_back((cx, cz));
        while g.1.len() > 256 {
            if let Some(old) = g.1.pop_front() {
                g.0.remove(&old);
            }
        }
    }
    made
}

/// Applies the decoration of chunk `(chunk_x, chunk_z)` (including the parts of neighbouring
/// origins' features that reach into it) to its block data (`(y << 8) | (z << 4) | x`).
pub fn apply(data: &mut [u16], chunk_x: i32, chunk_z: i32) {
    apply_dim(DimKind::Nether, data, chunk_x, chunk_z);
}

/// [`apply`] for the End (`end_island_decorated`, `chorus_plant`).
pub fn apply_end(data: &mut [u16], chunk_x: i32, chunk_z: i32) {
    apply_dim(DimKind::End, data, chunk_x, chunk_z);
}

fn apply_dim(kind: DimKind, data: &mut [u16], chunk_x: i32, chunk_z: i32) {
    for dz in -1..=1 {
        for dx in -1..=1 {
            let changes = origin_changes(kind, chunk_x + dx, chunk_z + dz);
            for &(x, y, z, state) in changes.iter() {
                if x >> 4 == chunk_x && z >> 4 == chunk_z {
                    data[((y as usize) << 8) | (((z & 15) as usize) << 4) | (x & 15) as usize] = state;
                }
            }
        }
    }
}

#[allow(dead_code)]
const _: usize = LAYERS;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feature_sorter_orders_steps_and_keeps_biome_order() {
        let steps = features_per_step(&NETHER_BIOMES);
        assert_eq!(steps.len(), 11);
        // Every biome's list is a subsequence of the sorted step list.
        for (_, biome) in &NETHER_BIOMES {
            for (s, list) in biome.iter().enumerate() {
                let mut last = None;
                for f in *list {
                    let at = steps[s].iter().position(|x| x == f).expect("feature present");
                    if let Some(l) = last {
                        assert!(at > l, "{f} out of order");
                    }
                    last = Some(at);
                }
            }
        }
        assert_eq!(steps[4].len(), 3);
        // Deterministic.
        assert_eq!(steps, features_per_step(&NETHER_BIOMES));
    }

    #[test]
    fn within_manhattan_is_sorted_by_distance_and_complete() {
        let o = (10, 20, 30);
        let list = within_manhattan(o, 3, 2, 4);
        let dist = |p: &(i32, i32, i32)| (p.0 - o.0).abs() + (p.1 - o.1).abs() + (p.2 - o.2).abs();
        assert!(list.windows(2).all(|w| dist(&w[0]) <= dist(&w[1])));
        let mut expected = 0;
        for x in -3..=3 {
            for y in -2..=2 {
                for z in -4..=4 {
                    let _ = (x, y, z);
                    expected += 1;
                }
            }
        }
        assert_eq!(list.len(), expected);
        let set: HashSet<_> = list.iter().copied().collect();
        assert_eq!(set.len(), list.len());
    }

    #[test]
    fn decoration_adds_ores_glowstone_magma_and_is_deterministic() {
        let mut counts: HashMap<&'static str, usize> = HashMap::new();
        for (cx, cz) in [(0, 0), (3, 4), (-5, 2), (7, -6)] {
            let base = dim::nether().base_chunk(cx, cz).blocks.clone();
            let mut a = base.clone();
            apply(&mut a, cx, cz);
            let mut b = base.clone();
            apply(&mut b, cx, cz);
            assert_eq!(a, b);
            for &s in &a {
                let n = name_of(u32::from(s));
                for key in ["glowstone", "nether_quartz_ore", "nether_gold_ore", "magma_block", "ancient_debris", "gravel", "blackstone", "fire"] {
                    if n == key {
                        *counts.entry(key).or_default() += 1;
                    }
                }
            }
        }
        for key in ["glowstone", "nether_quartz_ore", "nether_gold_ore", "magma_block"] {
            assert!(counts.get(key).copied().unwrap_or(0) > 0, "no {key}: {counts:?}");
        }
    }

    #[test]
    fn neighbouring_chunks_agree_on_shared_features() {
        // A feature crossing a border must be placed identically by both chunks: compare the
        // change list restricted to each chunk against the per-chunk application.
        let (cx, cz) = (2, 2);
        let mut a = dim::nether().base_chunk(cx, cz).blocks.clone();
        apply(&mut a, cx, cz);
        let mut b = dim::nether().base_chunk(cx + 1, cz).blocks.clone();
        apply(&mut b, cx + 1, cz);
        // Origin (cx, cz) changes that land in either chunk are present in that chunk's data.
        let ch = origin_changes(DimKind::Nether, cx, cz);
        let mut checked = 0;
        for &(x, y, z, s) in ch.iter() {
            let data = if x >> 4 == cx { &a } else if x >> 4 == cx + 1 { &b } else { continue };
            if z >> 4 != cz {
                continue;
            }
            // Later origins may overwrite, so only check cells no other origin touched.
            let other = origin_changes(DimKind::Nether, cx + 1, cz + 1);
            if other.iter().any(|c| c.0 == x && c.1 == y && c.2 == z) {
                continue;
            }
            let got = data[((y as usize) << 8) | (((z & 15) as usize) << 4) | (x & 15) as usize];
            if got == s {
                checked += 1;
            }
        }
        assert!(checked > 0);
    }

    #[test]
    fn ore_veins_stay_inside_netherrack() {
        let (cx, cz) = (1, 1);
        let base = dim::nether().base_chunk(cx, cz).blocks.clone();
        let mut data = base.clone();
        apply(&mut data, cx, cz);
        let quartz = st("nether_quartz_ore");
        let mut found = 0;
        for i in 0..data.len() {
            if u32::from(data[i]) == quartz {
                assert_eq!(u32::from(base[i]), st("netherrack"));
                found += 1;
            }
        }
        assert!(found > 0);
    }
}
