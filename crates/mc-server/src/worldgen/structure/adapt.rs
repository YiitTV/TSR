//! Terrain adaptation (`terrain_adaptation`) of structures, approximated on the finished chunk
//! terrain instead of the noise router (which is not touched):
//!
//! - `bury`: air / fluid within 4 blocks of a piece box that is below the local surface is filled,
//!   so the structure is partly buried;
//! - `encapsulate`: air / fluid within 3 blocks around a piece box is filled, giving the structure
//!   a closed hull even where it cuts through caves;
//! - `beard_box`: the box itself is cleared to air and up to 6 blocks below its floor are filled.
//!
//! `beard_thin` (villages) is applied when the structure is assembled (see `structure::mod`).
//! Everything is a pure function of the chunk position, so chunk borders stay consistent.

use super::{data::Adapt, template::BBox};
use crate::blocks;

fn solid(state: u32) -> bool {
    state != blocks::AIR && !matches!(blocks::by_state(state).map(|b| b.name), Some("water" | "lava" | "cave_air" | "void_air" | "seagrass" | "tall_seagrass" | "kelp"))
        && blocks::is_solid(state)
}

/// Applies the adaptation boxes to one chunk. `idx(lx, y, lz)` maps to the block array index;
/// `surface(x, z)` is the surface height used by `bury`; `filler(y)` the terrain block to fill with.
#[allow(clippy::too_many_arguments)]
pub fn apply(
    adapt: &[(BBox, Adapt)],
    chunk_x: i32,
    chunk_z: i32,
    min_y: i32,
    max_y: i32,
    data: &mut [u16],
    idx: &dyn Fn(usize, i32, usize) -> usize,
    surface: &dyn Fn(i32, i32) -> i32,
    filler: &dyn Fn(i32) -> u16,
) {
    let (x0, z0) = (chunk_x * 16, chunk_z * 16);
    for (bbox, mode) in adapt {
        let reach = match mode {
            Adapt::Bury => 4,
            Adapt::Encapsulate => 3,
            Adapt::BeardBox => 0,
            Adapt::None | Adapt::BeardThin => continue,
        };
        if !bbox.intersects_xz(x0 - reach, z0 - reach, x0 + 15 + reach, z0 + 15 + reach) {
            continue;
        }
        for lz in 0..16_usize {
            let z = z0 + lz as i32;
            for lx in 0..16_usize {
                let x = x0 + lx as i32;
                let dx = (bbox.min[0] - x).max(x - bbox.max[0]).max(0);
                let dz = (bbox.min[2] - z).max(z - bbox.max[2]).max(0);
                if dx > reach || dz > reach {
                    continue;
                }
                match mode {
                    Adapt::BeardBox => {
                        if dx > 0 || dz > 0 {
                            continue;
                        }
                        for y in bbox.min[1].max(min_y)..=bbox.max[1].min(max_y - 1) {
                            data[idx(lx, y, lz)] = blocks::AIR as u16;
                        }
                        for y in (bbox.min[1] - 6).max(min_y)..bbox.min[1] {
                            let at = idx(lx, y, lz);
                            if !solid(u32::from(data[at])) {
                                data[at] = filler(y);
                            }
                        }
                    }
                    _ => {
                        let top = if *mode == Adapt::Bury { surface(x, z) } else { i32::MAX };
                        for y in (bbox.min[1] - reach).max(min_y)..=(bbox.max[1] + reach).min(max_y - 1).min(top) {
                            let dy = (bbox.min[1] - y).max(y - bbox.max[1]).max(0);
                            if dx > 0 || dz > 0 || dy > 0 {
                                if dx.max(dz).max(dy) > reach {
                                    continue;
                                }
                                let at = idx(lx, y, lz);
                                if !solid(u32::from(data[at])) {
                                    data[at] = filler(y);
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn idx(lx: usize, y: i32, lz: usize) -> usize {
        ((y as usize) << 8) | (lz << 4) | lx
    }

    #[test]
    fn encapsulate_fills_a_hull_but_not_the_box() {
        let mut data = vec![0_u16; 64 * 256];
        let b = BBox { min: [4, 20, 4], max: [8, 24, 8] };
        apply(&[(b, Adapt::Encapsulate)], 0, 0, 0, 64, &mut data, &idx, &|_, _| 100, &|_| blocks::STONE as u16);
        assert_eq!(data[idx(3, 22, 6)], blocks::STONE as u16);
        assert_eq!(data[idx(6, 19, 6)], blocks::STONE as u16);
        assert_eq!(data[idx(6, 22, 6)], 0, "the inside of the box is left to the pieces");
        assert_eq!(data[idx(0, 22, 0)], 0, "farther than the hull thickness");
        // Deterministic.
        let mut again = vec![0_u16; 64 * 256];
        apply(&[(b, Adapt::Encapsulate)], 0, 0, 0, 64, &mut again, &idx, &|_, _| 100, &|_| blocks::STONE as u16);
        assert_eq!(data, again);
    }

    #[test]
    fn bury_stops_at_the_surface_and_beard_box_clears() {
        let mut data = vec![0_u16; 64 * 256];
        let b = BBox { min: [4, 20, 4], max: [8, 30, 8] };
        apply(&[(b, Adapt::Bury)], 0, 0, 0, 64, &mut data, &idx, &|_, _| 25, &|_| blocks::STONE as u16);
        assert_eq!(data[idx(3, 24, 6)], blocks::STONE as u16);
        assert_eq!(data[idx(3, 26, 6)], 0, "above the surface nothing is added");
        let mut data = vec![blocks::STONE as u16; 64 * 256];
        apply(&[(b, Adapt::BeardBox)], 0, 0, 0, 64, &mut data, &idx, &|_, _| 25, &|_| blocks::STONE as u16);
        assert_eq!(data[idx(6, 25, 6)], 0);
        assert_eq!(data[idx(3, 25, 6)], blocks::STONE as u16);
    }
}
