//! Trunk placers (`TrunkPlacer`): straight, forking, giant, mega jungle, dark oak, fancy,
//! bending, upwards branching (mangrove) and cherry.

use std::sync::Arc;

use serde_json::Value;

use super::{Attach, TreeCtx};
use crate::worldgen::features::{
    core::{BlockPos, Direction},
    data::{StateSet, lib},
    provider::IntProvider,
    rng::{JavaRandom, mth_cos, mth_sin},
};

pub enum TrunkKind {
    Straight,
    Forking,
    Giant,
    MegaJungle,
    DarkOak,
    Fancy,
    Bending { min_height_for_leaves: i32, bend_length: IntProvider },
    UpwardsBranching { steps: IntProvider, probability: f32, length: IntProvider },
    Cherry { branch_count: IntProvider, horizontal: IntProvider, start: IntProvider, end: IntProvider },
}

pub struct Trunk {
    base: i32,
    rand_a: i32,
    rand_b: i32,
    pub kind: TrunkKind,
    /// `can_grow_through` of the mangrove trunk placer.
    pub can_grow: Option<Arc<StateSet>>,
}

fn random_horizontal(rng: &mut JavaRandom) -> Direction {
    Direction::HORIZONTAL[rng.next_int_bound(4) as usize]
}

impl Trunk {
    pub fn parse(v: &Value) -> Option<Trunk> {
        let int = |k: &str| v[k].as_i64().unwrap_or(0) as i32;
        let ip = |k: &str| IntProvider::parse(&v[k]);
        let ty = v["type"].as_str()?.trim_start_matches("minecraft:");
        let kind = match ty {
            "straight_trunk_placer" => TrunkKind::Straight,
            "forking_trunk_placer" => TrunkKind::Forking,
            "giant_trunk_placer" => TrunkKind::Giant,
            "mega_jungle_trunk_placer" => TrunkKind::MegaJungle,
            "dark_oak_trunk_placer" => TrunkKind::DarkOak,
            "fancy_trunk_placer" => TrunkKind::Fancy,
            "bending_trunk_placer" => {
                TrunkKind::Bending { min_height_for_leaves: int("min_height_for_leaves"), bend_length: ip("bend_length") }
            }
            "upwards_branching_trunk_placer" => TrunkKind::UpwardsBranching {
                steps: ip("extra_branch_steps"),
                probability: v["place_branch_per_log_probability"].as_f64().unwrap_or(0.0) as f32,
                length: ip("extra_branch_length"),
            },
            "cherry_trunk_placer" => TrunkKind::Cherry {
                branch_count: ip("branch_count"),
                horizontal: ip("branch_horizontal_length"),
                start: ip("branch_start_offset_from_top"),
                end: ip("branch_end_offset_from_top"),
            },
            _ => return None,
        };
        let can_grow = v.get("can_grow_through").map(|t| Arc::new(StateSet::from_json(t)));
        Some(Trunk { base: int("base_height"), rand_a: int("height_rand_a"), rand_b: int("height_rand_b"), kind, can_grow })
    }

    /// `TrunkPlacer.getTreeHeight`.
    pub fn tree_height(&self, rng: &mut JavaRandom) -> i32 {
        self.base + rng.next_int_bound(self.rand_a + 1) + rng.next_int_bound(self.rand_b + 1)
    }

    pub fn place_trunk(&self, t: &mut TreeCtx, rng: &mut JavaRandom, height: i32, origin: BlockPos) -> Vec<Attach> {
        match &self.kind {
            TrunkKind::Straight => {
                t.set_dirt_at(rng, origin.below());
                for i in 0..height {
                    t.place_log(rng, origin.above_n(i), None);
                }
                vec![Attach::new(origin.above_n(height), 0, false)]
            }
            TrunkKind::Forking => forking(t, rng, height, origin),
            TrunkKind::Giant => giant(t, rng, height, origin),
            TrunkKind::MegaJungle => mega_jungle(t, rng, height, origin),
            TrunkKind::DarkOak => dark_oak(t, rng, height, origin),
            TrunkKind::Fancy => fancy(t, rng, height, origin),
            TrunkKind::Bending { min_height_for_leaves, bend_length } => {
                bending(t, rng, height, origin, *min_height_for_leaves, bend_length)
            }
            TrunkKind::UpwardsBranching { steps, probability, length } => {
                upwards_branching(t, rng, height, origin, steps, *probability, length)
            }
            TrunkKind::Cherry { branch_count, horizontal, start, end } => {
                cherry(t, rng, height, origin, branch_count, horizontal, start, end)
            }
        }
    }
}

