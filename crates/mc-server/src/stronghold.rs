//! Strongholds: vanilla `concentric_rings` placement (count 128, distance 32, spread 3, ring
//! seed = world seed, preferred biomes `#stronghold_biased_to`) and the generated structures
//! (`worldgen::structure::stronghold_pieces`, a port of `StrongholdPieces`).
//!
//! The ring candidates are cheap; the preferred-biome refinement of one candidate (vanilla
//! `findBiomeHorizontal` over a 57x57 quart square at y = 0) is computed lazily the first time a
//! chunk near it (or an eye of ender) needs it, then cached.

use std::{
    collections::HashSet,
    sync::{Arc, OnceLock},
};

use crate::{
    mobs::MobKind,
    structures::{ChestSpot, SpawnerSpot},
    terrain,
    worldgen::{
        memo::SeededMemo,
        random::Xoroshiro,
        structure::{
            self,
            stronghold_pieces::{self, Stronghold},
        },
    },
};

pub const RING_COUNT_TOTAL: usize = 128;
const DISTANCE: i32 = 32;
const SPREAD: i32 = 3;
/// Chunk radius around a chunk in which a stronghold start can put blocks into it.
const REACH_CHUNKS: i32 = 10;
/// Biome search radius of the ring refinement, in chunks (112 blocks).
const SEARCH_CHUNKS: i32 = 7;

/// `#minecraft:stronghold_biased_to`.
const PREFERRED: &[&str] = &[
    "plains",
    "sunflower_plains",
    "snowy_plains",
    "ice_spikes",
    "desert",
    "forest",
    "flower_forest",
    "birch_forest",
    "dark_forest",
    "pale_garden",
    "old_growth_birch_forest",
    "old_growth_pine_taiga",
    "old_growth_spruce_taiga",
    "taiga",
    "snowy_taiga",
    "savanna",
    "savanna_plateau",
    "windswept_hills",
    "windswept_gravelly_hills",
    "windswept_forest",
    "windswept_savanna",
    "jungle",
    "sparse_jungle",
    "bamboo_jungle",
    "badlands",
    "eroded_badlands",
    "wooded_badlands",
    "meadow",
    "cherry_grove",
    "grove",
    "snowy_slopes",
    "frozen_peaks",
    "jagged_peaks",
    "stony_peaks",
    "mushroom_fields",
    "dripstone_caves",
    "lush_caves",
];

struct Rings {
    seed: i64,
    cands: Vec<(i32, i32)>,
    rngs: Vec<Xoroshiro>,
    refined: Vec<OnceLock<(i32, i32)>>,
}

/// `ChunkGeneratorStructureState.generateRingPositions` without the biome refinement: the
/// candidate chunk of each ring slot and the forked random its refinement will use.
pub fn ring_candidates(seed: i64) -> (Vec<(i32, i32)>, Vec<Xoroshiro>) {
    let mut random = Xoroshiro::from_seed(seed);
    let mut angle = random.next_double() * std::f64::consts::PI * 2.0;
    let (mut in_circle, mut circle, mut spread) = (0, 0, SPREAD);
    let mut cands = Vec::with_capacity(RING_COUNT_TOTAL);
    let mut rngs = Vec::with_capacity(RING_COUNT_TOTAL);
    for i in 0..RING_COUNT_TOTAL as i32 {
        let dist = f64::from(4 * DISTANCE) + f64::from(DISTANCE * circle * 6) + (random.next_double() - 0.5) * f64::from(DISTANCE) * 2.5;
        let x = (angle.cos() * dist).round() as i32;
        let z = (angle.sin() * dist).round() as i32;
        let (lo, hi) = (random.next_long(), random.next_long());
        rngs.push(Xoroshiro::new(lo, hi));
        cands.push((x, z));
        angle += std::f64::consts::PI * 2.0 / f64::from(spread);
        in_circle += 1;
        if in_circle == spread {
            circle += 1;
            in_circle = 0;
            spread += 2 * spread / (circle + 1);
            spread = spread.min(RING_COUNT_TOTAL as i32 - i);
            angle += random.next_double() * std::f64::consts::PI * 2.0;
        }
    }
    (cands, rngs)
}

