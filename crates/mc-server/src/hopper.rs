//! Hoppers, plus the small item stores shared with dispensers and droppers.
//!
//! * [`SlotStore`] keeps the 5 slots of every hopper (`hoppers.bin`) or the 9
//!   slots of every dispenser/dropper (`dispensers.bin`) of one dimension.
//! * [`Stores`] gives uniform "insert / take" access to every block container
//!   (chest, furnace family, brewing stand, hopper, dispenser/dropper) with the
//!   vanilla per-face slot rules.
//! * [`tick_all`] is driven once per game tick by the redstone engine: every
//!   registered hopper pushes one item into the container it faces and pulls
//!   one item from the container above (or picks up an item entity lying on
//!   top), then waits 8 ticks. Hoppers are locked while powered (`enabled`).

use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
};

use mc_protocol::codec::{PacketReader, PacketWriter};
use tracing::warn;

use crate::{
    blocks,
    brewing::{self, BrewingStore},
    container::{self, BlockPos, ChestStore},
    entities::{EntityKind, EntityManager},
    furnace::{self, FurnaceStore},
    inventory::ItemStack,
    placement,
    recipes::CookKind,
    world::{Dimension, World},
};

pub const HOPPER_SIZE: usize = 5;
pub const DISPENSER_SIZE: usize = 9;
/// Ticks a hopper rests after moving something.
pub const TRANSFER_COOLDOWN: u8 = 8;
const EMPTY_BUCKET: u32 = 1012;

/// Block state id ranges of 1.21.11 (blocks.json).
pub const HOPPER_STATES: std::ops::RangeInclusive<u32> = 11111..=11120;
pub const DISPENSER_STATES: std::ops::RangeInclusive<u32> = 566..=577;
pub const DROPPER_STATES: std::ops::RangeInclusive<u32> = 11230..=11241;

pub fn is_hopper(state: u32) -> bool {
    HOPPER_STATES.contains(&state)
}

pub fn is_dispenser(state: u32) -> bool {
    DISPENSER_STATES.contains(&state)
}

pub fn is_dropper(state: u32) -> bool {
    DROPPER_STATES.contains(&state)
}

/// Dispenser or dropper.
pub fn is_dispenser_like(state: u32) -> bool {
    is_dispenser(state) || is_dropper(state)
}

/// `facing` property name of a hopper/dispenser/dropper state.
pub fn facing_name(state: u32) -> Option<&'static str> {
    blocks::by_state(state)?.prop_value(state, "facing")
}

/// Whether a hopper state is enabled (not powered).
pub fn hopper_enabled(state: u32) -> bool {
    blocks::by_state(state).and_then(|b| b.prop_value(state, "enabled")) != Some("false")
}

// ---------------------------------------------------------------------------
// Slot store
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BoxKind {
    Hopper,
    Dispenser,
}

impl BoxKind {
    pub fn size(self) -> usize {
        match self {
            Self::Hopper => HOPPER_SIZE,
            Self::Dispenser => DISPENSER_SIZE,
        }
    }

    fn file(self) -> &'static str {
        match self {
            Self::Hopper => "hoppers.bin",
            Self::Dispenser => "dispensers.bin",
        }
    }
}

const FILE_VERSION: u8 = 1;
const MAX_BOXES: i32 = 1_000_000;

#[derive(Default)]
struct Inner {
    boxes: HashMap<BlockPos, Vec<ItemStack>>,
    /// Hoppers that tick: position -> remaining cooldown.
    active: HashMap<BlockPos, u8>,
    dirty: bool,
}

pub struct SlotStore {
    path: PathBuf,
    kind: BoxKind,
    inner: Mutex<Inner>,
}

impl SlotStore {
    pub fn shared(root: &Path, kind: BoxKind) -> Arc<SlotStore> {
        static STORES: OnceLock<Mutex<HashMap<(PathBuf, u8), Arc<SlotStore>>>> = OnceLock::new();
        let mut stores = STORES
            .get_or_init(|| Mutex::new(HashMap::new()))
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        stores
            .entry((root.to_path_buf(), kind as u8))
            .or_insert_with(|| Arc::new(Self::open(root, kind)))
            .clone()
    }

