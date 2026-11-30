//! Anvil (combine / repair / rename with level costs) and grindstone
//! (disenchant, merge, refund experience) result computation.

use rand::Rng;

use crate::{
    enchant::{self, ITEM_BOOK},
    enchant_data::ENCHANTS,
    inventory::ItemStack,
};

/// Costs at or above this are "Too Expensive!" in survival.
pub const TOO_EXPENSIVE: i32 = 40;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct AnvilResult {
    pub output: ItemStack,
    /// Experience levels the player pays.
    pub cost: i32,
    /// Items consumed from the right slot when repairing with a material
    /// (0 = the whole right stack is consumed).
    pub material_used: u8,
}

/// Vanilla `AnvilMenu.calculateIncreasedRepairCost`.
pub fn increased_repair_cost(cost: u16) -> u16 {
    cost.saturating_mul(2).saturating_add(1)
}

/// Computes the anvil output. `name` is the text in the rename field (empty =
/// keep / remove the name); `creative` lifts the "too expensive" limit.
pub fn compute(left: &ItemStack, right: &ItemStack, name: &str, creative: bool) -> AnvilResult {
    let none = AnvilResult::default();
    if left.is_empty() {
        return none;
    }
    let mut result = *left;
    let mut cost: i32 = 0;
    let mut tax: i32 = i32::from(left.meta.repair_cost);
    let mut material_used: u8 = 0;
    let mut enchants = left.enchantments();

    if !right.is_empty() {
        tax += i32::from(right.meta.repair_cost);
        let right_is_book = right.is_enchanted_book() && right.is_enchanted();
        let max = i32::from(left.max_damage());
        if left.is_damageable() && enchant::repair_materials(left.item_id).contains(&right.item_id) {
            let quarter = max / 4;
            let mut remaining = i32::from(result.meta.damage);
            let mut step = remaining.min(quarter);
            if step <= 0 {
                return none;
            }
            let mut used = 0_u8;
            while step > 0 && used < right.count {
                remaining -= step;
                cost += 1;
                used += 1;
                step = remaining.min(quarter);
            }
            result.meta.damage = remaining.max(0) as u16;
            material_used = used;
        } else {
            if !right_is_book && (result.item_id != right.item_id || !left.is_damageable()) {
                return none;
            }
            if left.is_damageable() && !right_is_book {
                let left_left = max - i32::from(left.meta.damage);
                let right_left = i32::from(right.max_damage()) - i32::from(right.meta.damage);
                let bonus = right_left + max * 12 / 100;
                let new_damage = (max - (left_left + bonus)).max(0);
                if new_damage < i32::from(result.meta.damage) {
                    result.meta.damage = new_damage as u16;
                    cost += 2;
                }
            }
            let mut any_applied = false;
            let mut any_incompatible = false;
            for (id, level) in right.enchantments() {
                let existing = enchants.iter().find(|&&(e, _)| e == id).map_or(0, |&(_, l)| l);
                let mut new_level = if existing == level { level.saturating_add(1) } else { level.max(existing) };
                let max_level = ENCHANTS[usize::from(id)].max_level;
                if new_level > max_level {
                    new_level = max_level;
                }
                let mut ok = enchant::is_supported(id, left.item_id) || left.is_enchanted_book();
                for &(other, _) in &enchants {
                    if other != id && !enchant::compatible(id, other) {
                        ok = false;
                        cost += 1;
                    }
                }
                if !ok {
                    any_incompatible = true;
                    continue;
                }
                any_applied = true;
                enchants.retain(|&(e, _)| e != id);
                enchants.push((id, new_level));
                let mut fee = i32::from(ENCHANTS[usize::from(id)].anvil_cost);
                if right_is_book {
                    fee = (fee / 2).max(1);
                }
                cost += fee * i32::from(new_level);
                if left.count > 1 {
                    cost = TOO_EXPENSIVE;
                }
            }
            if any_incompatible && !any_applied {
                return none;
            }
        }
    }

    let mut rename_cost = 0;
    let wanted = name.trim();
    if !wanted.is_empty() {
        if left.custom_name().as_deref() != Some(wanted) {
            rename_cost = 1;
            cost += 1;
            result.set_custom_name(Some(wanted));
        }
    } else if left.custom_name().is_some() {
        rename_cost = 1;
        cost += 1;
        result.set_custom_name(None);
    }

    let mut total = tax + cost;
    if rename_cost == cost && rename_cost > 0 && total >= TOO_EXPENSIVE {
        total = TOO_EXPENSIVE - 1;
    }
    if total >= TOO_EXPENSIVE && !creative {
        return none;
    }
    result.set_enchantments(&enchants);
    if result == *left && rename_cost == 0 {
        return none;
    }
    let mut repair = result.meta.repair_cost;
    if repair < right.meta.repair_cost {
        repair = right.meta.repair_cost;
    }
    if rename_cost != cost || rename_cost == 0 {
        repair = increased_repair_cost(repair);
    }
    result.meta.repair_cost = repair;
    AnvilResult { output: result, cost: total.max(1), material_used }
}

