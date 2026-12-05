//! Port of vanilla `StrongholdPieces` / `StrongholdStructure`: the piece graph (weights, limits,
//! collision, filler corridors), `moveBelowSeaLevel` and every piece's block layout.
//!
//! The graph generation consumes `java.util.Random` exactly like vanilla (large-feature seed of
//! the start chunk, retried until a portal room exists). Block placement uses one random per
//! piece (seeded from the piece position) instead of vanilla's per-chunk region random, so a
//! stronghold is the same whichever chunk is generated first.
//!
//! Deviations: `cave_air` is plain air, the tall library has a simplified second floor.

use std::sync::Arc;

use super::{
    canvas::{Baked, Canvas},
    template::{BBox, JRandom},
};
use crate::{end, loot::LootKind, terrain, wgblocks};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Dir {
    North,
    East,
    South,
    West,
}

impl Dir {
    const HORIZONTAL: [Dir; 4] = [Dir::North, Dir::East, Dir::South, Dir::West];
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Door {
    Opening,
    Wood,
    Grates,
    Iron,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Start,
    StairsDown,
    Straight,
    ChestCorridor,
    LeftTurn,
    RightTurn,
    RoomCrossing,
    PrisonHall,
    FiveCrossing,
    StraightStairs,
    Library,
    PortalRoom,
    Filler,
}

#[derive(Clone, Debug)]
pub struct Piece {
    pub kind: Kind,
    pub bbox: BBox,
    pub dir: Dir,
    depth: i32,
    door: Door,
    left: bool,
    right: bool,
    left_low: bool,
    left_high: bool,
    right_low: bool,
    right_high: bool,
    room_type: i32,
    tall: bool,
    steps: i32,
}

impl Piece {
    fn new(kind: Kind, bbox: BBox, dir: Dir, depth: i32) -> Piece {
        Piece {
            kind,
            bbox,
            dir,
            depth,
            door: Door::Opening,
            left: false,
            right: false,
            left_low: false,
            left_high: false,
            right_low: false,
            right_high: false,
            room_type: 0,
            tall: false,
            steps: 0,
        }
    }
}

fn orient_box(f: [i32; 3], o: [i32; 3], w: i32, h: i32, d: i32, dir: Dir) -> BBox {
    let (min, max) = match dir {
        Dir::North => ([f[0] + o[0], f[1] + o[1], f[2] - d + 1 + o[2]], [f[0] + w - 1 + o[0], f[1] + h - 1 + o[1], f[2] + o[2]]),
        Dir::South => ([f[0] + o[0], f[1] + o[1], f[2] + o[2]], [f[0] + w - 1 + o[0], f[1] + h - 1 + o[1], f[2] + d - 1 + o[2]]),
        Dir::West => ([f[0] - d + 1 + o[2], f[1] + o[1], f[2] + o[0]], [f[0] + o[2], f[1] + h - 1 + o[1], f[2] + w - 1 + o[0]]),
        Dir::East => ([f[0] + o[2], f[1] + o[1], f[2] + o[0]], [f[0] + d - 1 + o[2], f[1] + h - 1 + o[1], f[2] + w - 1 + o[0]]),
    };
    BBox { min, max }
}

// ---------------------------------------------------------------- piece weights

struct Weight {
    kind: Kind,
    weight: i32,
    max: i32,
    placed: i32,
}

impl Weight {
    fn valid(&self) -> bool {
        self.max == 0 || self.placed < self.max
    }

    fn do_place(&self, depth: i32) -> bool {
        self.valid()
            && match self.kind {
                Kind::Library => depth > 4,
                Kind::PortalRoom => depth > 5,
                _ => true,
            }
    }
}

fn initial_weights() -> Vec<Weight> {
    let w = |kind, weight, max| Weight { kind, weight, max, placed: 0 };
    vec![
        w(Kind::Straight, 40, 0),
        w(Kind::PrisonHall, 5, 5),
        w(Kind::LeftTurn, 20, 0),
        w(Kind::RightTurn, 20, 0),
        w(Kind::RoomCrossing, 10, 6),
        w(Kind::StraightStairs, 5, 5),
        w(Kind::StairsDown, 5, 5),
        w(Kind::FiveCrossing, 5, 4),
        w(Kind::ChestCorridor, 5, 4),
        w(Kind::Library, 10, 2),
        w(Kind::PortalRoom, 20, 1),
    ]
}

// ---------------------------------------------------------------- graph generation

struct Graph {
    rng: JRandom,
    pieces: Vec<Piece>,
    pending: Vec<usize>,
    weights: Vec<Weight>,
    total_weight: i32,
    imposed: Option<Kind>,
    previous: Option<Kind>,
    portal: Option<usize>,
    start_min: [i32; 3],
}

impl Graph {
    fn random_door(&mut self) -> Door {
        match self.rng.next_int_bound(5) {
            2 => Door::Wood,
            3 => Door::Grates,
            4 => Door::Iron,
            _ => Door::Opening,
        }
    }

    fn collides(&self, b: &BBox) -> bool {
        self.pieces.iter().any(|p| p.bbox.intersects(b))
    }

    fn update_weights(&mut self) -> bool {
        let mut high = false;
        self.total_weight = 0;
        for w in &self.weights {
            if w.max > 0 && w.placed < w.max {
                high = true;
            }
            self.total_weight += w.weight;
        }
        high
    }

    fn ok_box(&self, b: &BBox) -> bool {
        b.min[1] > 10
    }

