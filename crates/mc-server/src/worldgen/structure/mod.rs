//! Vanilla structure generation: `structure_set` placement (random spread), jigsaw assembly,
//! template pieces with processors, mineshafts and single template structures.
//!
//! Data comes from the client jar through `tools/gen_structures_data.py`
//! (`structures_data/structures.json` + `templates.pack`).
//!
//! [`starts_near`] is the entry point: all structure starts whose placement chunk lies near a
//! chunk (cached). Chunk generation clips them (see `crate::structures`).
//!
//! Legacy ports in `temples` (desert pyramid, jungle temple, swamp hut), `ocean_ruins` and `mansion`;
//! their sets live in `extra`. Not implemented: ancient cities, trail ruins, trial chambers,
//! ruined portals, buried treasure (the stronghold keeps
//! its own simplified layout in `crate::stronghold`).

pub mod adapt;
pub mod canvas;
pub mod data;
pub mod dimstarts;
pub mod env;
pub mod extra;
pub mod jigsaw;
pub mod legacy;
pub mod mansion;
pub mod mineshaft;
pub mod monument;
pub mod nbt;
pub mod ocean_ruins;
pub mod place;
pub mod portal;
pub mod proc_special;
pub mod stronghold_pieces;
pub mod template;
#[cfg(test)]
mod wave7_tests;
pub mod temples;

use std::{
    collections::HashMap,
    sync::Arc,
};

use self::{
    data::{FreqMethod, RandomSpread, SetDef, Spread, StructureDef},
    place::{Ground, Placed},
    template::{BBox, JRandom, Mirror, Rotation},
};
use crate::{blocks, terrain};

/// Radius (chunks) around a chunk in which structure starts can reach into it.
pub const START_RADIUS: i32 = 8;

pub fn world_seed() -> i64 {
    super::seed()
}

// ---------------------------------------------------------------- placement math

fn spread_value(r: &mut JRandom, limit: i32, spread: &Spread) -> i32 {
    match spread {
        Spread::Linear => r.next_int_bound(limit),
        Spread::Triangular => (r.next_int_bound(limit) + r.next_int_bound(limit)) / 2,
    }
}

/// `RandomSpreadStructurePlacement.getPotentialStructureChunk` for the grid cell `(gx, gz)`.
pub fn potential_chunk(seed: i64, p: &RandomSpread, gx: i32, gz: i32) -> (i32, i32) {
    let mut r = JRandom::large_feature_with_salt(seed, gx, gz, p.salt);
    let limit = p.spacing - p.separation;
    let dx = spread_value(&mut r, limit, &p.spread);
    let dz = spread_value(&mut r, limit, &p.spread);
    (gx * p.spacing + dx, gz * p.spacing + dz)
}

fn passes_frequency(seed: i64, p: &RandomSpread, cx: i32, cz: i32) -> bool {
    if p.frequency >= 1.0 {
        return true;
    }
    match p.method {
        FreqMethod::Default => JRandom::large_feature_with_salt(seed, cx, cz, p.salt).next_float() < p.frequency as f32,
        FreqMethod::Legacy1 => {
            let (i, j) = (cx >> 4, cz >> 4);
            let mut r = JRandom::new(i64::from(i ^ (j << 4)) ^ seed);
            r.next_int();
            r.next_int_bound((1.0 / p.frequency) as i32) == 0
        }
        FreqMethod::Legacy2 => JRandom::large_feature_with_salt(seed, cx, cz, 10_387_319).next_float() < p.frequency as f32,
        FreqMethod::Legacy3 => JRandom::large_feature_seed(seed, cx, cz).next_double() < p.frequency,
    }
}

fn cell_of(chunk: i32, spacing: i32) -> i32 {
    chunk.div_euclid(spacing)
}

/// Whether `(cx, cz)` is a structure start chunk of the placement (ignoring biomes).
pub fn is_start_chunk(seed: i64, p: &RandomSpread, cx: i32, cz: i32) -> bool {
    if potential_chunk(seed, p, cell_of(cx, p.spacing), cell_of(cz, p.spacing)) != (cx, cz) {
        return false;
    }
    if !passes_frequency(seed, p, cx, cz) {
        return false;
    }
    if let Some((other, count)) = &p.exclusion {
        if let Some(set) = data::set(other) {
            if has_start_in_range(seed, &set.placement, cx, cz, *count) {
                return false;
            }
        }
    }
    true
}

