//! Ocean monument (`OceanMonumentPieces` / `OceanMonumentStructure`): the room graph (a 5x5x3
//! grid of 8x4x8 rooms with random passages kept connected to the entrance), the fitted room
//! pieces (entry, core with gold, simple / double rooms, sealed sponge rooms, wings, penthouse)
//! and the prismarine shell, all placed on a water filled box carved out of the sea floor.
//!
//! Placement: `random_spread` spacing 32, separation 5, salt 10387313, triangular; deep ocean
//! start biome and an all-ocean/river surrounding within 29 blocks.
//!
//! Everything is built in one frame (`a` along the building width, `b` along its depth, `y` up,
//! the entrance at `b = 21`) which is then mapped to the world by the building's orientation.
//!
//! Simplified compared to vanilla: the middle/upper side walls and the roof piece are replaced by
//! the room roofs, and double/triple rooms share a generic shell. Elder guardians (penthouse and
//! both wings) and a few guardians are exposed as spawn positions for the entity manager.

use std::sync::Arc;

use super::{
    canvas::{Baked, Canvas},
    data::{FreqMethod, RandomSpread, Spread},
    template::{BBox, JRandom},
};
use crate::{blocks, terrain, wgblocks};

pub const SPACING: i32 = 32;
pub const SEPARATION: i32 = 5;
pub const SALT: i32 = 10_387_313;
/// Chunk radius around a chunk in which a monument start can put blocks into it.
pub const REACH_CHUNKS: i32 = 6;
const BASE_Y: i32 = 39;
const SIZE: i32 = 58;

pub fn placement() -> RandomSpread {
    RandomSpread {
        spacing: SPACING,
        separation: SEPARATION,
        salt: SALT,
        spread: Spread::Triangular,
        frequency: 1.0,
        method: FreqMethod::Default,
        exclusion: None,
    }
}

// ---------------------------------------------------------------- room graph

const DOWN: usize = 0;
const UP: usize = 1;
const NORTH: usize = 2;
const SOUTH: usize = 3;
const WEST: usize = 4;
const EAST: usize = 5;
const STEPS: [[i32; 3]; 6] = [[0, -1, 0], [0, 1, 0], [0, 0, -1], [0, 0, 1], [-1, 0, 0], [1, 0, 0]];

fn room_index(x: i32, y: i32, z: i32) -> usize {
    (y * 25 + z * 5 + x) as usize
}

const SOURCE_INDEX: usize = 2;
const TOP_CONNECT_INDEX: usize = 52;
const LEFT_WING_CONNECT_INDEX: usize = 25;
const RIGHT_WING_CONNECT_INDEX: usize = 29;

#[derive(Clone, Debug, Default)]
struct RoomDef {
    index: usize,
    exists: bool,
    connections: [Option<usize>; 6],
    opening: [bool; 6],
    claimed: bool,
    scan: i32,
}

impl RoomDef {
    fn special(&self) -> bool {
        self.index >= 75
    }

    fn count_openings(&self) -> usize {
        self.opening.iter().filter(|o| **o).count()
    }
}

struct Graph {
    rooms: Vec<RoomDef>,
    /// Shuffled fitting order (rooms, then the fake rooms).
    order: Vec<usize>,
    core: usize,
}

impl Graph {
    fn connect(&mut self, a: usize, dir: usize, b: usize) {
        self.rooms[a].connections[dir] = Some(b);
        self.rooms[b].connections[dir ^ 1] = Some(a);
    }

    fn find_source(&mut self, room: usize, search: i32) -> bool {
        if self.rooms[room].index == SOURCE_INDEX {
            return true;
        }
        self.rooms[room].scan = search;
        for d in 0..6 {
            if let Some(next) = self.rooms[room].connections[d] {
                if self.rooms[room].opening[d] && self.rooms[next].scan != search && self.find_source(next, search) {
                    return true;
                }
            }
        }
        false
    }
}

