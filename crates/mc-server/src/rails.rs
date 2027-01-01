//! Rails: block-state decoding, vanilla rail shape placement (`RailState`),
//! powered-rail propagation and the legacy (non-experimental) minecart
//! physics of 1.21.11 (`OldMinecartBehavior`), as pure functions over a block
//! getter so they can be unit-tested without a world.
//!
//! Exact: shape selection/connection (`RailState.place/connectTo`), powered
//! rail search depth 8 in both directions, slope gain 1/128, boost 0.06,
//! halting 0.5x / stop below 0.03, max speed 0.4 (0.2 in water, furnace 0.2),
//! occupied slowdown 0.997 (0.96 empty), furnace push. Approximated: player
//! input push while seated, lava/portal effects, fall damage.

use std::{
    collections::HashMap,
    sync::OnceLock,
};

use crate::blocks;

pub type Pos = (i32, i32, i32);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RailKind {
    Plain,
    Powered,
    Detector,
    Activator,
}

impl RailKind {
    /// Straight-only rails cannot form curves.
    pub fn straight(self) -> bool {
        self != RailKind::Plain
    }

    pub fn block_name(self) -> &'static str {
        match self {
            RailKind::Plain => "rail",
            RailKind::Powered => "powered_rail",
            RailKind::Detector => "detector_rail",
            RailKind::Activator => "activator_rail",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Shape {
    NorthSouth,
    EastWest,
    AscendingEast,
    AscendingWest,
    AscendingNorth,
    AscendingSouth,
    SouthEast,
    SouthWest,
    NorthWest,
    NorthEast,
}

impl Shape {
    pub const ALL: [Shape; 10] = [
        Shape::NorthSouth,
        Shape::EastWest,
        Shape::AscendingEast,
        Shape::AscendingWest,
        Shape::AscendingNorth,
        Shape::AscendingSouth,
        Shape::SouthEast,
        Shape::SouthWest,
        Shape::NorthWest,
        Shape::NorthEast,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Shape::NorthSouth => "north_south",
            Shape::EastWest => "east_west",
            Shape::AscendingEast => "ascending_east",
            Shape::AscendingWest => "ascending_west",
            Shape::AscendingNorth => "ascending_north",
            Shape::AscendingSouth => "ascending_south",
            Shape::SouthEast => "south_east",
            Shape::SouthWest => "south_west",
            Shape::NorthWest => "north_west",
            Shape::NorthEast => "north_east",
        }
    }

    pub fn parse(name: &str) -> Option<Shape> {
        Shape::ALL.into_iter().find(|s| s.name() == name)
    }

    pub fn is_ascending(self) -> bool {
        matches!(
            self,
            Shape::AscendingEast | Shape::AscendingWest | Shape::AscendingNorth | Shape::AscendingSouth
        )
    }

    pub fn is_curve(self) -> bool {
        matches!(self, Shape::SouthEast | Shape::SouthWest | Shape::NorthWest | Shape::NorthEast)
    }

    /// Vanilla `AbstractMinecart.EXITS`: the two rail ends (x, y, z offsets;
    /// y is +1 for the raised end of a slope).
    pub fn exits(self) -> ([i32; 3], [i32; 3]) {
        match self {
            Shape::NorthSouth => ([0, 0, -1], [0, 0, 1]),
            Shape::EastWest => ([-1, 0, 0], [1, 0, 0]),
            Shape::AscendingEast => ([-1, 0, 0], [1, 1, 0]),
            Shape::AscendingWest => ([-1, 1, 0], [1, 0, 0]),
            Shape::AscendingNorth => ([0, 1, -1], [0, 0, 1]),
            Shape::AscendingSouth => ([0, 0, -1], [0, 1, 1]),
            Shape::SouthEast => ([0, 0, 1], [1, 0, 0]),
            Shape::SouthWest => ([0, 0, 1], [-1, 0, 0]),
            Shape::NorthWest => ([0, 0, -1], [-1, 0, 0]),
            Shape::NorthEast => ([0, 0, -1], [1, 0, 0]),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RailInfo {
    pub kind: RailKind,
    pub shape: Shape,
    pub powered: bool,
}

fn table() -> &'static HashMap<u32, RailInfo> {
    static TABLE: OnceLock<HashMap<u32, RailInfo>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut map = HashMap::new();
        for kind in [RailKind::Plain, RailKind::Powered, RailKind::Detector, RailKind::Activator] {
            let Some(def) = blocks::by_name(kind.block_name()) else { continue };
            for state in def.min_state..=def.max_state {
                let Some(shape) = def.prop_value(state, "shape").and_then(Shape::parse) else { continue };
                let powered = def.prop_value(state, "powered") == Some("true");
                map.insert(state, RailInfo { kind, shape, powered });
            }
        }
        map
    })
}

pub fn info(state: u32) -> Option<RailInfo> {
    table().get(&state).copied()
}

pub fn is_rail(state: u32) -> bool {
    table().contains_key(&state)
}

pub fn with_shape(state: u32, shape: Shape) -> u32 {
    blocks::by_state(state).map_or(state, |d| d.with_prop(state, "shape", shape.name()))
}

pub fn with_powered(state: u32, powered: bool) -> u32 {
    blocks::by_state(state).map_or(state, |d| d.with_prop(state, "powered", if powered { "true" } else { "false" }))
}

/// Block state of `kind` with `shape` (default otherwise, unpowered).
pub fn state_of(kind: RailKind, shape: Shape, powered: bool) -> u32 {
    let Some(def) = blocks::by_name(kind.block_name()) else { return 0 };
    let mut props: Vec<(&str, &str)> = vec![("shape", shape.name())];
    if kind != RailKind::Plain {
        props.push(("powered", if powered { "true" } else { "false" }));
    }
    def.state_with(&props)
}

fn add(p: Pos, d: [i32; 3]) -> Pos {
    (p.0 + d[0], p.1 + d[1], p.2 + d[2])
}

// ---------------------------------------------------------------------------
// Placement (vanilla RailState)
// ---------------------------------------------------------------------------

/// Block getter plus pending writes.
pub struct Grid<'a> {
    base: &'a dyn Fn(Pos) -> u32,
    overlay: HashMap<Pos, u32>,
}

