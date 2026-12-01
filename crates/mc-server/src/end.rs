//! Deterministic End terrain generator (`minecraft:the_end`, biome
//! `minecraft:the_end`): a central end stone island with a noise-shaped
//! underside, ten obsidian pillars (heights 76..=103, three of them with iron
//! bar cages on the guarded ones), the inactive bedrock exit portal podium at
//! the origin, the 5x5 obsidian arrival platform at `(100, 48, 0)` and sparse
//! outer islands beyond 1000 blocks.
//!
//! Chunks have 16 sections (`y = 0..256`) and NO sky light; the dimension has
//! a fixed time (handled by the client's built-in `minecraft:the_end` type).

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock},
};

use mc_protocol::chunk::{ChunkSection, NETHER_SECTIONS, SECTION_VOLUME};

use crate::{blocks, terrain};

pub const MIN_Y: i32 = 0;
pub const MAX_Y: i32 = 256;
pub const SEA_LEVEL: i32 = 63;
pub const WORLD_HEIGHT: usize = NETHER_SECTIONS * 16;

/// Highest end stone block at the island center.
pub const ISLAND_TOP_Y: i32 = 63;
/// Y of the exit portal layer (the portal blocks / bedrock rim).
pub const PODIUM_Y: i32 = 64;
/// Pillar ring radius around the origin.
pub const PILLAR_RING_RADIUS: f64 = 42.0;
/// Obsidian arrival platform center (`x, y, z`); the player stands at `y + 1`.
pub const PLATFORM_CENTER: (i32, i32, i32) = (100, 48, 0);
/// Where a player arriving through an end portal is placed.
pub const ARRIVAL_POS: [f64; 3] = [100.5, 49.0, 0.5];
/// Outer islands only exist at least this far from the origin.
pub const OUTER_ISLAND_MIN_DISTANCE: f64 = 1000.0;
const OUTER_CELL: i32 = 120;

pub const END_STONE: u32 = 9276;
pub const END_PORTAL: u32 = 9267;
pub const END_PORTAL_FRAME_MIN: u32 = 9268;
pub const DRAGON_EGG: u32 = 9277;

const END_SEED: u64 = terrain::SEED ^ 0x454E_4400_0000_0001;

fn mix(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

fn hash3(seed: u64, x: i32, y: i32, z: i32) -> u64 {
    let mut h = mix(seed.wrapping_add(0x9e37_79b9_7f4a_7c15));
    h = mix(h ^ u64::from(x as u32));
    h = mix(h ^ (u64::from(y as u32) << 20) ^ 0x517c_c1b7);
    mix(h ^ (u64::from(z as u32) << 8) ^ 0x2545_f491)
}

fn unit(hash: u64) -> f64 {
    (hash >> 11) as f64 / (1_u64 << 53) as f64
}

fn fade(t: f64) -> f64 {
    t * t * t * (t * (t * 6.0 - 15.0) + 10.0)
}

/// Smooth value noise in [-1, 1].
fn noise2(seed: u64, x: f64, z: f64) -> f64 {
    let (x0, z0) = (x.floor(), z.floor());
    let (ix, iz) = (x0 as i32, z0 as i32);
    let (u, v) = (fade(x - x0), fade(z - z0));
    let corner = |dx: i32, dz: i32| unit(hash3(seed, ix + dx, 0, iz + dz)) * 2.0 - 1.0;
    let a = corner(0, 0) + (corner(1, 0) - corner(0, 0)) * u;
    let b = corner(0, 1) + (corner(1, 1) - corner(0, 1)) * u;
    a + (b - a) * v
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        mix(self.0)
    }

    fn below(&mut self, bound: u64) -> u64 {
        self.next() % bound
    }
}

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

/// One obsidian tower. The end crystal floats at `(x + 0.5, height + 1, z + 0.5)`
/// above the bedrock cap at `(x, height, z)`.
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

