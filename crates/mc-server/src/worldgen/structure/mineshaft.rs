//! Abandoned mineshafts: port of vanilla `MineshaftPieces` (room, corridor, crossing, stairs).
//!
//! Layout generation is data free (`Mineshaft::generate`); the blocks are written per chunk by
//! [`Mineshaft::apply`], which reads the chunk being generated like vanilla's `postProcess` does.

use super::template::{BBox, JRandom, Mirror, Rotation, dir_step, transform_state};
use crate::{blk, blocks};

const NORTH: usize = 0;
const EAST: usize = 1;
const SOUTH: usize = 2;
const WEST: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Room,
    Corridor,
    Crossing,
    Stairs,
}

#[derive(Clone, Debug)]
pub struct MPiece {
    pub kind: Kind,
    pub bbox: BBox,
    pub orient: usize,
    pub depth: i32,
    pub has_rails: bool,
    pub has_spiders: bool,
    pub sections: i32,
    pub two_floored: bool,
    pub entrances: Vec<BBox>,
}

#[derive(Debug)]
pub struct Mineshaft {
    pub pieces: Vec<MPiece>,
    pub mesa: bool,
    pub bbox: BBox,
    pub seed: i64,
    /// Chest candidates (world positions) and the spider spawner positions.
    pub chests: Vec<[i32; 3]>,
    pub spawners: Vec<[i32; 3]>,
}

struct Gen<'a> {
    pieces: Vec<MPiece>,
    rng: &'a mut JRandom,
    start_min_x: i32,
    start_min_z: i32,
}

fn bb(x0: i32, y0: i32, z0: i32, x1: i32, y1: i32, z1: i32) -> BBox {
    BBox::from_corners([x0, y0, z0], [x1, y1, z1])
}

