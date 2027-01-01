//! Vanilla End generator (`minecraft:the_end`): `noise_settings/end.json` terrain
//! (`end_islands` density function, main island plus outer islands), the `TheEndBiomeSource`
//! biomes, the ten vanilla obsidian spikes (`EndSpike.getSpikesForLevel`), the inactive exit
//! portal podium on top of the main island, the 5x5 obsidian arrival platform at `(100, 48, 0)`
//! and the End decoration features (`end_island_decorated`, `chorus_plant`).
//!
//! Chunks have 16 sections (`y = 0..256`, noise terrain `0..128`) and NO sky light; the
//! dimension has a fixed time (handled by the client's built-in `minecraft:the_end` type).

use std::sync::{Arc, OnceLock};

use mc_protocol::chunk::{ChunkSection, NETHER_SECTIONS, SECTION_VOLUME};

use crate::{blocks, worldgen::random::LegacyRandom};

pub const MIN_Y: i32 = 0;
pub const MAX_Y: i32 = 256;
pub const SEA_LEVEL: i32 = 63;
pub const WORLD_HEIGHT: usize = NETHER_SECTIONS * 16;

/// Pillar ring radius around the origin.
pub const PILLAR_RING_RADIUS: f64 = 42.0;
/// Obsidian arrival platform center (`x, y, z`); the player stands at `y + 1`.
pub const PLATFORM_CENTER: (i32, i32, i32) = (100, 48, 0);
/// Where a player arriving through an end portal is placed.
pub const ARRIVAL_POS: [f64; 3] = [100.5, 49.0, 0.5];
pub const END_STONE: u32 = 9276;
pub const END_PORTAL: u32 = 9267;
pub const END_PORTAL_FRAME_MIN: u32 = 9268;
pub const DRAGON_EGG: u32 = 9277;

// ---------------------------------------------------------------- states

struct States {
    iron_bars: blocks::BlockDef,
    wall_torch: blocks::BlockDef,
    frame: blocks::BlockDef,
}

fn states() -> &'static States {
    static STATES: OnceLock<States> = OnceLock::new();
    STATES.get_or_init(|| States {
        iron_bars: *blocks::by_name("iron_bars").expect("iron_bars exists"),
        wall_torch: *blocks::by_name("wall_torch").expect("wall_torch exists"),
        frame: *blocks::by_name("end_portal_frame").expect("end_portal_frame exists"),
    })
}

/// `end_portal_frame` state for `facing` (`north|south|west|east`) and `eye`.
pub fn portal_frame_state(facing: &str, eye: bool) -> u32 {
    states()
        .frame
        .state_with(&[("facing", facing), ("eye", if eye { "true" } else { "false" })])
}

/// Whether `state` is an `end_portal_frame` block state.
pub fn is_portal_frame(state: u32) -> bool {
    (END_PORTAL_FRAME_MIN..END_PORTAL_FRAME_MIN + 8).contains(&state)
}

/// Whether the end portal frame `state` holds an eye of ender.
pub fn frame_has_eye(state: u32) -> bool {
    is_portal_frame(state) && states().frame.prop_value(state, "eye") == Some("true")
}

/// Facing (`north|south|west|east`) of an end portal frame state.
pub fn frame_facing(state: u32) -> Option<&'static str> {
    if is_portal_frame(state) {
        states().frame.prop_value(state, "facing")
    } else {
        None
    }
}

/// The frame state with the eye inserted.
pub fn frame_with_eye(state: u32, eye: bool) -> u32 {
    states().frame.with_prop(state, "eye", if eye { "true" } else { "false" })
}

fn wall_torch_state(facing: &str) -> u32 {
    states().wall_torch.state_with(&[("facing", facing)])
}

fn iron_bars_state(north: bool, east: bool, south: bool, west: bool) -> u32 {
    let b = |v: bool| if v { "true" } else { "false" };
    states().iron_bars.state_with(&[
        ("north", b(north)),
        ("east", b(east)),
        ("south", b(south)),
        ("west", b(west)),
    ])
}

// ---------------------------------------------------------------- pillars