fn forking(t: &mut TreeCtx, rng: &mut JavaRandom, height: i32, origin: BlockPos) -> Vec<Attach> {
    t.set_dirt_at(rng, origin.below());
    let mut list = Vec::new();
    let dir = random_horizontal(rng);
    let i = height - rng.next_int_bound(4) - 1;
    let mut j = 3 - rng.next_int_bound(3);
    let (mut x, mut z) = (origin.x, origin.z);
    let mut top: Option<i32> = None;
    for h in 0..height {
        let y = origin.y + h;
        if h >= i && j > 0 {
            x += dir.step().0;
            z += dir.step().2;
            j -= 1;
        }
        if t.place_log(rng, BlockPos::new(x, y, z), None) {
            top = Some(y + 1);
        }
    }
    if let Some(y) = top {
        list.push(Attach::new(BlockPos::new(x, y, z), 1, false));
    }
    let (mut x, mut z) = (origin.x, origin.z);
    let dir1 = random_horizontal(rng);
    if dir1 != dir {
        let start = i - rng.next_int_bound(2) - 1;
        let mut count = 1 + rng.next_int_bound(3);
        let mut top: Option<i32> = None;
        let mut h = start;
        while h < height && count > 0 {
            if h >= 1 {
                let y = origin.y + h;
                x += dir1.step().0;
                z += dir1.step().2;
                if t.place_log(rng, BlockPos::new(x, y, z), None) {
                    top = Some(y + 1);
                }
            }
            h += 1;
            count -= 1;
        }
        if let Some(y) = top {
            list.push(Attach::new(BlockPos::new(x, y, z), 0, false));
        }
    }
    list
}

fn dirt_2x2(t: &mut TreeCtx, rng: &mut JavaRandom, origin: BlockPos) {
    let b = origin.below();
    t.set_dirt_at(rng, b);
    t.set_dirt_at(rng, b.offset(1, 0, 0));
    t.set_dirt_at(rng, b.offset(0, 0, 1));
    t.set_dirt_at(rng, b.offset(1, 0, 1));
}

fn log_if_free(t: &mut TreeCtx, rng: &mut JavaRandom, p: BlockPos) {
    if t.trunk_valid(p) {
        t.place_log(rng, p, None);
    }
}

fn giant(t: &mut TreeCtx, rng: &mut JavaRandom, height: i32, origin: BlockPos) -> Vec<Attach> {
    dirt_2x2(t, rng, origin);
    for i in 0..height {
        log_if_free(t, rng, origin.offset(0, i, 0));
        if i < height - 1 {
            log_if_free(t, rng, origin.offset(1, i, 0));
            log_if_free(t, rng, origin.offset(1, i, 1));
            log_if_free(t, rng, origin.offset(0, i, 1));
        }
    }
    vec![Attach::new(origin.above_n(height), 0, true)]
}

fn mega_jungle(t: &mut TreeCtx, rng: &mut JavaRandom, height: i32, origin: BlockPos) -> Vec<Attach> {
    let mut list = giant(t, rng, height, origin);
    let mut i = height - 2 - rng.next_int_bound(4);
    while i > height / 2 {
        let f = rng.next_float() * (std::f32::consts::PI * 2.0);
        let (mut j, mut k) = (0, 0);
        for l in 0..5 {
            j = (1.5 + mth_cos(f) * l as f32) as i32;
            k = (1.5 + mth_sin(f) * l as f32) as i32;
            t.place_log(rng, origin.offset(j, i - 3 + l / 2, k), None);
        }
        list.push(Attach::new(origin.offset(j, i, k), -2, false));
        i -= 2 + rng.next_int_bound(4);
    }
    list
}

fn dark_oak(t: &mut TreeCtx, rng: &mut JavaRandom, height: i32, origin: BlockPos) -> Vec<Attach> {
    let mut list = Vec::new();
    dirt_2x2(t, rng, origin);
    let dir = random_horizontal(rng);
    let i = height - rng.next_int_bound(4);
    let mut j = 2 - rng.next_int_bound(3);
    let (k, l, i1) = (origin.x, origin.y, origin.z);
    let (mut j1, mut k1) = (k, i1);
    let l1 = l + height - 1;
    for i2 in 0..height {
        if i2 >= i && j > 0 {
            j1 += dir.step().0;
            k1 += dir.step().2;
            j -= 1;
        }
        let p = BlockPos::new(j1, l + i2, k1);
        if t.trunk_valid(p) {
            t.place_log(rng, p, None);
            t.place_log(rng, p.offset(1, 0, 0), None);
            t.place_log(rng, p.offset(0, 0, 1), None);
            t.place_log(rng, p.offset(1, 0, 1), None);
        }
    }
    list.push(Attach::new(BlockPos::new(j1, l1, k1), 0, true));
    for i3 in -1..=2 {
        for k3 in -1..=2 {
            if (!(0..=1).contains(&i3) || !(0..=1).contains(&k3)) && rng.next_int_bound(3) <= 0 {
                let l3 = rng.next_int_bound(3) + 2;
                for k2 in 0..l3 {
                    t.place_log(rng, BlockPos::new(k + i3, l1 - k2 - 1, i1 + k3), None);
                }
                list.push(Attach::new(BlockPos::new(j1 + i3, l1, k1 + k3), 0, false));
            }
        }
    }
    list
}

