//! Enchanting table offers (vanilla `EnchantmentMenu` / `EnchantmentHelper`
//! algorithm on a Java-compatible random generator) and the enchant action.

use crate::{
    enchant::{self, ITEM_BOOK, ITEM_ENCHANTED_BOOK},
    enchant_data::ENCHANTS,
    inventory::ItemStack,
};

/// `java.util.Random` (what vanilla's `LegacyRandomSource` is), so offers are
/// deterministic for a given enchantment seed.
#[derive(Clone, Debug)]
pub struct JavaRandom {
    seed: i64,
}

const MULTIPLIER: i64 = 0x5DEE_CE66D;
const MASK: i64 = (1 << 48) - 1;

impl JavaRandom {
    pub fn new(seed: i64) -> Self {
        Self { seed: (seed ^ MULTIPLIER) & MASK }
    }

    fn next(&mut self, bits: u32) -> i32 {
        self.seed = (self.seed.wrapping_mul(MULTIPLIER).wrapping_add(0xB)) & MASK;
        (self.seed >> (48 - bits)) as i32
    }

    pub fn next_int(&mut self, bound: i32) -> i32 {
        assert!(bound > 0, "bound must be positive");
        if bound & (-bound) == bound {
            return ((i64::from(bound) * i64::from(self.next(31))) >> 31) as i32;
        }
        loop {
            let bits = self.next(31);
            let value = bits % bound;
            if bits.wrapping_sub(value).wrapping_add(bound - 1) >= 0 {
                return value;
            }
        }
    }

    pub fn next_float(&mut self) -> f32 {
        self.next(24) as f32 / (1 << 24) as f32
    }
}

pub const MAX_BOOKSHELVES: i32 = 15;

/// Counts bookshelves (vanilla ring at distance 2, gap blocks must be empty).
pub fn count_bookshelves(mut is_empty: impl FnMut([i32; 3]) -> bool, mut is_shelf: impl FnMut([i32; 3]) -> bool) -> i32 {
    let mut count = 0;
    for dz in -1..=1 {
        for dx in -1..=1 {
            if dx == 0 && dz == 0 {
                continue;
            }
            if !(is_empty([dx, 0, dz]) && is_empty([dx, 1, dz])) {
                continue;
            }
            for dy in 0..=1 {
                if is_shelf([dx * 2, dy, dz * 2]) {
                    count += 1;
                }
                if dx != 0 && dz != 0 {
                    if is_shelf([dx * 2, dy, dz]) {
                        count += 1;
                    }
                    if is_shelf([dx, dy, dz * 2]) {
                        count += 1;
                    }
                }
            }
        }
    }
    count
}

/// Level requirement of option `slot` (vanilla `getEnchantmentCost`).
pub fn option_cost(rng: &mut JavaRandom, slot: usize, bookshelves: i32, enchantability: u8) -> i32 {
    if enchantability == 0 {
        return 0;
    }
    let shelves = bookshelves.min(MAX_BOOKSHELVES);
    let base = rng.next_int(8) + 1 + (shelves >> 1) + rng.next_int(shelves + 1);
    match slot {
        0 => (base / 3).max(1),
        1 => base * 2 / 3 + 1,
        _ => base.max(shelves * 2),
    }
}

fn min_cost(id: u8, level: i32) -> i32 {
    let d = &ENCHANTS[usize::from(id)];
    d.min_base + d.min_per * (level - 1)
}

fn max_cost(id: u8, level: i32) -> i32 {
    let d = &ENCHANTS[usize::from(id)];
    d.max_base + d.max_per * (level - 1)
}

/// Enchantments (with the highest fitting level) available at `cost`.
pub fn available(item: u32, cost: i32) -> Vec<(u8, u8)> {
    let mut out = Vec::new();
    for (index, d) in ENCHANTS.iter().enumerate() {
        let id = index as u8;
        if !d.in_table || !enchant::is_primary(id, item) {
            continue;
        }
        for level in (1..=i32::from(d.max_level)).rev() {
            if cost >= min_cost(id, level) && cost <= max_cost(id, level) {
                out.push((id, level as u8));
                break;
            }
        }
    }
    out
}

