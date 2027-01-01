//! Scheduled block-tick engine, vanilla-like fluid flow (water and lava),
//! and gravity-affected blocks (sand, red sand, gravel, concrete powders, anvils).
//!
//! [`BlockTickManager`] attaches a block-change hook to [`World`] so every
//! block modification anywhere in the server (digging, placing, buckets,
//! doors/buttons, furnaces, creeper explosions, falling-block landings, and
//! fluid updates themselves) schedules neighbor checks at 20 TPS.

#![allow(dead_code)]

use std::{
    cmp::Reverse,
    collections::{BinaryHeap, HashSet, VecDeque},
    sync::{Arc, Mutex, Weak},
    time::Duration,
};

use tokio::{sync::watch, task::JoinHandle};

use crate::{
    blocks,
    entities::EntityManager,
    inventory::ItemStack,
    players::PlayerRegistry,
    redstone::RedstoneEngine,
    world::{Dimension, World},
};

pub type BlockPos = (i32, i32, i32);

/// Ticks between water spread/drain steps (vanilla = 5 ticks).
pub const WATER_TICK_DELAY: u64 = 5;
/// Ticks between lava spread/drain steps in the overworld (vanilla = 30 ticks).
pub const LAVA_TICK_DELAY: u64 = 30;
/// Ticks between lava spread/drain steps in the nether (vanilla = 10 ticks).
pub const NETHER_LAVA_TICK_DELAY: u64 = 10;
/// Ticks before an unsupported gravity block turns into a falling entity (vanilla = 2 ticks).
pub const FALLING_BLOCK_DELAY: u64 = 2;
/// Fast reaction delay when lava is directly adjacent to water.
const LAVA_WATER_REACTION_DELAY: u64 = 1;
/// Maximum scheduled block ticks processed in a single 50 ms server tick.
const MAX_TICKS_PER_STEP: usize = 1024;

