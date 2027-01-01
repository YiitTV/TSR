//! Furnaces, blast furnaces and smokers: per-block state, the vanilla tick
//! rules, persistence (`furnaces.bin` in the world folder) and a server-wide
//! 20 TPS ticker that keeps them running while nobody has them open.
//!
//! Slots: 0 input, 1 fuel, 2 output. Experience is not stored or awarded.

use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use mc_protocol::codec::{PacketReader, PacketWriter};
use tracing::warn;

use crate::{
    container::BlockPos,
    entities::EntityManager,
    inventory::ItemStack,
    players::PlayerRegistry,
    recipes::{self, CookKind},
    world::World,
};

const BUCKET: u32 = 1012;
const LAVA_BUCKET: u32 = 1014;

/// Block state id ranges of 1.21.11 (blocks.json): facing(4) x lit(2), `lit`
/// true is the even offset.
const FURNACE_STATES: std::ops::RangeInclusive<u32> = 5126..=5133;
const SMOKER_STATES: std::ops::RangeInclusive<u32> = 20552..=20559;
const BLAST_FURNACE_STATES: std::ops::RangeInclusive<u32> = 20560..=20567;

/// Which cooking station a block state is, if any.
pub fn kind_of_state(state: u32) -> Option<CookKind> {
    if FURNACE_STATES.contains(&state) {
        Some(CookKind::Smelting)
    } else if BLAST_FURNACE_STATES.contains(&state) {
        Some(CookKind::Blasting)
    } else if SMOKER_STATES.contains(&state) {
        Some(CookKind::Smoking)
    } else {
        None
    }
}

fn state_start(kind: CookKind) -> u32 {
    match kind {
        CookKind::Blasting => *BLAST_FURNACE_STATES.start(),
        CookKind::Smoking => *SMOKER_STATES.start(),
        _ => *FURNACE_STATES.start(),
    }
}

/// Whether the block state is a lit furnace of any kind.
pub fn state_is_lit(state: u32) -> bool {
    kind_of_state(state).is_some_and(|kind| (state - state_start(kind)) % 2 == 0)
}

/// The same block (facing kept) with the given `lit` value.
pub fn state_with_lit(state: u32, lit: bool) -> u32 {
    match kind_of_state(state) {
        Some(kind) => {
            let facing = (state - state_start(kind)) / 2;
            state_start(kind) + facing * 2 + u32::from(!lit)
        }
        None => state,
    }
}

/// Default total cook time shown when the input is not smeltable.
pub fn default_cook_total(kind: CookKind) -> u32 {
    match kind {
        CookKind::Blasting | CookKind::Smoking => 100,
        _ => 200,
    }
}

/// Burn time of a fuel item in this station (blast furnace/smoker: half).
pub fn fuel_duration(kind: CookKind, item: u32) -> Option<u32> {
    let ticks = recipes::fuel_ticks(item)?;
    Some(match kind {
        CookKind::Blasting | CookKind::Smoking => ticks / 2,
        _ => ticks,
    })
}

pub fn is_fuel(item: u32) -> bool {
    recipes::fuel_ticks(item).is_some()
}

pub fn is_smeltable(kind: CookKind, item: u32) -> bool {
    recipes::smelting(kind, item).is_some()
}

#[derive(Clone, Debug, PartialEq)]
pub struct Furnace {
    pub kind: CookKind,
    pub slots: [ItemStack; 3],
    /// Ticks of burning left (property 0).
    pub burn_left: u32,
    /// Burn time of the fuel last consumed (property 1).
    pub burn_total: u32,
    /// Cook progress (property 2).
    pub cook: u32,
    /// Cook time needed for the current input (property 3).
    pub cook_total: u32,
    /// Accumulated experience from completed smelting operations, released when output is taken.
    pub stored_xp: f32,
    last_tick: u64,
    published_lit: bool,
}