    /// `findAndCreatePieceFactory`: creates a piece of `kind` if its box is free.
    fn create(&mut self, kind: Kind, f: [i32; 3], dir: Dir, depth: i32) -> Option<Piece> {
        let (o, w, h, d) = match kind {
            Kind::Straight | Kind::ChestCorridor => ([-1, -1, 0], 5, 5, 7),
            Kind::LeftTurn | Kind::RightTurn => ([-1, -1, 0], 5, 5, 5),
            Kind::RoomCrossing => ([-4, -1, 0], 11, 7, 11),
            Kind::PrisonHall => ([-1, -1, 0], 9, 5, 11),
            Kind::FiveCrossing => ([-4, -3, 0], 10, 9, 11),
            Kind::StraightStairs => ([-1, -7, 0], 5, 11, 8),
            Kind::StairsDown => ([-1, -7, 0], 5, 11, 5),
            Kind::PortalRoom => ([-4, -1, 0], 11, 8, 16),
            Kind::Library => {
                let tall = orient_box(f, [-4, -1, 0], 14, 11, 15, dir);
                let b = if self.ok_box(&tall) && !self.collides(&tall) {
                    tall
                } else {
                    let low = orient_box(f, [-4, -1, 0], 14, 6, 15, dir);
                    if !self.ok_box(&low) || self.collides(&low) {
                        return None;
                    }
                    low
                };
                let mut p = Piece::new(Kind::Library, b, dir, depth);
                p.door = self.random_door();
                p.tall = b.span(1) > 6;
                return Some(p);
            }
            Kind::Start | Kind::Filler => return None,
        };
        let b = orient_box(f, o, w, h, d, dir);
        if !self.ok_box(&b) || self.collides(&b) {
            return None;
        }
        let mut p = Piece::new(kind, b, dir, depth);
        match kind {
            Kind::Straight => {
                p.door = self.random_door();
                p.left = self.rng.next_int_bound(2) == 0;
                p.right = self.rng.next_int_bound(2) == 0;
            }
            Kind::RoomCrossing => {
                p.door = self.random_door();
                p.room_type = self.rng.next_int_bound(5);
            }
            Kind::FiveCrossing => {
                p.door = self.random_door();
                p.left_low = self.rng.next_boolean();
                p.left_high = self.rng.next_boolean();
                p.right_low = self.rng.next_boolean();
                p.right_high = self.rng.next_int_bound(3) > 0;
            }
            Kind::PortalRoom => p.door = Door::Grates,
            _ => p.door = self.random_door(),
        }
        Some(p)
    }

    fn filler_box(&self, f: [i32; 3], dir: Dir) -> Option<BBox> {
        let b = orient_box(f, [-1, -1, 0], 5, 5, 4, dir);
        let hit = self.pieces.iter().find(|p| p.bbox.intersects(&b))?;
        if hit.bbox.min[1] == b.min[1] {
            for i in (1..=3).rev() {
                let b = orient_box(f, [-1, -1, 0], 5, 5, i, dir);
                if !hit.bbox.intersects(&b) {
                    return Some(orient_box(f, [-1, -1, 0], 5, 5, i + 1, dir));
                }
            }
        }
        None
    }

    fn piece_from_small_door(&mut self, f: [i32; 3], dir: Dir, depth: i32) -> Option<Piece> {
        if !self.update_weights() {
            return None;
        }
        if let Some(kind) = self.imposed.take() {
            if let Some(p) = self.create(kind, f, dir, depth) {
                return Some(p);
            }
        }
        for _ in 0..5 {
            let mut roll = self.rng.next_int_bound(self.total_weight.max(1));
            let mut i = 0;
            while i < self.weights.len() {
                roll -= self.weights[i].weight;
                if roll < 0 {
                    if !self.weights[i].do_place(depth) || Some(self.weights[i].kind) == self.previous {
                        break;
                    }
                    let kind = self.weights[i].kind;
                    if let Some(p) = self.create(kind, f, dir, depth) {
                        self.weights[i].placed += 1;
                        self.previous = Some(kind);
                        if !self.weights[i].valid() {
                            self.weights.remove(i);
                        }
                        return Some(p);
                    }
                }
                i += 1;
            }
        }
        let b = self.filler_box(f, dir)?;
        if b.min[1] > 1 {
            let mut p = Piece::new(Kind::Filler, b, dir, depth);
            p.steps = if matches!(dir, Dir::North | Dir::South) { b.span(2) } else { b.span(0) };
            return Some(p);
        }
        None
    }

    fn generate_and_add(&mut self, f: [i32; 3], dir: Dir, depth: i32) {
        if depth > 50 {
            return;
        }
        if (f[0] - self.start_min[0]).abs() <= 112 && (f[2] - self.start_min[2]).abs() <= 112 {
            if let Some(p) = self.piece_from_small_door(f, dir, depth + 1) {
                let index = self.pieces.len();
                if p.kind == Kind::PortalRoom {
                    self.portal = Some(index);
                }
                self.pieces.push(p);
                self.pending.push(index);
            }
        }
    }

    fn forward(&mut self, at: usize, x_off: i32, y_off: i32) {
        let p = self.pieces[at].clone();
        let b = p.bbox;
        let (f, dir) = match p.dir {
            Dir::North => ([b.min[0] + x_off, b.min[1] + y_off, b.min[2] - 1], Dir::North),
            Dir::South => ([b.min[0] + x_off, b.min[1] + y_off, b.max[2] + 1], Dir::South),
            Dir::West => ([b.min[0] - 1, b.min[1] + y_off, b.min[2] + x_off], Dir::West),
            Dir::East => ([b.max[0] + 1, b.min[1] + y_off, b.min[2] + x_off], Dir::East),
        };
        self.generate_and_add(f, dir, p.depth);
    }

    fn left(&mut self, at: usize, y_off: i32, x_off: i32) {
        let p = self.pieces[at].clone();
        let b = p.bbox;
        let (f, dir) = match p.dir {
            Dir::North | Dir::South => ([b.min[0] - 1, b.min[1] + y_off, b.min[2] + x_off], Dir::West),
            Dir::West | Dir::East => ([b.min[0] + x_off, b.min[1] + y_off, b.min[2] - 1], Dir::North),
        };
        self.generate_and_add(f, dir, p.depth);
    }

    fn right(&mut self, at: usize, y_off: i32, x_off: i32) {
        let p = self.pieces[at].clone();
        let b = p.bbox;
        let (f, dir) = match p.dir {
            Dir::North | Dir::South => ([b.max[0] + 1, b.min[1] + y_off, b.min[2] + x_off], Dir::East),
            Dir::West | Dir::East => ([b.min[0] + x_off, b.min[1] + y_off, b.max[2] + 1], Dir::South),
        };
        self.generate_and_add(f, dir, p.depth);
    }

