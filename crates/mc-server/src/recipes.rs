//! Vanilla recipe lookup built on the generated `recipes_data` tables
//! (see `tools/gen_recipes.py`).
//!
//! Public API:
//! - [`craft`]: crafting-grid matching (shaped incl. mirroring, shapeless).
//! - [`smelting`]: furnace / blast furnace / smoker / campfire lookup.
//! - [`fuel_ticks`]: burn time of a fuel item.
//! - [`stonecutting`]: results a stonecutter offers for an input item.
//!
//! Not covered (skipped by the generator): special recipes (armor dye,
//! fireworks, maps, banners, ...), transmute (shulker dye...), smithing and
//! recipes whose result carries data components (suspicious stew).

use crate::inventory::ItemStack;
use crate::recipes_data as data;

const NONE: u16 = 0xFFFF;

/// Which cooking station a smelting lookup is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CookKind {
    Smelting = 0,
    Blasting = 1,
    Smoking = 2,
    Campfire = 3,
}

/// Result of a cooking recipe. `cook_ticks` is the total time for one item
/// (200 in a furnace, 100 in blast furnace/smoker, 600 on a campfire).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CookRecipe {
    pub result: u32,
    pub count: u8,
    pub experience: f32,
    pub cook_ticks: u32,
}

fn in_set(set: u16, item: u32) -> bool {
    item <= u16::MAX as u32 && data::INGREDIENTS[set as usize].binary_search(&(item as u16)).is_ok()
}

/// Finds the result for a crafting grid (`width` x `height`, row-major).
/// Returns `ItemStack::EMPTY` when no recipe matches.
pub fn craft(grid: &[ItemStack], width: usize, height: usize) -> ItemStack {
    debug_assert_eq!(grid.len(), width * height);
    let filled: Vec<usize> = (0..grid.len()).filter(|&i| !grid[i].is_empty()).collect();
    if filled.is_empty() {
        return ItemStack::EMPTY;
    }
    let (mut min_x, mut max_x, mut min_y, mut max_y) = (usize::MAX, 0, usize::MAX, 0);
    for &index in &filled {
        let (x, y) = (index % width, index / width);
        min_x = min_x.min(x);
        max_x = max_x.max(x);
        min_y = min_y.min(y);
        max_y = max_y.max(y);
    }
    let (box_w, box_h) = (max_x - min_x + 1, max_y - min_y + 1);
    for &(w, h, cells, result, count) in data::SHAPED {
        let (w, h) = (w as usize, h as usize);
        if w != box_w || h != box_h {
            continue;
        }
        for mirrored in [false, true] {
            let matches = (0..h).all(|y| {
                (0..w).all(|x| {
                    let rx = if mirrored { w - 1 - x } else { x };
                    let wanted = cells[y * w + rx];
                    let have = grid[(min_y + y) * width + min_x + x];
                    if wanted == NONE {
                        have.is_empty()
                    } else {
                        !have.is_empty() && in_set(wanted, have.item_id)
                    }
                })
            });
            if matches {
                return ItemStack::new(result as u32, count);
            }
        }
    }
    let items: Vec<u32> = filled.iter().map(|&i| grid[i].item_id).collect();
    for &(ings, result, count) in data::SHAPELESS {
        if ings.len() == items.len() && shapeless_match(ings, &items, &mut vec![false; items.len()]) {
            return ItemStack::new(result as u32, count);
        }
    }
    ItemStack::EMPTY
}

fn shapeless_match(ings: &[u16], items: &[u32], used: &mut Vec<bool>) -> bool {
    let Some((&first, rest)) = ings.split_first() else {
        return true;
    };
    for i in 0..items.len() {
        if !used[i] && in_set(first, items[i]) {
            used[i] = true;
            if shapeless_match(rest, items, used) {
                return true;
            }
            used[i] = false;
        }
    }
    false
}

/// Cooking recipe for `item_id` at the given station, if any.
pub fn smelting(kind: CookKind, item_id: u32) -> Option<CookRecipe> {
    data::COOKING
        .iter()
        .find(|&&(k, ing, ..)| k == kind as u8 && in_set(ing, item_id))
        .map(|&(_, _, result, count, experience, ticks)| CookRecipe {
            result: result as u32,
            count,
            experience,
            cook_ticks: ticks as u32,
        })
}

/// Burn time in ticks if `item_id` is a vanilla furnace fuel.
pub fn fuel_ticks(item_id: u32) -> Option<u32> {
    let id = u16::try_from(item_id).ok()?;
    data::FUEL.binary_search_by_key(&id, |&(i, _)| i).ok().map(|i| data::FUEL[i].1)
}

