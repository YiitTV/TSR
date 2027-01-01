//! Player inventory model (vanilla player-window layout), item tables and
//! crafting recipes.
//!
//! Item ids come from PrismarineJS minecraft-data `pc/1.21.11/items.json`.

pub const SLOT_COUNT: usize = 46;
pub const CRAFT_OUTPUT: usize = 0;
pub const CRAFT_GRID: std::ops::Range<usize> = 1..5;
pub const ARMOR: std::ops::Range<usize> = 5..9;
pub const MAIN: std::ops::Range<usize> = 9..36;
pub const HOTBAR: std::ops::Range<usize> = 36..45;
pub const OFFHAND: usize = 45;
/// Highest item id of the 1.21.11 registry.
pub const MAX_ITEM_ID: u32 = 1504;

#[allow(dead_code)]
pub mod items {
    pub const STONE: u32 = 1;
    pub const COBBLED_DEEPSLATE: u32 = 9;
    pub const GRASS_BLOCK: u32 = 27;
    pub const DIRT: u32 = 28;
    pub const COBBLESTONE: u32 = 35;
    pub const OAK_PLANKS: u32 = 36;
    pub const TORCH: u32 = 322;
    pub const CHEST: u32 = 331;
    pub const CRAFTING_TABLE: u32 = 332;
    pub const FURNACE: u32 = 334;
    pub const OAK_LOG: u32 = 134;
    pub const COAL: u32 = 896;
    pub const CHARCOAL: u32 = 897;
    pub const STICK: u32 = 946;
    pub const WOODEN_SWORD: u32 = 911;
    pub const WOODEN_SHOVEL: u32 = 912;
    pub const WOODEN_PICKAXE: u32 = 913;
    pub const WOODEN_AXE: u32 = 914;
    pub const STONE_SWORD: u32 = 921;
    pub const STONE_SHOVEL: u32 = 922;
    pub const STONE_PICKAXE: u32 = 923;
    pub const STONE_AXE: u32 = 924;
    pub const BLACKSTONE: u32 = 1385;
}

/// Inclusive id ranges of items that stack to 1 (generated from items.json).
const STACK_ONE: &[(u32, u32)] = &[
    (581, 597), (837, 860), (862, 882), (887, 887), (890, 891), (894, 894), (911, 945),
    (947, 947), (954, 981), (1013, 1015), (1018, 1024), (1036, 1053), (1055, 1055),
    (1085, 1101), (1105, 1105), (1121, 1121), (1220, 1220), (1223, 1223), (1244, 1244),
    (1251, 1251), (1255, 1260), (1263, 1263), (1289, 1289), (1291, 1291), (1294, 1303),
    (1307, 1329), (1331, 1331), (1333, 1337), (1339, 1340), (1342, 1352), (1425, 1425),
];
/// Inclusive id ranges of items that stack to 16.
const STACK_SIXTEEN: &[(u32, u32)] = &[
    (988, 1012), (1016, 1016), (1031, 1033), (1115, 1115), (1221, 1221), (1254, 1254),
    (1266, 1281), (1381, 1381),
];
/// (item id, armor slot: 0 head, 1 chest, 2 legs, 3 feet)
const ARMOR_ITEMS: &[(u32, u8)] = &[
    (862, 1), (887, 0), (954, 0), (955, 1), (956, 2), (957, 3), (958, 0), (959, 1), (960, 2),
    (961, 3), (962, 0), (963, 1), (964, 2), (965, 3), (966, 0), (967, 1), (968, 2), (969, 3),
    (970, 0), (971, 1), (972, 2), (973, 3), (974, 0), (975, 1), (976, 2), (977, 3), (978, 0),
    (979, 1), (980, 2), (981, 3),
];

fn in_ranges(ranges: &[(u32, u32)], id: u32) -> bool {
    ranges.iter().any(|&(low, high)| (low..=high).contains(&id))
}

pub fn max_stack(item_id: u32) -> u8 {
    if in_ranges(STACK_ONE, item_id) {
        1
    } else if in_ranges(STACK_SIXTEEN, item_id) {
        16
    } else {
        64
    }
}

/// Armor slot (0 head .. 3 feet) an item can be worn in.
pub fn armor_slot(item_id: u32) -> Option<u8> {
    ARMOR_ITEMS
        .iter()
        .find(|&&(id, _)| id == item_id)
        .map(|&(_, slot)| slot)
}