impl<'a> Grid<'a> {
    pub fn new(base: &'a dyn Fn(Pos) -> u32) -> Self {
        Self { base, overlay: HashMap::new() }
    }

    pub fn at(&self, p: Pos) -> u32 {
        self.overlay.get(&p).copied().unwrap_or_else(|| (self.base)(p))
    }

    fn set(&mut self, p: Pos, state: u32) {
        self.overlay.insert(p, state);
    }

    /// Positions whose state differs from the base.
    pub fn changes(&self) -> Vec<(Pos, u32)> {
        let mut out: Vec<(Pos, u32)> = self
            .overlay
            .iter()
            .filter(|(p, s)| (self.base)(**p) != **s)
            .map(|(p, s)| (*p, *s))
            .collect();
        out.sort_unstable();
        out
    }
}

#[derive(Clone, Debug)]
struct RailState {
    pos: Pos,
    state: u32,
    kind: RailKind,
    connections: Vec<Pos>,
}

fn connections_for(pos: Pos, shape: Shape) -> Vec<Pos> {
    let (a, b) = shape.exits();
    // Vanilla lists the horizontal neighbours; raised ends are the neighbour one block up.
    vec![add(pos, a), add(pos, b)]
}

fn rail_at(grid: &Grid, pos: Pos) -> bool {
    is_rail(grid.at(pos))
}

fn has_rail(grid: &Grid, pos: Pos) -> bool {
    rail_at(grid, pos) || rail_at(grid, (pos.0, pos.1 + 1, pos.2)) || rail_at(grid, (pos.0, pos.1 - 1, pos.2))
}

fn get_rail(grid: &Grid, pos: Pos) -> Option<RailState> {
    for p in [pos, (pos.0, pos.1 + 1, pos.2), (pos.0, pos.1 - 1, pos.2)] {
        if let Some(rail) = RailState::at(grid, p) {
            return Some(rail);
        }
    }
    None
}

impl RailState {
    fn at(grid: &Grid, pos: Pos) -> Option<RailState> {
        let state = grid.at(pos);
        let info = info(state)?;
        Some(RailState { pos, state, kind: info.kind, connections: connections_for(pos, info.shape) })
    }

    fn shape(&self) -> Shape {
        info(self.state).map_or(Shape::NorthSouth, |i| i.shape)
    }

    fn has_connection(&self, p: Pos) -> bool {
        self.connections.iter().any(|c| c.0 == p.0 && c.2 == p.2)
    }

    fn connects_to(&self, other: &RailState) -> bool {
        self.has_connection(other.pos)
    }

    fn remove_soft_connections(&mut self, grid: &Grid) {
        let mut kept = Vec::new();
        for c in &self.connections {
            if let Some(rail) = get_rail(grid, *c) {
                if rail.connects_to(self) {
                    kept.push(rail.pos);
                }
            }
        }
        self.connections = kept;
    }

    fn count_potential_connections(&self, grid: &Grid) -> usize {
        let p = self.pos;
        [(0, -1), (0, 1), (-1, 0), (1, 0)]
            .iter()
            .filter(|(dx, dz)| has_rail(grid, (p.0 + dx, p.1, p.2 + dz)))
            .count()
    }

    fn can_connect_to(&self, other: &RailState) -> bool {
        self.connects_to(other) || self.connections.len() != 2
    }

    fn has_neighbor_rail(&self, grid: &Grid, pos: Pos) -> bool {
        let Some(mut neighbor) = get_rail(grid, pos) else { return false };
        neighbor.remove_soft_connections(grid);
        neighbor.can_connect_to(self)
    }

    fn apply_slopes(grid: &Grid, p: Pos, mut shape: Option<Shape>) -> Option<Shape> {
        let (north, south, west, east) = ((p.0, p.1, p.2 - 1), (p.0, p.1, p.2 + 1), (p.0 - 1, p.1, p.2), (p.0 + 1, p.1, p.2));
        let up = |q: Pos| (q.0, q.1 + 1, q.2);
        if shape == Some(Shape::NorthSouth) {
            if rail_at(grid, up(north)) {
                shape = Some(Shape::AscendingNorth);
            }
            if rail_at(grid, up(south)) {
                shape = Some(Shape::AscendingSouth);
            }
        }
        if shape == Some(Shape::EastWest) {
            if rail_at(grid, up(east)) {
                shape = Some(Shape::AscendingEast);
            }
            if rail_at(grid, up(west)) {
                shape = Some(Shape::AscendingWest);
            }
        }
        shape
    }

    fn connect_to(&mut self, grid: &mut Grid, other: &RailState) {
        self.connections.push(other.pos);
        let p = self.pos;
        let n = self.has_connection((p.0, p.1, p.2 - 1));
        let s = self.has_connection((p.0, p.1, p.2 + 1));
        let w = self.has_connection((p.0 - 1, p.1, p.2));
        let e = self.has_connection((p.0 + 1, p.1, p.2));
        let mut shape = None;
        if n || s {
            shape = Some(Shape::NorthSouth);
        }
        if w || e {
            shape = Some(Shape::EastWest);
        }
        if !self.kind.straight() {
            if s && e && !n && !w {
                shape = Some(Shape::SouthEast);
            }
            if s && w && !n && !e {
                shape = Some(Shape::SouthWest);
            }
            if n && w && !s && !e {
                shape = Some(Shape::NorthWest);
            }
            if n && e && !s && !w {
                shape = Some(Shape::NorthEast);
            }
        }
        shape = Self::apply_slopes(grid, p, shape);
        let shape = shape.unwrap_or(Shape::NorthSouth);
        self.state = with_shape(self.state, shape);
        grid.set(p, self.state);
    }