/// The ten pillars: positions on a circle of radius 42 (slot `i` at angle
/// `2*pi*i/10`), sizes shuffled deterministically from the world seed.
pub fn pillars() -> &'static [Pillar; PILLAR_COUNT] {
    static PILLARS: OnceLock<[Pillar; PILLAR_COUNT]> = OnceLock::new();
    PILLARS.get_or_init(|| {
        let mut order: Vec<i32> = (0..PILLAR_COUNT as i32).collect();
        let mut rng = Rng(END_SEED ^ 0x5049_4C4C_4152);
        for i in (1..order.len()).rev() {
            let j = rng.below(i as u64 + 1) as usize;
            order.swap(i, j);
        }
        let mut out = [Pillar { index: 0, x: 0, z: 0, radius: 2, height: 76, guarded: false }; PILLAR_COUNT];
        for (i, slot) in out.iter_mut().enumerate() {
            let angle = std::f64::consts::TAU * i as f64 / PILLAR_COUNT as f64;
            let size = order[i];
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
    })
}

const PILLAR_BASE_Y: i32 = 36;

/// Whether `(dx, dy, dz)` (relative to a guarded pillar's top) is part of its cage,
/// where `dy = 1` is the crystal level. Walls span `dy 1..=3`, the roof is at `dy = 4`.
fn cage_contains(dx: i32, dy: i32, dz: i32) -> bool {
    if dx.abs() > 2 || dz.abs() > 2 {
        return false;
    }
    match dy {
        1..=3 => dx.abs() == 2 || dz.abs() == 2,
        4 => true,
        _ => false,
    }
}

fn pillar_state_at(p: &Pillar, x: i32, y: i32, z: i32) -> Option<u32> {
    let (dx, dz) = (x - p.x, z - p.z);
    if y >= PILLAR_BASE_Y && y <= p.height {
        let r2 = p.radius * p.radius;
        if dx * dx + dz * dz <= r2 + 1 {
            return Some(if y == p.height && dx == 0 && dz == 0 {
                blocks::BEDROCK
            } else {
                blocks::OBSIDIAN
            });
        }
    }
    if p.guarded && cage_contains(dx, y - p.height, dz) {
        let has = |ox: i32, oz: i32| cage_contains(dx + ox, y - p.height, dz + oz);
        return Some(iron_bars_state(has(0, -1), has(1, 0), has(0, 1), has(-1, 0)));
    }
    None
}

// ---------------------------------------------------------------- exit portal podium

/// Block of the (inactive) bedrock exit portal fountain at the origin, if any.
/// `active` fills the center disc with `end_portal`.
pub fn podium_state(x: i32, y: i32, z: i32, active: bool) -> Option<u32> {
    if x.abs() > 4 || z.abs() > 4 || !(PODIUM_Y - 1..=PODIUM_Y + 4).contains(&y) {
        return None;
    }
    let d = f64::from(x * x + z * z).sqrt();
    if d > 3.5 {
        return None;
    }
    if x == 0 && z == 0 {
        return match y - PODIUM_Y {
            -1..=2 => Some(blocks::BEDROCK),
            _ => None,
        };
    }
    // Wall torches on the central pillar.
    if y == PODIUM_Y + 2 {
        match (x, z) {
            (1, 0) => return Some(wall_torch_state("east")),
            (-1, 0) => return Some(wall_torch_state("west")),
            (0, 1) => return Some(wall_torch_state("south")),
            (0, -1) => return Some(wall_torch_state("north")),
            _ => {}
        }
    }
    if y < PODIUM_Y {
        Some(blocks::BEDROCK)
    } else if y > PODIUM_Y {
        Some(blocks::AIR)
    } else if d > 2.5 {
        Some(blocks::BEDROCK)
    } else if active {
        Some(END_PORTAL)
    } else {
        Some(blocks::AIR)
    }
}

