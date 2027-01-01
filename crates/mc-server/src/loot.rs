//! Simple loot tables for generated structure chests, and the "fill once"
//! bookkeeping: a generated chest is filled the first time it is opened and
//! then marked (persisted next to `containers.bin`) so that emptied chests are
//! never refilled.

use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
};

use crate::{
    commands::items::resolve_item,
    container::{CHEST_SIZE, ChestStore},
    inventory::ItemStack,
    structures::{self, Rng},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LootKind {
    VillageHouse,
    VillageSmith,
    VillageLibrary,
    DesertTemple,
    Dungeon,
    AncientCity,
    TrialChambers,
    TrailRuins,
    /// Bastion remnant chests (`chests/bastion_*`): gold, rarely netherite scrap / ancient debris.
    Bastion,
    RuinedPortal,
    JungleTemple,
    UnderwaterRuin,
    WoodlandMansion,
}

struct Entry {
    item: &'static str,
    min: u8,
    max: u8,
    weight: u32,
}

const fn e(item: &'static str, min: u8, max: u8, weight: u32) -> Entry {
    Entry { item, min, max, weight }
}

const VILLAGE_HOUSE: &[Entry] = &[
    e("bread", 1, 4, 20),
    e("apple", 1, 3, 12),
    e("wheat", 1, 6, 12),
    e("carrot", 1, 4, 10),
    e("potato", 1, 4, 10),
    e("coal", 1, 3, 6),
    e("iron_ingot", 1, 2, 4),
    e("gold_nugget", 1, 4, 3),
    e("oak_sapling", 1, 3, 4),
    e("wheat_seeds", 1, 5, 8),
    e("emerald", 1, 2, 2),
    e("diamond", 1, 1, 1),
];

const VILLAGE_SMITH: &[Entry] = &[
    e("diamond", 1, 3, 3),
    e("iron_ingot", 1, 5, 10),
    e("gold_ingot", 1, 3, 5),
    e("bread", 1, 3, 15),
    e("apple", 1, 3, 15),
    e("iron_pickaxe", 1, 1, 5),
    e("iron_sword", 1, 1, 5),
    e("iron_chestplate", 1, 1, 5),
    e("iron_helmet", 1, 1, 5),
    e("iron_leggings", 1, 1, 5),
    e("iron_boots", 1, 1, 5),
    e("obsidian", 3, 7, 5),
    e("oak_sapling", 3, 7, 5),
    e("saddle", 1, 1, 3),
    e("iron_horse_armor", 1, 1, 1),
    e("golden_horse_armor", 1, 1, 1),
    e("diamond_horse_armor", 1, 1, 1),
];

const VILLAGE_LIBRARY: &[Entry] = &[
    e("book", 1, 3, 12),
    e("paper", 2, 6, 14),
    e("bread", 1, 3, 8),
    e("emerald", 1, 2, 4),
    e("feather", 1, 3, 4),
    e("ink_sac", 1, 3, 4),
    e("diamond", 1, 1, 1),
];

const DESERT_TEMPLE: &[Entry] = &[
    e("bone", 1, 8, 25),
    e("rotten_flesh", 1, 8, 25),
    e("spider_eye", 1, 3, 25),
    e("gunpowder", 1, 8, 10),
    e("sand", 1, 8, 10),
    e("string", 1, 8, 10),
    e("saddle", 1, 1, 20),
    e("golden_apple", 1, 1, 20),
    e("iron_ingot", 1, 5, 15),
    e("gold_ingot", 2, 7, 15),
    e("emerald", 1, 3, 15),
    e("diamond", 1, 3, 5),
];

const DUNGEON: &[Entry] = &[
    e("saddle", 1, 1, 20),
    e("golden_apple", 1, 1, 15),
    e("iron_ingot", 1, 4, 10),
    e("gold_ingot", 1, 2, 5),
    e("bread", 1, 1, 20),
    e("wheat", 1, 4, 20),
    e("bucket", 1, 1, 10),
    e("redstone", 1, 4, 15),
    e("coal", 1, 4, 15),
    e("melon_seeds", 2, 4, 10),
    e("pumpkin_seeds", 2, 4, 10),
    e("beetroot_seeds", 2, 4, 10),
    e("string", 1, 8, 20),
    e("bone", 1, 8, 20),
    e("gunpowder", 1, 4, 20),
    e("name_tag", 1, 1, 20),
    e("diamond", 1, 2, 1),
];

const ANCIENT_CITY: &[Entry] = &[
    e("enchanted_golden_apple", 1, 1, 1),
    e("music_disc_otherside", 1, 1, 4),
    e("sculk_catalyst", 1, 2, 2),
    e("compass", 1, 1, 2),
    e("diamond_hoe", 1, 1, 1),
    e("lead", 1, 1, 2),
    e("saddle", 1, 1, 3),
    e("name_tag", 1, 1, 3),
    e("bone", 1, 15, 4),
    e("coal", 6, 15, 7),
    e("book", 1, 1, 5),
    e("experience_bottle", 1, 3, 5),
    e("amethyst_shard", 1, 15, 3),
    e("soul_torch", 1, 15, 7),
    e("candle", 1, 4, 3),
    e("golden_carrot", 1, 5, 7),
    e("diamond", 1, 3, 1),
    e("iron_leggings", 1, 1, 3),
    e("ender_pearl", 1, 3, 2),
    e("music_disc_13", 1, 1, 1),
];

const TRIAL_CHAMBERS: &[Entry] = &[
    e("arrow", 2, 8, 10),
    e("baked_potato", 1, 4, 8),
    e("bread", 1, 3, 8),
    e("emerald", 1, 3, 8),
    e("iron_ingot", 1, 4, 6),
    e("diamond", 1, 2, 2),
    e("golden_apple", 1, 1, 2),
    e("honey_bottle", 1, 1, 3),
    e("moss_block", 1, 3, 3),
    e("wind_charge", 2, 8, 4),
    e("trial_key", 1, 1, 3),
    e("ominous_bottle", 1, 1, 1),
    e("experience_bottle", 1, 3, 3),
    e("milk_bucket", 1, 1, 2),
];

const TRAIL_RUINS: &[Entry] = &[
    e("emerald", 1, 1, 2),
    e("wheat", 1, 1, 2),
    e("wooden_hoe", 1, 1, 2),
    e("clay", 1, 1, 2),
    e("brick", 1, 1, 2),
    e("yellow_dye", 1, 1, 2),
    e("blue_dye", 1, 1, 2),
    e("light_blue_dye", 1, 1, 2),
    e("white_dye", 1, 1, 2),
    e("orange_dye", 1, 1, 2),
    e("red_candle", 1, 1, 2),
    e("lead", 1, 1, 1),
    e("diamond", 1, 1, 1),
];

const BASTION: &[Entry] = &[
    e("gold_ingot", 2, 8, 20),
    e("gold_nugget", 3, 12, 20),
    e("gold_block", 1, 2, 5),
    e("golden_sword", 1, 1, 6),
    e("golden_axe", 1, 1, 6),
    e("golden_pickaxe", 1, 1, 6),
    e("golden_shovel", 1, 1, 6),
    e("golden_helmet", 1, 1, 6),
    e("golden_chestplate", 1, 1, 6),
    e("golden_leggings", 1, 1, 6),
    e("golden_boots", 1, 1, 6),
    e("crossbow", 1, 1, 6),
    e("arrow", 5, 17, 10),
    e("spectral_arrow", 5, 17, 6),
    e("iron_sword", 1, 1, 4),
    e("obsidian", 3, 6, 8),
    e("crying_obsidian", 3, 8, 6),
    e("gilded_blackstone", 5, 15, 4),
    e("magma_cream", 2, 6, 4),
    e("string", 3, 9, 6),
    e("leather", 1, 3, 4),
    e("diamond", 1, 3, 3),
    e("ancient_debris", 1, 2, 1),
    e("netherite_scrap", 1, 1, 1),
    e("netherite_ingot", 1, 1, 1),
    e("music_disc_pigstep", 1, 1, 1),
    e("piglin_banner_pattern", 1, 1, 1),
];

const RUINED_PORTAL: &[Entry] = &[
    e("obsidian", 1, 2, 40),
    e("iron_nugget", 9, 18, 40),
    e("flint", 4, 12, 40),
    e("flint_and_steel", 1, 1, 40),
    e("fire_charge", 1, 1, 40),
    e("golden_apple", 1, 1, 15),
    e("gold_nugget", 4, 24, 15),
    e("golden_sword", 1, 1, 15),
    e("golden_axe", 1, 1, 15),
    e("golden_hoe", 1, 1, 15),
    e("golden_shovel", 1, 1, 15),
    e("golden_pickaxe", 1, 1, 15),
    e("golden_boots", 1, 1, 15),
    e("golden_chestplate", 1, 1, 15),
    e("golden_helmet", 1, 1, 15),
    e("golden_leggings", 1, 1, 15),
    e("glistering_melon_slice", 4, 12, 5),
    e("golden_horse_armor", 1, 1, 5),
    e("light_weighted_pressure_plate", 1, 1, 5),
    e("golden_carrot", 4, 12, 5),
    e("clock", 1, 1, 5),
    e("gold_ingot", 2, 8, 5),
    e("bell", 1, 1, 1),
    e("enchanted_golden_apple", 1, 1, 1),
    e("gold_block", 1, 2, 1),
];

const JUNGLE_TEMPLE: &[Entry] = &[
    e("diamond", 1, 3, 3),
    e("iron_ingot", 1, 5, 10),
    e("gold_ingot", 2, 7, 15),
    e("bamboo", 1, 3, 15),
    e("emerald", 1, 3, 2),
    e("bone", 4, 6, 20),
    e("rotten_flesh", 3, 7, 16),
    e("saddle", 1, 1, 3),
    e("iron_horse_armor", 1, 1, 1),
    e("golden_horse_armor", 1, 1, 1),
    e("diamond_horse_armor", 1, 1, 1),
];

const UNDERWATER_RUIN: &[Entry] = &[
    e("coal", 1, 4, 10),
    e("gold_nugget", 1, 3, 10),
    e("stone_axe", 1, 1, 2),
    e("rotten_flesh", 1, 1, 5),
    e("emerald", 1, 1, 1),
    e("wheat", 2, 3, 10),
    e("iron_axe", 1, 1, 2),
];

const WOODLAND_MANSION: &[Entry] = &[
    e("lead", 1, 1, 20),
    e("golden_apple", 1, 1, 15),
    e("enchanted_golden_apple", 1, 1, 2),
    e("music_disc_13", 1, 1, 15),
    e("music_disc_cat", 1, 1, 15),
    e("name_tag", 1, 1, 20),
    e("chainmail_chestplate", 1, 1, 10),
    e("diamond_hoe", 1, 1, 15),
    e("diamond_chestplate", 1, 1, 5),
    e("book", 1, 1, 10),
    e("iron_ingot", 1, 4, 10),
    e("bread", 1, 1, 20),
    e("wheat", 1, 4, 20),
    e("coal", 1, 4, 15),
    e("redstone", 1, 4, 15),
    e("lapis_lazuli", 1, 4, 15),
    e("gold_ingot", 1, 4, 5),
    e("gunpowder", 1, 4, 10),
    e("rotten_flesh", 1, 8, 10),
    e("bone", 1, 8, 10),
];

impl LootKind {
    fn table(self) -> &'static [Entry] {
        match self {
            Self::VillageHouse => VILLAGE_HOUSE,
            Self::VillageSmith => VILLAGE_SMITH,
            Self::VillageLibrary => VILLAGE_LIBRARY,
            Self::DesertTemple => DESERT_TEMPLE,
            Self::Dungeon => DUNGEON,
            Self::AncientCity => ANCIENT_CITY,
            Self::TrialChambers => TRIAL_CHAMBERS,
            Self::TrailRuins => TRAIL_RUINS,
            Self::Bastion => BASTION,
            Self::RuinedPortal => RUINED_PORTAL,
            Self::JungleTemple => JUNGLE_TEMPLE,
            Self::UnderwaterRuin => UNDERWATER_RUIN,
            Self::WoodlandMansion => WOODLAND_MANSION,
        }
    }

    /// `(min rolls, max rolls)`
    fn rolls(self) -> (i32, i32) {
        match self {
            Self::VillageHouse => (2, 5),
            Self::VillageSmith => (3, 8),
            Self::VillageLibrary => (2, 5),
            Self::DesertTemple => (2, 6),
            Self::Dungeon => (3, 7),
            Self::AncientCity => (4, 10),
            Self::TrialChambers => (3, 6),
            Self::TrailRuins => (1, 3),
            Self::Bastion => (3, 7),
            Self::RuinedPortal => (4, 8),
            Self::JungleTemple => (2, 6),
            Self::UnderwaterRuin => (1, 3),
            Self::WoodlandMansion => (2, 6),
        }
    }

    /// Every item name the table can produce.
    #[cfg(test)]
    fn item_names(self) -> impl Iterator<Item = &'static str> {
        self.table().iter().map(|entry| entry.item)
    }
}