    /// Vanilla `RailState.place`: chooses the shape and reconnects neighbours.
    fn place(&mut self, grid: &mut Grid, has_signal: bool, first: bool, shape_to_use: Shape) {
        let p = self.pos;
        let (np, sp, wp, ep) = ((p.0, p.1, p.2 - 1), (p.0, p.1, p.2 + 1), (p.0 - 1, p.1, p.2), (p.0 + 1, p.1, p.2));
        let n = self.has_neighbor_rail(grid, np);
        let s = self.has_neighbor_rail(grid, sp);
        let w = self.has_neighbor_rail(grid, wp);
        let e = self.has_neighbor_rail(grid, ep);
        let mut shape = None;
        let ns = n || s;
        let ew = w || e;
        if ns && !ew {
            shape = Some(Shape::NorthSouth);
        }
        if ew && !ns {
            shape = Some(Shape::EastWest);
        }
        let (se, sw, ne, nw) = (s && e, s && w, n && e, n && w);
        if !self.kind.straight() {
            if se && !n && !w {
                shape = Some(Shape::SouthEast);
            }
            if sw && !n && !e {
                shape = Some(Shape::SouthWest);
            }
            if nw && !s && !e {
                shape = Some(Shape::NorthWest);
            }
            if ne && !s && !w {
                shape = Some(Shape::NorthEast);
            }
        }
        if shape.is_none() {
            if ns && ew {
                shape = Some(shape_to_use);
            } else if ns {
                shape = Some(Shape::NorthSouth);
            } else if ew {
                shape = Some(Shape::EastWest);
            }
            if !self.kind.straight() {
                if has_signal {
                    if se {
                        shape = Some(Shape::SouthEast);
                    }
                    if sw {
                        shape = Some(Shape::SouthWest);
                    }
                    if ne {
                        shape = Some(Shape::NorthEast);
                    }
                    if nw {
                        shape = Some(Shape::NorthWest);
                    }
                } else {
                    if nw {
                        shape = Some(Shape::NorthWest);
                    }
                    if ne {
                        shape = Some(Shape::NorthEast);
                    }
                    if sw {
                        shape = Some(Shape::SouthWest);
                    }
                    if se {
                        shape = Some(Shape::SouthEast);
                    }
                }
            }
        }
        shape = Self::apply_slopes(grid, p, shape);
        let shape = shape.unwrap_or(shape_to_use);
        self.connections = connections_for(p, shape);
        self.state = with_shape(self.state, shape);
        if first || grid.at(p) != self.state {
            grid.set(p, self.state);
            for conn in self.connections.clone() {
                if let Some(mut neighbor) = get_rail(grid, conn) {
                    neighbor.remove_soft_connections(grid);
                    if neighbor.can_connect_to(self) {
                        neighbor.connect_to(grid, self);
                    }
                }
            }
        }
    }
}

/// Vanilla `BaseRailBlock.onPlace`: reshapes the rail just placed at `pos`
/// (and connects neighbouring rails). Returns the changed blocks.
pub fn place_rail(get: &dyn Fn(Pos) -> u32, pos: Pos, has_signal: bool) -> Vec<(Pos, u32)> {
    let mut grid = Grid::new(get);
    let Some(mut rail) = RailState::at(&grid, pos) else { return Vec::new() };
    let shape = rail.shape();
    rail.place(&mut grid, has_signal, false, shape);
    grid.changes()
}

/// Vanilla `RailBlock.updateState` for plain rails when a power source next to
/// a three-way junction changes: re-places the rail. Returns the changes.
pub fn reshape_for_signal(get: &dyn Fn(Pos) -> u32, pos: Pos, has_signal: bool) -> Vec<(Pos, u32)> {
    let mut grid = Grid::new(get);
    let Some(mut rail) = RailState::at(&grid, pos) else { return Vec::new() };
    if rail.kind != RailKind::Plain || rail.count_potential_connections(&grid) != 3 {
        return Vec::new();
    }
    let shape = rail.shape();
    rail.place(&mut grid, has_signal, false, shape);
    grid.changes()
}

/// Whether the rail at `pos` is missing its support and must break
/// (`BaseRailBlock.shouldBeRemoved`).
pub fn should_break(get: &dyn Fn(Pos) -> u32, pos: Pos, is_support: &dyn Fn(u32) -> bool) -> bool {
    let Some(info) = info(get(pos)) else { return false };
    if !is_support(get((pos.0, pos.1 - 1, pos.2))) {
        return true;
    }
    let side = match info.shape {
        Shape::AscendingEast => Some((1, 0)),
        Shape::AscendingWest => Some((-1, 0)),
        Shape::AscendingNorth => Some((0, -1)),
        Shape::AscendingSouth => Some((0, 1)),
        _ => None,
    };
    side.is_some_and(|(dx, dz)| !is_support(get((pos.0 + dx, pos.1, pos.2 + dz))))
}

// ---------------------------------------------------------------------------
// Powered / activator rail propagation
// ---------------------------------------------------------------------------

pub trait RailSignals {
    fn state(&mut self, pos: Pos) -> u32;
    /// `Level.hasNeighborSignal`.
    fn has_neighbor_signal(&mut self, pos: Pos) -> bool;
}

const MAX_POWER_SEARCH: u8 = 8;

fn same_rail_with_power(
    sig: &mut dyn RailSignals,
    pos: Pos,
    forward: bool,
    depth: u8,
    shape: Shape,
    kind: RailKind,
) -> bool {
    let state = sig.state(pos);
    let Some(info) = info(state) else { return false };
    if info.kind != kind {
        return false;
    }
    let rs = info.shape;
    let ns_family = matches!(rs, Shape::NorthSouth | Shape::AscendingNorth | Shape::AscendingSouth);
    let ew_family = matches!(rs, Shape::EastWest | Shape::AscendingEast | Shape::AscendingWest);
    if (shape == Shape::EastWest && ns_family) || (shape == Shape::NorthSouth && ew_family) {
        return false;
    }
    if info.powered {
        return sig.has_neighbor_signal(pos) || find_powered_rail_signal(sig, pos, state, forward, depth + 1);
    }
    false
}