const HORIZONTAL_DIRS: [(i32, i32, i32); 4] = [(1, 0, 0), (-1, 0, 0), (0, 0, 1), (0, 0, -1)];
const SIX_NEIGHBORS: [(i32, i32, i32); 6] = [
    (0, 1, 0),
    (0, -1, 0),
    (1, 0, 0),
    (-1, 0, 0),
    (0, 0, 1),
    (0, 0, -1),
];
/// Directions checked around a lava block for water contact (UP, N, S, E, W — not DOWN,
/// because lava flowing down onto water produces stone instead).
const LAVA_WATER_CONTACT_DIRS: [(i32, i32, i32); 5] = [
    (0, 1, 0),
    (1, 0, 0),
    (-1, 0, 0),
    (0, 0, 1),
    (0, 0, -1),
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FluidKind {
    Water,
    Lava,
}

impl FluidKind {
    /// Flow amount lost per horizontal step (water = 1 -> 7 blocks, overworld lava = 2 -> 3 blocks, nether lava = 1 -> 7 blocks).
    pub const fn drop_off(self) -> u8 {
        self.drop_off_in(Dimension::Overworld)
    }

    pub const fn drop_off_in(self, dim: Dimension) -> u8 {
        match (self, dim) {
            (FluidKind::Water, _) => 1,
            (FluidKind::Lava, Dimension::Nether) => 1,
            (FluidKind::Lava, Dimension::Overworld | Dimension::End) => 2,
        }
    }

    pub const fn tick_delay(self) -> u64 {
        self.tick_delay_in(Dimension::Overworld)
    }

    pub const fn tick_delay_in(self, dim: Dimension) -> u64 {
        match (self, dim) {
            (FluidKind::Water, _) => WATER_TICK_DELAY,
            (FluidKind::Lava, Dimension::Nether) => NETHER_LAVA_TICK_DELAY,
            (FluidKind::Lava, Dimension::Overworld | Dimension::End) => LAVA_TICK_DELAY,
        }
    }

    /// Distance searched for a nearest drop when spreading horizontally.
    pub const fn slope_find_distance(self) -> usize {
        self.slope_find_distance_in(Dimension::Overworld)
    }

    pub const fn slope_find_distance_in(self, dim: Dimension) -> usize {
        match (self, dim) {
            (FluidKind::Water, _) => 4,
            (FluidKind::Lava, Dimension::Nether) => 4,
            (FluidKind::Lava, Dimension::Overworld | Dimension::End) => 2,
        }
    }

    pub const fn can_convert_to_source(self) -> bool {
        matches!(self, FluidKind::Water)
    }

    pub const fn base_state(self) -> u32 {
        match self {
            FluidKind::Water => blocks::WATER,
            FluidKind::Lava => blocks::LAVA,
        }
    }
}

/// Returns `(fluid_kind, level)` where `level` is `0` (source), `1..=7` (flowing),
/// or `8..=15` (falling).
pub fn fluid_of(state: u32) -> Option<(FluidKind, u8)> {
    if (blocks::WATER..=blocks::WATER + 15).contains(&state) {
        Some((FluidKind::Water, (state - blocks::WATER) as u8))
    } else if (blocks::LAVA..=blocks::LAVA + 15).contains(&state) {
        Some((FluidKind::Lava, (state - blocks::LAVA) as u8))
    } else {
        None
    }
}

/// Encodes `(fluid, level)` into its vanilla block state id.
pub const fn fluid_state(kind: FluidKind, level: u8) -> u32 {
    kind.base_state() + (level & 0x0f) as u32
}

/// Effective fluid amount in `1..=8`: sources (`0`) and falling (`8..=15`) have amount `8`;
/// horizontal flowing `level` (`1..=7`) has amount `8 - level`.
const fn fluid_amount(level: u8) -> u8 {
    if level == 0 || level >= 8 {
        8
    } else {
        8 - level
    }
}

/// Whether `state` is air (`air`, `cave_air`, `void_air`).
pub fn is_air(state: u32) -> bool {
    state == blocks::AIR
        || blocks::by_state(state)
            .is_some_and(|def| matches!(def.name, "air" | "cave_air" | "void_air"))
}

/// Whether a block is a gravity-affected block that falls when unsupported.
pub fn is_gravity_block(state: u32) -> bool {
    let Some(def) = blocks::by_state(state) else {
        return false;
    };
    matches!(
        def.name,
        "sand" | "red_sand" | "gravel" | "anvil" | "chipped_anvil" | "damaged_anvil"
    ) || def.name.ends_with("_concrete_powder")
}

/// Whether a gravity block can fall into `state` (unsupported above it).
pub fn is_free_for_falling(state: u32) -> bool {
    is_air(state)
        || fluid_of(state).is_some()
        || blocks::is_replaceable(state)
        || !blocks::is_solid(state)
}

/// Whether a landed falling block can place itself into the block currently at the landing cell.
pub(crate) fn can_falling_block_land_in(state: u32) -> bool {
    is_air(state) || fluid_of(state).is_some() || blocks::is_replaceable(state)
}

/// Whether `state` is a full solid block capable of supporting a landed falling block
/// without breaking it into an item.
pub(crate) fn is_full_supporting_block(state: u32) -> bool {
    let Some(def) = blocks::by_state(state) else {
        return true;
    };
    if !def.solid {
        return false;
    }
    let name = def.name;
    if name.ends_with("_slab") {
        // Double slabs and top slabs have a full top face; bottom slabs break falling blocks.
        return def.prop_value(state, "type") != Some("bottom");
    }
    if name.ends_with("_stairs") {
        return def.prop_value(state, "half") == Some("top");
    }
    if name.ends_with("_trapdoor") {
        return def.prop_value(state, "open") == Some("false")
            && def.prop_value(state, "half") == Some("top");
    }
    let non_full = name.ends_with("_fence")
        || name.ends_with("_fence_gate")
        || name.ends_with("_wall")
        || name.ends_with("_bed")
        || name.ends_with("_pane")
        || name.ends_with("_door")
        || name.ends_with("_candle")
        || name.ends_with("_skull")
        || name.ends_with("_head")
        || name.ends_with("campfire")
        || matches!(
            name,
            "chest"
                | "trapped_chest"
                | "ender_chest"
                | "enchanting_table"
                | "brewing_stand"
                | "cake"
                | "daylight_detector"
                | "bell"
                | "lantern"
                | "soul_lantern"
                | "chain"
                | "iron_bars"
                | "end_rod"
                | "flower_pot"
                | "lectern"
                | "stonecutter"
                | "grindstone"
                | "hopper"
                | "cauldron"
                | "water_cauldron"
                | "lava_cauldron"
                | "powder_snow_cauldron"
                | "cactus"
                | "bamboo"
                | "ladder"
                | "scaffolding"
                | "lily_pad"
                | "farmland"
                | "dirt_path"
                | "soul_sand"
        );
    !non_full
}

/// Item id to drop when a falling block breaks instead of placing.
pub(crate) fn falling_block_drop_item(state: u32) -> Option<u32> {
    let def = blocks::by_state(state)?;
    let item = if def.item != 0 { def.item } else { def.drop_item };
    (item != 0).then_some(item)
}

/// Whether `state` is a non-solid block that flowing fluids wash away (torches,
/// grass, flowers, saplings, snow, rails, redstone, buttons, levers, etc.).
pub fn is_washable_non_solid(state: u32) -> bool {
    if is_air(state) || fluid_of(state).is_some() {
        return false;
    }
    let Some(def) = blocks::by_state(state) else {
        return false;
    };
    if def.solid || def.hardness < 0.0 {
        return false;
    }
    let name = def.name;
    if name.ends_with("_sign")
        || name.ends_with("_banner")
        || matches!(
            name,
            "structure_void"
                | "sugar_cane"
                | "kelp"
                | "kelp_plant"
                | "seagrass"
                | "tall_seagrass"
                | "bubble_column"
        )
    {
        return false;
    }
    true
}

/// Item stack dropped when a fluid washes away `state`, if any.
fn wash_drop(state: u32) -> Option<ItemStack> {
    let def = blocks::by_state(state)?;
    if def.drop_item != 0 {
        return Some(ItemStack::new(def.drop_item, def.drop_count.max(1)));
    }
    // Wall variants in blocks_gen.rs have drop_item = 0; map back to standing item.
    let standing = match def.name {
        "wall_torch" => Some("torch"),
        "soul_wall_torch" => Some("soul_torch"),
        "redstone_wall_torch" => Some("redstone_torch"),
        "copper_wall_torch" => Some("copper_torch"),
        _ => None,
    }?;
    let item = blocks::by_name(standing)?.item;
    (item != 0).then(|| ItemStack::new(item, 1))
}

#[derive(Default)]
struct QueueState {
    tick: u64,
    next_order: u64,
    heap: BinaryHeap<Reverse<(u64, u64, u8, BlockPos)>>,
    pending: HashSet<(u8, BlockPos, u64)>,
}

pub struct BlockTickManager {
    world: Arc<World>,
    players: Arc<PlayerRegistry>,
    entities: Arc<EntityManager>,
    simulation_distance: u8,
    queue: Mutex<QueueState>,
    redstone: Arc<RedstoneEngine>,
    fire: crate::fire::FireSim,
    game: std::sync::RwLock<Option<Arc<crate::game_state::GameState>>>,
}

impl BlockTickManager {
    /// Creates a new manager and registers its block-change hook on `world`.
    pub fn new(
        world: Arc<World>,
        players: Arc<PlayerRegistry>,
        entities: Arc<EntityManager>,
    ) -> Arc<Self> {
        Self::with_simulation_distance(
            world,
            players,
            entities,
            crate::config::PlayConfig::default().simulation_distance,
        )
    }

    pub fn with_simulation_distance(
        world: Arc<World>,
        players: Arc<PlayerRegistry>,
        entities: Arc<EntityManager>,
        simulation_distance: u8,
    ) -> Arc<Self> {
        let redstone = RedstoneEngine::new(world.clone(), players.clone(), entities.clone());
        let manager = Arc::new(Self {
            world: world.clone(),
            players,
            entities,
            simulation_distance,
            queue: Mutex::new(QueueState::default()),
            redstone,
            fire: crate::fire::FireSim::new(),
            game: std::sync::RwLock::new(None),
        });
        let weak: Weak<Self> = Arc::downgrade(&manager);
        world.set_block_change_hook(Arc::new(move |dim, x, y, z, old_state, new_state| {
            if let Some(mgr) = weak.upgrade() {
                mgr.on_block_change_in(dim, x, y, z, old_state, new_state);
            }
        }));
        manager
    }

    /// Provides game rules (doFireTick), weather and difficulty to fire ticking.
    pub fn set_game(&self, game: Arc<crate::game_state::GameState>) {
        *self.game.write().unwrap_or_else(|e| e.into_inner()) = Some(game);
    }

    fn fire_rules(&self) -> crate::fire::FireRules {
        match self.game.read().unwrap_or_else(|e| e.into_inner()).as_ref() {
            Some(game) => crate::fire::FireRules::from_level(&game.snapshot()),
            None => crate::fire::FireRules::default(),
        }
    }

    /// The redstone engine driven by this manager's tick and block-change hook.
    pub fn redstone(&self) -> &Arc<RedstoneEngine> {
        &self.redstone
    }

    /// Current server tick processed by this manager.
    pub fn current_tick(&self) -> u64 {
        self.queue.lock().unwrap_or_else(|e| e.into_inner()).tick
    }

    /// Number of currently queued ticks.
    pub fn pending_count(&self) -> usize {
        self.queue.lock().unwrap_or_else(|e| e.into_inner()).pending.len()
    }

    /// Schedules a block tick at `(x, y, z)` in the Overworld.
    pub fn schedule(&self, x: i32, y: i32, z: i32, delay_ticks: u64) {
        self.schedule_in(Dimension::Overworld, x, y, z, delay_ticks);
    }

    /// Schedules a block tick at `(x, y, z)` in `dim` to execute after `delay_ticks`.
    pub fn schedule_in(&self, dim: Dimension, x: i32, y: i32, z: i32, delay_ticks: u64) {
        if !(dim.min_y()..dim.max_y()).contains(&y) {
            return;
        }
        let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        let due = q.tick.saturating_add(delay_ticks.max(1));
        let pos = (x, y, z);
        let dim_id = dim.id();
        if q.pending.insert((dim_id, pos, due)) {
            let order = q.next_order;
            q.next_order = q.next_order.wrapping_add(1);
            q.heap.push(Reverse((due, order, dim_id, pos)));
        }
    }

    /// Neighbor-update notification triggered whenever any block changes in the Overworld.
    pub fn on_block_change(&self, x: i32, y: i32, z: i32, old_state: u32, new_state: u32) {
        self.on_block_change_in(Dimension::Overworld, x, y, z, old_state, new_state);
    }

    /// Neighbor-update notification triggered whenever any block changes in `dim`.
    pub fn on_block_change_in(
        &self,
        dim: Dimension,
        x: i32,
        y: i32,
        z: i32,
        old_state: u32,
        new_state: u32,
    ) {
        self.redstone.on_block_change(dim, x, y, z, old_state, new_state);
        self.inspect_and_schedule(dim, x, y, z);
        for (dx, dy, dz) in SIX_NEIGHBORS {
            self.inspect_and_schedule(dim, x + dx, y + dy, z + dz);
        }
    }

    fn inspect_and_schedule(&self, dim: Dimension, x: i32, y: i32, z: i32) {
        if !(dim.min_y()..dim.max_y()).contains(&y) {
            return;
        }
        let Ok(state) = self.world.block_state_sync_in(dim, x, y, z) else {
            return;
        };
        if let Some((kind, _)) = fluid_of(state) {
            if kind == FluidKind::Lava && self.touches_water_for_hardening(dim, x, y, z) {
                self.schedule_in(dim, x, y, z, LAVA_WATER_REACTION_DELAY);
            } else {
                self.schedule_in(dim, x, y, z, kind.tick_delay_in(dim));
            }
        } else if crate::fire::is_any_fire(state) {
            if let Some(delay) = self.fire.register(self.current_tick(), dim, (x, y, z)) {
                self.schedule_in(dim, x, y, z, delay);
            }
            // Neighbor-driven shape update (faces, support) on the next tick.
            self.schedule_in(dim, x, y, z, 1);
        } else if crate::bonemeal::composter_ready(state).is_some() {
            // A full composter (level 7) becomes ready after 20 ticks.
            self.schedule_in(dim, x, y, z, 20);
        } else if is_gravity_block(state) && y > dim.min_y() {
            if let Ok(below) = self.world.block_state_sync_in(dim, x, y - 1, z) {
                if is_free_for_falling(below) {
                    self.schedule_in(dim, x, y, z, FALLING_BLOCK_DELAY);
                }
            }
        }
    }

    /// Advances the block-tick scheduler by one 50 ms tick, processing all due
    /// ticks and broadcasting any resulting block changes (batched per section & dimension).
    pub fn tick(&self) {
        self.redstone.tick();
        self.random_tick_pass();
        let fire_rules = self.fire_rules();
        let now_tick = self.current_tick();
        if now_tick % crate::fire::LAVA_PASS_INTERVAL == 0 {
            for (dim, changes) in
                crate::fire::lava_pass(
                    &self.world,
                    &self.players,
                    &fire_rules,
                    crate::fire::LAVA_PASS_SAMPLES,
                    &mut rand::thread_rng(),
                )
            {
                self.players.broadcast_block_changes_in(dim, &changes, None);
            }
        }
        let mut due_positions = Vec::new();
        {
            let mut q = self.queue.lock().unwrap_or_else(|e| e.into_inner());
            q.tick += 1;
            let now = q.tick;
            while due_positions.len() < MAX_TICKS_PER_STEP {
                let Some(&Reverse((due, _, _, _))) = q.heap.peek() else {
                    break;
                };
                if due > now {
                    break;
                }
                let Reverse((due, _, dim_id, pos)) = q.heap.pop().expect("peeked element");
                q.pending.remove(&(dim_id, pos, due));
                let dim = Dimension::from_id(dim_id).unwrap_or(Dimension::Overworld);
                due_positions.push((dim, pos));
            }
        }

        if due_positions.is_empty() {
            return;
        }

        let mut changed_overworld: Vec<(i32, i32, i32, u32)> = Vec::new();
        let mut changed_nether: Vec<(i32, i32, i32, u32)> = Vec::new();
        let mut changed_end: Vec<(i32, i32, i32, u32)> = Vec::new();
        for (dim, (x, y, z)) in due_positions {
            let buf = match dim {
                Dimension::Overworld => &mut changed_overworld,
                Dimension::Nether => &mut changed_nether,
                Dimension::End => &mut changed_end,
            };
            self.process_position(dim, x, y, z, buf, &fire_rules);
        }
        if !changed_overworld.is_empty() {
            self.players
                .broadcast_block_changes_in(Dimension::Overworld, &changed_overworld, None);
        }
        if !changed_nether.is_empty() {
            self.players
                .broadcast_block_changes_in(Dimension::Nether, &changed_nether, None);
        }
        if !changed_end.is_empty() {
            self.players
                .broadcast_block_changes_in(Dimension::End, &changed_end, None);
        }
    }

    /// Runs [`BlockTickManager::tick`] at 20 TPS on a blocking worker thread.
    pub fn spawn_tick_task_until(self: &Arc<Self>, shutdown: watch::Receiver<bool>) -> JoinHandle<()> {
        let manager = self.clone();
        crate::schedule::periodic(shutdown, Duration::from_millis(50), true, move || {
            let manager = manager.clone();
            async move {
                let start = std::time::Instant::now();
                if let Err(error) = tokio::task::spawn_blocking(move || {
                    manager.tick();
                    if let Some(game) = manager.game.read().unwrap_or_else(|e| e.into_inner()).as_ref() {
                        game.block_stats.record(start);
                    }
                }).await {
                    tracing::error!(%error, "block tick failed");
                }
            }
        })
    }

    fn set_and_record(
        &self,
        dim: Dimension,
        x: i32,
        y: i32,
        z: i32,
        new_state: u32,
        changed: &mut Vec<(i32, i32, i32, u32)>,
    ) {
        if let Ok(prev) = self.world.set_block_sync_in(dim, x, y, z, new_state) {
            if prev != new_state {
                changed.push((x, y, z, new_state));
            }
        }
    }

    /// Vanilla random ticks (crops, spreading, decay, weather) and lightning near players.
    fn random_tick_pass(&self) {
        let Some(game) = self.game.read().unwrap_or_else(|e| e.into_inner()).clone() else {
            return;
        };
        let now = self.current_tick();
        let level = game.snapshot();
        let rules = crate::random_ticks::PassRules::from_level(&level);
        let mut rng = rand::thread_rng();
        let mut overworld_chunks = HashSet::new();
        for dim in [Dimension::Overworld, Dimension::Nether, Dimension::End] {
            let positions = self
                .players
                .list_in(dim)
                .into_iter()
                .filter(|p| p.game_mode != 3)
                .map(|p| (p.chunk_pos(), p.view_distance));
            let mut chunks = crate::random_ticks::tick_chunks(positions, self.simulation_distance);
            if chunks.is_empty() {
                continue;
            }
            let result = crate::random_ticks::run_cached_pass(
                &self.world,
                dim,
                &mut chunks,
                &rules,
                &mut rng,
            );
            if !result.changes.is_empty() {
                self.players.broadcast_block_changes_in(dim, &result.changes, None);
            }
            for ((x, y, z), item, n) in result.drops {
                self.entities.drop_block_item_in(dim, x, y, z, ItemStack::new(item, n));
            }
            if dim == Dimension::Overworld {
                overworld_chunks = chunks;
            }
        }
        crate::lightning::tick(&self.world, &self.players, &self.entities, &game, now, &overworld_chunks, &mut rng);
    }

    fn process_position(
        &self,
        dim: Dimension,
        x: i32,
        y: i32,
        z: i32,
        changed: &mut Vec<(i32, i32, i32, u32)>,
        fire_rules: &crate::fire::FireRules,
    ) {
        let Ok(state) = self.world.block_state_sync_in(dim, x, y, z) else {
            return;
        };
        if crate::fire::is_any_fire(state) {
            let now = self.current_tick();
            if let Some(next) = self.fire.process(
                &self.world,
                dim,
                (x, y, z),
                now,
                fire_rules,
                changed,
                &mut rand::thread_rng(),
            ) {
                self.schedule_in(dim, x, y, z, next);
            }
            return;
        }
        if let Some(ready) = crate::bonemeal::composter_ready(state) {
            self.set_and_record(dim, x, y, z, ready, changed);
            return;
        }
        if let Some((kind, level)) = fluid_of(state) {
            self.tick_fluid(dim, x, y, z, kind, level, changed);
        } else if is_gravity_block(state) {
            self.tick_gravity_block(dim, x, y, z, state, changed);
        }
    }

    // -----------------------------------------------------------------------
    // Gravity blocks
    // -----------------------------------------------------------------------

    fn tick_gravity_block(
        &self,
        dim: Dimension,
        x: i32,
        y: i32,
        z: i32,
        state: u32,
        changed: &mut Vec<(i32, i32, i32, u32)>,
    ) {
        if y <= dim.min_y() {
            return;
        }
        let Ok(below) = self.world.block_state_sync_in(dim, x, y - 1, z) else {
            return;
        };
        if !is_free_for_falling(below) {
            return;
        }
        self.set_and_record(dim, x, y, z, blocks::AIR, changed);
        self.entities.spawn_falling_block_in(dim, x, y, z, state);
    }

    // -----------------------------------------------------------------------
    // Fluid simulation (water & lava)
    // -----------------------------------------------------------------------

    fn touches_water_for_hardening(&self, dim: Dimension, x: i32, y: i32, z: i32) -> bool {
        for (dx, dy, dz) in LAVA_WATER_CONTACT_DIRS {
            if let Ok(neighbor) = self.world.block_state_sync_in(dim, x + dx, y + dy, z + dz) {
                if matches!(fluid_of(neighbor), Some((FluidKind::Water, _))) {
                    return true;
                }
            }
        }
        false
    }

    #[allow(clippy::too_many_arguments)]
    fn tick_fluid(
        &self,
        dim: Dimension,
        x: i32,
        y: i32,
        z: i32,
        kind: FluidKind,
        level: u8,
        changed: &mut Vec<(i32, i32, i32, u32)>,
    ) {
        // 1. Lava touching water on UP/N/S/E/W -> obsidian (source) or cobblestone (flowing).
        if kind == FluidKind::Lava && self.touches_water_for_hardening(dim, x, y, z) {
            let hardened = if level == 0 {
                blocks::OBSIDIAN
            } else {
                blocks::COBBLESTONE
            };
            self.set_and_record(dim, x, y, z, hardened, changed);
            return;
        }

        // 2. Non-source fluid: recalculate level (infinite water source, falling, or drain).
        let current_state = fluid_state(kind, level);
        let mut active_level = level;
        if level != 0 {
            let recomputed = self.recompute_flowing_state(dim, x, y, z, kind);
            if recomputed == blocks::AIR {
                self.set_and_record(dim, x, y, z, blocks::AIR, changed);
                return;
            }
            if recomputed != current_state {
                let new_level = fluid_of(recomputed).map_or(level, |(_, l)| l);
                let draining = fluid_amount(new_level) < fluid_amount(level)
                    || (level >= 8 && new_level < 8 && new_level != 0);
                self.set_and_record(dim, x, y, z, recomputed, changed);
                if draining {
                    // Draining block updated; its neighbors were scheduled by set_block_sync.
                    return;
                }
                active_level = new_level;
            }
        }

        // 3. Spread downward first, then horizontally.
        self.spread_fluid(dim, x, y, z, kind, active_level, changed);
    }

    /// Computes the target block state for a non-source fluid at `(x, y, z)`.
    fn recompute_flowing_state(&self, dim: Dimension, x: i32, y: i32, z: i32, kind: FluidKind) -> u32 {
        let mut max_neighbor_amount: u8 = 0;
        let mut adjacent_sources: u8 = 0;
        for (dx, _, dz) in HORIZONTAL_DIRS {
            if let Ok(ns) = self.world.block_state_sync_in(dim, x + dx, y, z + dz) {
                if let Some((nkind, nlevel)) = fluid_of(ns) {
                    if nkind == kind {
                        if nlevel == 0 {
                            adjacent_sources += 1;
                        }
                        max_neighbor_amount = max_neighbor_amount.max(fluid_amount(nlevel));
                    }
                }
            }
        }

        // Infinite water source: 2+ adjacent water sources with solid or water source below.
        if kind.can_convert_to_source() && adjacent_sources >= 2 {
            let supported = if y > dim.min_y() {
                self.world.block_state_sync_in(dim, x, y - 1, z).is_ok_and(|below| {
                    blocks::is_solid(below) || below == blocks::WATER
                })
            } else {
                true
            };
            if supported {
                return fluid_state(kind, 0);
            }
        }

        // Fed from directly above -> falling fluid (level 8).
        if y + 1 < dim.max_y() {
            if let Ok(above) = self.world.block_state_sync_in(dim, x, y + 1, z) {
                if matches!(fluid_of(above), Some((akind, _)) if akind == kind) {
                    return fluid_state(kind, 8);
                }
            }
        }

        let new_amount = max_neighbor_amount.saturating_sub(kind.drop_off_in(dim));
        if new_amount == 0 {
            blocks::AIR
        } else {
            fluid_state(kind, 8 - new_amount)
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn spread_fluid(
        &self,
        dim: Dimension,
        x: i32,
        y: i32,
        z: i32,
        kind: FluidKind,
        level: u8,
        changed: &mut Vec<(i32, i32, i32, u32)>,
    ) {
        // Downward flow check.
        if y > dim.min_y() {
            if let Ok(below) = self.world.block_state_sync_in(dim, x, y - 1, z) {
                // Lava flowing down onto water -> stone.
                if kind == FluidKind::Lava && matches!(fluid_of(below), Some((FluidKind::Water, _)))
                {
                    self.set_and_record(dim, x, y - 1, z, blocks::STONE, changed);
                    return;
                }
                // Water flowing down onto lava -> obsidian (source) or cobblestone (flowing).
                if kind == FluidKind::Water {
                    if let Some((FluidKind::Lava, lava_lvl)) = fluid_of(below) {
                        let hardened = if lava_lvl == 0 {
                            blocks::OBSIDIAN
                        } else {
                            blocks::COBBLESTONE
                        };
                        self.set_and_record(dim, x, y - 1, z, hardened, changed);
                        return;
                    }
                }
                if self.can_flow_down_into(below, kind) {
                    let already_falling_or_source =
                        matches!(fluid_of(below), Some((k, l)) if k == kind && (l == 0 || l >= 8));
                    if !already_falling_or_source {
                        self.flow_into(dim, x, y - 1, z, below, kind, 8, changed);
                    }
                    // Vanilla: a column falling through air does not spread sideways in midair
                    // unless it is a source surrounded by >= 3 sources (e.g. ocean edge).
                    if level != 0 || self.horizontal_source_count(dim, x, y, z, kind) < 3 {
                        return;
                    }
                } else {
                    // Below is solid or same-fluid source: spread sideways if this is a source
                    // or below is not a water-hole of the same fluid.
                    let below_is_same_fluid =
                        matches!(fluid_of(below), Some((k, _)) if k == kind);
                    if level != 0 && below_is_same_fluid {
                        return;
                    }
                }
            }
        }

        // Horizontal spread.
        let amount = fluid_amount(level);
        let next_amount = amount.saturating_sub(kind.drop_off_in(dim));
        if next_amount == 0 {
            return;
        }
        let next_level = 8 - next_amount;

        // Vanilla nearest-drop search within slope_find_distance (4 for water / nether lava, 2 for overworld lava).
        let max_dist = kind.slope_find_distance_in(dim);
        let mut distances = [usize::MAX; 4];
        let mut min_dist = usize::MAX;
        for (idx, &(dx, _, dz)) in HORIZONTAL_DIRS.iter().enumerate() {
            let (nx, nz) = (x + dx, z + dz);
            let Ok(ns) = self.world.block_state_sync_in(dim, nx, y, nz) else {
                continue;
            };
            if !self.can_pass_horizontally(ns, kind) {
                continue;
            }
            let d = self.distance_to_drop(dim, (nx, y, nz), (x, y, z), kind, max_dist);
            distances[idx] = d;
            min_dist = min_dist.min(d);
        }

        for (idx, &(dx, _, dz)) in HORIZONTAL_DIRS.iter().enumerate() {
            if distances[idx] != min_dist {
                continue;
            }
            let (nx, nz) = (x + dx, z + dz);
            let Ok(ns) = self.world.block_state_sync_in(dim, nx, y, nz) else {
                continue;
            };
            // Water spreading horizontally against lava hardens the lava.
            if kind == FluidKind::Water {
                if let Some((FluidKind::Lava, lava_lvl)) = fluid_of(ns) {
                    let hardened = if lava_lvl == 0 {
                        blocks::OBSIDIAN
                    } else {
                        blocks::COBBLESTONE
                    };
                    self.set_and_record(dim, nx, y, nz, hardened, changed);
                    continue;
                }
            }
            if self.can_spread_horizontally_to(ns, kind, next_level) {
                self.flow_into(dim, nx, y, nz, ns, kind, next_level, changed);
            }
        }
    }

    fn horizontal_source_count(&self, dim: Dimension, x: i32, y: i32, z: i32, kind: FluidKind) -> u8 {
        let mut count = 0;
        for (dx, _, dz) in HORIZONTAL_DIRS {
            if let Ok(ns) = self.world.block_state_sync_in(dim, x + dx, y, z + dz) {
                if matches!(fluid_of(ns), Some((k, 0)) if k == kind) {
                    count += 1;
                }
            }
        }
        count
    }

    fn can_flow_down_into(&self, target: u32, kind: FluidKind) -> bool {
        if is_air(target) || is_washable_non_solid(target) {
            return true;
        }
        matches!(fluid_of(target), Some((k, l)) if k == kind && l != 0)
    }

    fn can_pass_horizontally(&self, target: u32, kind: FluidKind) -> bool {
        if is_air(target) || is_washable_non_solid(target) {
            return true;
        }
        match fluid_of(target) {
            Some((k, _)) if k == kind => true,
            Some((FluidKind::Lava, _)) if kind == FluidKind::Water => true,
            _ => false,
        }
    }

    fn can_spread_horizontally_to(&self, target: u32, kind: FluidKind, next_level: u8) -> bool {
        if is_air(target) || is_washable_non_solid(target) {
            return true;
        }
        match fluid_of(target) {
            Some((k, l)) if k == kind => l != 0 && l < 8 && l > next_level,
            _ => false,
        }
    }

    fn is_drop_hole(&self, dim: Dimension, pos: BlockPos, kind: FluidKind) -> bool {
        if pos.1 <= dim.min_y() {
            return false;
        }
        let Ok(below) = self.world.block_state_sync_in(dim, pos.0, pos.1 - 1, pos.2) else {
            return false;
        };
        is_air(below)
            || is_washable_non_solid(below)
            || matches!(fluid_of(below), Some((k, l)) if k == kind && l != 0)
    }

    /// Breadth-first search from `start` (avoiding `origin`) for the shortest
    /// horizontal distance (`0..=max_dist`) to a cell with a drop below it.
    /// Returns `1000` when no drop exists within `max_dist`.
    fn distance_to_drop(
        &self,
        dim: Dimension,
        start: BlockPos,
        origin: BlockPos,
        kind: FluidKind,
        max_dist: usize,
    ) -> usize {
        if self.is_drop_hole(dim, start, kind) {
            return 0;
        }
        let mut visited: HashSet<BlockPos> = HashSet::new();
        visited.insert(origin);
        visited.insert(start);
        let mut queue: VecDeque<(BlockPos, usize)> = VecDeque::new();
        queue.push_back((start, 0));

        while let Some((pos, dist)) = queue.pop_front() {
            if dist >= max_dist {
                continue;
            }
            let next_dist = dist + 1;
            for (dx, _, dz) in HORIZONTAL_DIRS {
                let next = (pos.0 + dx, pos.1, pos.2 + dz);
                if !visited.insert(next) {
                    continue;
                }
                let Ok(state) = self.world.block_state_sync_in(dim, next.0, next.1, next.2) else {
                    continue;
                };
                if !self.can_pass_horizontally(state, kind) {
                    continue;
                }
                if self.is_drop_hole(dim, next, kind) {
                    return next_dist;
                }
                if next_dist < max_dist {
                    queue.push_back((next, next_dist));
                }
            }
        }
        1000
    }

    /// Replaces `target` at `(x, y, z)` with `fluid_state(kind, level)`, washing
    /// away non-solid blocks and spawning their item drops first.
    #[allow(clippy::too_many_arguments)]
    fn flow_into(
        &self,
        dim: Dimension,
        x: i32,
        y: i32,
        z: i32,
        target: u32,
        kind: FluidKind,
        level: u8,
        changed: &mut Vec<(i32, i32, i32, u32)>,
    ) {
        if is_washable_non_solid(target) {
            if let Some(stack) = wash_drop(target) {
                self.entities.drop_block_item_in(dim, x, y, z, stack);
            }
        }
        self.set_and_record(dim, x, y, z, fluid_state(kind, level), changed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        config::WorldConfig,
        entities::EntityKind,
        interact::{self, BUCKET, WATER_BUCKET},
        players::JoinInfo,
    };
    use mc_protocol::play;
    use uuid::Uuid;

    struct Harness {
        world: Arc<World>,
        players: Arc<PlayerRegistry>,
        entities: Arc<EntityManager>,
        ticks: Arc<BlockTickManager>,
    }

    impl Harness {
        fn new() -> Self {
            let world = Arc::new(
                World::open(WorldConfig {
                    path: std::env::temp_dir()
                        .join(format!("rustmc-blockticks-{}", rand::random::<u64>())),
                    ..WorldConfig::default()
                })
                .unwrap(),
            );
            let players = Arc::new(PlayerRegistry::new());
            let entities = EntityManager::new(players.clone(), world.clone());
            let ticks = BlockTickManager::new(world.clone(), players.clone(), entities.clone());
            Self { world, players, entities, ticks }
        }

        /// Builds a flat stone platform at `y` covering `x0..=x1`, `z0..=z1` with air above.
        fn build_floor(&self, x0: i32, x1: i32, y: i32, z0: i32, z1: i32) {
            for x in x0..=x1 {
                for z in z0..=z1 {
                    self.world.set_block_sync(x, y, z, blocks::STONE).unwrap();
                    self.world.set_block_sync(x, y + 1, z, blocks::AIR).unwrap();
                }
            }
        }

        fn step(&self, n: usize) {
            for _ in 0..n {
                self.ticks.tick();
                self.entities.tick();
            }
        }
    }

    impl Drop for Harness {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(self.world.root());
        }
    }

    #[test]
    fn water_spreads_seven_blocks_every_five_ticks() {
        let h = Harness::new();
        // 1-wide trench along +X at y=100, floor at y=99, walls at z=-1, z=1, x=-1.
        h.build_floor(-1, 10, 99, -1, 1);
        for x in -1..=10 {
            h.world.set_block_sync(x, 100, -1, blocks::STONE).unwrap();
            h.world.set_block_sync(x, 100, 1, blocks::STONE).unwrap();
        }
        h.world.set_block_sync(-1, 100, 0, blocks::STONE).unwrap();

        h.world.set_block_sync(0, 100, 0, blocks::WATER).unwrap();

        // After 4 ticks, water has not spread yet.
        h.step(4);
        assert_eq!(h.world.block_state_sync(1, 100, 0).unwrap(), blocks::AIR);

        // On tick 5, water reaches x=1 with level 1.
        h.step(1);
        assert_eq!(
            h.world.block_state_sync(1, 100, 0).unwrap(),
            fluid_state(FluidKind::Water, 1)
        );
        assert_eq!(h.world.block_state_sync(2, 100, 0).unwrap(), blocks::AIR);

        // Run remaining 35 ticks -> full 7-block spread, stopping before x=8.
        h.step(35);
        for dist in 0..=7_i32 {
            assert_eq!(
                h.world.block_state_sync(dist, 100, 0).unwrap(),
                fluid_state(FluidKind::Water, dist as u8),
                "unexpected water level at x={dist}"
            );
        }
        assert_eq!(h.world.block_state_sync(8, 100, 0).unwrap(), blocks::AIR);
    }

    #[test]
    fn lava_spreads_three_blocks_every_thirty_ticks() {
        let h = Harness::new();
        h.build_floor(-1, 6, 100, -1, 1);
        for x in -1..=6 {
            h.world.set_block_sync(x, 101, -1, blocks::STONE).unwrap();
            h.world.set_block_sync(x, 101, 1, blocks::STONE).unwrap();
        }
        h.world.set_block_sync(-1, 101, 0, blocks::STONE).unwrap();

        h.world.set_block_sync(0, 101, 0, blocks::LAVA).unwrap();

        // After 29 ticks, lava has NOT spread yet.
        h.step(29);
        assert_eq!(h.world.block_state_sync(1, 101, 0).unwrap(), blocks::AIR);

        // Tick 30 -> distance 1 (level 2).
        h.step(1);
        assert_eq!(
            h.world.block_state_sync(1, 101, 0).unwrap(),
            fluid_state(FluidKind::Lava, 2)
        );
        assert_eq!(h.world.block_state_sync(2, 101, 0).unwrap(), blocks::AIR);

        // Tick 60 -> distance 2 (level 4); tick 90 -> distance 3 (level 6); tick 120 -> stops at 3.
        h.step(90);
        assert_eq!(
            h.world.block_state_sync(2, 101, 0).unwrap(),
            fluid_state(FluidKind::Lava, 4)
        );
        assert_eq!(
            h.world.block_state_sync(3, 101, 0).unwrap(),
            fluid_state(FluidKind::Lava, 6)
        );
        assert_eq!(h.world.block_state_sync(4, 101, 0).unwrap(), blocks::AIR);
    }

    #[test]
    fn water_flows_toward_nearest_drop_within_four_blocks() {
        let h = Harness::new();
        h.build_floor(-5, 5, 100, -5, 5);
        // Dig a drop hole 3 blocks east of the source (within 4 blocks).
        h.world.set_block_sync(3, 100, 0, blocks::AIR).unwrap();
        h.world.set_block_sync(3, 99, 0, blocks::AIR).unwrap();

        h.world.set_block_sync(0, 101, 0, blocks::WATER).unwrap();
        h.step(25);

        // Water flowed east toward the hole and fell down into it, NOT west/north/south.
        assert_eq!(
            h.world.block_state_sync(1, 101, 0).unwrap(),
            fluid_state(FluidKind::Water, 1)
        );
        assert_eq!(
            h.world.block_state_sync(3, 100, 0).unwrap(),
            fluid_state(FluidKind::Water, 8)
        );
        assert_eq!(h.world.block_state_sync(-1, 101, 0).unwrap(), blocks::AIR);
        assert_eq!(h.world.block_state_sync(0, 101, 1).unwrap(), blocks::AIR);
        assert_eq!(h.world.block_state_sync(0, 101, -1).unwrap(), blocks::AIR);
    }

    #[test]
    fn infinite_water_source_creates_source_and_lava_does_not() {
        let h = Harness::new();
        h.build_floor(-2, 4, 100, -2, 2);
        // Enclose a 3x1 trough at x=0..=2, z=0, y=101.
        for x in -1..=3 {
            h.world.set_block_sync(x, 101, -1, blocks::STONE).unwrap();
            h.world.set_block_sync(x, 101, 1, blocks::STONE).unwrap();
        }
        h.world.set_block_sync(-1, 101, 0, blocks::STONE).unwrap();
        h.world.set_block_sync(3, 101, 0, blocks::STONE).unwrap();

        h.world.set_block_sync(0, 101, 0, blocks::WATER).unwrap();
        h.world.set_block_sync(2, 101, 0, blocks::WATER).unwrap();
        h.step(15);

        // Center cell becomes a water source (level 0).
        assert_eq!(h.world.block_state_sync(1, 101, 0).unwrap(), blocks::WATER);

        // Removing both original sources leaves the new center source intact.
        h.world.set_block_sync(0, 101, 0, blocks::STONE).unwrap();
        h.world.set_block_sync(2, 101, 0, blocks::STONE).unwrap();
        h.step(15);
        assert_eq!(h.world.block_state_sync(1, 101, 0).unwrap(), blocks::WATER);

        // Same setup with lava must NOT create a lava source.
        h.build_floor(-2, 4, 110, -2, 2);
        for x in -1..=3 {
            h.world.set_block_sync(x, 111, -1, blocks::STONE).unwrap();
            h.world.set_block_sync(x, 111, 1, blocks::STONE).unwrap();
        }
        h.world.set_block_sync(-1, 111, 0, blocks::STONE).unwrap();
        h.world.set_block_sync(3, 111, 0, blocks::STONE).unwrap();

        h.world.set_block_sync(0, 111, 0, blocks::LAVA).unwrap();
        h.world.set_block_sync(2, 111, 0, blocks::LAVA).unwrap();
        h.step(70);
        assert_eq!(
            h.world.block_state_sync(1, 111, 0).unwrap(),
            fluid_state(FluidKind::Lava, 2)
        );
    }

    #[test]
    fn lava_water_reactions_produce_obsidian_cobblestone_and_stone() {
        let h = Harness::new();

        // 1. Lava source touched by water -> obsidian.
        h.build_floor(-1, 3, 100, -1, 1);
        for x in -1..=3 {
            h.world.set_block_sync(x, 101, -1, blocks::STONE).unwrap();
            h.world.set_block_sync(x, 101, 1, blocks::STONE).unwrap();
        }
        h.world.set_block_sync(-1, 101, 0, blocks::STONE).unwrap();
        h.world.set_block_sync(3, 101, 0, blocks::STONE).unwrap();
        h.world.set_block_sync(0, 101, 0, blocks::WATER).unwrap();
        h.world.set_block_sync(1, 101, 0, blocks::LAVA).unwrap();
        h.step(2);
        assert_eq!(h.world.block_state_sync(1, 101, 0).unwrap(), blocks::OBSIDIAN);

        // 2. Flowing lava touched by water -> cobblestone.
        h.build_floor(-1, 5, 110, -1, 1);
        for x in -1..=5 {
            h.world.set_block_sync(x, 111, -1, blocks::STONE).unwrap();
            h.world.set_block_sync(x, 111, 1, blocks::STONE).unwrap();
        }
        h.world.set_block_sync(-1, 111, 0, blocks::STONE).unwrap();
        h.world.set_block_sync(5, 111, 0, blocks::STONE).unwrap();
        h.world.set_block_sync(0, 111, 0, blocks::LAVA).unwrap();
        // Let lava spread to x=1 (flowing level 2), then place water at x=2.
        h.step(30);
        assert_eq!(
            h.world.block_state_sync(1, 111, 0).unwrap(),
            fluid_state(FluidKind::Lava, 2)
        );
        h.world.set_block_sync(2, 111, 0, blocks::WATER).unwrap();
        h.step(2);
        assert_eq!(h.world.block_state_sync(1, 111, 0).unwrap(), blocks::COBBLESTONE);
        assert_eq!(h.world.block_state_sync(0, 111, 0).unwrap(), blocks::LAVA);

        // 3. Lava flowing down onto water -> stone.
        h.build_floor(-1, 1, 120, -1, 1);
        for &(dx, dz) in &[(1, 0), (-1, 0), (0, 1), (0, -1)] {
            h.world.set_block_sync(dx, 121, dz, blocks::STONE).unwrap();
            h.world.set_block_sync(dx, 122, dz, blocks::STONE).unwrap();
        }
        h.world.set_block_sync(0, 121, 0, blocks::WATER).unwrap();
        h.world.set_block_sync(0, 122, 0, blocks::LAVA).unwrap();
        h.step(30);
        assert_eq!(h.world.block_state_sync(0, 121, 0).unwrap(), blocks::STONE);
        assert_eq!(h.world.block_state_sync(0, 122, 0).unwrap(), blocks::LAVA);
    }

    #[test]
    fn flowing_water_drains_completely_after_source_removed() {
        let h = Harness::new();
        h.build_floor(-1, 9, 100, -1, 1);
        for x in -1..=9 {
            h.world.set_block_sync(x, 101, -1, blocks::STONE).unwrap();
            h.world.set_block_sync(x, 101, 1, blocks::STONE).unwrap();
        }
        h.world.set_block_sync(-1, 101, 0, blocks::STONE).unwrap();

        h.world.set_block_sync(0, 101, 0, blocks::WATER).unwrap();
        h.step(40);
        assert_eq!(
            h.world.block_state_sync(7, 101, 0).unwrap(),
            fluid_state(FluidKind::Water, 7)
        );

        // Remove the source and let the entire stream drain.
        h.world.set_block_sync(0, 101, 0, blocks::AIR).unwrap();
        h.step(80);
        for x in 0..=7 {
            assert_eq!(
                h.world.block_state_sync(x, 101, 0).unwrap(),
                blocks::AIR,
                "water should have drained at x={x}"
            );
        }
    }

    #[test]
    fn fluids_wash_away_non_solid_blocks_and_drop_items() {
        let h = Harness::new();
        h.build_floor(-1, 5, 100, -1, 1);
        for x in -1..=5 {
            h.world.set_block_sync(x, 101, -1, blocks::STONE).unwrap();
            h.world.set_block_sync(x, 101, 1, blocks::STONE).unwrap();
        }
        h.world.set_block_sync(-1, 101, 0, blocks::STONE).unwrap();

        h.world.set_block_sync(1, 101, 0, blocks::TORCH).unwrap();
        h.world.set_block_sync(2, 101, 0, blocks::DANDELION).unwrap();
        h.world.set_block_sync(3, 101, 0, blocks::SHORT_GRASS).unwrap();
        h.world.set_block_sync(0, 101, 0, blocks::WATER).unwrap();

        h.step(20);
        assert_eq!(
            h.world.block_state_sync(1, 101, 0).unwrap(),
            fluid_state(FluidKind::Water, 1)
        );
        assert_eq!(
            h.world.block_state_sync(2, 101, 0).unwrap(),
            fluid_state(FluidKind::Water, 2)
        );
        assert_eq!(
            h.world.block_state_sync(3, 101, 0).unwrap(),
            fluid_state(FluidKind::Water, 3)
        );

        let dropped_items: Vec<u32> = h
            .entities
            .nearby([2.0, 101.0, 0.5], 5.0)
            .into_iter()
            .filter_map(|e| match e.kind {
                EntityKind::Item { stack, .. } => Some(stack.item_id),
                _ => None,
            })
            .collect();
        let torch_item = blocks::by_name("torch").unwrap().item;
        let dandelion_item = blocks::by_name("dandelion").unwrap().item;
        assert!(dropped_items.contains(&torch_item), "torch drop missing: {dropped_items:?}");
        assert!(
            dropped_items.contains(&dandelion_item),
            "dandelion drop missing: {dropped_items:?}"
        );
    }

    #[test]
    fn sand_and_other_gravity_blocks_fall_and_land_or_break_on_non_full() {
        let h = Harness::new();
        // Solid stone floor at y=100; air at y=101..=108.
        h.build_floor(-2, 6, 100, -2, 2);
        for x in -2..=6 {
            for y in 101..=108 {
                h.world.set_block_sync(x, y, 0, blocks::AIR).unwrap();
            }
        }

        // 1. Sand falls from y=105 and lands on y=101.
        h.world.set_block_sync(0, 105, 0, blocks::SAND).unwrap();
        h.step(2);
        // After 2 ticks, sand turned into air and spawned a falling_block entity.
        assert_eq!(h.world.block_state_sync(0, 105, 0).unwrap(), blocks::AIR);
        assert!(h
            .entities
            .nearby([0.5, 105.0, 0.5], 2.0)
            .iter()
            .any(|e| matches!(e.kind, EntityKind::FallingBlock { block_state, .. } if block_state == blocks::SAND)));
        h.step(30);
        assert_eq!(h.world.block_state_sync(0, 101, 0).unwrap(), blocks::SAND);

        // 2. Sand falling onto a torch at y=101 breaks into a sand item, leaving the torch.
        h.world.set_block_sync(2, 101, 0, blocks::TORCH).unwrap();
        h.world.set_block_sync(2, 105, 0, blocks::SAND).unwrap();
        h.step(35);
        assert_eq!(h.world.block_state_sync(2, 101, 0).unwrap(), blocks::TORCH);
        assert_eq!(h.world.block_state_sync(2, 102, 0).unwrap(), blocks::AIR);
        let sand_item = blocks::by_name("sand").unwrap().item;
        assert!(
            h.entities.nearby([2.5, 101.5, 0.5], 3.0).iter().any(|e| matches!(
                e.kind,
                EntityKind::Item { stack, .. } if stack.item_id == sand_item
            )),
            "sand should drop as item when landing on a torch"
        );

        // 3. Sand falling onto a bottom oak slab breaks into a sand item.
        let slab = blocks::by_name("oak_slab").unwrap().state_with(&[("type", "bottom")]);
        h.world.set_block_sync(4, 101, 0, slab).unwrap();
        h.world.set_block_sync(4, 105, 0, blocks::SAND).unwrap();
        h.step(35);
        assert_eq!(h.world.block_state_sync(4, 101, 0).unwrap(), slab);
        assert_eq!(h.world.block_state_sync(4, 102, 0).unwrap(), blocks::AIR);
        assert!(
            h.entities.nearby([4.5, 102.0, 0.5], 3.0).iter().any(|e| matches!(
                e.kind,
                EntityKind::Item { stack, .. } if stack.item_id == sand_item
            )),
            "sand should drop as item when landing on a bottom slab"
        );

        // 4. Anvil (preserving facing) and concrete powder fall and land.
        let anvil_east = blocks::by_name("anvil").unwrap().state_with(&[("facing", "east")]);
        let powder = blocks::by_name("red_concrete_powder").unwrap().default_state;
        h.world.set_block_sync(5, 104, 0, anvil_east).unwrap();
        h.world.set_block_sync(6, 104, 0, powder).unwrap();
        h.step(35);
        assert_eq!(h.world.block_state_sync(5, 101, 0).unwrap(), anvil_east);
        assert_eq!(h.world.block_state_sync(6, 101, 0).unwrap(), powder);
    }

    #[tokio::test]
    async fn bucket_placement_schedules_flow_and_pickup_drains() {
        let h = Harness::new();
        h.build_floor(-3, 3, 198, -3, 3);
        let mut player = h.world.spawn_state();
        player.game_mode = 0;
        player.x = 0.5;
        player.y = 200.0;
        player.z = 0.5;
        *player.inventory.selected_slot_mut() = ItemStack::new(WATER_BUCKET, 1);

        let ((x, y, z, state), _) = interact::use_bucket(&h.world, &mut player, 0.0, 90.0)
            .await
            .unwrap()
            .unwrap();
        assert_eq!((x, y, z, state), (0, 199, 0, blocks::WATER));

        // Water spreads in 5 ticks without any manual scheduling.
        h.step(5);
        assert_eq!(
            h.world.block_state_sync(1, 199, 0).unwrap(),
            fluid_state(FluidKind::Water, 1)
        );

        // Pick source back up -> flowing water drains.
        assert_eq!(player.inventory.selected_slot().item_id, BUCKET);
        interact::use_bucket(&h.world, &mut player, 0.0, 90.0)
            .await
            .unwrap()
            .unwrap();
        h.step(20);
        assert_eq!(h.world.block_state_sync(0, 199, 0).unwrap(), blocks::AIR);
        assert_eq!(h.world.block_state_sync(1, 199, 0).unwrap(), blocks::AIR);
    }

    #[test]
    fn multiple_fluid_updates_in_a_tick_batch_into_multi_block_change() {
        let h = Harness::new();
        h.build_floor(-2, 2, 100, -2, 2);
        let pid = h.players.allocate_entity_id();
        let mut rx = h
            .players
            .join(JoinInfo {
                entity_id: pid,
                uuid: Uuid::from_u128(99),
                username: "Watcher".into(),
                properties: Vec::new(),
                game_mode: 0,
                x: 0.5,
                y: 102.0,
                z: 0.5,
                yaw: 0.0,
                pitch: 0.0,
            })
            .unwrap();

        // Placing water at (2, 101, 2) spreads to 4 neighbors within section (0, 6, 0) on tick 5.
        h.world.set_block_sync(2, 101, 2, blocks::WATER).unwrap();
        h.step(5);

        let mut packets = Vec::new();
        while let Ok(p) = rx.try_recv() {
            packets.push(p);
        }
        assert!(
            packets.iter().any(|p| p.id == play::SERVER_MULTI_BLOCK_CHANGE_ID),
            "expected batched multi_block_change packet, got ids: {:?}",
            packets.iter().map(|p| p.id).collect::<Vec<_>>()
        );
    }

    #[test]
    fn nether_lava_flows_faster_and_farther_and_broadcasts_only_to_nether() {
        let h = Harness::new();
        // Flat netherrack floor at y=150 (above nether ceiling air) in Nether.
        for x in -8..=8 {
            for z in -8..=8 {
                h.world
                    .set_block_sync_in(Dimension::Nether, x, 150, z, blocks::NETHERRACK)
                    .unwrap();
                h.world
                    .set_block_sync_in(Dimension::Nether, x, 151, z, blocks::AIR)
                    .unwrap();
            }
        }
        let ow_id = h.players.allocate_entity_id();
        let mut ow_rx = h
            .players
            .join_in(
                JoinInfo {
                    entity_id: ow_id,
                    uuid: Uuid::from_u128(101),
                    username: "Ow".into(),
                    properties: Vec::new(),
                    game_mode: 0,
                    x: 0.5,
                    y: 152.0,
                    z: 0.5,
                    yaw: 0.0,
                    pitch: 0.0,
                },
                Dimension::Overworld,
            )
            .unwrap();
        let n_id = h.players.allocate_entity_id();
        let mut n_rx = h
            .players
            .join_in(
                JoinInfo {
                    entity_id: n_id,
                    uuid: Uuid::from_u128(102),
                    username: "Ne".into(),
                    properties: Vec::new(),
                    game_mode: 0,
                    x: 0.5,
                    y: 152.0,
                    z: 0.5,
                    yaw: 0.0,
                    pitch: 0.0,
                },
                Dimension::Nether,
            )
            .unwrap();
        while ow_rx.try_recv().is_ok() {}
        while n_rx.try_recv().is_ok() {}

        h.world
            .set_block_sync_in(Dimension::Nether, 0, 151, 0, blocks::LAVA)
            .unwrap();
        // After 10 ticks (faster than overworld's 30 ticks), lava has already spread 1 block!
        h.step(NETHER_LAVA_TICK_DELAY as usize);
        assert_eq!(
            h.world.block_state_sync_in(Dimension::Nether, 1, 151, 0).unwrap(),
            fluid_state(FluidKind::Lava, 1)
        );
        assert!(ow_rx.try_recv().is_err(), "overworld player must not receive nether lava updates");
        assert!(n_rx.try_recv().is_ok(), "nether player receives nether lava updates");

        // After 70 more ticks, lava reaches 7 blocks (drop_off = 1 in Nether).
        h.step(70);
        assert_eq!(
            h.world.block_state_sync_in(Dimension::Nether, 7, 151, 0).unwrap(),
            fluid_state(FluidKind::Lava, 7)
        );
        assert_eq!(
            h.world.block_state_sync_in(Dimension::Nether, 8, 151, 0).unwrap(),
            blocks::AIR
        );
    }
}