    pub fn open(root: &Path, kind: BoxKind) -> Self {
        let path = root.join(kind.file());
        let boxes = match fs::read(&path) {
            Ok(bytes) => decode(&bytes, kind.size()).unwrap_or_else(|| {
                warn!(path = %path.display(), "ignoring unreadable container file");
                HashMap::new()
            }),
            Err(_) => HashMap::new(),
        };
        let active = if kind == BoxKind::Hopper {
            boxes.keys().map(|&pos| (pos, 0)).collect()
        } else {
            HashMap::new()
        };
        Self { path, kind, inner: Mutex::new(Inner { boxes, active, dirty: false }) }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|error| error.into_inner())
    }

    pub fn size(&self) -> usize {
        self.kind.size()
    }

    /// Contents (always `size()` entries).
    pub fn get(&self, pos: BlockPos) -> Vec<ItemStack> {
        self.lock()
            .boxes
            .get(&pos)
            .cloned()
            .unwrap_or_else(|| vec![ItemStack::EMPTY; self.size()])
    }

    /// Runs `f` on the slots at `pos` (all empty when missing).
    pub fn edit<R>(&self, pos: BlockPos, f: impl FnOnce(&mut [ItemStack]) -> R) -> R {
        let size = self.size();
        let mut inner = self.lock();
        let mut slots = inner.boxes.get(&pos).cloned().unwrap_or_else(|| vec![ItemStack::EMPTY; size]);
        let before = slots.clone();
        let result = f(&mut slots);
        if slots != before {
            inner.dirty = true;
            if slots.iter().all(|s| s.is_empty()) {
                inner.boxes.remove(&pos);
            } else {
                inner.boxes.insert(pos, slots);
            }
        }
        result
    }

    /// Replaces the contents at `pos`.
    pub fn set(&self, pos: BlockPos, items: &[ItemStack]) {
        let size = self.size();
        self.edit(pos, |slots| {
            for (index, slot) in slots.iter_mut().enumerate().take(size) {
                *slot = items.get(index).copied().unwrap_or(ItemStack::EMPTY);
            }
        });
    }

    /// Removes the box at `pos` and returns its items.
    pub fn remove(&self, pos: BlockPos) -> Vec<ItemStack> {
        let mut inner = self.lock();
        inner.active.remove(&pos);
        match inner.boxes.remove(&pos) {
            Some(slots) => {
                inner.dirty = true;
                slots.into_iter().filter(|s| !s.is_empty()).collect()
            }
            None => Vec::new(),
        }
    }

    // -- hopper registry -------------------------------------------------

    /// Makes the hopper at `pos` tick.
    pub fn register(&self, pos: BlockPos) {
        self.lock().active.entry(pos).or_insert(0);
    }

    pub fn unregister(&self, pos: BlockPos) {
        self.lock().active.remove(&pos);
    }

    pub fn is_registered(&self, pos: BlockPos) -> bool {
        self.lock().active.contains_key(&pos)
    }

    pub fn cooldown(&self, pos: BlockPos) -> u8 {
        self.lock().active.get(&pos).copied().unwrap_or(0)
    }

    pub fn set_cooldown(&self, pos: BlockPos, ticks: u8) {
        if let Some(cooldown) = self.lock().active.get_mut(&pos) {
            *cooldown = ticks;
        }
    }

    /// Counts every cooldown down by one tick and returns the hoppers that may act now.
    fn take_ready(&self) -> Vec<BlockPos> {
        let mut inner = self.lock();
        let mut ready = Vec::new();
        for (&pos, cooldown) in inner.active.iter_mut() {
            *cooldown = cooldown.saturating_sub(1);
            if *cooldown == 0 {
                ready.push(pos);
            }
        }
        ready.sort_unstable();
        ready
    }

    pub fn save_if_dirty(&self) {
        let mut inner = self.lock();
        if !inner.dirty {
            return;
        }
        inner.dirty = false;
        let bytes = encode(&inner.boxes, self.size());
        drop(inner);
        let temporary = self.path.with_extension("tmp");
        if let Err(error) = fs::write(&temporary, bytes).and_then(|()| fs::rename(&temporary, &self.path)) {
            warn!(%error, "could not save container contents");
        }
    }
}

fn encode(boxes: &HashMap<BlockPos, Vec<ItemStack>>, size: usize) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_u8(FILE_VERSION);
    writer.put_varint(boxes.len() as i32);
    let mut positions: Vec<_> = boxes.keys().copied().collect();
    positions.sort_unstable();
    for pos in positions {
        writer.put_i32(pos.0);
        writer.put_i32(pos.1);
        writer.put_i32(pos.2);
        for index in 0..size {
            let stack = boxes[&pos].get(index).copied().unwrap_or(ItemStack::EMPTY);
            writer.put_varint(crate::enchant::stored_id(&stack));
            writer.put_varint(i32::from(stack.count));
            crate::enchant::write_meta_tail(&mut writer, &stack);
        }
    }
    writer.into_inner()
}