/// Whether the player may take the anvil result.
pub fn may_take(result: &AnvilResult, levels: i32, creative: bool) -> bool {
    !result.output.is_empty() && result.cost > 0 && (creative || levels >= result.cost)
}

// ---------------------------------------------------------------------------
// Grindstone
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct GrindResult {
    pub output: ItemStack,
    /// Base experience before halving/rounding (sum of min costs).
    pub xp_base: i32,
}

/// Items the grindstone accepts.
pub fn grindable(stack: &ItemStack) -> bool {
    !stack.is_empty() && (stack.is_damageable() || stack.is_enchanted())
}

fn strip(stack: &ItemStack) -> (ItemStack, i32) {
    let mut out = *stack;
    let mut xp = 0;
    let mut kept = Vec::new();
    for (id, level) in stack.enchantments() {
        let def = &ENCHANTS[usize::from(id)];
        if def.curse {
            kept.push((id, level));
        } else {
            xp += def.min_base + def.min_per * (i32::from(level) - 1);
        }
    }
    out.set_enchantments(&kept);
    out.meta.repair_cost = 0;
    if out.is_enchanted_book() && kept.is_empty() {
        out = ItemStack { item_id: ITEM_BOOK, ..out };
    }
    (out, xp)
}

pub fn grind(top: &ItemStack, bottom: &ItemStack) -> GrindResult {
    let none = GrindResult::default();
    if top.is_empty() && bottom.is_empty() {
        return none;
    }
    if top.count > 1 || bottom.count > 1 {
        return none;
    }
    if (!top.is_empty() && !grindable(top)) || (!bottom.is_empty() && !grindable(bottom)) {
        return none;
    }
    if !top.is_empty() && !bottom.is_empty() {
        if top.item_id != bottom.item_id {
            return none;
        }
        let max = i32::from(top.max_damage());
        if max == 0 {
            return none; // two books cannot be merged
        }
        let left = (max - i32::from(top.meta.damage)) + (max - i32::from(bottom.meta.damage)) + max * 5 / 100;
        let damage = (max - left).max(0);
        let (mut a, xa) = strip(top);
        let (b, xb) = strip(bottom);
        // keep curses of both
        let mut curses = a.enchantments();
        for e in b.enchantments() {
            if !curses.iter().any(|&(id, _)| id == e.0) {
                curses.push(e);
            }
        }
        a.set_enchantments(&curses);
        a.meta.damage = damage as u16;
        return GrindResult { output: a, xp_base: xa + xb };
    }
    let source = if top.is_empty() { bottom } else { top };
    let (out, xp) = strip(source);
    GrindResult { output: out, xp_base: xp }
}

