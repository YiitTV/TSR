//! Vanilla `JigsawPlacement` assembly: start pool, connections, depth, collision and
//! terrain-matching projection. Terrain access is injected so the code is reusable by other
//! dimensions (bastions, ancient cities).

use std::{
    collections::{HashMap, VecDeque},
    sync::Arc,
};

use super::{
    data::{self, Element, Pool},
    template::{BBox, JRandom, Jigsaw, Rotation, dir_step, pos_add},
};

#[derive(Clone, Debug)]
pub struct Piece {
    pub element: Arc<Element>,
    pub pos: [i32; 3],
    pub rot: Rotation,
    pub bbox: BBox,
    pub ground_delta: i32,
    pub rigid: bool,
}

pub struct Params<'a> {
    pub start_pool: &'a str,
    pub max_depth: i32,
    pub expansion_hack: bool,
    /// Project the start to the surface height (otherwise `start_pos[1]` is used).
    pub project_start: bool,
    pub max_distance: i32,
    /// `(chunk min x, start y, chunk min z)`.
    pub start_pos: [i32; 3],
    pub min_y: i32,
    pub max_y: i32,
}

/// Optional features of `JigsawStructure` beyond the basic assembly.
#[derive(Default, Clone)]
pub struct Ext<'a> {
    /// Resolved pool aliases (`alias -> target`, names without namespace).
    pub aliases: Option<&'a HashMap<String, String>>,
    /// `start_jigsaw_name`: the start piece is positioned so this jigsaw sits at `start_pos`.
    pub start_jigsaw: Option<&'a str>,
    /// Vertical part of `max_distance_from_center` (blocks above / below the start).
    pub vertical: Option<i32>,
    /// `dimension_padding`: blocks kept free at the bottom / top of the world.
    pub pad_bottom: i32,
    pub pad_top: i32,
    /// `start_height: uniform(min, max)`: sampled with the start random before the rotation, and
    /// used instead of `start_pos[1]`.
    pub uniform_height: Option<(i32, i32)>,
}

fn lookup_pool(ext: &Ext, name: &str) -> Option<&'static Pool> {
    let name = strip(name);
    let name = ext.aliases.and_then(|a| a.get(name)).map_or(name, String::as_str);
    data::pool(name)
}

/// The free volume: an outer box minus carved boxes.
struct Free {
    region: BBox,
    holes: Vec<BBox>,
}

impl Free {
    fn fits(&self, b: &BBox) -> bool {
        self.region.contains(b.min) && self.region.contains(b.max) && !self.holes.iter().any(|h| h.intersects(b))
    }
}

fn opposite(d: usize) -> usize {
    match d {
        0..=3 => (d + 2) % 4,
        4 => 5,
        _ => 4,
    }
}

fn can_attach(src: &Jigsaw, dst: &Jigsaw) -> bool {
    src.front == opposite(dst.front) && (src.rollable || src.top == dst.top) && src.target == dst.name
}

fn strip(s: &str) -> &str {
    s.strip_prefix("minecraft:").unwrap_or(s)
}

/// Assembles a jigsaw structure. `free_height(x, z)` is the first free y above the surface
/// (`WORLD_SURFACE_WG`); `accept(x, y, z)` validates the start (biome check) before children are placed.
pub fn assemble(
    p: &Params,
    seed: i64,
    chunk_x: i32,
    chunk_z: i32,
    free_height: &dyn Fn(i32, i32) -> i32,
    accept: &dyn Fn(i32, i32, i32) -> bool,
) -> Option<Vec<Piece>> {
    assemble_ext(p, &Ext::default(), seed, chunk_x, chunk_z, free_height, accept)
}

