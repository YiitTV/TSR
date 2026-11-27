//! Block registry for a useful subset of Minecraft 1.21.11 (protocol 774).
//!
//! State ids and item ids come from PrismarineJS/minecraft-data `pc/1.21.11`
//! (`blocks.json`, `items.json`). Do not hand-edit the numbers; regenerate them
//! from that data if the subset changes.

#![allow(dead_code)]

use std::{sync::OnceLock, time::Duration};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Tool {
    None,
    Pickaxe,
    Axe,
    Shovel,
    Hoe,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Placement {
    /// Placed as the default state.
    Normal,
    /// Log-like block: the `axis` property follows the clicked face.
    Axis,
    /// Torch: standing on top faces, wall torch on side faces.
    Torch,
    /// Has no item form that can be placed.
    Never,
}

#[derive(Clone, Copy, Debug)]
pub struct BlockDef {
    pub name: &'static str,
    pub min_state: u32,
    pub default_state: u32,
    pub max_state: u32,
    /// Item id of the matching block item (0 when none).
    pub item: u32,
    /// Negative means unbreakable.
    pub hardness: f32,
    pub tool: Tool,
    /// Needs a tool of at least `min_level` to drop anything.
    pub requires_tool: bool,
    pub min_level: u8,
    pub drop_item: u32,
    pub drop_count: u8,
    pub solid: bool,
    /// Lets sight / light through (glass, leaves, plants, water).
    pub transparent: bool,
    /// How much sky light this block absorbs (15 = opaque).
    pub filter_light: u8,
    /// Can be placed over without breaking it first.
    pub replaceable: bool,
    pub placement: Placement,
}

#[derive(Clone, Copy, Debug)]
pub struct ToolItem {
    pub item: u32,
    pub kind: Tool,
    pub speed: f32,
    pub level: u8,
}

pub static BLOCKS: &[BlockDef] = &[
    BlockDef { name: "air", min_state: 0, default_state: 0, max_state: 0, item: 0, hardness: -1.0, tool: Tool::None, requires_tool: false, min_level: 0, drop_item: 0, drop_count: 1, solid: false, transparent: true, filter_light: 0, replaceable: true, placement: Placement::Never },
    BlockDef { name: "stone", min_state: 1, default_state: 1, max_state: 1, item: 1, hardness: 1.5, tool: Tool::Pickaxe, requires_tool: true, min_level: 0, drop_item: 35, drop_count: 1, solid: true, transparent: false, filter_light: 15, replaceable: false, placement: Placement::Normal },
    BlockDef { name: "granite", min_state: 2, default_state: 2, max_state: 2, item: 2, hardness: 1.5, tool: Tool::Pickaxe, requires_tool: true, min_level: 0, drop_item: 2, drop_count: 1, solid: true, transparent: false, filter_light: 15, replaceable: false, placement: Placement::Normal },
    BlockDef { name: "diorite", min_state: 4, default_state: 4, max_state: 4, item: 4, hardness: 1.5, tool: Tool::Pickaxe, requires_tool: true, min_level: 0, drop_item: 4, drop_count: 1, solid: true, transparent: false, filter_light: 15, replaceable: false, placement: Placement::Normal },
    BlockDef { name: "andesite", min_state: 6, default_state: 6, max_state: 6, item: 6, hardness: 1.5, tool: Tool::Pickaxe, requires_tool: true, min_level: 0, drop_item: 6, drop_count: 1, solid: true, transparent: false, filter_light: 15, replaceable: false, placement: Placement::Normal },
    BlockDef { name: "deepslate", min_state: 27721, default_state: 27722, max_state: 27723, item: 8, hardness: 3.0, tool: Tool::Pickaxe, requires_tool: true, min_level: 0, drop_item: 9, drop_count: 1, solid: true, transparent: false, filter_light: 15, replaceable: false, placement: Placement::Axis },
    BlockDef { name: "cobbled_deepslate", min_state: 27724, default_state: 27724, max_state: 27724, item: 9, hardness: 3.5, tool: Tool::Pickaxe, requires_tool: true, min_level: 0, drop_item: 9, drop_count: 1, solid: true, transparent: false, filter_light: 15, replaceable: false, placement: Placement::Normal },
    BlockDef { name: "grass_block", min_state: 8, default_state: 9, max_state: 9, item: 27, hardness: 0.6, tool: Tool::Shovel, requires_tool: false, min_level: 0, drop_item: 28, drop_count: 1, solid: true, transparent: false, filter_light: 15, replaceable: false, placement: Placement::Normal },
    BlockDef { name: "dirt", min_state: 10, default_state: 10, max_state: 10, item: 28, hardness: 0.5, tool: Tool::Shovel, requires_tool: false, min_level: 0, drop_item: 28, drop_count: 1, solid: true, transparent: false, filter_light: 15, replaceable: false, placement: Placement::Normal },
    BlockDef { name: "coarse_dirt", min_state: 11, default_state: 11, max_state: 11, item: 29, hardness: 0.5, tool: Tool::Shovel, requires_tool: false, min_level: 0, drop_item: 29, drop_count: 1, solid: true, transparent: false, filter_light: 15, replaceable: false, placement: Placement::Normal },
    BlockDef { name: "cobblestone", min_state: 14, default_state: 14, max_state: 14, item: 35, hardness: 2.0, tool: Tool::Pickaxe, requires_tool: true, min_level: 0, drop_item: 35, drop_count: 1, solid: true, transparent: false, filter_light: 15, replaceable: false, placement: Placement::Normal },
    BlockDef { name: "oak_planks", min_state: 15, default_state: 15, max_state: 15, item: 36, hardness: 2.0, tool: Tool::Axe, requires_tool: false, min_level: 0, drop_item: 36, drop_count: 1, solid: true, transparent: false, filter_light: 15, replaceable: false, placement: Placement::Normal },
    BlockDef { name: "birch_planks", min_state: 17, default_state: 17, max_state: 17, item: 38, hardness: 2.0, tool: Tool::Axe, requires_tool: false, min_level: 0, drop_item: 38, drop_count: 1, solid: true, transparent: false, filter_light: 15, replaceable: false, placement: Placement::Normal },
    BlockDef { name: "spruce_planks", min_state: 16, default_state: 16, max_state: 16, item: 37, hardness: 2.0, tool: Tool::Axe, requires_tool: false, min_level: 0, drop_item: 37, drop_count: 1, solid: true, transparent: false, filter_light: 15, replaceable: false, placement: Placement::Normal },
    BlockDef { name: "oak_log", min_state: 136, default_state: 137, max_state: 138, item: 134, hardness: 2.0, tool: Tool::Axe, requires_tool: false, min_level: 0, drop_item: 134, drop_count: 1, solid: true, transparent: false, filter_light: 15, replaceable: false, placement: Placement::Axis },
    BlockDef { name: "birch_log", min_state: 142, default_state: 143, max_state: 144, item: 136, hardness: 2.0, tool: Tool::Axe, requires_tool: false, min_level: 0, drop_item: 136, drop_count: 1, solid: true, transparent: false, filter_light: 15, replaceable: false, placement: Placement::Axis },
    BlockDef { name: "spruce_log", min_state: 139, default_state: 140, max_state: 141, item: 135, hardness: 2.0, tool: Tool::Axe, requires_tool: false, min_level: 0, drop_item: 135, drop_count: 1, solid: true, transparent: false, filter_light: 15, replaceable: false, placement: Placement::Axis },
    BlockDef { name: "oak_leaves", min_state: 252, default_state: 279, max_state: 279, item: 182, hardness: 0.2, tool: Tool::Hoe, requires_tool: false, min_level: 0, drop_item: 0, drop_count: 1, solid: true, transparent: true, filter_light: 1, replaceable: false, placement: Placement::Normal },
    BlockDef { name: "birch_leaves", min_state: 308, default_state: 335, max_state: 335, item: 184, hardness: 0.2, tool: Tool::Hoe, requires_tool: false, min_level: 0, drop_item: 0, drop_count: 1, solid: true, transparent: true, filter_light: 1, replaceable: false, placement: Placement::Normal },
    BlockDef { name: "spruce_leaves", min_state: 280, default_state: 307, max_state: 307, item: 183, hardness: 0.2, tool: Tool::Hoe, requires_tool: false, min_level: 0, drop_item: 0, drop_count: 1, solid: true, transparent: true, filter_light: 1, replaceable: false, placement: Placement::Normal },
    BlockDef { name: "sand", min_state: 118, default_state: 118, max_state: 118, item: 59, hardness: 0.5, tool: Tool::Shovel, requires_tool: false, min_level: 0, drop_item: 59, drop_count: 1, solid: true, transparent: false, filter_light: 15, replaceable: false, placement: Placement::Normal },
    BlockDef { name: "gravel", min_state: 124, default_state: 124, max_state: 124, item: 63, hardness: 0.6, tool: Tool::Shovel, requires_tool: false, min_level: 0, drop_item: 63, drop_count: 1, solid: true, transparent: false, filter_light: 15, replaceable: false, placement: Placement::Normal },
    BlockDef { name: "sandstone", min_state: 578, default_state: 578, max_state: 578, item: 198, hardness: 0.8, tool: Tool::Pickaxe, requires_tool: true, min_level: 0, drop_item: 198, drop_count: 1, solid: true, transparent: false, filter_light: 15, replaceable: false, placement: Placement::Normal },
    BlockDef { name: "water", min_state: 86, default_state: 86, max_state: 101, item: 0, hardness: -1.0, tool: Tool::None, requires_tool: false, min_level: 0, drop_item: 0, drop_count: 1, solid: false, transparent: true, filter_light: 1, replaceable: true, placement: Placement::Never },
    BlockDef { name: "lava", min_state: 102, default_state: 102, max_state: 117, item: 0, hardness: -1.0, tool: Tool::None, requires_tool: false, min_level: 0, drop_item: 0, drop_count: 1, solid: false, transparent: true, filter_light: 1, replaceable: true, placement: Placement::Never },
    BlockDef { name: "bedrock", min_state: 85, default_state: 85, max_state: 85, item: 58, hardness: -1.0, tool: Tool::None, requires_tool: false, min_level: 0, drop_item: 0, drop_count: 1, solid: true, transparent: false, filter_light: 15, replaceable: false, placement: Placement::Normal },
    BlockDef { name: "coal_ore", min_state: 133, default_state: 133, max_state: 133, item: 64, hardness: 3.0, tool: Tool::Pickaxe, requires_tool: true, min_level: 0, drop_item: 896, drop_count: 1, solid: true, transparent: false, filter_light: 15, replaceable: false, placement: Placement::Normal },
    BlockDef { name: "iron_ore", min_state: 131, default_state: 131, max_state: 131, item: 66, hardness: 3.0, tool: Tool::Pickaxe, requires_tool: true, min_level: 1, drop_item: 903, drop_count: 1, solid: true, transparent: false, filter_light: 15, replaceable: false, placement: Placement::Normal },
    BlockDef { name: "copper_ore", min_state: 25111, default_state: 25111, max_state: 25111, item: 68, hardness: 3.0, tool: Tool::Pickaxe, requires_tool: true, min_level: 1, drop_item: 905, drop_count: 1, solid: true, transparent: false, filter_light: 15, replaceable: false, placement: Placement::Normal },
    BlockDef { name: "gold_ore", min_state: 129, default_state: 129, max_state: 129, item: 70, hardness: 3.0, tool: Tool::Pickaxe, requires_tool: true, min_level: 2, drop_item: 907, drop_count: 1, solid: true, transparent: false, filter_light: 15, replaceable: false, placement: Placement::Normal },
    BlockDef { name: "redstone_ore", min_state: 6680, default_state: 6681, max_state: 6681, item: 72, hardness: 3.0, tool: Tool::Pickaxe, requires_tool: true, min_level: 2, drop_item: 717, drop_count: 4, solid: true, transparent: false, filter_light: 15, replaceable: false, placement: Placement::Normal },
    BlockDef { name: "diamond_ore", min_state: 5106, default_state: 5106, max_state: 5106, item: 78, hardness: 3.0, tool: Tool::Pickaxe, requires_tool: true, min_level: 2, drop_item: 898, drop_count: 1, solid: true, transparent: false, filter_light: 15, replaceable: false, placement: Placement::Normal },
    BlockDef { name: "lapis_ore", min_state: 563, default_state: 563, max_state: 563, item: 76, hardness: 3.0, tool: Tool::Pickaxe, requires_tool: true, min_level: 1, drop_item: 900, drop_count: 6, solid: true, transparent: false, filter_light: 15, replaceable: false, placement: Placement::Normal },
    BlockDef { name: "deepslate_coal_ore", min_state: 134, default_state: 134, max_state: 134, item: 65, hardness: 4.5, tool: Tool::Pickaxe, requires_tool: true, min_level: 0, drop_item: 896, drop_count: 1, solid: true, transparent: false, filter_light: 15, replaceable: false, placement: Placement::Normal },
    BlockDef { name: "deepslate_iron_ore", min_state: 132, default_state: 132, max_state: 132, item: 67, hardness: 4.5, tool: Tool::Pickaxe, requires_tool: true, min_level: 1, drop_item: 903, drop_count: 1, solid: true, transparent: false, filter_light: 15, replaceable: false, placement: Placement::Normal },
    BlockDef { name: "deepslate_copper_ore", min_state: 25112, default_state: 25112, max_state: 25112, item: 69, hardness: 4.5, tool: Tool::Pickaxe, requires_tool: true, min_level: 1, drop_item: 905, drop_count: 1, solid: true, transparent: false, filter_light: 15, replaceable: false, placement: Placement::Normal },
    BlockDef { name: "deepslate_gold_ore", min_state: 130, default_state: 130, max_state: 130, item: 71, hardness: 4.5, tool: Tool::Pickaxe, requires_tool: true, min_level: 2, drop_item: 907, drop_count: 1, solid: true, transparent: false, filter_light: 15, replaceable: false, placement: Placement::Normal },
    BlockDef { name: "deepslate_redstone_ore", min_state: 6682, default_state: 6683, max_state: 6683, item: 73, hardness: 4.5, tool: Tool::Pickaxe, requires_tool: true, min_level: 2, drop_item: 717, drop_count: 4, solid: true, transparent: false, filter_light: 15, replaceable: false, placement: Placement::Normal },
    BlockDef { name: "deepslate_diamond_ore", min_state: 5107, default_state: 5107, max_state: 5107, item: 79, hardness: 4.5, tool: Tool::Pickaxe, requires_tool: true, min_level: 2, drop_item: 898, drop_count: 1, solid: true, transparent: false, filter_light: 15, replaceable: false, placement: Placement::Normal },
    BlockDef { name: "deepslate_lapis_ore", min_state: 564, default_state: 564, max_state: 564, item: 77, hardness: 4.5, tool: Tool::Pickaxe, requires_tool: true, min_level: 1, drop_item: 900, drop_count: 6, solid: true, transparent: false, filter_light: 15, replaceable: false, placement: Placement::Normal },
    BlockDef { name: "glass", min_state: 562, default_state: 562, max_state: 562, item: 195, hardness: 0.3, tool: Tool::None, requires_tool: false, min_level: 0, drop_item: 0, drop_count: 1, solid: true, transparent: true, filter_light: 0, replaceable: false, placement: Placement::Normal },
    BlockDef { name: "bricks", min_state: 2139, default_state: 2139, max_state: 2139, item: 304, hardness: 2.0, tool: Tool::Pickaxe, requires_tool: true, min_level: 0, drop_item: 304, drop_count: 1, solid: true, transparent: false, filter_light: 15, replaceable: false, placement: Placement::Normal },
    BlockDef { name: "stone_bricks", min_state: 7553, default_state: 7553, max_state: 7553, item: 375, hardness: 1.5, tool: Tool::Pickaxe, requires_tool: true, min_level: 0, drop_item: 375, drop_count: 1, solid: true, transparent: false, filter_light: 15, replaceable: false, placement: Placement::Normal },
    BlockDef { name: "crafting_table", min_state: 5109, default_state: 5109, max_state: 5109, item: 332, hardness: 2.5, tool: Tool::Axe, requires_tool: false, min_level: 0, drop_item: 332, drop_count: 1, solid: true, transparent: false, filter_light: 15, replaceable: false, placement: Placement::Normal },
    BlockDef { name: "furnace", min_state: 5126, default_state: 5127, max_state: 5133, item: 334, hardness: 3.5, tool: Tool::Pickaxe, requires_tool: true, min_level: 0, drop_item: 334, drop_count: 1, solid: true, transparent: false, filter_light: 15, replaceable: false, placement: Placement::Normal },
    BlockDef { name: "chest", min_state: 3786, default_state: 3787, max_state: 3809, item: 331, hardness: 2.5, tool: Tool::Axe, requires_tool: false, min_level: 0, drop_item: 331, drop_count: 1, solid: true, transparent: false, filter_light: 0, replaceable: false, placement: Placement::Normal },
    BlockDef { name: "torch", min_state: 3169, default_state: 3169, max_state: 3169, item: 322, hardness: 0.0, tool: Tool::None, requires_tool: false, min_level: 0, drop_item: 322, drop_count: 1, solid: false, transparent: true, filter_light: 0, replaceable: false, placement: Placement::Torch },
    BlockDef { name: "wall_torch", min_state: 3170, default_state: 3170, max_state: 3173, item: 0, hardness: 0.0, tool: Tool::None, requires_tool: false, min_level: 0, drop_item: 322, drop_count: 1, solid: false, transparent: true, filter_light: 0, replaceable: false, placement: Placement::Never },
    BlockDef { name: "short_grass", min_state: 2048, default_state: 2048, max_state: 2048, item: 202, hardness: 0.0, tool: Tool::None, requires_tool: false, min_level: 0, drop_item: 0, drop_count: 1, solid: false, transparent: true, filter_light: 0, replaceable: true, placement: Placement::Normal },
    BlockDef { name: "dandelion", min_state: 2121, default_state: 2121, max_state: 2121, item: 229, hardness: 0.0, tool: Tool::None, requires_tool: false, min_level: 0, drop_item: 229, drop_count: 1, solid: false, transparent: true, filter_light: 0, replaceable: false, placement: Placement::Normal },
    BlockDef { name: "poppy", min_state: 2123, default_state: 2123, max_state: 2123, item: 232, hardness: 0.0, tool: Tool::None, requires_tool: false, min_level: 0, drop_item: 232, drop_count: 1, solid: false, transparent: true, filter_light: 0, replaceable: false, placement: Placement::Normal },
    BlockDef { name: "snow", min_state: 6718, default_state: 6718, max_state: 6725, item: 337, hardness: 0.1, tool: Tool::Shovel, requires_tool: true, min_level: 0, drop_item: 0, drop_count: 1, solid: false, transparent: false, filter_light: 0, replaceable: true, placement: Placement::Normal },
    BlockDef { name: "snow_block", min_state: 6727, default_state: 6727, max_state: 6727, item: 339, hardness: 0.2, tool: Tool::Shovel, requires_tool: true, min_level: 0, drop_item: 1016, drop_count: 4, solid: true, transparent: false, filter_light: 15, replaceable: false, placement: Placement::Normal },
    BlockDef { name: "ice", min_state: 6726, default_state: 6726, max_state: 6726, item: 338, hardness: 0.5, tool: Tool::Pickaxe, requires_tool: false, min_level: 0, drop_item: 0, drop_count: 1, solid: true, transparent: true, filter_light: 1, replaceable: false, placement: Placement::Normal },
    BlockDef { name: "clay", min_state: 6745, default_state: 6745, max_state: 6745, item: 342, hardness: 0.6, tool: Tool::Shovel, requires_tool: false, min_level: 0, drop_item: 1026, drop_count: 4, solid: true, transparent: false, filter_light: 15, replaceable: false, placement: Placement::Normal },
    BlockDef { name: "obsidian", min_state: 3168, default_state: 3168, max_state: 3168, item: 321, hardness: 50.0, tool: Tool::Pickaxe, requires_tool: true, min_level: 3, drop_item: 321, drop_count: 1, solid: true, transparent: false, filter_light: 15, replaceable: false, placement: Placement::Normal },
    BlockDef { name: "white_wool", min_state: 2093, default_state: 2093, max_state: 2093, item: 213, hardness: 0.8, tool: Tool::None, requires_tool: false, min_level: 0, drop_item: 213, drop_count: 1, solid: true, transparent: false, filter_light: 15, replaceable: false, placement: Placement::Normal },
    BlockDef { name: "red_wool", min_state: 2107, default_state: 2107, max_state: 2107, item: 227, hardness: 0.8, tool: Tool::None, requires_tool: false, min_level: 0, drop_item: 227, drop_count: 1, solid: true, transparent: false, filter_light: 15, replaceable: false, placement: Placement::Normal },
    BlockDef { name: "blue_wool", min_state: 2104, default_state: 2104, max_state: 2104, item: 224, hardness: 0.8, tool: Tool::None, requires_tool: false, min_level: 0, drop_item: 224, drop_count: 1, solid: true, transparent: false, filter_light: 15, replaceable: false, placement: Placement::Normal },
    BlockDef { name: "green_wool", min_state: 2106, default_state: 2106, max_state: 2106, item: 226, hardness: 0.8, tool: Tool::None, requires_tool: false, min_level: 0, drop_item: 226, drop_count: 1, solid: true, transparent: false, filter_light: 15, replaceable: false, placement: Placement::Normal },
    BlockDef { name: "yellow_wool", min_state: 2097, default_state: 2097, max_state: 2097, item: 217, hardness: 0.8, tool: Tool::None, requires_tool: false, min_level: 0, drop_item: 217, drop_count: 1, solid: true, transparent: false, filter_light: 15, replaceable: false, placement: Placement::Normal },
    BlockDef { name: "black_wool", min_state: 2108, default_state: 2108, max_state: 2108, item: 228, hardness: 0.8, tool: Tool::None, requires_tool: false, min_level: 0, drop_item: 228, drop_count: 1, solid: true, transparent: false, filter_light: 15, replaceable: false, placement: Placement::Normal },
];

pub static TOOLS: &[ToolItem] = &[
    ToolItem { item: 912, kind: Tool::Shovel, speed: 2.0, level: 0 },
    ToolItem { item: 913, kind: Tool::Pickaxe, speed: 2.0, level: 0 },
    ToolItem { item: 914, kind: Tool::Axe, speed: 2.0, level: 0 },
    ToolItem { item: 915, kind: Tool::Hoe, speed: 2.0, level: 0 },
    ToolItem { item: 917, kind: Tool::Shovel, speed: 5.0, level: 1 },
    ToolItem { item: 918, kind: Tool::Pickaxe, speed: 5.0, level: 1 },
    ToolItem { item: 919, kind: Tool::Axe, speed: 5.0, level: 1 },
    ToolItem { item: 920, kind: Tool::Hoe, speed: 5.0, level: 1 },
    ToolItem { item: 922, kind: Tool::Shovel, speed: 4.0, level: 1 },
    ToolItem { item: 923, kind: Tool::Pickaxe, speed: 4.0, level: 1 },
    ToolItem { item: 924, kind: Tool::Axe, speed: 4.0, level: 1 },
    ToolItem { item: 925, kind: Tool::Hoe, speed: 4.0, level: 1 },
    ToolItem { item: 927, kind: Tool::Shovel, speed: 12.0, level: 0 },
    ToolItem { item: 928, kind: Tool::Pickaxe, speed: 12.0, level: 0 },
    ToolItem { item: 929, kind: Tool::Axe, speed: 12.0, level: 0 },
    ToolItem { item: 930, kind: Tool::Hoe, speed: 12.0, level: 0 },
    ToolItem { item: 932, kind: Tool::Shovel, speed: 6.0, level: 2 },
    ToolItem { item: 933, kind: Tool::Pickaxe, speed: 6.0, level: 2 },
    ToolItem { item: 934, kind: Tool::Axe, speed: 6.0, level: 2 },
    ToolItem { item: 935, kind: Tool::Hoe, speed: 6.0, level: 2 },
    ToolItem { item: 937, kind: Tool::Shovel, speed: 8.0, level: 3 },
    ToolItem { item: 938, kind: Tool::Pickaxe, speed: 8.0, level: 3 },
    ToolItem { item: 939, kind: Tool::Axe, speed: 8.0, level: 3 },
    ToolItem { item: 940, kind: Tool::Hoe, speed: 8.0, level: 3 },
    ToolItem { item: 942, kind: Tool::Shovel, speed: 9.0, level: 3 },
    ToolItem { item: 943, kind: Tool::Pickaxe, speed: 9.0, level: 3 },
    ToolItem { item: 944, kind: Tool::Axe, speed: 9.0, level: 3 },
    ToolItem { item: 945, kind: Tool::Hoe, speed: 9.0, level: 3 },
];

pub const AIR: u32 = 0;
pub const STONE: u32 = 1;
pub const GRANITE: u32 = 2;
pub const DIORITE: u32 = 4;
pub const ANDESITE: u32 = 6;
pub const DEEPSLATE: u32 = 27722;
pub const COBBLED_DEEPSLATE: u32 = 27724;
pub const GRASS_BLOCK: u32 = 9;
pub const DIRT: u32 = 10;
pub const COARSE_DIRT: u32 = 11;
pub const COBBLESTONE: u32 = 14;
pub const OAK_PLANKS: u32 = 15;
pub const BIRCH_PLANKS: u32 = 17;
pub const SPRUCE_PLANKS: u32 = 16;
pub const OAK_LOG: u32 = 137;
pub const BIRCH_LOG: u32 = 143;
pub const SPRUCE_LOG: u32 = 140;
pub const OAK_LEAVES: u32 = 279;
pub const BIRCH_LEAVES: u32 = 335;
pub const SPRUCE_LEAVES: u32 = 307;
pub const SAND: u32 = 118;
pub const GRAVEL: u32 = 124;
pub const SANDSTONE: u32 = 578;
pub const WATER: u32 = 86;
pub const LAVA: u32 = 102;
pub const BEDROCK: u32 = 85;
pub const COAL_ORE: u32 = 133;
pub const IRON_ORE: u32 = 131;
pub const COPPER_ORE: u32 = 25111;
pub const GOLD_ORE: u32 = 129;
pub const REDSTONE_ORE: u32 = 6681;
pub const DIAMOND_ORE: u32 = 5106;
pub const LAPIS_ORE: u32 = 563;
pub const DEEPSLATE_COAL_ORE: u32 = 134;
pub const DEEPSLATE_IRON_ORE: u32 = 132;
pub const DEEPSLATE_COPPER_ORE: u32 = 25112;
pub const DEEPSLATE_GOLD_ORE: u32 = 130;
pub const DEEPSLATE_REDSTONE_ORE: u32 = 6683;
pub const DEEPSLATE_DIAMOND_ORE: u32 = 5107;
pub const DEEPSLATE_LAPIS_ORE: u32 = 564;
pub const GLASS: u32 = 562;
pub const BRICKS: u32 = 2139;
pub const STONE_BRICKS: u32 = 7553;
pub const CRAFTING_TABLE: u32 = 5109;
pub const FURNACE: u32 = 5127;
pub const CHEST: u32 = 3787;
pub const TORCH: u32 = 3169;
pub const WALL_TORCH: u32 = 3170;
pub const SHORT_GRASS: u32 = 2048;
pub const DANDELION: u32 = 2121;
pub const POPPY: u32 = 2123;
pub const SNOW: u32 = 6718;
pub const SNOW_BLOCK: u32 = 6727;
pub const ICE: u32 = 6726;
pub const CLAY: u32 = 6745;
pub const OBSIDIAN: u32 = 3168;
pub const WHITE_WOOL: u32 = 2093;
pub const RED_WOOL: u32 = 2107;
pub const BLUE_WOOL: u32 = 2104;
pub const GREEN_WOOL: u32 = 2106;
pub const YELLOW_WOOL: u32 = 2097;
pub const BLACK_WOOL: u32 = 2108;

const NO_BLOCK: u8 = u8::MAX;

fn lookup() -> &'static [u8] {
    static LOOKUP: OnceLock<Vec<u8>> = OnceLock::new();
    LOOKUP.get_or_init(|| {
        let max = BLOCKS.iter().map(|b| b.max_state).max().unwrap_or(0) as usize;
        let mut table = vec![NO_BLOCK; max + 1];
        for (index, block) in BLOCKS.iter().enumerate() {
            for state in block.min_state..=block.max_state {
                table[state as usize] = index as u8;
            }
        }
        table
    })
}