/// Experience points released when the grindstone result is taken.
pub fn grind_xp(xp_base: i32, rng: &mut impl Rng) -> i32 {
    if xp_base <= 0 {
        return 0;
    }
    let half = (f64::from(xp_base) / 2.0).ceil() as i32;
    half + rng.gen_range(0..half.max(1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::enchant::{ids, ITEM_ENCHANTED_BOOK};
    use rand::{SeedableRng, rngs::StdRng};

    fn enchanted(item: u32, list: &[(u8, u8)]) -> ItemStack {
        let mut stack = ItemStack::new(item, 1);
        stack.set_enchantments(list);
        stack
    }

    fn book(list: &[(u8, u8)]) -> ItemStack {
        enchanted(ITEM_ENCHANTED_BOOK, list)
    }

    #[test]
    fn book_enchanting_costs_level_times_halved_anvil_cost() {
        // iron sword + sharpness III book: anvil cost 1 -> max(1, 0) * 3 = 3.
        let sword = ItemStack::new(931, 1);
        let result = compute(&sword, &book(&[(ids::SHARPNESS, 3)]), "", false);
        assert_eq!(result.cost, 3);
        assert_eq!(result.output.enchant_level(ids::SHARPNESS), 3);
        assert_eq!(result.output.meta.repair_cost, 1);
        // unbreaking III: anvil cost 2 -> 1 * 3 = 3
        let result = compute(&sword, &book(&[(ids::UNBREAKING, 3)]), "", false);
        assert_eq!(result.cost, 3);
        // mending: anvil cost 4 -> 2 * 1
        let result = compute(&sword, &book(&[(ids::MENDING, 1)]), "", false);
        assert_eq!(result.cost, 2);
    }

    #[test]
    fn equal_levels_merge_up_and_incompatible_ones_cost_extra() {
        let a = enchanted(931, &[(ids::SHARPNESS, 2)]);
        let result = compute(&a, &enchanted(931, &[(ids::SHARPNESS, 2)]), "", false);
        assert_eq!(result.output.enchant_level(ids::SHARPNESS), 3);
        // sharpness + smite: incompatible and nothing else to add -> no result
        let result = compute(&a, &book(&[(ids::SMITE, 2)]), "", false);
        assert_eq!(result.output, ItemStack::EMPTY);
        // an incompatible enchant next to a good one still charges 1 for the bad one
        let result = compute(&a, &book(&[(ids::SMITE, 2), (ids::UNBREAKING, 1)]), "", false);
        assert_eq!(result.output.enchant_level(ids::UNBREAKING), 1);
        assert_eq!(result.output.enchant_level(ids::SMITE), 0);
        assert_eq!(result.cost, 1 + 1 /* unbreaking */);
        // books refuse items they cannot enchant
        let result = compute(&ItemStack::new(1, 1), &book(&[(ids::SHARPNESS, 1)]), "", false);
        assert_eq!(result.output, ItemStack::EMPTY);
    }

    #[test]
    fn prior_work_penalty_grows_and_adds_to_the_cost() {
        let mut sword = ItemStack::new(931, 1);
        sword.meta.repair_cost = 7;
        let result = compute(&sword, &book(&[(ids::UNBREAKING, 1)]), "", false);
        assert_eq!(result.cost, 7 + 1);
        assert_eq!(result.output.meta.repair_cost, 15);
        // too expensive in survival, fine in creative
        sword.meta.repair_cost = 63;
        let result = compute(&sword, &book(&[(ids::SHARPNESS, 5)]), "", false);
        assert_eq!(result.output, ItemStack::EMPTY);
        let result = compute(&sword, &book(&[(ids::SHARPNESS, 5)]), "", true);
        assert!(!result.output.is_empty());
        assert!(may_take(&result, 0, true));
        assert!(!may_take(&result, 10, false));
    }

    #[test]
    fn material_and_combine_repair() {
        let mut pick = ItemStack::new(933, 1); // iron pickaxe, 250
        pick.meta.damage = 100;
        let ingots = ItemStack::new(904, 3);
        let result = compute(&pick, &ingots, "", false);
        assert_eq!(result.output.damage(), 100 - 62 - 38); // quarter = 62, then min(38,62)
        assert_eq!(result.material_used, 2);
        assert_eq!(result.cost, 2);
        // two damaged pickaxes: left 150 + right 200 + 30 => damage 0 (capped)
        let mut other = ItemStack::new(933, 1);
        other.meta.damage = 50;
        let result = compute(&pick, &other, "", false);
        assert_eq!(result.output.damage(), 0);
        assert_eq!(result.cost, 2);
        // a wrong item does nothing
        assert_eq!(compute(&pick, &ItemStack::new(28, 1), "", false).output, ItemStack::EMPTY);
    }

    #[test]
    fn rename_costs_one_level_and_is_capped_below_forty() {
        let sword = ItemStack::new(931, 1);
        let result = compute(&sword, &ItemStack::EMPTY, "Excalibur", false);
        assert_eq!(result.cost, 1);
        assert_eq!(result.output.custom_name().as_deref(), Some("Excalibur"));
        assert_eq!(result.output.meta.repair_cost, 0); // pure rename adds no penalty
        // renaming back to nothing removes it
        let again = compute(&result.output, &ItemStack::EMPTY, "", false);
        assert_eq!(again.output.custom_name(), None);
        // rename of a heavily worked item stays at 39
        let mut worked = ItemStack::new(931, 1);
        worked.meta.repair_cost = 100;
        let result = compute(&worked, &ItemStack::EMPTY, "x", false);
        assert_eq!(result.cost, 39);
        // nothing to do without a name change
        assert_eq!(compute(&sword, &ItemStack::EMPTY, "", false).output, ItemStack::EMPTY);
    }

    #[test]
    fn grindstone_removes_enchantments_and_pays_xp() {
        let sword = enchanted(931, &[(ids::SHARPNESS, 3), (ids::BINDING_CURSE, 1)]);
        let result = grind(&sword, &ItemStack::EMPTY);
        assert_eq!(result.output.enchantments(), vec![(ids::BINDING_CURSE, 1)]);
        assert_eq!(result.xp_base, 1 + 11 * 2); // sharpness III min cost
        let mut rng = StdRng::seed_from_u64(1);
        let xp = grind_xp(result.xp_base, &mut rng);
        assert!((12..24).contains(&xp), "{xp}");
        // enchanted book becomes a plain book
        let result = grind(&ItemStack::EMPTY, &book(&[(ids::UNBREAKING, 2)]));
        assert_eq!(result.output.item_id, ITEM_BOOK);
        assert!(!result.output.is_enchanted());
        // plain item: nothing to grind
        assert_eq!(grind(&ItemStack::new(28, 1), &ItemStack::EMPTY).output, ItemStack::EMPTY);
    }

    #[test]
    fn grindstone_merges_two_damaged_items() {
        let mut a = ItemStack::new(933, 1);
        a.meta.damage = 200;
        let mut b = ItemStack::new(933, 1);
        b.meta.damage = 220;
        let result = grind(&a, &b);
        // 50 + 30 + 12 = 92 left -> damage 158
        assert_eq!(result.output.damage(), 158);
        assert_eq!(grind(&a, &ItemStack::new(938, 1)).output, ItemStack::EMPTY);
    }
}