fn has_start_in_range(seed: i64, p: &RandomSpread, cx: i32, cz: i32, r: i32) -> bool {
    for gz in cell_of(cz - r, p.spacing)..=cell_of(cz + r, p.spacing) {
        for gx in cell_of(cx - r, p.spacing)..=cell_of(cx + r, p.spacing) {
            let (px, pz) = potential_chunk(seed, p, gx, gz);
            if (px - cx).abs() <= r && (pz - cz).abs() <= r && passes_frequency(seed, p, px, pz) {
                return true;
            }
        }
    }
    false
}

// ---------------------------------------------------------------- terrain access

/// Ground model backed by the overworld terrain generator.
pub struct TerrainGround;

impl Ground for TerrainGround {
    fn free_height(&self, x: i32, z: i32) -> i32 {
        (terrain::column(x, z).height + 1).max(terrain::SEA_LEVEL)
    }

    fn existing(&self, x: i32, y: i32, z: i32) -> u32 {
        let h = terrain::column(x, z).height;
        if y <= h {
            blocks::STONE
        } else if y < terrain::SEA_LEVEL {
            blocks::WATER
        } else {
            blocks::AIR
        }
    }
}

fn ocean_floor(x: i32, z: i32) -> i32 {
    terrain::column(x, z).height + 1
}

// ---------------------------------------------------------------- starts

pub enum Body {
    Blocks(Placed),
    Mineshaft(mineshaft::Mineshaft),
}

pub struct Start {
    pub set: &'static str,
    pub structure: &'static str,
    pub chunk: (i32, i32),
    pub bbox: BBox,
    pub body: Body,
}

fn biome_ok(def: &StructureDef, x: i32, z: i32) -> bool {
    def.biomes.contains(terrain::biome_at(x, z).name())
}

fn jigsaw_start(def: &'static StructureDef, cx: i32, cz: i32) -> Option<(BBox, Placed)> {
    jigsaw_start_env(&env::OverworldEnv, def, cx, cz)
}