/// Vanilla `PoweredRailBlock.findPoweredRailSignal`.
pub fn find_powered_rail_signal(sig: &mut dyn RailSignals, pos: Pos, state: u32, forward: bool, depth: u8) -> bool {
    if depth >= MAX_POWER_SEARCH {
        return false;
    }
    let Some(info) = info(state) else { return false };
    let (mut x, mut y, mut z) = pos;
    let mut check_below = true;
    let mut shape = info.shape;
    match info.shape {
        Shape::NorthSouth => z += if forward { 1 } else { -1 },
        Shape::EastWest => x += if forward { -1 } else { 1 },
        Shape::AscendingEast => {
            if forward {
                x -= 1;
            } else {
                x += 1;
                y += 1;
                check_below = false;
            }
            shape = Shape::EastWest;
        }
        Shape::AscendingWest => {
            if forward {
                x -= 1;
                y += 1;
                check_below = false;
            } else {
                x += 1;
            }
            shape = Shape::EastWest;
        }
        Shape::AscendingNorth => {
            if forward {
                z += 1;
            } else {
                z -= 1;
                y += 1;
                check_below = false;
            }
            shape = Shape::NorthSouth;
        }
        Shape::AscendingSouth => {
            if forward {
                z += 1;
                y += 1;
                check_below = false;
            } else {
                z -= 1;
            }
            shape = Shape::NorthSouth;
        }
        _ => return false,
    }
    if same_rail_with_power(sig, (x, y, z), forward, depth, shape, info.kind) {
        return true;
    }
    check_below && same_rail_with_power(sig, (x, y - 1, z), forward, depth, shape, info.kind)
}

/// Whether the powered/activator rail at `pos` should be powered.
pub fn should_power(sig: &mut dyn RailSignals, pos: Pos) -> bool {
    let state = sig.state(pos);
    sig.has_neighbor_signal(pos)
        || find_powered_rail_signal(sig, pos, state, true, 0)
        || find_powered_rail_signal(sig, pos, state, false, 0)
}

// ---------------------------------------------------------------------------
// Minecart physics (OldMinecartBehavior)
// ---------------------------------------------------------------------------

pub const CART_HALF_WIDTH: f64 = 0.49;
pub const CART_HEIGHT: f64 = 0.7;
pub const GRAVITY: f64 = 0.04;
/// `getMaxSpeed`: 8 blocks per second on land (`minecartMaxSpeed` default), 4 in water.
pub fn max_speed(furnace: bool, in_water: bool) -> f64 {
    let per_second = match (furnace, in_water) {
        (false, false) => 8.0,
        (false, true) => 4.0,
        (true, false) => 4.0,
        (true, true) => 3.0,
    };
    per_second / 20.0
}

#[derive(Clone, Debug, PartialEq)]
pub struct CartBody {
    pub pos: [f64; 3],
    pub vel: [f64; 3],
    pub yaw: f32,
    pub flipped: bool,
    pub on_ground: bool,
    /// Furnace minecart push vector (x, z).
    pub push: [f64; 2],
    pub furnace: bool,
    /// Horizontal collision during the last move (TNT carts explode on it).
    pub hit_wall: bool,
}

impl CartBody {
    pub fn new(pos: [f64; 3]) -> Self {
        Self { pos, vel: [0.0; 3], yaw: 0.0, flipped: false, on_ground: false, push: [0.0; 2], furnace: false, hit_wall: false }
    }
}

pub struct CartEnv<'a> {
    pub block: &'a dyn Fn(i32, i32, i32) -> u32,
    /// Collidable block (full or partial solid).
    pub solid: &'a dyn Fn(i32, i32, i32) -> bool,
    /// Redstone conductor (powered-rail start-up push).
    pub conductor: &'a dyn Fn(i32, i32, i32) -> bool,
    pub in_water: bool,
    pub occupied: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct CartTick {
    pub on_rail: Option<Pos>,
    /// Activator rail under the cart and whether it is powered.
    pub activator: Option<(Pos, bool)>,
}

fn hd(v: [f64; 3]) -> f64 {
    (v[0] * v[0] + v[2] * v[2]).sqrt()
}

fn wrap_degrees(mut d: f64) -> f64 {
    d %= 360.0;
    if d >= 180.0 {
        d -= 360.0;
    }
    if d < -180.0 {
        d += 360.0;
    }
    d
}

/// Sweeps the cart box along one axis against solid blocks; true when blocked.
fn sweep(pos: &mut [f64; 3], axis: usize, delta: f64, solid: &dyn Fn(i32, i32, i32) -> bool) -> bool {
    let (hw, height) = (CART_HALF_WIDTH, CART_HEIGHT);
    let (lo_off, hi_off) = if axis == 1 { (0.0, height) } else { (-hw, hw) };
    let old = pos[axis];
    let new = old + delta;
    let mut lo = [pos[0] - hw, pos[1], pos[2] - hw];
    let mut hi = [pos[0] + hw, pos[1] + height, pos[2] + hw];
    lo[axis] = old.min(new) + lo_off;
    hi[axis] = old.max(new) + hi_off;
    let range = |a: usize| (lo[a].floor() as i32, (hi[a] - 1e-9).floor() as i32);
    let ((x0, x1), (y0, y1), (z0, z1)) = (range(0), range(1), range(2));
    let mut result = new;
    let mut blocked = false;
    for x in x0..=x1 {
        for y in y0..=y1 {
            for z in z0..=z1 {
                if !solid(x, y, z) {
                    continue;
                }
                let block = [x, y, z][axis] as f64;
                if delta > 0.0 {
                    if block >= old + hi_off - 1e-7 {
                        result = result.min(block - hi_off);
                        blocked = true;
                    }
                } else if block + 1.0 <= old + lo_off + 1e-7 {
                    result = result.max(block + 1.0 - lo_off);
                    blocked = true;
                }
            }
        }
    }
    pos[axis] = result;
    blocked
}