/// A fitted room piece: the cells it covers (as room-graph slots) and its size in rooms.
#[derive(Clone, Debug)]
struct Fitted {
    kind: RoomKind,
    /// Origin cell `(x, y, z)` index and size in cells.
    cell: (i32, i32, i32),
    size: (i32, i32, i32),
    /// Room-graph slots of the covered cells, `x` fastest, then `z`, then `y`.
    slots: Vec<usize>,
    design: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RoomKind {
    Entry,
    Core,
    Simple,
    SimpleTop,
    DoubleX,
    DoubleY,
    DoubleZ,
    DoubleXY,
    DoubleYZ,
}

struct Layout {
    graph: Graph,
    pieces: Vec<Fitted>,
    wing_designs: [i32; 2],
}

fn cell_of(index: usize) -> (i32, i32, i32) {
    ((index % 5) as i32, (index / 25) as i32, (index / 5 % 5) as i32)
}

fn generate_graph(rng: &mut JRandom) -> Graph {
    let mut rooms: Vec<RoomDef> = (0..78).map(|i| RoomDef { index: i, ..Default::default() }).collect();
    let mut add = |x: i32, y: i32, z: i32| rooms[room_index(x, y, z)].exists = true;
    for x in 0..5 {
        for z in 0..4 {
            add(x, 0, z);
        }
    }
    for x in 0..5 {
        for z in 0..4 {
            add(x, 1, z);
        }
    }
    for x in 1..4 {
        for z in 0..2 {
            add(x, 2, z);
        }
    }
    rooms[75].index = 1003;
    rooms[76].index = 1001;
    rooms[77].index = 1002;
    let mut g = Graph { rooms, order: Vec::new(), core: 0 };
    for y in 0..3 {
        for z in 0..5 {
            for x in 0..5 {
                let i = room_index(x, y, z);
                if !g.rooms[i].exists {
                    continue;
                }
                for (d, s) in STEPS.iter().enumerate() {
                    let (nx, ny, nz) = (x + s[0], y + s[1], z + s[2]);
                    if (0..5).contains(&nx) && (0..5).contains(&nz) && (0..3).contains(&ny) {
                        let n = room_index(nx, ny, nz);
                        if g.rooms[n].exists {
                            let dir = if nz == z { d } else { d ^ 1 };
                            g.connect(i, dir, n);
                        }
                    }
                }
            }
        }
    }
    // Fake rooms mark the passages to the top tower and the two wings.
    g.connect(TOP_CONNECT_INDEX, UP, 77);
    g.connect(LEFT_WING_CONNECT_INDEX, SOUTH, 75);
    g.connect(RIGHT_WING_CONNECT_INDEX, SOUTH, 76);
    for f in [75, 76, 77] {
        g.rooms[f].claimed = true;
    }
    g.rooms[SOURCE_INDEX].claimed = true;
    // (the vanilla fake room indices 1001/1002/1003 only matter as "special"; slots are ours)
    let core = room_index(rng.next_int_bound(4), 0, 2);
    g.core = core;
    g.rooms[core].claimed = true;
    let east = g.rooms[core].connections[EAST].expect("core east");
    let north = g.rooms[core].connections[NORTH].expect("core north");
    let east_north = g.rooms[east].connections[NORTH].expect("core east north");
    for r in [core, east, north, east_north] {
        g.rooms[r].claimed = true;
        let up = g.rooms[r].connections[UP].expect("core up");
        g.rooms[up].claimed = true;
    }
    let mut list: Vec<usize> = (0..78).filter(|i| g.rooms[*i].exists).collect();
    for &i in &list {
        for d in 0..6 {
            g.rooms[i].opening[d] = g.rooms[i].connections[d].is_some();
        }
    }
    for d in 0..6 {
        g.rooms[77].opening[d] = g.rooms[77].connections[d].is_some();
    }
    rng.shuffle(&mut list);
    let mut search = 1;
    for &room in &list {
        let (mut done, mut tries) = (0, 0);
        while done < 2 && tries < 5 {
            tries += 1;
            let l = rng.next_int_bound(6) as usize;
            if g.rooms[room].opening[l] {
                let other = g.rooms[room].connections[l].expect("opening has connection");
                g.rooms[room].opening[l] = false;
                g.rooms[other].opening[l ^ 1] = false;
                let a = g.find_source(room, search);
                search += 1;
                let ok = a && {
                    let b = g.find_source(other, search);
                    search += 1;
                    b
                };
                if ok {
                    done += 1;
                } else {
                    g.rooms[room].opening[l] = true;
                    g.rooms[other].opening[l ^ 1] = true;
                }
            }
        }
    }
    for f in [75, 76, 77] {
        list.push(f);
    }
    g.order = list;
    g
}

/// `fits` of the vanilla room fitters: an opening toward an unclaimed neighbour.
fn can_join(g: &Graph, room: usize, d: usize) -> Option<usize> {
    let n = g.rooms[room].connections[d]?;
    (g.rooms[room].opening[d] && !g.rooms[n].claimed).then_some(n)
}

fn fit_rooms(g: &mut Graph, rng: &mut JRandom) -> Vec<Fitted> {
    let order = g.order.clone();
    let mut out = Vec::new();
    for &r in &order {
        if g.rooms[r].claimed || g.rooms[r].special() {
            continue;
        }
        let c = cell_of(r);
        // FitDoubleXYRoom
        if let (Some(e), Some(u)) = (can_join(g, r, EAST), can_join(g, r, UP)) {
            if let Some(eu) = can_join(g, e, UP) {
                for s in [r, e, u, eu] {
                    g.rooms[s].claimed = true;
                }
                out.push(Fitted { kind: RoomKind::DoubleXY, cell: c, size: (2, 2, 1), slots: vec![r, e, u, eu], design: 0 });
                continue;
            }
        }
        // FitDoubleYZRoom
        if let (Some(n), Some(u)) = (can_join(g, r, NORTH), can_join(g, r, UP)) {
            if let Some(nu) = can_join(g, n, UP) {
                for s in [r, n, u, nu] {
                    g.rooms[s].claimed = true;
                }
                out.push(Fitted { kind: RoomKind::DoubleYZ, cell: c, size: (1, 2, 2), slots: vec![r, n, u, nu], design: 0 });
                continue;
            }
        }
        for (dir, kind, size) in [
            (NORTH, RoomKind::DoubleZ, (1, 1, 2)),
            (EAST, RoomKind::DoubleX, (2, 1, 1)),
            (UP, RoomKind::DoubleY, (1, 2, 1)),
        ] {
            if let Some(n) = can_join(g, r, dir) {
                g.rooms[r].claimed = true;
                g.rooms[n].claimed = true;
                out.push(Fitted { kind, cell: c, size, slots: vec![r, n], design: 0 });
                break;
            }
        }
        if g.rooms[r].claimed {
            continue;
        }
        let o = g.rooms[r].opening;
        g.rooms[r].claimed = true;
        if !o[WEST] && !o[EAST] && !o[NORTH] && !o[SOUTH] && !o[UP] {
            out.push(Fitted { kind: RoomKind::SimpleTop, cell: c, size: (1, 1, 1), slots: vec![r], design: 0 });
        } else {
            let design = rng.next_int_bound(3);
            out.push(Fitted { kind: RoomKind::Simple, cell: c, size: (1, 1, 1), slots: vec![r], design });
        }
    }
    out
}

fn layout(rng: &mut JRandom) -> Layout {
    let mut graph = generate_graph(rng);
    let mut pieces = vec![
        Fitted { kind: RoomKind::Entry, cell: cell_of(SOURCE_INDEX), size: (1, 1, 1), slots: vec![SOURCE_INDEX], design: 0 },
        Fitted { kind: RoomKind::Core, cell: cell_of(graph.core), size: (2, 2, 2), slots: vec![graph.core], design: 0 },
    ];
    let fitted = fit_rooms(&mut graph, rng);
    pieces.extend(fitted);
    let j = rng.next_int();
    Layout { graph, pieces, wing_designs: [j & 1, j.wrapping_add(1) & 1] }
}

// ---------------------------------------------------------------- block drawing

struct Draw<'a> {
    c: &'a mut Canvas,
    base: [i32; 3],
    dir: u8,
    off: [i32; 3],
    rng: JRandom,
    ground: &'a dyn Fn(i32, i32) -> i32,
}

struct Blocks {
    gray: u32,
    light: u32,
    black: u32,
    lamp: u32,
    gold: u32,
    sponge: u32,
}

fn blk() -> &'static Blocks {
    static B: std::sync::OnceLock<Blocks> = std::sync::OnceLock::new();
    B.get_or_init(|| Blocks {
        gray: wgblocks::state("prismarine"),
        light: wgblocks::state("prismarine_bricks"),
        black: wgblocks::state("dark_prismarine"),
        lamp: wgblocks::state("sea_lantern"),
        gold: wgblocks::state("gold_block"),
        sponge: wgblocks::state("wet_sponge"),
    })
}

