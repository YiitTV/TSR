//! Structures of the Nether: bastion remnants (placed through `nether_fortress::complex_at`,
//! which decides fortress vs bastion per region exactly like the vanilla `nether_complexes`
//! structure set) and nether ruined portals (`ruined_portals` set).
//!
//! The jigsaw / portal code is the same as in the Overworld; only the [`NetherEnv`] differs.
//! Blocks are bucketed per chunk (chunk borders are consistent by construction) and written by
//! [`apply_to_chunk`] from `nether.rs`.

use std::{collections::HashMap, sync::Arc};

use super::{
    Body, START_RADIUS, Start, data,
    env::NetherEnv,
    jigsaw::Piece,
    place::{self, Placed},
    portal,
    template::{BBox, JRandom},
};
use crate::{blocks, loot::LootKind, mobs::MobKind, nether_fortress, worldgen::memo::SeededMemo};

const NETHER_HEIGHT: i32 = 256;

fn cell(chunk: i32, spacing: i32) -> i32 {
    chunk.div_euclid(spacing)
}

fn start_bastion(cx: i32, cz: i32) -> Option<Arc<Start>> {
    static CACHE: SeededMemo<(i32, i32), Option<Arc<Start>>> = SeededMemo::new(256);
    CACHE.get_or_init((cx, cz), || {
        let set = data::set("nether_complexes")?;
        let def = data::data().structures.get("bastion_remnant")?;
        let (bbox, placed) = super::jigsaw_start_env(&NetherEnv, def, cx, cz)?;
        Some(Arc::new(Start { set: set.name.as_str(), structure: def.name.as_str(), chunk: (cx, cz), bbox, body: Body::Blocks(placed) }))
    })
}

fn start_portal(cx: i32, cz: i32) -> Option<Arc<Start>> {
    static CACHE: SeededMemo<(i32, i32), Option<Arc<Start>>> = SeededMemo::new(256);
    CACHE.get_or_init((cx, cz), || {
        let set = data::set("ruined_portals")?;
        let def = data::data().structures.get("ruined_portal_nether")?;
        let (bbox, placed, _) = portal::start(&NetherEnv, def, super::world_seed(), cx, cz)?;
        Some(Arc::new(Start { set: set.name.as_str(), structure: def.name.as_str(), chunk: (cx, cz), bbox, body: Body::Blocks(placed) }))
    })
}

/// Every Nether structure start whose start chunk lies within `radius` chunks of `(cx, cz)`.
pub fn starts_near(cx: i32, cz: i32, radius: i32) -> Arc<Vec<Arc<Start>>> {
    type Window = Arc<Vec<Arc<Start>>>;
    static CACHE: SeededMemo<(i32, i32, i32), Window> = SeededMemo::new(512);
    CACHE.get_or_init((cx, cz, radius), || {
        let mut out = Vec::new();
        if let Some(set) = data::set("nether_complexes") {
            let sp = set.placement.spacing;
            for gz in cell(cz - radius, sp)..=cell(cz + radius, sp) {
                for gx in cell(cx - radius, sp)..=cell(cx + radius, sp) {
                    if let Some((nether_fortress::Complex::Bastion, px, pz)) = nether_fortress::complex_at(gx, gz) {
                        if (px - cx).abs() <= radius && (pz - cz).abs() <= radius {
                            out.extend(start_bastion(px, pz));
                        }
                    }
                }
            }
        }
        if let Some(set) = data::set("ruined_portals") {
            let p = &set.placement;
            for gz in cell(cz - radius, p.spacing)..=cell(cz + radius, p.spacing) {
                for gx in cell(cx - radius, p.spacing)..=cell(cx + radius, p.spacing) {
                    let (px, pz) = super::potential_chunk(super::world_seed(), p, gx, gz);
                    if (px - cx).abs() <= radius && (pz - cz).abs() <= radius && super::is_start_chunk(super::world_seed(), p, px, pz) {
                        out.extend(start_portal(px, pz));
                    }
                }
            }
        }
        Arc::new(out)
    })
}

// ---------------------------------------------------------------- clipping

struct Clipped {
    chunks: HashMap<(i32, i32), Vec<(u8, u8, i16, u16)>>,
    chests: HashMap<[i32; 3], LootKind>,
    mobs: Vec<(MobKind, [f64; 3])>,
}

fn mob_kind(id: &str) -> Option<MobKind> {
    match id {
        "piglin" | "piglin_brute" => Some(MobKind::Piglin),
        "hoglin" => Some(MobKind::Hoglin),
        _ => None,
    }
}

