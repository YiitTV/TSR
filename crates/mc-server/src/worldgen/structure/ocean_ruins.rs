//! Ocean ruins: port of vanilla `OceanRuinPieces` / `OceanRuinStructure` (cold = stone brick variants,
//! warm = sandstone variants, big ruins and clusters of small ruins), built from the `underwater_ruin/*`
//! templates with a `BlockRotProcessor` and `BlockIgnoreProcessor.STRUCTURE_AND_AIR`.
//!
//! Drowned (`drowned` data markers) are not spawned.

use super::{
    data::Processor,
    legacy::load_template,
    place::{self, Ground, Placed},
    template::{BBox, JRandom, Mirror, Rotation, pos_add, transform},
};
use crate::{blocks, wgblocks::props};

fn warm_small() -> Vec<String> {
    (1..=8).map(|i| format!("warm_{i}")).collect()
}

fn cold_small() -> Vec<String> {
    let mut v = Vec::new();
    for kind in ["brick", "cracked", "mossy"] {
        for i in 1..=8 {
            v.push(format!("{kind}_{i}"));
        }
    }
    v
}

fn warm_big() -> Vec<String> {
    (4..=7).map(|i| format!("big_warm_{i}")).collect()
}

fn cold_big() -> Vec<String> {
    let mut v = Vec::new();
    for kind in ["brick", "cracked", "mossy"] {
        for i in [1, 2, 3, 8] {
            v.push(format!("big_{kind}_{i}"));
        }
    }
    v
}

struct Piece {
    template: String,
    pos: [i32; 3],
    rot: Rotation,
    integrity: f32,
    large: bool,
}

fn pick(list: &[String], r: &mut JRandom) -> String {
    list[r.next_int_bound(list.len() as i32) as usize].clone()
}

fn add_piece(pieces: &mut Vec<Piece>, pos: [i32; 3], rot: Rotation, r: &mut JRandom, warm: bool, large: bool, integrity: f32) {
    let list = match (warm, large) {
        (true, false) => warm_small(),
        (true, true) => warm_big(),
        (false, false) => cold_small(),
        (false, true) => cold_big(),
    };
    pieces.push(Piece { template: pick(&list, r), pos, rot, integrity, large });
}

/// `Mth.nextInt(random, min, max)`.
fn next_int(r: &mut JRandom, min: i32, max: i32) -> i32 {
    if min >= max { min } else { r.next_int_bound(max - min + 1) + min }
}

fn all_positions(r: &mut JRandom, p: [i32; 3]) -> Vec<[i32; 3]> {
    let o = |dx: i32, dz: i32| [p[0] + dx, p[1], p[2] + dz];
    let mut l = Vec::new();
    l.push(o(-16 + next_int(r, 1, 8), 16 + next_int(r, 1, 7)));
    l.push(o(-16 + next_int(r, 1, 8), next_int(r, 1, 7)));
    l.push(o(-16 + next_int(r, 1, 8), -16 + next_int(r, 4, 8)));
    l.push(o(next_int(r, 1, 7), 16 + next_int(r, 1, 7)));
    l.push(o(next_int(r, 1, 7), -16 + next_int(r, 4, 6)));
    l.push(o(16 + next_int(r, 1, 7), 16 + next_int(r, 3, 8)));
    l.push(o(16 + next_int(r, 1, 7), next_int(r, 1, 7)));
    l.push(o(16 + next_int(r, 1, 7), -16 + next_int(r, 4, 8)));
    l
}

fn cluster(pieces: &mut Vec<Piece>, r: &mut JRandom, rot: Rotation, pos: [i32; 3], warm: bool) {
    let p0 = [pos[0], 90, pos[2]];
    let p1 = pos_add(transform([15, 0, 15], Mirror::None, rot, [0; 3]), p0);
    let main = BBox::from_corners(p0, p1);
    let corner = [p0[0].min(p1[0]), p0[1], p0[2].min(p1[2])];
    let mut list = all_positions(r, corner);
    let n = next_int(r, 4, 8);
    for _ in 0..n {
        if list.is_empty() {
            continue;
        }
        let k = r.next_int_bound(list.len() as i32) as usize;
        let p = list.remove(k);
        let rot1 = Rotation::random(r);
        let p4 = pos_add(transform([5, 0, 6], Mirror::None, rot1, [0; 3]), p);
        let b = BBox::from_corners(p, p4);
        if !b.intersects(&main) {
            add_piece(pieces, p, rot1, r, warm, false, 0.8);
        }
    }
}

/// `OceanRuinPiece.getHeight`: lowers the piece onto a steep sea floor.
fn adjusted_y(floor: &dyn Fn(i32, i32) -> i32, origin: [i32; 3], opposite: [i32; 3], y0: i32) -> i32 {
    let (mut lowest, mut low_count) = (512, 0);
    let k = y0 - 1;
    for z in origin[2].min(opposite[2])..=origin[2].max(opposite[2]) {
        for x in origin[0].min(opposite[0])..=origin[0].max(opposite[0]) {
            let k1 = floor(x, z);
            lowest = lowest.min(k1);
            if k1 < k - 2 {
                low_count += 1;
            }
        }
    }
    let k2 = (origin[0] - opposite[0]).abs();
    if k - lowest > 2 && low_count > k2 - 2 { lowest + 1 } else { y0 }
}

