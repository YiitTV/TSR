//! Turns template pieces into block placements (processors, jigsaw replacement, projection).

use super::{
    data::{Adapt, Element, ProcCtx, Processor, finalize_capped, gravity_offset, run_processors_ctx},
    jigsaw::Piece,
    nbt::Nbt,
    template::{self, BBox, JRandom, Mirror, Rotation, Template, pos_add, transform, transform_state},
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
    /// Mobs generated with the structure: `(kind, feet position)` (witch, vindicator, ...).
    pub mobs: Vec<(&'static str, [f64; 3])>,
    /// Terrain adaptation boxes (`bury`, `encapsulate`, `beard_box`) applied to the chunk terrain.
    pub adapt: Vec<(BBox, Adapt)>,
    /// Blocks that only replace existing non-air terrain (sculk patches).
    pub soft: Vec<(i32, i32, i32, u32)>,
}

/// Extra placement options (`liquid_settings`).
#[derive(Clone, Copy, Debug, Default)]
pub struct PlaceExt {
    /// Waterlog waterloggable blocks placed in water (`apply_waterlogging`).
    pub waterlog: bool,
}

/// Mob id of template entities the server can spawn (`minecraft:` prefix stripped).
fn known_mob(id: &str) -> Option<&'static str> {
    Some(match id {
        "piglin" => "piglin",
        "piglin_brute" => "piglin_brute",
        "hoglin" => "hoglin",
        "zombie_villager" => "zombie_villager",
        _ => return None,
    })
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
    place_template_ext(t, s, &PlaceExt::default(), ground, out);
}

fn waterlogged(state: u32) -> u32 {
    match blocks::by_state(state) {
        Some(def) if def.prop_index("waterlogged").is_some() => def.with_prop(state, "waterlogged", "true"),
        _ => state,
    }
}

pub fn place_template_ext(t: &Template, s: &Settings, ext: &PlaceExt, ground: &dyn Ground, out: &mut Placed) {
    let mut rng = JRandom::new(i64::from(s.origin[0]).wrapping_mul(31).wrapping_add(i64::from(s.origin[2])).wrapping_mul(31) ^ i64::from(s.origin[1]));
    let palette = &t.palettes[if t.palettes.len() > 1 { rng.next_int_bound(t.palettes.len() as i32) as usize } else { 0 }];
    // Resolve the palette once.
    let states: Vec<Option<u32>> = palette
        .iter()
        .map(|e| template::state_of(&e.name, &e.props).map(|st| transform_state(st, s.rot, s.mirror)))
        .collect();
    let existing = |p: [i32; 3]| ground.existing(p[0], p[1], p[2]);
    let gravity = if s.gravity { Some(-1) } else { gravity_offset(s.processors) };
    let mut staged: Vec<([i32; 3], u32, usize)> = Vec::with_capacity(t.blocks.len());
    for (index, b) in t.blocks.iter().enumerate() {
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
            // Shriekers generated with a structure can summon wardens.
            "sculk_shrieker" => {
                if let Some(def) = blocks::by_state(state) {
                    state = def.with_prop(state, "can_summon", "true");
                }
            }
            _ => {}
        }
        if s.ignore_air && state == blocks::AIR {
            continue;
        }
        let rel = transform(b.pos, s.mirror, s.rot, s.pivot);
        let mut world = pos_add(rel, s.origin);
        let ctx = ProcCtx { pos: world, origin: s.origin, existing: &existing };
        let Some(mut processed) = run_processors_ctx(s.processors, state, &ctx) else { continue };
        if let Some(offset) = gravity {
            world[1] = ground.free_height(world[0], world[2]) + offset + b.pos[1];
        }
        if ext.waterlog && existing(world) == blocks::WATER {
            processed = waterlogged(processed);
        }
        staged.push((world, processed, index));
    }
    let mut list: Vec<([i32; 3], u32)> = staged.iter().map(|(p, st, _)| (*p, *st)).collect();
    finalize_capped(s.processors, &mut list, s.origin, &existing);
    for ((world, processed), (_, _, index)) in list.into_iter().zip(&staged) {
        out.puts.push((world[0], world[1], world[2], processed));
        if let Some(Nbt::String(table)) = t.blocks[*index].nbt.as_ref().and_then(|n| n.get("LootTable")) {
            out.chests.push((world, table.clone()));
        }
    }
    for e in &t.entities {
        let Some(id) = e.nbt.str_of("id") else { continue };
        let id = id.strip_prefix("minecraft:").unwrap_or(id);
        let (x, y, z) = (e.pos[0], e.pos[1], e.pos[2]);
        let (rx, rz) = match s.rot {
            Rotation::None => (x, z),
            Rotation::Cw90 => (1.0 - z, x),
            Rotation::Cw180 => (1.0 - x, 1.0 - z),
            Rotation::Ccw90 => (z, 1.0 - x),
        };
        let at = [rx + f64::from(s.origin[0]), y + f64::from(s.origin[1]), rz + f64::from(s.origin[2])];
        if id == "villager" {
            out.villagers.push(at);
        } else if let Some(kind) = known_mob(id) {
            out.mobs.push((kind, at));
        }
    }
}

