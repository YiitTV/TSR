//! Ports of the vanilla scattered feature pieces: `DesertPyramidPiece`, `JungleTemplePiece` and
//! `SwampHutPiece` (all `SinglePieceStructure`s whose piece starts at the chunk's minimum corner).
//!
//! Simplifications: the pyramid cellar (1.20 archaeology room) is a sealed sand room with plain sand
//! instead of suspicious sand; the jungle temple lever puzzle is decorative (levers are placed, the
//! chest room is closed by a plain block) and its dispensers are not stocked with arrows.

use super::{
    legacy::{EAST, LPiece, NORTH, SOUTH, WEST},
    place::{Ground, Placed},
    template::{BBox, JRandom},
};
use crate::{blocks, wgblocks::props};

fn st(name: &str) -> u32 {
    props(name, &[])
}

fn stairs(name: &str, facing: &str) -> u32 {
    props(name, &[("facing", facing)])
}

/// Piece orientation of `Direction.Plane.HORIZONTAL.getRandomDirection`: N, E, S, W order.
fn random_orient(rng: &mut JRandom) -> usize {
    // `Util.getRandom(Direction[] {NORTH, EAST, SOUTH, WEST}, random)`
    rng.next_int_bound(4) as usize
}

/// Lowest of the heights at the four corners (`SinglePieceStructure.getLowestY`).
fn lowest_corner(ground: &dyn Ground, x0: i32, z0: i32, w: i32, d: i32) -> i32 {
    [(0, 0), (0, d), (w, 0), (w, d)].iter().map(|&(dx, dz)| ground.free_height(x0 + dx, z0 + dz)).min().unwrap_or(0)
}

fn lowest_in_box(ground: &dyn Ground, b: &BBox) -> i32 {
    let mut lowest = i32::MAX;
    for z in b.min[2]..=b.max[2] {
        for x in b.min[0]..=b.max[0] {
            lowest = lowest.min(ground.free_height(x, z));
        }
    }
    lowest
}

fn average_in_box(ground: &dyn Ground, b: &BBox) -> i32 {
    let (mut sum, mut count) = (0_i64, 0_i64);
    for z in b.min[2]..=b.max[2] {
        for x in b.min[0]..=b.max[0] {
            sum += i64::from(ground.free_height(x, z));
            count += 1;
        }
    }
    (sum / count.max(1)) as i32
}

pub struct Built {
    pub bbox: BBox,
    pub placed: Placed,
}

// ---------------------------------------------------------------- desert pyramid

