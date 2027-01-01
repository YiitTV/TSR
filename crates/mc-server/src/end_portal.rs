//! End portal mechanics: filling portal frames with eyes of ender, creating
//! the 3x3 portal when all 12 frames are filled, detecting a player standing
//! in an end portal block, and where travelers arrive.

use crate::{
    blocks,
    end,
    spawn_protection::SpawnProtection,
    world::{Dimension, World},
};

pub use crate::end_dragon::ITEM_ENDER_EYE;

/// Frame offsets `(dx, dz)` from the portal center with the direction (`facing`) they must have.
fn frame_ring() -> Vec<(i32, i32, &'static str)> {
    let mut out = Vec::new();
    for i in -1..=1 {
        out.push((i, -2, "south"));
        out.push((i, 2, "north"));
        out.push((-2, i, "east"));
        out.push((2, i, "west"));
    }
    out
}

/// Finds the portal center `(cx, cz)` completed by the frame at `(fx, fy, fz)`:
/// all 12 frames around it hold an eye and face inward.
pub fn find_complete_portal(get: &dyn Fn(i32, i32, i32) -> u32, fx: i32, fy: i32, fz: i32) -> Option<(i32, i32)> {
    let ring = frame_ring();
    for cz in fz - 2..=fz + 2 {
        for cx in fx - 2..=fx + 2 {
            let covers = ring.iter().any(|&(dx, dz, _)| (cx + dx, cz + dz) == (fx, fz));
            if !covers {
                continue;
            }
            let complete = ring.iter().all(|&(dx, dz, facing)| {
                let s = get(cx + dx, fy, cz + dz);
                end::frame_has_eye(s) && end::frame_facing(s) == Some(facing)
            });
            if complete {
                return Some((cx, cz));
            }
        }
    }
    None
}

/// Result of inserting an eye into a frame.
#[derive(Debug, PartialEq, Eq)]
pub struct EyeInsert {
    /// Changed blocks `(x, y, z, new state)`.
    pub changes: Vec<(i32, i32, i32, u32)>,
    /// A complete portal was created.
    pub portal_created: bool,
}

/// Puts an eye of ender into the frame at `(x, y, z)` if it is an empty frame.
pub fn try_insert_eye(
    world: &World,
    dim: Dimension,
    x: i32,
    y: i32,
    z: i32,
    protection: SpawnProtection,
) -> Option<EyeInsert> {
    if protection.contains((x, y, z)) {
        return None;
    }
    let state = world.block_state_sync_in(dim, x, y, z).ok()?;
    if !end::is_portal_frame(state) || end::frame_has_eye(state) {
        return None;
    }
    let filled = end::frame_with_eye(state, true);
    let get = |bx, by, bz| {
        if (bx, by, bz) == (x, y, z) {
            filled
        } else {
            world.block_state_sync_in(dim, bx, by, bz).unwrap_or(blocks::AIR)
        }
    };
    let center = find_complete_portal(&get, x, y, z);
    if center.is_some_and(|(cx, cz)| {
        (-1..=1).any(|dz| (-1..=1).any(|dx| protection.contains((cx + dx, y, cz + dz))))
    }) {
        return None;
    }
    world.set_block_sync_in(dim, x, y, z, filled).ok()?;
    let mut changes = vec![(x, y, z, filled)];
    if let Some((cx, cz)) = center {
        for dz in -1..=1 {
            for dx in -1..=1 {
                if world.set_block_sync_in(dim, cx + dx, y, cz + dz, end::END_PORTAL).is_ok() {
                    changes.push((cx + dx, y, cz + dz, end::END_PORTAL));
                }
            }
        }
    }
    Some(EyeInsert { changes, portal_created: center.is_some() })
}

/// Whether a player standing at `(x, y, z)` is inside an end portal block.
pub fn player_in_end_portal(world: &World, dim: Dimension, x: f64, y: f64, z: f64) -> bool {
    let (bx, bz) = (x.floor() as i32, z.floor() as i32);
    let by = y.floor() as i32;
    world
        .block_state_sync_in(dim, bx, by, bz)
        .is_ok_and(|s| s == end::END_PORTAL)
}

