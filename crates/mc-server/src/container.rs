//! Inventory windows: click handling, crafting grids, chests and their
//! persistence, plus the packet glue used by `connection.rs`.

use std::{
    collections::{HashMap, HashSet},
    fs,
    ops::Range,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
};

use mc_protocol::{
    codec::{PacketReader, PacketWriter},
    play::{self, ContainerClick, CreativeSlot, HashedStack},
    transport::Transport,
};
use mc_protocol::slot as play_slot;
use tokio::net::TcpStream;
use tracing::{debug, warn};

use crate::{
    anvil,
    connection::ConnectionError,
    brewing::{self, BrewingStore},
    enchant, enchanting,
    furnace::{self, FurnaceStore},
    hopper::{self, BoxKind, SlotStore},
    inventory::{self, Inventory, ItemStack, armor_slot, craft},
    recipes::CookKind,
    world::{PlayerState, World},
};

pub const CHEST_SIZE: usize = 27;
pub type BlockPos = (i32, i32, i32);
type ServerTransport = Transport<TcpStream>;

/// Block state ids of 1.21.11 (PrismarineJS minecraft-data blocks.json).
const CRAFTING_TABLE_STATE: u32 = 5109;
const CHEST_STATES: std::ops::RangeInclusive<u32> = 3786..=3809;

pub fn is_crafting_table(state: u32) -> bool {
    state == CRAFTING_TABLE_STATE
}

pub fn is_chest(state: u32) -> bool {
    CHEST_STATES.contains(&state)
}

// ---------------------------------------------------------------------------
// Chest persistence
// ---------------------------------------------------------------------------

const CHEST_FILE_VERSION: u8 = 1;
const MAX_CHESTS: i32 = 1_000_000;

/// Contents of every chest of one world, stored in `containers.bin` under the
/// world folder (separate from the chunk format).
pub struct ChestStore {
    path: PathBuf,
    chests: Mutex<HashMap<BlockPos, [ItemStack; CHEST_SIZE]>>,
    writable: bool,
}

impl ChestStore {
    /// Returns the process-wide store for a world folder, so that several
    /// connections share the same contents.
    pub fn shared(root: &Path) -> Arc<ChestStore> {
        static STORES: OnceLock<Mutex<HashMap<PathBuf, Arc<ChestStore>>>> = OnceLock::new();
        let mut stores = STORES
            .get_or_init(|| Mutex::new(HashMap::new()))
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(store) = stores.get(root) {
            return store.clone();
        }
        let store = Arc::new(Self::open(root));
        if store.writable {
            stores.insert(root.to_path_buf(), store.clone());
        }
        store
    }

    pub(crate) fn ensure_available(root: &Path) -> std::io::Result<()> {
        let store = Self::shared(root);
        if !store.writable {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("unreadable chest store at {}", store.path.display()),
            ));
        }
        Ok(())
    }

    pub fn open(root: &Path) -> Self {
        let path = root.join("containers.bin");
        let (chests, writable) = match fs::read(&path) {
            Ok(bytes) => match decode_chests(&bytes) {
                Some(chests) => (chests, true),
                None => {
                    warn!(path = %path.display(), "chest file is unreadable; preserving it and disabling writes");
                    (HashMap::new(), false)
                }
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (HashMap::new(), true),
            Err(error) => {
                warn!(path = %path.display(), %error, "could not read chest file; disabling writes");
                (HashMap::new(), false)
            }
        };
        Self {
            path,
            chests: Mutex::new(chests),
            writable,
        }
    }

    /// Folder holding `containers.bin` (also used for structure loot marks).
    pub fn directory(&self) -> Option<&Path> {
        self.path.parent()
    }

    pub fn get(&self, pos: BlockPos) -> [ItemStack; CHEST_SIZE] {
        self.chests
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .get(&pos)
            .copied()
            .unwrap_or([ItemStack::EMPTY; CHEST_SIZE])
    }

    pub fn set(&self, pos: BlockPos, items: [ItemStack; CHEST_SIZE]) {
        if !self.writable {
            warn!(path = %self.path.display(), "not saving chest contents because its existing file could not be read");
            return;
        }
        let mut chests = self.chests.lock().unwrap_or_else(|error| error.into_inner());
        if items.iter().all(|stack| stack.is_empty()) {
            if chests.remove(&pos).is_none() {
                return;
            }
        } else if chests.get(&pos) == Some(&items) {
            return;
        } else {
            chests.insert(pos, items);
        }
        let bytes = encode_chests(&chests);
        let temporary = self.path.with_extension("tmp");
        let result = fs::write(&temporary, bytes).and_then(|()| fs::rename(&temporary, &self.path));
        if let Err(error) = result {
            warn!(%error, "could not save chest contents");
        }
    }
}

fn encode_chests(chests: &HashMap<BlockPos, [ItemStack; CHEST_SIZE]>) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_u8(CHEST_FILE_VERSION);
    writer.put_varint(chests.len() as i32);
    let mut positions: Vec<_> = chests.keys().copied().collect();
    positions.sort_unstable();
    for pos in positions {
        writer.put_i32(pos.0);
        writer.put_i32(pos.1);
        writer.put_i32(pos.2);
        for stack in chests[&pos] {
            writer.put_varint(enchant::stored_id(&stack));
            writer.put_varint(i32::from(stack.count));
            enchant::write_meta_tail(&mut writer, &stack);
        }
    }
    writer.into_inner()
}

fn decode_chests(bytes: &[u8]) -> Option<HashMap<BlockPos, [ItemStack; CHEST_SIZE]>> {
    let mut reader = PacketReader::new(bytes);
    if reader.read_u8().ok()? != CHEST_FILE_VERSION {
        return None;
    }
    let count = reader.read_varint().ok()?;
    if !(0..=MAX_CHESTS).contains(&count) {
        return None;
    }
    let mut chests = HashMap::new();
    for _ in 0..count {
        let pos = (
            reader.read_i32().ok()?,
            reader.read_i32().ok()?,
            reader.read_i32().ok()?,
        );
        let mut items = [ItemStack::EMPTY; CHEST_SIZE];
        for stack in &mut items {
            let (item_id, has_meta) = enchant::split_stored_id(reader.read_varint().ok()?)?;
            let amount = reader.read_varint().ok()?;
            if !(0..=64).contains(&amount) {
                return None;
            }
            *stack = ItemStack::new(item_id, amount as u8);
            if has_meta {
                let meta = enchant::read_meta_tail(&mut reader).ok()?;
                if !stack.is_empty() {
                    stack.meta = meta;
                }
            }
        }
        chests.insert(pos, items);
    }
    reader.finish().ok()?;
    Some(chests)
}

// ---------------------------------------------------------------------------
// Menu (one open window) and click semantics
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    /// The player's own inventory window (id 0, 2x2 crafting).
    Player,
    /// Crafting table: slots 0 output, 1-9 grid, 10-36 main, 37-45 hotbar.
    Crafting,
    /// Single chest: slots 0-26 chest, 27-53 main, 54-62 hotbar.
    Chest,
    /// Furnace / blast furnace / smoker: slots 0 input, 1 fuel, 2 output,
    /// 3-29 main, 30-38 hotbar.
    Furnace(CookKind),
    /// Enchanting table: slots 0 item, 1 lapis, 2-28 main, 29-37 hotbar.
    Enchanting,
    /// Anvil: slots 0 left, 1 right, 2 result, 3-29 main, 30-38 hotbar.
    Anvil,
    /// Grindstone: slots 0 top, 1 bottom, 2 result, 3-29 main, 30-38 hotbar.
    Grindstone,
    /// Brewing stand: slots 0-2 bottles, 3 ingredient, 4 fuel, 5-31 main, 32-40 hotbar.
    Brewing,
    /// Villager trading: slots 0-1 payment, 2 result, 3-29 main, 30-38 hotbar.
    Merchant,
    /// Hopper: slots 0-4, 5-31 main, 32-40 hotbar.
    Hopper,
    /// Dispenser / dropper: slots 0-8, 9-35 main, 36-44 hotbar.
    Dispenser,
}

/// State of the enchanting table / anvil / grindstone windows.
#[derive(Clone, Debug, Default)]
pub struct Special {
    /// Anvil rename field.
    pub name: String,
    pub anvil: anvil::AnvilResult,
    pub grind: anvil::GrindResult,
    pub seed: i32,
    pub bookshelves: i32,
    pub offers: [enchanting::Offer; 3],
    /// Player experience level and creative flag (set before each click).
    pub levels: i32,
    pub creative: bool,
    /// Levels the player must pay after the last action.
    pub spent_levels: i32,
    /// Experience points released by the grindstone.
    pub xp_reward: i32,
    /// Villager trade state (merchant windows).
    pub merchant: crate::trading::MerchantMenu,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Loc {
    Top(usize),
    Inv(usize),
}

#[derive(Clone, Debug)]
struct Drag {
    kind: u8,
    slots: Vec<usize>,
}

#[derive(Clone, Debug)]
pub struct Menu {
    pub kind: Kind,
    pub window_id: i32,
    pub state_id: i32,
    pub cursor: ItemStack,
    top: Vec<ItemStack>,
    pub chest_pos: Option<BlockPos>,
    pub special: Special,
    drag: Option<Drag>,
    /// Stacks thrown out of the window (click outside, drop key); the
    /// connection turns them into item entities after each click.
    pub dropped: Vec<ItemStack>,
}

impl Menu {
    pub fn player(state_id: i32) -> Self {
        Self {
            kind: Kind::Player,
            window_id: 0,
            state_id,
            cursor: ItemStack::EMPTY,
            top: Vec::new(),
            chest_pos: None,
            special: Special::default(),
            drag: None,
            dropped: Vec::new(),
        }
    }

    pub fn len(&self) -> usize {
        match self.kind {
            Kind::Player | Kind::Crafting => inventory::SLOT_COUNT,
            Kind::Chest => CHEST_SIZE + 36,
            Kind::Furnace(_) | Kind::Anvil | Kind::Grindstone | Kind::Merchant => 3 + 36,
            Kind::Enchanting => 2 + 36,
            Kind::Brewing | Kind::Hopper => 5 + 36,
            Kind::Dispenser => 9 + 36,
        }
    }

    fn loc(&self, slot: usize) -> Loc {
        match self.kind {
            Kind::Player => Loc::Inv(slot),
            Kind::Crafting => match slot {
                0..=9 => Loc::Top(slot),
                10..=36 => Loc::Inv(slot - 10 + 9),
                _ => Loc::Inv(slot - 37 + 36),
            },
            Kind::Chest => match slot {
                0..=26 => Loc::Top(slot),
                27..=53 => Loc::Inv(slot - 27 + 9),
                _ => Loc::Inv(slot - 54 + 36),
            },
            Kind::Furnace(_) | Kind::Anvil | Kind::Grindstone | Kind::Merchant => match slot {
                0..=2 => Loc::Top(slot),
                3..=29 => Loc::Inv(slot - 3 + 9),
                _ => Loc::Inv(slot - 30 + 36),
            },
            Kind::Enchanting => match slot {
                0..=1 => Loc::Top(slot),
                2..=28 => Loc::Inv(slot - 2 + 9),
                _ => Loc::Inv(slot - 29 + 36),
            },
            Kind::Brewing | Kind::Hopper => match slot {
                0..=4 => Loc::Top(slot),
                5..=31 => Loc::Inv(slot - 5 + 9),
                _ => Loc::Inv(slot - 32 + 36),
            },
            Kind::Dispenser => match slot {
                0..=8 => Loc::Top(slot),
                _ => Loc::Inv(slot),
            },
        }
    }

    fn get(&self, inv: &Inventory, loc: Loc) -> ItemStack {
        match loc {
            Loc::Top(index) => self.top[index],
            Loc::Inv(index) => inv.slots[index],
        }
    }

    fn set(&mut self, inv: &mut Inventory, loc: Loc, stack: ItemStack) {
        let stack = if stack.is_empty() { ItemStack::EMPTY } else { stack };
        match loc {
            Loc::Top(index) => self.top[index] = stack,
            Loc::Inv(index) => inv.slots[index] = stack,
        }
    }

    pub fn slot(&self, inv: &Inventory, slot: usize) -> ItemStack {
        self.get(inv, self.loc(slot))
    }

    fn is_output(&self, loc: Loc) -> bool {
        matches!(
            (self.kind, loc),
            (Kind::Player, Loc::Inv(0))
                | (Kind::Crafting, Loc::Top(0))
                | (Kind::Furnace(_), Loc::Top(2))
                | (Kind::Anvil | Kind::Grindstone | Kind::Merchant, Loc::Top(2))
        )
    }

