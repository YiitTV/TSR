//! Structure sets and starts of the legacy (code-built / template) overworld structures that the bundled
//! `structures.json` does not describe: ocean ruins and woodland mansions, plus the scattered feature
//! generators (desert pyramid, jungle temple, swamp hut) invoked from `structure::generate`.

use std::sync::Arc;

use super::{
    Body, Start, TerrainGround, mansion, ocean_ruins,
    place::Ground,
    template::{BBox, JRandom},
    temples, world_seed,
};
use crate::terrain;

pub struct ExtraSet {
    pub name: &'static str,
    pub spacing: i32,
    pub separation: i32,
    pub salt: i32,
    pub triangular: bool,
    /// `(structure name, weight)`
    pub members: &'static [(&'static str, i32)],
}

pub const SETS: [ExtraSet; 2] = [
    ExtraSet { name: "ocean_ruins", spacing: 20, separation: 8, salt: 14_357_621, triangular: false, members: &[("ocean_ruin_cold", 1), ("ocean_ruin_warm", 1)] },
    ExtraSet { name: "woodland_mansions", spacing: 80, separation: 20, salt: 10_387_319, triangular: true, members: &[("mansion", 1)] },
];

const COLD_OCEAN: [&str; 6] = ["frozen_ocean", "cold_ocean", "ocean", "deep_frozen_ocean", "deep_cold_ocean", "deep_ocean"];
const WARM_OCEAN: [&str; 3] = ["lukewarm_ocean", "warm_ocean", "deep_lukewarm_ocean"];
const MANSION_BIOMES: [&str; 2] = ["dark_forest", "pale_garden"];

/// `RandomSpreadStructurePlacement.getPotentialStructureChunk`.
pub fn potential_chunk(seed: i64, s: &ExtraSet, gx: i32, gz: i32) -> (i32, i32) {
    let mut r = JRandom::large_feature_with_salt(seed, gx, gz, s.salt);
    let limit = s.spacing - s.separation;
    let mut spread = |r: &mut JRandom| if s.triangular { (r.next_int_bound(limit) + r.next_int_bound(limit)) / 2 } else { r.next_int_bound(limit) };
    let dx = spread(&mut r);
    let dz = spread(&mut r);
    (gx * s.spacing + dx, gz * s.spacing + dz)
}

fn cell_of(c: i32, spacing: i32) -> i32 {
    c.div_euclid(spacing)
}

fn biome_in(list: &[&str], x: i32, z: i32) -> bool {
    list.contains(&terrain::biome_at(x, z).name())
}

fn bounds_of(b: BBox) -> BBox {
    b
}

fn generate_member(set: &'static ExtraSet, name: &'static str, cx: i32, cz: i32) -> Option<Start> {
    let (px, pz) = (cx * 16 + 8, cz * 16 + 8);
    let ground = TerrainGround;
    let floor = |x: i32, z: i32| terrain::column(x, z).height;
    let (bbox, placed) = match name {
        "ocean_ruin_cold" | "ocean_ruin_warm" => {
            let warm = name == "ocean_ruin_warm";
            if !biome_in(if warm { &WARM_OCEAN } else { &COLD_OCEAN }, px, pz) {
                return None;
            }
            let b = ocean_ruins::generate(world_seed(), cx, cz, warm, &ground, &floor)?;
            (b.bbox, b.placed)
        }
        "mansion" => {
            if !biome_in(&MANSION_BIOMES, cx * 16 + 7, cz * 16 + 7) {
                return None;
            }
            let b = mansion::generate(world_seed(), cx, cz, &ground)?;
            (b.bbox, b.placed)
        }
        _ => return None,
    };
    Some(Start { set: set.name, structure: name, chunk: (cx, cz), bbox: bounds_of(bbox), body: Body::Blocks(placed) })
}