impl Gen<'_> {
    fn collides(&self, b: &BBox) -> bool {
        self.pieces.iter().any(|p| p.bbox.intersects(b))
    }

    fn shaft(&mut self, x: i32, y: i32, z: i32, dir: usize, depth: i32) -> Option<usize> {
        if depth > 8 {
            return None;
        }
        if (x - self.start_min_x).abs() > 80 || (z - self.start_min_z).abs() > 80 {
            return None;
        }
        let piece = self.create(x, y, z, dir, depth + 1)?;
        self.pieces.push(piece);
        let index = self.pieces.len() - 1;
        self.add_children(index);
        Some(index)
    }

    fn create(&mut self, x: i32, y: i32, z: i32, dir: usize, depth: i32) -> Option<MPiece> {
        let i = self.rng.next_int_bound(100);
        let base = MPiece {
            kind: Kind::Corridor,
            bbox: bb(x, y, z, x, y, z),
            orient: dir,
            depth,
            has_rails: false,
            has_spiders: false,
            sections: 0,
            two_floored: false,
            entrances: Vec::new(),
        };
        if i >= 80 {
            let mut b = bb(x, y, z, x, y + 2, z);
            if self.rng.next_int_bound(4) == 0 {
                b.max[1] += 4;
            }
            match dir {
                SOUTH => {
                    b.min[0] = x - 1;
                    b.max[0] = x + 3;
                    b.max[2] = z + 3 + 1;
                }
                WEST => {
                    b.min[0] = x - 4;
                    b.min[2] = z - 1;
                    b.max[2] = z + 3;
                }
                EAST => {
                    b.max[0] = x + 3 + 1;
                    b.min[2] = z - 1;
                    b.max[2] = z + 3;
                }
                _ => {
                    b.min[0] = x - 1;
                    b.max[0] = x + 3;
                    b.min[2] = z - 4;
                }
            }
            if !self.collides(&b) {
                return Some(MPiece { kind: Kind::Crossing, bbox: b, two_floored: b.span(1) > 3, ..base });
            }
        } else if i >= 70 {
            let mut b = bb(x, y - 5, z, x, y + 3 - 1, z);
            match dir {
                SOUTH => {
                    b.max[0] = x + 2;
                    b.max[2] = z + 8;
                }
                WEST => {
                    b.min[0] = x - 8;
                    b.max[2] = z + 2;
                }
                EAST => {
                    b.max[0] = x + 8;
                    b.max[2] = z + 2;
                }
                _ => {
                    b.max[0] = x + 2;
                    b.min[2] = z - 8;
                }
            }
            if !self.collides(&b) {
                return Some(MPiece { kind: Kind::Stairs, bbox: b, ..base });
            }
        } else {
            let mut b = bb(x, y, z, x, y + 2, z);
            let mut n = self.rng.next_int_bound(3) + 2;
            while n > 0 {
                let j = n * 5;
                b = bb(x, y, z, x, y + 2, z);
                match dir {
                    SOUTH => {
                        b.max[0] = x + 2;
                        b.max[2] = z + (j - 1);
                    }
                    WEST => {
                        b.min[0] = x - (j - 1);
                        b.max[2] = z + 2;
                    }
                    EAST => {
                        b.max[0] = x + (j - 1);
                        b.max[2] = z + 2;
                    }
                    _ => {
                        b.max[0] = x + 2;
                        b.min[2] = z - (j - 1);
                    }
                }
                if !self.collides(&b) {
                    break;
                }
                n -= 1;
            }
            if n > 0 {
                let has_rails = self.rng.next_int_bound(3) == 0;
                let has_spiders = !has_rails && self.rng.next_int_bound(23) == 0;
                let sections = if dir == NORTH || dir == SOUTH { b.span(2) / 5 } else { b.span(0) / 5 };
                return Some(MPiece { kind: Kind::Corridor, bbox: b, has_rails, has_spiders, sections, ..base });
            }
        }
        None
    }

    fn add_children(&mut self, index: usize) {
        let p = self.pieces[index].clone();
        let (b, depth, dir) = (p.bbox, p.depth, p.orient);
        match p.kind {
            Kind::Room => {}
            Kind::Corridor => {
                let i = self.rng.next_int_bound(4);
                let y = b.min[1] - 1 + self.rng.next_int_bound(3);
                match dir {
                    SOUTH => {
                        if i <= 1 {
                            self.shaft(b.min[0], y, b.max[2] + 1, dir, depth);
                        } else if i == 2 {
                            self.shaft(b.min[0] - 1, y, b.max[2] - 3, WEST, depth);
                        } else {
                            self.shaft(b.max[0] + 1, y, b.max[2] - 3, EAST, depth);
                        }
                    }
                    WEST => {
                        if i <= 1 {
                            self.shaft(b.min[0] - 1, y, b.min[2], dir, depth);
                        } else if i == 2 {
                            self.shaft(b.min[0], y, b.min[2] - 1, NORTH, depth);
                        } else {
                            self.shaft(b.min[0], y, b.max[2] + 1, SOUTH, depth);
                        }
                    }
                    EAST => {
                        if i <= 1 {
                            self.shaft(b.max[0] + 1, y, b.min[2], dir, depth);
                        } else if i == 2 {
                            self.shaft(b.max[0] - 3, y, b.min[2] - 1, NORTH, depth);
                        } else {
                            self.shaft(b.max[0] - 3, y, b.max[2] + 1, SOUTH, depth);
                        }
                    }
                    _ => {
                        if i <= 1 {
                            self.shaft(b.min[0], y, b.min[2] - 1, dir, depth);
                        } else if i == 2 {
                            self.shaft(b.min[0] - 1, y, b.min[2], WEST, depth);
                        } else {
                            self.shaft(b.max[0] + 1, y, b.min[2], EAST, depth);
                        }
                    }
                }
                if depth < 8 {
                    if dir == NORTH || dir == SOUTH {
                        let mut z = b.min[2] + 3;
                        while z + 3 <= b.max[2] {
                            let k = self.rng.next_int_bound(5);
                            if k == 0 {
                                self.shaft(b.min[0] - 1, b.min[1], z, WEST, depth + 1);
                            } else if k == 1 {
                                self.shaft(b.max[0] + 1, b.min[1], z, EAST, depth + 1);
                            }
                            z += 5;
                        }
                    } else {
                        let mut x = b.min[0] + 3;
                        while x + 3 <= b.max[0] {
                            let k = self.rng.next_int_bound(5);
                            if k == 0 {
                                self.shaft(x, b.min[1], b.min[2] - 1, NORTH, depth + 1);
                            } else if k == 1 {
                                self.shaft(x, b.min[1], b.max[2] + 1, SOUTH, depth + 1);
                            }
                            x += 5;
                        }
                    }
                }
            }
            Kind::Crossing => {
                match dir {
                    SOUTH => {
                        self.shaft(b.min[0] + 1, b.min[1], b.max[2] + 1, SOUTH, depth);
                        self.shaft(b.min[0] - 1, b.min[1], b.min[2] + 1, WEST, depth);
                        self.shaft(b.max[0] + 1, b.min[1], b.min[2] + 1, EAST, depth);
                    }
                    WEST => {
                        self.shaft(b.min[0] + 1, b.min[1], b.min[2] - 1, NORTH, depth);
                        self.shaft(b.min[0] + 1, b.min[1], b.max[2] + 1, SOUTH, depth);
                        self.shaft(b.min[0] - 1, b.min[1], b.min[2] + 1, WEST, depth);
                    }
                    EAST => {
                        self.shaft(b.min[0] + 1, b.min[1], b.min[2] - 1, NORTH, depth);
                        self.shaft(b.min[0] + 1, b.min[1], b.max[2] + 1, SOUTH, depth);
                        self.shaft(b.max[0] + 1, b.min[1], b.min[2] + 1, EAST, depth);
                    }
                    _ => {
                        self.shaft(b.min[0] + 1, b.min[1], b.min[2] - 1, NORTH, depth);
                        self.shaft(b.min[0] - 1, b.min[1], b.min[2] + 1, WEST, depth);
                        self.shaft(b.max[0] + 1, b.min[1], b.min[2] + 1, EAST, depth);
                    }
                }
                if p.two_floored {
                    let y = b.min[1] + 3 + 1;
                    if self.rng.next_boolean() {
                        self.shaft(b.min[0] + 1, y, b.min[2] - 1, NORTH, depth);
                    }
                    if self.rng.next_boolean() {
                        self.shaft(b.min[0] - 1, y, b.min[2] + 1, WEST, depth);
                    }
                    if self.rng.next_boolean() {
                        self.shaft(b.max[0] + 1, y, b.min[2] + 1, EAST, depth);
                    }
                    if self.rng.next_boolean() {
                        self.shaft(b.min[0] + 1, y, b.max[2] + 1, SOUTH, depth);
                    }
                }
            }
            Kind::Stairs => match dir {
                SOUTH => {
                    self.shaft(b.min[0], b.min[1], b.max[2] + 1, SOUTH, depth);
                }
                WEST => {
                    self.shaft(b.min[0] - 1, b.min[1], b.min[2], WEST, depth);
                }
                EAST => {
                    self.shaft(b.max[0] + 1, b.min[1], b.min[2], EAST, depth);
                }
                _ => {
                    self.shaft(b.min[0], b.min[1], b.min[2] - 1, NORTH, depth);
                }
            },
        }
    }

    fn room_children(&mut self) {
        let b = self.pieces[0].bbox;
        let depth = self.pieces[0].depth;
        let mut i = b.span(1) - 3 - 1;
        if i <= 0 {
            i = 1;
        }
        for side in 0..4 {
            let span = if side < 2 { b.span(0) } else { b.span(2) };
            let mut j = 0;
            while j < span {
                j += self.rng.next_int_bound(span);
                if j + 3 > span {
                    break;
                }
                let y = b.min[1] + self.rng.next_int_bound(i) + 1;
                let made = match side {
                    0 => self.shaft(b.min[0] + j, y, b.min[2] - 1, NORTH, depth),
                    1 => self.shaft(b.min[0] + j, y, b.max[2] + 1, SOUTH, depth),
                    2 => self.shaft(b.min[0] - 1, y, b.min[2] + j, WEST, depth),
                    _ => self.shaft(b.max[0] + 1, y, b.min[2] + j, EAST, depth),
                };
                if let Some(idx) = made {
                    let pb = self.pieces[idx].bbox;
                    let entrance = match side {
                        0 => bb(pb.min[0], pb.min[1], b.min[2], pb.max[0], pb.max[1], b.min[2] + 1),
                        1 => bb(pb.min[0], pb.min[1], b.max[2] - 1, pb.max[0], pb.max[1], b.max[2]),
                        2 => bb(b.min[0], pb.min[1], pb.min[2], b.min[0] + 1, pb.max[1], pb.max[2]),
                        _ => bb(b.max[0] - 1, pb.min[1], pb.min[2], b.max[0], pb.max[1], pb.max[2]),
                    };
                    self.pieces[0].entrances.push(entrance);
                }
                j += 4;
            }
        }
    }
}