    fn may_place(&self, loc: Loc, stack: ItemStack) -> bool {
        if self.is_output(loc) {
            return false;
        }
        if let (Kind::Furnace(_), Loc::Top(1)) = (self.kind, loc) {
            return furnace::is_fuel(stack.item_id);
        }
        if let (Kind::Player, Loc::Inv(index @ 5..=8)) = (self.kind, loc) {
            return armor_slot(stack.item_id) == Some((index - 5) as u8);
        }
        if let (Kind::Enchanting, Loc::Top(1)) = (self.kind, loc) {
            return stack.item_id == enchant::ITEM_LAPIS;
        }
        if let (Kind::Brewing, Loc::Top(index)) = (self.kind, loc) {
            return match index {
                0..=2 => brewing::is_bottle_item(stack.item_id),
                3 => brewing::is_ingredient(stack.item_id),
                _ => stack.item_id == brewing::BLAZE_POWDER,
            };
        }
        if let (Kind::Grindstone, Loc::Top(0 | 1)) = (self.kind, loc) {
            return anvil::grindable(&stack);
        }
        true
    }

    fn limit(&self, loc: Loc, stack: ItemStack) -> u8 {
        if let (Kind::Player, Loc::Inv(5..=8)) | (Kind::Enchanting, Loc::Top(0)) | (Kind::Brewing, Loc::Top(0..=2)) =
            (self.kind, loc)
        {
            1
        } else {
            stack.max()
        }
    }

    fn grid(&self) -> Option<(Vec<Loc>, usize)> {
        match self.kind {
            Kind::Player => Some(((1..5).map(Loc::Inv).collect(), 2)),
            Kind::Crafting => Some(((1..10).map(Loc::Top).collect(), 3)),
            Kind::Chest
            | Kind::Furnace(_)
            | Kind::Enchanting
            | Kind::Anvil
            | Kind::Grindstone
            | Kind::Merchant
            | Kind::Brewing
            | Kind::Hopper
            | Kind::Dispenser => None,
        }
    }

    fn output_blocked(&self) -> bool {
        self.kind == Kind::Anvil
            && !anvil::may_take(&self.special.anvil, self.special.levels, self.special.creative)
    }

    /// Recomputes the anvil / grindstone result and the enchanting offers.
    fn refresh_special(&mut self) {
        match self.kind {
            Kind::Anvil => {
                self.special.anvil =
                    anvil::compute(&self.top[0], &self.top[1], &self.special.name, self.special.creative);
                self.top[2] = self.special.anvil.output;
            }
            Kind::Grindstone => {
                self.special.grind = anvil::grind(&self.top[0], &self.top[1]);
                self.top[2] = self.special.grind.output;
            }
            Kind::Enchanting => {
                self.special.offers =
                    enchanting::offers(self.special.seed, &self.top[0], self.special.bookshelves);
            }
            Kind::Merchant => {
                self.top[2] = self.special.merchant.update(&self.top[0], &self.top[1]);
            }
            _ => {}
        }
    }

    /// Consumes the anvil / grindstone inputs after the result was taken.
    fn finish_special(&mut self) {
        match self.kind {
            Kind::Anvil => {
                let result = self.special.anvil;
                self.top[0] = ItemStack::EMPTY;
                if result.material_used > 0 && self.top[1].count > result.material_used {
                    self.top[1].shrink(result.material_used);
                } else {
                    self.top[1] = ItemStack::EMPTY;
                }
                if !self.special.creative {
                    self.special.spent_levels += result.cost;
                }
            }
            Kind::Grindstone => {
                let xp = anvil::grind_xp(self.special.grind.xp_base, &mut rand::thread_rng());
                self.special.xp_reward += xp;
                self.top[0] = ItemStack::EMPTY;
                self.top[1] = ItemStack::EMPTY;
            }
            Kind::Merchant => self.special.merchant.complete(&mut self.top),
            _ => {}
        }
    }

    /// Enchanting table button `button` (0-2). Returns whether it was applied.
    pub fn enchant(&mut self, button: usize) -> bool {
        if self.kind != Kind::Enchanting || button > 2 {
            return false;
        }
        let offer = self.special.offers[button];
        let item = self.top[0];
        if offer.cost <= 0 || item.is_empty() {
            return false;
        }
        let creative = self.special.creative;
        if !creative {
            let lapis = self.top[1];
            if lapis.item_id != enchant::ITEM_LAPIS
                || usize::from(lapis.count) < button + 1
                || self.special.levels < offer.cost
            {
                return false;
            }
        }
        let Some(result) = enchanting::enchant_item(self.special.seed, button, &item, offer) else {
            return false;
        };
        self.top[0] = result;
        if !creative {
            self.top[1].shrink(button as u8 + 1);
            self.special.spent_levels += button as i32 + 1;
        }
        self.special.seed = rand::Rng::r#gen(&mut rand::thread_rng());
        self.refresh_special();
        true
    }

    /// Vanilla `MerchantMenu.tryMoveItems`: returns the current payment to the
    /// inventory, then fills the payment slots with the selected offer's cost
    /// from the inventory (up to a full stack).
    pub fn merchant_select(&mut self, inv: &mut Inventory, index: usize) {
        if self.kind != Kind::Merchant {
            return;
        }
        let Some((cost_a, cost_b)) = self.special.merchant.costs(index) else {
            return;
        };
        for slot in 0..2 {
            let mut stack = self.top[slot];
            if !stack.is_empty() {
                self.move_to(inv, &mut stack, 3..39, true);
                self.top[slot] = stack;
                if !stack.is_empty() {
                    return;
                }
            }
        }
        for (slot, cost) in [(0_usize, cost_a), (1, cost_b)] {
            if cost.is_empty() {
                continue;
            }
            for window_slot in 3..39 {
                let loc = self.loc(window_slot);
                let held = self.get(inv, loc);
                if held.is_empty() || !held.same_item(cost) {
                    continue;
                }
                let current = self.top[slot];
                let have = if current.is_empty() { 0 } else { current.count };
                let moved = (cost.max() - have).min(held.count);
                let total = have + moved;
                let mut rest = held;
                rest.shrink(moved);
                self.set(inv, loc, rest);
                self.top[slot] = held.with_count(total);
                if total >= cost.max() {
                    break;
                }
            }
        }
    }

    pub fn refresh_output(&mut self, inv: &mut Inventory) {
        if matches!(self.kind, Kind::Anvil | Kind::Grindstone | Kind::Enchanting | Kind::Merchant) {
            self.refresh_special();
            return;
        }
        let Some((locs, width)) = self.grid() else {
            return;
        };
        let items: Vec<ItemStack> = locs.iter().map(|&loc| self.get(inv, loc)).collect();
        let output = craft(&items, width, width);
        let output_loc = if self.kind == Kind::Player {
            Loc::Inv(0)
        } else {
            Loc::Top(0)
        };
        self.set(inv, output_loc, output);
    }

    fn consume_grid(&mut self, inv: &mut Inventory) {
        if matches!(self.kind, Kind::Anvil | Kind::Grindstone | Kind::Merchant) {
            self.finish_special();
            return;
        }
        if let Some((locs, _)) = self.grid() {
            for loc in locs {
                let mut stack = self.get(inv, loc);
                stack.shrink(1);
                self.set(inv, loc, stack);
            }
        }
    }

    /// Vanilla `moveItemStackTo`: merge into matching stacks, then fill empty
    /// slots, over a window-slot range (optionally back to front).
    fn move_to(&mut self, inv: &mut Inventory, stack: &mut ItemStack, range: Range<usize>, reverse: bool) {
        let slots: Vec<usize> = if reverse {
            range.rev().collect()
        } else {
            range.collect()
        };
        for pass in 0..2 {
            for &slot in &slots {
                if stack.is_empty() {
                    return;
                }
                let loc = self.loc(slot);
                let current = self.get(inv, loc);
                if pass == 0 {
                    if current.is_empty() || !current.same_item(*stack) {
                        continue;
                    }
                    let room = self.limit(loc, *stack).saturating_sub(current.count);
                    let moved = room.min(stack.count);
                    if moved > 0 {
                        self.set(inv, loc, current.with_count(current.count + moved));
                        stack.shrink(moved);
                    }
                } else {
                    if !current.is_empty() || !self.may_place(loc, *stack) {
                        continue;
                    }
                    let moved = self.limit(loc, *stack).min(stack.count);
                    self.set(inv, loc, stack.with_count(moved));
                    stack.shrink(moved);
                }
            }
        }
    }

    fn take_output(&mut self, inv: &mut Inventory, loc: Loc) {
        let output = self.get(inv, loc);
        if output.is_empty() || self.output_blocked() {
            return;
        }
        if self.cursor.is_empty() {
            self.cursor = output;
        } else if self.cursor.same_item(output)
            && u16::from(self.cursor.count) + u16::from(output.count) <= u16::from(self.cursor.max())
        {
            self.cursor.count += output.count;
        } else {
            return;
        }
        if matches!(self.kind, Kind::Furnace(_)) {
            self.set(inv, loc, ItemStack::EMPTY);
        }
        self.consume_grid(inv);
        self.refresh_output(inv);
    }

    fn click_normal(&mut self, inv: &mut Inventory, loc: Loc, right: bool) {
        if self.is_output(loc) {
            self.take_output(inv, loc);
            return;
        }
        let current = self.get(inv, loc);
        let cursor = self.cursor;
        if current.is_empty() {
            if cursor.is_empty() || !self.may_place(loc, cursor) {
                return;
            }
            let wanted = if right { 1 } else { cursor.count };
            let amount = wanted.min(self.limit(loc, cursor));
            self.set(inv, loc, cursor.with_count(amount));
            self.cursor.shrink(amount);
        } else if cursor.is_empty() {
            let amount = if right { current.count.div_ceil(2) } else { current.count };
            self.cursor = current.with_count(amount);
            let mut rest = current;
            rest.shrink(amount);
            self.set(inv, loc, rest);
        } else if current.same_item(cursor) {
            let room = self.limit(loc, cursor).saturating_sub(current.count);
            let wanted = if right { 1 } else { cursor.count };
            let amount = wanted.min(room);
            if amount > 0 {
                self.set(inv, loc, current.with_count(current.count + amount));
                self.cursor.shrink(amount);
            }
        } else if self.may_place(loc, cursor) && cursor.count <= self.limit(loc, cursor) {
            self.set(inv, loc, cursor);
            self.cursor = current;
        }
    }

