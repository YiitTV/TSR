//! Woodland mansion: port of vanilla `WoodlandMansionPieces` (the 11x11 floor plan grid generator
//! `MansionGrid`, the piece placer with outer walls / roofs / rooms / corridors and the room collections).
//!
//! The layout is built in a canonical frame (rotation NONE) and rotated around the structure origin
//! at the end (vanilla rotates every piece position and rotation the same way). Rooms are placed
//! by fitting the rotated/mirrored template into the footprint of the grid cells they occupy, which
//! reproduces vanilla's hand written offset table. Data markers: `Mage` becomes an evoker,
//! `Warrior` a vindicator, `Chest*` a loot chest, `Group of Allays` three allays.
//!
//! Simplified: roof inner corner offsets are approximations; terrain adaptation is none, like vanilla.

use super::{
    legacy::load_template,
    place::{self, Ground, Placed},
    template::{BBox, JRandom, Mirror, Rotation, Template, pos_add, rotate_dir, transform},
};
use crate::{blocks, wgblocks::props};

const N: usize = 0;
const E: usize = 1;
const S: usize = 2;
const W: usize = 3;
const UP: usize = 4;

fn step(d: usize) -> (i32, i32) {
    match d {
        N => (0, -1),
        E => (1, 0),
        S => (0, 1),
        _ => (-1, 0),
    }
}

fn cw(d: usize) -> usize {
    (d + 1) % 4
}
fn ccw(d: usize) -> usize {
    (d + 3) % 4
}
fn opposite(d: usize) -> usize {
    (d + 2) % 4
}
/// `Direction.from2DDataValue`: 0 south, 1 west, 2 north, 3 east.
fn from_2d(v: i32) -> usize {
    [S, W, N, E][v as usize]
}

// ---------------------------------------------------------------- grid

const CLEAR: i32 = 0;
const CORRIDOR: i32 = 1;
const ROOM: i32 = 2;
const START_ROOM: i32 = 3;
const BLOCKED: i32 = 5;
const ROOM_1X1: i32 = 65536;
const ROOM_1X2: i32 = 131072;
const ROOM_2X2: i32 = 262144;
const ROOM_ORIGIN_FLAG: i32 = 1048576;
const ROOM_DOOR_FLAG: i32 = 2097152;
const ROOM_STAIRS_FLAG: i32 = 4194304;
const ROOM_CORRIDOR_FLAG: i32 = 8388608;
const ROOM_TYPE_MASK: i32 = 983040;
const ROOM_ID_MASK: i32 = 65535;

#[derive(Clone)]
pub struct SimpleGrid {
    cells: Vec<i32>,
    pub width: i32,
    pub height: i32,
    outside: i32,
}

impl SimpleGrid {
    pub fn new(width: i32, height: i32, outside: i32) -> Self {
        Self { cells: vec![0; (width * height) as usize], width, height, outside }
    }

    pub fn get(&self, x: i32, y: i32) -> i32 {
        if (0..self.width).contains(&x) && (0..self.height).contains(&y) {
            self.cells[(y * self.width + x) as usize]
        } else {
            self.outside
        }
    }

    pub fn set1(&mut self, x: i32, y: i32, v: i32) {
        if (0..self.width).contains(&x) && (0..self.height).contains(&y) {
            self.cells[(y * self.width + x) as usize] = v;
        }
    }

    /// `set(x0, y0, x1, y1, v)` with exclusive upper bounds.
    pub fn set_box(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, v: i32) {
        for y in y0..y1 {
            for x in x0..x1 {
                self.set1(x, y, v);
            }
        }
    }

    fn set_if(&mut self, x: i32, y: i32, if_v: i32, v: i32) {
        if self.get(x, y) == if_v {
            self.set1(x, y, v);
        }
    }

    fn edges_to(&self, x: i32, y: i32, v: i32) -> bool {
        self.get(x + 1, y) == v || self.get(x - 1, y) == v || self.get(x, y + 1) == v || self.get(x, y - 1) == v
    }
}

pub struct MansionGrid<'a> {
    random: &'a mut JRandom,
    pub base: SimpleGrid,
    pub third: SimpleGrid,
    pub floor_rooms: [SimpleGrid; 3],
    pub entrance_x: i32,
    pub entrance_y: i32,
}

pub fn is_house(g: &SimpleGrid, x: i32, y: i32) -> bool {
    matches!(g.get(x, y), 1..=4)
}

impl<'a> MansionGrid<'a> {
    pub fn new(random: &'a mut JRandom) -> Self {
        let (ex, ey) = (7, 4);
        let mut base = SimpleGrid::new(11, 11, BLOCKED);
        base.set_box(ex, ey, ex + 2, ey + 2, START_ROOM);
        base.set_box(ex - 1, ey, ex, ey + 2, ROOM);
        base.set_box(ex + 2, ey - 2, ex + 4, ey + 4, BLOCKED);
        base.set_box(ex + 1, ey - 2, ex + 2, ey, CORRIDOR);
        base.set_box(ex + 1, ey + 2, ex + 2, ey + 4, CORRIDOR);
        base.set1(ex - 1, ey - 1, CORRIDOR);
        base.set1(ex - 1, ey + 2, CORRIDOR);
        base.set_box(0, 0, 11, 1, BLOCKED);
        base.set_box(0, 9, 11, 11, BLOCKED);
        let mut g = MansionGrid {
            random,
            third: SimpleGrid::new(11, 11, BLOCKED),
            floor_rooms: [SimpleGrid::new(11, 11, BLOCKED), SimpleGrid::new(11, 11, BLOCKED), SimpleGrid::new(11, 11, BLOCKED)],
            base: SimpleGrid::new(0, 0, 0),
            entrance_x: ex,
            entrance_y: ey,
        };
        g.recursive_corridor(&mut base, ex, ey - 2, W, 6);
        g.recursive_corridor(&mut base, ex, ey + 3, W, 6);
        g.recursive_corridor(&mut base, ex - 2, ey - 1, W, 3);
        g.recursive_corridor(&mut base, ex - 2, ey + 2, W, 3);
        while clean_edges(&mut base) {}
        let mut rooms0 = SimpleGrid::new(11, 11, BLOCKED);
        let mut rooms1 = SimpleGrid::new(11, 11, BLOCKED);
        g.identify_rooms(&base, &mut rooms0);
        g.identify_rooms(&base, &mut rooms1);
        rooms0.set_box(ex + 1, ey, ex + 2, ey + 2, ROOM_CORRIDOR_FLAG);
        rooms1.set_box(ex + 1, ey, ex + 2, ey + 2, ROOM_CORRIDOR_FLAG);
        let mut rooms2 = SimpleGrid::new(11, 11, BLOCKED);
        let mut third = SimpleGrid::new(base.width, base.height, BLOCKED);
        g.setup_third_floor(&base, &mut third, &mut rooms1, &mut rooms2);
        g.identify_rooms(&third, &mut rooms2);
        g.base = base;
        g.third = third;
        g.floor_rooms = [rooms0, rooms1, rooms2];
        g
    }