/// Block definition owning a block state id.
pub fn by_state(state: u32) -> Option<&'static BlockDef> {
    match lookup().get(state as usize) {
        Some(&index) if index != NO_BLOCK => Some(&BLOCKS[usize::from(index)]),
        _ => None,
    }
}

pub fn by_name(name: &str) -> Option<&'static BlockDef> {
    BLOCKS.iter().find(|block| block.name == name)
}

/// Block that a placeable item turns into.
pub fn by_item(item: u32) -> Option<&'static BlockDef> {
    if item == 0 {
        return None;
    }
    BLOCKS
        .iter()
        .find(|block| block.item == item && block.placement != Placement::Never)
}

pub fn tool_item(item: u32) -> Option<&'static ToolItem> {
    TOOLS.iter().find(|tool| tool.item == item)
}

/// Unknown states are treated as solid so they are never walked through.
pub fn is_solid(state: u32) -> bool {
    by_state(state).is_none_or(|block| block.solid)
}

/// Air, water, lava, grass and the like can be built over.
pub fn is_replaceable(state: u32) -> bool {
    by_state(state).is_some_and(|block| block.replaceable)
}

/// Sky light absorbed by the block (15 = fully opaque).
pub fn light_filter(state: u32) -> u8 {
    by_state(state).map_or(15, |block| block.filter_light)
}