/// Assembles and places a jigsaw structure in the dimension described by `env`: pool aliases,
/// `start_jigsaw_name`, start height, dimension padding, vertical distance, waterlogging and the
/// terrain adaptation modes (`beard_thin` here, the others when the chunk is written, see [`adapt`]).
pub fn jigsaw_start_env(env: &dyn env::Env, def: &'static StructureDef, cx: i32, cz: i32) -> Option<(BBox, Placed)> {
    let start_y = match def.start_height {
        data::StartHeight::Absolute(y) => y,
        data::StartHeight::Uniform(..) => 0,
    };
    let params = jigsaw::Params {
        start_pool: &def.start_pool,
        max_depth: def.size,
        expansion_hack: def.expansion_hack,
        project_start: def.project_to_heightmap,
        max_distance: def.max_distance,
        start_pos: [cx * 16, start_y, cz * 16],
        min_y: env.min_y(),
        max_y: env.max_y(),
    };
    let mut aliases = HashMap::new();
    if !def.aliases.is_empty() {
        let mut rng = JRandom::large_feature_seed(world_seed() ^ 0x414c_4941, cx, cz);
        data::Alias::resolve(&def.aliases, &mut rng, &mut aliases);
    }
    let ext = jigsaw::Ext {
        aliases: (!aliases.is_empty()).then_some(&aliases),
        start_jigsaw: def.start_jigsaw.as_deref(),
        vertical: def.max_distance_vertical,
        pad_bottom: def.padding.0,
        pad_top: def.padding.1,
        uniform_height: match def.start_height {
            data::StartHeight::Uniform(a, b) => Some((a, b)),
            data::StartHeight::Absolute(_) => None,
        },
    };
    let surface_check = def.project_to_heightmap;
    let pieces = jigsaw::assemble_ext(
        &params,
        &ext,
        world_seed(),
        cx,
        cz,
        &|x, z| env.free_height(x, z),
        &|x, y, z| {
            let biome = if surface_check { env.surface_biome(x, z) } else { env.biome_at(x, y, z) };
            def.biomes.contains(biome)
        },
    )?;
    let place_ext = place::PlaceExt { waterlog: !def.ignore_waterlogging };
    let mut placed = Placed::default();
    let mut bbox = pieces[0].bbox;
    for piece in &pieces {
        bbox.encapsulate(piece.bbox.min);
        bbox.encapsulate(piece.bbox.max);
        place::place_piece_ext(piece, &place_ext, env, &mut placed);
    }
    match def.adaptation {
        data::Adapt::BeardThin => {
            // `beard_thin` approximation: fill the gap between the terrain and rigid pieces.
            let mut beard: Vec<(i32, i32, i32, u32)> = Vec::new();
            for piece in pieces.iter().filter(|p| p.rigid) {
                let floor = piece.bbox.min[1];
                for x in piece.bbox.min[0]..=piece.bbox.max[0] {
                    for z in piece.bbox.min[2]..=piece.bbox.max[2] {
                        let h = env.ocean_floor(x, z) - 1;
                        let top = (floor - 1).min(h + 8);
                        for y in (h + 1)..=top {
                            beard.push((x, y, z, blocks::DIRT));
                        }
                    }
                }
            }
            beard.append(&mut placed.puts);
            placed.puts = beard;
        }
        data::Adapt::None => {}
        mode => {
            for piece in pieces.iter().filter(|p| p.rigid) {
                placed.adapt.push((piece.bbox, mode));
            }
            // Pieces may extend the structure box by the adaptation reach.
            bbox.min = [bbox.min[0] - 4, bbox.min[1] - 6, bbox.min[2] - 4];
            bbox.max = [bbox.max[0] + 4, bbox.max[1] + 4, bbox.max[2] + 4];
        }
    }
    if def.name == "bastion_remnant" {
        dimstarts::add_bastion_mobs(&pieces, &mut placed, cx, cz);
    }
    Some((bbox, placed))
}

const IGLOO: [(&str, [i32; 3], [i32; 3]); 3] = [
    ("igloo/top", [0, 0, 0], [3, 5, 5]),
    ("igloo/middle", [2, -3, 4], [1, 3, 1]),
    ("igloo/bottom", [0, -3, -2], [3, 6, 7]),
];

fn single_template(
    name: &str,
    origin: [i32; 3],
    rot: Rotation,
    pivot: [i32; 3],
    ignore_air: bool,
    out: &mut Placed,
    bbox: &mut Option<BBox>,
) {
    let Some(t) = template::load(name) else { return };
    let b = t.bbox(rot, pivot, origin);
    match bbox {
        Some(total) => {
            total.encapsulate(b.min);
            total.encapsulate(b.max);
        }
        None => *bbox = Some(b),
    }
    place::place_template(
        &t,
        &place::Settings {
            rot,
            mirror: Mirror::None,
            pivot,
            origin,
            processors: &[],
            replace_jigsaws: true,
            ignore_air,
            gravity: false,
        },
        &TerrainGround,
        out,
    );
}

fn igloo_start(cx: i32, cz: i32) -> Option<(BBox, Placed)> {
    let mut rng = JRandom::large_feature_seed(world_seed(), cx, cz);
    let pos = [cx * 16, 90, cz * 16];
    let rot = Rotation::random(&mut rng);
    let mut list: Vec<(&str, i32)> = Vec::new();
    if rng.next_double() < 0.5 {
        let n = rng.next_int_bound(8) + 4;
        list.push(("igloo/bottom", n * 3));
        for j in 0..n - 1 {
            list.push(("igloo/middle", j * 3));
        }
    }
    list.push(("igloo/top", 0));
    let ground = TerrainGround;
    let mut out = Placed::default();
    let mut bbox = None;
    for (name, down) in list {
        let (_, offset, pivot) = *IGLOO.iter().find(|(n, _, _)| *n == name)?;
        let mut origin = [pos[0] + offset[0], pos[1] + offset[1] - down, pos[2] + offset[2]];
        let rel = template::transform([3 - offset[0], 0, -offset[2]], Mirror::None, rot, pivot);
        let surface = ground.free_height(origin[0] + rel[0], origin[2] + rel[2]);
        origin[1] += surface - 90 - 1;
        single_template(name, origin, rot, pivot, false, &mut out, &mut bbox);
    }
    Some((bbox?, out))
}