    fn recursive_corridor(&mut self, grid: &mut SimpleGrid, x: i32, y: i32, heading: usize, length: i32) {
        if length <= 0 {
            return;
        }
        let (hx, hz) = step(heading);
        grid.set1(x, y, CORRIDOR);
        grid.set_if(x + hx, y + hz, CLEAR, CORRIDOR);
        for _ in 0..8 {
            let d = from_2d(self.random.next_int_bound(4));
            if d != opposite(heading) && (d != E || !self.random.next_boolean()) {
                let (j, k) = (x + hx, y + hz);
                let (dx, dz) = step(d);
                if grid.get(j + dx, k + dz) == CLEAR && grid.get(j + dx * 2, k + dz * 2) == CLEAR {
                    self.recursive_corridor(grid, x + hx + dx, y + hz + dz, d, length - 1);
                    break;
                }
            }
        }
        let (cx, cz) = step(cw(heading));
        let (ax, az) = step(ccw(heading));
        grid.set_if(x + cx, y + cz, CLEAR, ROOM);
        grid.set_if(x + ax, y + az, CLEAR, ROOM);
        grid.set_if(x + hx + cx, y + hz + cz, CLEAR, ROOM);
        grid.set_if(x + hx + ax, y + hz + az, CLEAR, ROOM);
        grid.set_if(x + hx * 2, y + hz * 2, CLEAR, ROOM);
        grid.set_if(x + cx * 2, y + cz * 2, CLEAR, ROOM);
        grid.set_if(x + ax * 2, y + az * 2, CLEAR, ROOM);
    }

    fn setup_third_floor(&mut self, base: &SimpleGrid, third: &mut SimpleGrid, rooms1: &mut SimpleGrid, rooms2: &mut SimpleGrid) {
        let mut list: Vec<(i32, i32)> = Vec::new();
        for i in 0..third.height {
            for j in 0..third.width {
                let k = rooms1.get(j, i);
                if (k & ROOM_TYPE_MASK) == ROOM_1X2 && (k & ROOM_DOOR_FLAG) == ROOM_DOOR_FLAG {
                    list.push((j, i));
                }
            }
        }
        if list.is_empty() {
            third.set_box(0, 0, third.width, third.height, BLOCKED);
            return;
        }
        let (px, py) = list[self.random.next_int_bound(list.len() as i32) as usize];
        let l1 = rooms1.get(px, py);
        rooms1.set1(px, py, l1 | ROOM_STAIRS_FLAG);
        let id = l1 & ROOM_ID_MASK;
        // `get1x2RoomDirection(baseGrid, x, y, 1, id)` looks at the second floor rooms.
        let dir = (0..4)
            .find(|&d| {
                let (dx, dz) = step(d);
                (rooms1.get(px + dx, py + dz) & ROOM_ID_MASK) == id
            })
            .unwrap_or(S);
        let (dx, dz) = step(dir);
        let (i2, i1) = (px + dx, py + dz);
        for j1 in 0..third.height {
            for k1 in 0..third.width {
                if !is_house(base, k1, j1) {
                    third.set1(k1, j1, BLOCKED);
                } else if k1 == px && j1 == py {
                    third.set1(k1, j1, START_ROOM);
                } else if k1 == i2 && j1 == i1 {
                    third.set1(k1, j1, START_ROOM);
                    rooms2.set1(k1, j1, ROOM_CORRIDOR_FLAG);
                }
            }
        }
        let options: Vec<usize> = (0..4)
            .filter(|&d| {
                let (ox, oz) = step(d);
                third.get(i2 + ox, i1 + oz) == CLEAR
            })
            .collect();
        if options.is_empty() {
            third.set_box(0, 0, third.width, third.height, BLOCKED);
            rooms1.set1(px, py, l1);
        } else {
            let d1 = options[self.random.next_int_bound(options.len() as i32) as usize];
            let (ox, oz) = step(d1);
            self.recursive_corridor(third, i2 + ox, i1 + oz, d1, 4);
            while clean_edges(third) {}
        }
    }