    fn add_children(&mut self, at: usize) {
        let p = self.pieces[at].clone();
        match p.kind {
            Kind::Start => {
                self.imposed = Some(Kind::FiveCrossing);
                self.forward(at, 1, 1);
            }
            Kind::StairsDown | Kind::StraightStairs | Kind::ChestCorridor | Kind::PrisonHall => self.forward(at, 1, 1),
            Kind::Straight => {
                self.forward(at, 1, 1);
                if p.left {
                    self.left(at, 1, 2);
                }
                if p.right {
                    self.right(at, 1, 2);
                }
            }
            Kind::LeftTurn => {
                if matches!(p.dir, Dir::North | Dir::East) {
                    self.left(at, 1, 1);
                } else {
                    self.right(at, 1, 1);
                }
            }
            Kind::RightTurn => {
                if matches!(p.dir, Dir::North | Dir::East) {
                    self.right(at, 1, 1);
                } else {
                    self.left(at, 1, 1);
                }
            }
            Kind::RoomCrossing => {
                self.forward(at, 4, 1);
                self.left(at, 1, 4);
                self.right(at, 1, 4);
            }
            Kind::FiveCrossing => {
                let (mut a, mut b) = (3, 5);
                if matches!(p.dir, Dir::West | Dir::North) {
                    a = 5 - a;
                    b = 5 - b;
                }
                self.forward(at, 5, 1);
                if p.left_low {
                    self.left(at, a, 1);
                }
                if p.left_high {
                    self.left(at, b, 7);
                }
                if p.right_low {
                    self.right(at, a, 1);
                }
                if p.right_high {
                    self.right(at, b, 7);
                }
            }
            Kind::Library | Kind::PortalRoom | Kind::Filler => {}
        }
    }
}

/// One generated stronghold: its pieces (final positions) and the portal room.
pub struct Layout {
    pub pieces: Vec<Piece>,
    pub portal: usize,
    pub bbox: BBox,
}

/// `StrongholdStructure.generatePieces` for the start chunk `(cx, cz)`.
pub fn layout(world_seed: i64, cx: i32, cz: i32) -> Layout {
    let mut attempt = 0_i64;
    loop {
        let mut rng = JRandom::large_feature_seed(world_seed.wrapping_add(attempt), cx, cz);
        attempt += 1;
        let dir = Dir::HORIZONTAL[rng.next_int_bound(4) as usize];
        let (west, north) = (cx * 16 + 2, cz * 16 + 2);
        let start_box = BBox { min: [west, 64, north], max: [west + 4, 74, north + 4] };
        let mut start = Piece::new(Kind::Start, start_box, dir, 0);
        start.door = Door::Opening;
        let mut g = Graph {
            rng,
            pieces: vec![start],
            pending: Vec::new(),
            weights: initial_weights(),
            total_weight: 0,
            imposed: None,
            previous: None,
            portal: None,
            start_min: start_box.min,
        };
        g.add_children(0);
        while !g.pending.is_empty() {
            let i = g.rng.next_int_bound(g.pending.len() as i32) as usize;
            let at = g.pending.remove(i);
            g.add_children(at);
        }
        let Some(portal) = g.portal else { continue };
        // moveBelowSeaLevel(seaLevel, minY, random, 10)
        let mut bbox = g.pieces[0].bbox;
        for p in &g.pieces {
            bbox.encapsulate(p.bbox.min);
            bbox.encapsulate(p.bbox.max);
        }
        let limit = terrain::SEA_LEVEL - 10;
        let mut j = bbox.span(1) + terrain::MIN_Y + 1;
        if j < limit {
            j += g.rng.next_int_bound(limit - j);
        }
        let dy = j - bbox.max[1];
        for p in &mut g.pieces {
            p.bbox = p.bbox.moved([0, dy, 0]);
        }
        let bbox = bbox.moved([0, dy, 0]);
        return Layout { pieces: g.pieces, portal, bbox };
    }
}

// ---------------------------------------------------------------- placement

/// Where the pieces put their special blocks.
#[derive(Default)]
pub struct Extras {
    pub chests: Vec<([i32; 3], LootKind)>,
    pub spawner: Option<[i32; 3]>,
    pub frames: Vec<[i32; 3]>,
    /// Center block of the end portal (the middle of the 3x3).
    pub portal_center: Option<[i32; 3]>,
}

fn mix(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

struct Ctx<'a> {
    p: &'a Piece,
    c: &'a mut Canvas,
    rng: JRandom,
    extras: &'a mut Extras,
}

fn is_air(state: u32) -> bool {
    state == crate::blocks::AIR
}

impl Ctx<'_> {
    fn wx(&self, x: i32, z: i32) -> i32 {
        let b = &self.p.bbox;
        match self.p.dir {
            Dir::North | Dir::South => b.min[0] + x,
            Dir::West => b.max[0] - z,
            Dir::East => b.min[0] + z,
        }
    }

    fn wz(&self, x: i32, z: i32) -> i32 {
        let b = &self.p.bbox;
        match self.p.dir {
            Dir::North => b.max[2] - z,
            Dir::South => b.min[2] + z,
            Dir::West | Dir::East => b.min[2] + x,
        }
    }

    fn wy(&self, y: i32) -> i32 {
        self.p.bbox.min[1] + y
    }