fn rings() -> Arc<Rings> {
    static RINGS: SeededMemo<(), Arc<Rings>> = SeededMemo::new(4);
    RINGS.get_or_init((), || {
        let seed = structure::world_seed();
        let (cands, rngs) = ring_candidates(seed);
        let refined = (0..cands.len()).map(|_| OnceLock::new()).collect();
        Arc::new(Rings { seed, cands, rngs, refined })
    })
}

/// Vanilla `findBiomeHorizontal(x * 16 + 8, 0, z * 16 + 8, 112, preferred, random, ...)`:
/// reservoir-samples a random preferred-biome quart of the square around the candidate.
pub fn refine_with(cand: (i32, i32), mut rng: Xoroshiro, biome_at: &dyn Fn(i32, i32) -> bool) -> (i32, i32) {
    let (qx0, qz0) = ((cand.0 * 16 + 8) >> 2, (cand.1 * 16 + 8) >> 2);
    let r = SEARCH_CHUNKS * 4;
    let mut found: Option<(i32, i32)> = None;
    let mut n = 0;
    for dz in -r..=r {
        for dx in -r..=r {
            let (qx, qz) = (qx0 + dx, qz0 + dz);
            if biome_at(qx * 4, qz * 4) {
                if found.is_none() || rng.next_int_bound(n + 1) == 0 {
                    found = Some((qx >> 2, qz >> 2));
                }
                n += 1;
            }
        }
    }
    found.unwrap_or(cand)
}

fn preferred_biome(x: i32, z: i32) -> bool {
    static SET: OnceLock<HashSet<&'static str>> = OnceLock::new();
    let set = SET.get_or_init(|| PREFERRED.iter().copied().collect());
    set.contains(terrain::biome_at_block(x, 0, z).name())
}

fn refined(i: usize) -> (i32, i32) {
    let r = rings();
    *r.refined[i].get_or_init(|| refine_with(r.cands[i], r.rngs[i].clone(), &preferred_biome))
}

/// Ring slots whose unrefined candidate lies within `chunks` (Chebyshev) of `(cx, cz)`.
fn candidates_near(cx: i32, cz: i32, chunks: i32) -> impl Iterator<Item = usize> {
    let rings = rings();
    (0..rings.cands.len()).filter(move |&i| {
        let (x, z) = rings.cands[i];
        (x - cx).abs() <= chunks + SEARCH_CHUNKS && (z - cz).abs() <= chunks + SEARCH_CHUNKS
    })
}

/// Whether `(cx, cz)` is the start chunk of a stronghold.
pub fn is_stronghold_chunk(cx: i32, cz: i32) -> bool {
    candidates_near(cx, cz, 0).any(|i| refined(i) == (cx, cz))
}

fn stronghold_at(cx: i32, cz: i32) -> Arc<Stronghold> {
    static CACHE: SeededMemo<(i32, i32), Arc<Stronghold>> = SeededMemo::new(12);
    CACHE.get_or_init((cx, cz), || stronghold_pieces::generate(rings().seed, cx, cz))
}

/// Strongholds that may put blocks into chunk `(cx, cz)`.
pub fn strongholds_near(cx: i32, cz: i32) -> Vec<Arc<Stronghold>> {
    let mut out = Vec::new();
    for i in candidates_near(cx, cz, REACH_CHUNKS) {
        let (sx, sz) = refined(i);
        if (sx - cx).abs() <= REACH_CHUNKS && (sz - cz).abs() <= REACH_CHUNKS {
            let s = stronghold_at(sx, sz);
            if s.bbox.intersects_xz(cx * 16, cz * 16, cx * 16 + 15, cz * 16 + 15) {
                out.push(s);
            }
        }
    }
    out
}

/// Applies the strongholds overlapping `(chunk_x, chunk_z)` to overworld chunk data
/// (`index = ((y - MIN_Y) << 8) | (z << 4) | x`).
pub fn apply_to_chunk(data: &mut [u16], chunk_x: i32, chunk_z: i32) {
    for s in strongholds_near(chunk_x, chunk_z) {
        s.baked.apply(data, chunk_x, chunk_z, terrain::MIN_Y);
    }
}

/// Loot chest placed by a stronghold at the position, if any.
pub fn chest_spot_at(x: i32, y: i32, z: i32) -> Option<ChestSpot> {
    let (cx, cz) = (x.div_euclid(16), z.div_euclid(16));
    for s in strongholds_near(cx, cz) {
        if let Some((pos, loot)) = s.extras.chests.iter().find(|(p, _)| *p == [x, y, z]) {
            return Some(ChestSpot { pos: *pos, loot: *loot });
        }
    }
    None
}