pub fn desert_pyramid(seed: i64, cx: i32, cz: i32, ground: &dyn Ground, sea_level: i32) -> Option<Built> {
    let (x0, z0) = (cx * 16, cz * 16);
    if lowest_corner(ground, x0, z0, 21, 21) < sea_level {
        return None;
    }
    let mut rng = JRandom::large_feature_seed(seed, cx, cz);
    let orient = random_orient(&mut rng);
    let mut p = LPiece::scattered(x0, 64, z0, 21, 15, 21, orient, ground, rng);
    let lowest = lowest_in_box(ground, &p.bbox);
    let offset = -p.rng.next_int_bound(3);
    p.move_y(lowest - p.bbox.min[1] + offset);
    let (w, d) = (21, 21);

    let sand = blocks::SANDSTONE;
    let cut = st("cut_sandstone");
    let chis = st("chiseled_sandstone");
    let orange = st("orange_terracotta");
    let blue = st("blue_terracotta");
    let air = blocks::AIR;
    let (sn, ss, se, sw) = (
        stairs("sandstone_stairs", "north"),
        stairs("sandstone_stairs", "south"),
        stairs("sandstone_stairs", "east"),
        stairs("sandstone_stairs", "west"),
    );

    p.gen_box(0, -4, 0, w - 1, 0, d - 1, sand, sand, false);
    for i in 1..=9 {
        p.gen_box(i, i, i, w - 1 - i, i, d - 1 - i, sand, sand, false);
        if i <= 8 {
            p.gen_box(i + 1, i, i + 1, w - 2 - i, i, d - 2 - i, air, air, false);
        }
    }
    for i in 0..w {
        for j in 0..d {
            p.fill_down(sand, i, -5, j);
        }
    }
    // Front towers.
    p.gen_box(0, 0, 0, 4, 9, 4, sand, air, false);
    p.gen_box(1, 10, 1, 3, 10, 3, sand, sand, false);
    p.place(sn, 2, 10, 0);
    p.place(ss, 2, 10, 4);
    p.place(se, 0, 10, 2);
    p.place(sw, 4, 10, 2);
    p.gen_box(w - 5, 0, 0, w - 1, 9, 4, sand, air, false);
    p.gen_box(w - 4, 10, 1, w - 2, 10, 3, sand, sand, false);
    p.place(sn, w - 3, 10, 0);
    p.place(ss, w - 3, 10, 4);
    p.place(se, w - 5, 10, 2);
    p.place(sw, w - 1, 10, 2);
    // Entrance block and hallway.
    p.gen_box(8, 0, 0, 12, 4, 4, sand, air, false);
    p.gen_box(1, 0, 1, 3, 3, 3, air, air, false);
    p.gen_box(9, 1, 0, 11, 3, 4, air, air, false);
    for (x, y) in [(9, 1), (9, 2), (9, 3), (10, 3), (11, 3), (11, 2), (11, 1)] {
        p.place(cut, x, y, 1);
    }
    p.gen_box(4, 1, 1, 8, 3, 3, sand, air, false);
    p.gen_box(4, 1, 2, 8, 2, 2, air, air, false);
    p.gen_box(12, 1, 1, 16, 3, 3, sand, air, false);
    p.gen_box(12, 1, 2, 16, 2, 2, air, air, false);
    p.gen_box(5, 4, 5, w - 6, 4, d - 6, sand, sand, false);
    p.gen_box(9, 4, 9, 11, 4, 11, air, air, false);
    for &(x, z) in &[(8, 8), (12, 8), (8, 12), (12, 12)] {
        p.gen_box(x, 1, z, x, 3, z, cut, cut, false);
    }
    p.gen_box(1, 1, 5, 4, 4, 11, sand, sand, false);
    p.gen_box(w - 5, 1, 5, w - 2, 4, 11, sand, sand, false);
    p.gen_box(6, 7, 9, 6, 7, 11, sand, sand, false);
    p.gen_box(w - 7, 7, 9, w - 7, 7, 11, sand, sand, false);
    p.gen_box(5, 5, 9, 5, 7, 11, cut, cut, false);
    p.gen_box(w - 6, 5, 9, w - 6, 7, 11, cut, cut, false);
    for (x, y, z) in [(5, 5, 10), (5, 6, 10), (6, 6, 10), (w - 6, 5, 10), (w - 6, 6, 10), (w - 7, 6, 10)] {
        p.place(air, x, y, z);
    }
    p.gen_box(2, 4, 4, 2, 6, 4, air, air, false);
    p.gen_box(w - 3, 4, 4, w - 3, 6, 4, air, air, false);
    p.place(sn, 2, 4, 5);
    p.place(sn, 2, 3, 4);
    p.place(sn, w - 3, 4, 5);
    p.place(sn, w - 3, 3, 4);
    p.gen_box(1, 1, 3, 2, 2, 3, sand, sand, false);
    p.gen_box(w - 3, 1, 3, w - 2, 2, 3, sand, sand, false);
    p.place(sand, 1, 1, 2);
    p.place(sand, w - 2, 1, 2);
    let slab = props("sandstone_slab", &[("type", "bottom")]);
    p.place(slab, 1, 2, 2);
    p.place(slab, w - 2, 2, 2);
    p.place(sw, 2, 1, 2);
    p.place(se, w - 3, 1, 2);
    p.gen_box(4, 3, 5, 4, 3, 17, sand, sand, false);
    p.gen_box(w - 5, 3, 5, w - 5, 3, 17, sand, sand, false);
    p.gen_box(3, 1, 5, 4, 2, 16, air, air, false);
    p.gen_box(w - 6, 1, 5, w - 5, 2, 16, air, air, false);
    for k in (5..=17).step_by(2) {
        p.place(cut, 4, 1, k);
        p.place(chis, 4, 2, k);
        p.place(cut, w - 5, 1, k);
        p.place(chis, w - 5, 2, k);
    }
    for (x, z) in [(10, 7), (10, 8), (9, 9), (11, 9), (8, 10), (12, 10), (7, 10), (13, 10), (9, 11), (11, 11), (10, 12), (10, 13)] {
        p.place(orange, x, 0, z);
    }
    p.place(blue, 10, 0, 10);
    for l in [0, w - 1] {
        let col = [
            (2, [cut, orange, cut]),
            (3, [cut, orange, cut]),
            (4, [orange, chis, orange]),
            (5, [cut, orange, cut]),
            (6, [orange, chis, orange]),
            (7, [orange, orange, orange]),
            (8, [cut, cut, cut]),
        ];
        for (y, row) in col {
            for (k, s) in row.into_iter().enumerate() {
                p.place(s, l, y, 1 + k as i32);
            }
        }
    }
    for i1 in [2, w - 3] {
        let col = [
            (2, [cut, orange, cut]),
            (3, [cut, orange, cut]),
            (4, [orange, chis, orange]),
            (5, [cut, orange, cut]),
            (6, [orange, chis, orange]),
            (7, [orange, orange, orange]),
            (8, [cut, cut, cut]),
        ];
        for (y, row) in col {
            for (k, s) in row.into_iter().enumerate() {
                p.place(s, i1 - 1 + k as i32, y, 0);
            }
        }
    }
    p.gen_box(8, 4, 0, 12, 6, 0, cut, cut, false);
    p.place(air, 8, 6, 0);
    p.place(air, 12, 6, 0);
    p.place(orange, 9, 5, 0);
    p.place(chis, 10, 5, 0);
    p.place(orange, 11, 5, 0);
    // Hidden chamber with the TNT trap.
    p.gen_box(8, -14, 8, 12, -11, 12, cut, cut, false);
    p.gen_box(8, -10, 8, 12, -10, 12, chis, chis, false);
    p.gen_box(8, -9, 8, 12, -9, 12, cut, cut, false);
    p.gen_box(8, -8, 8, 12, -1, 12, sand, sand, false);
    p.gen_box(9, -11, 9, 11, -1, 11, air, air, false);
    p.place(st("stone_pressure_plate"), 10, -11, 10);
    p.gen_box(9, -13, 9, 11, -13, 11, st("tnt"), air, false);
    for (x, y, z) in [(8, -11, 10), (8, -10, 10), (12, -11, 10), (12, -10, 10), (10, -11, 8), (10, -10, 8), (10, -11, 12), (10, -10, 12)] {
        p.place(air, x, y, z);
    }
    for (x, z) in [(7, 10), (13, 10), (10, 7), (10, 13)] {
        p.place(chis, x, -10, z);
        p.place(cut, x, -11, z);
    }
    for (dx, dz, facing) in [(0, -2, "south"), (0, 2, "north"), (-2, 0, "east"), (2, 0, "west")] {
        p.chest(10 + dx, -11, 10 + dz, facing, "chests/desert_pyramid");
    }
    // Sealed cellar (simplified `addCellar`): plain sand stands in for suspicious sand.
    p.gen_box(14, -5, 13, 18, -2, 16, sand, air, false);
    p.gen_box(15, -4, 14, 17, -4, 15, blocks::SAND, blocks::SAND, false);
    let (bbox, placed) = p.finish();
    Some(Built { bbox, placed })
}