impl Draw<'_> {
    /// World position of the frame position `(a, y, b)` (already including the piece offset).
    fn world(&self, a: i32, y: i32, b: i32) -> [i32; 3] {
        let (mx, my, mz) = (self.base[0], self.base[1], self.base[2]);
        let (wx, wz) = match self.dir {
            0 => (mx + a, mz + SIZE - 1 - b), // north
            1 => (mx + b, mz + a),            // east
            2 => (mx + a, mz + b),            // south
            _ => (mx + SIZE - 1 - b, mz + a), // west
        };
        [wx, my + y, wz]
    }

    fn put(&mut self, state: u32, x: i32, y: i32, z: i32) {
        let w = self.world(x + self.off[0], y + self.off[1], z + self.off[2]);
        self.c.set(w[0], w[1], w[2], state);
    }

    fn peek(&self, x: i32, y: i32, z: i32) -> Option<u32> {
        let w = self.world(x + self.off[0], y + self.off[1], z + self.off[2]);
        self.c.get(w[0], w[1], w[2])
    }

    #[allow(clippy::too_many_arguments)]
    fn fill(&mut self, x0: i32, y0: i32, z0: i32, x1: i32, y1: i32, z1: i32, state: u32) {
        for y in y0..=y1 {
            for x in x0..=x1 {
                for z in z0..=z1 {
                    self.put(state, x, y, z);
                }
            }
        }
    }

    /// `generateWaterBox`: water below the sea level, air above (replaces anything but ice/water).
    #[allow(clippy::too_many_arguments)]
    fn water(&mut self, x0: i32, y0: i32, z0: i32, x1: i32, y1: i32, z1: i32) {
        for y in y0..=y1 {
            for x in x0..=x1 {
                for z in z0..=z1 {
                    let w = self.world(x + self.off[0], y + self.off[1], z + self.off[2]);
                    let s = if w[1] >= terrain::SEA_LEVEL { blocks::AIR } else { blocks::WATER };
                    self.c.set(w[0], w[1], w[2], s);
                }
            }
        }
    }

    /// `generateBoxOnFillOnly`: only replaces water.
    #[allow(clippy::too_many_arguments)]
    fn fill_only(&mut self, x0: i32, y0: i32, z0: i32, x1: i32, y1: i32, z1: i32, state: u32) {
        for y in y0..=y1 {
            for x in x0..=x1 {
                for z in z0..=z1 {
                    if self.peek(x, y, z) == Some(blocks::WATER) {
                        self.put(state, x, y, z);
                    }
                }
            }
        }
    }

    /// `fillColumnDown`: fills from `y` down to the sea floor.
    fn column_down(&mut self, state: u32, x: i32, y: i32, z: i32) {
        let w = self.world(x + self.off[0], y + self.off[1], z + self.off[2]);
        let floor = (self.ground)(w[0], w[2]);
        let mut yy = w[1];
        while yy > floor && yy > terrain::MIN_Y {
            self.c.set(w[0], yy, w[2], state);
            yy -= 1;
        }
    }

    fn default_floor(&mut self, xo: i32, zo: i32, opening: bool) {
        let b = blk();
        if opening {
            self.fill(xo, 0, zo, xo + 2, 0, zo + 7, b.light);
            self.fill(xo + 5, 0, zo, xo + 7, 0, zo + 7, b.light);
            self.fill(xo + 3, 0, zo, xo + 4, 0, zo + 2, b.light);
            self.fill(xo + 3, 0, zo + 5, xo + 4, 0, zo + 7, b.light);
            self.fill(xo + 3, 0, zo + 2, xo + 4, 0, zo + 2, b.gray);
            self.fill(xo + 3, 0, zo + 5, xo + 4, 0, zo + 5, b.gray);
            self.fill(xo + 2, 0, zo + 3, xo + 2, 0, zo + 4, b.gray);
            self.fill(xo + 5, 0, zo + 3, xo + 5, 0, zo + 4, b.gray);
        } else {
            self.fill(xo, 0, zo, xo + 7, 0, zo + 7, b.light);
            self.fill(xo + 1, 0, zo + 1, xo + 6, 0, zo + 6, b.gray);
        }
    }
}

// ---------------------------------------------------------------- main building

fn main_building(d: &mut Draw) {
    let b = blk();
    d.off = [0, 0, 0];
    let top = (terrain::SEA_LEVEL.max(64)) - BASE_Y;
    d.water(0, 0, 0, SIZE, top, SIZE);
    // Floor of the whole building body.
    d.fill(7, 0, 21, 50, 0, 57, b.gray);
    wing(d, false, 0);
    wing(d, true, 33);
    entrance_archs(d);
    entrance_wall(d);
    lower_wall(d);
    // Foundation pads on the rim, reaching down to the sea floor.
    for j in 0..7 {
        let mut k = 0;
        while k < 7 {
            if k == 0 && j == 3 {
                k = 6;
            }
            let (l, i1) = (j * 9, k * 9);
            for j1 in 0..4 {
                for k1 in 0..4 {
                    d.put(b.light, l + j1, 0, i1 + k1);
                    d.column_down(b.light, l + j1, -1, i1 + k1);
                }
            }
            if j == 0 || j == 6 {
                k += 1;
            } else {
                k += 6;
            }
        }
    }
    for j in 0..5 {
        d.water(-1 - j, j * 2, -1 - j, -1 - j, 23, 58 + j);
        d.water(58 + j, j * 2, -1 - j, 58 + j, 23, 58 + j);
        d.water(-j, j * 2, -1 - j, 57 + j, 23, -1 - j);
        d.water(-j, j * 2, 58 + j, 57 + j, 23, 58 + j);
    }
}

fn wing(d: &mut Draw, right: bool, xo: i32) {
    let b = blk();
    d.fill(xo, 0, 0, xo + 24, 0, 20, b.gray);
    d.water(xo, 1, 0, xo + 24, 10, 20);
    for i in 0..4 {
        d.fill(xo + i, i + 1, i, xo + i, i + 1, 20, b.light);
        d.fill(xo + i + 7, i + 5, i + 7, xo + i + 7, i + 5, 20, b.light);
        d.fill(xo + 17 - i, i + 5, i + 7, xo + 17 - i, i + 5, 20, b.light);
        d.fill(xo + 24 - i, i + 1, i, xo + 24 - i, i + 1, 20, b.light);
        d.fill(xo + i + 1, i + 1, i, xo + 17 - i, i + 1, i, b.light);
        d.fill(xo + i + 5, i + 5, i + 7, xo + i + 7, i + 5, i + 7, b.light);
        d.fill(xo + 17 - i, i + 5, i + 7, xo + 19 - i, i + 5, i + 7, b.light);
        d.fill(xo + 18 - i, i + 1, i, xo + 23 - i, i + 1, i, b.light);
    }
    d.fill(xo + 4, 4, 4, xo + 6, 4, 20, b.gray);
    d.fill(xo + 7, 4, 4, xo + 17, 4, 6, b.gray);
    d.fill(xo + 18, 4, 4, xo + 20, 4, 20, b.gray);
    d.fill(xo + 11, 8, 11, xo + 13, 8, 20, b.gray);
    d.put(b.light, xo + 12, 9, 12);
    d.put(b.light, xo + 12, 9, 15);
    d.put(b.light, xo + 12, 9, 18);
    let i1 = xo + if right { 19 } else { 5 };
    let j1 = xo + if right { 5 } else { 19 };
    let mut k = 20;
    while k >= 5 {
        d.put(b.light, i1, 5, k);
        k -= 3;
    }
    let mut l = 19;
    while l >= 7 {
        d.put(b.light, j1, 5, l);
        l -= 3;
    }
    for i2 in 0..4 {
        let j2 = if right { 24 - (17 - i2 * 3) } else { 17 - i2 * 3 };
        d.put(b.light, xo + j2, 5, 5);
    }
    d.put(b.light, j1, 5, 5);
    d.fill(xo + 11, 1, 12, xo + 13, 7, 12, b.gray);
    d.fill(xo + 12, 1, 11, xo + 12, 7, 13, b.gray);
}