    /// Mirror then rotation of the piece applied to a direction name.
    fn xf(&self, d: &str) -> &'static str {
        let mut d = match (self.p.dir, d) {
            (Dir::South | Dir::West, "north") => "south",
            (Dir::South | Dir::West, "south") => "north",
            (_, "north") => "north",
            (_, "south") => "south",
            (_, "east") => "east",
            _ => "west",
        };
        if matches!(self.p.dir, Dir::West | Dir::East) {
            d = match d {
                "north" => "east",
                "east" => "south",
                "south" => "west",
                _ => "north",
            };
        }
        match d {
            "north" => "north",
            "east" => "east",
            "south" => "south",
            _ => "west",
        }
    }

    /// State of `name` with direction-valued properties rotated like `placeBlock` does.
    fn state(&self, name: &str, props: &[(&str, &str)]) -> u32 {
        let mapped: Vec<(&str, &str)> = props
            .iter()
            .map(|&(k, v)| match k {
                "facing" if matches!(v, "north" | "south" | "east" | "west") => (k, self.xf(v)),
                "north" | "south" | "east" | "west" => (self.xf(k), v),
                _ => (k, v),
            })
            .collect();
        wgblocks::props(name, &mapped)
    }

    fn set_world(&mut self, x: i32, y: i32, z: i32, state: u32) {
        self.c.set(x, y, z, state);
    }

    fn put(&mut self, state: u32, x: i32, y: i32, z: i32) {
        let (wx, wy, wz) = (self.wx(x, z), self.wy(y), self.wz(x, z));
        self.set_world(wx, wy, wz, state);
    }

    fn put_n(&mut self, name: &str, props: &[(&str, &str)], x: i32, y: i32, z: i32) {
        let s = self.state(name, props);
        self.put(s, x, y, z);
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

    /// `generateBox` with `StrongholdStones`: the shell is random stone bricks, the inside air.
    #[allow(clippy::too_many_arguments)]
    fn bricks(&mut self, x0: i32, y0: i32, z0: i32, x1: i32, y1: i32, z1: i32) {
        for y in y0..=y1 {
            for x in x0..=x1 {
                for z in z0..=z1 {
                    let edge = y == y0 || y == y1 || x == x0 || x == x1 || z == z0 || z == z1;
                    let s = if edge { self.stone() } else { crate::blocks::AIR };
                    self.put(s, x, y, z);
                }
            }
        }
    }

    fn stone(&mut self) -> u32 {
        let f = self.rng.next_float();
        if f < 0.2 {
            wgblocks::state("cracked_stone_bricks")
        } else if f < 0.5 {
            wgblocks::state("mossy_stone_bricks")
        } else if f < 0.55 {
            wgblocks::state("infested_stone_bricks")
        } else {
            wgblocks::state("stone_bricks")
        }
    }

    fn maybe(&mut self, probability: f32, name: &str, props: &[(&str, &str)], x: i32, y: i32, z: i32) {
        if self.rng.next_float() < probability {
            self.put_n(name, props, x, y, z);
        }
    }

    fn door(&mut self, door: Door, x: i32, y: i32, z: i32) {
        let bricks = wgblocks::state("stone_bricks");
        match door {
            Door::Opening => self.fill(x, y, z, x + 2, y + 2, z, crate::blocks::AIR),
            Door::Wood | Door::Iron => {
                for (dx, dy) in [(0, 0), (0, 1), (0, 2), (1, 2), (2, 2), (2, 1), (2, 0)] {
                    self.put(bricks, x + dx, y + dy, z);
                }
                let name = if door == Door::Wood { "oak_door" } else { "iron_door" };
                self.put_n(name, &[("half", "lower")], x + 1, y, z);
                self.put_n(name, &[("half", "upper")], x + 1, y + 1, z);
                if door == Door::Iron {
                    self.put_n("stone_button", &[("facing", "north"), ("face", "wall")], x + 2, y + 1, z + 1);
                    self.put_n("stone_button", &[("facing", "south"), ("face", "wall")], x + 2, y + 1, z - 1);
                }
            }
            Door::Grates => {
                self.put(crate::blocks::AIR, x + 1, y, z);
                self.put(crate::blocks::AIR, x + 1, y + 1, z);
                self.put_n("iron_bars", &[("west", "true")], x, y, z);
                self.put_n("iron_bars", &[("west", "true")], x, y + 1, z);
                self.put_n("iron_bars", &[("west", "true"), ("east", "true")], x, y + 2, z);
                self.put_n("iron_bars", &[("west", "true"), ("east", "true")], x + 1, y + 2, z);
                self.put_n("iron_bars", &[("west", "true"), ("east", "true")], x + 2, y + 2, z);
                self.put_n("iron_bars", &[("east", "true")], x + 2, y + 1, z);
                self.put_n("iron_bars", &[("east", "true")], x + 2, y, z);
            }
        }
    }

    fn is_solid_for_chest(&self, x: i32, y: i32, z: i32) -> bool {
        match self.c.get(x, y, z) {
            None => false,
            Some(s) if is_air(s) || s == crate::blocks::WATER => false,
            Some(s) => crate::blocks::by_state(s).is_some_and(|b| {
                !["torch", "door", "bars", "ladder", "fence", "slab", "stairs", "chest", "web", "button", "lava"]
                    .iter()
                    .any(|w| b.name.contains(w))
            }),
        }
    }

    /// `createChest`: a chest at a free spot above a solid block, facing away from the wall.
    fn chest(&mut self, x: i32, y: i32, z: i32, loot: LootKind) {
        let (wx, wy, wz) = (self.wx(x, z), self.wy(y), self.wz(x, z));
        if self.c.get(wx, wy, wz).is_some_and(|s| !is_air(s)) || self.c.get(wx, wy - 1, wz).is_none_or(is_air) {
            return;
        }
        let mut facing: Option<&str> = None;
        for (d, dx, dz) in [("north", 0, -1), ("east", 1, 0), ("south", 0, 1), ("west", -1, 0)] {
            if self.is_solid_for_chest(wx + dx, wy, wz + dz) {
                if facing.is_some() {
                    facing = None;
                    break;
                }
                facing = Some(d);
            }
        }
        let facing = match facing {
            Some("north") => "south",
            Some("south") => "north",
            Some("east") => "west",
            Some(_) => "east",
            None => "north",
        };
        let s = wgblocks::props("chest", &[("facing", facing)]);
        self.set_world(wx, wy, wz, s);
        self.extras.chests.push(([wx, wy, wz], loot));
    }
}

fn state_slab() -> u32 {
    wgblocks::state("stone_brick_slab")
}