pub const PILLAR_COUNT: usize = 10;

/// One obsidian tower (`EndSpikeFeature.EndSpike`). The end crystal floats at
/// `(x + 0.5, height + 1, z + 0.5)` above the bedrock cap at `(x, height, z)`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Pillar {
    pub index: usize,
    pub x: i32,
    pub z: i32,
    pub radius: i32,
    pub height: i32,
    pub guarded: bool,
}

impl Pillar {
    /// Entity position of the crystal on top of this pillar.
    pub fn crystal_pos(&self) -> [f64; 3] {
        [f64::from(self.x) + 0.5, f64::from(self.height) + 1.0, f64::from(self.z) + 0.5]
    }
}

/// `EndSpikeFeature.getSpikesForLevel`: the seed (`LegacyRandomSource(levelSeed).nextLong() &
/// 65535`) shuffles `0..10` with `java.util.Random` (`Collections.shuffle`); spike `i` sits on
/// the radius 42 circle at `2 * (-pi + pi / 10 * i)`.
pub fn spikes_for_seed(level_seed: i64) -> [Pillar; PILLAR_COUNT] {
    let l = LegacyRandom::new(level_seed).next_long() & 65535;
    let mut list: Vec<i32> = (0..PILLAR_COUNT as i32).collect();
    let mut random = LegacyRandom::new(l);
    for i in (2..=list.len()).rev() {
        let j = random.next_int_bound(i as i32) as usize;
        list.swap(i - 1, j);
    }
    let mut out = [Pillar { index: 0, x: 0, z: 0, radius: 2, height: 76, guarded: false }; PILLAR_COUNT];
    for (i, slot) in out.iter_mut().enumerate() {
        let angle = 2.0 * (-std::f64::consts::PI + (std::f64::consts::PI / 10.0) * i as f64);
        let size = list[i];
        *slot = Pillar {
            index: i,
            x: (PILLAR_RING_RADIUS * angle.cos()).floor() as i32,
            z: (PILLAR_RING_RADIUS * angle.sin()).floor() as i32,
            radius: 2 + size / 3,
            height: 76 + size * 3,
            guarded: size == 1 || size == 2,
        };
    }
    out
}

/// The ten spikes of this world.
pub fn pillars() -> [Pillar; PILLAR_COUNT] {
    use crate::worldgen::memo::SeededMemo;
    static PILLARS: SeededMemo<(), [Pillar; PILLAR_COUNT]> = SeededMemo::new(4);
    PILLARS.get_or_init((), || spikes_for_seed(crate::worldgen::seed()))
}

/// `EndSpikeFeature.placeSpike` as a pure function of the position: obsidian below the cap
/// inside `r^2 + 1`, air above 65 in the square around it (up to `height + 10`), the iron bar
/// cage of guarded spikes (`height ..= height + 3`) and the bedrock cap block.
fn pillar_state_at(p: &Pillar, x: i32, y: i32, z: i32) -> Option<u32> {
    let (dx, dz) = (x - p.x, z - p.z);
    if dx.abs() > p.radius.max(2) || dz.abs() > p.radius.max(2) || y < MIN_Y || y > p.height + 10 {
        return None;
    }
    if p.guarded && dx.abs() <= 2 && dz.abs() <= 2 {
        let m = y - p.height;
        if (0..=3).contains(&m) {
            let (k, l) = (dx, dz);
            if k.abs() == 2 || l.abs() == 2 || m == 3 {
                let bl4 = k == -2 || k == 2 || m == 3;
                let bl5 = l == -2 || l == 2 || m == 3;
                return Some(iron_bars_state(bl4 && l != -2, bl5 && k != 2, bl4 && l != 2, bl5 && k != -2));
            }
        }
    }
    if dx == 0 && dz == 0 && y == p.height {
        return Some(blocks::BEDROCK);
    }
    if dx.abs() > p.radius || dz.abs() > p.radius {
        return None;
    }
    if dx * dx + dz * dz <= p.radius * p.radius + 1 && y < p.height {
        Some(blocks::OBSIDIAN)
    } else if y > 65 {
        Some(blocks::AIR)
    } else {
        None
    }
}