fn entrance_archs(d: &mut Draw) {
    let b = blk();
    let (gray, light, black) = (b.gray, b.light, b.black);
    d.fill(15, 0, 21, 42, 0, 21, gray);
    d.water(26, 1, 21, 31, 3, 21);
    for (x0, y0, x1, y1) in [
        (21, 12, 36, 12),
        (17, 11, 40, 11),
        (16, 10, 41, 10),
        (15, 7, 42, 9),
        (16, 6, 41, 6),
        (17, 5, 40, 5),
        (21, 4, 36, 4),
        (22, 3, 26, 3),
        (31, 3, 35, 3),
        (23, 2, 25, 2),
        (32, 2, 34, 2),
    ] {
        d.fill(x0, y0, 21, x1, y1, 21, gray);
    }
    d.fill(28, 4, 20, 29, 4, 21, light);
    for (x, y) in [(27, 3), (30, 3), (26, 2), (31, 2), (25, 1), (32, 1)] {
        d.put(light, x, y, 21);
    }
    for i in 0..7 {
        d.put(black, 28 - i, 6 + i, 21);
        d.put(black, 29 + i, 6 + i, 21);
    }
    for i in 0..4 {
        d.put(black, 28 - i, 9 + i, 21);
        d.put(black, 29 + i, 9 + i, 21);
    }
    d.put(black, 28, 12, 21);
    d.put(black, 29, 12, 21);
    for i in 0..3 {
        d.put(black, 22 - i * 2, 8, 21);
        d.put(black, 22 - i * 2, 9, 21);
        d.put(black, 35 + i * 2, 8, 21);
        d.put(black, 35 + i * 2, 9, 21);
    }
    d.water(15, 13, 21, 42, 15, 21);
    for (x0, y0, x1, y1) in [
        (15, 1, 15, 6),
        (16, 1, 16, 5),
        (17, 1, 20, 4),
        (21, 1, 21, 3),
        (22, 1, 22, 2),
        (23, 1, 24, 1),
        (42, 1, 42, 6),
        (41, 1, 41, 5),
        (37, 1, 40, 4),
        (36, 1, 36, 3),
        (33, 1, 34, 1),
        (35, 1, 35, 2),
    ] {
        d.water(x0, y0, 21, x1, y1, 21);
    }
}

fn entrance_wall(d: &mut Draw) {
    let b = blk();
    d.fill(21, 0, 22, 36, 0, 36, b.gray);
    d.water(21, 1, 22, 36, 23, 36);
    for i in 0..4 {
        d.fill(21 + i, 13 + i, 21 + i, 36 - i, 13 + i, 21 + i, b.light);
        d.fill(21 + i, 13 + i, 36 - i, 36 - i, 13 + i, 36 - i, b.light);
        d.fill(21 + i, 13 + i, 22 + i, 21 + i, 13 + i, 35 - i, b.light);
        d.fill(36 - i, 13 + i, 22 + i, 36 - i, 13 + i, 35 - i, b.light);
    }
    d.fill(25, 16, 25, 32, 16, 32, b.gray);
    for (x, z) in [(25, 25), (32, 25), (25, 32), (32, 32)] {
        d.fill(x, 17, z, x, 19, z, b.light);
        d.put(b.lamp, x, 20, z);
    }
    d.fill(26, 17, 26, 31, 17, 31, b.light);
    d.fill(27, 17, 27, 30, 17, 30, b.black);
    d.put(b.lamp, 28, 18, 28);
    d.put(b.lamp, 29, 18, 29);
}

fn lower_wall(d: &mut Draw) {
    let b = blk();
    // West side plinth and its mirror.
    d.fill(0, 0, 21, 6, 0, 57, b.gray);
    d.water(0, 1, 21, 6, 7, 57);
    d.fill(4, 4, 21, 6, 4, 53, b.gray);
    for i in 0..4 {
        d.fill(i, i + 1, 21, i, i + 1, 57 - i, b.light);
    }
    let mut j = 23;
    while j < 53 {
        d.put(b.light, 5, 5, j);
        j += 3;
    }
    d.put(b.light, 5, 5, 52);
    d.fill(4, 1, 52, 6, 3, 52, b.gray);
    d.fill(5, 1, 51, 5, 3, 53, b.gray);
    d.fill(51, 0, 21, 57, 0, 57, b.gray);
    d.water(51, 1, 21, 57, 7, 57);
    d.fill(51, 4, 21, 53, 4, 53, b.gray);
    for i in 0..4 {
        d.fill(57 - i, i + 1, 21, 57 - i, i + 1, 57 - i, b.light);
    }
    let mut j = 23;
    while j < 53 {
        d.put(b.light, 52, 5, j);
        j += 3;
    }
    d.put(b.light, 52, 5, 52);
    d.fill(51, 1, 52, 53, 3, 52, b.gray);
    d.fill(52, 1, 51, 52, 3, 53, b.gray);
    // Back plinth.
    d.fill(7, 0, 51, 50, 0, 57, b.gray);
    d.water(7, 1, 51, 50, 10, 57);
    for i in 0..4 {
        d.fill(i + 1, i + 1, 57 - i, 56 - i, i + 1, 57 - i, b.light);
    }
}

// ---------------------------------------------------------------- rooms