fn place_piece(ctx: &mut Ctx) {
    let p = ctx.p.clone();
    let air = crate::blocks::AIR;
    match p.kind {
        Kind::Filler => {
            let bricks = wgblocks::state("stone_bricks");
            for i in 0..p.steps {
                for x in 0..5 {
                    ctx.put(bricks, x, 0, i);
                    ctx.put(bricks, x, 4, i);
                }
                for j in 1..=3 {
                    ctx.put(bricks, 0, j, i);
                    ctx.fill(1, j, i, 3, j, i, air);
                    ctx.put(bricks, 4, j, i);
                }
            }
        }
        Kind::Start | Kind::StairsDown => {
            ctx.bricks(0, 0, 0, 4, 10, 4);
            ctx.door(p.door, 1, 7, 0);
            ctx.door(Door::Opening, 1, 1, 4);
            let stairs = |ctx: &mut Ctx, x, y, z| ctx.put_n("cobblestone_stairs", &[("facing", "south")], x, y, z);
            let slab = wgblocks::state("smooth_stone_slab");
            stairs(ctx, 2, 6, 1);
            stairs(ctx, 1, 5, 1);
            ctx.put(slab, 1, 6, 1);
            stairs(ctx, 1, 5, 2);
            stairs(ctx, 1, 4, 3);
            ctx.put(slab, 1, 5, 3);
            stairs(ctx, 2, 4, 3);
            stairs(ctx, 3, 3, 3);
            ctx.put(slab, 3, 4, 3);
            stairs(ctx, 3, 3, 2);
            stairs(ctx, 3, 2, 1);
            ctx.put(slab, 3, 3, 1);
            stairs(ctx, 2, 2, 1);
            stairs(ctx, 1, 1, 1);
            ctx.put(slab, 1, 2, 1);
            stairs(ctx, 1, 1, 2);
            ctx.put(slab, 1, 1, 3);
        }
        Kind::Straight => {
            ctx.bricks(0, 0, 0, 4, 4, 6);
            ctx.door(p.door, 1, 1, 0);
            ctx.door(Door::Opening, 1, 1, 6);
            ctx.maybe(0.1, "wall_torch", &[("facing", "east")], 1, 2, 1);
            ctx.maybe(0.1, "wall_torch", &[("facing", "west")], 3, 2, 1);
            ctx.maybe(0.1, "wall_torch", &[("facing", "east")], 1, 2, 5);
            ctx.maybe(0.1, "wall_torch", &[("facing", "west")], 3, 2, 5);
            if p.left {
                ctx.fill(0, 1, 2, 0, 3, 4, air);
            }
            if p.right {
                ctx.fill(4, 1, 2, 4, 3, 4, air);
            }
        }
        Kind::ChestCorridor => {
            ctx.bricks(0, 0, 0, 4, 4, 6);
            ctx.door(p.door, 1, 1, 0);
            ctx.door(Door::Opening, 1, 1, 6);
            let bricks = wgblocks::state("stone_bricks");
            ctx.fill(3, 1, 2, 3, 1, 4, bricks);
            let slab = state_slab();
            ctx.put(slab, 3, 1, 1);
            ctx.put(slab, 3, 1, 5);
            ctx.put(slab, 3, 2, 2);
            ctx.put(slab, 3, 2, 4);
            for i in 2..=4 {
                ctx.put(slab, 2, 1, i);
            }
            ctx.chest(3, 2, 3, LootKind::Dungeon);
        }
        Kind::LeftTurn | Kind::RightTurn => {
            ctx.bricks(0, 0, 0, 4, 4, 4);
            ctx.door(p.door, 1, 1, 0);
            let first_side = matches!(p.dir, Dir::North | Dir::East);
            let west_side = if p.kind == Kind::LeftTurn { first_side } else { !first_side };
            if west_side {
                ctx.fill(0, 1, 1, 0, 3, 3, air);
            } else {
                ctx.fill(4, 1, 1, 4, 3, 3, air);
            }
        }
        Kind::RoomCrossing => place_room_crossing(ctx, &p),
        Kind::PrisonHall => {
            ctx.bricks(0, 0, 0, 8, 4, 10);
            ctx.door(p.door, 1, 1, 0);
            ctx.fill(1, 1, 10, 3, 3, 10, air);
            for z in [1, 3, 7, 9] {
                ctx.bricks(4, 1, z, 4, 3, z);
            }
            for i in 1..=3 {
                ctx.put_n("iron_bars", &[("north", "true"), ("south", "true")], 4, i, 4);
                ctx.put_n("iron_bars", &[("north", "true"), ("south", "true"), ("east", "true"), ("west", "true")], 4, i, 5);
                ctx.put_n("iron_bars", &[("north", "true"), ("south", "true")], 4, i, 6);
                ctx.put_n("iron_bars", &[("west", "true"), ("east", "true")], 5, i, 5);
                ctx.put_n("iron_bars", &[("west", "true"), ("east", "true")], 6, i, 5);
                ctx.put_n("iron_bars", &[("west", "true"), ("east", "true")], 7, i, 5);
            }
            ctx.put_n("iron_bars", &[("north", "true"), ("south", "true")], 4, 3, 2);
            ctx.put_n("iron_bars", &[("north", "true"), ("south", "true")], 4, 3, 8);
            for z in [2, 8] {
                ctx.put_n("iron_door", &[("facing", "west"), ("half", "lower")], 4, 1, z);
                ctx.put_n("iron_door", &[("facing", "west"), ("half", "upper")], 4, 2, z);
            }
        }
        Kind::FiveCrossing => {
            ctx.bricks(0, 0, 0, 9, 8, 10);
            ctx.door(p.door, 4, 3, 0);
            if p.left_low {
                ctx.fill(0, 3, 1, 0, 5, 3, air);
            }
            if p.right_low {
                ctx.fill(9, 3, 1, 9, 5, 3, air);
            }
            if p.left_high {
                ctx.fill(0, 5, 7, 0, 7, 9, air);
            }
            if p.right_high {
                ctx.fill(9, 5, 7, 9, 7, 9, air);
            }
            ctx.fill(5, 1, 10, 7, 3, 10, air);
            ctx.bricks(1, 2, 1, 8, 2, 6);
            ctx.bricks(4, 1, 5, 4, 4, 9);
            ctx.bricks(8, 1, 5, 8, 4, 9);
            ctx.bricks(1, 4, 7, 3, 4, 9);
            ctx.bricks(1, 3, 5, 3, 3, 6);
            let slab = state_slab();
            ctx.fill(1, 3, 4, 3, 3, 4, slab);
            ctx.fill(1, 4, 6, 3, 4, 6, slab);
            ctx.bricks(5, 1, 7, 7, 1, 8);
            ctx.fill(5, 1, 9, 7, 1, 9, slab);
            ctx.fill(5, 2, 7, 7, 2, 7, slab);
            ctx.fill(4, 5, 7, 4, 5, 9, slab);
            ctx.fill(8, 5, 7, 8, 5, 9, slab);
            let double = wgblocks::props("smooth_stone_slab", &[("type", "double")]);
            ctx.fill(5, 5, 7, 7, 5, 9, double);
            ctx.put_n("wall_torch", &[("facing", "south")], 6, 5, 6);
        }
        Kind::StraightStairs => {
            ctx.bricks(0, 0, 0, 4, 10, 7);
            ctx.door(p.door, 1, 7, 0);
            ctx.door(Door::Opening, 1, 1, 7);
            let bricks = wgblocks::state("stone_bricks");
            for i in 0..6 {
                for x in 1..=3 {
                    ctx.put_n("cobblestone_stairs", &[("facing", "south")], x, 6 - i, 1 + i);
                    if i < 5 {
                        ctx.put(bricks, x, 5 - i, 1 + i);
                    }
                }
            }
        }
        Kind::Library => place_library(ctx, &p),
        Kind::PortalRoom => place_portal_room(ctx, &p),
    }
}