    /// Shift-click one step. Returns whether anything moved.
    fn quick_move(&mut self, inv: &mut Inventory, slot: usize) -> bool {
        let loc = self.loc(slot);
        let mut stack = self.get(inv, loc);
        if stack.is_empty() {
            return false;
        }
        let original = stack.count;
        let all = inventory::SLOT_COUNT;
        let (range, reverse) = match (self.kind, slot) {
            (Kind::Player, 0) => (9..all - 1, true),
            (Kind::Player, 1..=8) | (Kind::Player, 45) => (9..all - 1, false),
            (Kind::Player, 9..=35) => {
                if let Some(armor) = armor_slot(stack.item_id) {
                    let target = Loc::Inv(5 + usize::from(armor));
                    if self.get(inv, target).is_empty() {
                        self.set(inv, target, stack.with_count(1));
                        stack.shrink(1);
                        self.set(inv, loc, stack);
                        return true;
                    }
                }
                (36..45, false)
            }
            (Kind::Player, _) => {
                if let Some(armor) = armor_slot(stack.item_id) {
                    let target = Loc::Inv(5 + usize::from(armor));
                    if self.get(inv, target).is_empty() {
                        self.set(inv, target, stack.with_count(1));
                        stack.shrink(1);
                        self.set(inv, loc, stack);
                        return true;
                    }
                }
                (9..36, false)
            }
            (Kind::Crafting, 0) => (10..all, true),
            (Kind::Crafting, 1..=9) => (10..all, false),
            (Kind::Crafting, 10..=36) => (37..all, false),
            (Kind::Crafting, _) => (10..37, false),
            (Kind::Chest, 0..=26) => (27..CHEST_SIZE + 36, true),
            (Kind::Chest, _) => (0..CHEST_SIZE, false),
            (Kind::Hopper, 0..=4) => (5..5 + 36, true),
            (Kind::Hopper, _) => (0..5, false),
            (Kind::Dispenser, 0..=8) => (9..9 + 36, true),
            (Kind::Dispenser, _) => (0..9, false),
            (Kind::Furnace(_) | Kind::Anvil | Kind::Grindstone | Kind::Merchant, 2) => (3..3 + 36, true),
            (Kind::Furnace(_) | Kind::Anvil | Kind::Grindstone | Kind::Merchant, 0 | 1) => (3..3 + 36, false),
            (Kind::Merchant, _) => {
                if slot < 30 {
                    (30..39, false)
                } else {
                    (3..30, false)
                }
            }
            (Kind::Enchanting, 0 | 1) => (2..2 + 36, false),
            (Kind::Brewing, 0..=4) => (5..5 + 36, true),
            (Kind::Brewing, _) => {
                let fuel = self.top[4];
                if stack.item_id == brewing::BLAZE_POWDER
                    && (fuel.is_empty() || (fuel.same_item(stack) && fuel.count < fuel.max()))
                {
                    (4..5, false)
                } else if brewing::is_ingredient(stack.item_id) {
                    (3..4, false)
                } else if brewing::is_bottle_item(stack.item_id) {
                    (0..3, false)
                } else if slot < 32 {
                    (32..41, false)
                } else {
                    (5..32, false)
                }
            }
            (Kind::Enchanting, _) => {
                if stack.item_id == enchant::ITEM_LAPIS {
                    (1..2, false)
                } else if self.top[0].is_empty() {
                    self.set(inv, Loc::Top(0), stack.with_count(1));
                    stack.shrink(1);
                    self.set(inv, loc, stack);
                    return true;
                } else if slot < 29 {
                    (29..38, false)
                } else {
                    (2..29, false)
                }
            }
            (Kind::Anvil | Kind::Grindstone, _) => {
                if self.top[0].is_empty() || self.top[1].is_empty() {
                    (0..2, false)
                } else if slot < 30 {
                    (30..39, false)
                } else {
                    (3..30, false)
                }
            }
            (Kind::Furnace(kind), _) => {
                if furnace::is_smeltable(kind, stack.item_id) {
                    (0..1, false)
                } else if furnace::is_fuel(stack.item_id) {
                    (1..2, false)
                } else if slot < 30 {
                    (30..39, false)
                } else {
                    (3..30, false)
                }
            }
        };
        if self.is_output(loc) && !matches!(self.kind, Kind::Furnace(_)) {
            if self.output_blocked() {
                return false;
            }
            let saved_top = self.top.clone();
            let saved_inv = inv.clone();
            self.move_to(inv, &mut stack, range, reverse);
            if !stack.is_empty() {
                self.top = saved_top;
                *inv = saved_inv;
                return false;
            }
            self.consume_grid(inv);
            self.refresh_output(inv);
            return true;
        }
        self.move_to(inv, &mut stack, range, reverse);
        if stack.count == original {
            return false;
        }
        self.set(inv, loc, stack);
        true
    }

    fn click_number_key(&mut self, inv: &mut Inventory, loc: Loc, button: i8) -> bool {
        let hot = match button {
            0..=8 => Loc::Inv(inventory::HOTBAR.start + button as usize),
            40 => Loc::Inv(inventory::OFFHAND),
            _ => return false,
        };
        if hot == loc {
            return true;
        }
        let a = self.get(inv, loc);
        let b = self.get(inv, hot);
        if self.is_output(loc) {
            if b.is_empty() && !a.is_empty() && !self.output_blocked() {
                self.set(inv, hot, a);
                if matches!(self.kind, Kind::Furnace(_)) {
                    self.set(inv, loc, ItemStack::EMPTY);
                }
                self.consume_grid(inv);
                self.refresh_output(inv);
            }
            return true;
        }
        if a.is_empty() && b.is_empty() {
            return true;
        }
        if a.is_empty() {
            if self.may_place(loc, b) {
                let amount = b.count.min(self.limit(loc, b));
                self.set(inv, loc, b.with_count(amount));
                let mut rest = b;
                rest.shrink(amount);
                self.set(inv, hot, rest);
            }
        } else if b.is_empty() {
            self.set(inv, hot, a);
            self.set(inv, loc, ItemStack::EMPTY);
        } else if self.may_place(loc, b)
            && b.count <= self.limit(loc, b)
            && self.may_place(hot, a)
            && a.count <= self.limit(hot, a)
        {
            self.set(inv, loc, b);
            self.set(inv, hot, a);
        }
        true
    }

    fn drag(&mut self, inv: &mut Inventory, slot: i16, button: i8) -> bool {
        let kind = match button {
            0 | 1 | 2 => 0,
            4 | 5 | 6 => 1,
            8 | 9 | 10 => 2,
            _ => return false,
        };
        match button {
            0 | 4 | 8 => {
                self.drag = Some(Drag {
                    kind,
                    slots: Vec::new(),
                });
                true
            }
            1 | 5 | 9 => {
                let Some(mut drag) = self.drag.take() else {
                    return false;
                };
                if drag.kind != kind || slot < 0 || slot as usize >= self.len() {
                    return false;
                }
                let slot = slot as usize;
                let loc = self.loc(slot);
                let current = self.get(inv, loc);
                if !self.cursor.is_empty()
                    && !drag.slots.contains(&slot)
                    && self.may_place(loc, self.cursor)
                    && (current.is_empty() || current.same_item(self.cursor))
                {
                    drag.slots.push(slot);
                }
                self.drag = Some(drag);
                true
            }
            _ => {
                let Some(drag) = self.drag.take() else {
                    return false;
                };
                if drag.kind != kind {
                    return false;
                }
                self.finish_drag(inv, drag);
                true
            }
        }
    }

    fn finish_drag(&mut self, inv: &mut Inventory, drag: Drag) {
        let cursor = self.cursor;
        if drag.slots.is_empty() || cursor.is_empty() {
            return;
        }
        if drag.slots.len() == 1 {
            if drag.kind != 2 {
                let loc = self.loc(drag.slots[0]);
                self.click_normal(inv, loc, drag.kind == 1);
            }
            return;
        }
        let per = match drag.kind {
            0 => cursor.count / drag.slots.len() as u8,
            1 => 1,
            _ => cursor.max(),
        };
        let mut remaining = cursor.count;
        for slot in drag.slots {
            let loc = self.loc(slot);
            let current = self.get(inv, loc);
            let room = self.limit(loc, cursor).saturating_sub(current.count);
            let mut put = per.min(room);
            if drag.kind != 2 {
                put = put.min(remaining);
            }
            if put == 0 {
                continue;
            }
            self.set(inv, loc, cursor.with_count(current.count + put));
            if drag.kind != 2 {
                remaining -= put;
            }
        }
        self.cursor = cursor.with_count(remaining);
    }

    fn double_click(&mut self, inv: &mut Inventory) {
        if self.cursor.is_empty() {
            return;
        }
        for pass in 0..2 {
            for slot in 0..self.len() {
                if self.cursor.count >= self.cursor.max() {
                    return;
                }
                let loc = self.loc(slot);
                if self.is_output(loc) {
                    continue;
                }
                let mut stack = self.get(inv, loc);
                if stack.is_empty() || !stack.same_item(self.cursor) {
                    continue;
                }
                if pass == 0 && stack.count >= stack.max() {
                    continue;
                }
                let take = (self.cursor.max() - self.cursor.count).min(stack.count);
                self.cursor.count += take;
                stack.shrink(take);
                self.set(inv, loc, stack);
            }
        }
    }

    /// Applies one click. Returns false when the click is malformed.
    pub fn click(&mut self, inv: &mut Inventory, creative: bool, slot: i16, button: i8, mode: i32) -> bool {
        if mode != 5 {
            self.drag = None;
        }
        let outside = slot == -999;
        if mode != 5 && !outside && (slot < 0 || slot as usize >= self.len()) {
            return false;
        }
        let valid_slot = (slot >= 0 && (slot as usize) < self.len()).then(|| self.loc(slot as usize));
        let ok = match mode {
            0 => {
                if !(0..=1).contains(&button) {
                    return false;
                }
                if outside {
                    if !self.cursor.is_empty() {
                        let amount = if button == 0 { self.cursor.count } else { 1 };
                        self.dropped.push(self.cursor.with_count(amount));
                        self.cursor.shrink(amount);
                    }
                } else if let Some(loc) = valid_slot {
                    self.click_normal(inv, loc, button == 1);
                }
                true
            }
            1 => {
                if !(0..=1).contains(&button) {
                    return false;
                }
                if valid_slot.is_some() {
                    let slot = slot as usize;
                    let mut guard = 0;
                    loop {
                        let before = self.slot(inv, slot);
                        if guard > 2304 || !self.quick_move(inv, slot) {
                            break;
                        }
                        guard += 1;
                        let after = self.slot(inv, slot);
                        if after.is_empty() || !after.same_item(before) {
                            break;
                        }
                    }
                }
                true
            }
            2 => match valid_slot {
                Some(loc) => self.click_number_key(inv, loc, button),
                None => false,
            },
            3 => {
                if creative && self.cursor.is_empty() {
                    if let Some(loc) = valid_slot {
                        let stack = self.get(inv, loc);
                        if !stack.is_empty() {
                            self.cursor = stack.with_count(stack.max());
                        }
                    }
                }
                true
            }
            4 => {
                if !(0..=1).contains(&button) {
                    return false;
                }
                if let Some(loc) = valid_slot {
                    if self.cursor.is_empty()
                        && matches!(self.kind, Kind::Anvil | Kind::Grindstone | Kind::Merchant)
                        && self.is_output(loc)
                    {
                        // the result cannot be thrown out of the slot
                    } else if self.cursor.is_empty() {
                        if self.is_output(loc) && !matches!(self.kind, Kind::Furnace(_)) {
                            self.consume_grid(inv);
                            self.refresh_output(inv);
                        } else {
                            let mut stack = self.get(inv, loc);
                            if !stack.is_empty() {
                                let amount = if button == 0 { 1 } else { stack.count };
                                self.dropped.push(stack.with_count(amount));
                            }
                            stack.shrink(if button == 0 { 1 } else { stack.count });
                            self.set(inv, loc, stack);
                        }
                    }
                }
                true
            }
            5 => {
                if (8..=10).contains(&button) && !creative {
                    // middle-button drags are creative only
                    self.drag = None;
                    return true;
                }
                self.drag(inv, slot, button)
            }
            6 => {
                if button != 0 {
                    return false;
                }
                self.double_click(inv);
                true
            }
            _ => false,
        };
        self.refresh_output(inv);
        ok
    }
}

// ---------------------------------------------------------------------------
// Session: the open window of one player
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Eq, PartialEq)]
pub struct ClickOutcome {
    /// Send the full window content again.
    pub resync: bool,
    /// Window slots the client could not predict (e.g. crafting output).
    pub slot_updates: Vec<usize>,
}

pub struct Session {
    pub menu: Menu,
    store: Arc<ChestStore>,
    furnaces: Arc<FurnaceStore>,
    brewing: Arc<BrewingStore>,
    hoppers: Arc<SlotStore>,
    dispensers: Arc<SlotStore>,
    /// Last hopper/dispenser slots sent to the client (live updates).
    box_sent: Option<Vec<ItemStack>>,
    /// Last furnace slots/properties sent to the client (live updates).
    furnace_sent: Option<([ItemStack; 3], [i16; 4])>,
    /// Last brewing stand slots/properties sent to the client.
    brewing_sent: Option<([ItemStack; 5], [i16; 2])>,
    /// Accumulated XP released when taking smelted output from a furnace.
    earned_xp: i32,
    next_window_id: i32,
    player_state_id: i32,
    /// Enchantment seed of the player (changes after each enchanting).
    enchant_seed: i32,
    /// Last window properties sent for the enchanting table / anvil.
    special_sent: Option<Vec<i16>>,
    /// Chest lid events `(pos, opened)` not yet broadcast (see `chest_anim`).
    pub chest_events: Vec<(BlockPos, bool)>,
}

fn claim_matches(claim: Option<&HashedStack>, server: ItemStack) -> bool {
    match claim {
        None => server.is_empty(),
        Some(claim) if claim.count <= 0 => server.is_empty(),
        Some(claim) => {
            !server.is_empty()
                && claim.item_id == server.item_id as i32
                && claim.count == i32::from(server.count)
                && ((claim.components == 0 && claim.removed_components == 0) || !server.meta.is_default())
        }
    }
}

impl Session {
    pub fn new(store: Arc<ChestStore>) -> Self {
        let furnaces = FurnaceStore::shared(store.path.parent().unwrap_or(Path::new(".")));
        let brewing = BrewingStore::shared(store.path.parent().unwrap_or(Path::new(".")));
        let root = store.path.parent().unwrap_or(Path::new(".")).to_path_buf();
        Self {
            hoppers: SlotStore::shared(&root, BoxKind::Hopper),
            dispensers: SlotStore::shared(&root, BoxKind::Dispenser),
            box_sent: None,
            menu: Menu::player(0),
            store,
            furnaces,
            brewing,
            furnace_sent: None,
            brewing_sent: None,
            earned_xp: 0,
            next_window_id: 1,
            player_state_id: 0,
            enchant_seed: rand::Rng::r#gen(&mut rand::thread_rng()),
            special_sent: None,
            chest_events: Vec::new(),
        }
    }