// ---------------------------------------------------------------- exit portal podium

/// Y of the exit portal layer: the topmost generated end stone block at the origin
/// (`getHeightmapPos(MOTION_BLOCKING_NO_LEAVES, (0, 0)).below()` in the dragon fight).
pub fn podium_y() -> i32 {
    use crate::worldgen::memo::SeededMemo;
    static Y: SeededMemo<(), i32> = SeededMemo::new(4);
    Y.get_or_init((), || {
        let base = crate::worldgen::dim::end().base_chunk(0, 0);
        (0..crate::worldgen::dim::NOISE_HEIGHT).rev().find(|&y| base.blocks[(y as usize) << 8] != 0).unwrap_or(62)
    })
}

/// Block of the (inactive) bedrock exit portal fountain at the origin, if any
/// (`EndPodiumFeature`); `active` fills the center disc with `end_portal`.
fn podium_state(origin: i32, x: i32, y: i32, z: i32, active: bool) -> Option<u32> {
    if x.abs() > 4 || z.abs() > 4 || !(origin - 1..=origin + 32).contains(&y) {
        return None;
    }
    // Center pillar with the four wall torches.
    if x == 0 && z == 0 && (origin..origin + 4).contains(&y) {
        return Some(blocks::BEDROCK);
    }
    if y == origin + 2 {
        match (x, z) {
            (1, 0) => return Some(wall_torch_state("east")),
            (-1, 0) => return Some(wall_torch_state("west")),
            (0, 1) => return Some(wall_torch_state("south")),
            (0, -1) => return Some(wall_torch_state("north")),
            _ => {}
        }
    }
    // Horizontal distance (`closerThan` against the origin at the same y).
    let d2 = x * x + z * z;
    let inner = f64::from(d2) < 6.25;
    if !inner && f64::from(d2) >= 12.25 {
        return None;
    }
    if y < origin {
        Some(if inner { blocks::BEDROCK } else { END_STONE })
    } else if y > origin {
        Some(blocks::AIR)
    } else if !inner {
        Some(blocks::BEDROCK)
    } else if active {
        Some(END_PORTAL)
    } else {
        Some(blocks::AIR)
    }
}

/// Positions (`x, y, z`) of the exit portal blocks (the disc around the central pillar).
pub fn exit_portal_positions() -> Vec<(i32, i32, i32)> {
    let origin = podium_y();
    let mut out = Vec::new();
    for z in -3..=3 {
        for x in -3..=3 {
            if (x, z) != (0, 0) && f64::from(x * x + z * z) < 6.25 {
                out.push((x, origin, z));
            }
        }
    }
    out
}

/// Where the dragon egg appears after the dragon dies (on top of the bedrock pillar).
pub fn dragon_egg_pos() -> (i32, i32, i32) {
    (0, podium_y() + 4, 0)
}

// ---------------------------------------------------------------- islands

/// Inclusive `(bottom, top)` rows of generated end stone at `(x, z)` (noise terrain only).
pub fn island_extent(x: i32, z: i32) -> Option<(i32, i32)> {
    let chunk = chunk_blocks(x.div_euclid(16), z.div_euclid(16));
    let (lx, lz) = (x.rem_euclid(16) as usize, z.rem_euclid(16) as usize);
    let mut bottom = None;
    let mut top = None;
    for y in 0..crate::worldgen::dim::NOISE_HEIGHT {
        if u32::from(chunk[index(lx, y, lz)]) == END_STONE {
            bottom.get_or_insert(y);
            top = Some(y);
        }
    }
    Some((bottom?, top?))
}

// ---------------------------------------------------------------- platform

pub fn platform_state(x: i32, y: i32, z: i32) -> Option<u32> {
    let (cx, cy, cz) = PLATFORM_CENTER;
    if (x - cx).abs() > 2 || (z - cz).abs() > 2 {
        return None;
    }
    if y == cy {
        Some(blocks::OBSIDIAN)
    } else if (cy + 1..=cy + 3).contains(&y) {
        Some(blocks::AIR)
    } else {
        None
    }
}