/// State to place for `block` when clicking `face` (0 down .. 5 east).
/// `None` means the block cannot be placed on that face.
pub fn placement_state(block: &BlockDef, face: u8) -> Option<u32> {
    match block.placement {
        Placement::Never => None,
        Placement::Normal => Some(block.default_state),
        Placement::Axis => {
            let axis = match face {
                0 | 1 => 1,
                2 | 3 => 2,
                _ => 0,
            };
            Some(block.min_state + axis)
        }
        Placement::Torch => match face {
            1 => Some(block.default_state),
            2..=5 => Some(by_name("wall_torch")?.min_state + u32::from(face - 2)),
            _ => None,
        },
    }
}

/// Time the client needs to break the block with `held_item` (vanilla
/// formula, no enchantments or effects), or `None` if it is unbreakable.
pub fn dig_duration(block: &BlockDef, held_item: u32) -> Option<Duration> {
    if block.hardness < 0.0 {
        return None;
    }
    if block.hardness == 0.0 {
        return Some(Duration::ZERO);
    }
    let tool =
        tool_item(held_item).filter(|tool| tool.kind == block.tool && block.tool != Tool::None);
    let speed = tool.map_or(1.0, |tool| tool.speed);
    let divisor = if can_harvest(block, held_item) {
        30.0_f64
    } else {
        100.0
    };
    let ticks = f64::from(block.hardness) * divisor / f64::from(speed);
    if ticks <= 1.0 + 1e-4 {
        return Some(Duration::ZERO);
    }
    let ticks = (ticks - 1e-4).ceil() as u64;
    Some(Duration::from_millis(ticks * 50))
}