/// Vanilla `AbstractMinecart.getPos(x, y, z)`: the point of the rail under a position.
pub fn rail_point(block: &dyn Fn(i32, i32, i32) -> u32, x: f64, y: f64, z: f64) -> Option<[f64; 3]> {
    let ix = x.floor() as i32;
    let mut iy = y.floor() as i32;
    let iz = z.floor() as i32;
    if is_rail(block(ix, iy - 1, iz)) {
        iy -= 1;
    }
    let info = info(block(ix, iy, iz))?;
    let (a, b) = info.shape.exits();
    let x0 = f64::from(ix) + 0.5 + f64::from(a[0]) * 0.5;
    let z0 = f64::from(iz) + 0.5 + f64::from(a[2]) * 0.5;
    let x1 = f64::from(ix) + 0.5 + f64::from(b[0]) * 0.5;
    let z1 = f64::from(iz) + 0.5 + f64::from(b[2]) * 0.5;
    let dx = x1 - x0;
    let dz = z1 - z0;
    let progress = if dx == 0.0 {
        z - f64::from(iz)
    } else if dz == 0.0 {
        x - f64::from(ix)
    } else {
        ((x - x0) * dx + (z - z0) * dz) * 2.0
    };
    // Slopes rise one block over the cell; carts ride 1/16 above the rail bottom.
    let py = f64::from(iy) + 0.0625 + f64::from(a[1]) + f64::from(b[1] - a[1]) * progress;
    Some([x0 + dx * progress, py, z0 + dz * progress])
}

fn come_off_track(b: &mut CartBody, env: &CartEnv) {
    let max = max_speed(b.furnace, env.in_water);
    b.vel[0] = b.vel[0].clamp(-max, max);
    b.vel[2] = b.vel[2].clamp(-max, max);
    if b.on_ground {
        b.vel[0] *= 0.5;
        b.vel[1] *= 0.5;
        b.vel[2] *= 0.5;
    }
    move_with_collision(b, env, [b.vel[0], b.vel[1], b.vel[2]]);
    if !b.on_ground {
        b.vel[0] *= 0.95;
        b.vel[1] *= 0.95;
        b.vel[2] *= 0.95;
    }
}

fn move_with_collision(b: &mut CartBody, env: &CartEnv, delta: [f64; 3]) {
    b.hit_wall = false;
    let mut grounded = false;
    if delta[1] != 0.0 && sweep(&mut b.pos, 1, delta[1], env.solid) {
        if delta[1] < 0.0 {
            grounded = true;
        }
        b.vel[1] = 0.0;
    }
    for axis in [0, 2] {
        if delta[axis] != 0.0 && sweep(&mut b.pos, axis, delta[axis], env.solid) {
            b.vel[axis] = 0.0;
            b.hit_wall = true;
        }
    }
    // Rail travel keeps vertical placement manual; only free-fall tracks the ground.
    if delta[1] != 0.0 {
        b.on_ground = grounded;
    }
}

fn natural_slowdown(b: &mut CartBody, env: &CartEnv) {
    if b.furnace {
        let sq = b.push[0] * b.push[0] + b.push[1] * b.push[1];
        if sq > 1e-7 {
            let len = sq.sqrt();
            b.push = [b.push[0] / len, b.push[1] / len];
            b.vel[0] = b.vel[0] * 0.8 + b.push[0];
            b.vel[2] = b.vel[2] * 0.8 + b.push[1];
            if env.in_water {
                b.vel[0] *= 0.1;
                b.vel[2] *= 0.1;
            }
        } else {
            b.vel[0] *= 0.98;
            b.vel[2] *= 0.98;
        }
    }
    let d = if env.occupied { 0.997 } else { 0.96 };
    b.vel[0] *= d;
    b.vel[1] = 0.0;
    b.vel[2] *= d;
    if env.in_water {
        b.vel[0] *= 0.95;
        b.vel[2] *= 0.95;
    }
}

fn move_along_track(b: &mut CartBody, env: &CartEnv, pos: Pos, state: u32, rail: RailInfo) {
    let (mut x, mut y, mut z) = (b.pos[0], b.pos[1], b.pos[2]);
    let old_point = rail_point(env.block, x, y, z);
    y = f64::from(pos.1);
    let mut power_track = false;
    let mut halt_track = false;
    if rail.kind == RailKind::Powered {
        power_track = rail.powered;
        halt_track = !power_track;
    }
    let _ = state;
    let mut slope = 0.0078125;
    if env.in_water {
        slope *= 0.2;
    }
    match rail.shape {
        Shape::AscendingEast => {
            b.vel[0] -= slope;
            y += 1.0;
        }
        Shape::AscendingWest => {
            b.vel[0] += slope;
            y += 1.0;
        }
        Shape::AscendingNorth => {
            b.vel[2] += slope;
            y += 1.0;
        }
        Shape::AscendingSouth => {
            b.vel[2] -= slope;
            y += 1.0;
        }
        _ => {}
    }
    let (a, e) = rail.shape.exits();
    let mut rail_dx = f64::from(e[0] - a[0]);
    let mut rail_dz = f64::from(e[2] - a[2]);
    let rail_len = (rail_dx * rail_dx + rail_dz * rail_dz).sqrt();
    if b.vel[0] * rail_dx + b.vel[2] * rail_dz < 0.0 {
        rail_dx = -rail_dx;
        rail_dz = -rail_dz;
    }
    let speed = hd(b.vel).min(2.0);
    b.vel[0] = speed * rail_dx / rail_len;
    b.vel[2] = speed * rail_dz / rail_len;
    if halt_track {
        let s = hd(b.vel);
        if s < 0.03 {
            b.vel = [0.0; 3];
        } else {
            b.vel[0] *= 0.5;
            b.vel[1] = 0.0;
            b.vel[2] *= 0.5;
        }
    }
    let x0 = f64::from(pos.0) + 0.5 + f64::from(a[0]) * 0.5;
    let z0 = f64::from(pos.2) + 0.5 + f64::from(a[2]) * 0.5;
    let x1 = f64::from(pos.0) + 0.5 + f64::from(e[0]) * 0.5;
    let z1 = f64::from(pos.2) + 0.5 + f64::from(e[2]) * 0.5;
    let dx = x1 - x0;
    let dz = z1 - z0;
    let progress = if dx == 0.0 {
        z - f64::from(pos.2)
    } else if dz == 0.0 {
        x - f64::from(pos.0)
    } else {
        ((x - x0) * dx + (z - z0) * dz) * 2.0
    };
    x = x0 + dx * progress;
    z = z0 + dz * progress;
    b.pos = [x, y, z];
    let speed_mul = if env.occupied { 0.75 } else { 1.0 };
    let max = max_speed(b.furnace, env.in_water);
    let mv = [(speed_mul * b.vel[0]).clamp(-max, max), 0.0, (speed_mul * b.vel[2]).clamp(-max, max)];
    move_with_collision(b, env, mv);
    if a[1] != 0
        && b.pos[0].floor() as i32 - pos.0 == a[0]
        && b.pos[2].floor() as i32 - pos.2 == a[2]
    {
        b.pos[1] += f64::from(a[1]);
    } else if e[1] != 0
        && b.pos[0].floor() as i32 - pos.0 == e[0]
        && b.pos[2].floor() as i32 - pos.2 == e[2]
    {
        b.pos[1] += f64::from(e[1]);
    }
    natural_slowdown(b, env);
    if let Some(new_point) = rail_point(env.block, b.pos[0], b.pos[1], b.pos[2]) {
        if let Some(old_point) = old_point {
            let d = (old_point[1] - new_point[1]) * 0.05;
            let h = hd(b.vel);
            if h > 0.0 {
                let f = (h + d) / h;
                b.vel[0] *= f;
                b.vel[2] *= f;
            }
        }
        b.pos[1] = new_point[1];
    }
    let bx = b.pos[0].floor() as i32;
    let bz = b.pos[2].floor() as i32;
    if bx != pos.0 || bz != pos.2 {
        let h = hd(b.vel);
        b.vel[0] = h * f64::from(bx - pos.0);
        b.vel[2] = h * f64::from(bz - pos.2);
    }
    if b.furnace {
        let ps = b.push[0] * b.push[0] + b.push[1] * b.push[1];
        let hs = b.vel[0] * b.vel[0] + b.vel[2] * b.vel[2];
        if ps > 1.0e-4 && hs > 0.001 {
            let pl = ps.sqrt();
            let vl = hs.sqrt();
            let dir = if b.push[0] * b.vel[0] + b.push[1] * b.vel[2] < 0.0 { -1.0 } else { 1.0 };
            b.push = [b.vel[0] / vl * pl * dir, b.vel[2] / vl * pl * dir];
        }
    }
    if power_track {
        let h = hd(b.vel);
        if h > 0.01 {
            b.vel[0] += b.vel[0] / h * 0.06;
            b.vel[2] += b.vel[2] / h * 0.06;
        } else {
            let (mut vx, mut vz) = (b.vel[0], b.vel[2]);
            match rail.shape {
                Shape::EastWest => {
                    if (env.conductor)(pos.0 - 1, pos.1, pos.2) {
                        vx = 0.02;
                    } else if (env.conductor)(pos.0 + 1, pos.1, pos.2) {
                        vx = -0.02;
                    }
                }
                Shape::NorthSouth => {
                    if (env.conductor)(pos.0, pos.1, pos.2 - 1) {
                        vz = 0.02;
                    } else if (env.conductor)(pos.0, pos.1, pos.2 + 1) {
                        vz = -0.02;
                    }
                }
                _ => {}
            }
            b.vel[0] = vx;
            b.vel[2] = vz;
        }
    }
}