impl Furnace {
    pub fn new(kind: CookKind, now: u64) -> Self {
        Self {
            kind,
            slots: [ItemStack::EMPTY; 3],
            burn_left: 0,
            burn_total: 0,
            cook: 0,
            cook_total: default_cook_total(kind),
            stored_xp: 0.0,
            last_tick: now,
            published_lit: false,
        }
    }

    pub fn is_lit(&self) -> bool {
        self.burn_left > 0
    }

    fn is_empty(&self) -> bool {
        self.slots.iter().all(|stack| stack.is_empty())
            && self.burn_left == 0
            && self.cook == 0
            && self.stored_xp <= 0.0
    }

    /// Releases and clears all accumulated furnace experience as integer XP points.
    pub fn take_stored_xp(&mut self) -> i32 {
        let xp = crate::experience::furnace_xp_amount(self.stored_xp, rand::random::<f32>());
        self.stored_xp = 0.0;
        xp
    }

    /// Whether the input can be cooked into the output slot right now.
    fn can_burn(&self) -> Option<recipes::CookRecipe> {
        let input = self.slots[0];
        if input.is_empty() {
            return None;
        }
        let recipe = recipes::smelting(self.kind, input.item_id)?;
        let output = self.slots[2];
        if output.is_empty() {
            return Some(recipe);
        }
        let result = ItemStack::new(recipe.result, 1);
        if !output.same_item(result)
            || u16::from(output.count) + u16::from(recipe.count) > u16::from(result.max())
        {
            return None;
        }
        Some(recipe)
    }

    /// One game tick of `AbstractFurnaceBlockEntity.serverTick`.
    pub fn tick(&mut self) {
        let was_lit = self.is_lit();
        if was_lit {
            self.burn_left -= 1;
        }
        let fuel = self.slots[1];
        let recipe = self.can_burn();
        if self.is_lit() || (!fuel.is_empty() && !self.slots[0].is_empty()) {
            if !self.is_lit() && recipe.is_some() {
                if let Some(duration) = fuel_duration(self.kind, fuel.item_id).filter(|&d| d > 0) {
                    self.burn_left = duration;
                    self.burn_total = duration;
                    if fuel.item_id == LAVA_BUCKET {
                        self.slots[1] = ItemStack::new(BUCKET, 1);
                    } else {
                        self.slots[1].shrink(1);
                    }
                }
            }
            match recipe {
                Some(recipe) if self.is_lit() => {
                    self.cook_total = recipe.cook_ticks;
                    self.cook += 1;
                    if self.cook >= self.cook_total {
                        self.cook = 0;
                        let output = self.slots[2];
                        self.slots[2] = if output.is_empty() {
                            ItemStack::new(recipe.result, recipe.count)
                        } else {
                            ItemStack::new(output.item_id, output.count + recipe.count)
                        };
                        self.slots[0].shrink(1);
                        if recipe.experience > 0.0 {
                            self.stored_xp += recipe.experience;
                        }
                    }
                }
                _ => self.cook = 0,
            }
        } else if self.cook > 0 {
            self.cook = self.cook.saturating_sub(2).min(self.cook_total);
        }
        if let Some(recipe) = recipes::smelting(self.kind, self.slots[0].item_id) {
            self.cook_total = recipe.cook_ticks;
        } else if self.slots[0].is_empty() {
            self.cook_total = default_cook_total(self.kind);
        }
    }

    /// Whether ticking can still change anything.
    fn idle(&self) -> bool {
        !self.is_lit() && self.cook == 0 && (self.slots[1].is_empty() || self.can_burn().is_none())
    }

    fn advance_to(&mut self, now: u64) {
        let ticks = now.saturating_sub(self.last_tick).min(1_000_000);
        self.last_tick = now;
        for _ in 0..ticks {
            if self.idle() {
                break;
            }
            self.tick();
        }
    }

    /// The four window properties: lit time, lit duration, cook progress,
    /// cook total.
    pub fn properties(&self) -> [i16; 4] {
        [
            self.burn_left.min(i16::MAX as u32) as i16,
            self.burn_total.min(i16::MAX as u32) as i16,
            self.cook.min(i16::MAX as u32) as i16,
            self.cook_total.min(i16::MAX as u32) as i16,
        ]
    }
}