impl Mineshaft {
    /// Generates the piece layout of the mineshaft starting in chunk `(chunk_x, chunk_z)`.
    /// `ocean_floor` is queried only for mesa mineshafts.
    pub fn generate(
        seed: i64,
        chunk_x: i32,
        chunk_z: i32,
        mesa: bool,
        sea_level: i32,
        min_y: i32,
        ocean_floor: &dyn Fn(i32, i32) -> i32,
    ) -> Mineshaft {
        let mut rng = JRandom::large_feature_seed(seed, chunk_x, chunk_z);
        let west = chunk_x * 16 + 2;
        let north = chunk_z * 16 + 2;
        let room = bb(
            west,
            50,
            north,
            west + 7 + rng.next_int_bound(6),
            54 + rng.next_int_bound(6),
            north + 7 + rng.next_int_bound(6),
        );
        let mut g = Gen {
            pieces: vec![MPiece {
                kind: Kind::Room,
                bbox: room,
                orient: NORTH,
                depth: 0,
                has_rails: false,
                has_spiders: false,
                sections: 0,
                two_floored: false,
                entrances: Vec::new(),
            }],
            rng: &mut rng,
            start_min_x: room.min[0],
            start_min_z: room.min[2],
        };
        g.room_children();
        let mut pieces = g.pieces;
        let mut total = pieces[0].bbox;
        for p in &pieces {
            total.encapsulate(p.bbox.min);
            total.encapsulate(p.bbox.max);
        }
        let offset = if mesa {
            let c = total.center();
            let j = ocean_floor(c[0], c[2]);
            let k = if j <= sea_level { sea_level } else { rng.between(sea_level, j) };
            k - c[1]
        } else {
            let i = sea_level - 10;
            let mut j = total.span(1) + min_y + 1;
            if j < i {
                j += rng.next_int_bound(i - j);
            }
            j - total.max[1]
        };
        for p in &mut pieces {
            p.bbox = p.bbox.moved([0, offset, 0]);
            for e in &mut p.entrances {
                *e = e.moved([0, offset, 0]);
            }
        }
        let total = total.moved([0, offset, 0]);
        let mut chests = Vec::new();
        let mut spawners = Vec::new();
        let mut decor = JRandom::new(seed ^ (i64::from(chunk_x) << 20) ^ i64::from(chunk_z).wrapping_mul(0x9E37_79B9));
        for p in &pieces {
            if p.kind != Kind::Corridor {
                continue;
            }
            let mut placed_spawner = false;
            for m in 0..p.sections {
                let n = 2 + m * 5;
                if decor.next_int_bound(100) == 0 {
                    chests.push(world(p, 2, 0, n - 1));
                }
                if decor.next_int_bound(100) == 0 {
                    chests.push(world(p, 0, 0, n + 1));
                }
                if p.has_spiders && !placed_spawner {
                    placed_spawner = true;
                    let q = n - 1 + decor.next_int_bound(3);
                    spawners.push(world(p, 1, 0, q));
                }
            }
        }
        Mineshaft { pieces, mesa, bbox: total, seed, chests, spawners }
    }
}