/// Positions and states of the arrival platform (obsidian floor plus cleared air above).
pub fn platform_blocks() -> Vec<(i32, i32, i32, u32)> {
    let (cx, cy, cz) = PLATFORM_CENTER;
    let mut out = Vec::new();
    for dz in -2..=2 {
        for dx in -2..=2 {
            out.push((cx + dx, cy, cz + dz, blocks::OBSIDIAN));
            for dy in 1..=3 {
                out.push((cx + dx, cy + dy, cz + dz, blocks::AIR));
            }
        }
    }
    out
}

// ---------------------------------------------------------------- chunk generation

type ChunkBlocks = Vec<u16>;

fn index(x: usize, y: i32, z: usize) -> usize {
    ((y as usize) << 8) | (z << 4) | x
}

/// Generated (unmodified) End block at a position.
pub fn generated_block(x: i32, y: i32, z: i32) -> u32 {
    block_at(x, y, z)
}

fn generate_blocks(chunk_x: i32, chunk_z: i32) -> ChunkBlocks {
    let mut data = crate::worldgen::dim::end().base_chunk(chunk_x, chunk_z).blocks.clone();
    crate::worldgen::dim_features::apply_end(&mut data, chunk_x, chunk_z);
    let (base_x, base_z) = (chunk_x * 16, chunk_z * 16);
    // Structures are pure functions of the position; only clip their bounding boxes.
    let overlaps = |x0: i32, x1: i32, z0: i32, z1: i32| {
        x1 >= base_x && x0 < base_x + 16 && z1 >= base_z && z0 < base_z + 16
    };
    let mut apply = |data: &mut ChunkBlocks, x0: i32, x1: i32, z0: i32, z1: i32, y0: i32, y1: i32, f: &dyn Fn(i32, i32, i32) -> Option<u32>| {
        if !overlaps(x0, x1, z0, z1) {
            return;
        }
        for z in z0.max(base_z)..=z1.min(base_z + 15) {
            for x in x0.max(base_x)..=x1.min(base_x + 15) {
                for y in y0.max(MIN_Y)..=y1.min(MAX_Y - 1) {
                    if let Some(s) = f(x, y, z) {
                        data[index((x - base_x) as usize, y, (z - base_z) as usize)] = s as u16;
                    }
                }
            }
        }
    };
    for p in pillars() {
        let r = p.radius.max(2);
        apply(&mut data, p.x - r, p.x + r, p.z - r, p.z + r, MIN_Y, p.height + 10, &|x, y, z| pillar_state_at(&p, x, y, z));
    }
    let origin = podium_y();
    apply(&mut data, -4, 4, -4, 4, origin - 1, origin + 32, &|x, y, z| podium_state(origin, x, y, z, false));
    let (cx, cy, cz) = PLATFORM_CENTER;
    apply(&mut data, cx - 2, cx + 2, cz - 2, cz + 2, cy, cy + 3, &platform_state);
    data
}

// ---------------------------------------------------------------- cache & API

const CACHE_CAPACITY: usize = 192;

fn chunk_blocks(chunk_x: i32, chunk_z: i32) -> Arc<ChunkBlocks> {
    static CACHE: crate::worldgen::memo::SeededMemo<(i32, i32), Arc<ChunkBlocks>> = crate::worldgen::memo::SeededMemo::new(CACHE_CAPACITY);
    CACHE.get_or_init((chunk_x, chunk_z), || Arc::new(generate_blocks(chunk_x, chunk_z)))
}

/// Generated (unmodified) End block state at world position `(x, y, z)`.
pub fn block_at(x: i32, y: i32, z: i32) -> u32 {
    if !(MIN_Y..MAX_Y).contains(&y) {
        return blocks::AIR;
    }
    let chunk = chunk_blocks(x.div_euclid(16), z.div_euclid(16));
    u32::from(chunk[index(x.rem_euclid(16) as usize, y, z.rem_euclid(16) as usize)])
}

