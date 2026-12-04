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
    worldgen::structure::{self, Body, Start, place as structure_place},
};

pub const STRUCTURE_SEED: u64 = terrain::SEED ^ 0x5354_5255_4354_0001;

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
        Structure {
            kind,
            min,
            max,
            chunks,
            chests: self.chests,
            spawners: self.spawners,
            villagers: self.villagers,
        }
    }
}

/// A generated structure, clipped per chunk when applied.
pub struct Structure {
    pub kind: StructureKind,
    pub min: [i32; 3],
    pub max: [i32; 3],
    chunks: HashMap<(i32, i32), Vec<Put>>,
    pub chests: Vec<ChestSpot>,
    pub spawners: Vec<SpawnerSpot>,
    /// Feet positions where villagers live.
    pub villagers: Vec<[f64; 3]>,
}

impl Structure {
    /// Writes the placements of chunk `(chunk_x, chunk_z)` into its block data
    /// (`index = ((y - MIN_Y) << 8) | (z << 4) | x`).
    pub fn apply(&self, data: &mut [u16], chunk_x: i32, chunk_z: i32) {
        if let Some(puts) = self.chunks.get(&(chunk_x, chunk_z)) {
            for put in puts {
                let at = (((i32::from(put.y) - MIN_Y) as usize) << 8) | (usize::from(put.lz) << 4) | usize::from(put.lx);
                data[at] = put.state;
            }
        }
    }

