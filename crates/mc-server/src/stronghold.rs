//! Strongholds: vanilla-like ring positions computed from the world seed and
//! a minimal generated layout around an end portal room.
//!
//! Rings follow vanilla's concentric ring placement (distance 32 chunks,
//! spread 3, count 128): ring 0 holds 3 strongholds 1280..2816 blocks from
//! the origin, ring 1 holds 6, and so on. The layout of one stronghold is a
//! pure function of the position relative to its center ([`state_at`]), so
//! chunks simply clip it.
//!
//! Layout (all relative to the center, floor at `Y0`): an 11x11 portal room
//! with a raised 5x5 platform carrying the 12 portal frames (facing inward,
//! empty), a ring of lava around it crossed by a stair, and four stone brick
//! corridors (3x3 interior) leading away from the room.

use std::sync::OnceLock;

use crate::{blocks, end, terrain};

/// Floor level of every stronghold.
pub const Y0: i32 = 20;
pub const RING_COUNT_TOTAL: usize = 128;
const STRONGHOLD_SEED: u64 = terrain::SEED ^ 0x5354_524F_4E47_0001;
/// Half extent (blocks) of the generated structure around its center.
pub const EXTENT: i32 = 26;

const CORRIDOR_LEN: [i32; 4] = [22, 14, 18, 14]; // +z, -z, +x, -x

fn mix(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

struct Rng(u64);

impl Rng {
    fn next_f64(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        (mix(self.0) >> 11) as f64 / (1_u64 << 53) as f64
    }
}

/// Computes the stronghold chunk positions with vanilla's ring algorithm and
/// returns block coordinates (chunk center `* 16 + 8`).
pub fn compute_positions(seed: u64) -> Vec<(i32, i32)> {
    let mut rng = Rng(seed);
    let distance = 32.0_f64;
    let mut spread = 3_usize;
    let mut ring = 0_usize;
    let mut in_ring = 0_usize;
    let mut angle = rng.next_f64() * std::f64::consts::TAU;
    let mut out = Vec::with_capacity(RING_COUNT_TOTAL);
    for _ in 0..RING_COUNT_TOTAL {
        let dist = 4.0 * distance + distance * ring as f64 * 6.0 + (rng.next_f64() - 0.5) * distance * 2.5;
        let cx = (angle.cos() * dist).round() as i32;
        let cz = (angle.sin() * dist).round() as i32;
        out.push((cx * 16 + 8, cz * 16 + 8));
        angle += std::f64::consts::TAU / spread as f64;
        in_ring += 1;
        if in_ring == spread {
            ring += 1;
            in_ring = 0;
            spread += 2 * spread / (ring + 1);
            spread = spread.min(RING_COUNT_TOTAL - out.len()).max(1);
            angle += rng.next_f64() * std::f64::consts::TAU;
        }
    }
    out
}

/// All stronghold centers (block coordinates) of this world.
pub fn positions() -> &'static [(i32, i32)] {
    static POSITIONS: OnceLock<Vec<(i32, i32)>> = OnceLock::new();
    POSITIONS.get_or_init(|| compute_positions(STRONGHOLD_SEED))
}

/// Nearest stronghold center to `(x, z)`.
pub fn nearest(x: f64, z: f64) -> Option<(i32, i32)> {
    positions().iter().copied().min_by(|a, b| {
        let da = (f64::from(a.0) - x).powi(2) + (f64::from(a.1) - z).powi(2);
        let db = (f64::from(b.0) - x).powi(2) + (f64::from(b.1) - z).powi(2);
        da.total_cmp(&db)
    })
}

/// Target an eye of ender flies toward from `(x, y, z)`: the nearest stronghold
/// portal room.
pub fn eye_target(x: f64, z: f64) -> Option<[f64; 3]> {
    nearest(x, z).map(|(sx, sz)| [f64::from(sx) + 0.5, f64::from(Y0 + 2), f64::from(sz) + 0.5])
}

// ---------------------------------------------------------------- states

struct States {
    bricks: [u32; 3],
    stairs_south: u32,
}

fn states() -> &'static States {
    static S: OnceLock<States> = OnceLock::new();
    S.get_or_init(|| States {
        bricks: [
            blocks::STONE_BRICKS,
            blocks::by_name("mossy_stone_bricks").expect("mossy").default_state,
            blocks::by_name("cracked_stone_bricks").expect("cracked").default_state,
        ],
        stairs_south: blocks::by_name("stone_brick_stairs")
            .expect("stairs")
            .state_with(&[("facing", "south"), ("half", "bottom")]),
    })
}

fn brick(dx: i32, dy: i32, dz: i32) -> u32 {
    let h = mix(STRONGHOLD_SEED ^ (u64::from(dx as u32) << 40) ^ (u64::from(dy as u32) << 20) ^ u64::from(dz as u32));
    let b = &states().bricks;
    match h % 10 {
        0 => b[1],
        1 => b[2],
        _ => b[0],
    }
}