/// Whether breaking the block with `held_item` yields its drop.
pub fn can_harvest(block: &BlockDef, held_item: u32) -> bool {
    if !block.requires_tool {
        return true;
    }
    tool_item(held_item)
        .is_some_and(|tool| tool.kind == block.tool && tool.level >= block.min_level)
}

/// `(item_id, count)` dropped when breaking `block` with `held_item`.
pub fn drop_for(block: &BlockDef, held_item: u32) -> Option<(u32, u8)> {
    (block.drop_item != 0 && can_harvest(block, held_item))
        .then_some((block.drop_item, block.drop_count))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_is_consistent() {
        for (index, block) in BLOCKS.iter().enumerate() {
            assert!(
                block.min_state <= block.default_state && block.default_state <= block.max_state
            );
            assert_eq!(BLOCKS.iter().filter(|b| b.name == block.name).count(), 1);
            for state in block.min_state..=block.max_state {
                assert_eq!(by_state(state).map(|b| b.name), Some(BLOCKS[index].name));
            }
        }
    }

    #[test]
    fn known_vanilla_ids() {
        assert_eq!(by_state(0).unwrap().name, "air");
        assert_eq!(STONE, 1);
        assert_eq!(GRASS_BLOCK, 9);
        assert_eq!(DIRT, 10);
        assert_eq!(by_state(138).unwrap().name, "oak_log");
        assert_eq!(by_state(100).unwrap().name, "water");
        assert_eq!(by_state(27723).unwrap().name, "deepslate");
        assert!(by_state(2).is_some_and(|b| b.name == "granite"));
        assert!(by_state(3).is_none());
        assert_eq!(by_item(28).unwrap().name, "dirt");
        assert_eq!(by_item(35).unwrap().name, "cobblestone");
        assert_eq!(by_item(134).unwrap().name, "oak_log");
        assert!(by_item(0).is_none());
    }

    #[test]
    fn placement_states() {
        let log = by_name("oak_log").unwrap();
        assert_eq!(placement_state(log, 1), Some(137));
        assert_eq!(placement_state(log, 2), Some(138));
        assert_eq!(placement_state(log, 5), Some(136));
        let torch = by_name("torch").unwrap();
        assert_eq!(placement_state(torch, 0), None);
        assert_eq!(placement_state(torch, 1), Some(TORCH));
        assert_eq!(placement_state(torch, 3), Some(3171));
        assert_eq!(placement_state(by_name("water").unwrap(), 1), None);
    }

    #[test]
    fn flags() {
        assert!(is_solid(STONE));
        assert!(!is_solid(AIR));
        assert!(!is_solid(WATER));
        assert!(!is_solid(SHORT_GRASS));
        assert!(is_replaceable(WATER) && is_replaceable(AIR) && !is_replaceable(STONE));
    }

    #[test]
    fn dig_times_follow_the_vanilla_formula() {
        let stone = by_name("stone").unwrap();
        // Hand on stone: 1.5 * 100 = 150 ticks = 7.5 s, and no drop.
        assert_eq!(dig_duration(stone, 0), Some(Duration::from_millis(7500)));
        assert_eq!(drop_for(stone, 0), None);
        // Wooden pickaxe (913): 2 / 1.5 / 30 -> 23 ticks.
        assert_eq!(
            dig_duration(stone, 913),
            Some(Duration::from_millis(23 * 50))
        );
        assert_eq!(drop_for(stone, 913), Some((35, 1)));
        let dirt = by_name("dirt").unwrap();
        assert_eq!(dig_duration(dirt, 0), Some(Duration::from_millis(15 * 50)));
        assert_eq!(drop_for(dirt, 0), Some((28, 1)));
        assert_eq!(dig_duration(by_name("bedrock").unwrap(), 943), None);
        assert_eq!(
            dig_duration(by_name("torch").unwrap(), 0),
            Some(Duration::ZERO)
        );
        let diamond = by_name("diamond_ore").unwrap();
        assert_eq!(drop_for(diamond, 913), None);
        assert_eq!(drop_for(diamond, 923), None);
        assert!(drop_for(diamond, 933).is_some());
    }
}