fn decode(bytes: &[u8], size: usize) -> Option<HashMap<BlockPos, Vec<ItemStack>>> {
    let mut reader = PacketReader::new(bytes);
    if reader.read_u8().ok()? != FILE_VERSION {
        return None;
    }
    let count = reader.read_varint().ok()?;
    if !(0..=MAX_BOXES).contains(&count) {
        return None;
    }
    let mut boxes = HashMap::new();
    for _ in 0..count {
        let pos = (reader.read_i32().ok()?, reader.read_i32().ok()?, reader.read_i32().ok()?);
        let mut slots = vec![ItemStack::EMPTY; size];
        for slot in &mut slots {
            let (item, has_meta) = crate::enchant::split_stored_id(reader.read_varint().ok()?)?;
            let amount = reader.read_varint().ok()?;
            if !(0..=64).contains(&amount) {
                return None;
            }
            *slot = ItemStack::new(item, amount as u8);
            if has_meta {
                let meta = crate::enchant::read_meta_tail(&mut reader).ok()?;
                if !slot.is_empty() {
                    slot.meta = meta;
                }
            }
        }
        boxes.insert(pos, slots);
    }
    reader.finish().ok()?;
    Some(boxes)
}

// ---------------------------------------------------------------------------
// Uniform container access
// ---------------------------------------------------------------------------

/// Which face of the target container an item passes through.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Face {
    Top,
    Bottom,
    Side,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Target {
    Chest(BlockPos),
    Furnace(BlockPos, CookKind),
    Brewing(BlockPos),
    Hopper(BlockPos),
    Dispenser(BlockPos),
}

impl Target {
    pub fn pos(self) -> BlockPos {
        match self {
            Self::Chest(p) | Self::Furnace(p, _) | Self::Brewing(p) | Self::Hopper(p) | Self::Dispenser(p) => p,
        }
    }
}

/// The container block with state `state` at `pos`, if it is one.
pub fn target_of_state(state: u32, pos: BlockPos) -> Option<Target> {
    if container::is_chest(state) {
        Some(Target::Chest(pos))
    } else if let Some(kind) = furnace::kind_of_state(state) {
        Some(Target::Furnace(pos, kind))
    } else if brewing::is_brewing_state(state) {
        Some(Target::Brewing(pos))
    } else if is_hopper(state) {
        Some(Target::Hopper(pos))
    } else if is_dispenser_like(state) {
        Some(Target::Dispenser(pos))
    } else {
        None
    }
}

/// Slots (in vanilla order) an item may be put into through `face`.
fn insert_slots(target: Target, face: Face, stack: ItemStack) -> Vec<usize> {
    match target {
        Target::Chest(_) => (0..container::CHEST_SIZE).collect(),
        Target::Hopper(_) => (0..HOPPER_SIZE).collect(),
        Target::Dispenser(_) => (0..DISPENSER_SIZE).collect(),
        Target::Furnace(..) => match face {
            Face::Top => vec![0],
            Face::Side if furnace::is_fuel(stack.item_id) => vec![1],
            _ => Vec::new(),
        },
        Target::Brewing(_) => match face {
            Face::Top if brewing::is_ingredient(stack.item_id) => vec![3],
            Face::Side if stack.item_id == brewing::BLAZE_POWDER => vec![4],
            Face::Side if brewing::is_bottle_item(stack.item_id) => vec![0, 1, 2],
            _ => Vec::new(),
        },
    }
}

fn slot_limit(target: Target, slot: usize, stack: ItemStack) -> u8 {
    match (target, slot) {
        (Target::Brewing(_), 0..=2) => 1,
        _ => stack.max(),
    }
}

/// Slots a hopper below / a dropper pulls from (checked with [`can_take`]).
fn take_slots(target: Target, face: Face) -> Vec<usize> {
    match target {
        Target::Chest(_) => (0..container::CHEST_SIZE).collect(),
        Target::Hopper(_) => (0..HOPPER_SIZE).collect(),
        Target::Dispenser(_) => (0..DISPENSER_SIZE).collect(),
        Target::Furnace(..) => match face {
            Face::Bottom => vec![2, 1],
            _ => Vec::new(),
        },
        Target::Brewing(_) => match face {
            Face::Bottom => vec![0, 1, 2, 3],
            _ => Vec::new(),
        },
    }
}

fn can_take(target: Target, slot: usize, stack: ItemStack) -> bool {
    match (target, slot) {
        (Target::Furnace(..), 1) => stack.item_id == EMPTY_BUCKET,
        (Target::Brewing(_), 3) => stack.item_id == brewing::GLASS_BOTTLE,
        _ => true,
    }
}

/// Puts as much of `stack` as fits into `slot`; returns the rest.
fn put_in_slot(slot: &mut ItemStack, stack: ItemStack, limit: u8) -> ItemStack {
    if stack.is_empty() {
        return ItemStack::EMPTY;
    }
    if slot.is_empty() {
        let moved = stack.count.min(limit);
        *slot = stack.with_count(moved);
        return stack.with_count(stack.count - moved);
    }
    if slot.same_item(stack) && slot.count < limit {
        let moved = stack.count.min(limit - slot.count);
        slot.count += moved;
        return stack.with_count(stack.count - moved);
    }
    stack
}