    fn identify_rooms(&mut self, grid: &SimpleGrid, rooms: &mut SimpleGrid) {
        let mut list: Vec<(i32, i32)> = Vec::new();
        for i in 0..grid.height {
            for j in 0..grid.width {
                if grid.get(j, i) == ROOM {
                    list.push((j, i));
                }
            }
        }
        self.random.shuffle(&mut list);
        let mut room_id = 10;
        for (k, l) in list {
            if rooms.get(k, l) != 0 {
                continue;
            }
            let (mut i1, mut j1, mut k1, mut l1) = (k, k, l, l);
            let mut kind = ROOM_1X1;
            if rooms.get(k + 1, l) == 0
                && rooms.get(k, l + 1) == 0
                && rooms.get(k + 1, l + 1) == 0
                && grid.get(k + 1, l) == ROOM
                && grid.get(k, l + 1) == ROOM
                && grid.get(k + 1, l + 1) == ROOM
            {
                j1 += 1;
                l1 += 1;
                kind = ROOM_2X2;
            } else if rooms.get(k - 1, l) == 0
                && rooms.get(k, l + 1) == 0
                && rooms.get(k - 1, l + 1) == 0
                && grid.get(k - 1, l) == ROOM
                && grid.get(k, l + 1) == ROOM
                && grid.get(k - 1, l + 1) == ROOM
            {
                i1 -= 1;
                l1 += 1;
                kind = ROOM_2X2;
            } else if rooms.get(k - 1, l) == 0
                && rooms.get(k, l - 1) == 0
                && rooms.get(k - 1, l - 1) == 0
                && grid.get(k - 1, l) == ROOM
                && grid.get(k, l - 1) == ROOM
                && grid.get(k - 1, l - 1) == ROOM
            {
                i1 -= 1;
                k1 -= 1;
                kind = ROOM_2X2;
            } else if rooms.get(k + 1, l) == 0 && grid.get(k + 1, l) == ROOM {
                j1 += 1;
                kind = ROOM_1X2;
            } else if rooms.get(k, l + 1) == 0 && grid.get(k, l + 1) == ROOM {
                l1 += 1;
                kind = ROOM_1X2;
            } else if rooms.get(k - 1, l) == 0 && grid.get(k - 1, l) == ROOM {
                i1 -= 1;
                kind = ROOM_1X2;
            } else if rooms.get(k, l - 1) == 0 && grid.get(k, l - 1) == ROOM {
                k1 -= 1;
                kind = ROOM_1X2;
            }
            let mut j2 = if self.random.next_boolean() { i1 } else { j1 };
            let mut k2 = if self.random.next_boolean() { k1 } else { l1 };
            let mut door = ROOM_DOOR_FLAG;
            if !grid.edges_to(j2, k2, CORRIDOR) {
                j2 = if j2 == i1 { j1 } else { i1 };
                k2 = if k2 == k1 { l1 } else { k1 };
                if !grid.edges_to(j2, k2, CORRIDOR) {
                    k2 = if k2 == k1 { l1 } else { k1 };
                    if !grid.edges_to(j2, k2, CORRIDOR) {
                        j2 = if j2 == i1 { j1 } else { i1 };
                        k2 = if k2 == k1 { l1 } else { k1 };
                        if !grid.edges_to(j2, k2, CORRIDOR) {
                            door = 0;
                            j2 = i1;
                            k2 = k1;
                        }
                    }
                }
            }
            for i3 in k1..=l1 {
                for j3 in i1..=j1 {
                    if j3 == j2 && i3 == k2 {
                        rooms.set1(j3, i3, ROOM_ORIGIN_FLAG | door | kind | room_id);
                    } else {
                        rooms.set1(j3, i3, kind | room_id);
                    }
                }
            }
            room_id += 1;
        }
    }
}

/// `get1x2RoomDirection`: direction of the second cell of a 1x2 room.
fn room_1x2_direction(rooms: &[SimpleGrid; 3], x: i32, y: i32, floor: usize, id: i32) -> Option<usize> {
    (0..4).find(|&d| {
        let (dx, dz) = step(d);
        (rooms[floor].get(x + dx, y + dz) & ROOM_ID_MASK) == id
    })
}

fn clean_edges(grid: &mut SimpleGrid) -> bool {
    let mut changed = false;
    for i in 0..grid.height {
        for j in 0..grid.width {
            if grid.get(j, i) != CLEAR {
                continue;
            }
            let k = [(1, 0), (-1, 0), (0, 1), (0, -1)].iter().filter(|(dx, dz)| is_house(grid, j + dx, i + dz)).count();
            if k >= 3 {
                grid.set1(j, i, ROOM);
                changed = true;
            } else if k == 2 {
                let l = [(1, 1), (-1, 1), (1, -1), (-1, -1)].iter().filter(|(dx, dz)| is_house(grid, j + dx, i + dz)).count();
                if l <= 1 {
                    grid.set1(j, i, ROOM);
                    changed = true;
                }
            }
        }
    }
    changed
}

// ---------------------------------------------------------------- pieces

#[derive(Clone, Debug)]
pub struct MPiece {
    pub name: String,
    /// Canonical-frame origin (rotation NONE around the structure origin).
    pub origin: [i32; 3],
    pub rot: Rotation,
    pub mirror: Mirror,
}

struct PData {
    pos: [i32; 3],
    rot: Rotation,
    wall: &'static str,
}

fn rel(pos: [i32; 3], rot: Rotation, dir: usize, n: i32) -> [i32; 3] {
    let (dx, dz) = step(rotate_dir(dir, rot));
    [pos[0] + dx * n, pos[1], pos[2] + dz * n]
}

fn above(pos: [i32; 3], n: i32) -> [i32; 3] {
    [pos[0], pos[1] + n, pos[2]]
}

fn rotated(a: Rotation, b: Rotation) -> Rotation {
    Rotation::from_steps(a.steps() + b.steps())
}

const CW90: Rotation = Rotation::Cw90;
const CW180: Rotation = Rotation::Cw180;
const CCW90: Rotation = Rotation::Ccw90;

#[derive(Clone, Copy, PartialEq)]
enum Floor {
    First,
    Upper,
}

impl Floor {
    fn r1x1(self, r: &mut JRandom) -> String {
        match self {
            Floor::First => format!("1x1_a{}", r.next_int_bound(5) + 1),
            Floor::Upper => format!("1x1_b{}", r.next_int_bound(5) + 1),
        }
    }
    fn r1x1_secret(self, r: &mut JRandom) -> String {
        format!("1x1_as{}", r.next_int_bound(4) + 1)
    }
    fn side(self, r: &mut JRandom, stairs: bool) -> String {
        match self {
            Floor::First => format!("1x2_a{}", r.next_int_bound(9) + 1),
            Floor::Upper => {
                if stairs {
                    "1x2_c_stairs".to_owned()
                } else {
                    format!("1x2_c{}", r.next_int_bound(4) + 1)
                }
            }
        }
    }
    fn front(self, r: &mut JRandom, stairs: bool) -> String {
        match self {
            Floor::First => format!("1x2_b{}", r.next_int_bound(5) + 1),
            Floor::Upper => {
                if stairs {
                    "1x2_d_stairs".to_owned()
                } else {
                    format!("1x2_d{}", r.next_int_bound(5) + 1)
                }
            }
        }
    }
    fn secret_1x2(self, r: &mut JRandom) -> String {
        match self {
            Floor::First => format!("1x2_s{}", r.next_int_bound(2) + 1),
            Floor::Upper => "1x2_se1".to_owned(),
        }
    }
    fn r2x2(self, r: &mut JRandom) -> String {
        match self {
            Floor::First => format!("2x2_a{}", r.next_int_bound(4) + 1),
            Floor::Upper => format!("2x2_b{}", r.next_int_bound(5) + 1),
        }
    }
    fn secret_2x2(self) -> String {
        "2x2_s1".to_owned()
    }
}

