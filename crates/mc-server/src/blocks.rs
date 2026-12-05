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
    /// Upper bound of the drop count (ore count ranges); equal to `drop_count` for fixed drops.
    pub drop_count_max: u8,
    pub solid: bool,
    /// Lets sight / light through (glass, leaves, plants, water).
    pub transparent: bool,
    /// How much sky light this block absorbs (15 = opaque).
    pub filter_light: u8,
    /// Default block light emitted by this block (0..=15).
    pub emit_light: u8,
    /// Can be placed over without breaking it first.
    pub replaceable: bool,
    pub placement: Placement,
    /// Block state properties in vanilla order (first = most significant).
    pub props: &'static [Prop],
}

#[derive(Clone, Copy, Debug)]
pub struct Prop {
    pub name: &'static str,
    pub values: &'static [&'static str],
}

#[derive(Clone, Copy, Debug)]
pub struct ToolItem {
    pub item: u32,
    pub kind: Tool,
    pub speed: f32,
    pub level: u8,
}

include!("blocks_gen.rs");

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
pub const NETHERRACK: u32 = 6796;
pub const SOUL_SAND: u32 = 6797;
pub const GLOWSTONE: u32 = 6815;
pub const NETHER_PORTAL_X: u32 = 6816;
pub const NETHER_PORTAL_Z: u32 = 6817;
pub const NETHER_QUARTZ_ORE: u32 = 11110;
pub const FIRE: u32 = 3205;
pub const WHITE_WOOL: u32 = 2093;
pub const RED_WOOL: u32 = 2107;
pub const BLUE_WOOL: u32 = 2104;
pub const GREEN_WOOL: u32 = 2106;
pub const YELLOW_WOOL: u32 = 2097;
pub const BLACK_WOOL: u32 = 2108;

const NO_BLOCK: u16 = u16::MAX;

