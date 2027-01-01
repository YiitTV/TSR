//! Block state selection when placing a block: orientation from the player's
//! facing, the clicked face and the cursor position inside the clicked block.
//! Connections (fences, walls, panes, redstone) are not computed; those
//! properties keep their default values.

use crate::blocks::{self, BlockDef, Placement};

/// Horizontal directions by yaw quadrant: 0 south, 1 west, 2 north, 3 east.
const YAW_DIRS: [&str; 4] = ["south", "west", "north", "east"];

#[derive(Clone, Copy, Debug)]
pub struct PlaceCtx {
    /// Clicked face: 0 down, 1 up, 2 north, 3 south, 4 west, 5 east.
    pub face: u8,
    pub cursor: (f32, f32, f32),
    pub yaw: f32,
    pub pitch: f32,
}

/// Result of a placement: the main block plus an optional second block at an offset.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Placed {
    pub state: u32,
    pub extra: Option<((i32, i32, i32), u32)>,
}

pub fn opposite(dir: &str) -> &'static str {
    match dir {
        "north" => "south",
        "south" => "north",
        "west" => "east",
        "east" => "west",
        "up" => "down",
        _ => "up",
    }
}

pub fn face_name(face: u8) -> &'static str {
    ["down", "up", "north", "south", "west", "east"][usize::from(face.min(5))]
}

pub fn dir_offset(dir: &str) -> (i32, i32, i32) {
    match dir {
        "north" => (0, 0, -1),
        "south" => (0, 0, 1),
        "west" => (-1, 0, 0),
        "east" => (1, 0, 0),
        "up" => (0, 1, 0),
        _ => (0, -1, 0),
    }
}

/// Horizontal direction the player is looking towards.
pub fn horizontal_facing(yaw: f32) -> &'static str {
    let index = ((yaw / 90.0 + 0.5).floor() as i32).rem_euclid(4);
    YAW_DIRS[index as usize]
}

/// Direction (including up/down) closest to the player's look vector.
pub fn looking_direction(yaw: f32, pitch: f32) -> &'static str {
    let (yr, pr) = (yaw.to_radians(), pitch.to_radians());
    let (dx, dy, dz) = (-yr.sin() * pr.cos(), -pr.sin(), yr.cos() * pr.cos());
    if dy.abs() > dx.abs() && dy.abs() > dz.abs() {
        if dy > 0.0 { "up" } else { "down" }
    } else {
        horizontal_facing(yaw)
    }
}

fn clockwise(dir: &str) -> &'static str {
    match dir {
        "north" => "east",
        "east" => "south",
        "south" => "west",
        _ => "north",
    }
}

fn is_stairs(b: &BlockDef) -> bool {
    b.name.ends_with("_stairs")
}

fn is_door(b: &BlockDef) -> bool {
    b.name.ends_with("_door") && b.prop_index("hinge").is_some()
}

fn six_way_opposite(name: &str) -> bool {
    matches!(
        name,
        "piston" | "sticky_piston" | "dispenser" | "dropper" | "observer" | "barrel"
            | "command_block" | "chain_command_block" | "repeating_command_block"
    )
}

fn wall_variant(name: &str) -> Option<String> {
    for (suffix, wall) in [
        ("_sign", "_wall_sign"),
        ("_banner", "_wall_banner"),
        ("_head", "_wall_head"),
        ("_skull", "_wall_skull"),
    ] {
        if let Some(stem) = name.strip_suffix(suffix) {
            return Some(format!("{stem}{wall}"));
        }
    }
    match name {
        "torch" => Some("wall_torch".to_string()),
        "soul_torch" => Some("soul_wall_torch".to_string()),
        "redstone_torch" => Some("redstone_wall_torch".to_string()),
        _ => None,
    }
}