/// [`assemble`] with pool aliases, a named start jigsaw, a vertical distance limit, dimension
/// padding and a sampled start height.
pub fn assemble_ext(
    p: &Params,
    ext: &Ext,
    seed: i64,
    chunk_x: i32,
    chunk_z: i32,
    free_height: &dyn Fn(i32, i32) -> i32,
    accept: &dyn Fn(i32, i32, i32) -> bool,
) -> Option<Vec<Piece>> {
    let mut rng = JRandom::large_feature_seed(seed, chunk_x, chunk_z);
    let mut start_pos = p.start_pos;
    if let Some((lo, hi)) = ext.uniform_height {
        start_pos[1] = if lo > hi { lo } else { rng.between(lo, hi) };
    }
    let rot = Rotation::random(&mut rng);
    let pool = lookup_pool(ext, p.start_pool)?;
    let element = pool.random_element(&mut rng)?;
    if element.is_empty() {
        return None;
    }
    // The piece origin; with a start jigsaw the named jigsaw sits at the start position.
    let mut origin = start_pos;
    if let Some(name) = ext.start_jigsaw {
        let jig = element.shuffled_jigsaws(rot, [0, 0, 0], &mut rng).into_iter().find(|j| strip(&j.name) == strip(name))?;
        origin = [start_pos[0] - jig.pos[0], start_pos[1] - jig.pos[1], start_pos[2] - jig.pos[2]];
    }
    let mut bbox = element.bbox(rot, origin);
    let (cx, cz) = ((bbox.min[0] + bbox.max[0]) / 2, (bbox.min[2] + bbox.max[2]) / 2);
    let y = if p.project_start { start_pos[1] + free_height(cx, cz) } else { origin[1] };
    let dy = y - (bbox.min[1] + 1);
    bbox = bbox.moved([0, dy, 0]);
    let start = Piece {
        rigid: element.rigid(),
        element,
        pos: [origin[0], origin[1] + dy, origin[2]],
        rot,
        bbox,
        ground_delta: 1,
    };
    if !accept(cx, y, cz) {
        return None;
    }
    let mut pieces = vec![start];
    if p.max_depth > 0 {
        let md = p.max_distance;
        let (mut lo, mut hi) = (p.min_y + ext.pad_bottom, p.max_y - ext.pad_top);
        if let Some(v) = ext.vertical {
            lo = lo.max(bbox.min[1] - v);
            hi = hi.min(bbox.min[1] + v);
        }
        let region = BBox { min: [cx - md, lo, cz - md], max: [cx + md, hi, cz + md] };
        let mut frees = vec![Free { region, holes: vec![bbox] }];
        // (piece index, free index, depth)
        let mut queue: VecDeque<(usize, usize, i32)> = VecDeque::new();
        queue.push_back((0, 0, 0));
        while let Some((index, free_index, depth)) = queue.pop_front() {
            place_children(p, ext, index, free_index, depth, &mut pieces, &mut frees, &mut queue, &mut rng, free_height);
        }
    }
    Some(pieces)
}