/// Stonecutter outputs `(result item id, count)` for an input item.
pub fn stonecutting(item_id: u32) -> Vec<(u32, u8)> {
    data::STONECUTTING
        .iter()
        .filter(|&&(ing, ..)| in_set(ing, item_id))
        .map(|&(_, result, count)| (result as u32, count))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn g(ids: &[u32]) -> Vec<ItemStack> {
        ids.iter().map(|&id| if id == 0 { ItemStack::EMPTY } else { ItemStack::new(id, 1) }).collect()
    }
    const PLANKS: u32 = 36;
    const STICK: u32 = 946;
    const IRON: u32 = 904;

    #[test]
    fn planks_from_any_log() {
        for log in [134, 135, 136, 148, 171] {
            let r = craft(&g(&[log, 0, 0, 0]), 2, 2);
            assert_eq!(r.count, 4, "log {log}");
            assert!((36..=47).contains(&r.item_id), "log {log} -> {}", r.item_id);
        }
        assert_eq!(craft(&g(&[134, 0, 0, 0]), 2, 2).item_id, 36);
    }

    #[test]
    fn sticks_table_chest() {
        assert_eq!(craft(&g(&[PLANKS, 0, PLANKS, 0]), 2, 2), ItemStack::new(STICK, 4));
        assert_eq!(craft(&g(&[0, PLANKS, 0, PLANKS]), 2, 2), ItemStack::new(STICK, 4));
        assert_eq!(craft(&g(&[PLANKS; 4]), 2, 2), ItemStack::new(332, 1));
        let ring = [PLANKS, PLANKS, PLANKS, PLANKS, 0, PLANKS, PLANKS, PLANKS, PLANKS];
        assert_eq!(craft(&g(&ring), 3, 3), ItemStack::new(331, 1));
        assert_eq!(craft(&g(&[PLANKS, PLANKS, PLANKS, 946]), 2, 2), ItemStack::EMPTY);
    }

    #[test]
    fn iron_pickaxe_and_axe_mirroring() {
        let pick = [IRON, IRON, IRON, 0, STICK, 0, 0, STICK, 0];
        assert_eq!(craft(&g(&pick), 3, 3), ItemStack::new(933, 1));
        let axe_l = [IRON, IRON, 0, IRON, STICK, 0, 0, STICK, 0];
        let axe_r = [0, IRON, IRON, 0, STICK, IRON, 0, STICK, 0];
        assert_eq!(craft(&g(&axe_l), 3, 3), ItemStack::new(934, 1));
        assert_eq!(craft(&g(&axe_r), 3, 3), ItemStack::new(934, 1));
    }

    #[test]
    fn shapeless() {
        assert_eq!(craft(&g(&[0, 982, IRON, 0]), 2, 2), ItemStack::new(891, 1));
        assert_eq!(craft(&g(&[1082, 0, 0, 0]), 2, 2), ItemStack::new(1066, 1));
        assert_eq!(craft(&g(&[982, 982, IRON, 0]), 2, 2), ItemStack::EMPTY);
    }

    #[test]
    fn smelting_and_fuel() {
        let r = smelting(CookKind::Smelting, 903).unwrap();
        assert_eq!((r.result, r.count, r.cook_ticks), (904, 1, 200));
        assert!((r.experience - 0.7).abs() < 1e-6);
        assert_eq!(smelting(CookKind::Blasting, 903).unwrap().cook_ticks, 100);
        assert_eq!(smelting(CookKind::Smoking, 1110).unwrap().result, 1111);
        assert_eq!(smelting(CookKind::Campfire, 1110).unwrap().cook_ticks, 600);
        assert_eq!(smelting(CookKind::Smoking, 903), None);
        assert_eq!(fuel_ticks(896), Some(1600));
        assert_eq!(fuel_ticks(897), Some(1600));
        assert_eq!(fuel_ticks(1014), Some(20000));
        assert_eq!(fuel_ticks(PLANKS), Some(300));
        assert_eq!(fuel_ticks(134), Some(300));
        assert_eq!(fuel_ticks(STICK), Some(100));
        assert_eq!(fuel_ticks(913), Some(200));
        assert_eq!(fuel_ticks(IRON), None);
    }

    #[test]
    fn stonecutter() {
        assert!(stonecutting(1).iter().any(|&(r, _)| r == 375));
    }
}
