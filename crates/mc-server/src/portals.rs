//! Nether portals: obsidian frame detection (2x3 up to 21x21 on X or Z axis),
//! lighting with flint & steel, frame-break portal removal, coordinate scaling
//! (8:1), destination portal search (16 blocks in Nether / 128 in Overworld),
//! fallback portal + obsidian platform generation, and standing-in-portal timer.

use std::collections::{HashSet, VecDeque};

use crate::{
    blocks, nether, terrain,
    spawn_protection::SpawnProtection,
    world::{Dimension, World, WorldError},
};

/// Item id of `minecraft:flint_and_steel` in 1.21.11 (`items.json`).
pub const ITEM_FLINT_AND_STEEL: u32 = 891;
/// Item id of `minecraft:fire_charge` in 1.21.11 (`items.json`).
pub const ITEM_FIRE_CHARGE: u32 = 1218;

pub const PORTAL_MIN_WIDTH: i32 = 2;
pub const PORTAL_MAX_WIDTH: i32 = 21;
pub const PORTAL_MIN_HEIGHT: i32 = 3;
pub const PORTAL_MAX_HEIGHT: i32 = 21;

pub const SURVIVAL_PORTAL_TICKS: u16 = 80;
pub const CREATIVE_PORTAL_TICKS: u16 = 1;

pub const NETHER_SEARCH_RADIUS: i32 = 16;
pub const OVERWORLD_SEARCH_RADIUS: i32 = 128;
const WORLD_BORDER_CLAMP: f64 = 29_999_984.0;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum PortalAxis {
    /// Portal width runs along X (constant Z). Block state `6816`.
    X,
    /// Portal width runs along Z (constant X). Block state `6817`.
    Z,
}

impl PortalAxis {
    pub const fn block_state(self) -> u32 {
        match self {
            Self::X => blocks::NETHER_PORTAL_X,
            Self::Z => blocks::NETHER_PORTAL_Z,
        }
    }

    pub const fn step(self) -> (i32, i32) {
        match self {
            Self::X => (1, 0),
            Self::Z => (0, 1),
        }
    }

    /// Horizontal offset perpendicular to the portal plane.
    pub const fn perp(self) -> (i32, i32) {
        match self {
            Self::X => (0, 1),
            Self::Z => (1, 0),
        }
    }
}

pub const fn is_portal_block(state: u32) -> bool {
    state == blocks::NETHER_PORTAL_X || state == blocks::NETHER_PORTAL_Z
}

pub const fn portal_axis(state: u32) -> Option<PortalAxis> {
    match state {
        blocks::NETHER_PORTAL_X => Some(PortalAxis::X),
        blocks::NETHER_PORTAL_Z => Some(PortalAxis::Z),
        _ => None,
    }
}

