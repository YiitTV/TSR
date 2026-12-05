//! Hand-written structure processors that vanilla builds in code for ruined portals
//! (`BlockAgeProcessor`, `BlackstoneReplaceProcessor`, `LavaSubmergedBlockProcessor`) and the
//! helpers they share. All functions are pure and deterministic in their inputs.

use super::template::JRandom;
use crate::blocks;

fn name_of(state: u32) -> &'static str {
    blocks::by_state(state).map_or("", |d| d.name)
}

/// State of block `name` carrying over every property `src` shares with it (facing, half, shape,
/// waterlogged, up/north/... of walls). Unknown blocks yield `None`.
pub fn with_props_of(name: &str, src: u32) -> Option<u32> {
    let dst = blocks::by_name(name)?;
    let src_def = blocks::by_state(src)?;
    let mut state = dst.default_state;
    for prop in dst.props {
        if let Some(value) = src_def.prop_value(src, prop.name) {
            state = dst.with_prop(state, prop.name, value);
        }
    }
    Some(state)
}

fn default_of(name: &str) -> Option<u32> {
    blocks::by_name(name).map(|d| d.default_state)
}

fn random_facing_stairs(rng: &mut JRandom, name: &str) -> Option<u32> {
    let def = blocks::by_name(name)?;
    let facing = ["north", "east", "south", "west"][rng.next_int_bound(4) as usize];
    let half = ["top", "bottom"][rng.next_int_bound(2) as usize];
    Some(def.state_with(&[("facing", facing), ("half", half)]))
}

/// `BlockAgeProcessor`: ages stone brick structures (cracked / mossy variants, stairs and slabs)
/// and turns obsidian into crying obsidian. `None` leaves the block unchanged.
pub fn block_age(state: u32, mossiness: f32, rng: &mut JRandom) -> Option<u32> {
    let name = name_of(state);
    match name {
        "stone_bricks" | "stone" | "chiseled_stone_bricks" => {
            if rng.next_float() >= 0.5 {
                return None;
            }
            let plain = [default_of("cracked_stone_bricks"), random_facing_stairs(rng, "stone_brick_stairs")];
            let mossy = [default_of("mossy_stone_bricks"), random_facing_stairs(rng, "mossy_stone_brick_stairs")];
            let list = if rng.next_float() < mossiness { mossy } else { plain };
            list[rng.next_int_bound(2) as usize]
        }
        "stone_brick_stairs" | "mossy_stone_brick_stairs" | "cobblestone_stairs" | "stone_stairs" | "mossy_cobblestone_stairs" => {
            if rng.next_float() >= 0.5 {
                return None;
            }
            let plain = [with_props_of("stone_brick_stairs", state), default_of("stone_brick_slab")];
            let mossy = [with_props_of("mossy_stone_brick_stairs", state), default_of("mossy_stone_brick_slab")];
            let list = if rng.next_float() < mossiness { mossy } else { plain };
            list[rng.next_int_bound(2) as usize]
        }
        n if n.ends_with("_slab") && !n.contains("deepslate") && !n.contains("blackstone") => {
            if rng.next_float() >= 0.5 {
                return None;
            }
            let target = if rng.next_float() < mossiness { "mossy_stone_brick_slab" } else { "stone_brick_slab" };
            with_props_of(target, state)
        }
        n if n.ends_with("_wall") && !n.contains("deepslate") && !n.contains("blackstone") && !n.contains("brick") || n == "stone_brick_wall" => {
            if rng.next_float() >= 0.5 {
                return None;
            }
            let target = if rng.next_float() < mossiness { "mossy_stone_brick_wall" } else { "stone_brick_wall" };
            with_props_of(target, state)
        }
        "obsidian" => {
            if rng.next_float() >= 0.5 {
                return None;
            }
            default_of("crying_obsidian")
        }
        _ => None,
    }
}

/// `BlackstoneReplaceProcessor`: stone-ish blocks become their blackstone counterpart.
pub fn blackstone_replace(state: u32) -> Option<u32> {
    let target = match name_of(state) {
        "cobblestone" | "mossy_cobblestone" => "blackstone",
        "stone" => "polished_blackstone",
        "stone_bricks" | "mossy_stone_bricks" => "polished_blackstone_bricks",
        "cobblestone_stairs" | "mossy_cobblestone_stairs" => "blackstone_stairs",
        "stone_stairs" => "polished_blackstone_stairs",
        "stone_brick_stairs" | "mossy_stone_brick_stairs" => "polished_blackstone_brick_stairs",
        "cobblestone_slab" | "mossy_cobblestone_slab" => "blackstone_slab",
        "smooth_stone_slab" | "stone_slab" => "polished_blackstone_slab",
        "stone_brick_slab" | "mossy_stone_brick_slab" => "polished_blackstone_brick_slab",
        "stone_brick_wall" | "mossy_stone_brick_wall" => "polished_blackstone_brick_wall",
        "cobblestone_wall" | "mossy_cobblestone_wall" => "blackstone_wall",
        "chiseled_stone_bricks" => "chiseled_polished_blackstone",
        "cracked_stone_bricks" => "cracked_polished_blackstone_bricks",
        _ => return None,
    };
    with_props_of(target, state)
}

