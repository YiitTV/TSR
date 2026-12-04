//! Foliage placers (`FoliagePlacer`): blob, spruce, pine, acacia, bush, fancy, jungle, mega pine,
//! dark oak, random spread (azalea / mangrove) and cherry.

use serde_json::Value;

use super::{Attach, TreeCtx};
use crate::worldgen::features::{
    core::{BlockPos, Direction},
    provider::IntProvider,
    rng::JavaRandom,
};

pub enum FoliageKind {
    Blob { height: i32 },
    Fancy { height: i32 },
    Bush { height: i32 },
    Spruce { trunk_height: IntProvider },
    Pine { height: IntProvider },
    Acacia,
    Jungle { height: i32 },
    MegaPine { crown: IntProvider },
    DarkOak,
    RandomSpread { height: IntProvider, attempts: i32 },
    Cherry { height: IntProvider, wide_hole: f32, corner_hole: f32, hanging: f32, hanging_ext: f32 },
}

pub struct Foliage {
    pub radius: IntProvider,
    pub offset: IntProvider,
    pub kind: FoliageKind,
}

impl Foliage {
    pub fn parse(v: &Value) -> Option<Foliage> {
        let ip = |k: &str| IntProvider::parse(&v[k]);
        let int = |k: &str| v[k].as_i64().unwrap_or(0) as i32;
        let fl = |k: &str| v[k].as_f64().unwrap_or(0.0) as f32;
        let ty = v["type"].as_str()?.trim_start_matches("minecraft:");
        let kind = match ty {
            "blob_foliage_placer" => FoliageKind::Blob { height: int("height") },
            "fancy_foliage_placer" => FoliageKind::Fancy { height: int("height") },
            "bush_foliage_placer" => FoliageKind::Bush { height: int("height") },
            "spruce_foliage_placer" => FoliageKind::Spruce { trunk_height: ip("trunk_height") },
            "pine_foliage_placer" => FoliageKind::Pine { height: ip("height") },
            "acacia_foliage_placer" => FoliageKind::Acacia,
            "jungle_foliage_placer" => FoliageKind::Jungle { height: int("height") },
            "mega_pine_foliage_placer" => FoliageKind::MegaPine { crown: ip("crown_height") },
            "dark_oak_foliage_placer" => FoliageKind::DarkOak,
            "random_spread_foliage_placer" => {
                FoliageKind::RandomSpread { height: ip("foliage_height"), attempts: int("leaf_placement_attempts") }
            }
            "cherry_foliage_placer" => FoliageKind::Cherry {
                height: ip("height"),
                wide_hole: fl("wide_bottom_layer_hole_chance"),
                corner_hole: fl("corner_hole_chance"),
                hanging: fl("hanging_leaves_chance"),
                hanging_ext: fl("hanging_leaves_extension_chance"),
            },
            _ => return None,
        };
        Some(Foliage { radius: ip("radius"), offset: ip("offset"), kind })
    }

    /// `FoliagePlacer.foliageHeight`.
    pub fn foliage_height(&self, rng: &mut JavaRandom, tree_height: i32) -> i32 {
        match &self.kind {
            FoliageKind::Blob { height } | FoliageKind::Fancy { height } | FoliageKind::Bush { height } => *height,
            FoliageKind::Jungle { height } => *height,
            FoliageKind::Spruce { trunk_height } => 4.max(tree_height - trunk_height.sample(rng)),
            FoliageKind::Pine { height } => height.sample(rng),
            FoliageKind::Acacia => 0,
            FoliageKind::MegaPine { crown } => crown.sample(rng),
            FoliageKind::DarkOak => 4,
            FoliageKind::RandomSpread { height, .. } => height.sample(rng),
            FoliageKind::Cherry { height, .. } => height.sample(rng),
        }
    }