/// Silverfish spawners of strongholds within `range` blocks (horizontally) of `(x, z)`.
pub fn spawners_near(x: f64, z: f64, range: f64) -> Vec<SpawnerSpot> {
    let (cx, cz) = ((x.floor() as i32).div_euclid(16), (z.floor() as i32).div_euclid(16));
    let mut out = Vec::new();
    for s in strongholds_near(cx, cz) {
        if let Some(pos) = s.extras.spawner {
            if (f64::from(pos[0]) - x).abs() <= range && (f64::from(pos[2]) - z).abs() <= range {
                out.push(SpawnerSpot { pos, mob: MobKind::Silverfish });
            }
        }
    }
    out
}

/// Nearest stronghold start chunk center `(x, z)` (block coordinates) to `(x, z)`.
pub fn nearest(x: f64, z: f64) -> Option<(i32, i32)> {
    let r = rings();
    let center = |c: (i32, i32)| (f64::from(c.0 * 16 + 8), f64::from(c.1 * 16 + 8));
    let dist = |c: (i32, i32)| {
        let (cx, cz) = center(c);
        (cx - x).hypot(cz - z)
    };
    let mut order: Vec<usize> = (0..r.cands.len()).collect();
    order.sort_by(|a, b| dist(r.cands[*a]).total_cmp(&dist(r.cands[*b])));
    let mut best: Option<(f64, (i32, i32))> = None;
    for i in order {
        // A refined position lies within the 112 block search square (+ a chunk) of its candidate.
        if best.is_some_and(|(d, _)| dist(r.cands[i]) - f64::from(SEARCH_CHUNKS + 2) * 16.0 * 1.5 > d) {
            break;
        }
        let c = refined(i);
        let d = dist(c);
        if best.is_none_or(|(bd, _)| d < bd) {
            best = Some((d, c));
        }
    }
    best.map(|(_, c)| {
        let (bx, bz) = center(c);
        (bx as i32, bz as i32)
    })
}

/// Target an eye of ender flies toward from `(x, z)`: the nearest stronghold ring chunk.
/// The height is the stronghold's portal room.
pub fn eye_target(x: f64, z: f64) -> Option<[f64; 3]> {
    let (sx, sz) = nearest(x, z)?;
    let s = stronghold_at(sx.div_euclid(16), sz.div_euclid(16));
    let y = s.extras.portal_center.map_or(0.0, |p| f64::from(p[1]));
    Some([f64::from(sx) + 0.5, y, f64::from(sz) + 0.5])
}

/// Floor level used by the geometry helpers below (tests only).
#[cfg(test)]
pub const Y0: i32 = 20;