/// Piece-local to world coordinates (`StructurePiece.getWorldX/Y/Z`).
fn world(p: &MPiece, x: i32, y: i32, z: i32) -> [i32; 3] {
    let b = p.bbox;
    let (wx, wz) = match p.orient {
        NORTH => (b.min[0] + x, b.max[2] - z),
        SOUTH => (b.min[0] + x, b.min[2] + z),
        WEST => (b.max[0] - z, b.min[2] + x),
        _ => (b.min[0] + z, b.min[2] + x),
    };
    [wx, b.min[1] + y, wz]
}

fn orient_transform(orient: usize) -> (Rotation, Mirror) {
    match orient {
        SOUTH => (Rotation::None, Mirror::LeftRight),
        WEST => (Rotation::Cw90, Mirror::LeftRight),
        EAST => (Rotation::Cw90, Mirror::None),
        _ => (Rotation::None, Mirror::None),
    }
}

// ---------------------------------------------------------------- per chunk placement

struct Canvas<'a> {
    data: &'a mut [u16],
    min_x: i32,
    min_z: i32,
    min_y: i32,
    height: i32,
}

impl Canvas<'_> {
    fn idx(&self, x: i32, y: i32, z: i32) -> Option<usize> {
        let (lx, lz) = (x - self.min_x, z - self.min_z);
        if !(0..16).contains(&lx) || !(0..16).contains(&lz) || y < self.min_y || y >= self.min_y + self.height {
            return None;
        }
        Some((((y - self.min_y) as usize) << 8) | ((lz as usize) << 4) | lx as usize)
    }

    fn get(&self, x: i32, y: i32, z: i32) -> Option<u32> {
        self.idx(x, y, z).map(|i| u32::from(self.data[i]))
    }

    fn set(&mut self, x: i32, y: i32, z: i32, s: u32) {
        if let Some(i) = self.idx(x, y, z) {
            self.data[i] = s as u16;
        }
    }
}

