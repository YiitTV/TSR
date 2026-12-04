//! Simplified Nether fortress generator.
//!
//! Fortress starts follow the vanilla `nether_complexes` structure set (27 chunk `random_spread`
//! cells, fortress/bastion chosen by weight 2:3 and by biome); a cell is a 432x432 region. Fully
//! deterministic from the world seed and the region coordinates. The layout is
//! a random spanning tree (plus a few loops) on a 5x5 grid of nodes with a
//! pitch of [`NODE_PITCH`] blocks; nodes are crossings, blaze spawner rooms or
//! nether wart rooms and the edges between them are open bridges or fenced
//! corridors. The whole structure stays within about 75x75 blocks around its
//! start and is placed with a margin so it never leaves its region, therefore
//! a chunk only ever needs the fortress of its own region.
//!
//! Blocks are a pure function of the world position
//! ([`Fortress::state_at`]), so chunk borders are consistent by construction:
//! each chunk simply clips the structure. Only bridge/node pillars depend on
//! the terrain and are applied per chunk column.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock},
};

use crate::{blocks, terrain};

/// `structure_set/nether_complexes`: `random_spread` spacing (chunks) and separation.
pub const SPACING: i32 = 27;
pub const SEPARATION: i32 = 4;
const SALT: i64 = 30_084_232;
/// Size (blocks) of one `random_spread` cell.
pub const REGION_SIZE: i32 = SPACING * 16;
/// Distance between neighboring node centers.
pub const NODE_PITCH: i32 = 16;
const GRID_HALF: i32 = 2;
/// Vertical extent of structure blocks above `y0` (roof of the tallest room).
const TOP_OFFSET: i32 = 6;
pub const SPAWNER_STATE: u32 = 3687;

const FORTRESS_SEED: u64 = terrain::SEED ^ 0x464F_5254_5245_5353;