pub struct Built {
    pub bbox: BBox,
    pub placed: Placed,
    pub pieces: usize,
}

/// `floor(x, z)` is the y of the top solid block of the sea floor (`OCEAN_FLOOR_WG - 1`).
pub fn generate(seed: i64, cx: i32, cz: i32, warm: bool, ground: &dyn Ground, floor: &dyn Fn(i32, i32) -> i32) -> Option<Built> {
    let mut r = JRandom::large_feature_seed(seed, cx, cz);
    let pos = [cx * 16, 90, cz * 16];
    let rot = Rotation::random(&mut r);
    let mut pieces: Vec<Piece> = Vec::new();
    // `OceanRuinPieces.addPieces` (the structure config: cluster 0.9, large 0.3).
    let large = r.next_float() <= 0.3;
    let integrity = if large { 0.9 } else { 0.8 };
    add_piece(&mut pieces, pos, rot, &mut r, warm, large, integrity);
    if large && r.next_float() <= 0.9 {
        cluster(&mut pieces, &mut r, rot, pos, warm);
    }
    let mut placed = Placed::default();
    let mut bbox: Option<BBox> = None;
    for p in &pieces {
        let Some(t) = load_template(&format!("underwater_ruin/{}", p.template)) else { continue };
        let y0 = floor(p.pos[0], p.pos[2]) + 1;
        let opposite = pos_add(transform([t.size[0] - 1, 0, t.size[2] - 1], Mirror::None, p.rot, [0; 3]), [p.pos[0], y0, p.pos[2]]);
        let y = adjusted_y(floor, [p.pos[0], y0, p.pos[2]], opposite, y0);
        let origin = [p.pos[0], y, p.pos[2]];
        let procs = [Processor::BlockRot(p.integrity)];
        place::place_template_ext(
            &t,
            &place::Settings {
                rot: p.rot,
                mirror: Mirror::None,
                pivot: [0, 0, 0],
                origin,
                processors: &procs,
                replace_jigsaws: false,
                ignore_air: true,
                gravity: false,
            },
            &place::PlaceExt { waterlog: true },
            ground,
            &mut placed,
        );
        let tb = t.bbox(p.rot, [0; 3], origin);
        match &mut bbox {
            Some(total) => {
                total.encapsulate(tb.min);
                total.encapsulate(tb.max);
            }
            None => bbox = Some(tb),
        }
        // `chest` data markers.
        let pal = &t.palettes[0];
        for b in &t.blocks {
            let Some(entry) = pal.get(b.state) else { continue };
            if entry.name != "structure_block" || b.nbt.as_ref().and_then(|n| n.str_of("metadata")) != Some("chest") {
                continue;
            }
            let w = pos_add(transform(b.pos, Mirror::None, p.rot, [0; 3]), origin);
            let wet = (blocks::WATER..=blocks::WATER + 15).contains(&ground.existing(w[0], w[1], w[2]));
            placed.puts.push((w[0], w[1], w[2], props("chest", &[("waterlogged", if wet { "true" } else { "false" })])));
            placed.chests.push((w, if p.large { "chests/underwater_ruin_big" } else { "chests/underwater_ruin_small" }.to_owned()));
        }
    }
    Some(Built { bbox: bbox?, placed, pieces: pieces.len() })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Sea;
    impl Ground for Sea {
        fn free_height(&self, _: i32, _: i32) -> i32 {
            63
        }
        fn existing(&self, _: i32, y: i32, _: i32) -> u32 {
            if y <= 40 {
                blocks::STONE
            } else if y < 63 {
                blocks::WATER
            } else {
                blocks::AIR
            }
        }
    }

    #[test]
    fn ruins_generate_for_both_temperatures() {
        let mut chests = 0;
        let mut waterlogged = 0;
        for (i, warm) in [false, true].into_iter().enumerate() {
            for cz in 0..30 {
                let b = generate(11 + i as i64, 4, cz, warm, &Sea, &|_, _| 40).unwrap();
                assert!(!b.placed.puts.is_empty());
                assert!(b.bbox.min[1] >= 41);
                chests += b.placed.chests.len();
                waterlogged += b.placed.puts.iter().filter(|(_, y, _, state)| {
                    *y > 40 && *y < 63 && blocks::by_state(*state)
                        .is_some_and(|def| def.prop_index("waterlogged").is_some()
                            && def.with_prop(*state, "waterlogged", "true") == *state)
                }).count();
                let again = generate(11 + i as i64, 4, cz, warm, &Sea, &|_, _| 40).unwrap();
                assert_eq!(again.placed.puts, b.placed.puts);
            }
        }
        assert!(chests > 0, "no ruin chest in 60 ruins");
        assert!(waterlogged > 0, "no submerged waterlogged ruin blocks");
    }
}