/// Outer walls of a block of cells: bands of bricks and prismarine, doorways where the room graph
/// has openings, floors above the ground level and roofs where nothing is above.
fn generic_room(d: &mut Draw, g: &Graph, f: &Fitted) {
    let b = blk();
    let (sx, sy, sz) = f.size;
    let (w, h, dep) = (sx * 8, sy * 4, sz * 8);
    for y in 1..h {
        let state = if y % 4 == 2 { b.gray } else { b.light };
        d.fill(0, y, 0, 0, y, dep - 1, state);
        d.fill(w - 1, y, 0, w - 1, y, dep - 1, state);
        d.fill(1, y, 0, w - 2, y, 0, state);
        d.fill(1, y, dep - 1, w - 2, y, dep - 1, state);
    }
    for (n, &slot) in f.slots.iter().enumerate() {
        let (ix, iy, iz) = cell_in_piece(f, n);
        let (xo, yo, zo) = (ix * 8, iy * 4, iz * 8);
        let room = &g.rooms[slot];
        if f.cell.1 + iy > 0 {
            d.off[1] += yo;
            d.default_floor(xo, zo, room.opening[DOWN]);
            d.off[1] -= yo;
        }
        if room.connections[UP].is_none() {
            d.fill_only(xo + 1, yo + 4, zo + 1, xo + 6, yo + 4, zo + 6, b.gray);
        }
        if room.opening[SOUTH] && iz == 0 {
            d.water(xo + 3, yo + 1, 0, xo + 4, yo + 2, 0);
        }
        if room.opening[NORTH] && iz == sz - 1 {
            d.water(xo + 3, yo + 1, dep - 1, xo + 4, yo + 2, dep - 1);
        }
        if room.opening[WEST] && ix == 0 {
            d.water(0, yo + 1, zo + 3, 0, yo + 2, zo + 4);
        }
        if room.opening[EAST] && ix == sx - 1 {
            d.water(w - 1, yo + 1, zo + 3, w - 1, yo + 2, zo + 4);
        }
    }
    let _ = (f.kind, f.design);
}

/// `(ix, iy, iz)` of the piece cell with slot position `n` (x fastest, then z, then y; the
/// double-Y/Z pieces list `(z0,y0),(z1,y0),(z0,y1),(z1,y1)`).
fn cell_in_piece(f: &Fitted, n: usize) -> (i32, i32, i32) {
    let n = n as i32;
    match f.kind {
        RoomKind::DoubleX => (n, 0, 0),
        RoomKind::DoubleZ => (0, 0, n),
        RoomKind::DoubleY => (0, n, 0),
        RoomKind::DoubleXY => (n % 2, n / 2, 0),
        RoomKind::DoubleYZ => (0, n / 2, n % 2),
        _ => (0, 0, 0),
    }
}

fn entry_room(d: &mut Draw, g: &Graph, f: &Fitted) {
    let b = blk();
    let room = &g.rooms[f.slots[0]];
    for (x0, y0, z0, x1, y1, z1) in [
        (0, 3, 0, 2, 3, 7),
        (5, 3, 0, 7, 3, 7),
        (0, 2, 0, 1, 2, 7),
        (6, 2, 0, 7, 2, 7),
        (0, 1, 0, 0, 1, 7),
        (7, 1, 0, 7, 1, 7),
        (0, 1, 7, 7, 3, 7),
        (1, 1, 0, 2, 3, 0),
        (5, 1, 0, 6, 3, 0),
    ] {
        d.fill(x0, y0, z0, x1, y1, z1, b.light);
    }
    if room.opening[NORTH] {
        d.water(3, 1, 7, 4, 2, 7);
    }
    if room.opening[WEST] {
        d.water(0, 1, 3, 1, 2, 4);
    }
    if room.opening[EAST] {
        d.water(6, 1, 3, 7, 2, 4);
    }
}

fn core_room(d: &mut Draw, g: &Graph, f: &Fitted) {
    let b = blk();
    let room = &g.rooms[f.slots[0]];
    d.fill_only(1, 8, 0, 14, 8, 14, b.gray);
    d.fill(0, 7, 0, 0, 7, 15, b.light);
    d.fill(15, 7, 0, 15, 7, 15, b.light);
    d.fill(1, 7, 0, 15, 7, 0, b.light);
    d.fill(1, 7, 15, 14, 7, 15, b.light);
    for i in 1..=6 {
        let state = if i == 2 || i == 6 { b.gray } else { b.light };
        for j in [0, 15] {
            d.fill(j, i, 0, j, i, 1, state);
            d.fill(j, i, 6, j, i, 9, state);
            d.fill(j, i, 14, j, i, 15, state);
        }
        d.fill(1, i, 0, 1, i, 0, state);
        d.fill(6, i, 0, 9, i, 0, state);
        d.fill(14, i, 0, 14, i, 0, state);
        d.fill(1, i, 15, 14, i, 15, state);
    }
    d.fill(6, 3, 6, 9, 6, 9, b.black);
    d.fill(7, 4, 7, 8, 5, 8, b.gold);
    for i in [3, 6] {
        for j in [6, 9] {
            d.put(b.lamp, j, i, 6);
            d.put(b.lamp, j, i, 9);
            d.put(b.lamp, 6, i, j);
            d.put(b.lamp, 9, i, j);
        }
    }
    for (x, z) in [(5, 6), (5, 9), (10, 6), (10, 9)] {
        d.fill(x, 1, z, x, 2, z, b.light);
    }
    for (x, z) in [(6, 5), (9, 5), (6, 10), (9, 10)] {
        d.fill(x, 1, z, x, 2, z, b.light);
    }
    for (x0, z0, x1, z1) in [(5, 6, 5, 6), (5, 9, 5, 9), (10, 6, 10, 6), (10, 9, 10, 9)] {
        d.fill(x0, 3, z0, x1, 3, z1, b.light);
    }
    if room.opening[SOUTH] {
        d.water(7, 1, 0, 8, 2, 1);
    }
    if room.opening[NORTH] {
        d.water(7, 1, 14, 8, 2, 15);
    }
    if room.opening[WEST] {
        d.water(0, 1, 7, 1, 2, 8);
    }
    if room.opening[EAST] {
        d.water(14, 1, 7, 15, 2, 8);
    }
}