fn is_liquid(s: u32) -> bool {
    s == blocks::WATER || s == blocks::LAVA || blocks::by_state(s).is_some_and(|b| b.name == "water" || b.name == "lava")
}

fn edges_liquid(c: &Canvas, b: &BBox) -> bool {
    let (cx0, cx1, cz0, cz1) = (c.min_x, c.min_x + 15, c.min_z, c.min_z + 15);
    let (cy0, cy1) = (c.min_y, c.min_y + c.height - 1);
    let i = (b.min[0] - 1).max(cx0);
    let j = (b.min[1] - 1).max(cy0);
    let k = (b.min[2] - 1).max(cz0);
    let l = (b.max[0] + 1).min(cx1);
    let m = (b.max[1] + 1).min(cy1);
    let n = (b.max[2] + 1).min(cz1);
    let liq = |x: i32, y: i32, z: i32| c.get(x, y, z).is_some_and(is_liquid);
    for x in i..=l {
        for z in k..=n {
            if liq(x, j, z) || liq(x, m, z) {
                return true;
            }
        }
    }
    for x in i..=l {
        for y in j..=m {
            if liq(x, y, k) || liq(x, y, n) {
                return true;
            }
        }
    }
    for z in k..=n {
        for y in j..=m {
            if liq(i, y, z) || liq(l, y, z) {
                return true;
            }
        }
    }
    false
}

/// Local-coordinate painter for one piece.
struct Painter<'a, 'b> {
    c: &'a mut Canvas<'b>,
    p: &'a MPiece,
    rng: JRandom,
    planks: u32,
    fence: u32,
}

impl Painter<'_, '_> {
    fn w(&self, x: i32, y: i32, z: i32) -> [i32; 3] {
        world(self.p, x, y, z)
    }

    fn get(&self, x: i32, y: i32, z: i32) -> Option<u32> {
        let w = self.w(x, y, z);
        self.c.get(w[0], w[1], w[2])
    }

    fn set(&mut self, x: i32, y: i32, z: i32, s: u32) {
        let w = self.w(x, y, z);
        self.c.set(w[0], w[1], w[2], s);
    }

    fn st(&self, s: u32) -> u32 {
        let (rot, mirror) = orient_transform(self.p.orient);
        transform_state(s, rot, mirror)
    }