fn clipped(start: &Arc<Start>) -> Arc<Clipped> {
    static CACHE: SeededMemo<(&'static str, i32, i32), Arc<Clipped>> = SeededMemo::new(128);
    CACHE.get_or_init((start.structure, start.chunk.0, start.chunk.1), || {
        let mut c = Clipped { chunks: HashMap::new(), chests: HashMap::new(), mobs: Vec::new() };
        if let Body::Blocks(p) = &start.body {
            for &(x, y, z, state) in &p.puts {
                if !(0..NETHER_HEIGHT).contains(&y) {
                    continue;
                }
                c.chunks.entry((x.div_euclid(16), z.div_euclid(16))).or_default().push((
                    x.rem_euclid(16) as u8,
                    z.rem_euclid(16) as u8,
                    y as i16,
                    state as u16,
                ));
            }
            for (pos, table) in &p.chests {
                c.chests.insert(*pos, place::loot_kind(table));
            }
            c.mobs = p.mobs.iter().filter_map(|(id, at)| Some((mob_kind(id)?, *at))).collect();
        }
        Arc::new(c)
    })
}

/// Writes the Nether structures overlapping chunk `(chunk_x, chunk_z)` into its block data
/// (`index = (y << 8) | (z << 4) | x`).
pub fn apply_to_chunk(data: &mut [u16], chunk_x: i32, chunk_z: i32) {
    let (x0, z0) = (chunk_x * 16, chunk_z * 16);
    for start in starts_near(chunk_x, chunk_z, START_RADIUS).iter() {
        if !start.bbox.intersects_xz(x0, z0, x0 + 15, z0 + 15) {
            continue;
        }
        if let Some(puts) = clipped(start).chunks.get(&(chunk_x, chunk_z)) {
            for &(lx, lz, y, state) in puts {
                data[((y as usize) << 8) | (usize::from(lz) << 4) | usize::from(lx)] = state;
            }
        }
    }
}

/// Loot kind of the generated chest at a Nether position.
pub fn nether_chest_at(x: i32, y: i32, z: i32) -> Option<LootKind> {
    let (cx, cz) = (x.div_euclid(16), z.div_euclid(16));
    for start in starts_near(cx, cz, START_RADIUS).iter() {
        if !start.bbox.contains([x, y, z]) {
            continue;
        }
        if let Some(kind) = clipped(start).chests.get(&[x, y, z]) {
            return Some(*kind);
        }
    }
    None
}

/// Bastions within `range` blocks of `(x, z)` with the mobs they hold: `(start chunk, mobs)`.
pub fn bastion_mobs_near(x: f64, z: f64, range: f64) -> Vec<((i32, i32), Vec<(MobKind, [f64; 3])>)> {
    let (cx, cz) = ((x.floor() as i32).div_euclid(16), (z.floor() as i32).div_euclid(16));
    let mut out = Vec::new();
    for start in starts_near(cx, cz, START_RADIUS).iter() {
        if start.structure != "bastion_remnant" {
            continue;
        }
        let b = &start.bbox;
        if x < f64::from(b.min[0]) - range || x > f64::from(b.max[0]) + range || z < f64::from(b.min[2]) - range || z > f64::from(b.max[2]) + range {
            continue;
        }
        out.push((start.chunk, clipped(start).mobs.clone()));
    }
    out
}

// ---------------------------------------------------------------- bastion mobs

fn element_template(e: &data::Element) -> Option<&str> {
    match e {
        data::Element::Single { template, .. } => Some(template.as_str()),
        data::Element::List { elements, .. } => elements.first().and_then(|e| element_template(e)),
        _ => None,
    }
}

/// Finds a standing spot (air above a solid block) near the middle of a piece.
fn floor_spot(states: &HashMap<(i32, i32, i32), u32>, b: &BBox, skip: usize) -> Option<[f64; 3]> {
    let c = b.center();
    let mut found = 0;
    for r in 0..=6_i32 {
        for dz in -r..=r {
            for dx in -r..=r {
                if dx.abs().max(dz.abs()) != r {
                    continue;
                }
                let (x, z) = (c[0] + dx, c[2] + dz);
                for y in b.min[1] + 1..b.max[1] - 1 {
                    let at = |yy: i32| states.get(&(x, yy, z)).copied().unwrap_or(blocks::AIR);
                    if at(y) == blocks::AIR && at(y + 1) == blocks::AIR && blocks::is_solid(at(y - 1)) {
                        if found == skip {
                            return Some([f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5]);
                        }
                        found += 1;
                        break;
                    }
                }
            }
        }
    }
    None
}

/// Adds the mobs the vanilla bastion holds beyond the few stored in its templates: hoglins in
/// the stables and piglins in the housing units, treasure rooms and bridge heads.
pub fn add_bastion_mobs(pieces: &[Piece], placed: &mut Placed, cx: i32, cz: i32) {
    let mut rng = JRandom::large_feature_seed(super::world_seed() ^ 0x4241_5354, cx, cz);
    let states: HashMap<(i32, i32, i32), u32> = placed.puts.iter().map(|&(x, y, z, s)| ((x, y, z), s)).collect();
    for piece in pieces {
        let Some(name) = element_template(&piece.element) else { continue };
        let (hoglins, piglins) = if name.contains("hoglin_stable") && name.contains("stables") {
            (1 + rng.next_int_bound(2) as usize, 0)
        } else if name.contains("units/stages/stage_") || name.contains("treasure/bases/centers") || name.contains("bridge/starting_pieces") {
            (0, usize::from(rng.next_float() < 0.6))
        } else {
            (0, 0)
        };
        for i in 0..hoglins {
            if let Some(at) = floor_spot(&states, &piece.bbox, i) {
                placed.mobs.push(("hoglin", at));
            }
        }
        for i in 0..piglins {
            if let Some(at) = floor_spot(&states, &piece.bbox, i + 2) {
                placed.mobs.push(("piglin", at));
            }
        }
    }
}

/// Exposes the template name of a piece (tests, diagnostics).
pub fn piece_template(piece: &Piece) -> Option<String> {
    element_template(&piece.element).map(str::to_owned)
}