fn simple_room(d: &mut Draw, g: &Graph, f: &Fitted) {
    let b = blk();
    let room = &g.rooms[f.slots[0]];
    if cell_of(room.index).1 > 0 {
        d.default_floor(0, 0, room.opening[DOWN]);
    }
    if room.connections[UP].is_none() {
        d.fill_only(1, 4, 1, 6, 4, 6, b.gray);
    }
    let (s, n, w, e) = (room.opening[SOUTH], room.opening[NORTH], room.opening[WEST], room.opening[EAST]);
    if f.design == 0 {
        for (x0, z0, x1, z1, lamp) in [(0, 0, 2, 2, (1, 1)), (5, 0, 7, 2, (6, 1)), (0, 5, 2, 7, (1, 6)), (5, 5, 7, 7, (6, 6))] {
            d.fill(x0, 1, z0, x1, 1, z1, b.light);
            d.fill(x0, 3, z0, x1, 3, z1, b.light);
            let (ex, ez) = (if x0 == 0 { 0 } else { 7 }, if z0 == 0 { 0 } else { 7 });
            d.fill(ex, 2, z0, ex, 2, z1, b.gray);
            d.fill(x0, 2, ez, x1, 2, ez, b.gray);
            d.put(b.lamp, lamp.0, 2, lamp.1);
        }
        let side = |d: &mut Draw, x0, z0, x1, z1, open: bool| {
            if open {
                d.fill(x0, 1, z0, x1, 1, z1, b.light);
            } else {
                d.fill(x0, 1, z0, x1, 3, z1, b.light);
            }
        };
        side(d, 3, 0, 4, 0, s);
        side(d, 3, 7, 4, 7, n);
        side(d, 0, 3, 0, 4, w);
        side(d, 7, 3, 7, 4, e);
    } else {
        // Corner pillars with lamps; side walls with doorways.
        for (x, z) in [(1, 1), (6, 1), (1, 6), (6, 6)] {
            d.fill(x - 1, 1, z - 1, x, 3, z, b.light);
            d.put(b.lamp, x, 2, z);
        }
        if f.design == 2 {
            d.fill(3, 1, 3, 4, 3, 4, b.light);
            d.put(b.lamp, 3, 2, 3);
            d.put(b.lamp, 4, 2, 4);
        }
        for y in 1..=3 {
            let band = if y == 2 { b.gray } else { b.light };
            for (x0, z0, x1, z1, open) in [(2, 0, 5, 0, s), (2, 7, 5, 7, n), (0, 2, 0, 5, w), (7, 2, 7, 5, e)] {
                let door = open && y == 2;
                if !door {
                    d.fill(x0, y, z0, x1, y, z1, band);
                } else {
                    // Doorway in the middle two blocks, pillars to both sides.
                    let (dx0, dz0, dx1, dz1) = if z0 == z1 { (x0 + 1, z0, x1 - 1, z1) } else { (x0, z0 + 1, x1, z1 - 1) };
                    d.fill(x0, y, z0, x1, y, z1, band);
                    d.water(dx0, y, dz0, dx1, y, dz1);
                }
            }
        }
    }
}

fn sponge_room(d: &mut Draw, g: &Graph, f: &Fitted) {
    let b = blk();
    let room = &g.rooms[f.slots[0]];
    if cell_of(room.index).1 > 0 {
        d.default_floor(0, 0, room.opening[DOWN]);
    }
    for y in 1..=3 {
        let band = if y == 2 { b.gray } else { b.light };
        d.fill(0, y, 0, 0, y, 7, band);
        d.fill(7, y, 0, 7, y, 7, band);
        d.fill(1, y, 0, 6, y, 0, band);
        d.fill(1, y, 7, 6, y, 7, band);
    }
    d.fill(1, 1, 1, 6, 3, 6, b.sponge);
    d.fill(0, 4, 0, 7, 4, 7, b.light);
}

fn penthouse(d: &mut Draw) -> [i32; 3] {
    let b = blk();
    d.fill(2, -1, 2, 11, -1, 11, b.light);
    d.fill(0, -1, 0, 1, -1, 11, b.gray);
    d.fill(12, -1, 0, 13, -1, 11, b.gray);
    d.fill(2, -1, 0, 11, -1, 1, b.gray);
    d.fill(2, -1, 12, 11, -1, 13, b.gray);
    d.fill(0, 0, 0, 0, 0, 13, b.light);
    d.fill(13, 0, 0, 13, 0, 13, b.light);
    d.fill(1, 0, 0, 12, 0, 0, b.light);
    d.fill(1, 0, 13, 12, 0, 13, b.light);
    let mut i = 2;
    while i <= 11 {
        d.put(b.lamp, 0, 0, i);
        d.put(b.lamp, 13, 0, i);
        d.put(b.lamp, i, 0, 0);
        i += 3;
    }
    d.fill(2, 0, 3, 4, 0, 9, b.light);
    d.fill(9, 0, 3, 11, 0, 9, b.light);
    d.fill(4, 0, 9, 9, 0, 11, b.light);
    for (x, z) in [(5, 8), (8, 8), (10, 10), (3, 10)] {
        d.put(b.light, x, 0, z);
    }
    d.fill(3, 0, 3, 3, 0, 7, b.black);
    d.fill(10, 0, 3, 10, 0, 7, b.black);
    d.fill(6, 0, 10, 7, 0, 10, b.black);
    let mut j = 3;
    for _ in 0..2 {
        let mut l = 2;
        while l <= 8 {
            d.fill(j, 0, l, j, 2, l, b.light);
            l += 3;
        }
        j = 10;
    }
    d.fill(5, 0, 10, 5, 2, 10, b.light);
    d.fill(8, 0, 10, 8, 2, 10, b.light);
    d.fill(6, -1, 7, 7, -1, 8, b.black);
    d.water(6, -1, 3, 7, -1, 4);
    // Open the room above the tower so the elder guardian can swim: the interior is water.
    d.water(1, 1, 1, 12, 4, 12);
    [6, 1, 6]
}

fn wing_room(d: &mut Draw, design: i32) -> [i32; 3] {
    let b = blk();
    if design == 0 {
        for i in 0..4 {
            d.fill(10 - i, 3 - i, 20 - i, 12 + i, 3 - i, 20, b.light);
        }
        d.fill(7, 0, 6, 15, 0, 16, b.light);
        d.fill(6, 0, 6, 6, 3, 20, b.light);
        d.fill(16, 0, 6, 16, 3, 20, b.light);
        d.fill(7, 1, 7, 7, 1, 20, b.light);
        d.fill(15, 1, 7, 15, 1, 20, b.light);
        d.fill(7, 1, 6, 9, 3, 6, b.light);
        d.fill(13, 1, 6, 15, 3, 6, b.light);
        d.fill(8, 1, 7, 9, 1, 7, b.light);
        d.fill(13, 1, 7, 14, 1, 7, b.light);
        d.fill(9, 0, 5, 13, 0, 5, b.light);
        d.fill(10, 0, 7, 12, 0, 7, b.black);
        d.fill(8, 0, 10, 8, 0, 12, b.black);
        d.fill(14, 0, 10, 14, 0, 12, b.black);
        let mut i = 18;
        while i >= 7 {
            d.put(b.lamp, 6, 3, i);
            d.put(b.lamp, 16, 3, i);
            i -= 3;
        }
        for (x, y, z) in [(10, 0, 10), (12, 0, 10), (10, 0, 12), (12, 0, 12), (8, 3, 6), (14, 3, 6)] {
            d.put(b.lamp, x, y, z);
        }
    } else {
        d.fill(9, 3, 18, 13, 3, 20, b.light);
        d.fill(9, 0, 18, 9, 2, 18, b.light);
        d.fill(13, 0, 18, 13, 2, 18, b.light);
        for x in [9, 13] {
            for y in 4..=6 {
                d.put(b.lamp, x, y, 20);
            }
        }
        d.fill(7, 3, 7, 15, 3, 14, b.light);
        for x in [10, 12] {
            d.fill(x, 0, 10, x, 6, 10, b.light);
            d.fill(x, 0, 12, x, 6, 12, b.light);
            d.put(b.lamp, x, 0, 10);
            d.put(b.lamp, x, 0, 12);
            d.put(b.lamp, x, 4, 10);
            d.put(b.lamp, x, 4, 12);
        }
        for x in [8, 14] {
            d.fill(x, 0, 7, x, 2, 7, b.light);
            d.fill(x, 0, 14, x, 2, 14, b.light);
        }
        d.fill(8, 3, 8, 8, 3, 13, b.black);
        d.fill(14, 3, 8, 14, 3, 13, b.black);
    }
    [11, 1, 11]
}