struct Placer<'a> {
    random: &'a mut JRandom,
    pieces: Vec<MPiece>,
    start_x: i32,
    start_y: i32,
}

impl Placer<'_> {
    fn add(&mut self, name: &str, origin: [i32; 3], rot: Rotation) {
        self.pieces.push(MPiece { name: name.to_owned(), origin, rot, mirror: Mirror::None });
    }

    fn entrance(&mut self, data: &mut PData) {
        let at = rel(data.pos, data.rot, W, 9);
        self.add("entrance", at, data.rot);
        data.pos = rel(data.pos, data.rot, S, 16);
    }

    fn wall_piece(&mut self, data: &mut PData) {
        let at = rel(data.pos, data.rot, E, 7);
        self.add(data.wall, at, data.rot);
        data.pos = rel(data.pos, data.rot, S, 8);
    }

    fn turn(&mut self, data: &mut PData) {
        data.pos = rel(data.pos, data.rot, S, -1);
        self.add("wall_corner", data.pos, data.rot);
        data.pos = rel(data.pos, data.rot, S, -7);
        data.pos = rel(data.pos, data.rot, W, -6);
        data.rot = rotated(data.rot, CW90);
    }

    fn inner_turn(&mut self, data: &mut PData) {
        data.pos = rel(data.pos, data.rot, S, 6);
        data.pos = rel(data.pos, data.rot, E, 8);
        data.rot = rotated(data.rot, CCW90);
    }

    #[allow(clippy::too_many_arguments)]
    fn outer_walls(&mut self, data: &mut PData, grid: &SimpleGrid, heading: usize, sx: i32, sy: i32, ex: i32, ey: i32) {
        let (mut i, mut j) = (sx, sy);
        let direction = heading;
        let mut heading = heading;
        // Safety net: a closed loop on an 11x11 grid is far shorter than this.
        for _ in 0..4096 {
            let (hx, hz) = step(heading);
            if !is_house(grid, i + hx, j + hz) {
                self.turn(data);
                heading = cw(heading);
                if i != ex || j != ey || direction != heading {
                    self.wall_piece(data);
                }
            } else {
                let (ax, az) = step(ccw(heading));
                if is_house(grid, i + hx + ax, j + hz + az) {
                    self.inner_turn(data);
                    i += hx;
                    j += hz;
                    heading = ccw(heading);
                } else {
                    i += hx;
                    j += hz;
                    if i != ex || j != ey || direction != heading {
                        self.wall_piece(data);
                    }
                }
            }
            if i == ex && j == ey && direction == heading {
                break;
            }
        }
    }

    fn roof(&mut self, pos: [i32; 3], rot: Rotation, grid: &SimpleGrid, grid2: Option<&SimpleGrid>) {
        let (start_x, start_y) = (self.start_x, self.start_y);
        let cell = move |i: i32, j: i32| -> [i32; 3] {
            let b = rel(pos, rot, S, 8 + (i - start_y) * 8);
            rel(b, rot, E, (j - start_x) * 8)
        };
        for i in 0..grid.height {
            for j in 0..grid.width {
                let b = cell(i, j);
                let covered = grid2.is_some_and(|g| is_house(g, j, i));
                if is_house(grid, j, i) && !covered {
                    self.add("roof", above(b, 3), rot);
                    if !is_house(grid, j + 1, i) {
                        self.add("roof_front", rel(b, rot, E, 6), rot);
                    }
                    if !is_house(grid, j - 1, i) {
                        let p = rel(rel(b, rot, E, 0), rot, S, 7);
                        self.add("roof_front", p, rotated(rot, CW180));
                    }
                    if !is_house(grid, j, i - 1) {
                        self.add("roof_front", rel(b, rot, W, 1), rotated(rot, CCW90));
                    }
                    if !is_house(grid, j, i + 1) {
                        let p = rel(rel(b, rot, E, 6), rot, S, 6);
                        self.add("roof_front", p, rotated(rot, CW90));
                    }
                }
            }
        }
        if let Some(g2) = grid2 {
            for i in 0..grid.height {
                for j in 0..grid.width {
                    let b = cell(i, j);
                    if is_house(grid, j, i) && is_house(g2, j, i) {
                        if !is_house(grid, j + 1, i) {
                            self.add("small_wall", rel(b, rot, E, 7), rot);
                        }
                        if !is_house(grid, j - 1, i) {
                            let p = rel(rel(b, rot, W, 1), rot, S, 6);
                            self.add("small_wall", p, rotated(rot, CW180));
                        }
                        if !is_house(grid, j, i - 1) {
                            let p = rel(rel(b, rot, W, 0), rot, N, 1);
                            self.add("small_wall", p, rotated(rot, CCW90));
                        }
                        if !is_house(grid, j, i + 1) {
                            let p = rel(rel(b, rot, E, 6), rot, S, 7);
                            self.add("small_wall", p, rotated(rot, CW90));
                        }
                        if !is_house(grid, j + 1, i) {
                            if !is_house(grid, j, i - 1) {
                                let p = rel(rel(b, rot, E, 7), rot, N, 2);
                                self.add("small_wall_corner", p, rot);
                            }
                            if !is_house(grid, j, i + 1) {
                                let p = rel(rel(b, rot, E, 8), rot, S, 7);
                                self.add("small_wall_corner", p, rotated(rot, CW90));
                            }
                        }
                        if !is_house(grid, j - 1, i) {
                            if !is_house(grid, j, i - 1) {
                                let p = rel(rel(b, rot, W, 2), rot, N, 1);
                                self.add("small_wall_corner", p, rotated(rot, CCW90));
                            }
                            if !is_house(grid, j, i + 1) {
                                let p = rel(rel(b, rot, W, 1), rot, S, 8);
                                self.add("small_wall_corner", p, rotated(rot, CW180));
                            }
                        }
                    }
                }
            }
        }
        for i in 0..grid.height {
            for j in 0..grid.width {
                let b = cell(i, j);
                let covered = grid2.is_some_and(|g| is_house(g, j, i));
                if !(is_house(grid, j, i) && !covered) {
                    continue;
                }
                if !is_house(grid, j + 1, i) {
                    let p = rel(b, rot, E, 6);
                    if !is_house(grid, j, i + 1) {
                        self.add("roof_corner", rel(p, rot, S, 6), rot);
                    } else if is_house(grid, j + 1, i + 1) {
                        self.add("roof_inner_corner", rel(rel(p, rot, S, 8), rot, E, 1), rot);
                    }
                    if !is_house(grid, j, i - 1) {
                        self.add("roof_corner", p, rotated(rot, CCW90));
                    } else if is_house(grid, j + 1, i - 1) {
                        let p3 = rel(rel(b, rot, E, 9), rot, N, 2);
                        self.add("roof_inner_corner", p3, rotated(rot, CW90));
                    }
                }
                if !is_house(grid, j - 1, i) {
                    let p = rel(rel(b, rot, E, 0), rot, S, 0);
                    if !is_house(grid, j, i + 1) {
                        self.add("roof_corner", rel(p, rot, S, 6), rotated(rot, CW90));
                    } else if is_house(grid, j - 1, i + 1) {
                        self.add("roof_inner_corner", rel(rel(p, rot, S, 8), rot, W, 3), rotated(rot, CCW90));
                    }
                    if !is_house(grid, j, i - 1) {
                        self.add("roof_corner", p, rotated(rot, CW180));
                    } else if is_house(grid, j - 1, i - 1) {
                        self.add("roof_inner_corner", rel(p, rot, S, 1), rotated(rot, CW180));
                    }
                }
            }
        }
    }

    /// Finds `(mirror, rot)` with `T(+x) = door` and `T(+z) = along` (template axes -> canonical dirs).
    fn orientation(door: Option<usize>, along: usize) -> (Mirror, Rotation) {
        for mirror in [Mirror::None, Mirror::LeftRight] {
            for rot in Rotation::ALL {
                let img = |v: [i32; 3]| transform(v, mirror, rot, [0, 0, 0]);
                let to_dir = |v: [i32; 3]| (0..4).find(|&d| step(d) == (v[0], v[2])).unwrap();
                if to_dir(img([0, 0, 1])) == along && door.is_none_or(|d| to_dir(img([1, 0, 0])) == d) {
                    return (mirror, rot);
                }
            }
        }
        (Mirror::None, Rotation::None)
    }

    /// Adds a template fitted into the footprint `[cx0, cx1] x [cz0, cz1]` (canonical frame, world coords).
    fn add_fitted(&mut self, name: &str, mirror: Mirror, rot: Rotation, min_x: i32, y: i32, min_z: i32) {
        let Some(t) = load_template(&format!("woodland_mansion/{name}")) else { return };
        let a = transform([0, 0, 0], mirror, rot, [0, 0, 0]);
        let b = transform([t.size[0] - 1, 0, t.size[2] - 1], mirror, rot, [0, 0, 0]);
        let (tx, tz) = (a[0].min(b[0]), a[2].min(b[2]));
        self.pieces.push(MPiece { name: name.to_owned(), origin: [min_x - tx, y, min_z - tz], rot, mirror });
    }
}