fn is_empty_for_portal(state: u32) -> bool {
    if state == blocks::AIR || state == blocks::FIRE {
        return true;
    }
    blocks::by_state(state)
        .is_some_and(|b| matches!(b.name, "air" | "cave_air" | "void_air" | "fire" | "soul_fire"))
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PortalFrame {
    /// Bottom-most, lowest-coordinate interior block of the portal.
    pub origin: (i32, i32, i32),
    pub axis: PortalAxis,
    pub width: i32,
    pub height: i32,
}

impl PortalFrame {
    pub fn interior_positions(self) -> Vec<(i32, i32, i32)> {
        let (ax, az) = self.axis.step();
        let mut out = Vec::with_capacity((self.width * self.height) as usize);
        for dy in 0..self.height {
            for dw in 0..self.width {
                out.push((
                    self.origin.0 + ax * dw,
                    self.origin.1 + dy,
                    self.origin.2 + az * dw,
                ));
            }
        }
        out
    }
}

/// Detects a valid obsidian portal frame containing `start` (interior width
/// `2..=21`, height `3..=21`) along either X or Z axis. Corners are optional.
pub fn detect_portal_frame(
    get_block: impl Fn(i32, i32, i32) -> u32,
    start: (i32, i32, i32),
) -> Option<PortalFrame> {
    if !is_empty_for_portal(get_block(start.0, start.1, start.2)) {
        return None;
    }
    detect_portal_frame_axis(&get_block, start, PortalAxis::X)
        .or_else(|| detect_portal_frame_axis(&get_block, start, PortalAxis::Z))
}

fn detect_portal_frame_axis(
    get_block: &dyn Fn(i32, i32, i32) -> u32,
    start: (i32, i32, i32),
    axis: PortalAxis,
) -> Option<PortalFrame> {
    let (ax, az) = axis.step();

    // 1. Walk downward to the bottom interior row sitting on obsidian.
    let mut bottom_y = start.1;
    let mut steps = 0;
    while steps < PORTAL_MAX_HEIGHT && is_empty_for_portal(get_block(start.0, bottom_y - 1, start.2)) {
        bottom_y -= 1;
        steps += 1;
    }
    if get_block(start.0, bottom_y - 1, start.2) != blocks::OBSIDIAN {
        return None;
    }

    // 2. Walk in -axis direction to find the left obsidian pillar.
    let (mut ox, mut oz) = (start.0, start.2);
    let mut left_steps = 0;
    while left_steps < PORTAL_MAX_WIDTH
        && is_empty_for_portal(get_block(ox - ax, bottom_y, oz - az))
    {
        ox -= ax;
        oz -= az;
        left_steps += 1;
    }
    if get_block(ox - ax, bottom_y, oz - az) != blocks::OBSIDIAN {
        return None;
    }

    // 3. Measure width along +axis while bottom frame is obsidian.
    let mut width = 0;
    while width < PORTAL_MAX_WIDTH {
        let (x, z) = (ox + ax * width, oz + az * width);
        let state = get_block(x, bottom_y, z);
        if state == blocks::OBSIDIAN {
            break;
        }
        if !is_empty_for_portal(state) || get_block(x, bottom_y - 1, z) != blocks::OBSIDIAN {
            return None;
        }
        width += 1;
    }
    if !(PORTAL_MIN_WIDTH..=PORTAL_MAX_WIDTH).contains(&width) {
        return None;
    }
    if get_block(ox + ax * width, bottom_y, oz + az * width) != blocks::OBSIDIAN {
        return None;
    }

    // 4. Scan rows upward until hitting a full obsidian top bar.
    let mut height = 0;
    while height <= PORTAL_MAX_HEIGHT {
        let y = bottom_y + height;
        let all_obsidian = (0..width).all(|dw| {
            get_block(ox + ax * dw, y, oz + az * dw) == blocks::OBSIDIAN
        });
        if all_obsidian {
            break;
        }
        if height == PORTAL_MAX_HEIGHT {
            return None;
        }
        // Left and right pillars must be obsidian on every interior row.
        if get_block(ox - ax, y, oz - az) != blocks::OBSIDIAN
            || get_block(ox + ax * width, y, oz + az * width) != blocks::OBSIDIAN
        {
            return None;
        }
        for dw in 0..width {
            if !is_empty_for_portal(get_block(ox + ax * dw, y, oz + az * dw)) {
                return None;
            }
        }
        height += 1;
    }

    if !(PORTAL_MIN_HEIGHT..=PORTAL_MAX_HEIGHT).contains(&height) {
        return None;
    }

    Some(PortalFrame {
        origin: (ox, bottom_y, oz),
        axis,
        width,
        height,
    })
}

/// Attempts to light a Nether portal containing `target` in `dim`.
/// Returns all placed `(x, y, z, portal_state)` blocks when a valid frame was lit.
fn try_light_portal(
    world: &World,
    dim: Dimension,
    target: (i32, i32, i32),
    protection: SpawnProtection,
) -> Result<Option<(PortalAxis, Vec<(i32, i32, i32, u32)>)>, WorldError> {
    let frame = detect_portal_frame(
        |x, y, z| world.block_state_sync_in(dim, x, y, z).unwrap_or(blocks::AIR),
        target,
    );
    let Some(frame) = frame else {
        return Ok(None);
    };
    let interior = frame.interior_positions();
    if interior.iter().any(|&pos| protection.contains(pos)) {
        return Ok(Some((frame.axis, Vec::new())));
    }
    let state = frame.axis.block_state();
    let mut changes = Vec::new();
    for (x, y, z) in interior {
        world.set_block_sync_in(dim, x, y, z, state)?;
        changes.push((x, y, z, state));
    }
    Ok(Some((frame.axis, changes)))
}

/// Uses flint and steel (or fire charge) at `target`: lights a Nether portal if
/// `target` is inside a valid obsidian frame, otherwise places fire on top of a solid block.
pub fn use_igniter(
    world: &World,
    dim: Dimension,
    target: (i32, i32, i32),
    protection: SpawnProtection,
) -> Result<(bool, Vec<(i32, i32, i32, u32)>), WorldError> {
    if !(dim.min_y()..dim.max_y()).contains(&target.1) || protection.contains(target) {
        return Ok((false, Vec::new()));
    }
    if let Some((_axis, changes)) = try_light_portal(world, dim, target, protection)? {
        return Ok((!changes.is_empty(), changes));
    }
    // Fire (or soul fire on soul sand / soil) with faces set from flammable neighbors.
    if let Some(fire) = crate::fire::ignition_state(world, dim, target) {
        world.set_block_sync_in(dim, target.0, target.1, target.2, fire)?;
        return Ok((false, vec![(target.0, target.1, target.2, fire)]));
    }
    Ok((false, Vec::new()))
}

/// After a block at `(x, y, z)` (previously `old_state`) is broken, removes any
/// Nether portal whose frame or interior was compromised.
/// Breaking a corner obsidian block or an out-of-plane block leaves the portal intact.
pub fn cleanup_broken_portals(
    world: &World,
    dim: Dimension,
    x: i32,
    y: i32,
    z: i32,
    old_state: u32,
) -> Vec<(i32, i32, i32, u32)> {
    const DIRS: [(i32, i32, i32); 6] = [
        (1, 0, 0),
        (-1, 0, 0),
        (0, 1, 0),
        (0, -1, 0),
        (0, 0, 1),
        (0, 0, -1),
    ];
    let mut seeds: Vec<((i32, i32, i32), PortalAxis)> = Vec::new();
    for (dx, dy, dz) in DIRS {
        let (nx, ny, nz) = (x + dx, y + dy, z + dz);
        let Ok(state) = world.block_state_sync_in(dim, nx, ny, nz) else {
            continue;
        };
        let Some(axis) = portal_axis(state) else {
            continue;
        };
        // Broken block must lie in the portal's plane (frame edge or interior),
        // or the broken block itself was a portal block of the same axis.
        let in_plane = match axis {
            PortalAxis::X => dz == 0,
            PortalAxis::Z => dx == 0,
        };
        if in_plane || portal_axis(old_state) == Some(axis) {
            seeds.push(((nx, ny, nz), axis));
        }
    }

    let mut removed = Vec::new();
    let mut visited: HashSet<(i32, i32, i32)> = HashSet::new();
    for (seed, axis) in seeds {
        if !visited.insert(seed) {
            continue;
        }
        let target_state = axis.block_state();
        let (ax, az) = axis.step();
        let plane_dirs = [(ax, 0, az), (-ax, 0, -az), (0, 1, 0), (0, -1, 0)];
        let mut queue = VecDeque::new();
        queue.push_back(seed);
        while let Some((px, py, pz)) = queue.pop_front() {
            if world.block_state_sync_in(dim, px, py, pz).ok() != Some(target_state) {
                continue;
            }
            if world.set_block_sync_in(dim, px, py, pz, blocks::AIR).is_ok() {
                removed.push((px, py, pz, blocks::AIR));
            }
            for (dx, dy, dz) in plane_dirs {
                let next = (px + dx, py + dy, pz + dz);
                if visited.insert(next) {
                    queue.push_back(next);
                }
            }
        }
    }
    removed
}

// ---------------------------------------------------------------------------
// Coordinate scaling, portal search, and destination portal creation
// ---------------------------------------------------------------------------

/// Scales `(x, z)` between Overworld and Nether (`x/8, z/8` to Nether, `x*8, z*8` back).
pub fn scale_coords(from: Dimension, x: f64, z: f64) -> (Dimension, f64, f64) {
    let (to, sx, sz) = match from {
        Dimension::Overworld => (Dimension::Nether, x / 8.0, z / 8.0),
        Dimension::Nether => (Dimension::Overworld, x * 8.0, z * 8.0),
        Dimension::End => (Dimension::Overworld, x, z),
    };
    (
        to,
        sx.clamp(-WORLD_BORDER_CLAMP, WORLD_BORDER_CLAMP),
        sz.clamp(-WORLD_BORDER_CLAMP, WORLD_BORDER_CLAMP),
    )
}

pub const fn search_radius_for(dest: Dimension) -> i32 {
    match dest {
        Dimension::Nether => NETHER_SEARCH_RADIUS,
        Dimension::Overworld | Dimension::End => OVERWORLD_SEARCH_RADIUS,
    }
}

/// Searches for an existing `nether_portal` block in `dest_dim` within vanilla
/// search radius (16 blocks in Nether, 128 blocks in Overworld) of `(tx, ty, tz)`.
/// Returns the standing arrival position `[x, y, z]` at the bottom of the closest portal.
pub fn find_existing_portal(
    world: &World,
    dest_dim: Dimension,
    target_x: i32,
    target_y: i32,
    target_z: i32,
) -> Option<[f64; 3]> {
    let radius = search_radius_for(dest_dim);
    let matches =
        world.find_modified_blocks_in_radius(dest_dim, target_x, target_z, radius, is_portal_block);
    if matches.is_empty() {
        return None;
    }
    let best = matches
        .into_iter()
        .min_by_key(|&(px, py, pz, _)| {
            let dx = i64::from(px - target_x);
            let dy = i64::from(py - target_y);
            let dz = i64::from(pz - target_z);
            (dx * dx + dy * dy + dz * dz, py)
        })?;
    // Walk down to the lowest portal block in this column so the player stands on the obsidian base.
    let (px, mut bottom_y, pz, state) = best;
    while bottom_y > dest_dim.min_y()
        && world.block_state_sync_in(dest_dim, px, bottom_y - 1, pz).ok() == Some(state)
    {
        bottom_y -= 1;
    }
    Some([f64::from(px) + 0.5, f64::from(bottom_y), f64::from(pz) + 0.5])
}

/// Builds a standard 4x5 obsidian portal (2x3 interior) at `(ox, base_y, oz)`
/// with a small obsidian platform on both sides and clear headroom.
pub fn build_portal_with_platform(
    world: &World,
    dim: Dimension,
    ox: i32,
    base_y: i32,
    oz: i32,
    axis: PortalAxis,
) -> Result<([f64; 3], Vec<(i32, i32, i32, u32)>), WorldError> {
    let (ax, az) = axis.step();
    let (px, pz) = axis.perp();
    let portal_state = axis.block_state();
    let mut changes = Vec::new();

    // 1. Small obsidian platform on both sides of the portal + clear 3-high air space.
    for side in [-1, 1] {
        for dw in 0..2 {
            let x = ox + ax * dw + px * side;
            let z = oz + az * dw + pz * side;
            world.set_block_sync_in(dim, x, base_y - 1, z, blocks::OBSIDIAN)?;
            changes.push((x, base_y - 1, z, blocks::OBSIDIAN));
            for dy in 0..3 {
                world.set_block_sync_in(dim, x, base_y + dy, z, blocks::AIR)?;
                changes.push((x, base_y + dy, z, blocks::AIR));
            }
        }
    }

    // 2. Obsidian frame: bottom (dy = -1), top (dy = 3), left (dw = -1), right (dw = 2).
    for dw in -1..=2 {
        for dy in -1..=3 {
            let x = ox + ax * dw;
            let y = base_y + dy;
            let z = oz + az * dw;
            let is_border = dw == -1 || dw == 2 || dy == -1 || dy == 3;
            let state = if is_border { blocks::OBSIDIAN } else { portal_state };
            world.set_block_sync_in(dim, x, y, z, state)?;
            changes.push((x, y, z, state));
        }
    }

    let arrival = [
        f64::from(ox) + 0.5 * f64::from(ax) + 0.5,
        f64::from(base_y),
        f64::from(oz) + 0.5 * f64::from(az) + 0.5,
    ];
    Ok((arrival, changes))
}

fn is_valid_portal_site(
    world: &World,
    dim: Dimension,
    ox: i32,
    base_y: i32,
    oz: i32,
    axis: PortalAxis,
) -> bool {
    if base_y <= dim.min_y() + 1 || base_y + 4 >= dim.max_y() {
        return false;
    }
    let (ax, az) = axis.step();
    let (px, pz) = axis.perp();
    // Solid non-fluid floor under the portal base.
    for dw in -1..=2 {
        let floor = world
            .block_state_sync_in(dim, ox + ax * dw, base_y - 1, oz + az * dw)
            .unwrap_or(blocks::AIR);
        if !blocks::is_solid(floor) {
            return false;
        }
    }
    // Clear non-solid, non-lava space for the interior and one block on each side.
    for side in -1..=1 {
        for dw in 0..2 {
            for dy in 0..3 {
                let s = world
                    .block_state_sync_in(
                        dim,
                        ox + ax * dw + px * side,
                        base_y + dy,
                        oz + az * dw + pz * side,
                    )
                    .unwrap_or(blocks::STONE);
                if blocks::is_solid(s)
                    || (blocks::LAVA..=blocks::LAVA + 15).contains(&s)
                    || (blocks::WATER..=blocks::WATER + 15).contains(&s)
                {
                    return false;
                }
            }
        }
    }
    true
}

fn find_safe_build_origin(
    world: &World,
    dim: Dimension,
    tx: i32,
    ty: i32,
    tz: i32,
    axis: PortalAxis,
) -> (i32, i32, i32) {
    match dim {
        Dimension::Nether => {
            let preferred_y = ty.clamp(nether::LAVA_SEA_Y + 2, nether::LOGICAL_HEIGHT - 10);
            for r in 0..=16_i32 {
                for dz in -r..=r {
                    for dx in -r..=r {
                        if r > 0 && dx.abs() != r && dz.abs() != r {
                            continue;
                        }
                        let (cx, cz) = (tx + dx, tz + dz);
                        // Scan outward from preferred_y within 33..=118.
                        for offset in 0..=85_i32 {
                            for sign in [1, -1] {
                                if offset == 0 && sign == -1 {
                                    continue;
                                }
                                let y = preferred_y + offset * sign;
                                if !(nether::LAVA_SEA_Y + 2..=nether::LOGICAL_HEIGHT - 10)
                                    .contains(&y)
                                {
                                    continue;
                                }
                                if is_valid_portal_site(world, dim, cx, y, cz, axis) {
                                    return (cx, y, cz);
                                }
                            }
                        }
                    }
                }
            }
            (tx, preferred_y.clamp(36, 108), tz)
        }
        Dimension::Overworld | Dimension::End => {
            for r in 0..=16_i32 {
                for dz in -r..=r {
                    for dx in -r..=r {
                        if r > 0 && dx.abs() != r && dz.abs() != r {
                            continue;
                        }
                        let (cx, cz) = (tx + dx, tz + dz);
                        let top = world.with_generation_seed(|| terrain::column(cx, cz).height);
                        let y = (top + 1).clamp(terrain::SEA_LEVEL + 1, 250);
                        if is_valid_portal_site(world, dim, cx, y, cz, axis) {
                            return (cx, y, cz);
                        }
                    }
                }
            }
            let top = world.with_generation_seed(|| terrain::column(tx, tz).height);
            let fallback_y = top.max(terrain::SEA_LEVEL).clamp(64, 240) + 1;
            (tx, fallback_y, tz)
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PortalDestination {
    pub dimension: Dimension,
    pub pos: [f64; 3],
    pub created_blocks: Vec<(i32, i32, i32, u32)>,
}

/// Resolves the destination dimension and arrival position when a player enters
/// a portal at `(x, y, z)` in `from_dim`, reusing an existing portal within
/// search radius or creating a new portal with an obsidian platform.
pub fn resolve_or_create_destination(
    world: &World,
    from_dim: Dimension,
    x: f64,
    y: f64,
    z: f64,
    entry_axis: PortalAxis,
) -> Result<PortalDestination, WorldError> {
    let (dest_dim, sx, sz) = scale_coords(from_dim, x, z);
    let target_x = sx.floor() as i32;
    let target_z = sz.floor() as i32;
    let target_y = match dest_dim {
        Dimension::Nether => (y.floor() as i32).clamp(nether::LAVA_SEA_Y + 2, 118),
        Dimension::Overworld | Dimension::End => (y.floor() as i32).clamp(terrain::MIN_Y + 5, 310),
    };

    if let Some(pos) = find_existing_portal(world, dest_dim, target_x, target_y, target_z) {
        return Ok(PortalDestination {
            dimension: dest_dim,
            pos,
            created_blocks: Vec::new(),
        });
    }

    let (ox, base_y, oz) =
        find_safe_build_origin(world, dest_dim, target_x, target_y, target_z, entry_axis);
    let (pos, created_blocks) =
        build_portal_with_platform(world, dest_dim, ox, base_y, oz, entry_axis)?;
    Ok(PortalDestination {
        dimension: dest_dim,
        pos,
        created_blocks,
    })
}

// ---------------------------------------------------------------------------
// Per-connection portal standing tracker
// ---------------------------------------------------------------------------

/// Checks whether a player standing at `(x, y, z)` overlaps a `nether_portal` block.
pub fn player_in_portal(
    world: &World,
    dim: Dimension,
    x: f64,
    y: f64,
    z: f64,
) -> Option<PortalAxis> {
    let x0 = (x - 0.25).floor() as i32;
    let x1 = (x + 0.25).floor() as i32;
    let y0 = (y + 0.05).floor() as i32;
    let y1 = (y + 1.75).floor() as i32;
    let z0 = (z - 0.25).floor() as i32;
    let z1 = (z + 0.25).floor() as i32;
    for by in y0..=y1 {
        if !(dim.min_y()..dim.max_y()).contains(&by) {
            continue;
        }
        for bz in z0..=z1 {
            for bx in x0..=x1 {
                if let Ok(state) = world.block_state_sync_in(dim, bx, by, bz) {
                    if let Some(axis) = portal_axis(state) {
                        return Some(axis);
                    }
                }
            }
        }
    }
    None
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PortalTracker {
    pub ticks_in_portal: u16,
    /// Prevents immediate ping-pong after arriving in a destination portal until
    /// the player steps out of the portal blocks.
    pub must_leave_portal: bool,
}

impl PortalTracker {
    /// Advances one 50 ms tick. Returns `Some(axis)` on the tick the player
    /// should transfer to the opposite dimension (80 ticks in survival, 1 in creative).
    pub fn tick(&mut self, inside: Option<PortalAxis>, game_mode: u8) -> Option<PortalAxis> {
        let Some(axis) = inside else {
            self.ticks_in_portal = 0;
            self.must_leave_portal = false;
            return None;
        };
        if self.must_leave_portal {
            return None;
        }
        self.ticks_in_portal = self.ticks_in_portal.saturating_add(1);
        let threshold = if game_mode == 1 {
            CREATIVE_PORTAL_TICKS
        } else {
            SURVIVAL_PORTAL_TICKS
        };
        if self.ticks_in_portal >= threshold {
            self.ticks_in_portal = 0;
            self.must_leave_portal = true;
            return Some(axis);
        }
        None
    }

    pub fn reset(&mut self) {
        self.ticks_in_portal = 0;
        self.must_leave_portal = false;
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::config::WorldConfig;

    fn test_world() -> (World, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("rustmc-portals-{}", rand::random::<u64>()));
        let world = World::open(WorldConfig {
            path: dir.clone(),
            ..WorldConfig::default()
        })
        .unwrap();
        (world, dir)
    }

    fn build_frame_map(
        width: i32,
        height: i32,
        axis: PortalAxis,
        include_corners: bool,
    ) -> HashMap<(i32, i32, i32), u32> {
        let mut map = HashMap::new();
        let (ax, az) = axis.step();
        for dw in -1..=width {
            for dy in -1..=height {
                let is_corner = (dw == -1 || dw == width) && (dy == -1 || dy == height);
                if is_corner && !include_corners {
                    continue;
                }
                let is_border = dw == -1 || dw == width || dy == -1 || dy == height;
                if is_border {
                    map.insert((10 + ax * dw, 70 + dy, 20 + az * dw), blocks::OBSIDIAN);
                }
            }
        }
        map
    }

    #[test]
    fn detects_portal_frames_from_2x3_up_to_21x21_on_both_axes() {
        for axis in [PortalAxis::X, PortalAxis::Z] {
            for &(w, h) in &[(2, 3), (4, 5), (21, 21), (2, 21), (21, 3)] {
                let map = build_frame_map(w, h, axis, false); // corners omitted
                let frame = detect_portal_frame(
                    |x, y, z| map.get(&(x, y, z)).copied().unwrap_or(blocks::AIR),
                    (10, 70, 20),
                )
                .unwrap_or_else(|| panic!("expected {w}x{h} on {axis:?}"));
                assert_eq!(frame.axis, axis);
                assert_eq!(frame.width, w);
                assert_eq!(frame.height, h);
                assert_eq!(frame.origin, (10, 70, 20));
                assert_eq!(frame.interior_positions().len(), (w * h) as usize);
            }
        }

        // Invalid sizes: too small (1x3, 2x2) or too large (22x3, 2x22).
        for &(w, h) in &[(1, 3), (2, 2), (22, 3), (2, 22)] {
            let map = build_frame_map(w, h, PortalAxis::X, true);
            assert!(
                detect_portal_frame(
                    |x, y, z| map.get(&(x, y, z)).copied().unwrap_or(blocks::AIR),
                    (10, 70, 20),
                )
                .is_none(),
                "{w}x{h} must be rejected"
            );
        }

        // Missing a top frame block invalidates the frame.
        let mut broken = build_frame_map(2, 3, PortalAxis::X, true);
        broken.remove(&(10, 73, 20));
        assert!(detect_portal_frame(
            |x, y, z| broken.get(&(x, y, z)).copied().unwrap_or(blocks::AIR),
            (10, 70, 20),
        )
        .is_none());
    }

    #[test]
    fn lighting_and_breaking_frame_block_removes_portal_while_corner_break_keeps_it() {
        let (world, dir) = test_world();
        // Build a 2x3 obsidian frame on Z axis at (5, 80, 5) with corners.
        for dz in -1..=2 {
            for dy in -1..=3 {
                let is_border = dz == -1 || dz == 2 || dy == -1 || dy == 3;
                let state = if is_border { blocks::OBSIDIAN } else { blocks::AIR };
                world.set_block_sync(5, 80 + dy, 5 + dz, state).unwrap();
            }
        }
        let (axis, lit) = try_light_portal(
            &world, Dimension::Overworld, (5, 80, 5), SpawnProtection::default(),
        )
            .unwrap()
            .expect("portal lit");
        assert_eq!(axis, PortalAxis::Z);
        assert_eq!(lit.len(), 6);
        assert_eq!(world.block_state_sync(5, 80, 5).unwrap(), blocks::NETHER_PORTAL_Z);
        assert_eq!(world.block_state_sync(5, 82, 6).unwrap(), blocks::NETHER_PORTAL_Z);

        // Breaking a corner obsidian block does NOT remove the portal.
        world.set_block_sync(5, 79, 4, blocks::AIR).unwrap();
        let removed_corner = cleanup_broken_portals(&world, Dimension::Overworld, 5, 79, 4, blocks::OBSIDIAN);
        assert!(removed_corner.is_empty());
        assert_eq!(world.block_state_sync(5, 80, 5).unwrap(), blocks::NETHER_PORTAL_Z);

        // Breaking a side frame obsidian block removes all 6 portal blocks.
        world.set_block_sync(5, 81, 4, blocks::AIR).unwrap();
        let removed = cleanup_broken_portals(&world, Dimension::Overworld, 5, 81, 4, blocks::OBSIDIAN);
        assert_eq!(removed.len(), 6);
        assert_eq!(world.block_state_sync(5, 80, 5).unwrap(), blocks::AIR);
        assert_eq!(world.block_state_sync(5, 82, 6).unwrap(), blocks::AIR);

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn coordinate_scaling_matches_eight_to_one() {
        assert_eq!(scale_coords(Dimension::Overworld, 80.0, -160.0), (Dimension::Nether, 10.0, -20.0));
        assert_eq!(scale_coords(Dimension::Nether, 10.0, -20.0), (Dimension::Overworld, 80.0, -160.0));
        let (dim, sx, _) = scale_coords(Dimension::Nether, 10_000_000.0, 0.0);
        assert_eq!(dim, Dimension::Overworld);
        assert_eq!(sx, WORLD_BORDER_CLAMP);
    }

    #[test]
    fn portal_search_reuses_within_radius_and_builds_with_platform_otherwise() {
        let (world, dir) = test_world();

        // No portal in Nether near (10, 64, 10) -> builds one with an obsidian platform.
        let dest = resolve_or_create_destination(
            &world,
            Dimension::Overworld,
            80.0,
            64.0,
            80.0,
            PortalAxis::X,
        )
        .unwrap();
        assert_eq!(dest.dimension, Dimension::Nether);
        assert!(!dest.created_blocks.is_empty());
        let px = dest.pos[0].floor() as i32;
        let py = dest.pos[1].floor() as i32;
        let pz = dest.pos[2].floor() as i32;
        assert!(is_portal_block(
            world.block_state_sync_in(Dimension::Nether, px, py, pz).unwrap()
        ));
        assert_eq!(
            world.block_state_sync_in(Dimension::Nether, px, py - 1, pz).unwrap(),
            blocks::OBSIDIAN
        );
        // Platform on both sides of the portal.
        assert_eq!(
            world.block_state_sync_in(Dimension::Nether, px, py - 1, pz - 1).unwrap(),
            blocks::OBSIDIAN
        );
        assert_eq!(
            world.block_state_sync_in(Dimension::Nether, px, py - 1, pz + 1).unwrap(),
            blocks::OBSIDIAN
        );

        // Entering from a nearby overworld spot (within 16 nether blocks) reuses the existing portal.
        let reused = resolve_or_create_destination(
            &world,
            Dimension::Overworld,
            80.0 + 40.0, // +5 nether blocks
            64.0,
            80.0,
            PortalAxis::X,
        )
        .unwrap();
        assert!(reused.created_blocks.is_empty(), "should reuse existing portal");
        assert!((reused.pos[0] - dest.pos[0]).abs() <= 2.0);
        assert_eq!(reused.pos[1], dest.pos[1]);

        // Returning from Nether searches 128 blocks in Overworld.
        build_portal_with_platform(&world, Dimension::Overworld, 180, 70, 80, PortalAxis::X).unwrap();
        let back = resolve_or_create_destination(
            &world,
            Dimension::Nether,
            10.0, // scales to x = 80 (100 blocks from x = 180, within 128)
            64.0,
            10.0,
            PortalAxis::X,
        )
        .unwrap();
        assert_eq!(back.dimension, Dimension::Overworld);
        assert!(back.created_blocks.is_empty(), "should reuse overworld portal within 128 blocks");
        assert!((back.pos[0] - 180.5).abs() <= 2.0);

        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn portal_tracker_respects_survival_80_ticks_creative_1_tick_and_leave_guard() {
        let mut tracker = PortalTracker::default();
        // Survival: 79 ticks do not trigger; 80th tick triggers.
        for _ in 0..79 {
            assert_eq!(tracker.tick(Some(PortalAxis::X), 0), None);
        }
        assert_eq!(tracker.tick(Some(PortalAxis::X), 0), Some(PortalAxis::X));
        // Staying in destination portal does not re-trigger.
        for _ in 0..100 {
            assert_eq!(tracker.tick(Some(PortalAxis::X), 0), None);
        }
        // Stepping out clears guard; creative triggers in 1 tick.
        assert_eq!(tracker.tick(None, 1), None);
        assert_eq!(tracker.tick(Some(PortalAxis::Z), 1), Some(PortalAxis::Z));
    }
}