/// Handles to every container store of one dimension.
pub struct Stores {
    pub chests: Arc<ChestStore>,
    pub furnaces: Arc<FurnaceStore>,
    pub brewing: Arc<BrewingStore>,
    pub hoppers: Arc<SlotStore>,
    pub dispensers: Arc<SlotStore>,
}

impl Stores {
    pub fn for_root(root: &Path) -> Self {
        Self {
            chests: ChestStore::shared(root),
            furnaces: FurnaceStore::shared(root),
            brewing: BrewingStore::shared(root),
            hoppers: SlotStore::shared(root, BoxKind::Hopper),
            dispensers: SlotStore::shared(root, BoxKind::Dispenser),
        }
    }

    /// Runs `f` on the slots of the container.
    pub fn with_slots<R>(&self, target: Target, f: impl FnOnce(&mut [ItemStack]) -> R) -> R {
        match target {
            Target::Chest(pos) => {
                let mut items = self.chests.get(pos);
                let result = f(&mut items);
                self.chests.set(pos, items);
                result
            }
            Target::Furnace(pos, kind) => self.furnaces.edit(pos, kind, |furnace| f(&mut furnace.slots)),
            Target::Brewing(pos) => self.brewing.edit(pos, |stand| f(&mut stand.slots)),
            Target::Hopper(pos) => self.hoppers.edit(pos, f),
            Target::Dispenser(pos) => self.dispensers.edit(pos, f),
        }
    }

    /// Whether every slot is a full stack.
    pub fn is_full(&self, target: Target) -> bool {
        self.with_slots(target, |slots| slots.iter().all(|s| !s.is_empty() && s.count >= s.max()))
    }

    pub fn is_empty(&self, target: Target) -> bool {
        self.with_slots(target, |slots| slots.iter().all(|s| s.is_empty()))
    }

    /// Inserts `stack` through `face`; returns what did not fit.
    pub fn insert(&self, target: Target, face: Face, stack: ItemStack) -> ItemStack {
        let order = insert_slots(target, face, stack);
        if order.is_empty() || stack.is_empty() {
            return stack;
        }
        let was_empty = matches!(target, Target::Hopper(_)) && self.is_empty(target);
        let rest = self.with_slots(target, |slots| {
            let mut rest = stack;
            for &index in &order {
                if rest.is_empty() {
                    break;
                }
                if let Some(slot) = slots.get_mut(index) {
                    rest = put_in_slot(slot, rest, slot_limit(target, index, rest));
                }
            }
            rest
        });
        if let Target::Hopper(pos) = target {
            if was_empty && rest.count < stack.count && self.hoppers.cooldown(pos) == 0 {
                self.hoppers.set_cooldown(pos, TRANSFER_COOLDOWN);
            }
        }
        rest
    }

    /// Moves one item from `source` (through `face`) into the hopper at
    /// `hopper`; true when something moved.
    fn pull_one_into_hopper(&self, source: Target, face: Face, hopper: BlockPos) -> bool {
        for slot in take_slots(source, face) {
            let item = self.with_slots(source, |slots| slots.get(slot).copied().unwrap_or(ItemStack::EMPTY));
            if item.is_empty() || !can_take(source, slot, item) {
                continue;
            }
            let one = item.with_count(1);
            if self.insert(Target::Hopper(hopper), Face::Top, one).is_empty() {
                self.with_slots(source, |slots| slots[slot].shrink(1));
                return true;
            }
        }
        false
    }

    /// Moves one item out of `slots` of the hopper into `dest`.
    fn push_one(&self, hopper: BlockPos, dest: Target, face: Face) -> bool {
        for slot in 0..HOPPER_SIZE {
            let item = self.with_slots(Target::Hopper(hopper), |slots| slots[slot]);
            if item.is_empty() {
                continue;
            }
            let one = item.with_count(1);
            if self.insert(dest, face, one).is_empty() {
                self.with_slots(Target::Hopper(hopper), |slots| slots[slot].shrink(1));
                return true;
            }
        }
        false
    }
}

// ---------------------------------------------------------------------------
// Hopper behaviour
// ---------------------------------------------------------------------------

const DIMENSIONS: [Dimension; 3] = [Dimension::Overworld, Dimension::Nether, Dimension::End];
static TICKS: AtomicU64 = AtomicU64::new(0);
const SAVE_INTERVAL: u64 = 200;

/// Registers the hopper at `pos` so that it ticks.
pub fn register(world: &World, dim: Dimension, pos: BlockPos) {
    SlotStore::shared(&world.dim_root(dim), BoxKind::Hopper).register(pos);
}