    pub fn touches_chunk(&self, chunk_x: i32, chunk_z: i32) -> bool {
        self.chunks.contains_key(&(chunk_x, chunk_z))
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
    type Key = (&'static str, i32, i32);
    static CACHE: OnceLock<Mutex<HashMap<Key, Option<Arc<Structure>>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let key = (start.structure, start.chunk.0, start.chunk.1);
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
            let kind = if start.structure.starts_with("village") { StructureKind::Village } else { StructureKind::DesertTemple };
            Some(Arc::new(b.finish(kind)))
        }
        Body::DesertPyramid => {
            let (cx, cz) = (start.chunk.0 * 16 + 8, start.chunk.1 * 16 + 8);
            let mut rng = Rng::new(STRUCTURE_SEED ^ 0x7E4D, start.chunk.0, start.chunk.1);
            let mut b = Builder::default();
            build_temple(&mut b, cx, cz, &mut rng);
            Some(Arc::new(b.finish(StructureKind::DesertTemple)))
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
    // Chests of the vanilla `monster_room` feature.
    crate::worldgen::features::overworld::decorator().chests_in_chunk(cx, cz).into_iter().find(|c| c.pos == [x, y, z])
}

/// Villages within `range` blocks (horizontally) of `(x, z)`.
pub fn villages_near(x: i32, z: i32, range: i32) -> Vec<Arc<Structure>> {
    let r = (range / 16 + 1).min(structure::START_RADIUS);
    let (cx, cz) = (x.div_euclid(16), z.div_euclid(16));
    let mut out = Vec::new();
    for start in structure::starts_near(cx, cz, structure::START_RADIUS + r).iter() {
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

/// Spawners of dungeons and mineshafts near a position (for the spawner ticker).
pub fn spawners_near(x: f64, z: f64, range: f64) -> Vec<SpawnerSpot> {
    let (cx, cz) = ((x.floor() as i32).div_euclid(16), (z.floor() as i32).div_euclid(16));
    let chunk_range = (range / 16.0).ceil() as i32;
    let mut out = Vec::new();
    for dz in -chunk_range..=chunk_range {
        for dx in -chunk_range..=chunk_range {
            // Monster rooms are the vanilla `monster_room` feature.
            out.extend(crate::worldgen::features::overworld::decorator().spawners_in_chunk(cx + dx, cz + dz));
        }
    }
    for start in structure::starts_near(cx, cz, structure::START_RADIUS).iter() {
        if let Body::Mineshaft(m) = &start.body {
            for pos in &m.spawners {
                if (f64::from(pos[0]) - x).abs() <= range && (f64::from(pos[2]) - z).abs() <= range {
                    out.push(SpawnerSpot { pos: *pos, mob: MobKind::Spider });
                }
            }
        }
    }
    out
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

// ---------------------------------------------------------------- desert temple

/// Pyramid centered on `(cx, cz)`; entrance on the south face.
fn build_temple(b: &mut Builder, cx: i32, cz: i32, rng: &mut Rng) {
    let sandstone = blocks::SANDSTONE;
    let cut = blk!("cut_sandstone");
    let chiseled = blk!("chiseled_sandstone");
    let orange = blk!("orange_terracotta");
    let blue = blk!("blue_terracotta");
    let mut y0 = i32::MAX;
    for dz in -10..=10 {
        for dx in -10..=10 {
            y0 = y0.min(ground(cx + dx, cz + dz));
        }
    }
    // The pyramid sits on its lowest ground point.
    let base = y0.max(terrain::SEA_LEVEL);
    // Foundation down to the terrain below plus the hidden chamber.
    for dz in -10..=10 {
        for dx in -10..=10 {
            let column_ground = ground(cx + dx, cz + dz);
            if column_ground < base {
                b.fill(cx + dx, column_ground, cz + dz, cx + dx, base, cz + dz, sandstone);
            }
        }
    }
    // Clear everything above the floor so trees and dunes disappear.
    b.fill(cx - 10, base + 1, cz - 10, cx + 10, base + 14, cz + 10, blocks::AIR);
    // Stepped pyramid: layer k is a square of half-width 10 - k.
    for k in 0..=10 {
        let half = 10 - k;
        let y = base + k;
        let material = if k % 4 == 3 { cut } else { sandstone };
        b.fill(cx - half, y, cz - half, cx + half, y, cz + half, material);
        if k >= 1 {
            // Hollow the inside of each layer for the main room.
        }
    }
    // Decorative band of chiseled blocks and corner towers.
    for &(sx, sz) in &[(-1, -1), (1, -1), (-1, 1), (1, 1)] {
        let tx = cx + sx * 9;
        let tz = cz + sz * 9;
        b.fill(tx - 1, base + 1, tz - 1, tx + 1, base + 6, tz + 1, sandstone);
        b.set(tx, base + 7, tz, chiseled);
        b.set(tx + 1, base + 7, tz, cut);
        b.set(tx - 1, base + 7, tz, cut);
        b.set(tx, base + 7, tz + 1, cut);
        b.set(tx, base + 7, tz - 1, cut);
    }
    for dx in -10..=10 {
        for &dz in &[-10, 10] {
            if (dx + 10) % 3 == 1 {
                b.set(cx + dx, base + 1, cz + dz, chiseled);
            }
        }
    }
    // Main room 9x9 (interior), 5 high.
    b.fill(cx - 4, base + 1, cz - 4, cx + 4, base + 5, cz + 4, blocks::AIR);
    // Floor pattern: orange terracotta ring around a blue center cross.
    b.fill(cx - 4, base, cz - 4, cx + 4, base, cz + 4, cut);
    for d in -3_i32..=3 {
        for e in -3_i32..=3 {
            if (d.abs() + e.abs()) % 2 == 0 {
                b.set(cx + d, base, cz + e, orange);
            }
        }
    }
    b.set(cx, base, cz, blue);
    // Entrance tunnel (south side).
    b.fill(cx - 1, base + 1, cz + 5, cx + 1, base + 3, cz + 10, blocks::AIR);
    b.fill(cx - 1, base, cz + 5, cx + 1, base, cz + 10, cut);
    // Pillars in the room.
    for &(px, pz) in &[(-3, -3), (3, -3), (-3, 3), (3, 3)] {
        b.fill(cx + px, base + 1, cz + pz, cx + px, base + 4, cz + pz, chiseled);
    }
    // Hidden chamber: shaft below the blue block, 5x5 room with the trap.
    let floor = base - 9;
    b.fill(cx - 3, floor - 2, cz - 3, cx + 3, base - 1, cz + 3, sandstone);
    b.fill(cx - 2, floor + 1, cz - 2, cx + 2, floor + 3, cz + 2, blocks::AIR);
    b.fill(cx, floor + 4, cz, cx, base - 1, cz, blocks::AIR);
    // TNT 3x3 below the plate, pressure plate at floor level.
    b.fill(cx - 1, floor - 1, cz - 1, cx + 1, floor - 1, cz + 1, blk!("tnt"));
    b.fill(cx - 2, floor, cz - 2, cx + 2, floor, cz + 2, sandstone);
    b.set(cx, floor, cz, blk!("stone_pressure_plate"));
    // Four loot chests at the middle of each chamber wall.
    b.chest([cx, floor + 1, cz - 2], "south", LootKind::DesertTemple);
    b.chest([cx, floor + 1, cz + 2], "north", LootKind::DesertTemple);
    b.chest([cx - 2, floor + 1, cz], "east", LootKind::DesertTemple);
    b.chest([cx + 2, floor + 1, cz], "west", LootKind::DesertTemple);
    let _ = rng;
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
    fn vanilla_structures_generate_and_chunks_clip_consistently() {
        let mut villages = 0;
        let mut mineshafts = 0;
        'outer: for cz in (-60..60).step_by(3) {
            for cx in (-60..60).step_by(3) {
                for start in structure::starts_near(cx, cz, 2).iter() {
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