    /// Takes the queued chest lid open/close events.
    pub fn take_chest_events(&mut self) -> Vec<(BlockPos, bool)> {
        // Vehicle inventories use virtual positions (y = i32::MIN) that have no lid to animate.
        std::mem::take(&mut self.chest_events).into_iter().filter(|(pos, _)| pos.1 != i32::MIN).collect()
    }

    /// Switches the backing chest/furnace stores when a player changes dimension.
    pub fn set_dimension_root(&mut self, root: &Path) {
        self.store = ChestStore::shared(root);
        self.furnaces = FurnaceStore::shared(root);
        self.brewing = BrewingStore::shared(root);
        self.hoppers = SlotStore::shared(root, BoxKind::Hopper);
        self.dispensers = SlotStore::shared(root, BoxKind::Dispenser);
        self.box_sent = None;
        self.furnace_sent = None;
        self.brewing_sent = None;
    }

    /// Drains any furnace XP released by recent container clicks.
    pub fn take_earned_xp(&mut self) -> i32 {
        std::mem::take(&mut self.earned_xp)
    }

    pub fn reset(&mut self) {
        self.menu = Menu::player(self.player_state_id);
        self.menu.cursor = ItemStack::EMPTY;
    }

    fn bump_state(&mut self) -> i32 {
        self.menu.state_id = (self.menu.state_id + 1) & 0x7fff;
        if self.menu.kind == Kind::Player {
            self.player_state_id = self.menu.state_id;
        }
        self.menu.state_id
    }

    fn sync_chest_from_store(&mut self) {
        if let (Kind::Furnace(kind), Some(pos)) = (self.menu.kind, self.menu.chest_pos) {
            self.menu.top = self.furnaces.edit(pos, kind, |f| f.slots.to_vec());
            return;
        }
        if let (Kind::Brewing, Some(pos)) = (self.menu.kind, self.menu.chest_pos) {
            self.menu.top = self.brewing.edit(pos, |b| b.slots.to_vec());
            return;
        }
        if let (Kind::Hopper | Kind::Dispenser, Some(pos)) = (self.menu.kind, self.menu.chest_pos) {
            self.menu.top = self.box_store().get(pos);
            return;
        }
        if let Some(pos) = self.menu.chest_pos {
            self.menu.top = self.store.get(pos).to_vec();
        }
    }

    /// Store behind the open hopper / dispenser window.
    fn box_store(&self) -> &Arc<SlotStore> {
        if self.menu.kind == Kind::Hopper { &self.hoppers } else { &self.dispensers }
    }

    fn save_chest(&self) {
        if matches!(self.menu.kind, Kind::Furnace(_) | Kind::Brewing) {
            return;
        }
        if let (Kind::Hopper | Kind::Dispenser, Some(pos)) = (self.menu.kind, self.menu.chest_pos) {
            self.box_store().set(pos, &self.menu.top);
            return;
        }
        if let Some(pos) = self.menu.chest_pos {
            let mut items = [ItemStack::EMPTY; CHEST_SIZE];
            items.copy_from_slice(&self.menu.top);
            self.store.set(pos, items);
        }
    }

    /// Validates and applies a click against the server state.
    pub fn apply_click(&mut self, inv: &mut Inventory, creative: bool, click: &ContainerClick) -> ClickOutcome {
        if click.window_id != self.menu.window_id {
            debug!(window = click.window_id, "click for a window that is not open");
            return ClickOutcome::default();
        }
        if click.state_id != self.menu.state_id {
            return ClickOutcome {
                resync: true,
                slot_updates: Vec::new(),
            };
        }
        self.sync_chest_from_store();
        let length = self.menu.len();
        let before: Vec<ItemStack> = (0..length).map(|slot| self.menu.slot(inv, slot)).collect();
        let mut furnace_xp = 0_i32;
        let valid = if let (Kind::Furnace(kind), Some(pos)) = (self.menu.kind, self.menu.chest_pos) {
            // Whole click under the furnace lock so the ticker cannot interleave.
            let furnaces = self.furnaces.clone();
            furnaces.edit(pos, kind, |f| {
                let output_before = f.slots[2];
                self.menu.top = f.slots.to_vec();
                let valid = self.menu.click(inv, creative, click.slot, click.button, click.mode);
                f.slots.copy_from_slice(&self.menu.top);
                if valid && f.slots[2].count < output_before.count {
                    furnace_xp = f.take_stored_xp();
                }
                valid
            })
        } else if let (Kind::Brewing, Some(pos)) = (self.menu.kind, self.menu.chest_pos) {
            let brewing = self.brewing.clone();
            brewing.edit(pos, |b| {
                self.menu.top = b.slots.to_vec();
                let valid = self.menu.click(inv, creative, click.slot, click.button, click.mode);
                b.slots.copy_from_slice(&self.menu.top);
                valid
            })
        } else {
            self.menu
                .click(inv, creative, click.slot, click.button, click.mode)
        };
        self.earned_xp = self.earned_xp.saturating_add(furnace_xp);
        let grind_xp = std::mem::take(&mut self.menu.special.xp_reward);
        self.earned_xp = self.earned_xp.saturating_add(grind_xp);
        self.save_chest();
        let mut outcome = ClickOutcome::default();
        if !valid {
            outcome.resync = true;
            return outcome;
        }
        let mut claimed = HashSet::new();
        for (location, claim) in &click.changed {
            if *location < 0 || *location as usize >= length {
                outcome.resync = true;
                return outcome;
            }
            let slot = *location as usize;
            claimed.insert(slot);
            if !claim_matches(claim.as_ref(), self.menu.slot(inv, slot)) {
                if self.is_output_slot(slot) {
                    outcome.slot_updates.push(slot);
                } else {
                    outcome.resync = true;
                }
            }
        }
        for slot in 0..length {
            if self.menu.slot(inv, slot) != before[slot] && !claimed.contains(&slot) {
                if self.is_output_slot(slot) {
                    outcome.slot_updates.push(slot);
                } else {
                    outcome.resync = true;
                }
            }
        }
        if !claim_matches(click.cursor.as_ref(), self.menu.cursor) {
            outcome.resync = true;
        }
        outcome.slot_updates.sort_unstable();
        outcome.slot_updates.dedup();
        outcome
    }

    fn is_output_slot(&self, slot: usize) -> bool {
        (slot == 0 && matches!(self.menu.kind, Kind::Player | Kind::Crafting))
            || (slot == 2 && matches!(self.menu.kind, Kind::Anvil | Kind::Grindstone | Kind::Merchant))
    }

    pub fn content(&self, inv: &Inventory) -> Vec<play_slot::SlotData> {
        (0..self.menu.len())
            .map(|slot| enchant::to_slot(&self.menu.slot(inv, slot)))
            .collect()
    }

    /// Closes the current window: grid items and the cursor stack go back to
    /// the inventory, with any overflow queued to drop into the world.
    pub fn close(&mut self, inv: &mut Inventory) {
        self.save_chest();
        if let (Kind::Chest, Some(pos)) = (self.menu.kind, self.menu.chest_pos) {
            self.chest_events.push((pos, false));
        }
        let mut dropped = std::mem::take(&mut self.menu.dropped);
        if self.menu.kind == Kind::Crafting {
            for slot in 1..10 {
                let stack = std::mem::take(&mut self.menu.top[slot]);
                if !stack.is_empty() {
                    let (rest, _) = inv.insert(stack);
                    if !rest.is_empty() {
                        dropped.push(rest);
                    }
                }
            }
        }
        if matches!(self.menu.kind, Kind::Enchanting | Kind::Anvil | Kind::Grindstone | Kind::Merchant) {
            for slot in 0..2 {
                let stack = std::mem::take(&mut self.menu.top[slot]);
                if !stack.is_empty() {
                    let (rest, _) = inv.insert(stack);
                    if !rest.is_empty() {
                        dropped.push(rest);
                    }
                }
            }
        }
        dropped.extend(inv.return_crafting_items());
        let cursor = std::mem::take(&mut self.menu.cursor);
        if !cursor.is_empty() {
            let (rest, _) = inv.insert(cursor);
            if !rest.is_empty() {
                dropped.push(rest);
            }
        }
        self.menu = Menu::player(self.player_state_id);
        self.menu.dropped = dropped;
        self.special_sent = None;
    }

    pub(crate) fn open(&mut self, inv: &mut Inventory, kind: Kind, chest_pos: Option<BlockPos>) {
        if self.menu.kind != Kind::Player {
            self.close(inv);
        }
        let cursor = self.menu.cursor;
        let dropped = std::mem::take(&mut self.menu.dropped);
        self.menu = Menu::player(self.player_state_id);
        self.menu.dropped = dropped;
        self.menu.cursor = cursor;
        self.menu.kind = kind;
        self.menu.window_id = self.next_window_id;
        self.next_window_id = self.next_window_id % 100 + 1;
        self.menu.state_id = 0;
        self.menu.chest_pos = chest_pos;
        if let (Kind::Chest, Some(pos)) = (kind, chest_pos) {
            self.chest_events.push((pos, true));
        }
        self.furnace_sent = None;
        self.brewing_sent = None;
        self.box_sent = None;
        match kind {
            Kind::Hopper | Kind::Dispenser => self.sync_chest_from_store(),
            Kind::Brewing => self.sync_chest_from_store(),
            Kind::Chest => self.sync_chest_from_store(),
            Kind::Crafting => self.menu.top = vec![ItemStack::EMPTY; 10],
            Kind::Furnace(_) => self.sync_chest_from_store(),
            Kind::Enchanting => {
                self.menu.top = vec![ItemStack::EMPTY; 2];
                self.menu.special.seed = self.enchant_seed;
            }
            Kind::Anvil | Kind::Grindstone | Kind::Merchant => self.menu.top = vec![ItemStack::EMPTY; 3],
            Kind::Player => {}
        }
        self.special_sent = None;
    }

    // -- packet glue ---------------------------------------------------------

    pub(crate) async fn send_content(&mut self, transport: &mut ServerTransport, inv: &Inventory) -> Result<(), ConnectionError> {
        let state_id = self.bump_state();
        let cursor = enchant::to_slot(&self.menu.cursor);
        transport
            .write_frame(
                play::SERVER_SET_CONTAINER_CONTENT_ID,
                &play_slot::encode_container_content_data(self.menu.window_id, state_id, &self.content(inv), &cursor),
            )
            .await?;
        Ok(())
    }

    pub async fn handle_click(
        &mut self,
        transport: &mut ServerTransport,
        player: &mut PlayerState,
        payload: &[u8],
    ) -> Result<(), ConnectionError> {
        let click = ContainerClick::decode(payload)?;
        let creative = player.game_mode == 1;
        self.menu.special.levels = player.xp_level;
        self.menu.special.creative = creative;
        let outcome = self.apply_click(&mut player.inventory, creative, &click);
        self.pay_levels(transport, player).await?;
        if outcome.resync {
            self.send_content(transport, &player.inventory).await?;
            self.note_furnace_slots();
            return Ok(());
        }
        self.note_furnace_slots();
        for slot in outcome.slot_updates {
            self.send_slot(transport, &player.inventory, slot).await?;
        }
        Ok(())
    }

    async fn send_slot(
        &mut self,
        transport: &mut ServerTransport,
        inv: &Inventory,
        slot: usize,
    ) -> Result<(), ConnectionError> {
        let state_id = self.bump_state();
        let stack = enchant::to_slot(&self.menu.slot(inv, slot));
        transport
            .write_frame(
                play::SERVER_SET_CONTAINER_SLOT_ID,
                &play_slot::encode_container_slot_data(self.menu.window_id, state_id, slot as i16, &stack),
            )
            .await?;
        Ok(())
    }

    /// Takes experience levels spent by the last action (enchanting, anvil).
    async fn pay_levels(
        &mut self,
        transport: &mut ServerTransport,
        player: &mut PlayerState,
    ) -> Result<(), ConnectionError> {
        let paid = std::mem::take(&mut self.menu.special.spent_levels);
        if paid > 0 {
            crate::experience::add_levels(player, -paid);
            transport
                .write_frame(
                    play::SERVER_SET_EXPERIENCE_ID,
                    &play::encode_set_experience(player.xp_progress, player.xp_level, player.xp_total),
                )
                .await?;
            self.menu.special.levels = player.xp_level;
            let mut inv = std::mem::take(&mut player.inventory);
            self.menu.refresh_output(&mut inv);
            player.inventory = inv;
        }
        Ok(())
    }