/// Deterministically rolls the contents of a chest of `kind` for `seed`.
pub fn roll(kind: LootKind, seed: u64) -> [ItemStack; CHEST_SIZE] {
    let mut rng = Rng::new(seed, 0x1007, 0);
    let table = kind.table();
    let total: u32 = table.iter().map(|entry| entry.weight).sum();
    let (min_rolls, max_rolls) = kind.rolls();
    let mut slots = [ItemStack::EMPTY; CHEST_SIZE];
    for _ in 0..rng.range(min_rolls, max_rolls) {
        let mut pick = rng.below(u64::from(total)) as u32;
        let Some(entry) = table.iter().find(|entry| {
            if pick < entry.weight {
                true
            } else {
                pick -= entry.weight;
                false
            }
        }) else {
            continue;
        };
        let Some((id, _)) = resolve_item(entry.item) else { continue };
        let count = rng.range(i32::from(entry.min), i32::from(entry.max)) as u8;
        let mut slot = rng.below(CHEST_SIZE as u64) as usize;
        for _ in 0..CHEST_SIZE {
            if slots[slot].is_empty() {
                break;
            }
            slot = (slot + 1) % CHEST_SIZE;
        }
        slots[slot] = ItemStack::new(id, count);
    }
    slots
}

// ---------------------------------------------------------------- fill once