pub struct Mansion {
    pub pieces: Vec<MPiece>,
    pub grid: MansionGridInfo,
}

pub struct MansionGridInfo {
    pub base: SimpleGrid,
    pub third: SimpleGrid,
    pub floor_rooms: [SimpleGrid; 3],
}

/// `WoodlandMansionPieces.generateMansion` in the canonical frame around `pos` (rotation NONE).
pub fn layout(random: &mut JRandom, pos: [i32; 3]) -> Mansion {
    let (base, third, floor_rooms, ex, ey) = {
        let g = MansionGrid::new(random);
        (g.base, g.third, g.floor_rooms, g.entrance_x, g.entrance_y)
    };
    let room_dir = |x: i32, y: i32, floor: usize, id: i32| room_1x2_direction(&floor_rooms, x, y, floor, id);
    let is_room_id = |x: i32, y: i32, floor: usize, id: i32| (floor_rooms[floor].get(x, y) & ROOM_ID_MASK) == id;
    let mut placer = Placer { random, pieces: Vec::new(), start_x: ex + 1, start_y: ey + 1 };
    let rot = Rotation::None;
    let mut data = PData { pos, rot, wall: "wall_flat" };
    placer.entrance(&mut data);
    let mut data2 = PData { pos: above(data.pos, 8), rot: data.rot, wall: "wall_window" };
    let (sx, sy) = (placer.start_x, placer.start_y);
    let (i, j) = (ex + 1, ey);
    placer.outer_walls(&mut data, &base, S, sx, sy, i, j);
    placer.outer_walls(&mut data2, &base, S, sx, sy, i, j);
    let mut data3 = PData { pos: above(data.pos, 19), rot: data.rot, wall: "wall_window" };
    let mut done = false;
    'outer: for k in 0..third.height {
        for l in (0..third.width).rev() {
            if is_house(&third, l, k) {
                data3.pos = rel(data3.pos, rot, S, 8 + (k - sy) * 8);
                data3.pos = rel(data3.pos, rot, E, (l - sx) * 8);
                placer.wall_piece(&mut data3);
                placer.outer_walls(&mut data3, &third, S, l, k, l, k);
                done = true;
                break 'outer;
            }
        }
    }
    let _ = done;
    placer.roof(above(pos, 16), rot, &base, Some(&third));
    placer.roof(above(pos, 27), rot, &third, None);

    for l1 in 0..3usize {
        let floor = if l1 == 0 { Floor::First } else { Floor::Upper };
        let bp = above(pos, 8 * l1 as i32 + if l1 == 2 { 3 } else { 0 });
        let rooms = &floor_rooms[l1];
        let grid4 = if l1 == 2 { &third } else { &base };
        let s_name = if l1 == 0 { "carpet_south_1" } else { "carpet_south_2" };
        let w_name = if l1 == 0 { "carpet_west_1" } else { "carpet_west_2" };
        for i1 in 0..grid4.height {
            for j1 in 0..grid4.width {
                if grid4.get(j1, i1) != CORRIDOR {
                    continue;
                }
                let b1 = rel(rel(bp, rot, S, 8 + (i1 - sy) * 8), rot, E, (j1 - sx) * 8);
                placer.add("corridor_floor", b1, rot);
                let flag = |x: i32, y: i32| grid4.get(x, y) == CORRIDOR || (rooms.get(x, y) & ROOM_CORRIDOR_FLAG) == ROOM_CORRIDOR_FLAG;
                if flag(j1, i1 - 1) {
                    placer.add("carpet_north", above(rel(b1, rot, E, 1), 1), rot);
                }
                if flag(j1 + 1, i1) {
                    placer.add("carpet_east", above(rel(rel(b1, rot, S, 1), rot, E, 5), 1), rot);
                }
                if flag(j1, i1 + 1) {
                    placer.add(s_name, rel(rel(b1, rot, S, 5), rot, W, 1), rot);
                }
                if flag(j1 - 1, i1) {
                    placer.add(w_name, rel(rel(b1, rot, W, 1), rot, N, 1), rot);
                }
            }
        }
        let wall = if l1 == 0 { "indoors_wall_1" } else { "indoors_wall_2" };
        let door = if l1 == 0 { "indoors_door_1" } else { "indoors_door_2" };
        for k1 in 0..grid4.height {
            for i2 in 0..grid4.width {
                let mut flag1 = l1 == 2 && grid4.get(i2, k1) == START_ROOM;
                if grid4.get(i2, k1) != ROOM && !flag1 {
                    continue;
                }
                let j2 = rooms.get(i2, k1);
                let k2 = j2 & ROOM_TYPE_MASK;
                let l2 = j2 & ROOM_ID_MASK;
                flag1 = flag1 && (j2 & ROOM_CORRIDOR_FLAG) == ROOM_CORRIDOR_FLAG;
                let mut list: Vec<usize> = Vec::new();
                if (j2 & ROOM_DOOR_FLAG) == ROOM_DOOR_FLAG {
                    for d in 0..4 {
                        let (dx, dz) = step(d);
                        if grid4.get(i2 + dx, k1 + dz) == CORRIDOR {
                            list.push(d);
                        }
                    }
                }
                let direction1: Option<usize> = if !list.is_empty() {
                    Some(list[placer.random.next_int_bound(list.len() as i32) as usize])
                } else if (j2 & ROOM_ORIGIN_FLAG) == ROOM_ORIGIN_FLAG {
                    Some(UP)
                } else {
                    None
                };
                let bp3 = rel(rel(bp, rot, S, 8 + (k1 - sy) * 8), rot, E, -1 + (i2 - sx) * 8);
                if is_house(grid4, i2 - 1, k1) && !is_room_id_floor(&is_room_id, i2 - 1, k1, l1, l2) {
                    placer.add(if direction1 == Some(W) { door } else { wall }, bp3, rot);
                }
                if grid4.get(i2 + 1, k1) == CORRIDOR && !flag1 {
                    let bp2 = rel(bp3, rot, E, 8);
                    placer.add(if direction1 == Some(E) { door } else { wall }, bp2, rot);
                }
                if is_house(grid4, i2, k1 + 1) && !is_room_id_floor(&is_room_id, i2, k1 + 1, l1, l2) {
                    let bp4 = rel(rel(bp3, rot, S, 7), rot, E, 7);
                    placer.add(if direction1 == Some(S) { door } else { wall }, bp4, rotated(rot, CW90));
                }
                if grid4.get(i2, k1 - 1) == CORRIDOR && !flag1 {
                    let bp5 = rel(rel(bp3, rot, N, 1), rot, E, 7);
                    placer.add(if direction1 == Some(N) { door } else { wall }, bp5, rotated(rot, CW90));
                }
                // The cell interior min corner in the canonical frame.
                let cell_x = bp3[0] + 1;
                let cell_z = bp3[2];
                let y = bp3[1];
                let find_room_cells = || -> (i32, i32, i32, i32) {
                    let (mut x0, mut x1, mut z0, mut z1) = (i32::MAX, i32::MIN, i32::MAX, i32::MIN);
                    for yy in 0..rooms.height {
                        for xx in 0..rooms.width {
                            if (rooms.get(xx, yy) & ROOM_ID_MASK) == l2 {
                                x0 = x0.min(xx);
                                x1 = x1.max(xx);
                                z0 = z0.min(yy);
                                z1 = z1.max(yy);
                            }
                        }
                    }
                    (x0, x1, z0, z1)
                };
                // Interior min corner of grid cell (gx, gz) relative to this cell.
                let corner = |gx: i32, gz: i32| (cell_x + (gx - i2) * 8, cell_z + (gz - k1) * 8);
                if k2 == ROOM_1X1 {
                    match direction1 {
                        Some(d) if d != UP => {
                            let name = floor.r1x1(placer.random);
                            // 1x1 rooms only rotate: the template door faces east.
                            let r = Rotation::from_steps((d + 4 - E) % 4);
                            let (x, z) = corner(i2, k1);
                            placer.add_fitted(&name, Mirror::None, r, x, y, z);
                        }
                        Some(_) => {
                            let name = floor.r1x1_secret(placer.random);
                            let (x, z) = corner(i2, k1);
                            placer.add_fitted(&name, Mirror::None, Rotation::None, x, y, z);
                        }
                        None => {}
                    }
                } else if k2 == ROOM_1X2 && direction1.is_some() {
                    let d = direction1.unwrap();
                    let r = room_dir(i2, k1, l1, l2).unwrap_or(S);
                    let stairs = (j2 & ROOM_STAIRS_FLAG) == ROOM_STAIRS_FLAG;
                    let (x0, _x1, z0, _z1) = find_room_cells();
                    let (mx, mz) = corner(x0, z0);
                    if d == UP {
                        let name = floor.secret_1x2(placer.random);
                        let (m, ro) = Placer::orientation(None, r);
                        placer.add_fitted(&name, m, ro, mx, y, mz);
                    } else if d == opposite(r) {
                        let name = floor.front(placer.random, stairs);
                        let (m, ro) = Placer::orientation(None, r);
                        placer.add_fitted(&name, m, ro, mx, y, mz);
                    } else {
                        let name = floor.side(placer.random, stairs);
                        let (m, ro) = Placer::orientation(Some(d), r);
                        placer.add_fitted(&name, m, ro, mx, y, mz);
                    }
                } else if k2 == ROOM_2X2 && direction1.is_some_and(|d| d != UP) {
                    let d = direction1.unwrap();
                    let mut d3 = cw(d);
                    let (dx, dz) = step(d3);
                    if !is_room_id_floor(&is_room_id, i2 + dx, k1 + dz, l1, l2) {
                        d3 = opposite(d3);
                    }
                    let name = floor.r2x2(placer.random);
                    let (m, ro) = Placer::orientation(Some(d), d3);
                    let (x0, _x1, z0, _z1) = find_room_cells();
                    let (mx, mz) = corner(x0, z0);
                    placer.add_fitted(&name, m, ro, mx, y, mz);
                } else if k2 == ROOM_2X2 && direction1 == Some(UP) {
                    let name = floor.secret_2x2();
                    let (x0, _x1, z0, _z1) = find_room_cells();
                    let (mx, mz) = corner(x0, z0);
                    placer.add_fitted(&name, Mirror::None, Rotation::None, mx, y, mz);
                }
            }
        }
    }
    let pieces = std::mem::take(&mut placer.pieces);
    Mansion { pieces, grid: MansionGridInfo { base, third, floor_rooms } }
}