// ---------------------------------------------------------------------------
// Store
// ---------------------------------------------------------------------------

const FILE_VERSION: u8 = 2;
const MAX_FURNACES: i32 = 1_000_000;

/// A change of the `lit` block property that must reach the world.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LitChange {
    pub pos: BlockPos,
    pub lit: bool,
}

struct Inner {
    furnaces: HashMap<BlockPos, Furnace>,
    dirty: bool,
}

pub struct FurnaceStore {
    path: PathBuf,
    start: Instant,
    inner: Mutex<Inner>,
    ticker: AtomicBool,
}

impl FurnaceStore {
    pub fn shared(root: &Path) -> Arc<FurnaceStore> {
        static STORES: OnceLock<Mutex<HashMap<PathBuf, Arc<FurnaceStore>>>> = OnceLock::new();
        let mut stores = STORES
            .get_or_init(|| Mutex::new(HashMap::new()))
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        stores
            .entry(root.to_path_buf())
            .or_insert_with(|| Arc::new(Self::open(root)))
            .clone()
    }

    pub fn open(root: &Path) -> Self {
        let path = root.join("furnaces.bin");
        let furnaces = match fs::read(&path) {
            Ok(bytes) => decode(&bytes).unwrap_or_else(|| {
                warn!(path = %path.display(), "ignoring unreadable furnace file");
                HashMap::new()
            }),
            Err(_) => HashMap::new(),
        };
        Self {
            path,
            start: Instant::now(),
            inner: Mutex::new(Inner {
                furnaces,
                dirty: false,
            }),
            ticker: AtomicBool::new(false),
        }
    }