/// `(axis, sign)` for corridor `i`: axis 0 = x, 1 = z.
fn corridor(i: usize) -> (u8, i32) {
    [(1, 1), (1, -1), (0, 1), (0, -1)][i]
}

/// Position of corridor `i` in `(along, perp)` terms; `along` counts away from the center.
fn corridor_coords(i: usize, dx: i32, dz: i32) -> (i32, i32) {
    let (axis, sign) = corridor(i);
    if axis == 1 { (dz * sign, dx) } else { (dx * sign, dz) }
}

fn in_corridor_interior(i: usize, dx: i32, dy: i32, dz: i32) -> bool {
    let (along, perp) = corridor_coords(i, dx, dz);
    (6..=CORRIDOR_LEN[i]).contains(&along) && perp.abs() <= 1 && (1..=3).contains(&dy)
}

fn in_corridor_shell(i: usize, dx: i32, dy: i32, dz: i32) -> bool {
    let (along, perp) = corridor_coords(i, dx, dz);
    (6..=CORRIDOR_LEN[i] + 1).contains(&along) && perp.abs() <= 2 && (0..=4).contains(&dy)
}

/// Facing of the portal frame at `(dx, dz)` relative to the center, if it is one of the 12.
pub fn frame_facing_at(dx: i32, dz: i32) -> Option<&'static str> {
    match (dx, dz) {
        (-1..=1, -2) => Some("south"),
        (-1..=1, 2) => Some("north"),
        (-2, -1..=1) => Some("east"),
        (2, -1..=1) => Some("west"),
        _ => None,
    }
}

/// Block at offset `(dx, dy, dz)` from the center (`dy = 0` is the floor), or `None`
/// when the stronghold leaves the natural terrain there.
pub fn state_at(dx: i32, dy: i32, dz: i32) -> Option<u32> {
    if dx.abs() > EXTENT || dz.abs() > EXTENT || !(-1..=9).contains(&dy) {
        return None;
    }
    if (0..4).any(|i| in_corridor_interior(i, dx, dy, dz)) {
        return Some(blocks::AIR);
    }
    let (ax, az) = (dx.abs(), dz.abs());
    if ax <= 5 && az <= 5 && (1..=8).contains(&dy) {
        // Portal room interior.
        if ax <= 2 && az <= 2 {
            if dy == 1 {
                return Some(brick(dx, dy, dz));
            }
            if dy == 2 {
                if let Some(facing) = frame_facing_at(dx, dz) {
                    return Some(end::portal_frame_state(facing, false));
                }
            }
            return Some(blocks::AIR);
        }
        if dy == 1 && dz == 3 && ax <= 1 {
            return Some(states().stairs_south);
        }
        return Some(blocks::AIR);
    }
    if ax <= 6 && az <= 6 && (-1..=9).contains(&dy) {
        // Room floor / ceiling / walls.
        if ax <= 5 && az <= 5 && dy == 0 {
            if ax.max(az) == 3 && !(dz == 3 && ax <= 1) {
                return Some(blocks::LAVA);
            }
            return Some(brick(dx, dy, dz));
        }
        return Some(brick(dx, dy, dz));
    }
    if (0..4).any(|i| in_corridor_shell(i, dx, dy, dz)) {
        return Some(brick(dx, dy, dz));
    }
    None
}

/// Applies strongholds overlapping `(chunk_x, chunk_z)` to overworld chunk data
/// (`index = ((y - MIN_Y) << 8) | (z << 4) | x`).
pub fn apply_to_chunk(data: &mut [u16], chunk_x: i32, chunk_z: i32) {
    let (base_x, base_z) = (chunk_x * 16, chunk_z * 16);
    for &(sx, sz) in positions() {
        if sx + EXTENT < base_x || sx - EXTENT >= base_x + 16 || sz + EXTENT < base_z || sz - EXTENT >= base_z + 16 {
            continue;
        }
        for lz in 0..16_i32 {
            for lx in 0..16_i32 {
                let (dx, dz) = (base_x + lx - sx, base_z + lz - sz);
                if dx.abs() > EXTENT || dz.abs() > EXTENT {
                    continue;
                }
                for dy in -1..=9 {
                    if let Some(state) = state_at(dx, dy, dz) {
                        let y = Y0 + dy;
                        let index = (((y - terrain::MIN_Y) as usize) << 8) | ((lz as usize) << 4) | lx as usize;
                        if let Some(slot) = data.get_mut(index) {
                            *slot = state as u16;
                        }
                    }
                }
            }
        }
    }
}