fn is_room_id_floor(f: &dyn Fn(i32, i32, usize, i32) -> bool, x: i32, y: i32, floor: usize, id: i32) -> bool {
    f(x, y, floor, id)
}

// ---------------------------------------------------------------- placement into blocks

/// Result of generating a mansion start.
pub struct Built {
    pub bbox: BBox,
    pub placed: Placed,
    pub pieces: usize,
}

fn rotate_vec(v: [i32; 3], rot: Rotation) -> [i32; 3] {
    transform(v, Mirror::None, rot, [0, 0, 0])
}

/// Generates the whole mansion (all pieces) for the start chunk, like `MansionStructure`.
pub fn generate(seed: i64, cx: i32, cz: i32, ground: &dyn Ground) -> Option<Built> {
    let mut rng = JRandom::large_feature_seed(seed, cx, cz);
    let rotation = Rotation::random(&mut rng);
    let (mut i, mut j) = (5, 5);
    match rotation {
        Rotation::Cw90 => i = -5,
        Rotation::Cw180 => {
            i = -5;
            j = -5;
        }
        Rotation::Ccw90 => j = -5,
        Rotation::None => {}
    }
    let (k, l) = (cx * 16 + 7, cz * 16 + 7);
    let h = |x: i32, z: i32| ground.free_height(x, z);
    let y = h(k, l).min(h(k, l + j)).min(h(k + i, l)).min(h(k + i, l + j));
    if y < 60 {
        return None;
    }
    let pos = [k, y, l];
    let m = layout(&mut rng, pos);
    let mut placed = Placed::default();
    let mut bbox: Option<BBox> = None;
    for p in &m.pieces {
        let Some(t) = load_template(&format!("woodland_mansion/{}", p.name)) else { continue };
        // Rotate the canonical origin about the structure origin.
        let rel_o = rotate_vec([p.origin[0] - pos[0], 0, p.origin[2] - pos[2]], rotation);
        let origin = [pos[0] + rel_o[0], p.origin[1], pos[2] + rel_o[2]];
        let total = Rotation::from_steps(p.rot.steps() + rotation.steps());
        place_piece(&t, p.mirror, total, origin, ground, &mut placed, &mut bbox);
    }
    Some(Built { bbox: bbox?, placed, pieces: m.pieces.len() })
}

