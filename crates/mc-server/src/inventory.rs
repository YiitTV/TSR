#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ItemStack {
    pub item_id: u32,
    pub count: u8,
}

impl ItemStack {
    pub fn is_empty(self) -> bool {
        self.count == 0 || self.item_id == 0
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Inventory {
    pub hotbar: [ItemStack; 9],
    pub selected: u8,
}

impl Inventory {
    pub fn add(&mut self, item_id: u32, mut count: u8) -> (u8, Vec<usize>) {
        if item_id == 0 || count == 0 {
            return (0, Vec::new());
        }
        let requested = count;
        let mut changed = Vec::new();
        for (index, slot) in self.hotbar.iter_mut().enumerate() {
            if count == 0 {
                break;
            }
            if !slot.is_empty() && slot.item_id != item_id {
                continue;
            }
            if slot.is_empty() {
                slot.item_id = item_id;
                slot.count = 0;
            }
            let added = count.min(64 - slot.count);
            if added > 0 {
                slot.count += added;
                count -= added;
                changed.push(index);
            }
        }
        (requested - count, changed)
    }

    pub fn selected_slot(&self) -> ItemStack {
        self.hotbar[usize::from(self.selected)]
    }

    pub fn selected_slot_mut(&mut self) -> &mut ItemStack {
        &mut self.hotbar[usize::from(self.selected)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stacks_items_before_using_another_slot() {
        let mut inventory = Inventory::default();
        assert_eq!(inventory.add(28, 65), (65, vec![0, 1]));
        assert_eq!(inventory.hotbar[0].count, 64);
        assert_eq!(inventory.hotbar[1].count, 1);
    }
}