const MARK_FILE: &str = "structure_loot.bin";

struct Marks {
    path: PathBuf,
    filled: Mutex<HashSet<(i32, i32, i32)>>,
}

fn marks_for(dir: &Path) -> Arc<Marks> {
    static ALL: OnceLock<Mutex<HashMap<PathBuf, Arc<Marks>>>> = OnceLock::new();
    let all = ALL.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = all.lock().unwrap_or_else(|e| e.into_inner());
    guard
        .entry(dir.to_path_buf())
        .or_insert_with(|| {
            let path = dir.join(MARK_FILE);
            let mut filled = HashSet::new();
            if let Ok(bytes) = fs::read(&path) {
                for chunk in bytes.chunks_exact(12) {
                    let at = |i: usize| i32::from_be_bytes(chunk[i * 4..i * 4 + 4].try_into().unwrap());
                    filled.insert((at(0), at(1), at(2)));
                }
            }
            Arc::new(Marks { path, filled: Mutex::new(filled) })
        })
        .clone()
}

impl Marks {
    /// Marks `pos` as filled; returns whether it was newly marked.
    fn mark(&self, pos: (i32, i32, i32)) -> bool {
        let mut filled = self.filled.lock().unwrap_or_else(|e| e.into_inner());
        if !filled.insert(pos) {
            return false;
        }
        let mut bytes = Vec::with_capacity(filled.len() * 12);
        let mut all: Vec<_> = filled.iter().copied().collect();
        all.sort_unstable();
        for (x, y, z) in all {
            for value in [x, y, z] {
                bytes.extend_from_slice(&value.to_be_bytes());
            }
        }
        let _ = fs::write(&self.path, bytes);
        true
    }
}