/// Positions (`x, y, z`) of the exit portal blocks (the disc around the central pillar).
pub fn exit_portal_positions() -> Vec<(i32, i32, i32)> {
    let mut out = Vec::new();
    for z in -3..=3 {
        for x in -3..=3 {
            if (x, z) == (0, 0) {
                continue;
            }
            if f64::from(x * x + z * z).sqrt() <= 2.5 {
                out.push((x, PODIUM_Y, z));
            }
        }
    }
    out
}

/// Where the dragon egg appears after the dragon dies.
pub const DRAGON_EGG_POS: (i32, i32, i32) = (0, PODIUM_Y + 3, 0);

// ---------------------------------------------------------------- islands

/// Inclusive `(bottom, top)` block rows of the main island at `(x, z)`.
fn main_island_extent(x: i32, z: i32) -> Option<(i32, i32)> {
    let (fx, fz) = (f64::from(x), f64::from(z));
    let r = fx.hypot(fz);
    if r >= 100.0 {
        return None;
    }
    let angle = fz.atan2(fx);
    let (c, s) = (angle.cos(), angle.sin());
    let shape = 0.6 * noise2(END_SEED ^ 0x01, 2.0 * c + 10.0, 2.0 * s + 10.0)
        + 0.4 * noise2(END_SEED ^ 0x02, 5.0 * c + 30.0, 5.0 * s + 30.0);
    let radius = 85.0 + 15.0 * shape;
    if r >= radius {
        return None;
    }
    let u = r / radius;
    let bump = noise2(END_SEED ^ 0x03, fx / 22.0, fz / 22.0);
    let ramp = ((r - 12.0) / 30.0).clamp(0.0, 1.0);
    let top = ISLAND_TOP_Y + (bump * 2.5 * ramp).round() as i32;
    let under = 1.0 + 0.3 * noise2(END_SEED ^ 0x04, fx / 17.0, fz / 17.0);
    let depth = (32.0 * (1.0 - u * u).max(0.0).sqrt() * under).round() as i32;
    Some((top - depth.max(0), top))
}

struct OuterIsland {
    cx: f64,
    cz: f64,
    radius: f64,
    top: i32,
    thickness: f64,
}

fn outer_island(cell_x: i32, cell_z: i32) -> Option<OuterIsland> {
    let h = hash3(END_SEED ^ 0x77, cell_x, 0, cell_z);
    if unit(h) >= 0.4 {
        return None;
    }
    let mut rng = Rng(h);
    let jitter = |rng: &mut Rng| (rng.below(61) as i32 - 30) as f64;
    let cx = f64::from(cell_x * OUTER_CELL + OUTER_CELL / 2) + jitter(&mut rng);
    let cz = f64::from(cell_z * OUTER_CELL + OUTER_CELL / 2) + jitter(&mut rng);
    if cx.hypot(cz) < OUTER_ISLAND_MIN_DISTANCE {
        return None;
    }
    Some(OuterIsland {
        cx,
        cz,
        radius: 10.0 + rng.below(29) as f64,
        top: 50 + rng.below(26) as i32,
        thickness: 6.0 + rng.below(13) as f64,
    })
}

fn outer_island_extent(x: i32, z: i32) -> Option<(i32, i32)> {
    if f64::from(x).hypot(f64::from(z)) < OUTER_ISLAND_MIN_DISTANCE - 80.0 {
        return None;
    }
    let (cell_x, cell_z) = (x.div_euclid(OUTER_CELL), z.div_euclid(OUTER_CELL));
    let mut best: Option<(i32, i32)> = None;
    for dz in -1..=1 {
        for dx in -1..=1 {
            let Some(island) = outer_island(cell_x + dx, cell_z + dz) else {
                continue;
            };
            let d = (f64::from(x) - island.cx).hypot(f64::from(z) - island.cz);
            if d >= island.radius {
                continue;
            }
            let u = d / island.radius;
            let wobble = 1.0 + 0.3 * noise2(END_SEED ^ 0x78, f64::from(x) / 9.0, f64::from(z) / 9.0);
            let depth = (island.thickness * (1.0 - u * u).sqrt() * wobble).round() as i32;
            let top = island.top - (1.5 * u * u).round() as i32;
            let extent = (top - depth.max(0), top);
            if best.is_none_or(|b| b.1 - b.0 < extent.1 - extent.0) {
                best = Some(extent);
            }
        }
    }
    best
}