/// Whether the collision shape of a block fills the whole cube (approximation by block name).
pub fn is_full_block(state: u32) -> bool {
    let name = name_of(state);
    if name.is_empty() || name == "air" || name == "cave_air" || name == "void_air" {
        return false;
    }
    const PARTIAL: [&str; 32] = [
        "slab", "stairs", "wall", "fence", "pane", "bars", "chain", "torch", "lantern", "button", "plate", "carpet", "vine", "sign",
        "fire", "candle", "rail", "trapdoor", "door", "lever", "ladder", "banner", "head", "skull", "flower", "sapling", "grass",
        "fern", "bush", "snow", "pot", "lightning_rod",
    ];
    !PARTIAL.iter().any(|p| name.contains(p))
}

/// `LavaSubmergedBlockProcessor`: a non-full block placed where lava currently is becomes lava.
pub fn lava_submerged(state: u32, existing: u32) -> Option<u32> {
    let is_lava = (blocks::LAVA..=blocks::LAVA + 15).contains(&existing);
    if is_lava && !is_full_block(state) { Some(blocks::LAVA) } else { None }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worldgen::structure::template::parse_state;

    #[test]
    fn block_age_turns_stone_bricks_into_variants() {
        let bricks = parse_state("stone_bricks").unwrap();
        let allowed: Vec<u32> = ["cracked_stone_bricks", "mossy_stone_bricks"].iter().map(|n| parse_state(n).unwrap()).collect();
        let (mut changed, mut mossy) = (0, 0);
        for i in 0..400 {
            let mut rng = JRandom::new(crate::worldgen::random::get_seed(i as i32, 64, 3 * i as i32));
            if let Some(out) = block_age(bricks, 1.0, &mut rng) {
                changed += 1;
                let name = name_of(out);
                assert!(allowed.contains(&out) || name == "mossy_stone_brick_stairs", "{name}");
                if name.contains("mossy") {
                    mossy += 1;
                }
            }
        }
        assert!((120..280).contains(&changed), "{changed}");
        assert_eq!(changed, mossy, "mossiness 1.0 makes every replacement mossy");
        // Mossiness 0 never yields mossy blocks.
        for i in 0..400 {
            if let Some(out) = block_age(bricks, 0.0, &mut JRandom::new(crate::worldgen::random::get_seed(i as i32, 64, 3 * i as i32))) {
                assert!(!name_of(out).contains("mossy"));
            }
        }
        // Stairs keep their facing.
        let stairs = parse_state("stone_brick_stairs[facing=east,half=top]").unwrap();
        for i in 0..50 {
            if let Some(out) = block_age(stairs, 1.0, &mut JRandom::new(crate::worldgen::random::get_seed(i as i32, 64, 3 * i as i32))) {
                if name_of(out).ends_with("stairs") {
                    let def = blocks::by_state(out).unwrap();
                    assert_eq!(def.prop_value(out, "facing"), Some("east"));
                }
            }
        }
        assert_eq!(block_age(parse_state("obsidian").unwrap(), 0.2, &mut JRandom::new(3)).map(name_of).unwrap_or("crying_obsidian"), "crying_obsidian");
    }

    #[test]
    fn blackstone_replace_maps_and_keeps_properties() {
        let stairs = parse_state("stone_brick_stairs[facing=west,half=top]").unwrap();
        let out = blackstone_replace(stairs).unwrap();
        assert_eq!(name_of(out), "polished_blackstone_brick_stairs");
        assert_eq!(blocks::by_state(out).unwrap().prop_value(out, "facing"), Some("west"));
        assert_eq!(name_of(blackstone_replace(parse_state("cobblestone").unwrap()).unwrap()), "blackstone");
        assert_eq!(name_of(blackstone_replace(parse_state("mossy_stone_bricks").unwrap()).unwrap()), "polished_blackstone_bricks");
        assert!(blackstone_replace(parse_state("dirt").unwrap()).is_none());
    }

    #[test]
    fn lava_submerged_only_replaces_partial_blocks_in_lava() {
        let slab = parse_state("stone_brick_slab").unwrap();
        assert_eq!(lava_submerged(slab, blocks::LAVA), Some(blocks::LAVA));
        assert_eq!(lava_submerged(blocks::STONE, blocks::LAVA), None);
        assert_eq!(lava_submerged(slab, blocks::AIR), None);
    }
}