fn pick_weighted(rng: &mut JavaRandom, list: &[(u8, u8)]) -> usize {
    let total: i32 = list.iter().map(|&(id, _)| i32::from(ENCHANTS[usize::from(id)].weight)).sum();
    let mut roll = rng.next_int(total);
    for (index, &(id, _)) in list.iter().enumerate() {
        roll -= i32::from(ENCHANTS[usize::from(id)].weight);
        if roll < 0 {
            return index;
        }
    }
    list.len() - 1
}

/// The enchantments an option of power `cost` yields (vanilla
/// `selectEnchantment`).
pub fn select_enchantments(rng: &mut JavaRandom, item: u32, cost: i32) -> Vec<(u8, u8)> {
    let enchantability = i32::from(enchant::enchantability(item));
    if enchantability <= 0 {
        return Vec::new();
    }
    let mut level = cost + 1 + rng.next_int(enchantability / 4 + 1) + rng.next_int(enchantability / 4 + 1);
    let factor = (rng.next_float() + rng.next_float() - 1.0) * 0.15;
    level = ((level as f32 * (1.0 + factor)).round() as i32).clamp(1, i32::MAX);
    let mut possible = available(item, level);
    let mut result = Vec::new();
    if possible.is_empty() {
        return result;
    }
    let first = possible[pick_weighted(rng, &possible)];
    result.push(first);
    let mut last = first;
    while rng.next_int(50) <= level {
        possible.retain(|&(id, _)| enchant::compatible(last.0, id));
        if possible.is_empty() {
            break;
        }
        last = possible[pick_weighted(rng, &possible)];
        result.push(last);
        level /= 2;
    }
    result
}

/// One of the three displayed options.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Offer {
    /// Required experience level (0 = no offer).
    pub cost: i32,
    /// Hint shown to the player: `(enchantment id, level)`.
    pub clue: Option<(u8, u8)>,
}

/// The three offers of `item` for an enchantment `seed` and bookshelf count.
pub fn offers(seed: i32, item: &ItemStack, bookshelves: i32) -> [Offer; 3] {
    let mut result = [Offer::default(); 3];
    if item.is_empty() || item.is_enchanted() || item.count != 1 {
        return result;
    }
    let enchantability = enchant::enchantability(item.item_id);
    if enchantability == 0 {
        return result;
    }
    let mut rng = JavaRandom::new(i64::from(seed));
    for slot in 0..3 {
        let cost = option_cost(&mut rng, slot, bookshelves, enchantability);
        result[slot].cost = if cost < slot as i32 + 1 { 0 } else { cost };
    }
    for slot in 0..3 {
        if result[slot].cost > 0 {
            let mut rng = JavaRandom::new(i64::from(seed) + slot as i64);
            let list = select_enchantments(&mut rng, item.item_id, result[slot].cost);
            if !list.is_empty() {
                let pick = list[rng.next_int(list.len() as i32) as usize];
                result[slot].clue = Some(pick);
            }
        }
    }
    result
}