/// Inclusive `(bottom, top)` rows of island terrain at `(x, z)`.
pub fn island_extent(x: i32, z: i32) -> Option<(i32, i32)> {
    main_island_extent(x, z).or_else(|| outer_island_extent(x, z))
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

/// Generated (unmodified) End block at a position. Does not use the cache.
pub fn generated_block(x: i32, y: i32, z: i32) -> u32 {
    if !(MIN_Y..MAX_Y).contains(&y) {
        return blocks::AIR;
    }
    if let Some(s) = platform_state(x, y, z) {
        return s;
    }
    if let Some(s) = podium_state(x, y, z, false) {
        return s;
    }
    for p in pillars() {
        if let Some(s) = pillar_state_at(p, x, y, z) {
            return s;
        }
    }
    match island_extent(x, z) {
        Some((bottom, top)) if (bottom..=top).contains(&y) => END_STONE,
        _ => blocks::AIR,
    }
}

fn generate_blocks(chunk_x: i32, chunk_z: i32) -> ChunkBlocks {
    let mut data = vec![blocks::AIR as u16; WORLD_HEIGHT * 256];
    let (base_x, base_z) = (chunk_x * 16, chunk_z * 16);
    for lz in 0..16 {
        for lx in 0..16 {
            let (x, z) = (base_x + lx as i32, base_z + lz as i32);
            if let Some((bottom, top)) = island_extent(x, z) {
                for y in bottom.max(MIN_Y)..=top.min(MAX_Y - 1) {
                    data[index(lx, y, lz)] = END_STONE as u16;
                }
            }
        }
    }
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
        let r = p.radius.max(2) + 1;
        apply(
            &mut data,
            p.x - r,
            p.x + r,
            p.z - r,
            p.z + r,
            PILLAR_BASE_Y,
            p.height + 4,
            &|x, y, z| pillar_state_at(p, x, y, z),
        );
    }
    apply(&mut data, -4, 4, -4, 4, PODIUM_Y - 1, PODIUM_Y + 4, &|x, y, z| podium_state(x, y, z, false));
    let (cx, cy, cz) = PLATFORM_CENTER;
    apply(&mut data, cx - 2, cx + 2, cz - 2, cz + 2, cy, cy + 3, &platform_state);
    data
}

// ---------------------------------------------------------------- cache & API

const CACHE_CAPACITY: usize = 96;