/// Advances every registered hopper by one tick. Returns the containers whose
/// contents changed (so that comparators can be updated).
pub fn tick_all(world: &World, entities: &EntityManager) -> Vec<(Dimension, BlockPos)> {
    let mut touched = Vec::new();
    for dim in DIMENSIONS {
        let root = world.dim_root(dim);
        let hoppers = SlotStore::shared(&root, BoxKind::Hopper);
        let ready = hoppers.take_ready();
        if ready.is_empty() {
            continue;
        }
        let stores = Stores::for_root(&root);
        for pos in ready {
            tick_hopper(world, entities, &stores, dim, pos, &mut touched);
        }
    }
    if TICKS.fetch_add(1, Ordering::Relaxed) % SAVE_INTERVAL == SAVE_INTERVAL - 1 {
        for dim in DIMENSIONS {
            let root = world.dim_root(dim);
            SlotStore::shared(&root, BoxKind::Hopper).save_if_dirty();
            SlotStore::shared(&root, BoxKind::Dispenser).save_if_dirty();
        }
    }
    touched
}

/// One tick of the hopper at `pos` (cooldown already elapsed).
pub fn tick_hopper(
    world: &World,
    entities: &EntityManager,
    stores: &Stores,
    dim: Dimension,
    pos: BlockPos,
    touched: &mut Vec<(Dimension, BlockPos)>,
) {
    let Ok(state) = world.block_state_sync_in(dim, pos.0, pos.1, pos.2) else {
        return;
    };
    if !is_hopper(state) {
        stores.hoppers.unregister(pos);
        return;
    }
    if stores.hoppers.cooldown(pos) > 0 || !hopper_enabled(state) {
        return;
    }
    let me = Target::Hopper(pos);
    let mut moved = false;
    if !stores.is_empty(me) {
        let facing = facing_name(state).unwrap_or("down");
        let (dx, dy, dz) = placement::dir_offset(facing);
        let dest_pos = (pos.0 + dx, pos.1 + dy, pos.2 + dz);
        if let Ok(dest_state) = world.block_state_sync_in(dim, dest_pos.0, dest_pos.1, dest_pos.2) {
            if facing == "down" && crate::farming::nm(dest_state) == "composter" {
                if crate::bonemeal::hopper_push_into_composter(world, stores, dim, pos, dest_pos, dest_state) {
                    moved = true;
                    touched.push((dim, dest_pos));
                }
            } else if let Some(dest) = target_of_state(dest_state, dest_pos) {
                let face = match facing {
                    "down" => Face::Top,
                    "up" => Face::Bottom,
                    _ => Face::Side,
                };
                if stores.push_one(pos, dest, face) {
                    moved = true;
                    touched.push((dim, dest_pos));
                }
            }
        }
    }
    if !stores.is_full(me) {
        let above = (pos.0, pos.1 + 1, pos.2);
        let above_state = world.block_state_sync_in(dim, above.0, above.1, above.2).unwrap_or(blocks::AIR);
        if crate::farming::nm(above_state) == "composter" {
            if crate::bonemeal::hopper_pull_from_composter(world, stores, dim, pos, above, above_state) {
                moved = true;
                touched.push((dim, above));
            }
        } else if let Some(source) = target_of_state(above_state, above) {
            if stores.pull_one_into_hopper(source, Face::Bottom, pos) {
                moved = true;
                touched.push((dim, above));
            }
        } else if pick_up_items(entities, stores, dim, pos) {
            moved = true;
        }
    }
    if moved {
        stores.hoppers.set_cooldown(pos, TRANSFER_COOLDOWN);
        touched.push((dim, pos));
    }
}

/// Takes one item entity lying in the column above the hopper.
fn pick_up_items(entities: &EntityManager, stores: &Stores, dim: Dimension, pos: BlockPos) -> bool {
    let center = [f64::from(pos.0) + 0.5, f64::from(pos.1) + 1.0, f64::from(pos.2) + 0.5];
    let (low, high) = (f64::from(pos.1) + 11.0 / 16.0, f64::from(pos.1) + 2.0);
    for entity in entities.nearby_in(dim, center, 3.0) {
        let EntityKind::Item { stack, .. } = entity.kind else {
            continue;
        };
        let [x, y, z] = entity.pos;
        // Item entities are 0.25 x 0.25.
        let inside = (x - center[0]).abs() <= 0.5 + 0.125
            && (z - center[2]).abs() <= 0.5 + 0.125
            && y + 0.25 >= low
            && y <= high;
        if !inside {
            continue;
        }
        let rest = stores.insert(Target::Hopper(pos), Face::Top, stack);
        if rest.count == stack.count {
            continue;
        }
        if entities.remove(entity.id) && !rest.is_empty() {
            entities.spawn_item_in(dim, rest, entity.pos, entity.vel, 0);
        }
        return true;
    }
    false
}