/// Result of using option `slot`: the enchanted stack, or `None` when the
/// option is unavailable.
pub fn enchant_item(seed: i32, slot: usize, item: &ItemStack, offer: Offer) -> Option<ItemStack> {
    if offer.cost <= 0 || item.is_empty() || item.is_enchanted() || slot > 2 {
        return None;
    }
    let mut rng = JavaRandom::new(i64::from(seed) + slot as i64);
    let mut list = select_enchantments(&mut rng, item.item_id, offer.cost);
    if list.is_empty() {
        return None;
    }
    let book = item.item_id == ITEM_BOOK;
    if book && list.len() > 1 {
        list.remove(rng.next_int(list.len() as i32) as usize);
    }
    let mut result = *item;
    if book {
        result = ItemStack { item_id: ITEM_ENCHANTED_BOOK, ..result };
    }
    result.set_enchantments(&list);
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn java_random_matches_the_reference_sequence() {
        // Verified against a reference implementation of java.util.Random:
        // new Random(42).nextInt(10) -> 0, 3, 8, 4, 0 and nextInt(100) -> 30, 63, 48, 84, 70.
        let mut rng = JavaRandom::new(42);
        let values: Vec<i32> = (0..5).map(|_| rng.next_int(10)).collect();
        assert_eq!(values, vec![0, 3, 8, 4, 0]);
        let mut rng = JavaRandom::new(42);
        let values: Vec<i32> = (0..5).map(|_| rng.next_int(100)).collect();
        assert_eq!(values, vec![30, 63, 48, 84, 70]);
    }

    #[test]
    fn offers_are_deterministic_and_scale_with_bookshelves() {
        let sword = ItemStack::new(931, 1);
        let a = offers(12345, &sword, 15);
        let b = offers(12345, &sword, 15);
        assert_eq!(a, b);
        assert!(a[2].cost >= 30, "{a:?}");
        assert!(a[2].cost <= 30);
        assert!(a[0].cost >= 1 && a[0].cost <= 10);
        assert!(a[0].cost <= a[1].cost && a[1].cost <= a[2].cost);
        let none = offers(12345, &sword, 0);
        assert!(none[2].cost <= 8, "{none:?}");
        for offer in a {
            if let Some((id, level)) = offer.clue {
                assert!(enchant::is_primary(id, 931));
                assert!(level >= 1);
            }
        }
        // different seeds usually change the offers
        let differs = (1..20).any(|seed| offers(seed, &sword, 15) != a);
        assert!(differs);
    }

    #[test]
    fn non_enchantable_or_enchanted_items_get_no_offers() {
        assert_eq!(offers(1, &ItemStack::new(1, 1), 15), [Offer::default(); 3]);
        let mut sword = ItemStack::new(931, 1);
        sword.set_enchant(enchant::ids::SHARPNESS, 1);
        assert_eq!(offers(1, &sword, 15), [Offer::default(); 3]);
        assert_eq!(offers(1, &ItemStack::new(931, 2), 15), [Offer::default(); 3]);
    }

    #[test]
    fn enchanting_applies_the_previewed_enchantment() {
        let sword = ItemStack::new(931, 1);
        let seed = 777;
        let list = offers(seed, &sword, 15);
        for slot in 0..3 {
            if list[slot].cost == 0 {
                continue;
            }
            let result = enchant_item(seed, slot, &sword, list[slot]).expect("offer enchants");
            assert!(result.is_enchanted());
            let clue = list[slot].clue.expect("clue");
            assert_eq!(result.enchant_level(clue.0), clue.1, "clue is part of the result");
            assert_eq!(enchant_item(seed, slot, &sword, list[slot]), Some(result)); // deterministic
        }
    }

    #[test]
    fn books_become_enchanted_books_with_one_enchantment() {
        let book = ItemStack::new(ITEM_BOOK, 1);
        let seed = 99;
        let list = offers(seed, &book, 15);
        assert!(list[2].cost > 0);
        let result = enchant_item(seed, 2, &book, list[2]).unwrap();
        assert_eq!(result.item_id, ITEM_ENCHANTED_BOOK);
        assert!(result.is_enchanted());
        assert_eq!(result.enchantments().len(), 1);
    }

    #[test]
    fn available_enchantments_respect_levels_and_primary_items() {
        let pool = available(931, 30);
        assert!(pool.iter().any(|&(id, _)| id == enchant::ids::SHARPNESS));
        assert!(!pool.iter().any(|&(id, _)| id == enchant::ids::MENDING)); // treasure
        assert!(!pool.iter().any(|&(id, _)| id == enchant::ids::PROTECTION));
        let sharp = pool.iter().find(|&&(id, _)| id == enchant::ids::SHARPNESS).unwrap();
        assert_eq!(sharp.1, 3); // min 1+11*2=23 <= 30 <= max 21+22=43; level 4 min 34
    }

    #[test]
    fn bookshelf_counting_uses_the_vanilla_ring() {
        // Full ring: every position in the 5x5 ring is a shelf, gaps empty.
        let count = count_bookshelves(
            |p| p[0].abs() <= 1 && p[2].abs() <= 1 && p[1] >= 0,
            |p| p[1] >= 0 && p[1] <= 1 && (p[0].abs() == 2 || p[2].abs() == 2) && p[0].abs() <= 2 && p[2].abs() <= 2,
        );
        assert_eq!(count, 32);
    }
}