    /// Container Button Click: an enchanting table option.
    pub async fn handle_enchant_button(
        &mut self,
        transport: &mut ServerTransport,
        player: &mut PlayerState,
        payload: &[u8],
    ) -> Result<(), ConnectionError> {
        let mut reader = PacketReader::new(payload);
        let window_id = reader.read_varint()?;
        let button = reader.read_varint()?;
        if window_id != self.menu.window_id || self.menu.kind != Kind::Enchanting {
            return Ok(());
        }
        self.menu.special.levels = player.xp_level;
        self.menu.special.creative = player.game_mode == 1;
        if (0..3).contains(&button) && self.menu.enchant(button as usize) {
            self.enchant_seed = self.menu.special.seed;
            self.pay_levels(transport, player).await?;
            self.send_content(transport, &player.inventory).await?;
        }
        Ok(())
    }

    /// Rename Item: the anvil text field changed.
    pub async fn handle_name_item(
        &mut self,
        transport: &mut ServerTransport,
        player: &mut PlayerState,
        payload: &[u8],
    ) -> Result<(), ConnectionError> {
        let mut reader = PacketReader::new(payload);
        let name = reader.read_string(64)?;
        if self.menu.kind != Kind::Anvil {
            return Ok(());
        }
        self.menu.special.name = name.chars().take(50).collect();
        self.menu.special.levels = player.xp_level;
        self.menu.special.creative = player.game_mode == 1;
        self.menu.refresh_output(&mut player.inventory);
        self.send_slot(transport, &player.inventory, 2).await?;
        self.furnace_sync(transport).await
    }

    /// Window properties of the enchanting table (costs, seed, clues) and the
    /// anvil (level cost); only changed values are sent.
    async fn special_sync(&mut self, transport: &mut ServerTransport) -> Result<(), ConnectionError> {
        let props: Vec<i16> = match self.menu.kind {
            Kind::Enchanting => {
                let offers = self.menu.special.offers;
                let mut props = vec![0_i16; 10];
                for (i, offer) in offers.iter().enumerate() {
                    props[i] = offer.cost as i16;
                    props[4 + i] = offer.clue.map_or(-1, |(id, _)| i16::from(id));
                    props[7 + i] = offer.clue.map_or(-1, |(_, level)| i16::from(level));
                }
                props[3] = (self.menu.special.seed & 0xffff) as i16;
                props
            }
            Kind::Anvil => vec![self.menu.special.anvil.cost as i16],
            _ => return Ok(()),
        };
        let sent = self.special_sent.clone().unwrap_or_default();
        for (index, &value) in props.iter().enumerate() {
            if sent.get(index) != Some(&value) {
                transport
                    .write_frame(
                        play::SERVER_SET_CONTAINER_PROPERTY_ID,
                        &play::encode_container_property(self.menu.window_id, index as i16, value),
                    )
                    .await?;
            }
        }
        self.special_sent = Some(props);
        Ok(())
    }

    pub async fn handle_close(
        &mut self,
        transport: &mut ServerTransport,
        player: &mut PlayerState,
        payload: &[u8],
    ) -> Result<(), ConnectionError> {
        let window_id = play::decode_container_close(payload)?;
        if window_id != self.menu.window_id {
            return Ok(());
        }
        self.close(&mut player.inventory);
        self.send_content(transport, &player.inventory).await
    }

    pub async fn handle_creative(
        &mut self,
        transport: &mut ServerTransport,
        player: &mut PlayerState,
        payload: &[u8],
    ) -> Result<(), ConnectionError> {
        let request = CreativeSlot::decode(payload)?;
        if player.game_mode != 1 || self.menu.kind != Kind::Player {
            return self.send_content(transport, &player.inventory).await;
        }
        if request.had_components {
            debug!("creative item components other than damage/enchantments/name were dropped");
        }
        if request.slot == -1 {
            if let Some((item_id, count)) = request.item {
                if item_id > 0 && item_id as u32 <= inventory::MAX_ITEM_ID && count > 0 {
                    let stack = enchant::from_slot(item_id as u32, count.min(64) as u8, &request.meta);
                    self.menu.dropped.push(stack.with_count(stack.count.min(stack.max())));
                }
            }
            return Ok(());
        }
        if !(1..inventory::SLOT_COUNT as i16).contains(&request.slot) {
            return self.send_content(transport, &player.inventory).await;
        }
        let stack = match request.item {
            None => ItemStack::EMPTY,
            Some((item_id, count)) => {
                if item_id <= 0 || item_id as u32 > inventory::MAX_ITEM_ID || count <= 0 {
                    return self.send_content(transport, &player.inventory).await;
                }
                let stack = enchant::from_slot(item_id as u32, count.min(64) as u8, &request.meta);
                stack.with_count(stack.count.min(stack.max()))
            }
        };
        let slot = request.slot as usize;
        if !self.menu.may_place(Loc::Inv(slot), stack) && !stack.is_empty() {
            return self.send_content(transport, &player.inventory).await;
        }
        player.inventory.slots[slot] = stack;
        self.menu.refresh_output(&mut player.inventory);
        Ok(())
    }

    /// While a furnace window is open: pushes server-side changes (output,
    /// fuel, progress bars) to the client. Called every 50 ms by the
    /// connection; sends nothing when nothing changed.
    pub async fn furnace_sync(&mut self, transport: &mut ServerTransport) -> Result<(), ConnectionError> {
        if matches!(self.menu.kind, Kind::Enchanting | Kind::Anvil) {
            return self.special_sync(transport).await;
        }
        if self.menu.kind == Kind::Brewing {
            return self.brewing_sync(transport).await;
        }
        if matches!(self.menu.kind, Kind::Hopper | Kind::Dispenser) {
            return self.box_sync(transport).await;
        }
        let (Kind::Furnace(kind), Some(pos)) = (self.menu.kind, self.menu.chest_pos) else {
            return Ok(());
        };
        let (slots, props) = match self.furnaces.snapshot(pos) {
            Some(f) => (f.slots, f.properties()),
            None => ([ItemStack::EMPTY; 3], [0, 0, 0, furnace::default_cook_total(kind) as i16]),
        };
        let first = self.furnace_sent.is_none();
        let (sent_slots, sent_props) = self.furnace_sent.unwrap_or((slots, [i16::MIN; 4]));
        for index in 0..3 {
            if !first && slots[index] != sent_slots[index] {
                self.menu.top[index] = slots[index];
                let state_id = self.bump_state();
                transport
                    .write_frame(
                        play::SERVER_SET_CONTAINER_SLOT_ID,
                        &play_slot::encode_container_slot_data(
                            self.menu.window_id,
                            state_id,
                            index as i16,
                            &enchant::to_slot(&slots[index]),
                        ),
                    )
                    .await?;
            }
        }
        for (index, value) in props.into_iter().enumerate() {
            if value != sent_props[index] {
                transport
                    .write_frame(
                        play::SERVER_SET_CONTAINER_PROPERTY_ID,
                        &play::encode_container_property(self.menu.window_id, index as i16, value),
                    )
                    .await?;
            }
        }
        self.furnace_sent = Some((slots, props));
        Ok(())
    }

    /// Hopper / dispenser counterpart of `furnace_sync`: slots changed by the
    /// server (hopper transfers, dispensing) are sent to the client.
    async fn box_sync(&mut self, transport: &mut ServerTransport) -> Result<(), ConnectionError> {
        let Some(pos) = self.menu.chest_pos else {
            return Ok(());
        };
        let slots = self.box_store().get(pos);
        let sent = self.box_sent.clone().unwrap_or_else(|| slots.clone());
        for index in 0..slots.len().min(self.menu.top.len()) {
            if slots[index] != sent[index] {
                self.menu.top[index] = slots[index];
                let state_id = self.bump_state();
                transport
                    .write_frame(
                        play::SERVER_SET_CONTAINER_SLOT_ID,
                        &play_slot::encode_container_slot_data(
                            self.menu.window_id,
                            state_id,
                            index as i16,
                            &enchant::to_slot(&slots[index]),
                        ),
                    )
                    .await?;
            }
        }
        self.box_sent = Some(slots);
        Ok(())
    }

    /// Brewing stand counterpart of `furnace_sync`: slots 0-4 and the two
    /// window properties (brew time, fuel).
    async fn brewing_sync(&mut self, transport: &mut ServerTransport) -> Result<(), ConnectionError> {
        let Some(pos) = self.menu.chest_pos else {
            return Ok(());
        };
        let (slots, props) = match self.brewing.snapshot(pos) {
            Some(b) => (b.slots, b.properties()),
            None => ([ItemStack::EMPTY; 5], [0, 0]),
        };
        let first = self.brewing_sent.is_none();
        let (sent_slots, sent_props) = self.brewing_sent.unwrap_or((slots, [i16::MIN; 2]));
        for index in 0..5 {
            if !first && slots[index] != sent_slots[index] {
                self.menu.top[index] = slots[index];
                let state_id = self.bump_state();
                transport
                    .write_frame(
                        play::SERVER_SET_CONTAINER_SLOT_ID,
                        &play_slot::encode_container_slot_data(
                            self.menu.window_id,
                            state_id,
                            index as i16,
                            &enchant::to_slot(&slots[index]),
                        ),
                    )
                    .await?;
            }
        }
        for (index, value) in props.into_iter().enumerate() {
            if value != sent_props[index] {
                transport
                    .write_frame(
                        play::SERVER_SET_CONTAINER_PROPERTY_ID,
                        &play::encode_container_property(self.menu.window_id, index as i16, value),
                    )
                    .await?;
            }
        }
        self.brewing_sent = Some((slots, props));
        Ok(())
    }

    /// After a click the client knows the window top slots as the menu holds
    /// them; later server-side changes are diffed against that.
    fn note_furnace_slots(&mut self) {
        if let (Kind::Brewing, Some((sent, _))) = (self.menu.kind, self.brewing_sent.as_mut()) {
            for index in 0..5 {
                sent[index] = self.menu.top[index];
            }
        }
        if matches!(self.menu.kind, Kind::Hopper | Kind::Dispenser) && self.box_sent.is_some() {
            self.box_sent = Some(self.menu.top.clone());
        }
        if let (Kind::Furnace(_), Some((sent, _))) = (self.menu.kind, self.furnace_sent.as_mut()) {
            for index in 0..3 {
                sent[index] = self.menu.top[index];
            }
        }
    }