// ---------------------------------------------------------------------------- fancy

fn tree_shape(height: i32, y: i32) -> f32 {
    if (y as f32) < height as f32 * 0.3 {
        return -1.0;
    }
    let f = height as f32 / 2.0;
    let f1 = f - y as f32;
    let mut f2 = (f * f - f1 * f1).sqrt();
    if f1 == 0.0 {
        f2 = f;
    } else if f1.abs() >= f {
        return 0.0;
    }
    f2 * 0.5
}

fn steps(p: BlockPos) -> i32 {
    p.x.abs().max(p.y.abs()).max(p.z.abs())
}

fn make_limb(t: &mut TreeCtx, rng: &mut JavaRandom, start: BlockPos, end: BlockPos, place: bool) -> bool {
    if !place && start == end {
        return true;
    }
    let d = BlockPos::new(end.x - start.x, end.y - start.y, end.z - start.z);
    let n = steps(d);
    let (fx, fy, fz) = (d.x as f32 / n as f32, d.y as f32 / n as f32, d.z as f32 / n as f32);
    for j in 0..=n {
        let jf = j as f32;
        let p = start.offset(
            (0.5 + jf * fx).floor() as i32,
            (0.5 + jf * fy).floor() as i32,
            (0.5 + jf * fz).floor() as i32,
        );
        if place {
            let (ax, az) = ((p.x - start.x).abs(), (p.z - start.z).abs());
            let k = ax.max(az);
            let axis = if k > 0 {
                if ax == k { "x" } else { "z" }
            } else {
                "y"
            };
            t.place_log(rng, p, Some(axis));
        } else if !t.trunk_valid(p) {
            return false;
        }
    }
    true
}

fn trim_branches(tree_height: i32, local_y: i32) -> bool {
    local_y as f64 >= tree_height as f64 * 0.2
}

fn fancy(t: &mut TreeCtx, rng: &mut JavaRandom, tree_height: i32, origin: BlockPos) -> Vec<Attach> {
    let j = tree_height + 2;
    let mut k = (j as f64 * 0.618).floor() as i32;
    if k >= j {
        k = j - 1;
    }
    t.set_dirt_at(rng, origin.below());
    let l = 1.min((1.382 + (j as f64 / 13.0).powi(2)).floor() as i32);
    let i1 = origin.y + k;
    let mut j1 = j - 5;
    // (attachment, branch base y)
    let mut list: Vec<(BlockPos, i32)> = vec![(origin.above_n(j1), i1)];
    while j1 >= 0 {
        let f = tree_shape(j, j1);
        if f >= 0.0 {
            for _ in 0..l {
                let d1 = f as f64 * (f64::from(rng.next_float()) + 0.328);
                let d2 = f64::from(rng.next_float() * 2.0) * std::f64::consts::PI;
                let d3 = d1 * d2.sin() + 0.5;
                let d4 = d1 * d2.cos() + 0.5;
                let p = origin.offset(d3.floor() as i32, j1 - 1, d4.floor() as i32);
                let p1 = p.above_n(5);
                if make_limb(t, rng, p, p1, false) {
                    let (lx, lz) = (origin.x - p.x, origin.z - p.z);
                    let d5 = f64::from(p.y) - f64::from(lx * lx + lz * lz).sqrt() * 0.381;
                    let j2 = if d5 > f64::from(i1) { i1 } else { d5 as i32 };
                    let p2 = BlockPos::new(origin.x, j2, origin.z);
                    if make_limb(t, rng, p2, p, false) {
                        list.push((p, p2.y));
                    }
                }
            }
        }
        j1 -= 1;
    }
    make_limb(t, rng, origin, origin.above_n(k), true);
    // makeBranches
    for &(att, base) in &list {
        let b = BlockPos::new(origin.x, base, origin.z);
        if b != att && trim_branches(tree_height, base - origin.y) {
            make_limb(t, rng, b, att, true);
        }
    }
    list.into_iter()
        .filter(|(_, base)| trim_branches(tree_height, base - origin.y))
        .map(|(p, _)| Attach::new(p, 0, false))
        .collect()
}

// ------------------------------------------------------------------- bending / branching