    fn now(&self) -> u64 {
        (self.start.elapsed().as_millis() / 50) as u64
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// Runs `f` on the furnace at `pos` (created empty when missing) after
    /// catching it up to the current tick.
    pub fn edit<R>(&self, pos: BlockPos, kind: CookKind, f: impl FnOnce(&mut Furnace) -> R) -> R {
        let now = self.now();
        let mut inner = self.lock();
        let furnace = inner.furnaces.entry(pos).or_insert_with(|| Furnace::new(kind, now));
        furnace.kind = kind;
        furnace.advance_to(now);
        let before = furnace.clone();
        let result = f(furnace);
        let changed = *furnace != before;
        inner.dirty |= changed;
        result
    }

    /// Current state (caught up), without creating an entry.
    pub fn snapshot(&self, pos: BlockPos) -> Option<Furnace> {
        let now = self.now();
        let mut inner = self.lock();
        let furnace = inner.furnaces.get_mut(&pos)?;
        furnace.advance_to(now);
        Some(furnace.clone())
    }

    /// Removes a furnace and returns its item contents.
    #[allow(dead_code)]
    pub fn remove(&self, pos: BlockPos) -> Vec<ItemStack> {
        self.remove_with_xp(pos).0
    }

    /// Removes a furnace and returns its item contents plus accumulated XP.
    pub fn remove_with_xp(&self, pos: BlockPos) -> (Vec<ItemStack>, f32) {
        let mut inner = self.lock();
        match inner.furnaces.remove(&pos) {
            Some(furnace) => {
                inner.dirty = true;
                let items = furnace.slots.into_iter().filter(|stack| !stack.is_empty()).collect();
                (items, furnace.stored_xp)
            }
            None => (Vec::new(), 0.0),
        }
    }

    /// Catches every furnace up and returns the lit transitions to publish.
    pub fn tick_all(&self) -> Vec<LitChange> {
        let now = self.now();
        let mut inner = self.lock();
        let mut changes = Vec::new();
        let mut emptied = Vec::new();
        for (&pos, furnace) in inner.furnaces.iter_mut() {
            furnace.advance_to(now);
            let lit = furnace.is_lit();
            if lit != furnace.published_lit {
                furnace.published_lit = lit;
                changes.push(LitChange { pos, lit });
            }
            if furnace.is_empty() && !lit {
                emptied.push(pos);
            }
        }
        for pos in emptied {
            inner.furnaces.remove(&pos);
            inner.dirty = true;
        }
        changes
    }

    pub fn save_if_dirty(&self) {
        let mut inner = self.lock();
        if !inner.dirty {
            return;
        }
        inner.dirty = false;
        let bytes = encode(&inner.furnaces);
        drop(inner);
        let temporary = self.path.with_extension("tmp");
        if let Err(error) = fs::write(&temporary, bytes).and_then(|()| fs::rename(&temporary, &self.path)) {
            warn!(%error, "could not save furnaces");
        }
    }

    /// Starts the server-wide ticker (once per store).
    #[allow(dead_code)]
    pub fn ensure_ticker(self: &Arc<Self>, world: Arc<World>, players: Arc<PlayerRegistry>) {
        self.ensure_ticker_in(crate::world::Dimension::Overworld, world, players);
    }

    /// Starts the server-wide ticker for `dim` (once per store).
    pub fn ensure_ticker_in(
        self: &Arc<Self>,
        dim: crate::world::Dimension,
        world: Arc<World>,
        players: Arc<PlayerRegistry>,
    ) {
        if self.ticker.swap(true, Ordering::SeqCst) {
            return;
        }
        let store = self.clone();
        tokio::spawn(async move {
            let mut timer = tokio::time::interval(Duration::from_millis(50));
            timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            let mut counter = 0_u32;
            loop {
                timer.tick().await;
                for change in store.tick_all() {
                    let (x, y, z) = change.pos;
                    if let Ok(state) = world.block_state_in(dim, x, y, z).await {
                        if kind_of_state(state).is_some() && state_is_lit(state) != change.lit {
                            let new_state = state_with_lit(state, change.lit);
                            if world.set_block_in(dim, x, y, z, new_state).await.is_ok() {
                                players.broadcast_block_change_in(dim, x, y, z, new_state, None);
                            }
                        }
                    }
                }
                counter += 1;
                if counter % 100 == 0 {
                    store.save_if_dirty();
                }
            }
        });
    }
}

/// Spills the contents (and any stored XP) of a removed furnace block as entities.
#[allow(dead_code)]
pub fn drop_contents(store: &FurnaceStore, entities: &EntityManager, pos: BlockPos) {
    drop_contents_in(store, entities, crate::world::Dimension::Overworld, pos);
}

pub fn drop_contents_in(
    store: &FurnaceStore,
    entities: &EntityManager,
    dim: crate::world::Dimension,
    pos: BlockPos,
) {
    let (items, stored_xp) = store.remove_with_xp(pos);
    for stack in items {
        entities.drop_block_item_in(dim, pos.0, pos.1, pos.2, stack);
    }
    let xp = crate::experience::furnace_xp_amount(stored_xp, rand::random::<f32>());
    if xp > 0 {
        entities.spawn_xp_orbs_in(
            dim,
            [f64::from(pos.0) + 0.5, f64::from(pos.1) + 0.5, f64::from(pos.2) + 0.5],
            xp,
        );
    }
    store.save_if_dirty();
}

fn encode(furnaces: &HashMap<BlockPos, Furnace>) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_u8(FILE_VERSION);
    writer.put_varint(furnaces.len() as i32);
    let mut positions: Vec<_> = furnaces.keys().copied().collect();
    positions.sort_unstable();
    for pos in positions {
        let furnace = &furnaces[&pos];
        writer.put_i32(pos.0);
        writer.put_i32(pos.1);
        writer.put_i32(pos.2);
        writer.put_u8(furnace.kind as u8);
        for stack in furnace.slots {
            writer.put_varint(crate::enchant::stored_id(&stack));
            writer.put_varint(i32::from(stack.count));
            crate::enchant::write_meta_tail(&mut writer, &stack);
        }
        writer.put_varint(furnace.burn_left as i32);
        writer.put_varint(furnace.burn_total as i32);
        writer.put_varint(furnace.cook as i32);
        writer.put_varint(furnace.cook_total as i32);
        writer.put_f32(furnace.stored_xp);
    }
    writer.into_inner()
}