/// One server tick of a minecart (`OldMinecartBehavior.tick` movement part).
pub fn tick_cart(b: &mut CartBody, env: &CartEnv) -> CartTick {
    b.vel[1] -= GRAVITY;
    let prev = b.pos;
    let prev_yaw = f64::from(b.yaw);
    let x = b.pos[0].floor() as i32;
    let mut y = b.pos[1].floor() as i32;
    let z = b.pos[2].floor() as i32;
    if is_rail((env.block)(x, y - 1, z)) {
        y -= 1;
    }
    let mut out = CartTick::default();
    let state = (env.block)(x, y, z);
    if let Some(rail) = info(state) {
        b.on_ground = true;
        move_along_track(b, env, (x, y, z), state, rail);
        out.on_rail = Some((x, y, z));
        if rail.kind == RailKind::Activator {
            out.activator = Some(((x, y, z), rail.powered));
        }
    } else {
        come_off_track(b, env);
    }
    let dx = prev[0] - b.pos[0];
    let dz = prev[2] - b.pos[2];
    let mut yaw = prev_yaw;
    if dx * dx + dz * dz > 0.001 {
        yaw = dz.atan2(dx).to_degrees();
        if b.flipped {
            yaw += 180.0;
        }
    }
    let diff = wrap_degrees(yaw - prev_yaw);
    if !(-170.0..170.0).contains(&diff) {
        yaw += 180.0;
        b.flipped = !b.flipped;
    }
    b.yaw = yaw as f32;
    out
}

/// Vanilla `AbstractMinecart.push(entity)` between two carts: returns the
/// velocity change to apply to `a` (the pusher gets the opposite, scaled).
pub fn cart_push(a_pos: [f64; 3], b_pos: [f64; 3]) -> Option<[f64; 2]> {
    let mut dx = b_pos[0] - a_pos[0];
    let mut dz = b_pos[2] - a_pos[2];
    let mut d = dx.abs().max(dz.abs());
    if d < 0.01 {
        return None;
    }
    d = d.sqrt();
    dx /= d;
    dz /= d;
    let e = (1.0 / d).min(1.0);
    Some([dx * e * 0.1 * 0.5, dz * e * 0.1 * 0.5])
}

#[cfg(test)]
mod tests {
    use super::*;

    const FLOOR: i32 = 64;

    fn world(rails: &[(Pos, RailKind, Shape, bool)]) -> impl Fn(i32, i32, i32) -> u32 {
        let mut map: HashMap<Pos, u32> = HashMap::new();
        for &(p, kind, shape, powered) in rails {
            map.insert(p, state_of(kind, shape, powered));
        }
        move |x, y, z| {
            if let Some(s) = map.get(&(x, y, z)) {
                *s
            } else if y <= FLOOR {
                blocks::STONE
            } else {
                blocks::AIR
            }
        }
    }

    fn shape_at(changes: &[(Pos, u32)], p: Pos) -> Option<Shape> {
        changes.iter().find(|(q, _)| *q == p).and_then(|(_, s)| info(*s)).map(|i| i.shape)
    }