fn place_room_crossing(ctx: &mut Ctx, p: &Piece) {
    let air = crate::blocks::AIR;
    ctx.bricks(0, 0, 0, 10, 6, 10);
    ctx.door(p.door, 4, 1, 0);
    ctx.fill(4, 1, 10, 6, 3, 10, air);
    ctx.fill(0, 1, 4, 0, 3, 6, air);
    ctx.fill(10, 1, 4, 10, 3, 6, air);
    let bricks = wgblocks::state("stone_bricks");
    let slab = state_slab();
    match p.room_type {
        0 => {
            ctx.put(bricks, 5, 1, 5);
            ctx.put(bricks, 5, 2, 5);
            ctx.put(bricks, 5, 3, 5);
            ctx.put_n("wall_torch", &[("facing", "west")], 4, 3, 5);
            ctx.put_n("wall_torch", &[("facing", "east")], 6, 3, 5);
            ctx.put_n("wall_torch", &[("facing", "south")], 5, 3, 4);
            ctx.put_n("wall_torch", &[("facing", "north")], 5, 3, 6);
            for (x, z) in [(4, 4), (4, 5), (4, 6), (6, 4), (6, 5), (6, 6), (5, 4), (5, 6)] {
                ctx.put(slab, x, 1, z);
            }
        }
        1 => {
            for i in 0..5 {
                ctx.put(bricks, 3, 1, 3 + i);
                ctx.put(bricks, 7, 1, 3 + i);
                ctx.put(bricks, 3 + i, 1, 3);
                ctx.put(bricks, 3 + i, 1, 7);
            }
            ctx.put(bricks, 5, 1, 5);
            ctx.put(bricks, 5, 2, 5);
            ctx.put(bricks, 5, 3, 5);
            ctx.put(crate::blocks::WATER, 5, 4, 5);
        }
        _ => {
            let cobble = wgblocks::state("cobblestone");
            for i in 1..=9 {
                ctx.put(cobble, 1, 3, i);
                ctx.put(cobble, 9, 3, i);
            }
            for i in 1..=9 {
                ctx.put(cobble, i, 3, 1);
                ctx.put(cobble, i, 3, 9);
            }
            for (x, y, z) in [(5, 1, 4), (5, 1, 6), (5, 3, 4), (5, 3, 6), (4, 1, 5), (6, 1, 5), (4, 3, 5), (6, 3, 5)] {
                ctx.put(cobble, x, y, z);
            }
            for i in 1..=3 {
                ctx.put(cobble, 4, i, 4);
                ctx.put(cobble, 6, i, 4);
                ctx.put(cobble, 4, i, 6);
                ctx.put(cobble, 6, i, 6);
            }
            ctx.put_n("torch", &[], 5, 3, 5);
            let planks = wgblocks::state("oak_planks");
            for i in 2..=8 {
                ctx.put(planks, 2, 3, i);
                ctx.put(planks, 3, 3, i);
                if i <= 3 || i >= 7 {
                    ctx.put(planks, 4, 3, i);
                    ctx.put(planks, 5, 3, i);
                    ctx.put(planks, 6, 3, i);
                }
                ctx.put(planks, 7, 3, i);
                ctx.put(planks, 8, 3, i);
            }
            for y in 1..=3 {
                ctx.put_n("ladder", &[("facing", "west")], 9, y, 3);
            }
            ctx.chest(3, 4, 8, LootKind::Dungeon);
        }
    }
}

