//! Turns template pieces into block placements (processors, jigsaw replacement, projection).

use super::{
    data::{Element, Processor, run_processors},
    jigsaw::Piece,
    nbt::Nbt,
    template::{self, JRandom, Mirror, Rotation, Template, pos_add, transform, transform_state},
};
use crate::blocks;

/// Terrain model used while placing.
pub trait Ground {
    /// First free y above the surface (`WORLD_SURFACE_WG`).
    fn free_height(&self, x: i32, z: i32) -> i32;
    /// Approximate terrain state at a position (stone / water / air) for rule location predicates.
    fn existing(&self, x: i32, y: i32, z: i32) -> u32;
}

#[derive(Default, Debug)]
pub struct Placed {
    pub puts: Vec<(i32, i32, i32, u32)>,
    /// Block entities with a loot table: `(pos, loot table id)`.
    pub chests: Vec<([i32; 3], String)>,
    pub villagers: Vec<[f64; 3]>,
}

pub struct Settings<'a> {
    pub rot: Rotation,
    pub mirror: Mirror,
    pub pivot: [i32; 3],
    pub origin: [i32; 3],
    pub processors: &'a [Processor],
    pub replace_jigsaws: bool,
    pub ignore_air: bool,
    /// `GravityProcessor(WORLD_SURFACE_WG, -1)` of terrain matching pieces.
    pub gravity: bool,
}

pub fn place_template(t: &Template, s: &Settings, ground: &dyn Ground, out: &mut Placed) {
    let mut rng = JRandom::new(i64::from(s.origin[0]).wrapping_mul(31).wrapping_add(i64::from(s.origin[2])).wrapping_mul(31) ^ i64::from(s.origin[1]));
    let palette = &t.palettes[if t.palettes.len() > 1 { rng.next_int_bound(t.palettes.len() as i32) as usize } else { 0 }];
    // Resolve the palette once.
    let states: Vec<Option<u32>> = palette
        .iter()
        .map(|e| template::state_of(&e.name, &e.props).map(|st| transform_state(st, s.rot, s.mirror)))
        .collect();
    let existing = |p: [i32; 3]| ground.existing(p[0], p[1], p[2]);
    for b in &t.blocks {
        let Some(entry) = palette.get(b.state) else { continue };
        let Some(mut state) = states[b.state] else { continue };
        match entry.name.as_str() {
            "structure_block" | "structure_void" => continue,
            "jigsaw" => {
                if !s.replace_jigsaws {
                    continue;
                }
                let Some(fin) = b.nbt.as_ref().and_then(|n| n.str_of("final_state")) else { continue };
                if fin.ends_with("structure_void") {
                    continue;
                }
                match template::parse_state(fin) {
                    Some(f) => state = f,
                    None => continue,
                }
            }
            _ => {}
        }
        if s.ignore_air && state == blocks::AIR {
            continue;
        }
        let rel = transform(b.pos, s.mirror, s.rot, s.pivot);
        let mut world = pos_add(rel, s.origin);
        let Some(processed) = run_processors(s.processors, state, world, &existing) else { continue };
        if s.gravity {
            world[1] = ground.free_height(world[0], world[2]) - 1 + b.pos[1];
        }
        out.puts.push((world[0], world[1], world[2], processed));
        if let Some(Nbt::String(table)) = b.nbt.as_ref().and_then(|n| n.get("LootTable")) {
            out.chests.push((world, table.clone()));
        }
    }
    for e in &t.entities {
        if e.nbt.str_of("id") == Some("minecraft:villager") {
            let (x, y, z) = (e.pos[0], e.pos[1], e.pos[2]);
            let (rx, rz) = match s.rot {
                Rotation::None => (x, z),
                Rotation::Cw90 => (1.0 - z, x),
                Rotation::Cw180 => (1.0 - x, 1.0 - z),
                Rotation::Ccw90 => (z, 1.0 - x),
            };
            out.villagers.push([rx + f64::from(s.origin[0]), y + f64::from(s.origin[1]), rz + f64::from(s.origin[2])]);
        }
    }
}

pub fn place_element(el: &Element, piece: &Piece, ground: &dyn Ground, out: &mut Placed) {
    match el {
        Element::Single { template: name, processors, rigid } => {
            let Some(t) = template::load(name) else { return };
            place_template(
                &t,
                &Settings {
                    rot: piece.rot,
                    mirror: Mirror::None,
                    pivot: [0, 0, 0],
                    origin: piece.pos,
                    processors,
                    replace_jigsaws: true,
                    ignore_air: false,
                    gravity: !rigid,
                },
                ground,
                out,
            );
        }
        Element::List { elements, .. } => {
            for e in elements {
                place_element(e, piece, ground, out);
            }
        }
        Element::Empty => {}
    }
}

pub fn place_piece(piece: &Piece, ground: &dyn Ground, out: &mut Placed) {
    place_element(&piece.element, piece, ground, out);
}

/// Maps a vanilla loot table id to the closest loot table the server implements.
pub fn loot_kind(table: &str) -> crate::loot::LootKind {
    use crate::loot::LootKind;
    let t = table.strip_prefix("minecraft:").unwrap_or(table);
    if t.contains("smith") || t.contains("armorer") || t.contains("weaponsmith") || t.contains("toolsmith") {
        LootKind::VillageSmith
    } else if t.contains("cartographer") || t.contains("library") || t.contains("map") {
        LootKind::VillageLibrary
    } else if t.contains("treasure") || t.contains("temple") || t.contains("pyramid") {
        LootKind::DesertTemple
    } else if t.contains("mineshaft") || t.contains("dungeon") {
        LootKind::Dungeon
    } else {
        LootKind::VillageHouse
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Flat;
    impl Ground for Flat {
        fn free_height(&self, _: i32, _: i32) -> i32 {
            70
        }
        fn existing(&self, _: i32, y: i32, _: i32) -> u32 {
            if y < 70 { blocks::STONE } else { blocks::AIR }
        }
    }

    #[test]
    fn house_places_blocks_and_chest_loot() {
        let t = template::load("village/plains/houses/plains_small_house_1").unwrap();
        let mut out = Placed::default();
        place_template(
            &t,
            &Settings {
                rot: Rotation::Cw90,
                mirror: Mirror::None,
                pivot: [0, 0, 0],
                origin: [100, 70, 100],
                processors: &[],
                replace_jigsaws: true,
                ignore_air: false,
                gravity: false,
            },
            &Flat,
            &mut out,
        );
        assert!(out.puts.len() > 100);
        assert!(out.puts.iter().all(|p| p.1 >= 70 && p.1 < 70 + t.size[1]));
        let any_chest_house = ["village/plains/houses/plains_armorer_house_1", "village/plains/houses/plains_weaponsmith_1"]
            .iter()
            .filter_map(|n| template::load(n))
            .any(|t| t.blocks.iter().any(|b| b.nbt.as_ref().is_some_and(|n| n.get("LootTable").is_some())));
        assert!(any_chest_house);
    }
}