/// State for placing `block` (the item's block). `None` when it cannot be placed on that face.
pub fn place(block: &BlockDef, ctx: &PlaceCtx) -> Option<Placed> {
    if block.placement == Placement::Never {
        return None;
    }
    let face = ctx.face;
    let face_dir = face_name(face);
    let horizontal_face = (2..=5).contains(&face);
    let look_h = horizontal_facing(ctx.yaw);
    let mut b = block;
    let mut vals: Vec<(&str, &str)> = Vec::new();
    if block.name.ends_with("_leaves") {
        // Player-placed leaves never decay.
        vals.push(("persistent", "true"));
    }

    if block.placement == Placement::Torch || block.prop_index("rotation").is_some() {
        // Wall-mounted variants (torches, signs, banners, heads).
        if horizontal_face {
            b = blocks::by_name(&wall_variant(block.name)?)?;
            vals.push(("facing", face_dir));
        } else if block.placement == Placement::Torch && face != 1 {
            return None;
        } else if block.prop_index("rotation").is_some() {
            const ROT: [&str; 16] = [
                "0", "1", "2", "3", "4", "5", "6", "7", "8", "9", "10", "11", "12", "13", "14", "15",
            ];
            let index = (((ctx.yaw + 180.0) * 16.0 / 360.0 + 0.5).floor() as i32).rem_euclid(16);
            vals.push(("rotation", ROT[index as usize]));
        }
    } else if let Some(i) = block.prop_index("facing") {
        let values = block.props[i].values;
        if block.prop_index("face").is_some() {
            // Levers, buttons, grindstones: attached to the clicked face.
            match face {
                0 => {
                    vals.push(("face", "ceiling"));
                    vals.push(("facing", look_h));
                }
                1 => {
                    vals.push(("face", "floor"));
                    vals.push(("facing", look_h));
                }
                _ => {
                    vals.push(("face", "wall"));
                    vals.push(("facing", face_dir));
                }
            }
        } else if block.name == "ladder" || block.name.ends_with("wall_sign") {
            if !horizontal_face {
                return None;
            }
            vals.push(("facing", face_dir));
        } else if block.name == "hopper" {
            vals.push(("facing", if horizontal_face { opposite(face_dir) } else { "down" }));
        } else if block.name.ends_with("anvil") {
            vals.push(("facing", clockwise(look_h)));
        } else if values.contains(&"up") {
            if six_way_opposite(block.name) {
                vals.push(("facing", opposite(looking_direction(ctx.yaw, ctx.pitch))));
            } else {
                vals.push(("facing", face_dir));
            }
        } else if is_door(block)
            || block.name.ends_with("_fence_gate")
            || is_stairs(block)
            || block.name.ends_with("_bed")
        {
            vals.push(("facing", look_h));
        } else if block.name.ends_with("_trapdoor") {
            vals.push((
                "facing",
                if horizontal_face { face_dir } else { opposite(look_h) },
            ));
        } else {
            vals.push(("facing", opposite(look_h)));
        }
    }

    // Axis blocks (logs, pillars, hay bales, chains).
    if let Some(i) = block.prop_index("axis") {
        if block.props[i].values.contains(&"y") {
            vals.push(("axis", ["y", "y", "z", "z", "x", "x"][usize::from(face)]));
        }
    }

    // Half: stairs, trapdoors and slabs.
    let upper_half = face == 0 || (horizontal_face && ctx.cursor.1 > 0.5);
    if is_stairs(block) {
        vals.push(("half", if upper_half { "top" } else { "bottom" }));
    } else if block.name.ends_with("_trapdoor") {
        let top = if horizontal_face { ctx.cursor.1 > 0.5 } else { face != 1 };
        vals.push(("half", if top { "top" } else { "bottom" }));
    } else if block.prop_index("type").is_some() && block.name.ends_with("_slab") {
        vals.push(("type", if upper_half { "top" } else { "bottom" }));
    }
    if block.prop_index("hanging").is_some() && face == 0 {
        vals.push(("hanging", "true"));
    }

    // Doors and other two-block-tall blocks: lower half now, upper half above.
    let double_height = block
        .prop_index("half")
        .is_some_and(|i| block.props[i].values.contains(&"lower"));
    if double_height {
        vals.push(("half", "lower"));
        if is_door(block) {
            let (sx, _, sz) = dir_offset(look_h);
            let (cx, cz) = (ctx.cursor.0, ctx.cursor.2);
            let right = (sx < 0 && cz < 0.5)
                || (sx > 0 && cz > 0.5)
                || (sz < 0 && cx > 0.5)
                || (sz > 0 && cx < 0.5);
            vals.push(("hinge", if right { "right" } else { "left" }));
        }
        let lower = b.state_with(&vals);
        let upper = b.with_prop(lower, "half", "upper");
        return Some(Placed { state: lower, extra: Some(((0, 1, 0), upper)) });
    }

    // Beds: foot here, head in front of the player.
    if block.name.ends_with("_bed") {
        vals.push(("part", "foot"));
        let foot = b.state_with(&vals);
        let head = b.with_prop(foot, "part", "head");
        return Some(Placed { state: foot, extra: Some((dir_offset(look_h), head)) });
    }

    Some(Placed { state: b.state_with(&vals), extra: None })
}