fn bending(
    t: &mut TreeCtx,
    rng: &mut JavaRandom,
    height: i32,
    origin: BlockPos,
    min_leaves: i32,
    bend: &IntProvider,
) -> Vec<Attach> {
    let dir = random_horizontal(rng);
    let i = height - 1;
    let mut m = origin;
    t.set_dirt_at(rng, origin.below());
    let mut list = Vec::new();
    for j in 0..=i {
        if j + 1 >= i + rng.next_int_bound(2) {
            m = m.relative(dir);
        }
        if t.trunk_valid(m) {
            t.place_log(rng, m, None);
        }
        if j >= min_leaves {
            list.push(Attach::new(m, 0, false));
        }
        m = m.above();
    }
    let n = bend.sample(rng);
    for _ in 0..=n {
        if t.trunk_valid(m) {
            t.place_log(rng, m, None);
        }
        list.push(Attach::new(m, 0, false));
        m = m.relative(dir);
    }
    list
}

fn upwards_branching(
    t: &mut TreeCtx,
    rng: &mut JavaRandom,
    height: i32,
    origin: BlockPos,
    steps: &IntProvider,
    probability: f32,
    length: &IntProvider,
) -> Vec<Attach> {
    let mut list = Vec::new();
    for i in 0..height {
        let y = origin.y + i;
        let p = BlockPos::new(origin.x, y, origin.z);
        if t.place_log(rng, p, None) && i < height - 1 && rng.next_float() < probability {
            let dir = random_horizontal(rng);
            let k = length.sample(rng);
            let l = 0.max(k - length.sample(rng) - 1);
            let s = steps.sample(rng);
            // placeBranch
            let (mut x, mut z) = (origin.x, origin.z);
            let mut top = y;
            let (mut l, mut s) = (l, s);
            while l < height && s > 0 {
                if l >= 1 {
                    let yy = y + l;
                    x += dir.step().0;
                    z += dir.step().2;
                    top = yy;
                    if t.place_log(rng, BlockPos::new(x, yy, z), None) {
                        top = yy + 1;
                    }
                    list.push(Attach::new(BlockPos::new(x, yy, z), 0, false));
                }
                l += 1;
                s -= 1;
            }
            if top - y > 1 {
                let bp = BlockPos::new(x, top, z);
                list.push(Attach::new(bp, 0, false));
                list.push(Attach::new(bp.below().below(), 0, false));
            }
        }
        if i == height - 1 {
            list.push(Attach::new(BlockPos::new(origin.x, y + 1, origin.z), 0, false));
        }
    }
    list
}

#[allow(clippy::too_many_arguments)]
fn cherry(
    t: &mut TreeCtx,
    rng: &mut JavaRandom,
    height: i32,
    origin: BlockPos,
    branch_count: &IntProvider,
    horizontal: &IntProvider,
    start: &IntProvider,
    end: &IntProvider,
) -> Vec<Attach> {
    t.set_dirt_at(rng, origin.below());
    let first = 0.max(height - 1 + start.sample(rng));
    let mut second = 0.max(height - 1 + start.sample(rng));
    if second >= first {
        second += 1;
    }
    let count = branch_count.sample(rng);
    let three = count == 3;
    let two_plus = count >= 2;
    let trunk_height = if three {
        height
    } else if two_plus {
        first.max(second) + 1
    } else {
        first + 1
    };
    for i in 0..trunk_height {
        t.place_log(rng, origin.above_n(i), None);
    }
    let mut list = Vec::new();
    if three {
        list.push(Attach::new(origin.above_n(trunk_height), 0, false));
    }
    let dir = random_horizontal(rng);
    let a = cherry_branch(t, rng, height, origin, dir, first, first < trunk_height - 1, horizontal, end);
    list.push(a);
    if two_plus {
        let b = cherry_branch(t, rng, height, origin, dir.opposite(), second, second < trunk_height - 1, horizontal, end);
        list.push(b);
    }
    list
}

/// Approximation of `CherryTrunkPlacer.generateBranch`: a horizontal arm, then a vertical run.
#[allow(clippy::too_many_arguments)]
fn cherry_branch(
    t: &mut TreeCtx,
    rng: &mut JavaRandom,
    height: i32,
    origin: BlockPos,
    dir: Direction,
    offset_from_top: i32,
    middle_continues: bool,
    horizontal: &IntProvider,
    end: &IntProvider,
) -> Attach {
    let mut p = origin.above_n(offset_from_top);
    let end_y = origin.y + height - 1 + end.sample(rng);
    let len = horizontal.sample(rng) + i32::from(middle_continues);
    let axis = if matches!(dir, Direction::East | Direction::West) { "x" } else { "z" };
    for _ in 0..len {
        p = p.relative(dir);
        t.place_log(rng, p, Some(axis));
    }
    let mut y = p.y;
    while y < end_y {
        y += 1;
        t.place_log(rng, p.at_y(y), None);
    }
    Attach::new(p.at_y(y.max(p.y)).above(), 0, false)
}

pub fn can_grow_default() -> Arc<StateSet> {
    lib().tag("mangrove_logs_can_grow_through")
}