/// Fills the chest at `pos` from its structure loot table the first time it is
/// opened. Does nothing for chests that did not generate with a structure,
/// for chests that were already filled once, or for chests that already hold
/// items. Returns whether items were added.
pub fn fill_generated_chest(store: &ChestStore, pos: (i32, i32, i32)) -> bool {
    let Some(spot) = structures::chest_spot_at(pos.0, pos.1, pos.2) else {
        return false;
    };
    fill_spot(store, pos, spot)
}

/// Like [`fill_generated_chest`] for the chests of Nether structures (bastions, ruined portals).
pub fn fill_generated_chest_nether(store: &ChestStore, pos: (i32, i32, i32)) -> bool {
    let Some(kind) = crate::worldgen::structure::dimstarts::nether_chest_at(pos.0, pos.1, pos.2) else {
        return false;
    };
    fill_spot(store, pos, structures::ChestSpot { pos: [pos.0, pos.1, pos.2], loot: kind })
}

fn fill_spot(store: &ChestStore, pos: (i32, i32, i32), spot: structures::ChestSpot) -> bool {
    let Some(dir) = store.directory() else {
        return false;
    };
    if !marks_for(dir).mark(pos) {
        return false;
    }
    if store.get(pos).iter().any(|stack| !stack.is_empty()) {
        return false;
    }
    let seed = structures::mix(
        structures::structure_seed() ^ (pos.0 as u64) ^ ((pos.1 as u64) << 21) ^ ((pos.2 as u64) << 42),
    );
    store.set(pos, roll(spot.loot, seed));
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_table_item_exists_and_rolls_are_deterministic() {
        for kind in [
            LootKind::VillageHouse,
            LootKind::VillageSmith,
            LootKind::VillageLibrary,
            LootKind::DesertTemple,
            LootKind::Dungeon,
            LootKind::AncientCity,
            LootKind::TrialChambers,
            LootKind::TrailRuins,
            LootKind::Bastion,
            LootKind::RuinedPortal,
            LootKind::JungleTemple,
            LootKind::UnderwaterRuin,
            LootKind::WoodlandMansion,
        ] {
            for name in kind.item_names() {
                assert!(resolve_item(name).is_some(), "unknown item {name}");
            }
            let a = roll(kind, 42);
            assert_eq!(a, roll(kind, 42));
            assert!(a.iter().any(|s| !s.is_empty()));
            assert_ne!(a, roll(kind, 43));
        }
    }

    #[test]
    fn generated_chest_is_filled_once() {
        let spot = (-12..12)
            .flat_map(|z| (-12..12).map(move |x| (x, z)))
            .find_map(|(x, z)| {
                crate::worldgen::features::overworld::decorator().chests_in_chunk(x, z).into_iter().next()
            })
            .expect("a monster room chest exists");
        let pos = (spot.pos[0], spot.pos[1], spot.pos[2]);
        let dir = std::env::temp_dir().join(format!("rustmc-loot-{}", rand::random::<u64>()));
        fs::create_dir_all(&dir).unwrap();
        let store = ChestStore::shared(&dir);
        assert!(store.get(pos).iter().all(|s| s.is_empty()));
        assert!(fill_generated_chest(&store, pos));
        let filled = store.get(pos);
        assert!(filled.iter().any(|s| !s.is_empty()));
        // Empty the chest: it must not be refilled, even after a reload.
        store.set(pos, [ItemStack::EMPTY; CHEST_SIZE]);
        assert!(!fill_generated_chest(&store, pos));
        assert!(store.get(pos).iter().all(|s| s.is_empty()));
        // Positions that are not generated chests are left alone.
        assert!(!fill_generated_chest(&store, (3, 70, 3)));
        let _ = fs::remove_dir_all(&dir);
    }
}