    /// Right click on a block: opens the crafting table / chest / furnace screen.
    /// Returns true when the click was consumed.
    pub async fn try_open_block(
        &mut self,
        transport: &mut ServerTransport,
        world: &Arc<World>,
        player: &mut PlayerState,
        sneaking: bool,
        place: &play::BlockPlace,
    ) -> Result<bool, ConnectionError> {
        if sneaking && !player.inventory.selected_slot().is_empty() {
            return Ok(false);
        }
        let reach = (f64::from(place.x) + 0.5 - player.x).powi(2)
            + (f64::from(place.y) + 0.5 - player.y).powi(2)
            + (f64::from(place.z) + 0.5 - player.z).powi(2);
        if reach > 36.0 {
            return Ok(false);
        }
        let state = world.block_state_in(player.dimension, place.x, place.y, place.z).await?;
        let furnace_kind = furnace::kind_of_state(state);
        let (kind, menu_type, title) = if let Some(cook) = furnace_kind {
            match cook {
                CookKind::Blasting => (Kind::Furnace(cook), play::MENU_BLAST_FURNACE, "Blast Furnace"),
                CookKind::Smoking => (Kind::Furnace(cook), play::MENU_SMOKER, "Smoker"),
                _ => (Kind::Furnace(cook), play::MENU_FURNACE, "Furnace"),
            }
        } else if is_crafting_table(state) {
            (Kind::Crafting, play::MENU_CRAFTING, "Crafting")
        } else if is_chest(state) {
            (Kind::Chest, play::MENU_GENERIC_9X3, "Chest")
        } else if let Some(special) = crate::blocks::by_state(state).map(|block| block.name).and_then(|name| match name {
            "enchanting_table" => Some((Kind::Enchanting, play::MENU_ENCHANTMENT, "Enchant")),
            "grindstone" => Some((Kind::Grindstone, play::MENU_GRINDSTONE, "Repair & Disenchant")),
            "brewing_stand" => Some((Kind::Brewing, play::MENU_BREWING_STAND, "Brewing Stand")),
            "anvil" | "chipped_anvil" | "damaged_anvil" => Some((Kind::Anvil, play::MENU_ANVIL, "Repair & Name")),
            "hopper" => Some((Kind::Hopper, play::MENU_HOPPER, "Item Hopper")),
            "dispenser" => Some((Kind::Dispenser, play::MENU_GENERIC_3X3, "Dispenser")),
            "dropper" => Some((Kind::Dispenser, play::MENU_GENERIC_3X3, "Dropper")),
            _ => None,
        }) {
            special
        } else {
            return Ok(false);
        };
        let pos = (place.x, place.y, place.z);
        if kind == Kind::Chest && player.dimension == crate::world::Dimension::Overworld {
            world.with_generation_seed(|| crate::loot::fill_generated_chest(&self.store, pos));
        } else if kind == Kind::Chest && player.dimension == crate::world::Dimension::Nether {
            world.with_generation_seed(|| crate::loot::fill_generated_chest_nether(&self.store, pos));
        }
        let bookshelves = if kind == Kind::Enchanting {
            bookshelves_around(world, player.dimension, pos).await?
        } else {
            0
        };
        self.open(
            &mut player.inventory,
            kind,
            (matches!(kind, Kind::Chest | Kind::Brewing | Kind::Hopper | Kind::Dispenser) || furnace_kind.is_some())
                .then_some(pos),
        );
        self.menu.special.bookshelves = bookshelves;
        self.menu.special.levels = player.xp_level;
        self.menu.special.creative = player.game_mode == 1;
        transport
            .write_frame(
                play::SERVER_ACKNOWLEDGE_DIGGING_ID,
                &play::encode_sequence(place.sequence),
            )
            .await?;
        transport
            .write_frame(
                play::SERVER_OPEN_SCREEN_ID,
                &play::encode_open_screen(self.menu.window_id, menu_type, title),
            )
            .await?;
        self.send_content(transport, &player.inventory).await?;
        self.furnace_sync(transport).await?;
        Ok(true)
    }
}

impl Session {
    /// Opens the inventory of a chest boat / chest minecart (3x9) or hopper
    /// minecart, stored under the virtual position `pos` (`vehicles::virtual_chest_pos`).
    pub async fn open_vehicle_inventory(
        &mut self,
        transport: &mut ServerTransport,
        player: &mut PlayerState,
        hopper: bool,
        pos: BlockPos,
    ) -> Result<(), ConnectionError> {
        let (kind, menu_type, title) = if hopper {
            (Kind::Hopper, play::MENU_HOPPER, "Minecart with Hopper")
        } else {
            (Kind::Chest, play::MENU_GENERIC_9X3, "Chest")
        };
        self.open(&mut player.inventory, kind, Some(pos));
        self.menu.special.creative = player.game_mode == 1;
        transport
            .write_frame(play::SERVER_OPEN_SCREEN_ID, &play::encode_open_screen(self.menu.window_id, menu_type, title))
            .await?;
        self.send_content(transport, &player.inventory).await?;
        Ok(())
    }
}

/// Number of bookshelves that power the enchanting table at `pos`.
async fn bookshelves_around(
    world: &Arc<World>,
    dimension: crate::world::Dimension,
    pos: BlockPos,
) -> Result<i32, ConnectionError> {
    let shelf = crate::blocks::by_name("bookshelf").map(|block| (block.min_state, block.max_state));
    let mut states: HashMap<[i32; 3], u32> = HashMap::new();
    for dy in 0..=1 {
        for dz in -2..=2 {
            for dx in -2..=2 {
                let state = world.block_state_in(dimension, pos.0 + dx, pos.1 + dy, pos.2 + dz).await?;
                states.insert([dx, dy, dz], state);
            }
        }
    }
    Ok(enchanting::count_bookshelves(
        |p| states.get(&p) == Some(&0),
        |p| match (shelf, states.get(&p)) {
            (Some((low, high)), Some(state)) => (low..=high).contains(state),
            _ => false,
        },
    ))
}

/// Sends the whole player inventory with Set Player Inventory packets: the 9
/// hotbar slots always (also when empty), other slots only when occupied,
/// then the selected hotbar slot.
pub async fn send_inventory(transport: &mut ServerTransport, inventory: &Inventory) -> Result<(), ConnectionError> {
    for slot in inventory::HOTBAR {
        send_player_slot(transport, inventory, slot).await?;
    }
    for slot in (inventory::ARMOR.start..inventory::SLOT_COUNT).filter(|slot| !inventory::HOTBAR.contains(slot)) {
        if !inventory.slots[slot].is_empty() {
            send_player_slot(transport, inventory, slot).await?;
        }
    }
    transport
        .write_frame(
            play::SERVER_HELD_ITEM_SLOT_ID,
            &play::encode_held_item_slot(inventory.selected),
        )
        .await?;
    Ok(())
}