    pub fn create(&self, t: &mut TreeCtx, rng: &mut JavaRandom, _max_free: i32, att: &Attach, fh: i32, fr: i32) {
        let offset = self.offset.sample(rng);
        let (pos, dt) = (att.pos, att.double_trunk);
        let ro = att.radius_offset;
        match &self.kind {
            FoliageKind::Blob { .. } | FoliageKind::Bush { .. } => {
                let bush = matches!(self.kind, FoliageKind::Bush { .. });
                let mut i = offset;
                while i >= offset - fh {
                    let j = if bush { fr + ro - 1 - i } else { 0.max(fr + ro - 1 - i / 2) };
                    self.row(t, rng, pos, j, i, dt);
                    i -= 1;
                }
            }
            FoliageKind::Fancy { .. } => {
                let mut i = offset;
                while i >= offset - fh {
                    let j = fr + if i != offset && i != offset - fh { 1 } else { 0 };
                    self.row(t, rng, pos, j, i, dt);
                    i -= 1;
                }
            }
            FoliageKind::Spruce { .. } => {
                let mut i = rng.next_int_bound(2);
                let mut j = 1;
                let mut k = 0;
                let mut l = offset;
                while l >= -fh {
                    self.row(t, rng, pos, i, l, dt);
                    if i >= j {
                        i = k;
                        k = 1;
                        j = (j + 1).min(fr + ro);
                    } else {
                        i += 1;
                    }
                    l -= 1;
                }
            }
            FoliageKind::Pine { .. } => {
                let mut i = 0;
                let mut j = offset;
                while j >= offset - fh {
                    self.row(t, rng, pos, i, j, dt);
                    if i >= 1 && j == offset - fh + 1 {
                        i -= 1;
                    } else if i < fr + ro {
                        i += 1;
                    }
                    j -= 1;
                }
            }
            FoliageKind::Acacia => {
                let p = pos.above_n(offset);
                self.row(t, rng, p, fr + ro, -1 - fh, dt);
                self.row(t, rng, p, fr - 1, -fh, dt);
                self.row(t, rng, p, fr + ro - 1, 0, dt);
            }
            FoliageKind::Jungle { height } => {
                let i = if dt { *height } else { 1 + rng.next_int_bound(2) };
                let mut j = offset;
                while j >= offset - i {
                    let k = fr + ro + 1 - j;
                    self.row(t, rng, pos, k, j, dt);
                    j -= 1;
                }
            }
            FoliageKind::MegaPine { .. } => {
                let mut i = 0;
                let mut j = pos.y - fh + offset;
                while j <= pos.y + offset {
                    let k = pos.y - j;
                    let l = fr + ro + ((k as f32 / fh as f32) * 3.5).floor() as i32;
                    let i1 = if k > 0 && l == i && (j & 1) == 0 { l + 1 } else { l };
                    self.row(t, rng, BlockPos::new(pos.x, j, pos.z), i1, 0, dt);
                    i = l;
                    j += 1;
                }
            }
            FoliageKind::DarkOak => {
                let p = pos.above_n(offset);
                if dt {
                    self.row(t, rng, p, fr + 2, -1, dt);
                    self.row(t, rng, p, fr + 3, 0, dt);
                    self.row(t, rng, p, fr + 2, 1, dt);
                    if rng.next_boolean() {
                        self.row(t, rng, p, fr, 2, dt);
                    }
                } else {
                    self.row(t, rng, p, fr + 2, -1, dt);
                    self.row(t, rng, p, fr + 1, 0, dt);
                }
            }
            FoliageKind::RandomSpread { attempts, .. } => {
                let (r, h) = (fr.max(1), fh.max(1));
                for _ in 0..*attempts {
                    let dx = rng.next_int_bound(r) - rng.next_int_bound(r);
                    let dy = rng.next_int_bound(h) - rng.next_int_bound(h);
                    let dz = rng.next_int_bound(r) - rng.next_int_bound(r);
                    t.try_place_leaf(rng, pos.offset(dx, dy, dz));
                }
            }
            FoliageKind::Cherry { hanging, hanging_ext, .. } => {
                let p = pos.above_n(offset);
                let i = fr + ro - 1;
                self.row(t, rng, p, i - 2, fh - 3, dt);
                self.row(t, rng, p, i - 1, fh - 4, dt);
                let mut j = fh - 5;
                while j >= 0 {
                    self.row(t, rng, p, i, j, dt);
                    j -= 1;
                }
                self.row_hanging(t, rng, p, i, -1, dt, *hanging, *hanging_ext);
                self.row_hanging(t, rng, p, i - 1, -2, dt, *hanging, *hanging_ext);
            }
        }
    }