const SHIP_BEACHED: [&str; 11] = [
    "with_mast",
    "sideways_full",
    "sideways_fronthalf",
    "sideways_backhalf",
    "rightsideup_full",
    "rightsideup_fronthalf",
    "rightsideup_backhalf",
    "with_mast_degraded",
    "rightsideup_full_degraded",
    "rightsideup_fronthalf_degraded",
    "rightsideup_backhalf_degraded",
];
const SHIP_OCEAN: [&str; 20] = [
    "with_mast",
    "upsidedown_full",
    "upsidedown_fronthalf",
    "upsidedown_backhalf",
    "sideways_full",
    "sideways_fronthalf",
    "sideways_backhalf",
    "rightsideup_full",
    "rightsideup_fronthalf",
    "rightsideup_backhalf",
    "with_mast_degraded",
    "upsidedown_full_degraded",
    "upsidedown_fronthalf_degraded",
    "upsidedown_backhalf_degraded",
    "sideways_full_degraded",
    "sideways_fronthalf_degraded",
    "sideways_backhalf_degraded",
    "rightsideup_full_degraded",
    "rightsideup_fronthalf_degraded",
    "rightsideup_backhalf_degraded",
];

fn shipwreck_start(def: &StructureDef, cx: i32, cz: i32) -> Option<(BBox, Placed)> {
    let mut rng = JRandom::large_feature_seed(world_seed(), cx, cz);
    let rot = Rotation::random(&mut rng);
    let list: &[&str] = if def.beached { &SHIP_BEACHED } else { &SHIP_OCEAN };
    let key = list[rng.next_int_bound(list.len() as i32) as usize];
    let name = format!("shipwreck/{key}");
    let t = template::load(&name)?;
    let (x0, z0) = (cx * 16, cz * 16);
    let ground = TerrainGround;
    let (mut lowest, mut sum, mut count) = (i32::MAX, 0, 0);
    for dz in 0..t.size[2] {
        for dx in 0..t.size[0] {
            let h = ground.free_height(x0 + dx, z0 + dz) - if def.beached { 0 } else { 0 };
            lowest = lowest.min(h);
            sum += h;
            count += 1;
        }
    }
    let y = if def.beached {
        lowest - t.size[1] / 2 - rng.next_int_bound(3)
    } else {
        sum / count.max(1)
    };
    let mut out = Placed::default();
    let mut bbox = None;
    single_template(&name, [x0, y, z0], rot, [4, 0, 15], true, &mut out, &mut bbox);
    Some((bbox?, out))
}

fn generate(set: &'static SetDef, def: &'static StructureDef, cx: i32, cz: i32) -> Option<Start> {
    let (name, set_name) = (def.name.as_str(), set.name.as_str());
    let (bbox, body) = match def.kind.as_str() {
        "jigsaw" => {
            let (b, p) = jigsaw_start(def, cx, cz)?;
            (b, Body::Blocks(p))
        }
        "ruined_portal" => {
            let (b, p, _) = portal::start(&env::OverworldEnv, def, world_seed(), cx, cz)?;
            (b, Body::Blocks(p))
        }
        "mineshaft" => {
            if !biome_ok(def, cx * 16 + 8, cz * 16 + 8) {
                return None;
            }
            let m = mineshaft::Mineshaft::generate(
                world_seed(),
                cx,
                cz,
                def.mineshaft_mesa,
                terrain::SEA_LEVEL,
                terrain::MIN_Y,
                &ocean_floor,
            );
            (m.bbox, Body::Mineshaft(m))
        }
        "igloo" => {
            if !biome_ok(def, cx * 16 + 8, cz * 16 + 8) {
                return None;
            }
            let (b, p) = igloo_start(cx, cz)?;
            (b, Body::Blocks(p))
        }
        "shipwreck" => {
            if !biome_ok(def, cx * 16 + 8, cz * 16 + 8) {
                return None;
            }
            let (b, p) = shipwreck_start(def, cx, cz)?;
            (b, Body::Blocks(p))
        }
        "desert_pyramid" | "jungle_temple" | "swamp_hut" => {
            if !biome_ok(def, cx * 16 + 8, cz * 16 + 8) {
                return None;
            }
            let (b, p) = extra::scattered(def.kind.as_str(), cx, cz)?;
            (b, Body::Blocks(p))
        }
        _ => return None,
    };
    Some(Start { set: set_name, structure: name, chunk: (cx, cz), bbox, body })
}