/// Maximum number of distinct enchantments one stack can carry.
pub const MAX_ENCHANTS: usize = 8;

/// Data components of a stack that are tracked by the server (see `enchant`):
/// damage, anvil repair cost, custom name and enchantments. Kept `Copy` so
/// that `ItemStack` stays a plain value; names are interned.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub struct ItemMeta {
    pub damage: u16,
    /// Anvil "prior work" cost (`minecraft:repair_cost`).
    pub repair_cost: u16,
    /// Interned custom name (0 = none).
    pub name: u32,
    /// `(enchantment id << 8) | level`, 0 = unused. Enchanted books keep their
    /// enchantments here too (sent as `stored_enchantments`).
    pub enchants: [u16; MAX_ENCHANTS],
    /// `minecraft:potion_contents` potion: registry id + 1 (0 = none), see `brewing`.
    pub potion: u8,
}

impl ItemMeta {
    pub const NONE: ItemMeta = ItemMeta {
        damage: 0,
        repair_cost: 0,
        name: 0,
        enchants: [0; MAX_ENCHANTS],
        potion: 0,
    };

    pub fn is_default(&self) -> bool {
        *self == Self::NONE
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ItemStack {
    pub item_id: u32,
    pub count: u8,
    pub meta: ItemMeta,
}

impl ItemStack {
    pub const EMPTY: ItemStack = ItemStack {
        item_id: 0,
        count: 0,
        meta: ItemMeta::NONE,
    };

    pub fn new(item_id: u32, count: u8) -> Self {
        if item_id == 0 || count == 0 {
            Self::EMPTY
        } else {
            Self { item_id, count, meta: ItemMeta::NONE }
        }
    }

    pub fn is_empty(self) -> bool {
        self.count == 0 || self.item_id == 0
    }

    /// Same item with another count (components are kept).
    pub fn with_count(self, count: u8) -> Self {
        if self.item_id == 0 || count == 0 {
            Self::EMPTY
        } else {
            Self { count, ..self }
        }
    }

    pub fn max(self) -> u8 {
        max_stack(self.item_id)
    }

    /// Stackable with `other`: same item and identical components.
    pub fn same_item(self, other: ItemStack) -> bool {
        self.item_id == other.item_id && self.meta == other.meta
    }

    /// Removes `amount` items, normalizing to the empty stack at zero.
    pub fn shrink(&mut self, amount: u8) {
        self.count = self.count.saturating_sub(amount);
        if self.count == 0 {
            *self = Self::EMPTY;
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Inventory {
    /// Vanilla player-window layout: 0 craft output, 1-4 craft grid, 5-8
    /// armor (head..feet), 9-35 main, 36-44 hotbar, 45 offhand.
    pub slots: [ItemStack; SLOT_COUNT],
    pub selected: u8,
}

impl Default for Inventory {
    fn default() -> Self {
        Self {
            slots: [ItemStack::EMPTY; SLOT_COUNT],
            selected: 0,
        }
    }
}

impl Inventory {
    #[allow(dead_code)]
    pub fn hotbar(&self) -> &[ItemStack] {
        &self.slots[HOTBAR]
    }

    /// Inserts items, merging into existing stacks first (hotbar, then main),
    /// then using empty slots. Returns (number added, changed window slots).
    pub fn add(&mut self, item_id: u32, count: u8) -> (u8, Vec<usize>) {
        if item_id == 0 || count == 0 {
            return (0, Vec::new());
        }
        let (remaining, changed) = self.insert(ItemStack::new(item_id, count));
        (count - remaining.count, changed)
    }

    /// Inserts a stack into hotbar+main; returns what did not fit.
    pub fn insert(&mut self, mut stack: ItemStack) -> (ItemStack, Vec<usize>) {
        let mut changed = Vec::new();
        let order: Vec<usize> = HOTBAR.chain(MAIN).collect();
        for pass in 0..2 {
            for &index in &order {
                if stack.is_empty() {
                    return (ItemStack::EMPTY, changed);
                }
                let slot = &mut self.slots[index];
                let matches = if pass == 0 {
                    !slot.is_empty() && slot.same_item(stack)
                } else {
                    slot.is_empty()
                };
                if !matches {
                    continue;
                }
                let room = stack.max().saturating_sub(slot.count);
                let moved = room.min(stack.count);
                if moved == 0 {
                    continue;
                }
                if slot.is_empty() {
                    *slot = stack.with_count(moved);
                } else {
                    slot.count += moved;
                }
                stack.shrink(moved);
                changed.push(index);
            }
        }
        (stack, changed)
    }

    pub fn selected_index(&self) -> usize {
        HOTBAR.start + usize::from(self.selected)
    }

    pub fn selected_slot(&self) -> ItemStack {
        self.slots[self.selected_index()]
    }

    pub fn selected_slot_mut(&mut self) -> &mut ItemStack {
        let index = self.selected_index();
        &mut self.slots[index]
    }

    /// Moves crafting-grid items back into the inventory and returns stacks
    /// that did not fit. The caller must drop those stacks into the world.
    pub fn return_crafting_items(&mut self) -> Vec<ItemStack> {
        let mut overflow = Vec::new();
        for index in CRAFT_GRID {
            let stack = std::mem::take(&mut self.slots[index]);
            if !stack.is_empty() {
                let (rest, _) = self.insert(stack);
                if !rest.is_empty() {
                    overflow.push(rest);
                }
            }
        }
        self.slots[CRAFT_OUTPUT] = ItemStack::EMPTY;
        overflow
    }

    /// Maps a player-window slot to the "player inventory" index used by the
    /// Set Player Inventory packet (0-8 hotbar, 9-35 main, 36-39 feet..head,
    /// 40 offhand). The crafting slots have no such index.
    pub fn player_inventory_index(window_slot: usize) -> Option<usize> {
        match window_slot {
            9..=35 => Some(window_slot),
            36..=44 => Some(window_slot - 36),
            5..=8 => Some(44 - window_slot),
            OFFHAND => Some(40),
            _ => None,
        }
    }
}

// ---------------------------------------------------------------------------
// Recipes
// ---------------------------------------------------------------------------

/// Finds the result for a crafting grid (`width` x `height`, row-major).
/// Delegates to the vanilla recipe set in `recipes`.
pub fn craft(grid: &[ItemStack], width: usize, height: usize) -> ItemStack {
    crate::recipes::craft(grid, width, height)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid(ids: &[u32]) -> Vec<ItemStack> {
        ids.iter().map(|&id| ItemStack::new(id, 1)).collect()
    }

    #[test]
    fn stacks_items_before_using_another_slot() {
        let mut inventory = Inventory::default();
        assert_eq!(inventory.add(28, 65), (65, vec![36, 37]));
        assert_eq!(inventory.slots[36].count, 64);
        assert_eq!(inventory.slots[37].count, 1);
        assert_eq!(inventory.hotbar()[0].count, 64);
    }

    #[test]
    fn respects_per_item_stack_limits_and_overflows_to_main() {
        let mut inventory = Inventory::default();
        assert_eq!(max_stack(items::WOODEN_PICKAXE), 1);
        assert_eq!(max_stack(1115), 16);
        assert_eq!(max_stack(items::DIRT), 64);
        for _ in 0..10 {
            inventory.add(items::WOODEN_PICKAXE, 1);
        }
        assert_eq!(inventory.slots[44].count, 1);
        assert_eq!(inventory.slots[9].item_id, items::WOODEN_PICKAXE);
        let (added, _) = inventory.add(items::DIRT, 255);
        assert_eq!(added, 255);
    }

    #[test]
    fn player_inventory_index_mapping() {
        assert_eq!(Inventory::player_inventory_index(36), Some(0));
        assert_eq!(Inventory::player_inventory_index(5), Some(39));
        assert_eq!(Inventory::player_inventory_index(8), Some(36));
        assert_eq!(Inventory::player_inventory_index(45), Some(40));
        assert_eq!(Inventory::player_inventory_index(2), None);
    }

    #[test]
    fn returning_crafting_items_preserves_overflow_for_world_drop() {
        let mut inventory = Inventory::default();
        for slot in HOTBAR.chain(MAIN) {
            inventory.slots[slot] = ItemStack::new(items::COBBLESTONE, 64);
        }
        inventory.slots[1] = ItemStack::new(items::DIRT, 3);
        inventory.slots[CRAFT_OUTPUT] = ItemStack::new(items::OAK_PLANKS, 4);

        let overflow = inventory.return_crafting_items();

        assert_eq!(overflow, vec![ItemStack::new(items::DIRT, 3)]);
        assert!(inventory.slots[1].is_empty());
        assert!(inventory.slots[CRAFT_OUTPUT].is_empty());
    }

    #[test]
    fn crafts_planks_sticks_and_table() {
        let planks = craft(&grid(&[items::OAK_LOG, 0, 0, 0]).iter().map(|s| *s).collect::<Vec<_>>(), 2, 2);
        assert_eq!(planks, ItemStack::new(items::OAK_PLANKS, 4));
        // sticks, anywhere in a 2x2 (right column)
        let g = [
            ItemStack::EMPTY,
            ItemStack::new(37, 1),
            ItemStack::EMPTY,
            ItemStack::new(37, 1),
        ];
        assert_eq!(craft(&g, 2, 2), ItemStack::new(items::STICK, 4));
        assert_eq!(craft(&grid(&[36, 36, 36, 36]), 2, 2), ItemStack::new(items::CRAFTING_TABLE, 1));
        assert_eq!(craft(&grid(&[36, 36, 36, 946]), 2, 2), ItemStack::EMPTY);
    }

    #[test]
    fn crafts_tools_with_mirroring_in_three_by_three() {
        let p = items::OAK_PLANKS;
        let s = items::STICK;
        let pickaxe = [p, p, p, 0, s, 0, 0, s, 0];
        let g: Vec<_> = pickaxe.iter().map(|&i| ItemStack::new(i, 1)).collect();
        assert_eq!(craft(&g, 3, 3), ItemStack::new(items::WOODEN_PICKAXE, 1));
        // axe, normal and mirrored, offset in the grid
        let axe = [p, p, 0, p, s, 0, 0, s, 0];
        let g: Vec<_> = axe.iter().map(|&i| ItemStack::new(i, 1)).collect();
        assert_eq!(craft(&g, 3, 3), ItemStack::new(items::WOODEN_AXE, 1));
        let mirrored = [0, p, p, 0, s, p, 0, s, 0];
        let g: Vec<_> = mirrored.iter().map(|&i| ItemStack::new(i, 1)).collect();
        assert_eq!(craft(&g, 3, 3), ItemStack::new(items::WOODEN_AXE, 1));
        let c = items::COBBLESTONE;
        let sword = [0, 0, 0, 0, c, 0, 0, c, 0, ];
        let g: Vec<_> = sword.iter().map(|&i| ItemStack::new(i, 1)).collect();
        assert_eq!(craft(&g, 3, 3), ItemStack::EMPTY);
        let sword = [0, c, 0, 0, c, 0, 0, s, 0];
        let g: Vec<_> = sword.iter().map(|&i| ItemStack::new(i, 1)).collect();
        assert_eq!(craft(&g, 3, 3), ItemStack::new(items::STONE_SWORD, 1));
        let torch = [0, 0, 0, items::COAL, 0, 0, s, 0, 0];
        let g: Vec<_> = torch.iter().map(|&i| ItemStack::new(i, 1)).collect();
        assert_eq!(craft(&g, 3, 3), ItemStack::new(items::TORCH, 4));
        let torch = [0, items::CHARCOAL, 0, 0, s, 0, 0, 0, 0];
        let g: Vec<_> = torch.iter().map(|&i| ItemStack::new(i, 1)).collect();
        assert_eq!(craft(&g, 3, 3), ItemStack::new(items::TORCH, 4));
    }

    #[test]
    fn crafts_chest_and_furnace_rings() {
        let p = items::OAK_PLANKS;
        let chest = [p, p, p, p, 0, p, p, p, p];
        let g: Vec<_> = chest.iter().map(|&i| ItemStack::new(i, 1)).collect();
        assert_eq!(craft(&g, 3, 3), ItemStack::new(items::CHEST, 1));
        let c = items::COBBLESTONE;
        let furnace = [c, c, c, c, 0, c, c, c, c];
        let g: Vec<_> = furnace.iter().map(|&i| ItemStack::new(i, 1)).collect();
        assert_eq!(craft(&g, 3, 3), ItemStack::new(items::FURNACE, 1));
        let full = [p; 9];
        let g: Vec<_> = full.iter().map(|&i| ItemStack::new(i, 1)).collect();
        assert_eq!(craft(&g, 3, 3), ItemStack::EMPTY);
    }
}