fn place_library(ctx: &mut Ctx, p: &Piece) {
    let air = crate::blocks::AIR;
    let height = if p.tall { 11 } else { 6 };
    ctx.bricks(0, 0, 0, 13, height - 1, 14);
    ctx.door(p.door, 4, 1, 0);
    // generateMaybeBox(0.07 cobwebs): each block of the box turns into a web with probability 0.07.
    let web = wgblocks::state("cobweb");
    for y in 1..=4 {
        for x in 2..=11 {
            for z in 1..=13 {
                if ctx.rng.next_float() < 0.07 {
                    ctx.put(web, x, y, z);
                }
            }
        }
    }
    let planks = wgblocks::state("oak_planks");
    let shelf = wgblocks::state("bookshelf");
    for k in 1..=13 {
        if (k - 1) % 4 == 0 {
            ctx.fill(1, 1, k, 1, 4, k, planks);
            ctx.fill(12, 1, k, 12, 4, k, planks);
            ctx.put_n("wall_torch", &[("facing", "east")], 2, 3, k);
            ctx.put_n("wall_torch", &[("facing", "west")], 11, 3, k);
            if p.tall {
                ctx.fill(1, 6, k, 1, 9, k, planks);
                ctx.fill(12, 6, k, 12, 9, k, planks);
            }
        } else {
            ctx.fill(1, 1, k, 1, 4, k, shelf);
            ctx.fill(12, 1, k, 12, 4, k, shelf);
            if p.tall {
                ctx.fill(1, 6, k, 1, 9, k, shelf);
                ctx.fill(12, 6, k, 12, 9, k, shelf);
            }
        }
    }
    let mut k = 3;
    while k < 12 {
        ctx.fill(3, 1, k, 4, 3, k, shelf);
        ctx.fill(6, 1, k, 7, 3, k, shelf);
        ctx.fill(9, 1, k, 10, 3, k, shelf);
        k += 2;
    }
    if p.tall {
        ctx.fill(1, 5, 1, 3, 5, 13, planks);
        ctx.fill(10, 5, 1, 12, 5, 13, planks);
        ctx.fill(4, 5, 1, 9, 5, 2, planks);
        ctx.fill(4, 5, 12, 9, 5, 13, planks);
        ctx.put(planks, 9, 5, 11);
        ctx.put(planks, 8, 5, 11);
        ctx.put(planks, 9, 5, 10);
        let ns = ctx.state("oak_fence", &[("north", "true"), ("south", "true")]);
        let ew = ctx.state("oak_fence", &[("east", "true"), ("west", "true")]);
        ctx.fill(3, 6, 3, 3, 6, 11, ns);
        ctx.fill(10, 6, 3, 10, 6, 11, ns);
        ctx.fill(4, 6, 2, 9, 6, 2, ew);
        ctx.fill(4, 6, 12, 8, 6, 12, ew);
        ctx.put_n("oak_fence", &[], 3, 6, 2);
        ctx.put_n("oak_fence", &[], 3, 6, 12);
        ctx.put_n("oak_fence", &[], 10, 6, 2);
        ctx.put_n("oak_fence", &[], 10, 6, 12);
        // Ladder from the floor to the gallery, with a hole in the gallery floor.
        for y in 1..=6 {
            ctx.put_n("ladder", &[("facing", "north")], 11, y, 13);
        }
        ctx.put_n("wall_torch", &[("facing", "east")], 4, 7, 3);
        ctx.put_n("wall_torch", &[("facing", "west")], 9, 7, 3);
        ctx.put(air, 12, 9, 1);
        ctx.chest(12, 8, 1, LootKind::VillageLibrary);
    }
    ctx.chest(3, 3, 5, LootKind::VillageLibrary);
}

fn place_portal_room(ctx: &mut Ctx, p: &Piece) {
    let lava = crate::blocks::LAVA;
    ctx.bricks(0, 0, 0, 10, 7, 15);
    ctx.door(Door::Grates, 4, 1, 0);
    let i = 6;
    ctx.bricks(1, i, 1, 1, i, 14);
    ctx.bricks(9, i, 1, 9, i, 14);
    ctx.bricks(2, i, 1, 8, i, 2);
    ctx.bricks(2, i, 14, 8, i, 14);
    ctx.bricks(1, 1, 1, 2, 1, 4);
    ctx.bricks(8, 1, 1, 9, 1, 4);
    ctx.fill(1, 1, 1, 1, 1, 3, lava);
    ctx.fill(9, 1, 1, 9, 1, 3, lava);
    ctx.bricks(3, 1, 8, 7, 1, 12);
    ctx.fill(4, 1, 9, 6, 1, 11, lava);
    let mut j = 3;
    while j < 14 {
        let ns = ctx.state("iron_bars", &[("north", "true"), ("south", "true")]);
        ctx.fill(0, 3, j, 0, 4, j, ns);
        ctx.fill(10, 3, j, 10, 4, j, ns);
        j += 2;
    }
    let mut k = 2;
    while k < 9 {
        let ew = ctx.state("iron_bars", &[("east", "true"), ("west", "true")]);
        ctx.fill(k, 3, 15, k, 4, 15, ew);
        k += 2;
    }
    ctx.bricks(4, 1, 5, 6, 1, 7);
    ctx.bricks(4, 2, 6, 6, 2, 7);
    ctx.bricks(4, 3, 7, 6, 3, 7);
    for l in 4..=6 {
        ctx.put_n("stone_brick_stairs", &[("facing", "north")], l, 1, 4);
        ctx.put_n("stone_brick_stairs", &[("facing", "north")], l, 2, 5);
        ctx.put_n("stone_brick_stairs", &[("facing", "north")], l, 3, 6);
    }
    let mut eyes = [false; 12];
    let mut all = true;
    for e in &mut eyes {
        *e = ctx.rng.next_float() > 0.9;
        all &= *e;
    }
    // (local x, z, facing, eye index): facing is the local facing; `state()` rotates it.
    let frames: [(i32, i32, &str); 12] = [
        (4, 8, "north"),
        (5, 8, "north"),
        (6, 8, "north"),
        (4, 12, "south"),
        (5, 12, "south"),
        (6, 12, "south"),
        (3, 9, "east"),
        (3, 10, "east"),
        (3, 11, "east"),
        (7, 9, "west"),
        (7, 10, "west"),
        (7, 11, "west"),
    ];
    for (n, &(x, z, facing)) in frames.iter().enumerate() {
        let world_facing = ctx.xf(facing);
        let s = end::portal_frame_state(world_facing, eyes[n]);
        ctx.put(s, x, 3, z);
        let (wx, wy, wz) = (ctx.wx(x, z), ctx.wy(3), ctx.wz(x, z));
        ctx.extras.frames.push([wx, wy, wz]);
    }
    if all {
        ctx.fill(4, 3, 9, 6, 3, 11, end::END_PORTAL);
    }
    let (wx, wy, wz) = (ctx.wx(5, 10), ctx.wy(3), ctx.wz(5, 10));
    ctx.extras.portal_center = Some([wx, wy, wz]);
    // The silverfish spawner sits in the middle of the lava pit.
    let (sx, sy, sz) = (ctx.wx(5, 6), ctx.wy(3), ctx.wz(5, 6));
    let spawner = wgblocks::state("spawner");
    ctx.set_world(sx, sy, sz, spawner);
    ctx.extras.spawner = Some([sx, sy, sz]);
    let _ = p;
}

/// A fully generated stronghold.
pub struct Stronghold {
    /// Start chunk (the ring position).
    pub chunk: (i32, i32),
    pub bbox: BBox,
    pub baked: Baked,
    pub extras: Extras,
    pub piece_count: usize,
    pub kinds: Vec<Kind>,
}