fn cache() -> &'static Mutex<HashMap<(i32, i32), Arc<ChunkBlocks>>> {
    static CACHE: OnceLock<Mutex<HashMap<(i32, i32), Arc<ChunkBlocks>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn chunk_blocks(chunk_x: i32, chunk_z: i32) -> Arc<ChunkBlocks> {
    let key = (chunk_x, chunk_z);
    if let Some(found) = cache().lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
        return found.clone();
    }
    let generated = Arc::new(generate_blocks(chunk_x, chunk_z));
    let mut guard = cache().lock().unwrap_or_else(|e| e.into_inner());
    if guard.len() >= CACHE_CAPACITY {
        guard.clear();
    }
    guard.insert(key, generated.clone());
    generated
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
        let a = *pillars();
        let b = *pillars();
        assert_eq!(a, b);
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
        // Slot 0 sits at angle 0 -> (42, 0).
        assert_eq!((a[0].x, a[0].z), (42, 0));
    }

    #[test]
    fn pillar_blocks_cap_and_cage() {
        for p in pillars() {
            assert_eq!(generated_block(p.x, p.height, p.z), blocks::BEDROCK);
            assert_eq!(generated_block(p.x, p.height - 1, p.z), blocks::OBSIDIAN);
            assert_eq!(generated_block(p.x, p.height + 1, p.z), blocks::AIR, "crystal space stays free");
            let bars = generated_block(p.x + 2, p.height + 2, p.z);
            if p.guarded {
                assert_eq!(blocks::by_state(bars).unwrap().name, "iron_bars");
                assert_eq!(blocks::by_state(generated_block(p.x, p.height + 4, p.z)).unwrap().name, "iron_bars");
            } else {
                assert_eq!(bars, blocks::AIR);
            }
        }
    }

    #[test]
    fn main_island_is_end_stone_with_underside() {
        let (bottom, top) = island_extent(20, 20).unwrap();
        assert!((ISLAND_TOP_Y - 3..=ISLAND_TOP_Y + 3).contains(&top));
        assert_eq!(generated_block(20, top, 20), END_STONE);
        assert_eq!(generated_block(20, top + 1, 20), blocks::AIR);
        assert!(bottom < top - 10, "island has thickness");
        assert_eq!(generated_block(20, bottom - 1, 20), blocks::AIR);
        assert_eq!(island_extent(500, 500), None);
        // The edge of the island is noise-shaped: the radius differs across angles.
        let radii: Vec<i32> = (0..8)
            .map(|k| {
                let a = f64::from(k) * std::f64::consts::FRAC_PI_4;
                (0..120)
                    .rev()
                    .find(|r| island_extent((f64::from(*r) * a.cos()) as i32, (f64::from(*r) * a.sin()) as i32).is_some())
                    .unwrap()
            })
            .collect();
        assert!(radii.iter().all(|r| (60..=100).contains(r)), "{radii:?}");
        assert!(radii.iter().min() != radii.iter().max());
    }

    #[test]
    fn outer_islands_exist_far_away() {
        let mut found = 0;
        for cx in -40..40 {
            for cz in -40..40 {
                if island_extent(cx * 16 + 8, cz * 16 + 8).is_some() {
                    found += 1;
                    let d = f64::from(cx * 16 + 8).hypot(f64::from(cz * 16 + 8));
                    assert!(d > 900.0 || d < 110.0, "island at distance {d}");
                }
            }
        }
        assert!(found > 20, "found {found}");
    }

    #[test]
    fn podium_is_inactive_bedrock_ring_with_pillar_and_torches() {
        assert_eq!(generated_block(0, PODIUM_Y, 0), blocks::BEDROCK);
        assert_eq!(generated_block(0, PODIUM_Y + 2, 0), blocks::BEDROCK);
        assert_eq!(generated_block(1, PODIUM_Y, 0), blocks::AIR, "portal disc is empty until activated");
        assert_eq!(generated_block(3, PODIUM_Y, 0), blocks::BEDROCK);
        assert_eq!(generated_block(0, PODIUM_Y - 1, 1), blocks::BEDROCK);
        assert_eq!(blocks::by_state(generated_block(1, PODIUM_Y + 2, 0)).unwrap().name, "wall_torch");
        assert_eq!(podium_state(1, PODIUM_Y, 0, true), Some(END_PORTAL));
        let positions = exit_portal_positions();
        assert!(positions.contains(&(2, PODIUM_Y, 0)));
        assert!(!positions.contains(&(0, PODIUM_Y, 0)));
        for (x, y, z) in positions {
            assert_eq!(podium_state(x, y, z, true), Some(END_PORTAL));
        }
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
    fn chunk_data_matches_pointwise_generation() {
        for (cx, cz) in [(0, 0), (6, 0), (2, 2), (-3, 1)] {
            let data = generate_blocks(cx, cz);
            for (lx, y, lz) in [(0, 63, 0), (5, 70, 9), (15, 48, 15), (8, 100, 3), (2, 30, 2)] {
                let (x, z) = (cx * 16 + lx, cz * 16 + lz);
                assert_eq!(u32::from(data[index(lx as usize, y, lz as usize)]), generated_block(x, y, z), "{x} {y} {z}");
            }
        }
    }
}