fn place_piece(t: &Template, mirror: Mirror, rot: Rotation, origin: [i32; 3], ground: &dyn Ground, out: &mut Placed, bbox: &mut Option<BBox>) {
    // Block placement (processors none; air is placed, structure blocks ignored).
    place::place_template(
        t,
        &place::Settings { rot, mirror, pivot: [0, 0, 0], origin, processors: &[], replace_jigsaws: false, ignore_air: false, gravity: false },
        ground,
        out,
    );
    // Template bounding box with mirror.
    let a = pos_add(transform([0, 0, 0], mirror, rot, [0; 3]), origin);
    let b = pos_add(transform([t.size[0] - 1, t.size[1] - 1, t.size[2] - 1], mirror, rot, [0; 3]), origin);
    let tb = BBox::from_corners(a, b);
    match bbox {
        Some(total) => {
            total.encapsulate(tb.min);
            total.encapsulate(tb.max);
        }
        None => *bbox = Some(tb),
    }
    // Data markers.
    let pal = &t.palettes[0];
    for blk in &t.blocks {
        let Some(entry) = pal.get(blk.state) else { continue };
        if entry.name != "structure_block" {
            continue;
        }
        let Some(meta) = blk.nbt.as_ref().and_then(|n| n.str_of("metadata")) else { continue };
        let w = pos_add(transform(blk.pos, mirror, rot, [0; 3]), origin);
        let feet = [f64::from(w[0]) + 0.5, f64::from(w[1]), f64::from(w[2]) + 0.5];
        if let Some(dir) = meta.strip_prefix("Chest") {
            let d = match dir {
                "West" => W,
                "East" => E,
                "South" => S,
                _ => N,
            };
            let facing = ["north", "east", "south", "west"][rotate_dir(d, rot)];
            out.puts.push((w[0], w[1], w[2], props("chest", &[("facing", facing)])));
            out.chests.push((w, "chests/woodland_mansion".to_owned()));
            continue;
        }
        match meta {
            "Mage" => {
                out.puts.push((w[0], w[1], w[2], blocks::AIR));
                out.mobs.push(("evoker", feet));
            }
            "Warrior" => {
                out.puts.push((w[0], w[1], w[2], blocks::AIR));
                out.mobs.push(("vindicator", feet));
            }
            "Group of Allays" => {
                out.puts.push((w[0], w[1], w[2], blocks::AIR));
                for _ in 0..3 {
                    out.mobs.push(("allay", feet));
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Flat;
    impl Ground for Flat {
        fn free_height(&self, _: i32, _: i32) -> i32 {
            80
        }
        fn existing(&self, _: i32, y: i32, _: i32) -> u32 {
            if y < 80 { blocks::STONE } else { blocks::AIR }
        }
    }

    #[test]
    fn grid_is_deterministic_and_has_rooms() {
        for seed in 0..40 {
            let mut r1 = JRandom::new(seed);
            let mut r2 = JRandom::new(seed);
            let g1 = MansionGrid::new(&mut r1);
            let g2 = MansionGrid::new(&mut r2);
            assert_eq!(g1.base.cells, g2.base.cells);
            let houses = (0..11).flat_map(|x| (0..11).map(move |y| (x, y))).filter(|&(x, y)| is_house(&g1.base, x, y)).count();
            assert!(houses >= 16, "tiny mansion {houses} (seed {seed})");
            // Entrance start room is intact.
            assert_eq!(g1.base.get(7, 4), START_ROOM);
        }
    }

    #[test]
    fn mansion_has_three_floors_rooms_and_mobs() {
        let mut found = 0;
        for cz in 0..12 {
            let Some(m) = generate(5, 3, cz, &Flat) else { continue };
            found += 1;
            let h = m.bbox.max[1] - m.bbox.min[1];
            assert!(h >= 28, "mansion height {h}");
            assert!(m.pieces > 60);
            let names: Vec<_> = m.placed.mobs.iter().map(|m| m.0).collect();
            assert!(names.contains(&"vindicator"));
            assert!(!m.placed.chests.is_empty());
            // Pieces were available for every layout piece (no missing template).
            let again = generate(5, 3, cz, &Flat).unwrap();
            assert_eq!(again.placed.puts.len(), m.placed.puts.len());
            assert_eq!(again.bbox, m.bbox);
        }
        assert!(found > 0);
    }

    #[test]
    fn layout_piece_footprints_are_sane() {
        let mut r = JRandom::new(123);
        let m = layout(&mut r, [0, 64, 0]);
        let mut floors = std::collections::BTreeSet::new();
        for p in &m.pieces {
            let t = load_template(&format!("woodland_mansion/{}", p.name)).expect("template exists");
            let a = pos_add(transform([0, 0, 0], p.mirror, p.rot, [0; 3]), p.origin);
            let b = pos_add(transform([t.size[0] - 1, 0, t.size[2] - 1], p.mirror, p.rot, [0; 3]), p.origin);
            let (x0, x1) = (a[0].min(b[0]), a[0].max(b[0]));
            let (z0, z1) = (a[2].min(b[2]), a[2].max(b[2]));
            assert!(x0 >= -90 && x1 <= 40 && z0 >= -40 && z1 <= 100, "{} at {:?} spans {x0}..{x1} {z0}..{z1}", p.name, p.origin);
            floors.insert(p.origin[1]);
        }
        assert!(floors.len() >= 4, "{floors:?}");
        assert!(m.pieces.iter().any(|p| p.name.starts_with("1x2_")));
        assert!(m.pieces.iter().any(|p| p.name.starts_with("2x2_")) || m.pieces.iter().any(|p| p.name.starts_with("1x1_")));
    }

    #[test]
    #[ignore]
    fn print_floor_plan() {
        let mut r = JRandom::new(123);
        let m = layout(&mut r, [0, 64, 0]);
        for y in [64, 72, 83] {
            let mut map = vec![vec!['.'; 120]; 80];
            for p in m.pieces.iter().filter(|p| p.origin[1] == y || (y == 64 && p.name == "entrance")) {
                let t = load_template(&format!("woodland_mansion/{}", p.name)).unwrap();
                let a = pos_add(transform([0, 0, 0], p.mirror, p.rot, [0; 3]), p.origin);
                let b = pos_add(transform([t.size[0] - 1, 0, t.size[2] - 1], p.mirror, p.rot, [0; 3]), p.origin);
                let ch = p.name.chars().next().unwrap();
                let ch = if p.name.starts_with("wall") || p.name.starts_with("indoors") { '#' } else if p.name.starts_with("corridor") || p.name.starts_with("carpet") { ',' } else { ch };
                for z in a[2].min(b[2])..=a[2].max(b[2]) {
                    for x in a[0].min(b[0])..=a[0].max(b[0]) {
                        let (ix, iz) = (x + 70, z + 10);
                        if (0..120).contains(&ix) && (0..80).contains(&iz) {
                            map[iz as usize][ix as usize] = ch;
                        }
                    }
                }
            }
            println!("floor y={y}");
            for row in map {
                println!("{}", row.into_iter().collect::<String>());
            }
        }
        for floor in 0..3 {
            let g = &m.grid.floor_rooms[floor];
            for y in 0..11 {
                println!("{}", (0..11).map(|x| format!("{:3}", (g.get(x, y) & 65535))).collect::<String>());
            }
            println!();
        }
    }
}