    #[test]
    fn rail_table_decodes_all_states() {
        for kind in [RailKind::Plain, RailKind::Powered, RailKind::Detector, RailKind::Activator] {
            for shape in Shape::ALL {
                if kind.straight() && shape.is_curve() {
                    continue;
                }
                let s = state_of(kind, shape, true);
                let i = info(s).unwrap();
                assert_eq!((i.kind, i.shape), (kind, shape), "{kind:?} {shape:?}");
                assert_eq!(i.powered, kind != RailKind::Plain);
            }
        }
        assert!(!is_rail(blocks::STONE));
    }

    #[test]
    fn lone_rail_keeps_north_south_and_neighbors_connect() {
        let base = world(&[((0, FLOOR + 1, 0), RailKind::Plain, Shape::NorthSouth, false)]);
        let got = |x, y, z| base(x, y, z);
        let get = |p: Pos| got(p.0, p.1, p.2);
        assert!(place_rail(&get, (0, FLOOR + 1, 0), false).is_empty());
        // A rail placed east of it: the new rail turns into a curve-free east_west? No: the neighbour has
        // 1 connection so it can connect; the new rail ends up east_west and the old one east_west too.
        let base = world(&[
            ((0, FLOOR + 1, 0), RailKind::Plain, Shape::NorthSouth, false),
            ((1, FLOOR + 1, 0), RailKind::Plain, Shape::NorthSouth, false),
        ]);
        let get = |p: Pos| base(p.0, p.1, p.2);
        let changes = place_rail(&get, (1, FLOOR + 1, 0), false);
        assert_eq!(shape_at(&changes, (1, FLOOR + 1, 0)), Some(Shape::EastWest));
        assert_eq!(shape_at(&changes, (0, FLOOR + 1, 0)), Some(Shape::EastWest));
    }

    #[test]
    fn corner_forms_a_curve_and_straight_rails_do_not() {
        // Existing rails south (z+1) and east (x+1); placing at the origin makes south_east.
        let base = world(&[
            ((0, FLOOR + 1, 0), RailKind::Plain, Shape::NorthSouth, false),
            ((0, FLOOR + 1, 1), RailKind::Plain, Shape::NorthSouth, false),
            ((1, FLOOR + 1, 0), RailKind::Plain, Shape::EastWest, false),
        ]);
        let get = |p: Pos| base(p.0, p.1, p.2);
        let changes = place_rail(&get, (0, FLOOR + 1, 0), false);
        assert_eq!(shape_at(&changes, (0, FLOOR + 1, 0)), Some(Shape::SouthEast));
        let base = world(&[
            ((0, FLOOR + 1, 0), RailKind::Powered, Shape::NorthSouth, false),
            ((0, FLOOR + 1, 1), RailKind::Plain, Shape::NorthSouth, false),
            ((1, FLOOR + 1, 0), RailKind::Plain, Shape::EastWest, false),
        ]);
        let get = |p: Pos| base(p.0, p.1, p.2);
        let changes = place_rail(&get, (0, FLOOR + 1, 0), false);
        let shape = shape_at(&changes, (0, FLOOR + 1, 0)).unwrap_or(Shape::NorthSouth);
        assert!(!shape.is_curve(), "powered rails never curve: {shape:?}");
    }

    #[test]
    fn slope_is_raised_toward_a_rail_one_block_up() {
        let base = world(&[
            ((0, FLOOR + 1, 0), RailKind::Plain, Shape::NorthSouth, false),
            ((1, FLOOR + 2, 0), RailKind::Plain, Shape::EastWest, false),
        ]);
        let get = |p: Pos| base(p.0, p.1, p.2);
        let changes = place_rail(&get, (0, FLOOR + 1, 0), false);
        assert_eq!(shape_at(&changes, (0, FLOOR + 1, 0)), Some(Shape::AscendingEast));
    }

    #[test]
    fn rails_break_without_support() {
        let base = world(&[((0, FLOOR + 1, 0), RailKind::Plain, Shape::NorthSouth, false)]);
        let get = |p: Pos| base(p.0, p.1, p.2);
        assert!(!should_break(&get, (0, FLOOR + 1, 0), &blocks::is_solid));
        let base = world(&[((0, FLOOR + 5, 0), RailKind::Plain, Shape::NorthSouth, false)]);
        let get = |p: Pos| base(p.0, p.1, p.2);
        assert!(should_break(&get, (0, FLOOR + 5, 0), &blocks::is_solid));
        let base = world(&[((0, FLOOR + 1, 0), RailKind::Plain, Shape::AscendingEast, false)]);
        let get = |p: Pos| base(p.0, p.1, p.2);
        assert!(should_break(&get, (0, FLOOR + 1, 0), &blocks::is_solid), "slope needs the high side block");
    }

    struct Sig {
        states: HashMap<Pos, u32>,
        powered_neighbors: Vec<Pos>,
    }

    impl RailSignals for Sig {
        fn state(&mut self, pos: Pos) -> u32 {
            self.states.get(&pos).copied().unwrap_or(blocks::AIR)
        }

        fn has_neighbor_signal(&mut self, pos: Pos) -> bool {
            self.powered_neighbors.contains(&pos)
        }
    }

    #[test]
    fn powered_rail_chain_reaches_eight_blocks_and_no_further() {
        let mut states = HashMap::new();
        for x in 0..=10 {
            states.insert((x, 65, 0), state_of(RailKind::Powered, Shape::EastWest, true));
        }
        // Source at x = 0; rail 8 away is reached (depth counts 0..7), rail 9 away is not.
        let mut sig = Sig { states, powered_neighbors: vec![(0, 65, 0)] };
        assert!(should_power(&mut sig, (1, 65, 0)));
        assert!(should_power(&mut sig, (8, 65, 0)));
        assert!(!should_power(&mut sig, (10, 65, 0)));
        // Different kind does not conduct.
        let mut states = HashMap::new();
        states.insert((0, 65, 0), state_of(RailKind::Powered, Shape::EastWest, true));
        states.insert((1, 65, 0), state_of(RailKind::Activator, Shape::EastWest, false));
        let mut sig = Sig { states, powered_neighbors: vec![(0, 65, 0)] };
        assert!(!should_power(&mut sig, (1, 65, 0)));
    }