fn mix(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

struct Rng(u64);

impl Rng {
    fn new(seed: u64, a: i32, b: i32) -> Self {
        let mut h = mix(seed.wrapping_add(0x9e37_79b9_7f4a_7c15));
        h = mix(h ^ u64::from(a as u32));
        h = mix(h ^ (u64::from(b as u32) << 17) ^ 0x517c_c1b7);
        Self(h)
    }

    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        mix(self.0)
    }

    fn below(&mut self, bound: u64) -> u64 {
        self.next() % bound
    }

    fn range(&mut self, min: i32, max: i32) -> i32 {
        min + self.below((max - min + 1) as u64) as i32
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeKind {
    Crossing,
    BlazeRoom,
    WartRoom,
}

impl NodeKind {
    /// Half size of the interior (the node interior is `2 * half + 1` square).
    pub fn half(self) -> i32 {
        match self {
            Self::Crossing => 2,
            Self::BlazeRoom => 3,
            Self::WartRoom => 4,
        }
    }

    /// Highest interior (carved) y offset above the floor level.
    fn carve_top(self) -> i32 {
        match self {
            Self::Crossing => 4,
            Self::BlazeRoom | Self::WartRoom => 5,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EdgeKind {
    Bridge,
    Corridor,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Node {
    pub kind: NodeKind,
    pub cx: i32,
    pub cz: i32,
}

/// Passage between two nodes along `axis` (0 = x, 1 = z).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Edge {
    pub kind: EdgeKind,
    pub axis: u8,
    /// Coordinate on the other axis the passage is centered on.
    pub fixed: i32,
    /// Inclusive range along `axis` that is carved (includes the wall rings of both nodes).
    pub a0: i32,
    pub a1: i32,
    /// Inclusive free span strictly between the wall rings (details like fences go here).
    pub d0: i32,
    pub d1: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BBox {
    pub min: [i32; 3],
    pub max: [i32; 3],
}

impl BBox {
    pub fn contains(&self, x: i32, y: i32, z: i32) -> bool {
        (self.min[0]..=self.max[0]).contains(&x)
            && (self.min[1]..=self.max[1]).contains(&y)
            && (self.min[2]..=self.max[2]).contains(&z)
    }

    fn overlaps_chunk(&self, chunk_x: i32, chunk_z: i32) -> bool {
        let (bx, bz) = (chunk_x * 16, chunk_z * 16);
        self.min[0] <= bx + 15 && self.max[0] >= bx && self.min[2] <= bz + 15 && self.max[2] >= bz
    }
}

#[derive(Debug)]
pub struct Fortress {
    pub region: (i32, i32),
    /// Floor level of all pieces.
    pub y0: i32,
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
    /// Bounding box of every structure block.
    pub bounds: BBox,
    /// Blaze spawner block positions.
    pub spawners: Vec<[i32; 3]>,
    /// Columns that get a support pillar going down from the floor.
    pub pillars: Vec<(i32, i32)>,
    /// Standing positions (feet block) inside the open parts of the fortress.
    pub walkable: Vec<[i32; 3]>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Raw {
    Bricks,
    Air,
    Fence,
    Spawner,
    SoulSand,
    Wart,
    /// Stairs ascending towards a horizontal direction (0 = north .. 3 = east).
    Stairs(u8),
}

struct States {
    bricks: u32,
    soul_sand: u32,
    spawner: u32,
    wart: u32,
    fence: &'static blocks::BlockDef,
    stairs: &'static blocks::BlockDef,
}

fn states() -> &'static States {
    static STATES: OnceLock<States> = OnceLock::new();
    STATES.get_or_init(|| {
        let bricks = blocks::by_name("nether_bricks").expect("nether_bricks");
        let wart = blocks::by_name("nether_wart").expect("nether_wart");
        States {
            bricks: bricks.default_state,
            soul_sand: blocks::SOUL_SAND,
            spawner: SPAWNER_STATE,
            wart: wart.state_with(&[("age", "3")]),
            fence: blocks::by_name("nether_brick_fence").expect("nether_brick_fence"),
            stairs: blocks::by_name("nether_brick_stairs").expect("nether_brick_stairs"),
        }
    })
}

/// Block state of the nether brick fence with the given connections.
pub fn fence_state(north: bool, east: bool, south: bool, west: bool) -> u32 {
    let b = |v: bool| if v { "true" } else { "false" };
    states().fence.state_with(&[
        ("north", b(north)),
        ("east", b(east)),
        ("south", b(south)),
        ("west", b(west)),
        ("waterlogged", "false"),
    ])
}

fn stairs_state(dir: u8) -> u32 {
    let facing = ["north", "east", "south", "west"][usize::from(dir & 3)];
    states().stairs.state_with(&[
        ("facing", facing),
        ("half", "bottom"),
        ("shape", "straight"),
        ("waterlogged", "false"),
    ])
}

fn connectable(raw: Option<Raw>) -> bool {
    matches!(
        raw,
        Some(Raw::Bricks | Raw::Fence | Raw::Spawner | Raw::SoulSand)
    )
}

impl Node {
    fn shell_half(&self) -> i32 {
        self.kind.half() + 1
    }
}

impl Edge {
    /// Lateral half width of the outer shell.
    const SHELL_HALF: i32 = 2;

    fn local(&self, x: i32, z: i32) -> (i32, i32) {
        if self.axis == 0 {
            (x, z - self.fixed)
        } else {
            (z, x - self.fixed)
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Shell,
    Carve,
    Detail,
}

impl Fortress {
    /// Raw structure cell at a world position (terrain-independent).
    fn raw(&self, x: i32, y: i32, z: i32) -> Option<Raw> {
        if !self.bounds.contains(x, y, z) {
            return None;
        }
        let mut out = None;
        for phase in [Phase::Shell, Phase::Carve, Phase::Detail] {
            for node in &self.nodes {
                if let Some(r) = self.node_cell(node, phase, x, y, z) {
                    out = Some(r);
                }
            }
            for edge in &self.edges {
                if let Some(r) = self.edge_cell(edge, phase, x, y, z) {
                    out = Some(r);
                }
            }
        }
        out
    }

    fn node_cell(&self, node: &Node, phase: Phase, x: i32, y: i32, z: i32) -> Option<Raw> {
        let (dx, dz) = (x - node.cx, z - node.cz);
        let h = node.kind.half();
        let top = self.y0 + node.kind.carve_top();
        match phase {
            Phase::Shell => {
                let sh = node.shell_half();
                (dx.abs() <= sh && dz.abs() <= sh && (self.y0 - 1..=top + 1).contains(&y))
                    .then_some(Raw::Bricks)
            }
            Phase::Carve => (dx.abs() <= h && dz.abs() <= h && (self.y0 + 1..=top).contains(&y))
                .then_some(Raw::Air),
            Phase::Detail => {
                if dx.abs() > h || dz.abs() > h {
                    return None;
                }
                let ry = y - self.y0;
                match node.kind {
                    NodeKind::Crossing => (dx.abs() == h && dz.abs() == h && (1..=3).contains(&ry))
                        .then_some(Raw::Fence),
                    NodeKind::BlazeRoom => {
                        if dx.abs() <= 1 && dz.abs() <= 1 {
                            if ry == 1 {
                                return Some(Raw::Bricks);
                            }
                            if ry == 2 {
                                return Some(if dx == 0 && dz == 0 {
                                    Raw::Spawner
                                } else {
                                    Raw::Fence
                                });
                            }
                        }
                        None
                    }
                    NodeKind::WartRoom => {
                        if dx.abs() <= 3 && dz.abs() == 2 {
                            if ry == 0 {
                                return Some(Raw::SoulSand);
                            }
                            if ry == 1 {
                                return Some(Raw::Wart);
                            }
                        }
                        if dx.abs() <= 3 && dz.abs() == 3 && ry == 1 {
                            // Steps up to the walls, ascending away from the center.
                            return Some(Raw::Stairs(if dz > 0 { 2 } else { 0 }));
                        }
                        None
                    }
                }
            }
        }
    }

    fn edge_cell(&self, edge: &Edge, phase: Phase, x: i32, y: i32, z: i32) -> Option<Raw> {
        let (a, l) = edge.local(x, z);
        if !(edge.a0..=edge.a1).contains(&a) {
            return None;
        }
        let ry = y - self.y0;
        match (edge.kind, phase) {
            (EdgeKind::Corridor, Phase::Shell) => (l.abs() <= Edge::SHELL_HALF && (-1..=4).contains(&ry))
                .then_some(Raw::Bricks),
            (EdgeKind::Corridor, Phase::Carve) => {
                (l.abs() <= 1 && (1..=3).contains(&ry)).then_some(Raw::Air)
            }
            (EdgeKind::Corridor, Phase::Detail) => {
                // Fenced windows in the side walls.
                ((edge.d0 + 2..=edge.d1 - 2).contains(&a)
                    && (a - edge.d0) % 4 == 2
                    && l.abs() == 2
                    && ry == 2)
                    .then_some(Raw::Fence)
            }
            (EdgeKind::Bridge, Phase::Shell) => {
                (l.abs() <= Edge::SHELL_HALF && (-1..=0).contains(&ry)).then_some(Raw::Bricks)
            }
            (EdgeKind::Bridge, Phase::Carve) => {
                (l.abs() <= Edge::SHELL_HALF && (1..=4).contains(&ry)).then_some(Raw::Air)
            }
            (EdgeKind::Bridge, Phase::Detail) => {
                ((edge.d0..=edge.d1).contains(&a) && l.abs() == 2 && ry == 1).then_some(Raw::Fence)
            }
        }
    }

    /// Block state the fortress places at a world position, or `None` when the
    /// position is not touched by the structure (terrain stays).
    pub fn state_at(&self, x: i32, y: i32, z: i32) -> Option<u32> {
        let raw = self.raw(x, y, z)?;
        let s = states();
        Some(match raw {
            Raw::Bricks => s.bricks,
            Raw::Air => blocks::AIR,
            Raw::SoulSand => s.soul_sand,
            Raw::Spawner => s.spawner,
            Raw::Wart => s.wart,
            Raw::Stairs(dir) => stairs_state(dir),
            Raw::Fence => fence_state(
                connectable(self.raw(x, y, z - 1)),
                connectable(self.raw(x + 1, y, z)),
                connectable(self.raw(x, y, z + 1)),
                connectable(self.raw(x - 1, y, z)),
            ),
        })
    }

    /// Whether `(x, y, z)` lies inside a piece (shell included) of this fortress.
    pub fn contains_point(&self, x: i32, y: i32, z: i32) -> bool {
        if !self.bounds.contains(x, y, z) {
            return false;
        }
        let in_node = self.nodes.iter().any(|n| {
            let sh = n.shell_half();
            (x - n.cx).abs() <= sh && (z - n.cz).abs() <= sh
        });
        in_node
            || self.edges.iter().any(|e| {
                let (a, l) = e.local(x, z);
                (e.a0..=e.a1).contains(&a) && l.abs() <= Edge::SHELL_HALF
            })
    }
}

/// `RandomSpreadStructurePlacement.getPotentialStructureChunk` for the nether complexes.
pub fn potential_chunk(rx: i32, rz: i32) -> (i32, i32) {
    let seed = terrain::SEED as i64;
    let mut random = crate::worldgen::random::LegacyRandom::new(0);
    random.set_large_feature_with_salt(seed, rx, rz, SALT);
    let k = SPACING - SEPARATION;
    let l = random.next_int_bound(k);
    let m = random.next_int_bound(k);
    (rx * SPACING + l, rz * SPACING + m)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Complex {
    Fortress,
    Bastion,
}

/// Which complex (if any) the vanilla structure set places in region `(rx, rz)`, with the start
/// chunk. Selection follows `ChunkGenerator.tryGenerateStructures`: weighted pick (fortress 2,
/// bastion 3), a pick whose biome is invalid is dropped and the next one tried.
pub fn complex_at(rx: i32, rz: i32) -> Option<(Complex, i32, i32)> {
    let (cx, cz) = potential_chunk(rx, rz);
    let nether = crate::worldgen::dim::nether();
    // Fortress: biome at (chunk min x, 64, chunk min z); bastion: jigsaw start at the same corner.
    let biome = nether.biome_id_at(cx * 16, cz * 16);
    let basalt = crate::worldgen::surface::biome_registry_id("basalt_deltas");
    let mut list = vec![(Complex::Fortress, 2), (Complex::Bastion, 3)];
    let mut random = crate::worldgen::random::LegacyRandom::new(0);
    random.set_large_feature_seed(terrain::SEED as i64, cx, cz);
    let mut total: i32 = 5;
    while !list.is_empty() {
        let mut i = random.next_int_bound(total);
        let mut j = 0;
        for (_, w) in &list {
            i -= w;
            if i < 0 {
                break;
            }
            j += 1;
        }
        let (kind, weight) = list[j];
        let valid = match kind {
            Complex::Fortress => true,
            Complex::Bastion => biome != basalt,
        };
        if valid {
            return Some((kind, cx, cz));
        }
        list.remove(j);
        total -= weight;
    }
    None
}

/// The fortress placed in region `(rx, rz)` by the structure set, if the region holds one.
pub fn placed_fortress(rx: i32, rz: i32) -> Option<Arc<Fortress>> {
    match complex_at(rx, rz) {
        Some((Complex::Fortress, _, _)) => Some(fortress_for_region(rx, rz)),
        _ => None,
    }
}

fn build(rx: i32, rz: i32) -> Fortress {
    let mut rng = Rng::new(FORTRESS_SEED, rx, rz);
    let (pcx, pcz) = potential_chunk(rx, rz);
    let sx = pcx * 16 + 8;
    let sz = pcz * 16 + 8;
    let y0 = rng.range(50, 66);

    // Random spanning tree over the grid (randomized Prim).
    let n = 2 * GRID_HALF + 1;
    let cell = |i: i32, j: i32| ((j + GRID_HALF) * n + (i + GRID_HALF)) as usize;
    let mut visited = vec![false; (n * n) as usize];
    visited[cell(0, 0)] = true;
    let mut order: Vec<(i32, i32)> = vec![(0, 0)];
    let mut links: Vec<((i32, i32), (i32, i32))> = Vec::new();
    let target = rng.range(9, 15) as usize;
    let mut guard = 0;
    while order.len() < target && guard < 2000 {
        guard += 1;
        let (ci, cj) = order[rng.below(order.len() as u64) as usize];
        let (di, dj) = [(1, 0), (-1, 0), (0, 1), (0, -1)][rng.below(4) as usize];
        let (ni, nj) = (ci + di, cj + dj);
        if ni.abs() > GRID_HALF || nj.abs() > GRID_HALF || visited[cell(ni, nj)] {
            continue;
        }
        visited[cell(ni, nj)] = true;
        order.push((ni, nj));
        links.push(((ci, cj), (ni, nj)));
    }
    // A few extra loops between already placed neighbors.
    for _ in 0..2 {
        let (ci, cj) = order[rng.below(order.len() as u64) as usize];
        let (di, dj) = [(1, 0), (0, 1)][rng.below(2) as usize];
        let other = (ci + di, cj + dj);
        if other.0.abs() <= GRID_HALF
            && other.1.abs() <= GRID_HALF
            && visited[cell(other.0, other.1)]
            && !links.iter().any(|&(a, b)| (a == (ci, cj) && b == other) || (b == (ci, cj) && a == other))
        {
            links.push(((ci, cj), other));
        }
    }

    let mut kinds: Vec<NodeKind> = order
        .iter()
        .map(|&(i, j)| {
            if (i, j) == (0, 0) {
                NodeKind::Crossing
            } else {
                match rng.below(100) {
                    0..=24 => NodeKind::BlazeRoom,
                    25..=39 => NodeKind::WartRoom,
                    _ => NodeKind::Crossing,
                }
            }
        })
        .collect();
    if !kinds.contains(&NodeKind::BlazeRoom) {
        let last = kinds.len() - 1;
        kinds[last] = NodeKind::BlazeRoom;
    }
    let nodes: Vec<Node> = order
        .iter()
        .zip(&kinds)
        .map(|(&(i, j), &kind)| Node {
            kind,
            cx: sx + i * NODE_PITCH,
            cz: sz + j * NODE_PITCH,
        })
        .collect();
    let node_at = |g: (i32, i32)| -> &Node {
        let idx = order.iter().position(|&o| o == g).expect("node exists");
        &nodes[idx]
    };

    let mut edges = Vec::new();
    for &(ga, gb) in &links {
        let (na, nb) = (node_at(ga), node_at(gb));
        let kind = if rng.below(2) == 0 { EdgeKind::Bridge } else { EdgeKind::Corridor };
        let (lo, hi) = if na.cx != nb.cx {
            if na.cx < nb.cx { (na, nb) } else { (nb, na) }
        } else if na.cz < nb.cz {
            (na, nb)
        } else {
            (nb, na)
        };
        let axis = if na.cx != nb.cx { 0 } else { 1 };
        let (c_lo, c_hi, fixed) = if axis == 0 {
            (lo.cx, hi.cx, lo.cz)
        } else {
            (lo.cz, hi.cz, lo.cx)
        };
        let (h_lo, h_hi) = (lo.kind.half(), hi.kind.half());
        edges.push(Edge {
            kind,
            axis,
            fixed,
            a0: c_lo + h_lo,
            a1: c_hi - h_hi,
            d0: c_lo + h_lo + 2,
            d1: c_hi - h_hi - 2,
        });
    }

    // Bounds.
    let mut min = [i32::MAX, y0 - 1, i32::MAX];
    let mut max = [i32::MIN, y0 + TOP_OFFSET, i32::MIN];
    for node in &nodes {
        let sh = node.shell_half();
        min[0] = min[0].min(node.cx - sh);
        min[2] = min[2].min(node.cz - sh);
        max[0] = max[0].max(node.cx + sh);
        max[2] = max[2].max(node.cz + sh);
    }
    let bounds = BBox { min, max };

    let spawners = nodes
        .iter()
        .filter(|n| n.kind == NodeKind::BlazeRoom)
        .map(|n| [n.cx, y0 + 2, n.cz])
        .collect();

    let mut pillars = Vec::new();
    for node in &nodes {
        let sh = node.shell_half();
        for (dx, dz) in [(-sh, -sh), (sh, -sh), (-sh, sh), (sh, sh)] {
            pillars.push((node.cx + dx, node.cz + dz));
        }
    }
    for edge in &edges {
        if edge.kind != EdgeKind::Bridge {
            continue;
        }
        let mut a = edge.d0;
        while a <= edge.d1 {
            for l in [-2, 2] {
                pillars.push(if edge.axis == 0 { (a, edge.fixed + l) } else { (edge.fixed + l, a) });
            }
            a += 4;
        }
    }

    let mut walkable = Vec::new();
    for node in &nodes {
        let h = node.kind.half();
        let step = if node.kind == NodeKind::BlazeRoom { 3 } else { 2 };
        let mut dx = -h + 1;
        while dx < h {
            let mut dz = -h + 1;
            while dz < h {
                // Keep the central spawner platform free.
                if !(node.kind == NodeKind::BlazeRoom && dx.abs() <= 1 && dz.abs() <= 1) {
                    walkable.push([node.cx + dx, y0 + 1, node.cz + dz]);
                }
                dz += step;
            }
            dx += step;
        }
    }
    for edge in &edges {
        let mut a = edge.d0;
        while a <= edge.d1 {
            walkable.push(if edge.axis == 0 {
                [a, y0 + 1, edge.fixed]
            } else {
                [edge.fixed, y0 + 1, a]
            });
            a += 2;
        }
    }

    let mut fortress = Fortress {
        region: (rx, rz),
        y0,
        nodes,
        edges,
        bounds,
        spawners,
        pillars,
        walkable: Vec::new(),
    };
    // Keep only cells with a free body space and a solid floor.
    fortress.walkable = walkable
        .into_iter()
        .filter(|&[x, y, z]| {
            fortress.state_at(x, y, z) == Some(blocks::AIR)
                && fortress.state_at(x, y + 1, z) == Some(blocks::AIR)
                && fortress.state_at(x, y - 1, z).is_some_and(blocks::is_solid)
        })
        .collect();
    fortress
}

fn cache() -> &'static Mutex<HashMap<(i32, i32), Arc<Fortress>>> {
    static CACHE: OnceLock<Mutex<HashMap<(i32, i32), Arc<Fortress>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The fortress layout of region `(rx, rz)` built from its start chunk (whether or not the
/// structure set actually places a fortress there; see [`placed_fortress`]).
pub fn fortress_for_region(rx: i32, rz: i32) -> Arc<Fortress> {
    let mut guard = cache().lock().unwrap_or_else(|e| e.into_inner());
    guard
        .entry((rx, rz))
        .or_insert_with(|| Arc::new(build(rx, rz)))
        .clone()
}

/// Fortresses whose region intersects the square of half size `range` around `(x, z)`.
pub fn fortresses_near(x: f64, z: f64, range: f64) -> Vec<Arc<Fortress>> {
    // Fortresses reach ~45 blocks beyond their region cell.
    let rx0 = ((x - range - 48.0).floor() as i32).div_euclid(REGION_SIZE);
    let rx1 = ((x + range + 48.0).floor() as i32).div_euclid(REGION_SIZE);
    let rz0 = ((z - range - 48.0).floor() as i32).div_euclid(REGION_SIZE);
    let rz1 = ((z + range + 48.0).floor() as i32).div_euclid(REGION_SIZE);
    let mut out = Vec::new();
    for rx in rx0..=rx1 {
        for rz in rz0..=rz1 {
            out.extend(placed_fortress(rx, rz));
        }
    }
    out
}

/// Whether a block position is inside a fortress ("inside fortress bounds" for mob spawning).
pub fn inside_fortress(x: i32, y: i32, z: i32) -> bool {
    let rx = x.div_euclid(REGION_SIZE);
    let rz = z.div_euclid(REGION_SIZE);
    (rx - 1..=rx + 1).any(|a| (rz - 1..=rz + 1).any(|b| placed_fortress(a, b).is_some_and(|f| f.contains_point(x, y, z))))
}

fn index(x: usize, y: i32, z: usize) -> usize {
    ((y as usize) << 8) | (z << 4) | x
}

/// Applies the fortress pieces overlapping chunk `(chunk_x, chunk_z)` to its
/// block data (`index = (y << 8) | (z << 4) | x`).
pub fn apply_to_chunk(data: &mut [u16], chunk_x: i32, chunk_z: i32) {
    let rx = (chunk_x * 16).div_euclid(REGION_SIZE);
    let rz = (chunk_z * 16).div_euclid(REGION_SIZE);
    for a in rx - 1..=rx + 1 {
        for b in rz - 1..=rz + 1 {
            if let Some(f) = placed_fortress(a, b) {
                apply_fortress(&f, data, chunk_x, chunk_z);
            }
        }
    }
}

fn apply_fortress(fortress: &Fortress, data: &mut [u16], chunk_x: i32, chunk_z: i32) {
    if !fortress.bounds.overlaps_chunk(chunk_x, chunk_z) {
        return;
    }
    let (base_x, base_z) = (chunk_x * 16, chunk_z * 16);
    let b = &fortress.bounds;
    for lz in 0..16_usize {
        let z = base_z + lz as i32;
        if z < b.min[2] || z > b.max[2] {
            continue;
        }
        for lx in 0..16_usize {
            let x = base_x + lx as i32;
            if x < b.min[0] || x > b.max[0] {
                continue;
            }
            for y in b.min[1]..=b.max[1] {
                if let Some(state) = fortress.state_at(x, y, z) {
                    data[index(lx, y, lz)] = state as u16;
                }
            }
        }
    }
    // Pillars only fill air/lava below the floor; terrain stops them.
    for &(x, z) in &fortress.pillars {
        if x < base_x || x >= base_x + 16 || z < base_z || z >= base_z + 16 {
            continue;
        }
        let (lx, lz) = ((x - base_x) as usize, (z - base_z) as usize);
        let mut y = fortress.y0 - 2;
        while y >= 1 {
            let slot = &mut data[index(lx, y, lz)];
            let here = u32::from(*slot);
            if here == blocks::AIR || here == blocks::LAVA {
                *slot = states().bricks as u16;
                y -= 1;
            } else {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assemble(fortress: &Fortress) -> HashMap<(i32, i32), Vec<u16>> {
        let (cx0, cx1) = (fortress.bounds.min[0].div_euclid(16), fortress.bounds.max[0].div_euclid(16));
        let (cz0, cz1) = (fortress.bounds.min[2].div_euclid(16), fortress.bounds.max[2].div_euclid(16));
        let mut out = HashMap::new();
        for cx in cx0..=cx1 {
            for cz in cz0..=cz1 {
                let mut data = vec![blocks::AIR as u16; 256 * 256];
                apply_to_chunk(&mut data, cx, cz);
                out.insert((cx, cz), data);
            }
        }
        out
    }

    #[test]
    fn generation_is_deterministic_and_inside_region() {
        for (rx, rz) in [(0, 0), (1, -1), (-3, 2)] {
            let a = build(rx, rz);
            let b = build(rx, rz);
            assert_eq!(a.nodes, b.nodes);
            assert_eq!(a.edges, b.edges);
            assert_eq!(a.bounds, b.bounds);
            assert_eq!(a.spawners, b.spawners);
            assert!(a.bounds.min[0] >= rx * REGION_SIZE && a.bounds.max[0] < (rx + 1) * REGION_SIZE);
            assert!(a.bounds.min[2] >= rz * REGION_SIZE && a.bounds.max[2] < (rz + 1) * REGION_SIZE);
            assert!(!a.spawners.is_empty());
            assert!(a.nodes.len() >= 9);
            // Different regions differ.
        }
        assert_ne!(build(0, 0).nodes[0], build(1, 0).nodes[0]);
        // Cached region equals a fresh build.
        assert_eq!(fortress_for_region(2, 2).nodes, build(2, 2).nodes);
    }

    #[test]
    fn graph_is_connected() {
        let f = build(0, 0);
        let mut reached = vec![false; f.nodes.len()];
        reached[0] = true;
        let mut changed = true;
        while changed {
            changed = false;
            for e in &f.edges {
                let ends: Vec<usize> = f
                    .nodes
                    .iter()
                    .enumerate()
                    .filter(|(_, n)| {
                        let c = if e.axis == 0 { (n.cx, n.cz) } else { (n.cz, n.cx) };
                        let touches = (c.0 - n.kind.half() == e.a1 || c.0 + n.kind.half() == e.a0) && c.1 == e.fixed;
                        touches
                    })
                    .map(|(i, _)| i)
                    .collect();
                if ends.len() == 2 && (reached[ends[0]] != reached[ends[1]]) {
                    reached[ends[0]] = true;
                    reached[ends[1]] = true;
                    changed = true;
                }
            }
        }
        assert!(reached.iter().all(|r| *r), "all nodes connected: {reached:?}");
    }

    #[test]
    fn chunks_match_pure_function_across_borders() {
        let f = fortress_for_region(0, 0);
        let chunks = assemble(&f);
        let mut compared = 0;
        let mut seams_with_blocks = 0;
        for x in f.bounds.min[0]..=f.bounds.max[0] {
            for z in f.bounds.min[2]..=f.bounds.max[2] {
                for y in f.bounds.min[1]..=f.bounds.max[1] {
                    let data = &chunks[&(x.div_euclid(16), z.div_euclid(16))];
                    let got = u32::from(data[index(x.rem_euclid(16) as usize, y, z.rem_euclid(16) as usize)]);
                    let want = f.state_at(x, y, z).unwrap_or(blocks::AIR);
                    assert_eq!(got, want, "mismatch at {x} {y} {z}");
                    compared += 1;
                    if (x.rem_euclid(16) == 0 || z.rem_euclid(16) == 0) && want != blocks::AIR {
                        seams_with_blocks += 1;
                    }
                }
            }
        }
        assert!(compared > 10_000);
        assert!(seams_with_blocks > 0, "fortress should cross at least one chunk border");
    }

    #[test]
    fn passages_are_open_and_rooms_hold_spawners() {
        let f = fortress_for_region(0, 0);
        // Every walkable cell has two free blocks (feet + head) and a solid floor.
        for &[x, y, z] in &f.walkable {
            assert_eq!(f.state_at(x, y, z), Some(blocks::AIR), "feet at {x} {y} {z}");
            assert_eq!(f.state_at(x, y + 1, z), Some(blocks::AIR), "head at {x} {y} {z}");
            let floor = f.state_at(x, y - 1, z).expect("floor");
            assert!(blocks::is_solid(floor));
        }
        for &[x, y, z] in &f.spawners {
            assert_eq!(f.state_at(x, y, z), Some(SPAWNER_STATE));
            assert!(f.contains_point(x, y, z));
            assert!(inside_fortress(x, y, z));
        }
        assert!(!inside_fortress(f.bounds.min[0] - 10, f.y0, f.bounds.min[2] - 10));
        assert!(!inside_fortress(f.nodes[0].cx, f.y0 + 40, f.nodes[0].cz));
    }

    #[test]
    fn fences_connect_to_neighbors() {
        let f = fortress_for_region(0, 0);
        let mut checked = 0;
        for x in f.bounds.min[0]..=f.bounds.max[0] {
            for z in f.bounds.min[2]..=f.bounds.max[2] {
                if let Some(state) = f.state_at(x, f.y0 + 1, z) {
                    if blocks::by_state(state).is_some_and(|d| d.name == "nether_brick_fence") {
                        let def = blocks::by_state(state).unwrap();
                        let north = f.state_at(x, f.y0 + 1, z - 1).is_some_and(|s| {
                            blocks::by_state(s).is_some_and(|d| d.name == "nether_brick_fence")
                        });
                        let want = if north { "true" } else { "false" };
                        let got = def.prop_value(state, "north").unwrap();
                        if north {
                            assert_eq!(got, want);
                        }
                        checked += 1;
                    }
                }
            }
        }
        assert!(checked > 0);
    }

    #[test]
    fn terrain_hook_places_fortress_in_nether_chunks() {
        let f = fortress_for_region(0, 0);
        let (cx, cz) = (f.nodes[0].cx.div_euclid(16), f.nodes[0].cz.div_euclid(16));
        let data = crate::nether::chunk_blocks_copy(cx, cz);
        let bricks = states().bricks as u16;
        assert!(data.iter().any(|&s| s == bricks), "chunk contains nether bricks");
        let empty = (0..25)
            .flat_map(|a| (0..25).map(move |b| (a, b)))
            .find(|&(a, b)| !f.bounds.overlaps_chunk(a, b))
            .expect("some chunk of the region has no fortress");
        let far = crate::nether::chunk_blocks_copy(empty.0, empty.1);
        assert!(!far.iter().any(|&s| s == bricks));
    }
}