fn start_for(set: &'static ExtraSet, cx: i32, cz: i32) -> Option<Arc<Start>> {
    static CACHE: crate::worldgen::memo::SeededMemo<(usize, i32, i32), Option<Arc<Start>>> = crate::worldgen::memo::SeededMemo::new(512);
    CACHE.get_or_init((set as *const ExtraSet as usize, cx, cz), || {
        let mut candidates: Vec<(&'static str, i32)> = set.members.to_vec();
        if candidates.len() == 1 {
            return generate_member(set, candidates[0].0, cx, cz).map(Arc::new);
        }
        let mut rng = JRandom::large_feature_seed(world_seed(), cx, cz);
        let mut total: i32 = candidates.iter().map(|c| c.1).sum();
        while !candidates.is_empty() && total > 0 {
            let mut roll = rng.next_int_bound(total);
            let mut chosen = None;
            for (i, c) in candidates.iter().enumerate() {
                roll -= c.1;
                if roll < 0 {
                    chosen = Some(i);
                    break;
                }
            }
            let i = chosen?;
            if let Some(s) = generate_member(set, candidates[i].0, cx, cz) {
                return Some(Arc::new(s));
            }
            total -= candidates[i].1;
            candidates.remove(i);
        }
        None
    })
}

/// Starts of the extra sets whose start chunk lies within `radius` of `(cx, cz)`.
pub fn starts_near(cx: i32, cz: i32, radius: i32) -> Vec<Arc<Start>> {
    let seed = world_seed();
    let mut out = Vec::new();
    for set in &SETS {
        for gz in cell_of(cz - radius, set.spacing)..=cell_of(cz + radius, set.spacing) {
            for gx in cell_of(cx - radius, set.spacing)..=cell_of(cx + radius, set.spacing) {
                let (px, pz) = potential_chunk(seed, set, gx, gz);
                if (px - cx).abs() > radius || (pz - cz).abs() > radius {
                    continue;
                }
                if let Some(s) = start_for(set, px, pz) {
                    out.push(s);
                }
            }
        }
    }
    out
}

/// Scattered feature structures (`SinglePieceStructure`): the piece starts at the chunk's minimum corner.
pub fn scattered(kind: &str, cx: i32, cz: i32) -> Option<(BBox, super::place::Placed)> {
    let ground = TerrainGround;
    let sea = terrain::SEA_LEVEL;
    let built = match kind {
        "desert_pyramid" => temples::desert_pyramid(world_seed(), cx, cz, &ground, sea)?,
        "jungle_temple" => temples::jungle_temple(world_seed(), cx, cz, &ground, sea)?,
        "swamp_hut" => temples::swamp_hut(world_seed(), cx, cz, &ground, sea)?,
        _ => return None,
    };
    let _ = <TerrainGround as Ground>::free_height;
    Some((built.bbox, built.placed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn potential_chunks_stay_in_their_cell() {
        for set in &SETS {
            for (gx, gz) in [(0, 0), (-3, 4), (7, -9)] {
                let (x, z) = potential_chunk(77, set, gx, gz);
                assert!((0..set.spacing - set.separation).contains(&(x - gx * set.spacing)));
                assert!((0..set.spacing - set.separation).contains(&(z - gz * set.spacing)));
            }
        }
    }

    #[test]
    fn ocean_ruins_only_in_ocean_biomes_and_mansions_in_dark_forest() {
        let mut ruins = 0;
        let mut mansions = 0;
        for cz in (-400..400).step_by(20) {
            for cx in (-400..400).step_by(20) {
                for s in starts_near(cx, cz, 10).iter() {
                    match s.structure {
                        "ocean_ruin_cold" | "ocean_ruin_warm" => {
                            ruins += 1;
                            let b = terrain::biome_at(s.chunk.0 * 16 + 8, s.chunk.1 * 16 + 8);
                            assert!(b.is_ocean(), "{} in {}", s.structure, b.name());
                        }
                        "mansion" => {
                            mansions += 1;
                            let b = terrain::biome_at(s.chunk.0 * 16 + 7, s.chunk.1 * 16 + 7);
                            assert!(MANSION_BIOMES.contains(&b.name()), "mansion in {}", b.name());
                        }
                        _ => {}
                    }
                }
            }
        }
        assert!(ruins > 0, "no ocean ruins found");
        println!("ruins {ruins} mansions {mansions}");
    }
}