/// Prepares the arrival platform in the End (restores it if it was mined away).
pub fn ensure_arrival_platform(world: &World) -> Vec<(i32, i32, i32, u32)> {
    let mut changed = Vec::new();
    for (x, y, z, state) in end::platform_blocks() {
        if world.block_state_sync_in(Dimension::End, x, y, z).ok() != Some(state)
            && world.set_block_sync_in(Dimension::End, x, y, z, state).is_ok()
        {
            changed.push((x, y, z, state));
        }
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{config::WorldConfig, stronghold};
    use std::collections::HashMap;

    fn ring_map(skip: Option<usize>) -> HashMap<(i32, i32, i32), u32> {
        let mut map = HashMap::new();
        for (i, (x, y, z, facing)) in stronghold::frame_positions(0, 0).into_iter().enumerate() {
            let eye = skip != Some(i);
            map.insert((x, y, z), end::portal_frame_state(facing, eye));
        }
        map
    }

    #[test]
    fn complete_ring_is_detected_from_any_frame() {
        let map = ring_map(None);
        let get = |x, y, z| map.get(&(x, y, z)).copied().unwrap_or(0);
        assert_eq!(map.len(), 12);
        for &(x, y, z) in map.keys() {
            assert_eq!(find_complete_portal(&get, x, y, z), Some((0, 0)));
        }
    }

    #[test]
    fn incomplete_or_misfacing_ring_is_not_a_portal() {
        let map = ring_map(Some(5));
        let get = |x, y, z| map.get(&(x, y, z)).copied().unwrap_or(0);
        let (x, y, z, _) = stronghold::frame_positions(0, 0)[0];
        assert_eq!(find_complete_portal(&get, x, y, z), None);
        // Deterministic: turn the first frame (in ring order) to face the opposite way.
        let mut wrong = ring_map(None);
        let frames = stronghold::frame_positions(0, 0);
        let (kx, ky, kz, facing) = frames[0];
        let key = (kx, ky, kz);
        let opposite = match facing {
            "north" => "south",
            "south" => "north",
            "east" => "west",
            _ => "east",
        };
        wrong.insert(key, end::portal_frame_state(opposite, true));
        let get = |x, y, z| wrong.get(&(x, y, z)).copied().unwrap_or(0);
        let (ox, oy, oz, _) = frames[1];
        assert_eq!(find_complete_portal(&get, ox, oy, oz), None);
    }

    #[test]
    fn filling_the_last_frame_creates_the_portal_in_the_world() {
        let dir = std::env::temp_dir().join(format!("tsr-endportal-{}", rand::random::<u64>()));
        let world = World::open(WorldConfig { path: dir.clone(), ..WorldConfig::default() }).unwrap();
        let dim = Dimension::Overworld;
        let frames = stronghold::frame_positions(5000, 5000);
        // Place empty frames far away from generated terrain interference.
        for &(x, y, z, facing) in &frames {
            world.set_block_sync_in(dim, x, y, z, end::portal_frame_state(facing, false)).unwrap();
        }
        let mut created_at = None;
        for (i, &(x, y, z, _)) in frames.iter().enumerate() {
            let r = try_insert_eye(&world, dim, x, y, z, SpawnProtection::default())
                .expect("empty frame accepts an eye");
            if r.portal_created {
                created_at = Some(i);
                assert_eq!(r.changes.len(), 1 + 9);
            }
            // A second eye is refused.
            assert!(try_insert_eye(&world, dim, x, y, z, SpawnProtection::default()).is_none());
        }
        assert_eq!(created_at, Some(11), "portal appears only with the 12th eye");
        for dz in -1..=1 {
            for dx in -1..=1 {
                assert_eq!(world.block_state_sync_in(dim, 5000 + dx, stronghold::Y0 + 2, 5000 + dz).unwrap(), end::END_PORTAL);
            }
        }
        assert!(player_in_end_portal(&world, dim, 5000.5, f64::from(stronghold::Y0 + 2) + 0.1, 5000.5));
        assert!(!player_in_end_portal(&world, dim, 5004.5, f64::from(stronghold::Y0 + 2), 5000.5));
        // Not a frame: nothing happens.
        assert!(try_insert_eye(
            &world, dim, 5000, stronghold::Y0 + 2, 5000, SpawnProtection::default(),
        ).is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn arrival_platform_is_restored() {
        let dir = std::env::temp_dir().join(format!("tsr-endplat-{}", rand::random::<u64>()));
        let world = World::open(WorldConfig { path: dir.clone(), ..WorldConfig::default() }).unwrap();
        assert!(ensure_arrival_platform(&world).is_empty(), "generated terrain already has it");
        world.set_block_sync_in(Dimension::End, 100, 48, 0, blocks::AIR).unwrap();
        let fixed = ensure_arrival_platform(&world);
        assert_eq!(fixed, vec![(100, 48, 0, blocks::OBSIDIAN)]);
        let _ = std::fs::remove_dir_all(dir);
    }
}