/// Placing a slab onto a half-slab of the same kind turns it into a double slab.
pub fn merge_slab(existing_state: u32, item_block: &BlockDef, face: u8) -> Option<u32> {
    let existing = blocks::by_state(existing_state)?;
    if existing.name != item_block.name || !existing.name.ends_with("_slab") {
        return None;
    }
    match (existing.prop_value(existing_state, "type")?, face) {
        ("bottom", 1) | ("top", 0) => Some(existing.with_prop(existing_state, "type", "double")),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(face: u8, yaw: f32) -> PlaceCtx {
        PlaceCtx { face, cursor: (0.5, 0.5, 0.5), yaw, pitch: 0.0 }
    }

    #[test]
    fn stairs_follow_player_facing_and_half() {
        let stairs = blocks::by_name("oak_stairs").unwrap();
        // yaw 180 -> facing north; click on the top face of a block => bottom half.
        let p = place(stairs, &ctx(1, 180.0)).unwrap();
        assert_eq!(stairs.prop_value(p.state, "facing"), Some("north"));
        assert_eq!(stairs.prop_value(p.state, "half"), Some("bottom"));
        // Upper part of a wall => top half.
        let mut c = ctx(2, 0.0);
        c.cursor.1 = 0.8;
        let p = place(stairs, &c).unwrap();
        assert_eq!(stairs.prop_value(p.state, "half"), Some("top"));
        assert_eq!(stairs.prop_value(p.state, "facing"), Some("south"));
        // Underside click => top half.
        let p = place(stairs, &ctx(0, 90.0)).unwrap();
        assert_eq!(stairs.prop_value(p.state, "half"), Some("top"));
        assert_eq!(stairs.prop_value(p.state, "facing"), Some("west"));
    }

    #[test]
    fn logs_get_their_axis_from_the_face() {
        let log = blocks::by_name("oak_log").unwrap();
        assert_eq!(place(log, &ctx(1, 0.0)).unwrap().state, 137);
        assert_eq!(place(log, &ctx(3, 0.0)).unwrap().state, 138);
        assert_eq!(place(log, &ctx(5, 0.0)).unwrap().state, 136);
    }

    #[test]
    fn doors_place_two_halves() {
        let door = blocks::by_name("oak_door").unwrap();
        let p = place(door, &ctx(1, 0.0)).unwrap();
        let (offset, upper) = p.extra.unwrap();
        assert_eq!(offset, (0, 1, 0));
        assert_eq!(door.prop_value(p.state, "half"), Some("lower"));
        assert_eq!(door.prop_value(upper, "half"), Some("upper"));
        assert_eq!(door.prop_value(p.state, "facing"), Some("south"));
        assert_eq!(door.prop_value(upper, "facing"), Some("south"));
        assert_eq!(door.prop_value(p.state, "hinge"), door.prop_value(upper, "hinge"));
        assert_eq!(door.prop_value(p.state, "open"), Some("false"));
    }

    #[test]
    fn furnace_faces_the_player_and_slabs_pick_a_half() {
        let furnace = blocks::by_name("furnace").unwrap();
        let p = place(furnace, &ctx(1, 0.0)).unwrap();
        assert_eq!(furnace.prop_value(p.state, "facing"), Some("north"));
        assert_eq!(furnace.prop_value(p.state, "lit"), Some("false"));
        assert_eq!(p.state, blocks::FURNACE);
        let slab = blocks::by_name("stone_slab").unwrap();
        let bottom = place(slab, &ctx(1, 0.0)).unwrap().state;
        assert_eq!(slab.prop_value(bottom, "type"), Some("bottom"));
        assert_eq!(slab.prop_value(place(slab, &ctx(0, 0.0)).unwrap().state, "type"), Some("top"));
        assert_eq!(
            slab.prop_value(merge_slab(bottom, slab, 1).unwrap(), "type"),
            Some("double")
        );
        assert!(merge_slab(bottom, slab, 0).is_none());
    }

    #[test]
    fn torches_levers_and_ladders() {
        let torch = blocks::by_name("torch").unwrap();
        assert_eq!(place(torch, &ctx(1, 0.0)).unwrap().state, blocks::TORCH);
        assert!(place(torch, &ctx(0, 0.0)).is_none());
        assert_eq!(place(torch, &ctx(3, 0.0)).unwrap().state, 3171);
        let lever = blocks::by_name("lever").unwrap();
        let p = place(lever, &ctx(4, 0.0)).unwrap();
        assert_eq!(lever.prop_value(p.state, "face"), Some("wall"));
        assert_eq!(lever.prop_value(p.state, "facing"), Some("west"));
        assert!(place(blocks::by_name("ladder").unwrap(), &ctx(1, 0.0)).is_none());
        assert!(place(blocks::by_name("water").unwrap(), &ctx(1, 0.0)).is_none());
    }
}