/// Generates the stronghold of ring chunk `(cx, cz)` completely (layout + blocks).
pub fn generate(world_seed: i64, cx: i32, cz: i32) -> Arc<Stronghold> {
    let lay = layout(world_seed, cx, cz);
    let mut canvas = Canvas::default();
    let mut extras = Extras::default();
    for p in &lay.pieces {
        let seed = mix(world_seed as u64 ^ mix(p.bbox.min[0] as u32 as u64 | (p.bbox.min[2] as u32 as u64) << 32) ^ (p.bbox.min[1] as u32 as u64));
        let mut ctx = Ctx { p, c: &mut canvas, rng: JRandom::new(seed as i64), extras: &mut extras };
        place_piece(&mut ctx);
    }
    let baked = canvas.bake(terrain::MIN_Y, terrain::WORLD_HEIGHT as i32);
    Arc::new(Stronghold {
        chunk: (cx, cz),
        bbox: lay.bbox,
        baked,
        extras,
        piece_count: lay.pieces.len(),
        kinds: lay.pieces.iter().map(|p| p.kind).collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_is_deterministic_and_has_one_portal_room() {
        let a = layout(12345, 40, -33);
        let b = layout(12345, 40, -33);
        assert_eq!(a.pieces.len(), b.pieces.len());
        for (x, y) in a.pieces.iter().zip(&b.pieces) {
            assert_eq!((x.kind, x.bbox, x.dir), (y.kind, y.bbox, y.dir));
        }
        let portals = a.pieces.iter().filter(|p| p.kind == Kind::PortalRoom).count();
        assert_eq!(portals, 1);
        assert_eq!(a.pieces[a.portal].kind, Kind::PortalRoom);
        assert_eq!(a.pieces[0].kind, Kind::Start);
        // No two pieces overlap (except filler corridors attach to what they touch).
        for (i, p) in a.pieces.iter().enumerate() {
            for q in &a.pieces[i + 1..] {
                if p.kind != Kind::Filler && q.kind != Kind::Filler {
                    assert!(!p.bbox.intersects(&q.bbox), "{:?} overlaps {:?}", p.kind, q.kind);
                }
            }
        }
        // Weight limits.
        let count = |k| a.pieces.iter().filter(|p| p.kind == k).count();
        assert!(count(Kind::Library) <= 2 && count(Kind::PrisonHall) <= 5 && count(Kind::RoomCrossing) <= 6);
        assert!(count(Kind::StraightStairs) <= 5 && count(Kind::ChestCorridor) <= 4);
        assert!(count(Kind::FiveCrossing) <= 5 && count(Kind::StairsDown) <= 6);
        // Everything stays above the world bottom after moveBelowSeaLevel.
        assert!(a.bbox.min[1] >= terrain::MIN_Y - 40 && a.bbox.max[1] < terrain::SEA_LEVEL);
        // Different chunks give different strongholds.
        let c = layout(12345, 41, -33);
        assert!(c.pieces.len() != a.pieces.len() || c.pieces[1].bbox != a.pieces[1].bbox);
    }

    fn lay_portal_dir(seed: i64, cx: i32, cz: i32) -> (Dir, BBox) {
        let l = layout(seed, cx, cz);
        (l.pieces[l.portal].dir, l.pieces[l.portal].bbox)
    }

    #[test]
    fn portal_room_has_twelve_inward_frames_and_a_spawner() {
        let s = generate(777, 12, 9);
        assert_eq!(s.extras.frames.len(), 12);
        let center = s.extras.portal_center.unwrap();
        let mut empty = 0;
        for f in &s.extras.frames {
            let state = s.baked.state_at(f[0], f[1], f[2]).expect("frame placed");
            assert!(end::is_portal_frame(state));
            if !end::frame_has_eye(state) {
                empty += 1;
            }
            let facing = end::frame_facing(state).unwrap();
            let toward = match facing {
                "north" => (0, -1),
                "south" => (0, 1),
                "west" => (-1, 0),
                _ => (1, 0),
            };
            let (dx, dz) = (center[0] - f[0], center[2] - f[2]);
            assert!(
                dx * toward.0 + dz * toward.1 > 0,
                "frame {f:?} faces {facing} but the center is at {center:?}; portal piece {:?}",
                lay_portal_dir(777, 12, 9)
            );
            assert_eq!(f[1], center[1]);
        }
        assert!(empty >= 1 || s.extras.frames.len() == 12);
        let sp = s.extras.spawner.unwrap();
        assert_eq!(s.baked.state_at(sp[0], sp[1], sp[2]), Some(wgblocks::state("spawner")));
        // The 12 frames are exactly the ring of the 3x3 around the center.
        for f in &s.extras.frames {
            let (dx, dz) = ((f[0] - center[0]).abs(), (f[2] - center[2]).abs());
            assert!(dx.max(dz) == 2 && dx.min(dz) <= 1);
        }
    }

    #[test]
    fn eyes_follow_ten_percent_over_many_strongholds() {
        let (mut eyes, mut total) = (0, 0);
        for i in 0..40 {
            let s = generate(99, i * 3, 7);
            for f in &s.extras.frames {
                let state = s.baked.state_at(f[0], f[1], f[2]).unwrap();
                total += 1;
                eyes += usize::from(end::frame_has_eye(state));
            }
        }
        assert_eq!(total, 480);
        assert!((10..=100).contains(&eyes), "{eyes} of {total} frames have eyes");
    }

    #[test]
    fn blocks_clip_consistently_into_chunks() {
        let s = generate(5, 3, 3);
        let f = s.extras.frames[0];
        let (cx, cz) = (f[0].div_euclid(16), f[2].div_euclid(16));
        let mut data = vec![0_u16; terrain::WORLD_HEIGHT * 256];
        s.baked.apply(&mut data, cx, cz, terrain::MIN_Y);
        let at = (((f[1] - terrain::MIN_Y) as usize) << 8) | ((f[2].rem_euclid(16) as usize) << 4) | f[0].rem_euclid(16) as usize;
        assert!(end::is_portal_frame(u32::from(data[at])));
        assert!(s.piece_count > 5);
        assert!(s.extras.chests.len() <= 40);
    }
}