    #[allow(clippy::too_many_arguments)]
    fn box_(&mut self, x0: i32, y0: i32, z0: i32, x1: i32, y1: i32, z1: i32, edge: u32, fill: u32) {
        for y in y0..=y1 {
            for x in x0..=x1 {
                for z in z0..=z1 {
                    let on_edge = x == x0 || x == x1 || y == y0 || y == y1 || z == z0 || z == z1;
                    self.set(x, y, z, if on_edge { edge } else { fill });
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn maybe_box(&mut self, chance: f32, x0: i32, y0: i32, z0: i32, x1: i32, y1: i32, z1: i32, edge: u32, fill: u32) {
        for y in y0..=y1 {
            for x in x0..=x1 {
                for z in z0..=z1 {
                    if self.rng.next_float() > chance {
                        continue;
                    }
                    let on_edge = x == x0 || x == x1 || y == y0 || y == y1 || z == z0 || z == z1;
                    self.set(x, y, z, if on_edge { edge } else { fill });
                }
            }
        }
    }

    fn maybe_block(&mut self, chance: f32, x: i32, y: i32, z: i32, s: u32) {
        if self.rng.next_float() < chance {
            self.set(x, y, z, s);
        }
    }

    fn sturdy_neighbours(&self, x: i32, y: i32, z: i32, count: i32) -> bool {
        let w = self.w(x, y, z);
        let mut n = 0;
        for d in 0..6 {
            let s = dir_step(d);
            if self.c.get(w[0] + s[0], w[1] + s[1], w[2] + s[2]).is_some_and(blocks::is_solid) {
                n += 1;
                if n >= count {
                    return true;
                }
            }
        }
        false
    }

    fn cobweb(&mut self, chance: f32, x: i32, y: i32, z: i32) {
        if self.rng.next_float() < chance && self.sturdy_neighbours(x, y, z, 2) {
            self.set(x, y, z, blk!("cobweb"));
        }
    }

    fn support(&mut self, x0: i32, y0: i32, z: i32, y1: i32, x1: i32) {
        let supporting = (x0..=x1).all(|x| self.get(x, y1 + 1, z).is_some_and(|s| s != blocks::AIR));
        if !supporting {
            return;
        }
        let (planks, fence) = (self.planks, self.fence);
        let def = blocks::by_state(fence);
        let west = self.st(def.map_or(fence, |d| d.with_prop(fence, "west", "true")));
        let east = self.st(def.map_or(fence, |d| d.with_prop(fence, "east", "true")));
        self.box_(x0, y0, z, x0, y1 - 1, z, west, blocks::AIR);
        self.box_(x1, y0, z, x1, y1 - 1, z, east, blocks::AIR);
        if self.rng.next_int_bound(4) == 0 {
            self.set(x0, y1, z, planks);
            self.set(x1, y1, z, planks);
        } else {
            self.box_(x0, y1, z, x1, y1, z, planks, blocks::AIR);
            let south = self.st(blk!("wall_torch", "facing" => "south"));
            let north = self.st(blk!("wall_torch", "facing" => "north"));
            self.maybe_block(0.05, x0 + 1, y1, z - 1, south);
            self.maybe_block(0.05, x0 + 1, y1, z + 1, north);
        }
    }
}

impl Mineshaft {
    /// Writes the pieces overlapping chunk `(chunk_x, chunk_z)` into its block data.
    pub fn apply(&self, data: &mut [u16], chunk_x: i32, chunk_z: i32, min_y: i32, height: i32) {
        let (bx, bz) = (chunk_x * 16, chunk_z * 16);
        if !self.bbox.intersects_xz(bx, bz, bx + 15, bz + 15) {
            return;
        }
        let (planks, fence) = if self.mesa {
            (blk!("dark_oak_planks"), blk!("dark_oak_fence"))
        } else {
            (blk!("oak_planks"), blk!("oak_fence"))
        };
        let mut canvas = Canvas { data, min_x: bx, min_z: bz, min_y, height };
        for (index, p) in self.pieces.iter().enumerate() {
            if !p.bbox.intersects_xz(bx, bz, bx + 15, bz + 15) {
                continue;
            }
            if edges_liquid(&canvas, &p.bbox) {
                continue;
            }
            let seed = self.seed ^ (i64::from(chunk_x) << 24) ^ i64::from(chunk_z).wrapping_mul(0x2545_F491) ^ ((index as i64) << 40);
            let mut painter = Painter { c: &mut canvas, p, rng: JRandom::new(seed), planks, fence };
            match p.kind {
                Kind::Room => paint_room(&mut painter),
                Kind::Corridor => paint_corridor(&mut painter),
                Kind::Crossing => paint_crossing(&mut painter),
                Kind::Stairs => paint_stairs(&mut painter),
            }
        }
        // Chests go in last, on top of corridors.
        let chest = blk!("chest");
        for pos in &self.chests {
            if let (Some(here), Some(below)) = (canvas.get(pos[0], pos[1], pos[2]), canvas.get(pos[0], pos[1] - 1, pos[2])) {
                if here == blocks::AIR && below != blocks::AIR {
                    canvas.set(pos[0], pos[1], pos[2], chest);
                }
            }
        }
        let spawner = blk!("spawner");
        for pos in &self.spawners {
            if canvas.get(pos[0], pos[1], pos[2]).is_some() {
                canvas.set(pos[0], pos[1], pos[2], spawner);
            }
        }
    }
}

fn fill_world(c: &mut Canvas, a: [i32; 3], b: [i32; 3], s: u32) {
    for y in a[1]..=b[1] {
        for x in a[0]..=b[0] {
            for z in a[2]..=b[2] {
                c.set(x, y, z, s);
            }
        }
    }
}

fn paint_room(p: &mut Painter) {
    let b = p.p.bbox;
    let air = blocks::AIR;
    fill_world(p.c, b.min, [b.max[0], b.min[1], b.max[2]], blocks::DIRT);
    fill_world(p.c, [b.min[0], b.min[1] + 1, b.min[2]], [b.max[0], (b.min[1] + 3).min(b.max[1]), b.max[2]], air);
    for e in p.p.entrances.clone() {
        fill_world(p.c, [e.min[0], e.max[1] - 2, e.min[2]], e.max, air);
    }
    let (x0, y0, z0, x1, y1, z1) = (b.min[0], b.min[1] + 4, b.min[2], b.max[0], b.max[1], b.max[2]);
    let (f, g, h) = ((x1 - x0 + 1) as f32, (y1 - y0 + 1) as f32, (z1 - z0 + 1) as f32);
    let (ci, cj) = (x0 as f32 + f / 2.0, z0 as f32 + h / 2.0);
    for y in y0..=y1 {
        let l = (y - y0) as f32 / g;
        for x in x0..=x1 {
            let n = (x as f32 - ci) / (f * 0.5);
            for z in z0..=z1 {
                let q = (z as f32 - cj) / (h * 0.5);
                if n * n + l * l + q * q <= 1.05 {
                    p.c.set(x, y, z, air);
                }
            }
        }
    }
}

fn paint_corridor(p: &mut Painter) {
    let sections = p.p.sections * 5 - 1;
    let air = blocks::AIR;
    let planks = p.planks;
    p.box_(0, 0, 0, 2, 1, sections, air, air);
    p.maybe_box(0.8, 0, 2, 0, 2, 2, sections, air, air);
    if p.p.has_spiders {
        p.maybe_box(0.6, 0, 0, 0, 2, 1, sections, blk!("cobweb"), air);
    }
    for m in 0..p.p.sections {
        let n = 2 + m * 5;
        p.support(0, 0, n, 2, 2);
        for (dx, dz, chance) in [
            (0, -1, 0.1),
            (2, -1, 0.1),
            (0, 1, 0.1),
            (2, 1, 0.1),
            (0, -2, 0.05),
            (2, -2, 0.05),
            (0, 2, 0.05),
            (2, 2, 0.05),
        ] {
            p.cobweb(chance, dx, 2, n + dz);
        }
    }
    for x in 0..=2 {
        for z in 0..=sections {
            if p.get(x, -1, z) == Some(blocks::AIR) {
                p.set(x, -1, z, planks);
            }
        }
    }
    if p.p.has_rails {
        let rail = p.st(blk!("rail", "shape" => "north_south"));
        for z in 0..=sections {
            if p.get(1, -1, z).is_some_and(|s| s != blocks::AIR && blocks::is_solid(s)) {
                p.maybe_block(0.8, 1, 0, z, rail);
            }
        }
    }
}

fn paint_crossing(p: &mut Painter) {
    let b = p.p.bbox;
    let air = blocks::AIR;
    let planks = p.planks;
    let (x0, y0, z0, x1, y1, z1) = (b.min[0], b.min[1], b.min[2], b.max[0], b.max[1], b.max[2]);
    if p.p.two_floored {
        fill_world(p.c, [x0 + 1, y0, z0], [x1 - 1, y0 + 2, z1], air);
        fill_world(p.c, [x0, y0, z0 + 1], [x1, y0 + 2, z1 - 1], air);
        fill_world(p.c, [x0 + 1, y1 - 2, z0], [x1 - 1, y1, z1], air);
        fill_world(p.c, [x0, y1 - 2, z0 + 1], [x1, y1, z1 - 1], air);
        fill_world(p.c, [x0 + 1, y0 + 3, z0 + 1], [x1 - 1, y0 + 3, z1 - 1], planks);
    } else {
        fill_world(p.c, [x0 + 1, y0, z0], [x1 - 1, y1, z1], air);
        fill_world(p.c, [x0, y0, z0 + 1], [x1, y1, z1 - 1], air);
    }
    for (px, pz) in [(x0 + 1, z0 + 1), (x0 + 1, z1 - 1), (x1 - 1, z0 + 1), (x1 - 1, z1 - 1)] {
        if p.c.get(px, y1 + 1, pz).is_some_and(|s| s != blocks::AIR) {
            fill_world(p.c, [px, y0, pz], [px, y1, pz], planks);
        }
    }
    for x in x0..=x1 {
        for z in z0..=z1 {
            if p.c.get(x, y0 - 1, z) == Some(blocks::AIR) {
                p.c.set(x, y0 - 1, z, planks);
            }
        }
    }
}

fn paint_stairs(p: &mut Painter) {
    let air = blocks::AIR;
    p.box_(0, 5, 0, 2, 7, 1, air, air);
    p.box_(0, 0, 7, 2, 2, 8, air, air);
    for i in 0..5 {
        p.box_(0, 5 - i - i32::from(i < 4), 2 + i, 2, 7 - i, 2 + i, air, air);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk(seed: i64, cx: i32, cz: i32) -> Mineshaft {
        Mineshaft::generate(seed, cx, cz, false, 63, -64, &|_, _| 70)
    }

    #[test]
    fn corridors_generate_deterministically() {
        let a = (0..40).map(|i| mk(777, i, -9)).max_by_key(|m| m.pieces.len()).unwrap();
        let b = mk(777, 0, -9);
        let _ = b;
        assert!(a.pieces.len() > 3, "pieces {}", a.pieces.len());
        assert!(a.pieces.iter().any(|p| p.kind == Kind::Corridor));
        assert!(a.bbox.max[1] < 63 - 5);
        let again = mk(777, 4, -9);
        let same = mk(777, 4, -9);
        assert_eq!(again.pieces.len(), same.pieces.len());
        for (x, y) in again.pieces.iter().zip(&same.pieces) {
            assert_eq!(x.bbox, y.bbox);
        }
    }

    #[test]
    fn chunk_application_carves_air_deterministically() {
        let m = (0..40).map(|i| mk(31337, i, 3)).max_by_key(|m| m.pieces.len()).unwrap();
        let height = 384;
        let mut carved = 0;
        for cz in (m.bbox.min[2].div_euclid(16))..=(m.bbox.max[2].div_euclid(16)) {
            for cx in (m.bbox.min[0].div_euclid(16))..=(m.bbox.max[0].div_euclid(16)) {
                let mut data = vec![blocks::STONE as u16; 16 * 16 * height];
                m.apply(&mut data, cx, cz, -64, height as i32);
                carved += data.iter().filter(|&&s| u32::from(s) == blocks::AIR).count();
                let mut again = vec![blocks::STONE as u16; 16 * 16 * height];
                m.apply(&mut again, cx, cz, -64, height as i32);
                assert_eq!(data, again);
            }
        }
        assert!(carved > 500, "carved {carved}");
    }
}