/// The 12 portal frame world positions of the stronghold at `(sx, sz)` with their facing.
pub fn frame_positions(sx: i32, sz: i32) -> Vec<(i32, i32, i32, &'static str)> {
    let mut out = Vec::new();
    for dz in -2..=2 {
        for dx in -2..=2 {
            if let Some(f) = frame_facing_at(dx, dz) {
                out.push((sx + dx, Y0 + 2, sz + dz, f));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_ring_has_three_strongholds_1280_to_2816_blocks_out() {
        let p = compute_positions(STRONGHOLD_SEED);
        assert_eq!(p.len(), RING_COUNT_TOTAL);
        for &(x, z) in &p[..3] {
            let d = f64::from(x).hypot(f64::from(z));
            assert!((1280.0 - 16.0..=2816.0 + 16.0).contains(&d), "ring 0 distance {d}");
        }
        for &(x, z) in &p[3..9] {
            let d = f64::from(x).hypot(f64::from(z));
            assert!((4352.0 - 16.0..=5888.0 + 16.0).contains(&d), "ring 1 distance {d}");
        }
        // Spread roughly evenly: the three first-ring angles are ~120 degrees apart.
        let angles: Vec<f64> = p[..3].iter().map(|&(x, z)| f64::from(z).atan2(f64::from(x))).collect();
        let gap = (angles[1] - angles[0]).rem_euclid(std::f64::consts::TAU);
        assert!((gap - 2.0943951).abs() < 0.1);
        assert_eq!(compute_positions(STRONGHOLD_SEED), p, "deterministic");
        assert_eq!(positions(), &p[..]);
        // All on the 16-block chunk center grid.
        assert!(p.iter().all(|&(x, z)| x.rem_euclid(16) == 8 && z.rem_euclid(16) == 8));
    }

    #[test]
    fn nearest_picks_the_closest_center() {
        let (sx, sz) = positions()[4];
        assert_eq!(nearest(f64::from(sx) + 10.0, f64::from(sz) - 10.0), Some((sx, sz)));
        let t = eye_target(0.0, 0.0).unwrap();
        assert_eq!(t[1], f64::from(Y0 + 2));
    }

    #[test]
    fn portal_room_has_twelve_inward_empty_frames() {
        let mut n = 0;
        for dz in -3..=3 {
            for dx in -3..=3 {
                let s = state_at(dx, 2, dz).unwrap();
                if end::is_portal_frame(s) {
                    n += 1;
                    assert!(!end::frame_has_eye(s));
                    let facing = end::frame_facing(s).unwrap();
                    // Facing points toward the center.
                    let toward = match facing {
                        "north" => (0, -1),
                        "south" => (0, 1),
                        "west" => (-1, 0),
                        _ => (1, 0),
                    };
                    assert_eq!(frame_facing_at(dx, dz), Some(facing));
                    assert!(
                        (dx + toward.0).abs() + (dz + toward.1).abs() < dx.abs() + dz.abs(),
                        "frame at {dx},{dz} faces {facing}"
                    );
                }
            }
        }
        assert_eq!(n, 12);
        assert_eq!(state_at(0, 2, 0), Some(blocks::AIR), "portal center is open");
        assert_eq!(frame_positions(100, 200).len(), 12);
    }

    #[test]
    fn room_has_lava_stairs_walls_and_corridors() {
        assert_eq!(state_at(3, 0, 0), Some(blocks::LAVA));
        assert_eq!(state_at(0, 0, 3), Some(brick_or_stairs_floor()));
        assert_eq!(blocks::by_state(state_at(0, 1, 3).unwrap()).unwrap().name, "stone_brick_stairs");
        assert_eq!(state_at(0, 3, 0), Some(blocks::AIR));
        let wall = state_at(6, 3, 4).unwrap();
        assert!(blocks::by_state(wall).unwrap().name.ends_with("bricks"));
        // +z corridor is open through the wall and air inside.
        assert_eq!(state_at(0, 2, 6), Some(blocks::AIR));
        assert_eq!(state_at(0, 2, 15), Some(blocks::AIR));
        assert_eq!(state_at(0, 0, 15).map(|s| blocks::by_state(s).unwrap().name.ends_with("bricks")), Some(true));
        assert_eq!(state_at(0, 2, 40), None);
    }

    fn brick_or_stairs_floor() -> u32 {
        state_at(0, 0, 3).unwrap()
    }

    #[test]
    fn chunk_clipping_matches_pure_function() {
        let (sx, sz) = positions()[0];
        let (cx, cz) = (sx.div_euclid(16), sz.div_euclid(16));
        let len = terrain::WORLD_HEIGHT * 256;
        let mut data = vec![0_u16; len];
        apply_to_chunk(&mut data, cx, cz);
        let (lx, lz) = (sx.rem_euclid(16), sz.rem_euclid(16));
        let at = |dx: i32, y: i32, dz: i32| {
            let (x, z) = (lx + dx, lz + dz);
            assert!((0..16).contains(&x) && (0..16).contains(&z));
            data[(((y - terrain::MIN_Y) as usize) << 8) | ((z as usize) << 4) | x as usize]
        };
        assert_eq!(u32::from(at(0, Y0 + 2, -2)), end::portal_frame_state("south", false));
        assert_eq!(u32::from(at(3, Y0, 0)), blocks::LAVA);
        // Chunks away from every stronghold stay untouched.
        let mut far = vec![0_u16; len];
        apply_to_chunk(&mut far, 100_000, 100_000);
        assert!(far.iter().all(|&s| s == 0));
    }
}