/// Spills the contents of a removed hopper/dispenser/dropper (block state
/// `removed_state`) as item entities and forgets the container.
pub fn drop_contents_in(
    root: &Path,
    entities: &EntityManager,
    dim: Dimension,
    pos: BlockPos,
    removed_state: u32,
) {
    let kind = if is_hopper(removed_state) {
        BoxKind::Hopper
    } else if is_dispenser_like(removed_state) {
        BoxKind::Dispenser
    } else {
        return;
    };
    let store = SlotStore::shared(root, kind);
    for stack in store.remove(pos) {
        entities.drop_block_item_in(dim, pos.0, pos.1, pos.2, stack);
    }
    store.save_if_dirty();
}

/// Comparator output of a hopper/dispenser/dropper container at `pos`.
pub fn comparator_signal(root: &Path, state: u32, pos: BlockPos) -> Option<u8> {
    let kind = if is_hopper(state) {
        BoxKind::Hopper
    } else if is_dispenser_like(state) {
        BoxKind::Dispenser
    } else {
        return None;
    };
    let items = SlotStore::shared(root, kind).get(pos);
    Some(crate::redstone::analog_signal(items.iter().map(|s| (s.count, s.max())), items.len()))
}

/// Positions with items, for tests and diagnostics.
pub fn occupied(root: &Path, kind: BoxKind) -> HashSet<BlockPos> {
    SlotStore::shared(root, kind).lock().boxes.keys().copied().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{config::WorldConfig, players::PlayerRegistry};

    pub(crate) struct Env {
        pub world: Arc<World>,
        pub entities: Arc<EntityManager>,
        pub players: Arc<PlayerRegistry>,
        pub stores: Stores,
    }

    impl Env {
        pub fn new() -> Self {
            let world = Arc::new(
                World::open(WorldConfig {
                    path: std::env::temp_dir().join(format!("rustmc-hopper-{}", rand::random::<u64>())),
                    ..WorldConfig::default()
                })
                .unwrap(),
            );
            let players = Arc::new(PlayerRegistry::new());
            let entities = EntityManager::new(players.clone(), world.clone());
            let stores = Stores::for_root(&world.dim_root(Dimension::Overworld));
            for x in -3..=6 {
                for z in -3..=3 {
                    world.set_block_sync(x, 100, z, blocks::STONE).unwrap();
                    for y in 101..=104 {
                        world.set_block_sync(x, y, z, blocks::AIR).unwrap();
                    }
                }
            }
            Self { world, entities, players, stores }
        }

        pub fn put_named(&self, pos: BlockPos, name: &str, props: &[(&str, &str)]) {
            let state = blocks::by_name(name).unwrap().state_with(props);
            self.world.set_block_sync(pos.0, pos.1, pos.2, state).unwrap();
        }

        pub fn hopper(&self, pos: BlockPos, facing: &str) {
            self.put_named(pos, "hopper", &[("facing", facing), ("enabled", "true")]);
            self.stores.hoppers.register(pos);
        }

        pub fn tick(&self) -> Vec<(Dimension, BlockPos)> {
            tick_all(&self.world, &self.entities)
        }
    }

    impl Drop for Env {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(self.world.root());
        }
    }

    const COBBLE: u32 = 14;
    fn fuel_item() -> u32 {
        // A stackable item with a burn time (coal, planks, ...).
        (1..1300)
            .find(|&id| furnace::is_fuel(id) && ItemStack::new(id, 1).max() > 1)
            .expect("a stackable fuel exists")
    }

    #[test]
    fn hopper_moves_one_item_every_eight_ticks_into_a_chest() {
        let env = Env::new();
        env.hopper((0, 101, 0), "down");
        env.world.set_block_sync(0, 100, 0, blocks::CHEST).unwrap();
        env.stores.hoppers.set((0, 101, 0), &[ItemStack::new(COBBLE, 3), ItemStack::EMPTY, ItemStack::EMPTY, ItemStack::EMPTY, ItemStack::EMPTY]);
        let moved = |env: &Env| -> u32 { env.stores.chests.get((0, 100, 0)).iter().map(|s| u32::from(s.count)).sum() };
        env.tick();
        assert_eq!(moved(&env), 1, "first item moves right away");
        for _ in 0..7 {
            env.tick();
        }
        assert_eq!(moved(&env), 1, "then it rests for 8 ticks");
        env.tick();
        assert_eq!(moved(&env), 2);
        for _ in 0..8 {
            env.tick();
        }
        assert_eq!(moved(&env), 3);
        assert!(env.stores.is_empty(Target::Hopper((0, 101, 0))));
    }

    #[test]
    fn powered_hopper_is_locked() {
        let env = Env::new();
        env.put_named((0, 101, 0), "hopper", &[("facing", "down"), ("enabled", "false")]);
        env.stores.hoppers.register((0, 101, 0));
        env.world.set_block_sync(0, 100, 0, blocks::CHEST).unwrap();
        env.stores.hoppers.set((0, 101, 0), &[ItemStack::new(COBBLE, 2), ItemStack::EMPTY, ItemStack::EMPTY, ItemStack::EMPTY, ItemStack::EMPTY]);
        for _ in 0..20 {
            env.tick();
        }
        assert!(env.stores.chests.get((0, 100, 0)).iter().all(|s| s.is_empty()));
        env.put_named((0, 101, 0), "hopper", &[("facing", "down"), ("enabled", "true")]);
        env.tick();
        assert_eq!(env.stores.chests.get((0, 100, 0))[0].count, 1);
    }

    #[test]
    fn hopper_pulls_from_the_container_above() {
        let env = Env::new();
        env.hopper((0, 101, 0), "east");
        env.world.set_block_sync(0, 102, 0, blocks::CHEST).unwrap();
        let mut items = [ItemStack::EMPTY; container::CHEST_SIZE];
        items[5] = ItemStack::new(COBBLE, 2);
        env.stores.chests.set((0, 102, 0), items);
        env.tick();
        assert_eq!(env.stores.chests.get((0, 102, 0))[5].count, 1);
        assert_eq!(env.stores.hoppers.get((0, 101, 0))[0].count, 1);
    }

    #[test]
    fn furnace_sides_route_items_like_vanilla() {
        let env = Env::new();
        let fuel = fuel_item();
        // Hopper above the furnace: everything goes to the input slot.
        env.put_named((0, 101, 0), "furnace", &[("facing", "north"), ("lit", "false")]);
        env.hopper((0, 102, 0), "down");
        env.stores.hoppers.set((0, 102, 0), &[ItemStack::new(fuel, 2), ItemStack::EMPTY, ItemStack::EMPTY, ItemStack::EMPTY, ItemStack::EMPTY]);
        env.tick();
        let snapshot = env.stores.furnaces.snapshot((0, 101, 0)).unwrap();
        assert_eq!(snapshot.slots[0].item_id, fuel);
        assert!(snapshot.slots[1].is_empty());
        // Hopper beside the furnace: only fuel, into the fuel slot.
        env.put_named((2, 101, 0), "furnace", &[("facing", "north"), ("lit", "false")]);
        env.hopper((1, 101, 0), "east");
        env.stores.hoppers.set((1, 101, 0), &[ItemStack::new(COBBLE, 1), ItemStack::new(fuel, 2), ItemStack::EMPTY, ItemStack::EMPTY, ItemStack::EMPTY]);
        env.tick();
        let side = env.stores.furnaces.snapshot((2, 101, 0)).unwrap();
        assert_eq!(side.slots[1].item_id, fuel);
        assert_eq!(side.slots[1].count, 1);
        assert!(side.slots[0].is_empty());
        // Hopper below pulls the output (and nothing from the input).
        env.put_named((4, 102, 0), "furnace", &[("facing", "north"), ("lit", "false")]);
        env.hopper((4, 101, 0), "down");
        env.world.set_block_sync(4, 100, 0, blocks::CHEST).unwrap();
        env.stores.furnaces.edit((4, 102, 0), CookKind::Smelting, |f| {
            f.slots[0] = ItemStack::new(COBBLE, 5);
            f.slots[2] = ItemStack::new(COBBLE, 4);
        });
        env.tick();
        let below = env.stores.furnaces.snapshot((4, 102, 0)).unwrap();
        assert_eq!(below.slots[2].count, 3);
        assert_eq!(below.slots[0].count, 5);
        assert_eq!(env.stores.hoppers.get((4, 101, 0))[0].count, 1);
        for _ in 0..8 {
            env.tick();
        }
        assert_eq!(env.stores.chests.get((4, 100, 0))[0].count, 1);
    }

    #[test]
    fn hopper_picks_up_item_entities_on_top() {
        let env = Env::new();
        env.hopper((0, 101, 0), "down");
        env.world.set_block_sync(0, 100, 0, blocks::STONE).unwrap();
        let id = env
            .entities
            .spawn_item_in(Dimension::Overworld, ItemStack::new(COBBLE, 5), [0.5, 102.2, 0.5], [0.0; 3], 10)
            .unwrap();
        // Far away items are ignored.
        env.entities
            .spawn_item_in(Dimension::Overworld, ItemStack::new(COBBLE, 7), [3.5, 102.2, 0.5], [0.0; 3], 0);
        env.tick();
        assert_eq!(env.stores.hoppers.get((0, 101, 0))[0], ItemStack::new(COBBLE, 5));
        assert!(env.entities.get(id).is_none());
        assert_eq!(env.entities.len(), 1);
    }

    #[test]
    fn hopper_chain_passes_items_on_with_cooldown() {
        let env = Env::new();
        env.hopper((0, 101, 0), "east");
        env.hopper((1, 101, 0), "east");
        env.world.set_block_sync(2, 101, 0, blocks::CHEST).unwrap();
        env.stores.hoppers.set((0, 101, 0), &[ItemStack::new(COBBLE, 2), ItemStack::EMPTY, ItemStack::EMPTY, ItemStack::EMPTY, ItemStack::EMPTY]);
        env.tick();
        assert_eq!(env.stores.hoppers.get((1, 101, 0))[0].count, 1);
        assert!(env.stores.chests.get((2, 101, 0)).iter().all(|s| s.is_empty()), "receiving hopper waits");
        for _ in 0..8 {
            env.tick();
        }
        assert_eq!(env.stores.chests.get((2, 101, 0))[0].count, 1);
    }

    #[test]
    fn contents_persist_and_drop_when_broken() {
        let env = Env::new();
        let root = env.world.dim_root(Dimension::Overworld);
        let mut enchanted = ItemStack::new(COBBLE, 3);
        enchanted.meta.damage = 7;
        env.stores.hoppers.set((1, 101, 1), &[enchanted, ItemStack::new(15, 64), ItemStack::EMPTY, ItemStack::EMPTY, ItemStack::new(16, 1)]);
        let mut nine = vec![ItemStack::EMPTY; 9];
        nine[8] = ItemStack::new(COBBLE, 9);
        env.stores.dispensers.set((2, 101, 1), &nine);
        env.stores.hoppers.save_if_dirty();
        env.stores.dispensers.save_if_dirty();
        let reopened = SlotStore::open(&root, BoxKind::Hopper);
        assert_eq!(reopened.get((1, 101, 1))[0], enchanted);
        assert_eq!(reopened.get((1, 101, 1))[4], ItemStack::new(16, 1));
        assert!(reopened.is_registered((1, 101, 1)));
        let dispensers = SlotStore::open(&root, BoxKind::Dispenser);
        assert_eq!(dispensers.get((2, 101, 1))[8], ItemStack::new(COBBLE, 9));
        let state = blocks::by_name("hopper").unwrap().default_state;
        let before = env.entities.len();
        drop_contents_in(&root, &env.entities, Dimension::Overworld, (1, 101, 1), state);
        assert_eq!(env.entities.len(), before + 3);
        assert!(env.stores.hoppers.get((1, 101, 1)).iter().all(|s| s.is_empty()));
        assert!(SlotStore::open(&root, BoxKind::Hopper).get((1, 101, 1)).iter().all(|s| s.is_empty()));
    }

    #[test]
    fn comparator_signal_for_hopper_and_dispenser() {
        let env = Env::new();
        let root = env.world.dim_root(Dimension::Overworld);
        let hopper_state = blocks::by_name("hopper").unwrap().default_state;
        assert_eq!(comparator_signal(&root, hopper_state, (0, 101, 0)), Some(0));
        env.stores.hoppers.set((0, 101, 0), &[ItemStack::new(COBBLE, 64); 5]);
        assert_eq!(comparator_signal(&root, hopper_state, (0, 101, 0)), Some(15));
        env.stores.hoppers.set((0, 101, 0), &[ItemStack::new(COBBLE, 32), ItemStack::EMPTY, ItemStack::EMPTY, ItemStack::EMPTY, ItemStack::EMPTY]);
        assert_eq!(comparator_signal(&root, hopper_state, (0, 101, 0)), Some(2));
        let dropper = blocks::by_name("dropper").unwrap().default_state;
        assert_eq!(comparator_signal(&root, dropper, (5, 101, 0)), Some(0));
        assert_eq!(comparator_signal(&root, blocks::STONE, (5, 101, 0)), None);
    }

    #[test]
    fn state_ranges_match_the_registry() {
        let h = blocks::by_name("hopper").unwrap();
        assert_eq!((h.min_state, h.max_state), (*HOPPER_STATES.start(), *HOPPER_STATES.end()));
        let d = blocks::by_name("dispenser").unwrap();
        assert_eq!((d.min_state, d.max_state), (*DISPENSER_STATES.start(), *DISPENSER_STATES.end()));
        let r = blocks::by_name("dropper").unwrap();
        assert_eq!((r.min_state, r.max_state), (*DROPPER_STATES.start(), *DROPPER_STATES.end()));
    }
}