/// A generated ocean monument.
pub struct Monument {
    /// Start chunk.
    pub chunk: (i32, i32),
    pub bbox: BBox,
    pub baked: Baked,
    /// Elder guardian spawn positions (world, feet).
    pub elders: Vec<[f64; 3]>,
    /// Guardian spawn positions (world, feet).
    pub guardians: Vec<[f64; 3]>,
    /// Number of sealed wet sponge rooms.
    pub sponge_rooms: usize,
    /// Gold block positions of the core room.
    pub gold: Vec<[i32; 3]>,
    pub piece_kinds: Vec<&'static str>,
}

/// Builds the monument whose start chunk is `(cx, cz)` (no biome checks).
pub fn build(world_seed: i64, cx: i32, cz: i32, ground: &dyn Fn(i32, i32) -> i32) -> Monument {
    let mut rng = JRandom::large_feature_seed(world_seed, cx, cz);
    let dir = rng.next_int_bound(4) as u8;
    let (west, north) = (cx * 16 - 29, cz * 16 - 29);
    let base = [west, BASE_Y, north];
    let lay = layout(&mut rng);
    let mut canvas = Canvas::default();
    let mut d = Draw { c: &mut canvas, base, dir, off: [0; 3], rng: JRandom::new(world_seed ^ 0x4D4F_4E55), ground };
    main_building(&mut d);
    let mut elders = Vec::new();
    let mut guardians = Vec::new();
    let mut sponge_rooms = 0;
    let mut kinds = Vec::new();
    let mut gold = Vec::new();
    let to_f = |p: [i32; 3]| [f64::from(p[0]) + 0.5, f64::from(p[1]), f64::from(p[2]) + 0.5];
    for f in &lay.pieces {
        d.off = [9 + 8 * f.cell.0, 4 * f.cell.1, 22 + 8 * f.cell.2];
        match f.kind {
            RoomKind::Entry => {
                entry_room(&mut d, &lay.graph, f);
                kinds.push("entry");
            }
            RoomKind::Core => {
                core_room(&mut d, &lay.graph, f);
                for (x, y, z) in [(7, 4, 7), (8, 4, 7), (7, 5, 7), (8, 5, 7), (7, 4, 8), (8, 4, 8), (7, 5, 8), (8, 5, 8)] {
                    gold.push(d.world(x + d.off[0], y + d.off[1], z + d.off[2]));
                }
                kinds.push("core");
            }
            RoomKind::Simple => {
                simple_room(&mut d, &lay.graph, f);
                kinds.push("simple");
                if guardians.len() < 6 && d.rng.next_int_bound(2) == 0 {
                    guardians.push(to_f(d.world(d.off[0] + 4, d.off[1] + 1, d.off[2] + 4)));
                }
            }
            RoomKind::SimpleTop => {
                sponge_room(&mut d, &lay.graph, f);
                sponge_rooms += 1;
                kinds.push("sponge");
            }
            k => {
                generic_room(&mut d, &lay.graph, f);
                kinds.push(match k {
                    RoomKind::DoubleX => "double_x",
                    RoomKind::DoubleY => "double_y",
                    RoomKind::DoubleZ => "double_z",
                    RoomKind::DoubleXY => "double_xy",
                    _ => "double_yz",
                });
                if guardians.len() < 6 {
                    let (w, h, dep) = (f.size.0 * 8, f.size.1 * 4, f.size.2 * 8);
                    guardians.push(to_f(d.world(d.off[0] + w / 2, d.off[1] + h / 2, d.off[2] + dep / 2)));
                }
            }
        }
    }
    // Wings and penthouse: elder guardians.
    d.off = [1, 1, 1];
    let e = wing_room(&mut d, lay.wing_designs[0]);
    elders.push(to_f(d.world(e[0] + 1, e[1] + 1, e[2] + 1)));
    d.off = [34, 1, 1];
    let e = wing_room(&mut d, lay.wing_designs[1]);
    elders.push(to_f(d.world(e[0] + 34, e[1] + 1, e[2] + 1)));
    d.off = [22, 13, 22];
    let e = penthouse(&mut d);
    elders.push(to_f(d.world(e[0] + 22, e[1] + 13, e[2] + 22)));
    let baked = canvas.bake(terrain::MIN_Y, terrain::WORLD_HEIGHT as i32);
    let bbox = baked.bbox.unwrap_or(BBox { min: [west, BASE_Y, north], max: [west + SIZE - 1, BASE_Y + 22, north + SIZE - 1] });
    Monument { chunk: (cx, cz), bbox, baked, elders, guardians, sponge_rooms, gold, piece_kinds: kinds }
}

// ---------------------------------------------------------------- placement

fn is_deep_ocean(b: crate::biomes::Biome) -> bool {
    matches!(b.name(), "deep_ocean" | "deep_lukewarm_ocean" | "deep_cold_ocean" | "deep_frozen_ocean")
}

/// Vanilla start checks: deep ocean at the chunk center and only ocean / river biomes within
/// 29 blocks of `(chunk * 16 + 9, sea level)`.
pub fn start_biomes_ok(cx: i32, cz: i32, biome_at: &dyn Fn(i32, i32, i32) -> crate::biomes::Biome) -> bool {
    let (bx, bz) = (cx * 16 + 9, cz * 16 + 9);
    let (x0, x1) = ((bx - 29) >> 2, (bx + 29) >> 2);
    let (z0, z1) = ((bz - 29) >> 2, (bz + 29) >> 2);
    for qz in z0..=z1 {
        for qx in x0..=x1 {
            let b = biome_at(qx * 4, terrain::SEA_LEVEL, qz * 4);
            if !(b.is_ocean() || b.is_river()) {
                return false;
            }
        }
    }
    let (mx, mz) = (cx * 16 + 8, cz * 16 + 8);
    is_deep_ocean(biome_at(mx, terrain::column(mx, mz).height + 1, mz))
}