// ---------------------------------------------------------------- jungle temple

/// `StoneSelector`: 40% cobblestone, 60% mossy cobblestone.
fn stone_selector(r: &mut JRandom) -> u32 {
    if r.next_float() < 0.4 { blocks::COBBLESTONE } else { st("mossy_cobblestone") }
}

pub fn jungle_temple(seed: i64, cx: i32, cz: i32, ground: &dyn Ground, sea_level: i32) -> Option<Built> {
    let (x0, z0) = (cx * 16, cz * 16);
    if lowest_corner(ground, x0, z0, 12, 15) < sea_level {
        return None;
    }
    let mut rng = JRandom::large_feature_seed(seed, cx, cz);
    let orient = random_orient(&mut rng);
    let mut p = LPiece::scattered(x0, 64, z0, 12, 10, 15, orient, ground, rng);
    let avg = average_in_box(ground, &p.bbox);
    p.move_y(avg - p.bbox.min[1]);
    let (w, d) = (12, 15);
    let s = &stone_selector;
    let air = blocks::AIR;
    let mossy = st("mossy_cobblestone");

    p.gen_box_sel(0, -4, 0, w - 1, 0, d - 1, false, s);
    p.gen_box_sel(2, 1, 2, 9, 2, 2, false, s);
    p.gen_box_sel(2, 1, 12, 9, 2, 12, false, s);
    p.gen_box_sel(2, 1, 3, 2, 2, 11, false, s);
    p.gen_box_sel(9, 1, 3, 9, 2, 11, false, s);
    p.gen_box_sel(1, 3, 1, 10, 6, 1, false, s);
    p.gen_box_sel(1, 3, 13, 10, 6, 13, false, s);
    p.gen_box_sel(1, 3, 2, 1, 6, 12, false, s);
    p.gen_box_sel(10, 3, 2, 10, 6, 12, false, s);
    p.gen_box_sel(2, 3, 2, 9, 3, 12, false, s);
    p.gen_box_sel(2, 6, 2, 9, 6, 12, false, s);
    p.gen_box_sel(3, 7, 3, 8, 7, 11, false, s);
    p.gen_box_sel(4, 8, 4, 7, 8, 10, false, s);
    p.air_box(3, 1, 3, 8, 2, 11);
    p.air_box(4, 3, 6, 7, 3, 9);
    p.air_box(2, 4, 2, 9, 5, 12);
    p.air_box(4, 6, 5, 7, 6, 9);
    p.air_box(5, 7, 6, 6, 7, 8);
    p.air_box(5, 1, 2, 6, 2, 2);
    p.air_box(5, 2, 12, 6, 2, 12);
    p.air_box(5, 5, 1, 6, 5, 1);
    p.air_box(5, 5, 13, 6, 5, 13);
    for (x, z) in [(1, 5), (10, 5), (1, 9), (10, 9)] {
        p.place(air, x, 5, z);
    }
    for i in [0, 14] {
        for x in [2, 4, 7, 9] {
            p.gen_box_sel(x, 4, i, x, 5, i, false, s);
        }
    }
    p.gen_box_sel(5, 6, 0, 6, 6, 0, false, s);
    for i in [0, 11] {
        for j in (2..=12).step_by(2) {
            p.gen_box_sel(i, 4, j, i, 5, j, false, s);
        }
        p.gen_box_sel(i, 6, 5, i, 6, 5, false, s);
        p.gen_box_sel(i, 6, 9, i, 6, 9, false, s);
    }
    for (x, z) in [(2, 2), (9, 2), (2, 12), (9, 12)] {
        p.gen_box_sel(x, 7, z, x, 9, z, false, s);
    }
    for (x, z) in [(4, 4), (7, 4), (4, 10), (7, 10)] {
        p.gen_box_sel(x, 9, z, x, 9, z, false, s);
    }
    p.gen_box_sel(5, 9, 7, 6, 9, 7, false, s);
    let (ce, cw, cs, cn) = (
        stairs("cobblestone_stairs", "east"),
        stairs("cobblestone_stairs", "west"),
        stairs("cobblestone_stairs", "south"),
        stairs("cobblestone_stairs", "north"),
    );
    for (x, y, z, st_) in [
        (5, 9, 6, cn),
        (6, 9, 6, cn),
        (5, 9, 8, cs),
        (6, 9, 8, cs),
        (4, 0, 0, cn),
        (5, 0, 0, cn),
        (6, 0, 0, cn),
        (7, 0, 0, cn),
        (4, 1, 8, cn),
        (4, 2, 9, cn),
        (4, 3, 10, cn),
        (7, 1, 8, cn),
        (7, 2, 9, cn),
        (7, 3, 10, cn),
    ] {
        p.place(st_, x, y, z);
    }
    p.gen_box_sel(4, 1, 9, 4, 1, 9, false, s);
    p.gen_box_sel(7, 1, 9, 7, 1, 9, false, s);
    p.gen_box_sel(4, 1, 10, 7, 2, 10, false, s);
    p.gen_box_sel(5, 4, 5, 6, 4, 5, false, s);
    p.place(ce, 4, 4, 5);
    p.place(cw, 7, 4, 5);
    for i in 0..4 {
        p.place(cs, 5, -i, 6 + i);
        p.place(cs, 6, -i, 6 + i);
        p.air_box(5, -i, 7 + i, 6, -i, 9 + i);
    }
    p.air_box(1, -3, 12, 10, -1, 13);
    p.air_box(1, -3, 1, 3, -1, 13);
    p.air_box(1, -3, 1, 9, -1, 5);
    for i in (1..=13).step_by(2) {
        p.gen_box_sel(1, -3, i, 1, -2, i, false, s);
    }
    for i in (2..=12).step_by(2) {
        p.gen_box_sel(1, -1, i, 3, -1, i, false, s);
    }
    p.gen_box_sel(2, -2, 1, 5, -2, 1, false, s);
    p.gen_box_sel(7, -2, 1, 9, -2, 1, false, s);
    p.gen_box_sel(6, -3, 1, 6, -3, 1, false, s);
    p.gen_box_sel(6, -1, 1, 6, -1, 1, false, s);
    // Tripwire trap 1: hooks at both ends of a tripwire across the west corridor, wired to a dispenser.
    p.place(props("tripwire_hook", &[("facing", "east"), ("attached", "true")]), 1, -3, 8);
    p.place(props("tripwire_hook", &[("facing", "west"), ("attached", "true")]), 4, -3, 8);
    let wire = props("tripwire", &[("attached", "true"), ("east", "true"), ("west", "true")]);
    p.place(wire, 2, -3, 8);
    p.place(wire, 3, -3, 8);
    let ns = props("redstone_wire", &[("north", "side"), ("south", "side")]);
    for z in 2..=7 {
        p.place(ns, 5, -3, z);
    }
    p.place(props("redstone_wire", &[("south", "side"), ("west", "side")]), 5, -3, 1);
    p.place(props("redstone_wire", &[("east", "side"), ("west", "side")]), 4, -3, 1);
    p.place(mossy, 3, -3, 1);
    p.place(props("dispenser", &[("facing", "south")]), 3, -2, 1);
    // Tripwire trap 2 in the hall: hooks along z at x = 7, wired to a dispenser on the east wall.
    p.place(mossy, 7, -3, 1);
    p.place(props("tripwire_hook", &[("facing", "south"), ("attached", "true")]), 7, -3, 2);
    p.place(props("tripwire_hook", &[("facing", "north"), ("attached", "true")]), 7, -3, 5);
    let wire_z = props("tripwire", &[("attached", "true"), ("north", "true"), ("south", "true")]);
    p.place(wire_z, 7, -3, 3);
    p.place(wire_z, 7, -3, 4);
    p.place(props("redstone_wire", &[("north", "side"), ("west", "side")]), 8, -3, 6);
    p.place(ns, 8, -3, 5);
    p.place(props("redstone_wire", &[("south", "side"), ("east", "side")]), 8, -3, 4);
    p.place(props("redstone_wire", &[("west", "side"), ("north", "side")]), 9, -3, 4);
    p.place(mossy, 9, -3, 3);
    p.place(props("dispenser", &[("facing", "west")]), 9, -2, 3);
    p.place(props("vine", &[("south", "true")]), 3, -2, 2);
    // Hidden chest room behind a mossy "door"; levers on the stair wall form the (decorative) puzzle.
    p.air_box(8, -3, 8, 9, -2, 10);
    p.gen_box(7, -3, 8, 7, -2, 10, mossy, mossy, false);
    p.chest(9, -3, 10, "west", "chests/jungle_temple");
    p.chest(8, -3, 8, "east", "chests/jungle_temple");
    for z in [8, 9, 10] {
        p.place(props("lever", &[("face", "wall"), ("facing", "west"), ("powered", "false")]), 6, -1, z);
    }
    let (bbox, placed) = p.finish();
    Some(Built { bbox, placed })
}

