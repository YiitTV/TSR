//! Overworld structures: villages, desert temples and underground dungeons.
//!
//! Every structure is a pure function of the world seed and its region (or
//! chunk). A structure is generated once into a sparse list of block
//! placements bucketed by chunk (`Structure::chunks`) and cached; each chunk
//! simply clips the placements that fall into it, so chunk borders are
//! consistent by construction (same approach as the nether fortress). The
//! terrain it adapts to is read through `terrain::column`, which is also a pure
//! function of the position, never from the chunk being generated.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock},
};

use crate::{
    blk, blocks,
    loot::LootKind,
    mobs::MobKind,
    terrain::{self, MIN_Y, WORLD_HEIGHT},
    wgblocks,
    worldgen::{
        memo::SeededMemo,
        structure::{self, Body, Start, place as structure_place},
    },
};

pub fn structure_seed() -> u64 {
    crate::worldgen::seed() as u64 ^ 0x5354_5255_4354_0001
}

pub fn mix(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// Small deterministic generator for structure layouts.
#[derive(Clone)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64, a: i32, b: i32) -> Self {
        let mut h = mix(seed.wrapping_add(0x9e37_79b9_7f4a_7c15));
        h = mix(h ^ u64::from(a as u32));
        h = mix(h ^ (u64::from(b as u32) << 17) ^ 0x517c_c1b7);
        Self(h)
    }

    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        mix(self.0)
    }

    pub fn below(&mut self, bound: u64) -> u64 {
        self.next() % bound
    }

    pub fn range(&mut self, min: i32, max: i32) -> i32 {
        min + self.below((max - min + 1) as u64) as i32
    }

    pub fn chance(&mut self, p: f64) -> bool {
        (self.next() >> 11) as f64 / (1_u64 << 53) as f64 <= p
    }

    pub fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len() as u64) as usize]
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StructureKind {
    Village,
    DesertTemple,
    Dungeon,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ChestSpot {
    pub pos: [i32; 3],
    pub loot: LootKind,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpawnerSpot {
    pub pos: [i32; 3],
    pub mob: MobKind,
}

#[derive(Clone, Copy, Debug)]
struct Put {
    lx: u8,
    lz: u8,
    y: i16,
    state: u16,
}

/// Collects block placements and block-entity-like markers for one structure.
#[derive(Default)]
pub struct Builder {
    puts: Vec<(i32, i32, i32, u32)>,
    pub chests: Vec<ChestSpot>,
    pub spawners: Vec<SpawnerSpot>,
    pub villagers: Vec<[f64; 3]>,
    /// Mobs generated with the structure (`witch`, `vindicator`, ...).
    pub mobs: Vec<(&'static str, [f64; 3])>,
    /// Terrain adaptation boxes (`bury`, `encapsulate`, `beard_box`), applied before the blocks.
    pub adapt: Vec<(structure::template::BBox, structure::data::Adapt)>,
    /// Blocks that only replace existing non-air terrain (sculk patches).
    soft: Vec<(i32, i32, i32, u32)>,
}

impl Builder {
    pub fn set(&mut self, x: i32, y: i32, z: i32, state: u32) {
        self.puts.push((x, y, z, state));
    }

    /// Fills the inclusive box between the two corners.
    #[allow(clippy::too_many_arguments)]
    pub fn fill(&mut self, x1: i32, y1: i32, z1: i32, x2: i32, y2: i32, z2: i32, state: u32) {
        for y in y1.min(y2)..=y1.max(y2) {
            for z in z1.min(z2)..=z1.max(z2) {
                for x in x1.min(x2)..=x1.max(x2) {
                    self.puts.push((x, y, z, state));
                }
            }
        }
    }

    pub fn chest(&mut self, pos: [i32; 3], facing: &str, loot: LootKind) {
        self.set(pos[0], pos[1], pos[2], wgblocks::props("chest", &[("facing", facing)]));
        self.chests.push(ChestSpot { pos, loot });
    }

    pub fn spawner(&mut self, pos: [i32; 3], mob: MobKind) {
        self.set(pos[0], pos[1], pos[2], blk!("spawner"));
        self.spawners.push(SpawnerSpot { pos, mob });
    }

    pub fn finish(self, kind: StructureKind) -> Structure {
        let mut min = [i32::MAX; 3];
        let mut max = [i32::MIN; 3];
        let mut chunks: HashMap<(i32, i32), Vec<Put>> = HashMap::new();
        for &(x, y, z, state) in &self.puts {
            if !(MIN_Y..MIN_Y + WORLD_HEIGHT as i32).contains(&y) {
                continue;
            }
            for (axis, value) in [x, y, z].into_iter().enumerate() {
                min[axis] = min[axis].min(value);
                max[axis] = max[axis].max(value);
            }
            chunks.entry((x.div_euclid(16), z.div_euclid(16))).or_default().push(Put {
                lx: x.rem_euclid(16) as u8,
                lz: z.rem_euclid(16) as u8,
                y: y as i16,
                state: state as u16,
            });
        }
        let mut soft: HashMap<(i32, i32), Vec<Put>> = HashMap::new();
        for &(x, y, z, state) in &self.soft {
            if (MIN_Y..MIN_Y + WORLD_HEIGHT as i32).contains(&y) {
                soft.entry((x.div_euclid(16), z.div_euclid(16))).or_default().push(Put {
                    lx: x.rem_euclid(16) as u8,
                    lz: z.rem_euclid(16) as u8,
                    y: y as i16,
                    state: state as u16,
                });
            }
        }
        Structure {
            kind,
            min,
            max,
            chunks,
            soft,
            adapt: self.adapt,
            chests: self.chests,
            spawners: self.spawners,
            villagers: self.villagers,
            mobs: self.mobs,
        }
    }
}

/// A generated structure, clipped per chunk when applied.
pub struct Structure {
    pub kind: StructureKind,
    pub min: [i32; 3],
    pub max: [i32; 3],
    chunks: HashMap<(i32, i32), Vec<Put>>,
    soft: HashMap<(i32, i32), Vec<Put>>,
    adapt: Vec<(structure::template::BBox, structure::data::Adapt)>,
    pub chests: Vec<ChestSpot>,
    pub spawners: Vec<SpawnerSpot>,
    /// Feet positions where villagers live.
    pub villagers: Vec<[f64; 3]>,
    /// Mobs that live in the structure (spawned once per structure by the entity manager).
    pub mobs: Vec<(&'static str, [f64; 3])>,
}

impl Structure {
    /// Writes the placements of chunk `(chunk_x, chunk_z)` into its block data
    /// (`index = ((y - MIN_Y) << 8) | (z << 4) | x`).
    pub fn apply(&self, data: &mut [u16], chunk_x: i32, chunk_z: i32) {
        if !self.adapt.is_empty() {
            structure::adapt::apply(
                &self.adapt,
                chunk_x,
                chunk_z,
                MIN_Y,
                MIN_Y + WORLD_HEIGHT as i32,
                data,
                &|lx, y, lz| (((y - MIN_Y) as usize) << 8) | (lz << 4) | lx,
                &|x, z| terrain::column(x, z).height,
                &|y| if y < 0 { blocks::DEEPSLATE as u16 } else { blocks::STONE as u16 },
            );
        }
        if let Some(puts) = self.soft.get(&(chunk_x, chunk_z)) {
            for put in puts {
                let at = (((i32::from(put.y) - MIN_Y) as usize) << 8) | (usize::from(put.lz) << 4) | usize::from(put.lx);
                if data[at] != blocks::AIR as u16 {
                    data[at] = put.state;
                }
            }
        }
        if let Some(puts) = self.chunks.get(&(chunk_x, chunk_z)) {
            for put in puts {
                let at = (((i32::from(put.y) - MIN_Y) as usize) << 8) | (usize::from(put.lz) << 4) | usize::from(put.lx);
                data[at] = put.state;
            }
        }
    }

    pub fn touches_chunk(&self, chunk_x: i32, chunk_z: i32) -> bool {
        self.chunks.contains_key(&(chunk_x, chunk_z)) || self.soft.contains_key(&(chunk_x, chunk_z)) || !self.adapt.is_empty()
    }

    pub fn placement_count(&self) -> usize {
        self.chunks.values().map(Vec::len).sum()
    }

    pub fn center(&self) -> [i32; 3] {
        [
            (self.min[0] + self.max[0]) / 2,
            (self.min[1] + self.max[1]) / 2,
            (self.min[2] + self.max[2]) / 2,
        ]
    }

    pub fn contains_xz(&self, x: i32, z: i32) -> bool {
        x >= self.min[0] && x <= self.max[0] && z >= self.min[2] && z <= self.max[2]
    }
}

// ---------------------------------------------------------------- caches

type RegionCache = Mutex<HashMap<(i32, i32), Option<Arc<Structure>>>>;

fn cached(
    cache: &'static RegionCache,
    key: (i32, i32),
    capacity: usize,
    build: impl FnOnce() -> Option<Structure>,
) -> Option<Arc<Structure>> {
    if let Some(found) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return found.clone();
    }
    let built = build().map(Arc::new);
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    if guard.len() >= capacity {
        guard.clear();
    }
    guard.insert(key, built.clone());
    built
}

/// Converts a template based start into the block bucket representation (cached per start).
fn converted(start: &Arc<Start>) -> Option<Arc<Structure>> {
    type Key = (i64, &'static str, i32, i32);
    static CACHE: OnceLock<Mutex<HashMap<Key, Option<Arc<Structure>>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let key = (crate::worldgen::seed(), start.structure, start.chunk.0, start.chunk.1);
    if let Some(found) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return found.clone();
    }
    let built = match &start.body {
        Body::Blocks(placed) => {
            let mut b = Builder::default();
            for &(x, y, z, state) in &placed.puts {
                b.set(x, y, z, state);
            }
            for (pos, table) in &placed.chests {
                b.chests.push(ChestSpot { pos: *pos, loot: structure_place::loot_kind(table) });
            }
            b.villagers.extend(placed.villagers.iter().copied());
            b.mobs.extend(placed.mobs.iter().copied());
            b.adapt.extend(placed.adapt.iter().copied());
            for &(x, y, z, state) in &placed.soft {
                b.soft.push((x, y, z, state));
            }
            let kind = if start.structure.starts_with("village") { StructureKind::Village } else { StructureKind::DesertTemple };
            Some(Arc::new(b.finish(kind)))
        }
        Body::Mineshaft(_) => None,
    };
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    if guard.len() >= 256 {
        guard.clear();
    }
    guard.insert(key, built.clone());
    built
}

/// Structures that may put blocks into chunk `(chunk_x, chunk_z)`.
pub fn structures_in_chunk(chunk_x: i32, chunk_z: i32) -> Vec<Arc<Structure>> {
    let mut found = Vec::new();
    for start in structure::starts_near(chunk_x, chunk_z, structure::START_RADIUS).iter() {
        let (x0, z0) = (chunk_x * 16, chunk_z * 16);
        if !start.bbox.intersects_xz(x0, z0, x0 + 15, z0 + 15) {
            continue;
        }
        if let Some(s) = converted(start).filter(|s| s.touches_chunk(chunk_x, chunk_z)) {
            found.push(s);
        }
    }
    found
}

fn mineshafts_in_chunk(chunk_x: i32, chunk_z: i32) -> Vec<Arc<Start>> {
    let (x0, z0) = (chunk_x * 16, chunk_z * 16);
    structure::starts_near(chunk_x, chunk_z, structure::START_RADIUS)
        .iter()
        .filter(|s| matches!(s.body, Body::Mineshaft(_)) && s.bbox.intersects_xz(x0, z0, x0 + 15, z0 + 15))
        .cloned()
        .collect()
}

/// Called by terrain generation after trees and plants; overwrites the terrain
/// with every structure piece that falls inside the chunk.
pub fn apply_to_chunk(data: &mut [u16], chunk_x: i32, chunk_z: i32) {
    for start in mineshafts_in_chunk(chunk_x, chunk_z) {
        if let Body::Mineshaft(m) = &start.body {
            m.apply(data, chunk_x, chunk_z, MIN_Y, WORLD_HEIGHT as i32);
        }
    }
    for structure in structures_in_chunk(chunk_x, chunk_z) {
        structure.apply(data, chunk_x, chunk_z);
    }
}

/// Loot chest placed by a structure at the given position, if any.
pub fn chest_spot_at(x: i32, y: i32, z: i32) -> Option<ChestSpot> {
    let (cx, cz) = (x.div_euclid(16), z.div_euclid(16));
    if let Some(spot) = structures_in_chunk(cx, cz).iter().flat_map(|s| s.chests.iter()).find(|c| c.pos == [x, y, z]) {
        return Some(*spot);
    }
    if let Some(spot) = mineshafts_in_chunk(cx, cz).iter().find_map(|s| match &s.body {
        Body::Mineshaft(m) if m.chests.contains(&[x, y, z]) => Some(ChestSpot { pos: [x, y, z], loot: LootKind::Dungeon }),
        _ => None,
    }) {
        return Some(spot);
    }
    if let Some(spot) = crate::stronghold::chest_spot_at(x, y, z) {
        return Some(spot);
    }
    // Chests of the vanilla `monster_room` feature.
    crate::worldgen::features::overworld::decorator().chests_in_chunk(cx, cz).into_iter().find(|c| c.pos == [x, y, z])
}

/// Mobs generated with structures (witch huts, mansions) within `range` blocks of `(x, z)`:
/// `(structure, start chunk, index, mob name, feet position)`.
pub fn structure_mobs_near(x: i32, z: i32, range: i32) -> Vec<(&'static str, (i32, i32), usize, &'static str, [f64; 3])> {
    let (cx, cz) = (x.div_euclid(16), z.div_euclid(16));
    let mut out = Vec::new();
    for start in structure::starts_near(cx, cz, structure::START_RADIUS).iter() {
        let Body::Blocks(placed) = &start.body else { continue };
        for (i, (name, pos)) in placed.mobs.iter().enumerate() {
            if (pos[0] - f64::from(x)).abs() <= f64::from(range) && (pos[2] - f64::from(z)).abs() <= f64::from(range) {
                out.push((start.structure, start.chunk, i, *name, *pos));
            }
        }
    }
    out
}

/// Villages within `range` blocks (horizontally) of `(x, z)`.
pub fn villages_near(x: i32, z: i32, range: i32) -> Vec<Arc<Structure>> {
    let r = (range / 16 + 1).min(structure::START_RADIUS);
    let (cx, cz) = (x.div_euclid(16), z.div_euclid(16));
    let mut out = Vec::new();
    for start in structure::village_starts_near(cx, cz, structure::START_RADIUS + r).iter() {
        if !start.structure.starts_with("village") {
            continue;
        }
        if let Some(village) = converted(start) {
            if village.min[0] - range <= x && x <= village.max[0] + range && village.min[2] - range <= z && z <= village.max[2] + range {
                out.push(village);
            }
        }
    }
    out
}

/// Stable id of a village (its center chunk), used to remember spawned villagers.
pub fn village_id(structure: &Structure) -> (i32, i32) {
    let c = structure.center();
    (c[0].div_euclid(16), c[2].div_euclid(16))
}

struct SpawnerCandidates {
    monster_rooms: Vec<SpawnerSpot>,
    structures: Vec<SpawnerSpot>,
}

/// Spawners of dungeons, mineshafts and strongholds near a position.
pub fn spawners_near(x: f64, z: f64, range: f64) -> Vec<SpawnerSpot> {
    let (cx, cz) = ((x.floor() as i32).div_euclid(16), (z.floor() as i32).div_euclid(16));
    let chunk_range = (range / 16.0).ceil() as i32;
    static CACHE: SeededMemo<(i32, i32, i32), Arc<SpawnerCandidates>> = SeededMemo::new(256);
    let candidates = CACHE.get_or_init((cx, cz, chunk_range), || {
        Arc::new(spawner_candidates(cx, cz, chunk_range))
    });
    let mut out = candidates.monster_rooms.clone();
    out.extend(candidates.structures.iter().copied().filter(|spot| {
        (f64::from(spot.pos[0]) - x).abs() <= range && (f64::from(spot.pos[2]) - z).abs() <= range
    }));
    out
}

fn spawner_candidates(cx: i32, cz: i32, chunk_range: i32) -> SpawnerCandidates {
    let decorator = crate::worldgen::features::overworld::decorator();
    let mut monster_rooms = Vec::new();
    for dz in -chunk_range..=chunk_range {
        for dx in -chunk_range..=chunk_range {
            // Monster rooms are the vanilla `monster_room` feature.
            monster_rooms.extend(decorator.spawners_in_chunk(cx + dx, cz + dz));
        }
    }
    // Cover every player position in this chunk. The caller filters by exact position.
    let (x, z) = (f64::from(cx * 16 + 8), f64::from(cz * 16 + 8));
    let reach = f64::from(chunk_range) * 16.0 + 8.0;
    let mut structures = crate::stronghold::spawners_near(x, z, reach);
    for start in structure::starts_near(cx, cz, structure::START_RADIUS).iter() {
        if let Body::Mineshaft(m) = &start.body {
            for pos in &m.spawners {
                if (f64::from(pos[0]) - x).abs() <= reach && (f64::from(pos[2]) - z).abs() <= reach {
                    structures.push(SpawnerSpot { pos: *pos, mob: MobKind::Spider });
                }
            }
        }
    }
    SpawnerCandidates { monster_rooms, structures }
}

// ---------------------------------------------------------------- terrain helpers

/// Terrain surface height of a column (top solid block).
pub fn ground(x: i32, z: i32) -> i32 {
    terrain::column(x, z).height
}

pub fn dir_name(dx: i32, dz: i32) -> &'static str {
    match (dx.signum(), dz.signum()) {
        (1, 0) => "east",
        (-1, 0) => "west",
        (0, 1) => "south",
        _ => "north",
    }
}

/// Max minus min ground height over a square of `radius` around a point; `None`
/// if any sample is water or not dry land.
pub fn flatness(x: i32, z: i32, radius: i32) -> Option<i32> {
    let (mut lo, mut hi) = (i32::MAX, i32::MIN);
    for dz in [-radius, 0, radius] {
        for dx in [-radius, 0, radius] {
            let column = terrain::column(x + dx, z + dz);
            if column.height < terrain::SEA_LEVEL + 1 || column.biome.is_ocean() {
                return None;
            }
            lo = lo.min(column.height);
            hi = hi.max(column.height);
        }
    }
    Some(hi - lo)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rng_is_deterministic() {
        let (mut a, mut b) = (Rng::new(1, 2, 3), Rng::new(1, 2, 3));
        for _ in 0..20 {
            assert_eq!(a.next(), b.next());
        }
        assert_ne!(Rng::new(1, 2, 3).next(), Rng::new(1, 2, 4).next());
    }

    #[test]
    fn builder_buckets_placements_by_chunk() {
        let mut b = Builder::default();
        b.set(-1, 70, 0, 5);
        b.set(16, 70, 17, 6);
        b.fill(0, 71, 0, 1, 71, 1, 7);
        let s = b.finish(StructureKind::Dungeon);
        assert!(s.touches_chunk(-1, 0) && s.touches_chunk(1, 1) && s.touches_chunk(0, 0));
        assert_eq!(s.placement_count(), 6);
        let mut data = vec![0_u16; WORLD_HEIGHT * 256];
        s.apply(&mut data, -1, 0);
        assert_eq!(data[((70 - MIN_Y) as usize) << 8 | 15], 5);
    }

    #[test]
    fn legacy_structures_generate_on_real_terrain_and_clip_per_chunk() {
        let want = ["desert_pyramid", "swamp_hut", "jungle_pyramid", "ocean_ruin_cold", "ocean_ruin_warm", "mansion"];
        // Candidate start chunks: the potential chunk of every placement cell around the origin.
        let seed = structure::world_seed();
        let mut candidates: Vec<(i32, i32)> = Vec::new();
        for name in ["desert_pyramids", "swamp_huts", "jungle_temples"] {
            let p = &structure::data::set(name).unwrap().placement;
            for gz in -12..12 {
                for gx in -12..12 {
                    candidates.push(structure::potential_chunk(seed, p, gx, gz));
                }
            }
        }
        for set in &structure::extra::SETS {
            let n = if set.name == "ocean_ruins" { 16 } else { 10 };
            for gz in -n..n {
                for gx in -n..n {
                    candidates.push(structure::extra::potential_chunk(seed, set, gx, gz));
                }
            }
        }
        let mut found: HashMap<&str, usize> = HashMap::new();
        for (cx, cz) in candidates {
            for start in structure::starts_near(cx, cz, 0).iter() {
                if !want.contains(&start.structure) || start.chunk != (cx, cz) {
                    continue;
                }
                let n = found.entry(start.structure).or_default();
                if *n >= 2 {
                    continue;
                }
                *n += 1;
                let Body::Blocks(p) = &start.body else { panic!("blocks body") };
                assert!(p.puts.len() > 10, "{} has {} blocks", start.structure, p.puts.len());
                let s = converted(start).expect("converted");
                // Chunk clipping: every placement lands in exactly one chunk bucket.
                let in_world = p.puts.iter().filter(|q| (MIN_Y..MIN_Y + WORLD_HEIGHT as i32).contains(&q.1)).count();
                assert_eq!(s.placement_count(), in_world, "{}", start.structure);
                // Deterministic: regenerating gives the identical block list.
                let (b, pb) = match start.structure {
                    "desert_pyramid" | "swamp_hut" | "jungle_pyramid" => {
                        let kind = if start.structure == "jungle_pyramid" { "jungle_temple" } else { start.structure };
                        structure::extra::scattered(kind, cx, cz).unwrap()
                    }
                    _ => (start.bbox, structure_place::Placed::default()),
                };
                if !pb.puts.is_empty() {
                    assert_eq!(p.puts, pb.puts);
                    assert_eq!(start.bbox, b);
                }
                if start.structure == "desert_pyramid" {
                    assert_eq!(p.chests.len(), 4);
                    assert!(p.puts.iter().any(|b| b.3 == blk!("tnt")));
                    assert!(p.chests.iter().all(|c| loot_kind_is(&c.1, LootKind::DesertTemple)));
                }
                if start.structure == "swamp_hut" {
                    assert!(p.mobs.iter().any(|m| m.0 == "witch"));
                }
                if start.structure == "mansion" {
                    assert!(p.chests.iter().all(|c| structure_place::loot_kind(&c.1) == LootKind::WoodlandMansion));
                    assert!(start.bbox.max[1] - start.bbox.min[1] >= 28);
                }
                if start.structure.starts_with("ocean_ruin") {
                    assert!(terrain::biome_at(cx * 16 + 8, cz * 16 + 8).is_ocean());
                }
            }
        }
        println!("legacy structures found: {found:?}");
        assert!(found.get("desert_pyramid").copied().unwrap_or(0) > 0, "no desert pyramid: {found:?}");
        assert!(found.get("ocean_ruin_cold").copied().unwrap_or(0) + found.get("ocean_ruin_warm").copied().unwrap_or(0) > 0, "no ocean ruin: {found:?}");
    }

    fn loot_kind_is(table: &str, kind: LootKind) -> bool {
        structure_place::loot_kind(table) == kind
    }

    #[test]
    fn vanilla_structures_generate_and_chunks_clip_consistently() {
        let mut villages = 0;
        let mut mineshafts = 0;
        'outer: for cz in (-60..60).step_by(3) {
            for cx in (-60..60).step_by(3) {
                let starts = structure::starts_near(cx, cz, 2);
                let villages_only = structure::village_starts_near(cx, cz, 2);
                assert_eq!(
                    villages_only.iter().map(|s| s.chunk).collect::<Vec<_>>(),
                    starts.iter().filter(|s| s.structure.starts_with("village"))
                        .map(|s| s.chunk).collect::<Vec<_>>()
                );
                for start in starts.iter() {
                    match &start.body {
                        Body::Blocks(p) if start.structure.starts_with("village") => {
                            villages += 1;
                            assert!(p.puts.len() > 500);
                            let s = converted(start).unwrap();
                            // Every placement lands in exactly the chunk that owns it.
                            let total: usize = s.chunks.values().map(Vec::len).sum();
                            assert_eq!(total, s.placement_count());
                            assert!(s.chunks.keys().all(|&(x, z)| s.touches_chunk(x, z)));
                        }
                        Body::Mineshaft(_) => mineshafts += 1,
                        _ => {}
                    }
                }
                if villages >= 1 && mineshafts >= 1 {
                    break 'outer;
                }
            }
        }
        assert!(villages >= 1, "no village found");
        assert!(mineshafts >= 1, "no mineshaft found");
    }
}