/// Picks and generates the structure of `set` that starts in chunk `(cx, cz)`.
fn start_for(set: &'static SetDef, cx: i32, cz: i32) -> Option<Arc<Start>> {
    static CACHE: super::memo::SeededMemo<(usize, i32, i32), Option<Arc<Start>>> = super::memo::SeededMemo::new(4096);
    let key = (set as *const SetDef as usize, cx, cz);
    CACHE.get_or_init(key, || start_for_uncached(set, cx, cz))
}

fn start_for_uncached(set: &'static SetDef, cx: i32, cz: i32) -> Option<Arc<Start>> {
    let d = data::data();
    let mut candidates: Vec<(&'static StructureDef, i32)> =
        set.structures.iter().filter_map(|(n, w)| d.structures.get(n).map(|def| (def, *w))).collect();
    let mut result = None;
    if candidates.len() == 1 {
        result = generate(set, candidates[0].0, cx, cz);
    } else {
        let mut rng = JRandom::large_feature_seed(world_seed(), cx, cz);
        let mut total: i32 = candidates.iter().map(|c| c.1).sum();
        while !candidates.is_empty() && total > 0 {
            let mut roll = rng.next_int_bound(total);
            let mut chosen = None;
            for (i, c) in candidates.iter().enumerate() {
                roll -= c.1;
                if roll < 0 {
                    chosen = Some(i);
                    break;
                }
            }
            let Some(i) = chosen else { break };
            if let Some(start) = generate(set, candidates[i].0, cx, cz) {
                result = Some(start);
                break;
            }
            total -= candidates[i].1;
            candidates.remove(i);
        }
    }
    result.map(Arc::new)
}

/// Every structure start whose start chunk lies within `radius` chunks of `(cx, cz)`.
pub fn starts_near(cx: i32, cz: i32, radius: i32) -> Arc<Vec<Arc<Start>>> {
    type Window = Arc<Vec<Arc<Start>>>;
    static CACHE: super::memo::SeededMemo<(i32, i32, i32), Window> = super::memo::SeededMemo::new(1024);
    CACHE.get_or_init((cx, cz, radius), || starts_near_uncached(cx, cz, radius))
}

fn starts_near_uncached(cx: i32, cz: i32, radius: i32) -> Arc<Vec<Arc<Start>>> {
    let mut out = Vec::new();
    for set in &data::data().sets {
        // Bastions are placed by the Nether generator (`dimstarts`).
        if set.name == "nether_complexes" {
            continue;
        }
        collect_set_starts(set, cx, cz, radius, &mut out);
    }
    out.extend(extra::starts_near(cx, cz, radius));
    Arc::new(out)
}

// The village activation radius extends past the terrain generation window.
// Avoid generating every unrelated structure in those extra chunks on a tick.
pub(crate) fn village_starts_near(cx: i32, cz: i32, radius: i32) -> Vec<Arc<Start>> {
    let mut out = Vec::new();
    if let Some(set) = data::set("villages") {
        collect_set_starts(set, cx, cz, radius, &mut out);
    }
    out
}

fn collect_set_starts(set: &'static SetDef, cx: i32, cz: i32, radius: i32, out: &mut Vec<Arc<Start>>) {
    let seed = world_seed();
    let p = &set.placement;
    for gz in cell_of(cz - radius, p.spacing)..=cell_of(cz + radius, p.spacing) {
        for gx in cell_of(cx - radius, p.spacing)..=cell_of(cx + radius, p.spacing) {
            let (px, pz) = potential_chunk(seed, p, gx, gz);
            if (px - cx).abs() > radius || (pz - cz).abs() > radius || !is_start_chunk(seed, p, px, pz) {
                continue;
            }
            if let Some(start) = start_for(set, px, pz) {
                out.push(start);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reference implementation of vanilla's `getPotentialStructureChunk` written independently
    /// with explicit java.util.Random arithmetic.
    fn java_random_next_int(state: &mut u64, bound: i32) -> i32 {
        let mut next = |bits: u32| -> i32 {
            *state = (state.wrapping_mul(0x5DEECE66D).wrapping_add(0xB)) & ((1 << 48) - 1);
            (*state >> (48 - bits)) as i32
        };
        if bound & (bound - 1) == 0 {
            return ((i64::from(bound) * i64::from(next(31))) >> 31) as i32;
        }
        loop {
            let bits = next(31);
            let val = bits % bound;
            if bits - val + (bound - 1) >= 0 {
                return val;
            }
        }
    }

    #[test]
    fn random_spread_matches_vanilla_math() {
        let village = &data::set("villages").unwrap().placement;
        assert_eq!((village.spacing, village.separation, village.salt), (34, 8, 10_387_312));
        let seed: i64 = 1234567;
        for (gx, gz) in [(0, 0), (-1, 2), (5, -7)] {
            let s = i64::from(gx)
                .wrapping_mul(341_873_128_712)
                .wrapping_add(i64::from(gz).wrapping_mul(132_897_987_541))
                .wrapping_add(seed)
                .wrapping_add(10_387_312);
            let mut st = (s as u64 ^ 0x5DEECE66D) & ((1 << 48) - 1);
            let dx = java_random_next_int(&mut st, 26);
            let dz = java_random_next_int(&mut st, 26);
            assert_eq!(potential_chunk(seed, village, gx, gz), (gx * 34 + dx, gz * 34 + dz));
        }
        // Triangular spread stays within spacing - separation.
        let monument = RandomSpread { spacing: 32, separation: 5, salt: 10_387_313, spread: Spread::Triangular, frequency: 1.0, method: FreqMethod::Default, exclusion: None };
        for g in -5..5 {
            let (x, z) = potential_chunk(seed, &monument, g, -g);
            assert!((0..27).contains(&(x - g * 32)) && (0..27).contains(&(z + g * 32)));
        }
    }

    #[test]
    fn mineshaft_frequency_is_about_four_per_thousand() {
        let set = &data::set("mineshafts").unwrap().placement;
        let n = (0..250).flat_map(|x| (0..100).map(move |z| (x, z))).filter(|&(x, z)| is_start_chunk(99, set, x, z)).count();
        assert!((40..160).contains(&n), "{n} mineshaft starts in 25000 chunks");
    }

    #[test]
    fn single_chunk_window_is_stable() {
        let a = starts_near(3, 3, 2);
        let b = starts_near(3, 3, 2);
        assert_eq!(a.len(), b.len());
    }
}

#[cfg(test)]
mod survey {
    use super::*;

    #[test]
    #[ignore]
    fn survey_structures() {
        let t = std::time::Instant::now();
        let mut counts: HashMap<&str, (usize, usize)> = HashMap::new();
        for cz in (-120..120).step_by(8) {
            for cx in (-120..120).step_by(8) {
                for s in starts_near(cx, cz, 4).iter() {
                    if (s.chunk.0 - cx).abs() <= 4 && (s.chunk.1 - cz).abs() <= 4 {
                        let n = match &s.body {
                            Body::Blocks(p) => p.puts.len(),
                            Body::Mineshaft(m) => m.pieces.len(),
                        };
                        let e = counts.entry(s.structure).or_default();
                        e.0 += 1;
                        e.1 += n;
                    }
                }
            }
        }
        println!("{:?} in {:?}", counts, t.elapsed());
    }
}