/// Flat copy of generated End block states, indexed `((y << 8) | (lz << 4) | lx)`.
pub(crate) fn chunk_blocks_copy(chunk_x: i32, chunk_z: i32) -> Vec<u16> {
    (*chunk_blocks(chunk_x, chunk_z)).clone()
}

#[allow(dead_code)]
pub fn generate_sections(chunk_x: i32, chunk_z: i32) -> Vec<ChunkSection> {
    let data = chunk_blocks(chunk_x, chunk_z);
    (0..NETHER_SECTIONS)
        .map(|section| {
            let slice = &data[section * SECTION_VOLUME..(section + 1) * SECTION_VOLUME];
            if slice.iter().all(|&state| state == slice[0]) {
                ChunkSection::single(u32::from(slice[0]))
            } else {
                let mut section_blocks = [0_u32; SECTION_VOLUME];
                for (target, &state) in section_blocks.iter_mut().zip(slice) {
                    *target = u32::from(state);
                }
                ChunkSection::from_blocks(section_blocks)
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_constants_match_registry() {
        assert_eq!(blocks::by_name("end_stone").unwrap().default_state, END_STONE);
        assert_eq!(blocks::by_name("end_portal").unwrap().default_state, END_PORTAL);
        assert_eq!(blocks::by_name("end_portal_frame").unwrap().min_state, END_PORTAL_FRAME_MIN);
        assert_eq!(blocks::by_name("dragon_egg").unwrap().default_state, DRAGON_EGG);
    }

    #[test]
    fn pillars_are_deterministic_with_vanilla_heights() {
        let a = pillars();
        let b = pillars();
        assert_eq!(a, b);
        assert_eq!(a, spikes_for_seed(crate::worldgen::LEGACY_SEED));
        let mut heights: Vec<i32> = a.iter().map(|p| p.height).collect();
        heights.sort_unstable();
        assert_eq!(heights, vec![76, 79, 82, 85, 88, 91, 94, 97, 100, 103]);
        assert_eq!(a.iter().filter(|p| p.guarded).count(), 2);
        for p in a {
            assert!((2..=5).contains(&p.radius));
            let d = f64::from(p.x).hypot(f64::from(p.z));
            assert!((40.0..=44.0).contains(&d), "pillar {p:?} at ring distance {d}");
            assert_eq!((p.height - 76) / 9 + 2, p.radius, "radius follows the size index");
        }
        // Slot 0 sits at angle -2 pi -> (42, 0).
        assert_eq!((a[0].x, a[0].z), (42, 0));
        // The shuffle depends on the (masked) world seed only.
        assert_eq!(spikes_for_seed(7), spikes_for_seed(7));
        let sizes = |seed: i64| spikes_for_seed(seed).iter().map(|p| p.height).collect::<Vec<_>>();
        assert!((0..20).any(|s| sizes(s) != sizes(0)), "different seeds shuffle differently");
        // Vanilla positions: floor(42 * cos / sin(2 * (-pi + pi / 10 * i))).
        for (i, p) in a.iter().enumerate() {
            let angle = 2.0 * (-std::f64::consts::PI + std::f64::consts::PI / 10.0 * i as f64);
            assert_eq!(p.x, (42.0 * angle.cos()).floor() as i32);
            assert_eq!(p.z, (42.0 * angle.sin()).floor() as i32);
        }
    }

    #[test]
    fn pillar_blocks_cap_and_cage() {
        for p in pillars() {
            assert_eq!(generated_block(p.x, p.height, p.z), blocks::BEDROCK);
            assert_eq!(generated_block(p.x, p.height - 1, p.z), blocks::OBSIDIAN);
            assert_eq!(generated_block(p.x, p.height + 1, p.z), blocks::AIR, "crystal space stays free");
            assert_eq!(generated_block(p.x, 66, p.z), if p.height > 66 { blocks::OBSIDIAN } else { blocks::AIR });
            let bars = generated_block(p.x + 2, p.height + 2, p.z);
            if p.guarded {
                assert_eq!(blocks::by_state(bars).unwrap().name, "iron_bars");
                assert_eq!(blocks::by_state(generated_block(p.x, p.height + 3, p.z)).unwrap().name, "iron_bars");
                assert_eq!(generated_block(p.x, p.height + 4, p.z), blocks::AIR);
            } else {
                assert_eq!(bars, blocks::AIR);
            }
        }
    }

    /// Distance (blocks) from the origin along `angle` to the last column holding end stone.
    fn island_radius(angle: f64) -> i32 {
        (0..220)
            .rev()
            .find(|r| island_extent((f64::from(*r) * angle.cos()) as i32, (f64::from(*r) * angle.sin()) as i32).is_some())
            .unwrap_or(0)
    }

    #[test]
    fn main_island_is_end_stone_with_underside_and_vanilla_radius() {
        let (bottom, top) = island_extent(20, 20).unwrap();
        assert_eq!(generated_block(20, top, 20), END_STONE);
        assert_eq!(generated_block(20, top + 1, 20), blocks::AIR);
        assert!(bottom < top - 10, "island has thickness: {bottom}..{top}");
        assert_eq!(generated_block(20, bottom - 1, 20), blocks::AIR);
        // The island surface sits near y 62 at its center.
        let (_, center_top) = island_extent(0, 20).unwrap();
        assert!((58..=66).contains(&center_top), "center top {center_top}");
        // `end_islands` gives a main island of about 80..100 blocks radius that is noise shaped.
        let radii: Vec<i32> = (0..8).map(|k| island_radius(f64::from(k) * std::f64::consts::FRAC_PI_4 + 0.3)).collect();
        assert!(radii.iter().all(|r| (55..=140).contains(r)), "{radii:?}");
        assert!(radii.iter().min() != radii.iter().max(), "{radii:?}");
        // Void beyond it up to the outer ring.
        for r in [150, 300, 600, 800] {
            assert_eq!(island_extent(r, 0), None);
            assert_eq!(island_extent(0, -r), None);
        }
    }

    #[test]
    fn outer_islands_exist_far_away() {
        // Terrain only (no decoration): a coarse scan, checked in parallel.
        let coords: Vec<(i32, i32)> = (-120..120).step_by(5).flat_map(|cx| (-120..120).step_by(5).map(move |cz| (cx, cz))).collect();
        let found = std::sync::atomic::AtomicUsize::new(0);
        std::thread::scope(|s| {
            for part in coords.chunks(coords.len() / 8 + 1) {
                let found = &found;
                s.spawn(move || {
                    for &(cx, cz) in part {
                        let base = crate::worldgen::dim::end().base_chunk(cx, cz);
                        if base.top.iter().any(|&t| t >= 0) {
                            found.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            let d = f64::from(cx * 16 + 8).hypot(f64::from(cz * 16 + 8));
                            assert!(d > 700.0 || d < 150.0, "island at distance {d}");
                        }
                    }
                });
            }
        });
        let found = found.into_inner();
        assert!(found > 8, "found {found}");
    }

    #[test]
    fn podium_is_inactive_bedrock_ring_with_pillar_and_torches() {
        let y0 = podium_y();
        assert!((58..=66).contains(&y0), "podium y {y0}");
        assert_eq!(generated_block(0, y0, 0), blocks::BEDROCK);
        assert_eq!(generated_block(0, y0 + 3, 0), blocks::BEDROCK);
        assert_eq!(generated_block(0, y0 + 4, 0), blocks::AIR);
        assert_eq!(generated_block(1, y0, 0), blocks::AIR, "portal disc is empty until activated");
        assert_eq!(generated_block(3, y0, 0), blocks::BEDROCK);
        assert_eq!(generated_block(3, y0 - 1, 0), END_STONE, "end stone below the ring");
        assert_eq!(generated_block(0, y0 - 1, 1), blocks::BEDROCK);
        assert_eq!(blocks::by_state(generated_block(1, y0 + 2, 0)).unwrap().name, "wall_torch");
        assert_eq!(podium_state(y0, 1, y0, 0, true), Some(END_PORTAL));
        assert_eq!(dragon_egg_pos(), (0, y0 + 4, 0));
        let positions = exit_portal_positions();
        assert!(positions.contains(&(2, y0, 0)));
        assert!(!positions.contains(&(0, y0, 0)));
        assert_eq!(positions.len(), 20);
        for (x, y, z) in positions {
            assert_eq!(podium_state(y, x, y, z, true), Some(END_PORTAL));
        }
    }

    #[test]
    fn decoration_places_chorus_and_small_islands() {
        use crate::worldgen::dim;
        let end = dim::end();
        let (highlands, small) = (biome_id("end_highlands"), biome_id("small_end_islands"));
        let (mut chorus, mut extra_island_blocks) = (0, 0);
        let (mut seen_high, mut seen_small) = (false, false);
        'scan: for cx in (-200..200).step_by(3) {
            for cz in (-200..200).step_by(3) {
                let id = end.columns(cx, cz).0[0];
                if id == highlands && !seen_high && chorus < 5 {
                    seen_high = true;
                }
                if id == highlands && chorus < 5 {
                    let data = chunk_blocks(cx, cz);
                    chorus += data.iter().filter(|&&b| blocks::by_state(u32::from(b)).is_some_and(|d| d.name == "chorus_plant")).count();
                }
                if id == small && extra_island_blocks == 0 {
                    seen_small = true;
                    let data = chunk_blocks(cx, cz);
                    let base = end.base_chunk(cx, cz);
                    extra_island_blocks += data.iter().zip(base.blocks.iter()).filter(|(a, b)| a != b).count();
                }
                if chorus >= 5 && extra_island_blocks > 0 {
                    break 'scan;
                }
            }
        }
        assert!(seen_high && seen_small);
        assert!(chorus > 0, "chorus plants on highlands islands");
        assert!(extra_island_blocks > 0, "end_island_decorated blobs on small islands");
    }

    fn biome_id(name: &str) -> u8 {
        crate::worldgen::surface::biome_registry_id(name)
    }

    #[test]
    fn arrival_platform_is_obsidian_with_clear_air() {
        for (x, y, z, s) in platform_blocks() {
            assert_eq!(generated_block(x, y, z), s);
        }
        assert_eq!(generated_block(100, 48, 0), blocks::OBSIDIAN);
        assert_eq!(generated_block(102, 48, 2), blocks::OBSIDIAN);
        assert_eq!(generated_block(103, 48, 2), blocks::AIR);
        assert_eq!(generated_block(100, 49, 0), blocks::AIR);
    }

    #[test]
    fn frame_state_helpers_roundtrip() {
        for facing in ["north", "south", "west", "east"] {
            let empty = portal_frame_state(facing, false);
            let filled = portal_frame_state(facing, true);
            assert!(is_portal_frame(empty) && is_portal_frame(filled));
            assert!(!frame_has_eye(empty) && frame_has_eye(filled));
            assert_eq!(frame_facing(filled), Some(facing));
            assert_eq!(frame_with_eye(empty, true), filled);
        }
        assert_eq!(portal_frame_state("north", false), 9272);
    }

    #[test]
    fn chunk_data_is_deterministic_and_matches_block_at() {
        for (cx, cz) in [(0, 0), (6, 0), (2, 2), (-3, 1)] {
            let data = generate_blocks(cx, cz);
            assert_eq!(data, generate_blocks(cx, cz));
            for (lx, y, lz) in [(0, 63, 0), (5, 70, 9), (15, 48, 15), (8, 100, 3), (2, 30, 2)] {
                let (x, z) = (cx * 16 + lx, cz * 16 + lz);
                assert_eq!(u32::from(data[index(lx as usize, y, lz as usize)]), generated_block(x, y, z), "{x} {y} {z}");
            }
        }
    }

    #[test]
    fn end_chunk_generation_is_fast_enough() {
        // Warm up (compiles the density graph), then time uncached chunks.
        let _ = generate_blocks(40, 40);
        let start = std::time::Instant::now();
        for i in 0..8 {
            let _ = crate::worldgen::dim::end().generate(100 + i, 100);
        }
        let per_chunk = start.elapsed() / 8;
        eprintln!("end chunk: {per_chunk:?}");
        assert!(per_chunk < std::time::Duration::from_millis(500));
    }
}