    /// `FoliagePlacer.shouldSkipLocation`.
    fn skip(&self, rng: &mut JavaRandom, dx: i32, y: i32, dz: i32, r: i32, dt: bool) -> bool {
        match &self.kind {
            FoliageKind::Blob { .. } => dx == r && dz == r && (rng.next_int_bound(2) == 0 || y == 0),
            FoliageKind::Bush { .. } => dx == r && dz == r && rng.next_int_bound(2) == 0,
            FoliageKind::Fancy { .. } => {
                let (a, b) = (dx as f32 + 0.5, dz as f32 + 0.5);
                a * a + b * b > (r * r) as f32
            }
            FoliageKind::Spruce { .. } | FoliageKind::Pine { .. } => dx == r && dz == r && r > 0,
            FoliageKind::Acacia => {
                if y == 0 {
                    (dx > 1 || dz > 1) && dx != 0 && dz != 0
                } else {
                    dx == r && dz == r && r > 0
                }
            }
            FoliageKind::Jungle { .. } | FoliageKind::MegaPine { .. } => {
                if dx + dz >= 7 { true } else { dx * dx + dz * dz > r * r }
            }
            FoliageKind::DarkOak => {
                if y == -1 && !dt {
                    dx == r && dz == r
                } else if y == 1 {
                    dx + dz > r * 2 - 2
                } else {
                    false
                }
            }
            FoliageKind::RandomSpread { .. } => false,
            FoliageKind::Cherry { wide_hole, corner_hole, .. } => {
                // Approximation of the cherry hole pattern.
                if y == -1 && (dx == r || dz == r) && rng.next_float() < *wide_hole {
                    return true;
                }
                let corner = dx == r && dz == r;
                if r > 2 {
                    corner || (dx + dz > r * 2 - 2 && rng.next_float() < *corner_hole)
                } else {
                    corner && rng.next_float() < *corner_hole
                }
            }
        }
    }

    /// `placeLeavesRow`.
    fn row(&self, t: &mut TreeCtx, rng: &mut JavaRandom, pos: BlockPos, range: i32, y: i32, dt: bool) {
        let i = i32::from(dt);
        for dx in -range..=range + i {
            for dz in -range..=range + i {
                let (a, b) = if dt {
                    ((dx.abs()).min((dx - 1).abs()), (dz.abs()).min((dz - 1).abs()))
                } else {
                    (dx.abs(), dz.abs())
                };
                if !self.skip(rng, a, y, b, range, dt) {
                    t.try_place_leaf(rng, pos.offset(dx, y, dz));
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn row_hanging(
        &self,
        t: &mut TreeCtx,
        rng: &mut JavaRandom,
        pos: BlockPos,
        range: i32,
        y: i32,
        dt: bool,
        chance: f32,
        ext: f32,
    ) {
        self.row(t, rng, pos, range, y, dt);
        let i = i32::from(dt);
        let base = pos.at_y(pos.y + y - 1);
        for d in Direction::HORIZONTAL {
            let cw = d.clockwise();
            let len = if matches!(cw, Direction::East | Direction::West) { range + i } else { range };
            let start = if matches!(d, Direction::East | Direction::South) { range + i } else { range };
            let edge = base.relative_n(d, start + 1);
            for k in -len..=len {
                let leaf_pos = edge.relative_n(cw, k);
                // Only edge leaves of the row above hang.
                if t.is_foliage(leaf_pos.above()) && rng.next_float() < chance {
                    if t.try_place_leaf(rng, leaf_pos) && rng.next_float() < ext {
                        t.try_place_leaf(rng, leaf_pos.below());
                    }
                }
            }
        }
    }
}