fn lookup() -> &'static [u16] {
    static LOOKUP: OnceLock<Vec<u16>> = OnceLock::new();
    LOOKUP.get_or_init(|| {
        let max = BLOCKS.iter().map(|b| b.max_state).max().unwrap_or(0) as usize;
        let mut table = vec![NO_BLOCK; max + 1];
        for (index, block) in BLOCKS.iter().enumerate() {
            for state in block.min_state..=block.max_state {
                table[state as usize] = index as u16;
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

/// Block registry (network) id owning a state: the index in the block table.
pub fn registry_id(state: u32) -> Option<i32> {
    let def = by_state(state)?;
    BLOCKS.iter().position(|b| std::ptr::eq(b, def)).map(|i| i as i32)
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

/// Any `water` block state (source or flowing).
pub fn is_water_state(state: u32) -> bool {
    (WATER..WATER + 16).contains(&state)
}

/// Air, water, lava, grass and the like can be built over.
pub fn is_replaceable(state: u32) -> bool {
    by_state(state).is_some_and(|block| block.replaceable)
}

/// Sky light absorbed by the block (15 = fully opaque).
pub fn light_filter(state: u32) -> u8 {
    by_state(state).map_or(15, |block| block.filter_light)
}

/// Block light emitted by `state` (0..=15), accounting for `lit` block states
/// such as furnaces, campfires, redstone lamps, redstone torches and redstone ore.
pub fn light_emission(state: u32) -> u8 {
    let Some(block) = by_state(state) else {
        return 0;
    };
    match block.name {
        "furnace" | "blast_furnace" | "smoker" => {
            if block.prop_value(state, "lit") == Some("true") { 13 } else { 0 }
        }
        "redstone_lamp" => {
            if block.prop_value(state, "lit") == Some("true") { 15 } else { 0 }
        }
        "redstone_ore" | "deepslate_redstone_ore" => {
            if block.prop_value(state, "lit") == Some("true") { 9 } else { 0 }
        }
        "campfire" => {
            if block.prop_value(state, "lit") == Some("true") { 15 } else { 0 }
        }
        "soul_campfire" => {
            if block.prop_value(state, "lit") == Some("true") { 10 } else { 0 }
        }
        "redstone_torch" | "redstone_wall_torch" => {
            if block.prop_value(state, "lit") == Some("true") { 7 } else { 0 }
        }
        _ => block.emit_light,
    }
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
    if block.drop_item == 0 || !can_harvest(block, held_item) {
        return None;
    }
    let count = if block.drop_count_max > block.drop_count {
        let span = u32::from(block.drop_count_max - block.drop_count) + 1;
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos());
        block.drop_count + ((nanos / 1000) % span) as u8
    } else {
        block.drop_count
    };
    Some((block.drop_item, count))
}

impl BlockDef {
    /// Index of a property, if the block has it.
    pub fn prop_index(&self, name: &str) -> Option<usize> {
        self.props.iter().position(|p| p.name == name)
    }

    /// Offset within the block's state range for `(property, value index)` pairs;
    /// properties not listed keep their default value.
    pub fn state_with(&self, values: &[(&str, &str)]) -> u32 {
        let mut offsets: Vec<u32> = self.default_values();
        for (name, value) in values {
            if let Some(i) = self.prop_index(name) {
                if let Some(v) = self.props[i].values.iter().position(|x| x == value) {
                    offsets[i] = v as u32;
                }
            }
        }
        self.min_state + self.encode(&offsets)
    }

    fn encode(&self, offsets: &[u32]) -> u32 {
        let mut id = 0;
        for (prop, off) in self.props.iter().zip(offsets) {
            id = id * prop.values.len() as u32 + off;
        }
        id
    }

    fn decode(&self, state: u32) -> Vec<u32> {
        let mut rest = state - self.min_state;
        let mut out = vec![0; self.props.len()];
        for (i, prop) in self.props.iter().enumerate().rev() {
            let n = prop.values.len() as u32;
            out[i] = rest % n;
            rest /= n;
        }
        out
    }

    fn default_values(&self) -> Vec<u32> {
        self.decode(self.default_state)
    }

    /// Value of a property in `state` (which must belong to this block).
    pub fn prop_value(&self, state: u32, name: &str) -> Option<&'static str> {
        let i = self.prop_index(name)?;
        Some(self.props[i].values[self.decode(state)[i] as usize])
    }

    /// `state` with one property changed.
    pub fn with_prop(&self, state: u32, name: &str, value: &str) -> u32 {
        let Some(i) = self.prop_index(name) else { return state };
        let Some(v) = self.props[i].values.iter().position(|x| *x == value) else { return state };
        let mut offsets = self.decode(state);
        offsets[i] = v as u32;
        self.min_state + self.encode(&offsets)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_table_and_properties() {
        assert!(BLOCKS.len() > 1000);
        let door = by_name("oak_door").unwrap();
        assert_eq!(door.prop_value(door.default_state, "half"), Some("lower"));
        let open = door.with_prop(door.default_state, "open", "true");
        assert_eq!(door.prop_value(open, "open"), Some("true"));
        assert_eq!(door.with_prop(open, "open", "false"), door.default_state);
        let stairs = by_name("oak_stairs").unwrap();
        let s = stairs.state_with(&[("facing", "east"), ("half", "top")]);
        assert_eq!(stairs.prop_value(s, "facing"), Some("east"));
        assert_eq!(stairs.prop_value(s, "half"), Some("top"));
        assert_eq!(stairs.prop_value(s, "shape"), Some("straight"));
    }

    #[test]
    fn loot_tables_resolve() {
        assert_eq!(drop_for(by_name("stone").unwrap(), 913), Some((35, 1)));
        assert_eq!(drop_for(by_name("cobblestone").unwrap(), 913), Some((35, 1)));
        let diamond_item = by_name("diamond_ore").unwrap().drop_item;
        assert_ne!(diamond_item, by_name("diamond_ore").unwrap().item);
        assert_eq!(drop_for(by_name("diamond_ore").unwrap(), 933).map(|d| d.0), Some(diamond_item));
        assert_eq!(drop_for(by_name("grass_block").unwrap(), 0), Some((28, 1)));
        assert_eq!(drop_for(by_name("iron_ore").unwrap(), 0), None);
        let lapis = by_name("lapis_ore").unwrap();
        assert_eq!((lapis.drop_count, lapis.drop_count_max), (4, 9));
    }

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
        assert_eq!(by_state(3).unwrap().name, "polished_granite");
        assert!(by_state(1_000_000).is_none());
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