// ---------------------------------------------------------------- swamp hut

pub fn swamp_hut(seed: i64, cx: i32, cz: i32, ground: &dyn Ground, sea_level: i32) -> Option<Built> {
    let (x0, z0) = (cx * 16, cz * 16);
    if lowest_corner(ground, x0, z0, 7, 9) < sea_level {
        return None;
    }
    let mut rng = JRandom::large_feature_seed(seed, cx, cz);
    let orient = random_orient(&mut rng);
    let mut p = LPiece::scattered(x0, 64, z0, 7, 7, 9, orient, ground, rng);
    let avg = average_in_box(ground, &p.bbox);
    p.move_y(avg - p.bbox.min[1]);
    let planks = blocks::SPRUCE_PLANKS;
    let log = blocks::OAK_LOG;
    let air = blocks::AIR;
    p.gen_box(1, 1, 1, 5, 1, 7, planks, planks, false);
    p.gen_box(1, 4, 2, 5, 4, 7, planks, planks, false);
    p.gen_box(2, 1, 0, 4, 1, 0, planks, planks, false);
    p.gen_box(2, 2, 2, 2, 3, 2, planks, planks, false);
    p.gen_box(4, 2, 2, 4, 3, 2, planks, planks, false);
    p.gen_box(1, 2, 3, 1, 3, 6, planks, planks, false);
    p.gen_box(5, 2, 3, 5, 3, 6, planks, planks, false);
    p.gen_box(2, 2, 7, 4, 3, 7, planks, planks, false);
    for (x, z) in [(1, 2), (5, 2), (1, 7), (5, 7)] {
        p.gen_box(x, 2, z, x, 3, z, log, log, false);
    }
    p.place(air, 1, 3, 4);
    p.place(air, 5, 3, 4);
    p.place(air, 5, 3, 5);
    p.place(st("crafting_table"), 3, 2, 6);
    p.place(st("potted_red_mushroom"), 3, 3, 6);
    p.place(st("cauldron"), 4, 2, 6);
    p.place(st("oak_fence"), 1, 2, 1);
    p.place(st("oak_fence"), 5, 2, 1);
    let (sn, se, sw, ss) = (
        stairs("spruce_stairs", "north"),
        stairs("spruce_stairs", "east"),
        stairs("spruce_stairs", "west"),
        stairs("spruce_stairs", "south"),
    );
    p.gen_box(0, 4, 1, 6, 4, 1, sn, sn, false);
    p.gen_box(0, 4, 2, 0, 4, 7, se, se, false);
    p.gen_box(6, 4, 2, 6, 4, 7, sw, sw, false);
    p.gen_box(0, 4, 8, 6, 4, 8, ss, ss, false);
    p.place(props("spruce_stairs", &[("facing", "north"), ("shape", "outer_right")]), 0, 4, 1);
    p.place(props("spruce_stairs", &[("facing", "north"), ("shape", "outer_left")]), 6, 4, 1);
    p.place(props("spruce_stairs", &[("facing", "south"), ("shape", "outer_left")]), 0, 4, 8);
    p.place(props("spruce_stairs", &[("facing", "south"), ("shape", "outer_right")]), 6, 4, 8);
    for i in [2, 7] {
        for j in [1, 5] {
            p.fill_down(log, j, 0, i);
        }
    }
    // The witch (and her black cat) live in the hut.
    let witch = p.world(2, 2, 5);
    p.out.mobs.push(("witch", [f64::from(witch[0]) + 0.5, f64::from(witch[1]), f64::from(witch[2]) + 0.5]));
    let _ = (NORTH, EAST, SOUTH, WEST);
    let (bbox, placed) = p.finish();
    Some(Built { bbox, placed })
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

    fn count(p: &Placed, state: u32) -> usize {
        // Count final states (later writes win).
        let mut m = std::collections::HashMap::new();
        for &(x, y, z, s) in &p.puts {
            m.insert((x, y, z), s);
        }
        m.values().filter(|&&s| s == state).count()
    }

    #[test]
    fn desert_pyramid_has_tnt_trap_and_four_chests() {
        let a = desert_pyramid(7, 3, 4, &Flat, 63).unwrap();
        let b = desert_pyramid(7, 3, 4, &Flat, 63).unwrap();
        assert_eq!(a.placed.puts, b.placed.puts, "deterministic");
        assert_eq!(count(&a.placed, st("tnt")), 9);
        assert_eq!(count(&a.placed, st("stone_pressure_plate")), 1);
        assert_eq!(a.placed.chests.len(), 4);
        assert!(a.placed.chests.iter().all(|c| c.1 == "chests/desert_pyramid"));
        assert!(a.bbox.min[1] < 70 && a.bbox.max[1] > 80);
        assert!(count(&a.placed, st("orange_terracotta")) > 20);
        assert!(count(&a.placed, st("chiseled_sandstone")) > 10);
        // Chests are inside the pressure plate chamber (below the plate level + 1).
        let plate_y = a.placed.puts.iter().find(|p| p.3 == st("stone_pressure_plate")).unwrap().1;
        assert!(a.placed.chests.iter().all(|c| c.0[1] == plate_y));
    }

    #[test]
    fn jungle_temple_has_traps_and_chests() {
        let t = jungle_temple(9, -5, 2, &Flat, 63).unwrap();
        assert_eq!(t.placed.chests.len(), 2);
        assert!(count(&t.placed, st("mossy_cobblestone")) > 100);
        assert!(count(&t.placed, props("dispenser", &[("facing", "south")])) + count(&t.placed, props("dispenser", &[("facing", "west")])) + count(&t.placed, props("dispenser", &[("facing", "north")])) + count(&t.placed, props("dispenser", &[("facing", "east")])) >= 2);
        assert!(t.placed.puts.iter().any(|p| blocks::by_state(p.3).is_some_and(|d| d.name == "tripwire_hook")));
    }

    #[test]
    fn swamp_hut_spawns_witch_and_all_orientations_fit() {
        for (cx, cz) in [(0, 0), (1, 1), (2, 5), (7, 3), (-4, 8), (3, -9), (11, 11), (5, 5)] {
            let h = swamp_hut(3, cx, cz, &Flat, 63).unwrap();
            assert!(h.placed.mobs.iter().any(|m| m.0 == "witch"));
            assert!(h.bbox.max[0] - h.bbox.min[0] <= 8 && h.bbox.max[2] - h.bbox.min[2] <= 8);
            assert!(count(&h.placed, blocks::SPRUCE_PLANKS) > 30);
        }
    }
}