fn start_at(cx: i32, cz: i32) -> Option<Arc<Monument>> {
    use super::super::memo::SeededMemo;
    static CACHE: SeededMemo<(i32, i32), Option<Arc<Monument>>> = SeededMemo::new(32);
    CACHE.get_or_init((cx, cz), || {
        if !start_biomes_ok(cx, cz, &terrain::biome_at_block) {
            return None;
        }
        let ground = |x: i32, z: i32| terrain::column(x, z).height;
        Some(Arc::new(build(super::world_seed(), cx, cz, &ground)))
    })
}

/// Monuments that may put blocks into chunk `(cx, cz)`.
pub fn monuments_near(cx: i32, cz: i32, radius: i32) -> Vec<Arc<Monument>> {
    let p = placement();
    let seed = super::world_seed();
    let mut out = Vec::new();
    for gz in (cz - radius).div_euclid(SPACING)..=(cz + radius).div_euclid(SPACING) {
        for gx in (cx - radius).div_euclid(SPACING)..=(cx + radius).div_euclid(SPACING) {
            let (px, pz) = super::potential_chunk(seed, &p, gx, gz);
            if (px - cx).abs() <= radius && (pz - cz).abs() <= radius {
                if let Some(m) = start_at(px, pz) {
                    out.push(m);
                }
            }
        }
    }
    out
}

/// Applies the monuments overlapping chunk `(cx, cz)` to its block data.
pub fn apply_to_chunk(data: &mut [u16], cx: i32, cz: i32) {
    for m in monuments_near(cx, cz, REACH_CHUNKS) {
        m.baked.apply(data, cx, cz, terrain::MIN_Y);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat_floor(_: i32, _: i32) -> i32 {
        20
    }

    #[test]
    fn monument_is_deterministic_and_has_the_vanilla_parts() {
        let a = build(1234, 100, -40, &flat_floor);
        let b = build(1234, 100, -40, &flat_floor);
        assert_eq!(a.piece_kinds, b.piece_kinds);
        assert_eq!(a.baked.placement_count(), b.baked.placement_count());
        assert_eq!(a.elders.len(), 3);
        assert_eq!(a.gold.len(), 8, "the core holds 2x2x2 gold blocks");
        assert!(a.piece_kinds.contains(&"entry") && a.piece_kinds.contains(&"core"));
        // Gold is really there.
        let gold = wgblocks::state("gold_block");
        for g in &a.gold {
            assert_eq!(a.baked.state_at(g[0], g[1], g[2]), Some(gold));
        }
        let other = build(1234, 101, -40, &flat_floor);
        assert!(other.piece_kinds != a.piece_kinds || other.elders[0] != a.elders[0]);
    }

    #[test]
    fn monument_fits_in_water_and_uses_the_prismarine_palette() {
        let m = build(77, 40, 40, &flat_floor);
        let (west, north) = (40 * 16 - 29, 40 * 16 - 29);
        // Inside the 58x23x58 box starting at y 39 (the moat and pads extend a little further).
        assert!(m.bbox.min[1] >= 19 && m.bbox.max[1] <= BASE_Y + 25);
        assert!(m.bbox.min[0] >= west - 6 && m.bbox.max[0] <= west + SIZE + 5);
        assert!(m.bbox.min[2] >= north - 6 && m.bbox.max[2] <= north + SIZE + 5);
        let mut counts = std::collections::HashMap::new();
        let mut above_sea = 0;
        m.baked.for_each(|_, y, _, s| {
            *counts.entry(blocks::by_state(s).map(|b| b.name).unwrap_or("?")).or_insert(0_usize) += 1;
            if y >= terrain::SEA_LEVEL && s != blocks::AIR {
                above_sea += 1;
            }
        });
        for name in ["prismarine", "prismarine_bricks", "dark_prismarine", "sea_lantern", "gold_block", "water"] {
            assert!(counts.get(name).copied().unwrap_or(0) > 0, "no {name} in {counts:?}");
        }
        for name in counts.keys() {
            assert!(
                ["prismarine", "prismarine_bricks", "dark_prismarine", "sea_lantern", "gold_block", "water", "air", "wet_sponge"].contains(name),
                "unexpected {name}"
            );
        }
        assert_eq!(above_sea, 0, "nothing solid is built above the sea level");
        // The floor of the box is closed over the whole body.
        for (x, z) in [(west + 29, north + 29), (west + 12, north + 8)] {
            assert!(m.baked.state_at(x, BASE_Y + 5, z).is_some());
        }
    }

    #[test]
    fn room_graph_keeps_every_room_connected_to_the_entrance() {
        for seed in 0..30 {
            let mut rng = JRandom::large_feature_seed(seed, 3, 4);
            let _ = rng.next_int_bound(4);
            let mut g = generate_graph(&mut rng);
            let slots: Vec<usize> = (0..75).filter(|i| g.rooms[*i].exists).collect();
            assert_eq!(slots.len(), 20 + 20 + 6);
            let mut n = 1_000;
            for s in slots {
                n += 1;
                assert!(g.find_source(s, n), "room {s} is cut off (seed {seed})");
            }
            // Symmetric openings.
            for i in 0..75 {
                for d in 0..6 {
                    if g.rooms[i].exists && g.rooms[i].opening[d] {
                        if let Some(o) = g.rooms[i].connections[d].filter(|o| *o < 75) {
                            assert!(g.rooms[o].opening[d ^ 1]);
                        }
                    }
                }
            }
            let pieces = fit_rooms(&mut g, &mut rng);
            assert!(!pieces.is_empty());
        }
    }

    #[test]
    fn placement_rules() {
        let p = placement();
        assert_eq!((p.spacing, p.separation, p.salt), (32, 5, 10_387_313));
        let seed = 99;
        for gx in -4..4 {
            for gz in -4..4 {
                let (x, z) = super::super::potential_chunk(seed, &p, gx, gz);
                assert!((0..27).contains(&(x - gx * 32)) && (0..27).contains(&(z - gz * 32)));
                assert!(super::super::is_start_chunk(seed, &p, x, z));
            }
        }
        use crate::biomes::Biome;
        let all_deep = |_: i32, _: i32, _: i32| Biome::DeepOcean;
        assert!(start_biomes_ok(10, 10, &all_deep));
        // Land within 29 blocks of the sampling point rejects the monument.
        let shore = |x: i32, _: i32, _: i32| if x > 10 * 16 + 9 + 20 { Biome::Plains } else { Biome::DeepOcean };
        assert!(!start_biomes_ok(10, 10, &shore));
        // Only shallow ocean at the center is not enough (needs deep ocean).
        assert!(!start_biomes_ok(10, 10, &|_, _, _| Biome::Ocean));
        // Rivers are fine around deep ocean.
        let river = |x: i32, _: i32, _: i32| if x > 10 * 16 + 9 + 20 { Biome::River } else { Biome::DeepOcean };
        assert!(start_biomes_ok(10, 10, &river));
    }
}
