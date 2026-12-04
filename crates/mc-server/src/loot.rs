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

impl LootKind {
    fn table(self) -> &'static [Entry] {
        match self {
            Self::VillageHouse => VILLAGE_HOUSE,
            Self::VillageSmith => VILLAGE_SMITH,
            Self::VillageLibrary => VILLAGE_LIBRARY,
            Self::DesertTemple => DESERT_TEMPLE,
            Self::Dungeon => DUNGEON,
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
        structures::STRUCTURE_SEED ^ (pos.0 as u64) ^ ((pos.1 as u64) << 21) ^ ((pos.2 as u64) << 42),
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