pub fn place_element(el: &Element, piece: &Piece, ground: &dyn Ground, out: &mut Placed) {
    place_element_ext(el, piece, &PlaceExt::default(), ground, out);
}

pub fn place_element_ext(el: &Element, piece: &Piece, ext: &PlaceExt, ground: &dyn Ground, out: &mut Placed) {
    match el {
        Element::Single { template: name, processors, rigid } => {
            let Some(t) = template::load(name) else { return };
            place_template_ext(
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
                ext,
                ground,
                out,
            );
        }
        Element::List { elements, .. } => {
            for e in elements {
                place_element_ext(e, piece, ext, ground, out);
            }
        }
        Element::Feature { name, .. } => {
            if name == "sculk_patch_ancient_city" {
                sculk_patch(piece.pos, out);
            }
        }
        Element::Empty => {}
    }
}

pub fn place_piece(piece: &Piece, ground: &dyn Ground, out: &mut Placed) {
    place_element(&piece.element, piece, ground, out);
}

pub fn place_piece_ext(piece: &Piece, ext: &PlaceExt, ground: &dyn Ground, out: &mut Placed) {
    place_element_ext(&piece.element, piece, ext, ground, out);
}

/// Approximation of the `sculk_patch_ancient_city` feature: a roughly circular patch of sculk that
/// replaces the solid blocks below `pos`, with occasional catalysts, sensors and shriekers.
fn sculk_patch(pos: [i32; 3], out: &mut Placed) {
    let mut rng = JRandom::new(crate::worldgen::random::get_seed(pos[0], pos[1], pos[2]) ^ 0x5343_554c);
    let radius = 3 + rng.next_int_bound(2);
    for dz in -radius..=radius {
        for dx in -radius..=radius {
            let d2 = dx * dx + dz * dz;
            if d2 > radius * radius || rng.next_float() > 0.9 - d2 as f32 * 0.03 {
                continue;
            }
            let (x, z) = (pos[0] + dx, pos[2] + dz);
            for dy in 0..=1 {
                out.soft.push((x, pos[1] - 1 - dy, z, template::parse_state("sculk").unwrap_or(blocks::AIR)));
            }
        }
    }
    let on_top = |name: &str| template::parse_state(name);
    if rng.next_float() < 0.35 {
        if let Some(st) = on_top("sculk_catalyst") {
            out.puts.push((pos[0], pos[1], pos[2], st));
        }
    } else if rng.next_float() < 0.15 {
        if let Some(st) = on_top("sculk_shrieker[can_summon=true]") {
            out.puts.push((pos[0], pos[1], pos[2], st));
        }
    } else if rng.next_float() < 0.3 {
        if let Some(st) = on_top("sculk_sensor") {
            out.puts.push((pos[0], pos[1], pos[2], st));
        }
    }
}

/// Maps a vanilla loot table id to the closest loot table the server implements.
pub fn loot_kind(table: &str) -> crate::loot::LootKind {
    use crate::loot::LootKind;
    let t = table.strip_prefix("minecraft:").unwrap_or(table);
    if t.contains("ancient_city") {
        LootKind::AncientCity
    } else if t.contains("trial_chambers") {
        LootKind::TrialChambers
    } else if t.contains("bastion") {
        LootKind::Bastion
    } else if t.contains("ruined_portal") {
        LootKind::RuinedPortal
    } else if t.contains("archaeology") || t.contains("trail_ruins") {
        LootKind::TrailRuins
    } else if t.contains("smith") || t.contains("armorer") || t.contains("weaponsmith") || t.contains("toolsmith") {
        LootKind::VillageSmith
    } else if t.contains("cartographer") || t.contains("library") || t.contains("map") {
        LootKind::VillageLibrary
    } else if t.contains("jungle_temple") {
        LootKind::JungleTemple
    } else if t.contains("underwater_ruin") || t.contains("ocean_ruin") {
        LootKind::UnderwaterRuin
    } else if t.contains("woodland_mansion") {
        LootKind::WoodlandMansion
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