    fn run(rails: &[(Pos, RailKind, Shape, bool)], start: [f64; 3], vel: [f64; 3], ticks: usize) -> CartBody {
        let w = world(rails);
        let solid = |x, y, z| blocks::is_solid(w(x, y, z));
        let conductor = |x, y, z| crate::redstone::is_conductor(w(x, y, z));
        let env = CartEnv { block: &w, solid: &solid, conductor: &conductor, in_water: false, occupied: false };
        let mut body = CartBody::new(start);
        body.vel = vel;
        for _ in 0..ticks {
            tick_cart(&mut body, &env);
        }
        body
    }

    fn line(kind: RailKind, powered: bool, from: i32, to: i32) -> Vec<(Pos, RailKind, Shape, bool)> {
        (from..=to).map(|x| ((x, FLOOR + 1, 0), kind, Shape::EastWest, powered)).collect()
    }

    #[test]
    fn cart_slows_on_plain_rails_and_follows_the_line() {
        let rails = line(RailKind::Plain, false, 0, 60);
        let body = run(&rails, [1.5, f64::from(FLOOR) + 1.0625, 0.5], [0.4, 0.0, 0.0], 10);
        assert!(body.pos[0] > 1.5 + 2.0, "moved forward: {:?}", body.pos);
        assert!((body.pos[2] - 0.5).abs() < 1e-6, "stays on the rail line");
        assert!((body.pos[1] - (f64::from(FLOOR) + 1.0625)).abs() < 1e-6, "rides at rail height");
        assert!(body.vel[0] < 0.4 && body.vel[0] > 0.0, "friction slows it (0.96 per tick)");
    }

    #[test]
    fn powered_rail_boosts_and_unpowered_brakes() {
        let powered = line(RailKind::Powered, true, 0, 60);
        let boosted = run(&powered, [1.5, f64::from(FLOOR) + 1.0625, 0.5], [0.1, 0.0, 0.0], 5);
        assert!(boosted.vel[0] > 0.2, "boost accelerates: {}", boosted.vel[0]);
        let unpowered = line(RailKind::Powered, false, 0, 60);
        let braked = run(&unpowered, [1.5, f64::from(FLOOR) + 1.0625, 0.5], [0.3, 0.0, 0.0], 8);
        assert!(braked.vel[0].abs() < 1e-9, "unpowered rail stops the cart: {}", braked.vel[0]);
    }

    #[test]
    fn powered_rail_starts_a_resting_cart_against_a_solid_block() {
        let mut rails = line(RailKind::Powered, true, 1, 20);
        rails.retain(|r| r.0 .0 >= 1);
        // Solid block west of the first rail: the cart is pushed east.
        let w = world(&rails);
        let solid_west = move |x: i32, y: i32, z: i32| if (x, y, z) == (0, FLOOR + 1, 0) { blocks::STONE } else { w(x, y, z) };
        let solid = |x, y, z| blocks::is_solid(solid_west(x, y, z));
        let conductor = |x, y, z| crate::redstone::is_conductor(solid_west(x, y, z));
        let env = CartEnv { block: &solid_west, solid: &solid, conductor: &conductor, in_water: false, occupied: false };
        let mut body = CartBody::new([1.5, f64::from(FLOOR) + 1.0625, 0.5]);
        for _ in 0..10 {
            tick_cart(&mut body, &env);
        }
        assert!(body.pos[0] > 1.6, "the cart started moving: {:?}", body.pos);
    }

    #[test]
    fn cart_goes_up_a_slope_and_loses_speed() {
        let rails = vec![
            ((1, FLOOR + 1, 0), RailKind::Plain, Shape::AscendingEast, false),
            ((2, FLOOR + 2, 0), RailKind::Plain, Shape::EastWest, false),
            ((3, FLOOR + 2, 0), RailKind::Plain, Shape::EastWest, false),
            ((0, FLOOR + 1, 0), RailKind::Plain, Shape::EastWest, false),
        ];
        let mut w_rails = rails.clone();
        w_rails.push(((2, FLOOR + 1, 0), RailKind::Plain, Shape::EastWest, false));
        // Solid under the raised rails.
        let base = world(&w_rails);
        let w = move |x: i32, y: i32, z: i32| {
            if (x, y, z) == (2, FLOOR + 1, 0) || (x, y, z) == (3, FLOOR + 1, 0) {
                blocks::STONE
            } else {
                base(x, y, z)
            }
        };
        let solid = |x, y, z| blocks::is_solid(w(x, y, z));
        let conductor = |_, _, _| false;
        let env = CartEnv { block: &w, solid: &solid, conductor: &conductor, in_water: false, occupied: false };
        let mut body = CartBody::new([1.5, f64::from(FLOOR) + 1.0625, 0.5]);
        body.vel = [0.4, 0.0, 0.0];
        for _ in 0..12 {
            tick_cart(&mut body, &env);
        }
        assert!(body.pos[1] > f64::from(FLOOR) + 1.5, "climbed: {:?}", body.pos);
    }

    #[test]
    fn detects_activator_rail_under_the_cart() {
        let w = world(&[((1, FLOOR + 1, 0), RailKind::Activator, Shape::EastWest, true)]);
        let solid = |x, y, z| blocks::is_solid(w(x, y, z));
        let conductor = |_, _, _| false;
        let env = CartEnv { block: &w, solid: &solid, conductor: &conductor, in_water: false, occupied: false };
        let mut body = CartBody::new([1.5, f64::from(FLOOR) + 1.0625, 0.5]);
        let tick = tick_cart(&mut body, &env);
        assert_eq!(tick.activator, Some(((1, FLOOR + 1, 0), true)));
    }

    #[test]
    fn cart_off_track_falls_and_stops_on_the_ground() {
        let body = run(&[], [1.5, f64::from(FLOOR) + 3.0, 0.5], [0.2, 0.0, 0.0], 40);
        assert!((body.pos[1] - (f64::from(FLOOR) + 1.0)).abs() < 1e-6, "landed: {:?}", body.pos);
        assert!(body.vel[0].abs() < 0.2);
    }

    #[test]
    fn max_speed_values() {
        assert!((max_speed(false, false) - 0.4).abs() < 1e-12);
        assert!((max_speed(false, true) - 0.2).abs() < 1e-12);
        assert!((max_speed(true, false) - 0.2).abs() < 1e-12);
    }
}