#[allow(clippy::too_many_arguments)]
fn place_children(
    p: &Params,
    ext: &Ext,
    index: usize,
    free_index: usize,
    depth: i32,
    pieces: &mut Vec<Piece>,
    frees: &mut Vec<Free>,
    queue: &mut VecDeque<(usize, usize, i32)>,
    rng: &mut JRandom,
    free_height: &dyn Fn(i32, i32) -> i32,
) {
    let source = pieces[index].clone();
    let source_rigid = source.rigid;
    let source_bb = source.bbox;
    let source_min_y = source_bb.min[1];
    let mut inner: Option<usize> = None;
    for jig in source.element.shuffled_jigsaws(source.rot, source.pos, rng) {
        let step = dir_step(jig.front);
        let target_pos = pos_add(jig.pos, step);
        let jig_rel_y = jig.pos[1] - source_min_y;
        let mut surface_y = -1;
        let Some(pool) = lookup_pool(ext, &jig.pool) else { continue };
        let Some(fallback) = data::pool(&pool.fallback) else { continue };
        let target_free = if source_bb.contains(target_pos) {
            *inner.get_or_insert_with(|| {
                frees.push(Free { region: source_bb, holes: Vec::new() });
                frees.len() - 1
            })
        } else {
            free_index
        };
        let mut candidates: Vec<Arc<Element>> = Vec::new();
        if depth != p.max_depth {
            candidates.extend(pool.shuffled(rng));
        }
        candidates.extend(fallback.shuffled(rng));
        'cands: for cand in candidates {
            if cand.is_empty() {
                break;
            }
            for cand_rot in Rotation::shuffled(rng) {
                let cand_jigs = cand.shuffled_jigsaws(cand_rot, [0, 0, 0], rng);
                let cand_bb0 = cand.bbox(cand_rot, [0, 0, 0]);
                let expand_to = if p.expansion_hack && cand_bb0.span(1) <= 16 {
                    cand_jigs
                        .iter()
                        .map(|j| {
                            if !cand_bb0.contains(pos_add(j.pos, dir_step(j.front))) {
                                return 0;
                            }
                            let a = lookup_pool(ext, &j.pool);
                            let b = a.and_then(|a| data::pool(&a.fallback));
                            a.map_or(0, |a| a.max_size()).max(b.map_or(0, |b| b.max_size()))
                        })
                        .max()
                        .unwrap_or(0)
                } else {
                    0
                };
                for cj in &cand_jigs {
                    if !can_attach(&jig, cj) {
                        continue;
                    }
                    let delta = [target_pos[0] - cj.pos[0], target_pos[1] - cj.pos[1], target_pos[2] - cj.pos[2]];
                    let cand_bb = cand.bbox(cand_rot, delta);
                    let cand_rigid = cand.rigid();
                    let k1 = jig_rel_y - cj.pos[1] + step[1];
                    let new_piece_y = if source_rigid && cand_rigid {
                        source_min_y + k1
                    } else {
                        if surface_y == -1 {
                            surface_y = free_height(jig.pos[0], jig.pos[2]);
                        }
                        surface_y - cj.pos[1]
                    };
                    let dy = new_piece_y - cand_bb.min[1];
                    let mut moved = cand_bb.moved([0, dy, 0]);
                    let moved_delta = [delta[0], delta[1] + dy, delta[2]];
                    if expand_to > 0 {
                        let h = (expand_to + 1).max(moved.span(1));
                        moved.encapsulate([moved.min[0], moved.min[1] + h, moved.min[2]]);
                    }
                    if !frees[target_free].fits(&moved) {
                        continue;
                    }
                    frees[target_free].holes.push(moved);
                    let new_ground = if cand_rigid { source.ground_delta - k1 } else { 1 };
                    pieces.push(Piece {
                        element: cand.clone(),
                        pos: moved_delta,
                        rot: cand_rot,
                        bbox: moved,
                        ground_delta: new_ground,
                        rigid: cand_rigid,
                    });
                    if depth + 1 <= p.max_depth {
                        queue.push_back((pieces.len() - 1, target_free, depth + 1));
                    }
                    break 'cands;
                }
            }
        }
        let _ = strip;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(_x: i32, _z: i32) -> i32 {
        70
    }

    #[test]
    fn plains_village_assembles_deterministically() {
        let params = Params {
            start_pool: "village/plains/town_centers",
            max_depth: 6,
            expansion_hack: true,
            project_start: true,
            max_distance: 80,
            start_pos: [160, 0, -320],
            min_y: -64,
            max_y: 320,
        };
        let a = assemble(&params, 12345, 10, -20, &flat, &|_, _, _| true).unwrap();
        let b = assemble(&params, 12345, 10, -20, &flat, &|_, _, _| true).unwrap();
        assert!(a.len() > 5, "only {} pieces", a.len());
        assert_eq!(a.len(), b.len());
        for (x, y) in a.iter().zip(&b) {
            assert_eq!(x.bbox, y.bbox);
            assert_eq!(x.pos, y.pos);
        }
        // No two pieces overlap (outside the intended connection of the carved start box).
        for i in 0..a.len() {
            for j in i + 1..a.len() {
                let (p, q) = (&a[i].bbox, &a[j].bbox);
                // Pieces attached to a jigsaw that points into their parent may sit inside it.
                let nested = p.contains(q.min) && p.contains(q.max) || q.contains(p.min) && q.contains(p.max);
                assert!(!p.intersects(q) || nested, "pieces {i} and {j} overlap");
            }
        }
        let center = a[0].bbox;
        for piece in &a {
            assert!((piece.bbox.min[0] - center.min[0]).abs() <= 100 + 32);
        }
    }
}