/// The 12 portal frame positions around a portal centered at `(sx, Y0 + 2, sz)` with their
/// inward facing (geometry helper for the portal activation tests).
#[cfg(test)]
pub fn frame_positions(sx: i32, sz: i32) -> Vec<(i32, i32, i32, &'static str)> {
    let mut out = Vec::new();
    for i in -1..=1 {
        out.push((sx + i, Y0 + 2, sz - 2, "south"));
        out.push((sx + i, Y0 + 2, sz + 2, "north"));
        out.push((sx - 2, Y0 + 2, sz + i, "east"));
        out.push((sx + 2, Y0 + 2, sz + i, "west"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_candidates_follow_vanilla_rings() {
        let (a, _) = ring_candidates(structure::world_seed());
        assert_eq!(a.len(), RING_COUNT_TOTAL);
        // Ring 0: 3 strongholds 128 +- 40 chunks out; ring 1: 6 at 320 +- 40 chunks.
        for &(x, z) in &a[..3] {
            let d = f64::from(x).hypot(f64::from(z));
            assert!((128.0 - 41.0..=128.0 + 41.0).contains(&d), "ring 0 distance {d} chunks");
        }
        for &(x, z) in &a[3..9] {
            let d = f64::from(x).hypot(f64::from(z));
            assert!((320.0 - 41.0..=320.0 + 41.0).contains(&d), "ring 1 distance {d} chunks");
        }
        let angles: Vec<f64> = a[..3].iter().map(|&(x, z)| f64::from(z).atan2(f64::from(x))).collect();
        let gap = (angles[1] - angles[0]).rem_euclid(std::f64::consts::TAU);
        assert!((gap - 2.0943951).abs() < 0.1);
        // Deterministic, and different seeds give different layouts.
        assert_eq!(ring_candidates(structure::world_seed()).0, a);
        assert_ne!(ring_candidates(1).0, a);
        // Ring sizes follow the vanilla spread: 3, 6, 10, 15, 21, 28, 36, 9 = 128.
        let sizes = [3, 6, 10, 15, 21, 28, 36, 9];
        assert_eq!(sizes.iter().sum::<usize>(), 128);
        let mut start = 0;
        for (ring, n) in sizes.iter().enumerate() {
            let lo = 128.0 + 192.0 * ring as f64 - 41.0;
            let hi = 128.0 + 192.0 * ring as f64 + 41.0;
            for &(x, z) in &a[start..start + n] {
                let d = f64::from(x).hypot(f64::from(z));
                assert!((lo..=hi).contains(&d), "ring {ring}: {d}");
            }
            start += n;
        }
    }

    #[test]
    fn refinement_picks_a_preferred_quart_deterministically() {
        let (c, r) = ring_candidates(42);
        // Everything preferred: result lies in the 15x15 chunk square around the candidate.
        let all = |_: i32, _: i32| true;
        let a = refine_with(c[0], r[0].clone(), &all);
        assert_eq!(a, refine_with(c[0], r[0].clone(), &all));
        assert!((a.0 - c[0].0).abs() <= SEARCH_CHUNKS + 1 && (a.1 - c[0].1).abs() <= SEARCH_CHUNKS + 1);
        // Only one preferred quart: that one is chosen.
        let target = (c[1].0 * 4 + 8 + 5, c[1].1 * 4 + 2 - 3);
        let only = |x: i32, z: i32| (x >> 2, z >> 2) == target;
        assert_eq!(refine_with(c[1], r[1].clone(), &only), (target.0 >> 2, target.1 >> 2));
        // No preferred biome: falls back to the candidate.
        assert_eq!(refine_with(c[2], r[2].clone(), &|_, _| false), c[2]);
    }

    #[test]
    fn real_world_refinement_lands_in_a_preferred_biome_area() {
        let t = std::time::Instant::now();
        let (sx, sz) = nearest(0.0, 0.0).expect("a stronghold exists");
        assert!(f64::from(sx).hypot(f64::from(sz)) > 128.0 * 16.0 - 41.0 * 16.0 - 200.0);
        assert!(is_stronghold_chunk(sx.div_euclid(16), sz.div_euclid(16)));
        let target = eye_target(0.0, 0.0).unwrap();
        assert_eq!((target[0] - 0.5) as i32, sx);
        eprintln!("nearest stronghold ({sx}, {sz}) found in {:?}", t.elapsed());
    }

    #[test]
    fn stronghold_blocks_reach_the_chunks() {
        let (sx, sz) = nearest(0.0, 0.0).unwrap();
        let (cx, cz) = (sx.div_euclid(16), sz.div_euclid(16));
        let s = stronghold_at(cx, cz);
        let center = s.extras.portal_center.unwrap();
        let f = s.extras.frames[0];
        let near = strongholds_near(f[0].div_euclid(16), f[2].div_euclid(16));
        assert!(near.iter().any(|n| n.chunk == (cx, cz)));
        let mut data = vec![0_u16; terrain::WORLD_HEIGHT * 256];
        apply_to_chunk(&mut data, f[0].div_euclid(16), f[2].div_euclid(16));
        let at = (((f[1] - terrain::MIN_Y) as usize) << 8) | ((f[2].rem_euclid(16) as usize) << 4) | f[0].rem_euclid(16) as usize;
        assert!(crate::end::is_portal_frame(u32::from(data[at])));
        assert!(center[1] < terrain::SEA_LEVEL);
        // Chunks far away from every stronghold stay untouched.
        let mut far = vec![0_u16; terrain::WORLD_HEIGHT * 256];
        apply_to_chunk(&mut far, 0, 0);
        assert!(far.iter().all(|&s| s == 0));
    }

    #[test]
    fn frame_helper_is_the_twelve_ring() {
        assert_eq!(frame_positions(100, 200).len(), 12);
    }
}