fn decode(bytes: &[u8]) -> Option<HashMap<BlockPos, Furnace>> {
    let mut reader = PacketReader::new(bytes);
    let version = reader.read_u8().ok()?;
    if !(1..=FILE_VERSION).contains(&version) {
        return None;
    }
    let count = reader.read_varint().ok()?;
    if !(0..=MAX_FURNACES).contains(&count) {
        return None;
    }
    let mut furnaces = HashMap::new();
    for _ in 0..count {
        let pos = (reader.read_i32().ok()?, reader.read_i32().ok()?, reader.read_i32().ok()?);
        let kind = match reader.read_u8().ok()? {
            0 => CookKind::Smelting,
            1 => CookKind::Blasting,
            2 => CookKind::Smoking,
            _ => return None,
        };
        let mut furnace = Furnace::new(kind, 0);
        for slot in &mut furnace.slots {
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
        let mut number = || reader.read_varint().ok().filter(|v| (0..=1_000_000).contains(v)).map(|v| v as u32);
        furnace.burn_left = number()?;
        furnace.burn_total = number()?;
        furnace.cook = number()?;
        furnace.cook_total = number()?;
        if version >= 2 {
            let xp = reader.read_f32().ok()?;
            if !xp.is_finite() || xp < 0.0 {
                return None;
            }
            furnace.stored_xp = xp;
        }
        furnace.published_lit = furnace.is_lit();
        furnaces.insert(pos, furnace);
    }
    reader.finish().ok()?;
    Some(furnaces)
}

#[cfg(test)]
mod tests {
    use super::*;

    const COAL: u32 = 896;
    const RAW_IRON: u32 = 903;
    const IRON_INGOT: u32 = 904;
    const BEEF: u32 = 1110;
    const COOKED_BEEF: u32 = 1111;
    const SAND: u32 = 59;

    fn furnace(kind: CookKind, input: ItemStack, fuel: ItemStack) -> Furnace {
        let mut f = Furnace::new(kind, 0);
        f.slots[0] = input;
        f.slots[1] = fuel;
        f
    }

    #[test]
    fn state_helpers() {
        assert_eq!(kind_of_state(5127), Some(CookKind::Smelting));
        assert_eq!(kind_of_state(20553), Some(CookKind::Smoking));
        assert_eq!(kind_of_state(20561), Some(CookKind::Blasting));
        assert_eq!(kind_of_state(1), None);
        assert!(!state_is_lit(5127));
        assert_eq!(state_with_lit(5127, true), 5126);
        assert_eq!(state_with_lit(5126, false), 5127);
        assert_eq!(state_with_lit(5129, true), 5128);
        assert_eq!(state_with_lit(20561, true), 20560);
    }

    #[test]
    fn smelts_iron_and_consumes_fuel() {
        let mut f = furnace(CookKind::Smelting, ItemStack::new(RAW_IRON, 2), ItemStack::new(COAL, 1));
        f.tick();
        assert!(f.is_lit());
        assert_eq!(f.burn_total, 1600);
        assert!(f.slots[1].is_empty());
        for _ in 0..199 {
            f.tick();
        }
        assert_eq!(f.slots[2], ItemStack::new(IRON_INGOT, 1));
        assert_eq!(f.slots[0], ItemStack::new(RAW_IRON, 1));
        for _ in 0..200 {
            f.tick();
        }
        assert_eq!(f.slots[2], ItemStack::new(IRON_INGOT, 2));
        assert!(f.slots[0].is_empty());
        assert!((f.stored_xp - 1.4).abs() < 1e-5);
        let awarded = f.take_stored_xp();
        assert!((1..=2).contains(&awarded));
        assert_eq!(f.stored_xp, 0.0);
        // 400 ticks used of 1600
        assert_eq!(f.burn_left, 1600 - 399);
        for _ in 0..1201 {
            f.tick();
        }
        assert!(!f.is_lit());
    }

    #[test]
    fn blast_furnace_is_twice_as_fast_and_burns_fuel_twice_as_fast() {
        let mut f = furnace(CookKind::Blasting, ItemStack::new(RAW_IRON, 1), ItemStack::new(COAL, 1));
        for _ in 0..100 {
            f.tick();
        }
        assert_eq!(f.slots[2], ItemStack::new(IRON_INGOT, 1));
        assert_eq!(f.burn_total, 800);
        // Smoker only cooks food.
        let mut s = furnace(CookKind::Smoking, ItemStack::new(RAW_IRON, 1), ItemStack::new(COAL, 1));
        s.tick();
        assert!(!s.is_lit());
        let mut s = furnace(CookKind::Smoking, ItemStack::new(BEEF, 1), ItemStack::new(COAL, 1));
        for _ in 0..100 {
            s.tick();
        }
        assert_eq!(s.slots[2], ItemStack::new(COOKED_BEEF, 1));
    }

    #[test]
    fn stops_when_output_full_or_different() {
        let mut f = furnace(CookKind::Smelting, ItemStack::new(RAW_IRON, 1), ItemStack::new(COAL, 1));
        f.slots[2] = ItemStack::new(IRON_INGOT, 64);
        f.tick();
        assert!(!f.is_lit());
        assert_eq!(f.slots[1], ItemStack::new(COAL, 1));
        f.slots[2] = ItemStack::new(SAND, 1);
        f.tick();
        assert!(!f.is_lit());
        f.slots[2] = ItemStack::new(IRON_INGOT, 63);
        for _ in 0..200 {
            f.tick();
        }
        assert_eq!(f.slots[2], ItemStack::new(IRON_INGOT, 64));
    }

    #[test]
    fn refuses_to_merge_output_with_different_components() {
        let mut f = furnace(CookKind::Smelting, ItemStack::new(RAW_IRON, 1), ItemStack::new(COAL, 1));
        let mut damaged_ingot = ItemStack::new(IRON_INGOT, 1);
        damaged_ingot.meta.damage = 1;
        f.slots[2] = damaged_ingot;

        f.tick();

        assert!(!f.is_lit());
        assert_eq!(f.slots[1], ItemStack::new(COAL, 1));
        assert_eq!(f.slots[2], damaged_ingot);
    }

    #[test]
    fn lava_bucket_leaves_bucket_and_progress_decays() {
        let mut f = furnace(CookKind::Smelting, ItemStack::new(RAW_IRON, 1), ItemStack::new(LAVA_BUCKET, 1));
        f.tick();
        assert_eq!(f.slots[1], ItemStack::new(BUCKET, 1));
        assert_eq!(f.burn_total, 20000);
        // No fuel and unlit: progress decays by 2 per tick.
        let mut g = furnace(CookKind::Smelting, ItemStack::new(RAW_IRON, 1), ItemStack::EMPTY);
        g.cook = 10;
        g.tick();
        assert_eq!(g.cook, 8);
    }

    #[test]
    fn catch_up_matches_ticking_and_persists() {
        let dir = std::env::temp_dir().join(format!("rustmc-furnace-{}", rand::random::<u64>()));
        fs::create_dir_all(&dir).unwrap();
        let store = FurnaceStore::open(&dir);
        store.edit((1, 2, 3), CookKind::Smelting, |f| {
            f.slots[0] = ItemStack::new(RAW_IRON, 1);
            f.slots[1] = ItemStack::new(COAL, 1);
        });
        std::thread::sleep(Duration::from_millis(120));
        let changes = store.tick_all();
        assert_eq!(changes, vec![LitChange { pos: (1, 2, 3), lit: true }]);
        store.save_if_dirty();
        let reopened = FurnaceStore::open(&dir);
        let snap = reopened.snapshot((1, 2, 3)).unwrap();
        assert_eq!(snap.slots[0], ItemStack::new(RAW_IRON, 1));
        assert!(snap.is_lit());
        assert_eq!(reopened.remove((1, 2, 3)).len(), 1);
        let _ = fs::remove_dir_all(&dir);
    }
}