/// Sends one window slot of the player inventory (no-op for crafting slots).
pub async fn send_player_slot(
    transport: &mut ServerTransport,
    inventory: &Inventory,
    window_slot: usize,
) -> Result<(), ConnectionError> {
    let Some(index) = Inventory::player_inventory_index(window_slot) else {
        return Ok(());
    };
    let stack = inventory.slots[window_slot];
    transport
        .write_frame(
            play::SERVER_SET_PLAYER_INVENTORY_ID,
            &play_slot::encode_player_inventory_slot_data(index as i32, &enchant::to_slot(&stack)),
        )
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inv_with(slots: &[(usize, u32, u8)]) -> Inventory {
        let mut inv = Inventory::default();
        for &(slot, id, count) in slots {
            inv.slots[slot] = ItemStack::new(id, count);
        }
        inv
    }

    fn player_menu() -> Menu {
        Menu::player(0)
    }

    fn crafting_menu() -> Menu {
        let mut menu = Menu::player(0);
        menu.kind = Kind::Crafting;
        menu.window_id = 1;
        menu.top = vec![ItemStack::EMPTY; 10];
        menu
    }

    fn chest_menu() -> Menu {
        let mut menu = Menu::player(0);
        menu.kind = Kind::Chest;
        menu.window_id = 1;
        menu.top = vec![ItemStack::EMPTY; CHEST_SIZE];
        menu
    }

    #[test]
    fn left_and_right_clicks_move_stacks_through_the_cursor() {
        let mut inv = inv_with(&[(36, 28, 10)]);
        let mut menu = player_menu();
        assert!(menu.click(&mut inv, false, 36, 1, 0)); // right: take half
        assert_eq!(menu.cursor, ItemStack::new(28, 5));
        assert_eq!(inv.slots[36].count, 5);
        assert!(menu.click(&mut inv, false, 37, 1, 0)); // right: place one
        assert_eq!(inv.slots[37], ItemStack::new(28, 1));
        assert_eq!(menu.cursor.count, 4);
        assert!(menu.click(&mut inv, false, 36, 0, 0)); // left: merge all
        assert_eq!(inv.slots[36].count, 9);
        assert!(menu.cursor.is_empty());
        // swap different items
        inv.slots[38] = ItemStack::new(35, 3);
        menu.click(&mut inv, false, 37, 0, 0);
        menu.click(&mut inv, false, 38, 0, 0);
        assert_eq!(inv.slots[38], ItemStack::new(28, 1));
        assert_eq!(menu.cursor, ItemStack::new(35, 3));
        // click outside drops (deletes)
        menu.click(&mut inv, false, -999, 0, 0);
        assert!(menu.cursor.is_empty());
        // invalid slot is rejected
        assert!(!menu.click(&mut inv, false, 99, 0, 0));
    }

    #[test]
    fn stack_limits_are_enforced_when_merging_and_in_armor_slots() {
        let mut inv = inv_with(&[(36, 28, 60), (37, 28, 10), (9, 954, 1), (10, 28, 1)]);
        let mut menu = player_menu();
        menu.click(&mut inv, false, 37, 0, 0);
        menu.click(&mut inv, false, 36, 0, 0);
        assert_eq!(inv.slots[36].count, 64);
        assert_eq!(menu.cursor.count, 6);
        // dirt cannot go into the helmet slot, a helmet can
        menu.click(&mut inv, false, 5, 0, 0);
        assert!(inv.slots[5].is_empty());
        menu.click(&mut inv, false, 20, 0, 0);
        let mut menu = player_menu();
        menu.click(&mut inv, false, 9, 0, 0);
        menu.click(&mut inv, false, 5, 0, 0);
        assert_eq!(inv.slots[5].item_id, 954);
        // output slot cannot be placed into
        menu.cursor = ItemStack::new(28, 1);
        menu.click(&mut inv, false, 0, 0, 0);
        assert!(inv.slots[0].is_empty());
    }

    #[test]
    fn shift_click_moves_between_hotbar_and_main_and_armor() {
        let mut inv = inv_with(&[(36, 28, 64), (37, 954, 1)]);
        let mut menu = player_menu();
        menu.click(&mut inv, false, 36, 0, 1);
        assert!(inv.slots[36].is_empty());
        assert_eq!(inv.slots[9], ItemStack::new(28, 64));
        menu.click(&mut inv, false, 37, 0, 1);
        assert_eq!(inv.slots[5].item_id, 954); // helmet auto-equipped
        assert!(inv.slots[37].is_empty());
        menu.click(&mut inv, false, 9, 0, 1); // main -> hotbar
        assert_eq!(inv.slots[36], ItemStack::new(28, 64));
    }

    #[test]
    fn number_keys_swap_with_hotbar_slots() {
        let mut inv = inv_with(&[(9, 35, 5), (38, 28, 2)]);
        let mut menu = player_menu();
        menu.click(&mut inv, false, 9, 2, 2); // hotbar slot index 2 = window 38
        assert_eq!(inv.slots[9], ItemStack::new(28, 2));
        assert_eq!(inv.slots[38], ItemStack::new(35, 5));
        menu.click(&mut inv, false, 9, 40, 2); // offhand
        assert_eq!(inv.slots[45], ItemStack::new(28, 2));
        assert!(inv.slots[9].is_empty());
        assert!(!menu.click(&mut inv, false, 9, 20, 2));
    }

    #[test]
    fn drop_keys_delete_one_or_the_whole_stack() {
        let mut inv = inv_with(&[(36, 28, 5)]);
        let mut menu = player_menu();
        menu.click(&mut inv, false, 36, 0, 4);
        assert_eq!(inv.slots[36].count, 4);
        menu.click(&mut inv, false, 36, 1, 4);
        assert!(inv.slots[36].is_empty());
    }

    #[test]
    fn double_click_collects_matching_stacks_into_the_cursor() {
        let mut inv = inv_with(&[(36, 28, 20), (37, 28, 30), (9, 28, 64), (10, 35, 5)]);
        let mut menu = player_menu();
        menu.cursor = ItemStack::new(28, 10);
        menu.click(&mut inv, false, 36, 0, 6);
        assert_eq!(menu.cursor, ItemStack::new(28, 64));
        assert!(inv.slots[36].is_empty());
        assert!(inv.slots[37].is_empty());
        assert_eq!(inv.slots[9].count, 60);
        assert_eq!(inv.slots[10], ItemStack::new(35, 5));
    }

    #[test]
    fn drag_distributes_evenly_or_one_each() {
        let mut inv = Inventory::default();
        let mut menu = player_menu();
        menu.cursor = ItemStack::new(28, 10);
        for (slot, button) in [(-999, 0), (9, 1), (10, 1), (11, 1), (-999, 2)] {
            assert!(menu.click(&mut inv, false, slot, button, 5));
        }
        assert_eq!(inv.slots[9].count, 3);
        assert_eq!(inv.slots[11].count, 3);
        assert_eq!(menu.cursor.count, 1);
        let mut menu = player_menu();
        menu.cursor = ItemStack::new(28, 5);
        for (slot, button) in [(-999, 4), (20, 5), (21, 5), (-999, 6)] {
            assert!(menu.click(&mut inv, false, slot, button, 5));
        }
        assert_eq!(inv.slots[20].count, 1);
        assert_eq!(inv.slots[21].count, 1);
        assert_eq!(menu.cursor.count, 3);
        // unmatched drag add is rejected
        assert!(!menu.click(&mut inv, false, 22, 1, 5));
    }

    #[test]
    fn crafting_in_the_player_grid_and_shift_click_output() {
        let mut inv = inv_with(&[(36, items_oak_log(), 3)]);
        let mut menu = player_menu();
        menu.click(&mut inv, false, 36, 0, 0);
        menu.click(&mut inv, false, 1, 1, 0); // one log into the grid
        assert_eq!(inv.slots[0], ItemStack::new(36, 4));
        menu.click(&mut inv, false, 36, 0, 0); // put the rest back
        menu.click(&mut inv, false, 0, 0, 0); // take planks
        assert_eq!(menu.cursor, ItemStack::new(36, 4));
        assert!(inv.slots[0].is_empty());
        assert!(inv.slots[1].is_empty());
        menu.click(&mut inv, false, 1, 1, 0); // cursor is planks now: put one in grid
        assert_eq!(inv.slots[1], ItemStack::new(36, 1));
        // shift-click output repeatedly crafts all logs
        let mut inv = inv_with(&[(1, items_oak_log(), 3)]);
        let mut menu = player_menu();
        menu.refresh_output(&mut inv);
        menu.click(&mut inv, false, 0, 0, 1);
        assert!(inv.slots[1].is_empty());
        let planks: u32 = inv.slots.iter().filter(|s| s.item_id == 36).map(|s| u32::from(s.count)).sum();
        assert_eq!(planks, 12);
        assert!(inv.slots[0].is_empty());
    }

    fn items_oak_log() -> u32 {
        inventory::items::OAK_LOG
    }

    #[test]
    fn crafting_table_window_makes_a_pickaxe_and_returns_items_on_close() {
        let mut inv = inv_with(&[(36, 36, 3), (37, 946, 2)]);
        let mut menu = crafting_menu();
        // window slots: grid 1..=9, hotbar 37..=45
        menu.click(&mut inv, false, 37, 0, 0);
        for slot in [1, 2, 3] {
            menu.click(&mut inv, false, slot, 1, 0);
        }
        menu.click(&mut inv, false, 38, 0, 0);
        for slot in [5, 8] {
            menu.click(&mut inv, false, slot, 1, 0);
        }
        assert_eq!(menu.top[0], ItemStack::new(inventory::items::WOODEN_PICKAXE, 1));
        menu.click(&mut inv, false, 0, 0, 0);
        assert_eq!(menu.cursor.item_id, inventory::items::WOODEN_PICKAXE);
        assert!(menu.top[0].is_empty());
        // leftover grid content comes back on close
        let store = Arc::new(ChestStore::open(&std::env::temp_dir().join("rustmc-none")));
        let mut session = Session::new(store);
        session.menu = menu;
        session.close(&mut inv);
        assert!(session.menu.kind == Kind::Player);
        let pickaxes = inv.slots.iter().filter(|s| s.item_id == inventory::items::WOODEN_PICKAXE).count();
        assert_eq!(pickaxes, 1);
    }

    #[test]
    fn closing_full_inventory_drops_unreturned_grid_and_cursor_items() {
        let mut inv = Inventory::default();
        for slot in inventory::HOTBAR.chain(inventory::MAIN) {
            inv.slots[slot] = ItemStack::new(inventory::items::COBBLESTONE, 64);
        }
        let mut menu = crafting_menu();
        menu.top[1] = ItemStack::new(inventory::items::DIRT, 3);
        menu.cursor = ItemStack::new(inventory::items::OAK_PLANKS, 2);
        let store = Arc::new(ChestStore::open(&std::env::temp_dir().join("rustmc-full-close")));
        let mut session = Session::new(store);
        session.menu = menu;

        session.close(&mut inv);

        assert_eq!(session.menu.dropped, vec![
            ItemStack::new(inventory::items::DIRT, 3),
            ItemStack::new(inventory::items::OAK_PLANKS, 2),
        ]);
        assert!(inv.slots[1].is_empty());
        assert!(session.menu.cursor.is_empty());
        session.open(&mut inv, Kind::Crafting, None);
        assert_eq!(session.menu.dropped.len(), 2);
    }

    #[test]
    fn chest_window_transfers_items_both_ways() {
        let mut inv = inv_with(&[(36, 28, 10)]);
        let mut menu = chest_menu();
        // hotbar 0 is window slot 54
        menu.click(&mut inv, false, 54, 0, 1);
        assert_eq!(menu.top[0], ItemStack::new(28, 10));
        assert!(inv.slots[36].is_empty());
        menu.click(&mut inv, false, 0, 0, 1);
        assert!(menu.top[0].is_empty());
        assert_eq!(inv.slots[44], ItemStack::new(28, 10)); // reverse fill is not used into the player
        assert_eq!(menu.len(), 63);
    }

    #[test]
    fn session_validates_state_ids_and_claims_and_resyncs() {
        let dir = std::env::temp_dir().join(format!("rustmc-chest-{}", rand::random::<u64>()));
        fs::create_dir_all(&dir).unwrap();
        let store = Arc::new(ChestStore::open(&dir));
        let mut session = Session::new(store);
        let mut inv = inv_with(&[(36, 28, 10)]);
        let claim = |id: i32, count: i32| {
            Some(HashedStack {
                item_id: id,
                count,
                components: 0,
                removed_components: 0,
            })
        };
        let mut click = ContainerClick {
            window_id: 0,
            state_id: 0,
            slot: 36,
            button: 0,
            mode: 0,
            changed: vec![(36, None)],
            cursor: claim(28, 10),
        };
        // matching prediction: nothing to send
        let outcome = session.apply_click(&mut inv, false, &click);
        assert_eq!(outcome, ClickOutcome::default());
        assert_eq!(session.menu.cursor, ItemStack::new(28, 10));
        // wrong prediction (client thinks cursor stays empty) -> resync
        click.slot = 37;
        click.changed = vec![(37, claim(28, 5))];
        click.cursor = None;
        assert!(session.apply_click(&mut inv, false, &click).resync);
        // stale state id is ignored and resynced, click not applied
        let before = inv.clone();
        click.state_id = 7;
        assert!(session.apply_click(&mut inv, false, &click).resync);
        assert_eq!(inv, before);
        // click on another window is ignored
        click.window_id = 5;
        click.state_id = 0;
        assert_eq!(session.apply_click(&mut inv, false, &click), ClickOutcome::default());
        // unclaimed server-side change in a normal slot -> resync
        click.window_id = 0;
        click.slot = 38;
        click.changed = vec![];
        click.cursor = claim(28, 10);
        assert!(session.apply_click(&mut inv, false, &click).resync);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn crafting_output_changes_are_sent_as_slot_updates_not_resyncs() {
        let dir = std::env::temp_dir().join(format!("rustmc-chest-{}", rand::random::<u64>()));
        fs::create_dir_all(&dir).unwrap();
        let mut session = Session::new(Arc::new(ChestStore::open(&dir)));
        let log = inventory::items::OAK_LOG;
        let mut inv = inv_with(&[(36, log, 1)]);
        let held = HashedStack { item_id: log as i32, count: 1, components: 0, removed_components: 0 };
        let pick = ContainerClick {
            window_id: 0, state_id: 0, slot: 36, button: 0, mode: 0,
            changed: vec![(36, None)], cursor: Some(held),
        };
        assert_eq!(session.apply_click(&mut inv, false, &pick), ClickOutcome::default());
        let place = ContainerClick {
            window_id: 0, state_id: 0, slot: 1, button: 0, mode: 0,
            changed: vec![(1, Some(held))], cursor: None,
        };
        let outcome = session.apply_click(&mut inv, false, &place);
        assert!(!outcome.resync);
        assert_eq!(outcome.slot_updates, vec![0]);
        assert_eq!(inv.slots[0], ItemStack::new(36, 4));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn chest_contents_persist_across_store_reopen() {
        let dir = std::env::temp_dir().join(format!("rustmc-chest-{}", rand::random::<u64>()));
        fs::create_dir_all(&dir).unwrap();
        let store = ChestStore::open(&dir);
        let mut items = [ItemStack::EMPTY; CHEST_SIZE];
        items[3] = ItemStack::new(35, 64);
        items[26] = ItemStack::new(inventory::items::STONE_SWORD, 1);
        store.set((10, 64, -20), items);
        let reopened = ChestStore::open(&dir);
        assert_eq!(reopened.get((10, 64, -20)), items);
        assert_eq!(reopened.get((0, 0, 0)), [ItemStack::EMPTY; CHEST_SIZE]);
        reopened.set((10, 64, -20), [ItemStack::EMPTY; CHEST_SIZE]);
        assert_eq!(ChestStore::open(&dir).get((10, 64, -20)), [ItemStack::EMPTY; CHEST_SIZE]);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn unreadable_chest_file_is_preserved_when_a_chest_is_changed() {
        let dir = std::env::temp_dir().join(format!("rustmc-chest-corrupt-{}", rand::random::<u64>()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("containers.bin");
        let original = b"unreadable chest save";
        fs::write(&path, original).unwrap();
        assert!(ChestStore::ensure_available(&dir).is_err());

        let store = ChestStore::open(&dir);
        store.set((1, 64, 1), [ItemStack::new(35, 1); CHEST_SIZE]);

        assert_eq!(fs::read(&path).unwrap(), original);
        fs::remove_file(&path).unwrap();
        ChestStore::ensure_available(&dir).unwrap();
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn block_state_helpers_match_registry_ranges() {
        assert!(is_crafting_table(5109));
        assert!(is_chest(3786) && is_chest(3809));
        assert!(!is_chest(3810) && !is_crafting_table(1));
    }

    fn furnace_menu(kind: CookKind) -> Menu {
        let mut menu = Menu::player(0);
        menu.kind = Kind::Furnace(kind);
        menu.window_id = 1;
        menu.top = vec![ItemStack::EMPTY; 3];
        menu
    }

    #[test]
    fn furnace_shift_click_routing() {
        let mut menu = furnace_menu(CookKind::Smelting);
        // window slots: 3.. = main (inv 9..), 30.. = hotbar (inv 36..)
        let sword = inventory::items::STONE_SWORD;
        let mut inv = inv_with(&[(9, 903, 5), (10, 896, 8), (11, sword, 1), (36, 1110, 2)]);
        assert!(menu.click(&mut inv, false, 3, 0, 1)); // raw iron -> input
        assert_eq!(menu.top[0], ItemStack::new(903, 5));
        assert!(menu.click(&mut inv, false, 4, 0, 1)); // coal -> fuel
        assert_eq!(menu.top[1], ItemStack::new(896, 8));
        assert!(menu.click(&mut inv, false, 5, 0, 1)); // stone (neither) main -> hotbar
        assert_eq!(inv.slots[37], ItemStack::new(sword, 1));
        // beef is smeltable but the input is occupied by another item: stays put
        menu.click(&mut inv, false, 30, 0, 1);
        assert_eq!(menu.top[0], ItemStack::new(903, 5));
        assert_eq!(inv.slots[36], ItemStack::new(1110, 2));
        // fuel slot refuses non-fuel; output slot refuses placing.
        let mut inv = inv_with(&[(9, 1, 3)]);
        let mut menu = furnace_menu(CookKind::Smelting);
        menu.cursor = ItemStack::new(1, 3);
        menu.click(&mut inv, false, 1, 0, 0);
        assert!(menu.top[1].is_empty());
        menu.click(&mut inv, false, 2, 0, 0);
        assert!(menu.top[2].is_empty());
        assert_eq!(menu.cursor, ItemStack::new(1, 3));
    }

    #[test]
    fn furnace_output_is_take_only_and_shift_clickable() {
        let mut menu = furnace_menu(CookKind::Smelting);
        menu.top[2] = ItemStack::new(904, 3);
        let mut inv = Inventory::default();
        menu.click(&mut inv, false, 2, 0, 0);
        assert_eq!(menu.cursor, ItemStack::new(904, 3));
        assert!(menu.top[2].is_empty());
        menu.cursor = ItemStack::EMPTY;
        menu.top[2] = ItemStack::new(904, 3);
        menu.click(&mut inv, false, 2, 0, 1);
        assert!(menu.top[2].is_empty());
        assert_eq!(inv.slots[inventory::HOTBAR.end - 1], ItemStack::new(904, 3));
        // number key must not duplicate
        menu.top[2] = ItemStack::new(904, 2);
        menu.click(&mut inv, false, 2, 0, 2);
        assert!(menu.top[2].is_empty());
        assert_eq!(inv.slots[inventory::HOTBAR.start], ItemStack::new(904, 2));
    }

    #[test]
    fn furnace_window_end_to_end_through_session() {
        let dir = std::env::temp_dir().join(format!("rustmc-furnace-win-{}", rand::random::<u64>()));
        fs::create_dir_all(&dir).unwrap();
        let mut session = Session::new(Arc::new(ChestStore::open(&dir)));
        let mut inv = inv_with(&[(9, 903, 1), (10, 896, 1)]);
        session.open(&mut inv, Kind::Furnace(CookKind::Blasting), Some((5, 60, 5)));
        let window = session.menu.window_id;
        let click = |session: &mut Session, inv: &mut Inventory, slot: i16| {
            let state_id = session.menu.state_id;
            let click = ContainerClick {
                window_id: window,
                state_id,
                slot,
                button: 0,
                mode: 1,
                changed: Vec::new(),
                cursor: None,
            };
            session.apply_click(inv, false, &click)
        };
        click(&mut session, &mut inv, 3);
        click(&mut session, &mut inv, 4);
        let f = session.furnaces.snapshot((5, 60, 5)).unwrap();
        assert_eq!(f.slots[0], ItemStack::new(903, 1));
        assert_eq!(f.slots[1], ItemStack::new(896, 1));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn container_property_packet_layout() {
        assert_eq!(play::encode_container_property(3, 2, 150), vec![3, 0, 2, 0, 150]);
        assert_eq!(play::encode_container_property(1, 0, -1), vec![1, 0, 0, 0xff, 0xff]);
        assert_eq!(play::SERVER_SET_CONTAINER_PROPERTY_ID, 0x13);
    }
}

#[cfg(test)]
mod special_menu_tests {
    use super::*;
    use crate::enchant::{ids, ITEM_ENCHANTED_BOOK};

    fn menu(kind: Kind, top: usize) -> Menu {
        let mut menu = Menu::player(0);
        menu.kind = kind;
        menu.window_id = 1;
        menu.top = vec![ItemStack::EMPTY; top];
        menu
    }

    #[test]
    fn enchanting_table_spends_lapis_and_levels() {
        let mut inv = Inventory::default();
        let mut table = menu(Kind::Enchanting, 2);
        table.special.seed = 4242;
        table.special.bookshelves = 15;
        table.special.levels = 30;
        table.top[0] = ItemStack::new(931, 1);
        table.top[1] = ItemStack::new(enchant::ITEM_LAPIS, 5);
        table.refresh_output(&mut inv);
        assert_eq!(table.special.offers[2].cost, 30);
        let clue = table.special.offers[2].clue.expect("clue");
        assert!(table.enchant(2));
        assert_eq!(table.top[1].count, 2);
        assert_eq!(table.special.spent_levels, 3);
        assert_eq!(table.top[0].enchant_level(clue.0), clue.1);
        // an enchanted item has no further offers
        assert_eq!(table.special.offers[0].cost, 0);
        // not enough levels
        let mut poor = menu(Kind::Enchanting, 2);
        poor.special.seed = 4242;
        poor.special.bookshelves = 15;
        poor.special.levels = 5;
        poor.top[0] = ItemStack::new(931, 1);
        poor.top[1] = ItemStack::new(enchant::ITEM_LAPIS, 5);
        poor.refresh_output(&mut inv);
        assert!(!poor.enchant(2));
        assert_eq!(poor.top[0], ItemStack::new(931, 1));
        // lapis only in the lapis slot
        assert!(!poor.may_place(Loc::Top(1), ItemStack::new(28, 1)));
        assert!(poor.may_place(Loc::Top(1), ItemStack::new(enchant::ITEM_LAPIS, 1)));
    }

    #[test]
    fn anvil_takes_levels_and_consumes_inputs() {
        let mut inv = Inventory::default();
        let mut anvil = menu(Kind::Anvil, 3);
        anvil.special.levels = 10;
        let mut book = ItemStack::new(ITEM_ENCHANTED_BOOK, 1);
        book.set_enchant(ids::SHARPNESS, 3);
        anvil.top[0] = ItemStack::new(931, 1);
        anvil.top[1] = book;
        anvil.refresh_output(&mut inv);
        assert_eq!(anvil.top[2].enchant_level(ids::SHARPNESS), 3);
        assert_eq!(anvil.special.anvil.cost, 3);
        assert!(anvil.click(&mut inv, false, 2, 0, 0));
        assert_eq!(anvil.cursor.enchant_level(ids::SHARPNESS), 3);
        assert_eq!(anvil.special.spent_levels, 3);
        assert!(anvil.top[0].is_empty() && anvil.top[1].is_empty() && anvil.top[2].is_empty());
        // too little experience: the result cannot be taken
        let mut broke = menu(Kind::Anvil, 3);
        broke.special.levels = 1;
        broke.top[0] = ItemStack::new(931, 1);
        broke.top[1] = book;
        broke.refresh_output(&mut inv);
        assert!(broke.click(&mut inv, false, 2, 0, 0));
        assert!(broke.cursor.is_empty());
        assert_eq!(broke.special.spent_levels, 0);
    }

    #[test]
    fn hopper_and_dispenser_windows_route_shift_clicks() {
        let mut inv = Inventory::default();
        let mut hopper = menu(Kind::Hopper, 5);
        inv.slots[9] = ItemStack::new(14, 10);
        assert_eq!(hopper.len(), 41);
        assert!(hopper.quick_move(&mut inv, 5)); // main slot 9 -> hopper
        assert_eq!(hopper.top[0], ItemStack::new(14, 10));
        assert!(hopper.quick_move(&mut inv, 0)); // hopper -> inventory
        assert!(hopper.top[0].is_empty());
        assert_eq!(inv.slots[44], ItemStack::new(14, 10), "fills the inventory from the end");
        let mut dispenser = menu(Kind::Dispenser, 9);
        inv.slots[44] = ItemStack::EMPTY;
        inv.slots[40] = ItemStack::new(15, 3);
        assert_eq!(dispenser.len(), 45);
        assert!(dispenser.quick_move(&mut inv, 40)); // hotbar slot 4 -> dispenser
        assert_eq!(dispenser.top[0], ItemStack::new(15, 3));
        assert_eq!(dispenser.slot(&inv, 9), inv.slots[9]);
        assert_eq!(dispenser.slot(&inv, 44), inv.slots[44]);
        dispenser.click_normal(&mut inv, Loc::Top(8), false);
        assert!(dispenser.cursor.is_empty());
    }

    #[test]
    fn hopper_window_persists_through_the_session() {
        let root = std::env::temp_dir().join(format!("rustmc-hopper-session-{}", rand::random::<u64>()));
        std::fs::create_dir_all(&root).unwrap();
        let mut session = Session::new(ChestStore::shared(&root));
        let mut inv = Inventory::default();
        inv.slots[9] = ItemStack::new(14, 7);
        session.open(&mut inv, Kind::Hopper, Some((3, 70, 3)));
        let click = ContainerClick {
            window_id: session.menu.window_id,
            state_id: session.menu.state_id,
            slot: 5,
            button: 0,
            mode: 1,
            changed: Vec::new(),
            cursor: None,
        };
        let outcome = session.apply_click(&mut inv, false, &click);
        assert!(!outcome.resync || session.menu.top[0] == ItemStack::new(14, 7));
        let stored = SlotStore::shared(&root, BoxKind::Hopper).get((3, 70, 3));
        assert_eq!(stored[0], ItemStack::new(14, 7));
        // A server-side change is picked up by the next click.
        SlotStore::shared(&root, BoxKind::Hopper).edit((3, 70, 3), |slots| slots[1] = ItemStack::new(15, 2));
        session.sync_chest_from_store();
        assert_eq!(session.menu.top[1], ItemStack::new(15, 2));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn brewing_stand_window_routes_and_limits_items() {
        use crate::brewing::{self, id};
        let mut inv = Inventory::default();
        let mut stand = menu(Kind::Brewing, 5);
        let water = brewing::potion_stack(brewing::POTION, id::WATER);
        let wart = ItemStack::new(1119, 4);
        let powder = ItemStack::new(brewing::BLAZE_POWDER, 3);
        inv.slots[9] = water;
        inv.slots[10] = wart;
        inv.slots[11] = powder;
        inv.slots[12] = ItemStack::new(brewing::GLASS_BOTTLE, 1);
        inv.slots[13] = ItemStack::new(1, 5);
        // window slot 5 = main inventory slot 9
        assert!(stand.quick_move(&mut inv, 5));
        assert_eq!(stand.top[0], water);
        assert!(stand.quick_move(&mut inv, 6));
        assert_eq!(stand.top[3], wart);
        assert!(stand.quick_move(&mut inv, 7));
        assert_eq!(stand.top[4], powder);
        assert!(stand.quick_move(&mut inv, 8));
        assert_eq!(stand.top[1], ItemStack::new(brewing::GLASS_BOTTLE, 1));
        // other items go to the hotbar, never into the stand
        assert!(stand.quick_move(&mut inv, 9));
        assert!(stand.top[2].is_empty());
        assert_eq!(inv.slots[36], ItemStack::new(1, 5));
        // bottle slots hold one item and refuse foreign items
        stand.cursor = ItemStack::new(1, 1);
        stand.click_normal(&mut inv, Loc::Top(2), false);
        assert!(stand.top[2].is_empty());
        stand.cursor = ItemStack::new(brewing::GLASS_BOTTLE, 2);
        stand.click_normal(&mut inv, Loc::Top(2), false);
        assert_eq!(stand.top[2], ItemStack::new(brewing::GLASS_BOTTLE, 1));
        assert_eq!(stand.cursor.count, 1);
        // shift-click out of the stand
        assert!(stand.quick_move(&mut inv, 0));
        assert!(stand.top[0].is_empty());
        assert!(inv.slots.contains(&water));
        assert_eq!(stand.len(), 41);
    }

    #[test]
    fn grindstone_returns_a_plain_item_and_experience() {
        let mut inv = Inventory::default();
        let mut stone = menu(Kind::Grindstone, 3);
        let mut sword = ItemStack::new(931, 1);
        sword.set_enchant(ids::SHARPNESS, 5);
        stone.top[0] = sword;
        stone.refresh_output(&mut inv);
        assert!(!stone.top[2].is_enchanted());
        assert!(stone.click(&mut inv, false, 2, 0, 0));
        assert_eq!(stone.cursor.item_id, 931);
        assert!(!stone.cursor.is_enchanted());
        assert!(stone.special.xp_reward > 0);
        assert!(stone.top[0].is_empty());
    }

    #[test]
    fn enchanted_stacks_keep_their_components_when_moved() {
        let mut inv = Inventory::default();
        let mut sword = ItemStack::new(931, 1);
        sword.set_enchant(ids::SHARPNESS, 2);
        sword.meta.damage = 9;
        inv.slots[36] = sword;
        let mut menu = Menu::player(0);
        assert!(menu.click(&mut inv, false, 36, 0, 0)); // pick up
        assert_eq!(menu.cursor, sword);
        assert!(menu.click(&mut inv, false, 20, 0, 0)); // put down elsewhere
        assert_eq!(inv.slots[20], sword);
        assert!(menu.click(&mut inv, false, 20, 0, 1)); // shift-click into the hotbar
        assert_eq!(inv.slots[36], sword);
        // a damaged sword does not merge with a fresh one
        assert!(!ItemStack::new(931, 1).same_item(sword));
    }

    #[test]
    fn claims_with_components_are_accepted_for_enchanted_stacks() {
        let mut sword = ItemStack::new(931, 1);
        sword.set_enchant(ids::SHARPNESS, 2);
        let claim = HashedStack { item_id: 931, count: 1, components: 1, removed_components: 0 };
        assert!(claim_matches(Some(&claim), sword));
        assert!(!claim_matches(Some(&claim), ItemStack::new(931, 1)));
    }

    #[test]
    fn chest_files_round_trip_enchanted_items_and_stay_backward_compatible() {
        let mut items = [ItemStack::EMPTY; CHEST_SIZE];
        items[0] = ItemStack::new(28, 5);
        let mut sword = ItemStack::new(931, 1);
        sword.set_enchant(ids::FORTUNE, 3);
        sword.meta.damage = 4;
        sword.set_custom_name(Some("Chest Sword"));
        items[1] = sword;
        let mut chests = HashMap::new();
        chests.insert((1, 2, 3), items);
        let decoded = decode_chests(&encode_chests(&chests)).unwrap();
        assert_eq!(decoded[&(1, 2, 3)], items);
        // old format (plain id/count pairs) still loads
        let mut writer = PacketWriter::new();
        writer.put_u8(CHEST_FILE_VERSION);
        writer.put_varint(1);
        writer.put_i32(0);
        writer.put_i32(0);
        writer.put_i32(0);
        for index in 0..CHEST_SIZE {
            writer.put_varint(if index == 0 { 35 } else { 0 });
            writer.put_varint(if index == 0 { 64 } else { 0 });
        }
        let old = decode_chests(&writer.into_inner()).unwrap();
        assert_eq!(old[&(0, 0, 0)][0], ItemStack::new(35, 64));
    }
}
