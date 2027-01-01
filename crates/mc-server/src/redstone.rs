//! Redstone: power model, wire, torches, repeaters, comparators, lamps, doors,
//! pistons, observers, pressure plates, note blocks and TNT.
//!
//! The engine is owned by [`crate::block_ticks::BlockTickManager`]: the world's
//! block-change hook feeds a neighbor-update queue ([`RedstoneEngine::on_block_change`]),
//! and `BlockTickManager::tick` drives [`RedstoneEngine::tick`] at 20 TPS. Work per tick
//! is bounded ([`MAX_DIRTY_PER_TICK`], [`MAX_EVENTS_PER_TICK`]); leftovers carry over.
//!
//! Power rules follow vanilla (`Level.getSignal` / `getDirectSignal` /
//! `RedStoneWireBlock`): sources report a weak signal and a direct (strong)
//! signal toward a receiver, solid conductor blocks pass strong power on.
//!
//! Simplifications (documented): pistons move blocks instantly (final block
//! states are sent, no Block Action animation, no slime
//! blocks), dispensers/droppers fire from `crate::dispenser`, hoppers tick from
//! `crate::hopper`; daylight detectors/tripwires are not implemented, primed
//! TNT is an engine-managed client entity without physics.

#![allow(dead_code)]

use std::{
    cmp::Reverse,
    collections::{BinaryHeap, HashMap, HashSet, VecDeque},
    sync::{Arc, Mutex, OnceLock, RwLock},
};

use mc_protocol::play;
use uuid::Uuid;

use crate::{
    block_ticks::{fluid_of, is_full_supporting_block},
    blocks::{self, BlockDef},
    combat::DamageSource,
    entities::{self, EntityKind, EntityManager},
    game_state::{Difficulty, GameState},
    inventory::ItemStack,
    mobs,
    players::{Packet, PlayerCommand, PlayerRegistry, piston_displacement},
    sounds::{self, SoundCategory},
    world::{Dimension, World},
};

pub type Pos = (i32, i32, i32);
type Key = (Dimension, Pos);

/// Neighbor updates processed per tick before the rest is deferred to the next tick.
pub const MAX_DIRTY_PER_TICK: usize = 4096;
/// Scheduled component ticks processed per tick.
pub const MAX_EVENTS_PER_TICK: usize = 1024;
/// Hard cap on queued neighbor updates (protects memory against runaway networks).
const MAX_DIRTY_QUEUE: usize = 200_000;
pub const TNT_FUSE_TICKS: u32 = 80;
pub const TNT_EXPLOSION_RADIUS: f32 = 4.0;
/// Entity type id of `minecraft:tnt` (entities.json, 1.21.11).
pub const TNT_ENTITY_TYPE: i32 = 132;
pub const PISTON_PUSH_LIMIT: usize = 12;
const PLATE_RELEASE_TICKS: u64 = 20;
const TORCH_BURNOUT_WINDOW: u64 = 60;
const TORCH_BURNOUT_LIMIT: usize = 8;
const TORCH_BURNOUT_RECOVERY: u64 = 160;
const RESCAN_INTERVAL: u64 = 100;

// ---------------------------------------------------------------------------
// Directions
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Dir {
    Down,
    Up,
    North,
    South,
    West,
    East,
}

impl Dir {
    pub const ALL: [Dir; 6] = [Dir::Down, Dir::Up, Dir::North, Dir::South, Dir::West, Dir::East];
    /// Clockwise order seen from above (north, east, south, west).
    pub const HORIZONTAL: [Dir; 4] = [Dir::North, Dir::East, Dir::South, Dir::West];

    pub const fn off(self) -> Pos {
        match self {
            Dir::Down => (0, -1, 0),
            Dir::Up => (0, 1, 0),
            Dir::North => (0, 0, -1),
            Dir::South => (0, 0, 1),
            Dir::West => (-1, 0, 0),
            Dir::East => (1, 0, 0),
        }
    }

    pub const fn opposite(self) -> Dir {
        match self {
            Dir::Down => Dir::Up,
            Dir::Up => Dir::Down,
            Dir::North => Dir::South,
            Dir::South => Dir::North,
            Dir::West => Dir::East,
            Dir::East => Dir::West,
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Dir::Down => "down",
            Dir::Up => "up",
            Dir::North => "north",
            Dir::South => "south",
            Dir::West => "west",
            Dir::East => "east",
        }
    }

    pub fn parse(name: &str) -> Option<Dir> {
        Some(match name {
            "down" => Dir::Down,
            "up" => Dir::Up,
            "north" => Dir::North,
            "south" => Dir::South,
            "west" => Dir::West,
            "east" => Dir::East,
            _ => return None,
        })
    }

    pub const fn clockwise(self) -> Dir {
        match self {
            Dir::North => Dir::East,
            Dir::East => Dir::South,
            Dir::South => Dir::West,
            Dir::West => Dir::North,
            other => other,
        }
    }

    pub const fn counter_clockwise(self) -> Dir {
        match self {
            Dir::North => Dir::West,
            Dir::West => Dir::South,
            Dir::South => Dir::East,
            Dir::East => Dir::North,
            other => other,
        }
    }

    fn horizontal_index(self) -> usize {
        match self {
            Dir::North => 0,
            Dir::East => 1,
            Dir::South => 2,
            Dir::West => 3,
            _ => 0,
        }
    }
}

pub fn step(p: Pos, d: Dir) -> Pos {
    let o = d.off();
    (p.0 + o.0, p.1 + o.1, p.2 + o.2)
}

// ---------------------------------------------------------------------------
// Block classification
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    None,
    Wire,
    Lever,
    Button,
    Plate,
    WeightedPlate,
    Torch,
    WallTorch,
    RedstoneBlock,
    Repeater,
    Comparator,
    Lamp,
    Door,
    Trapdoor,
    Gate,
    Piston,
    PistonHead,
    Observer,
    Tnt,
    NoteBlock,
    Dispenser,
    Hopper,
    /// Plain rail (only reshapes next to a junction when powered).
    Rail,
    /// Powered and activator rails (power spreads along the track).
    PoweredRail,
    DetectorRail,
}

fn classify(name: &str) -> Kind {
    match name {
        "redstone_wire" => Kind::Wire,
        "lever" => Kind::Lever,
        "redstone_torch" => Kind::Torch,
        "redstone_wall_torch" => Kind::WallTorch,
        "redstone_block" => Kind::RedstoneBlock,
        "repeater" => Kind::Repeater,
        "comparator" => Kind::Comparator,
        "redstone_lamp" => Kind::Lamp,
        "piston" | "sticky_piston" => Kind::Piston,
        "piston_head" => Kind::PistonHead,
        "observer" => Kind::Observer,
        "tnt" => Kind::Tnt,
        "note_block" => Kind::NoteBlock,
        "dispenser" | "dropper" => Kind::Dispenser,
        "hopper" => Kind::Hopper,
        "rail" => Kind::Rail,
        "powered_rail" | "activator_rail" => Kind::PoweredRail,
        "detector_rail" => Kind::DetectorRail,
        "light_weighted_pressure_plate" | "heavy_weighted_pressure_plate" => Kind::WeightedPlate,
        n if n.ends_with("_pressure_plate") => Kind::Plate,
        n if n.ends_with("_button") => Kind::Button,
        n if n.ends_with("_door") => Kind::Door,
        n if n.ends_with("_trapdoor") => Kind::Trapdoor,
        n if n.ends_with("_fence_gate") => Kind::Gate,
        _ => Kind::None,
    }
}

fn kind_table() -> &'static [Kind] {
    static TABLE: OnceLock<Vec<Kind>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let max = blocks::BLOCKS.iter().map(|b| b.max_state).max().unwrap_or(0) as usize;
        let mut table = vec![Kind::None; max + 1];
        for block in blocks::BLOCKS {
            let kind = classify(block.name);
            if kind != Kind::None {
                for state in block.min_state..=block.max_state {
                    table[state as usize] = kind;
                }
            }
        }
        table
    })
}

pub fn kind(state: u32) -> Kind {
    kind_table().get(state as usize).copied().unwrap_or(Kind::None)
}

fn conductor_table() -> &'static [bool] {
    static TABLE: OnceLock<Vec<bool>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let max = blocks::BLOCKS.iter().map(|b| b.max_state).max().unwrap_or(0) as usize;
        let mut table = vec![false; max + 1];
        for block in blocks::BLOCKS {
            if !block.solid || block.transparent {
                continue;
            }
            if matches!(
                block.name,
                "redstone_block"
                    | "observer"
                    | "slime_block"
                    | "honey_block"
                    | "beacon"
                    | "spawner"
                    | "piston_head"
                    | "moving_piston"
                    | "tnt_placeholder"
            ) || block.name.ends_with("_slab") && block.prop_index("type").is_none()
            {
                continue;
            }
            for state in block.min_state..=block.max_state {
                if matches!(block.name, "piston" | "sticky_piston")
                    && block.prop_value(state, "extended") == Some("true")
                {
                    continue;
                }
                if block.name.ends_with("_slab") && block.prop_value(state, "type") != Some("double") {
                    continue;
                }
                table[state as usize] = is_full_supporting_block(state);
            }
        }
        table
    })
}

/// Vanilla `isRedstoneConductor`: opaque full cubes that carry power.
pub fn is_conductor(state: u32) -> bool {
    conductor_table().get(state as usize).copied().unwrap_or(false)
}

fn b(v: bool) -> &'static str {
    if v { "true" } else { "false" }
}

fn prop(state: u32, name: &str) -> Option<&'static str> {
    blocks::by_state(state)?.prop_value(state, name)
}

fn is_true(state: u32, name: &str) -> bool {
    prop(state, name) == Some("true")
}

fn with(state: u32, name: &str, value: &str) -> u32 {
    match blocks::by_state(state) {
        Some(def) => def.with_prop(state, name, value),
        None => state,
    }
}

fn facing(state: u32) -> Option<Dir> {
    prop(state, "facing").and_then(Dir::parse)
}

pub fn wire_power(state: u32) -> u8 {
    if kind(state) != Kind::Wire {
        return 0;
    }
    prop(state, "power").and_then(|v| v.parse().ok()).unwrap_or(0)
}

const POWER_STR: [&str; 16] =
    ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9", "10", "11", "12", "13", "14", "15"];

fn wire_def() -> &'static BlockDef {
    static D: OnceLock<&'static BlockDef> = OnceLock::new();
    D.get_or_init(|| blocks::by_name("redstone_wire").expect("redstone_wire block"))
}

fn piston_head_def() -> &'static BlockDef {
    static D: OnceLock<&'static BlockDef> = OnceLock::new();
    D.get_or_init(|| blocks::by_name("piston_head").expect("piston_head block"))
}

/// Direction from the attached block to a lever/button (vanilla `getConnectedDirection`).
fn connected_dir(state: u32) -> Option<Dir> {
    match prop(state, "face")? {
        "floor" => Some(Dir::Up),
        "ceiling" => Some(Dir::Down),
        _ => facing(state),
    }
}

fn is_sturdy(state: u32) -> bool {
    is_full_supporting_block(state)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Side {
    None,
    Side,
    Up,
}

impl Side {
    fn name(self) -> &'static str {
        match self {
            Side::None => "none",
            Side::Side => "side",
            Side::Up => "up",
        }
    }
}

fn should_connect_to(state: u32, d: Dir) -> bool {
    match kind(state) {
        Kind::Wire
        | Kind::Lever
        | Kind::Button
        | Kind::Plate
        | Kind::WeightedPlate
        | Kind::Torch
        | Kind::WallTorch
        | Kind::RedstoneBlock
        | Kind::Comparator => true,
        Kind::Repeater => facing(state).is_some_and(|f| f == d || f == d.opposite()),
        Kind::Observer => facing(state) == Some(d),
        _ => false,
    }
}

// ---- piston push reactions ----

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Push {
    Air,
    Normal,
    Destroy,
    Block,
}

fn push_reaction(state: u32) -> Push {
    if state == blocks::AIR {
        return Push::Air;
    }
    let Some(def) = blocks::by_state(state) else {
        return Push::Block;
    };
    if matches!(def.name, "air" | "cave_air" | "void_air") {
        return Push::Air;
    }
    if fluid_of(state).is_some() {
        return Push::Destroy;
    }
    if def.hardness < 0.0 {
        return Push::Block;
    }
    let name = def.name;
    if name.ends_with("_door")
        || name.ends_with("_bed")
        || matches!(name, "repeater" | "comparator" | "cactus" | "snow")
    {
        return Push::Destroy;
    }
    match kind(state) {
        Kind::PistonHead => return Push::Block,
        Kind::Piston => {
            return if is_true(state, "extended") { Push::Block } else { Push::Normal };
        }
        Kind::Lever | Kind::Button | Kind::Plate | Kind::WeightedPlate | Kind::Wire
        | Kind::Torch | Kind::WallTorch => return Push::Destroy,
        Kind::Dispenser => return Push::Block,
        _ => {}
    }
    if name.starts_with("moving_piston")
        || name.ends_with("command_block")
        || name.ends_with("_sign")
        || name.ends_with("_banner")
        || name.ends_with("_head")
        || name.ends_with("_skull")
        || name.ends_with("shulker_box")
        || name.ends_with("campfire")
        || matches!(
            name,
            "obsidian"
                | "crying_obsidian"
                | "respawn_anchor"
                | "reinforced_deepslate"
                | "anvil"
                | "chipped_anvil"
                | "damaged_anvil"
                | "grindstone"
                | "lodestone"
                | "chest"
                | "trapped_chest"
                | "ender_chest"
                | "furnace"
                | "blast_furnace"
                | "smoker"
                | "hopper"
                | "brewing_stand"
                | "jukebox"
                | "beacon"
                | "enchanting_table"
                | "lectern"
                | "spawner"
                | "beehive"
                | "bee_nest"
                | "decorated_pot"
                | "end_portal"
                | "end_portal_frame"
                | "end_gateway"
                | "nether_portal"
                | "conduit"
                | "daylight_detector"
                | "bell"
                | "structure_block"
                | "jigsaw"
                | "barrier"
        )
    {
        return Push::Block;
    }
    if !def.solid && !name.ends_with("rail") && !name.ends_with("_carpet") {
        return Push::Destroy;
    }
    Push::Normal
}

/// Item dropped when a piston destroys `state`.
fn destroy_drop(state: u32) -> Option<ItemStack> {
    if fluid_of(state).is_some() {
        return None;
    }
    let def = blocks::by_state(state)?;
    let item = if def.drop_item != 0 {
        def.drop_item
    } else if def.item != 0 {
        def.item
    } else if def.name == "redstone_wall_torch" {
        blocks::by_name("redstone_torch")?.item
    } else {
        0
    };
    (item != 0).then(|| ItemStack::new(item, def.drop_count.max(1)))
}

// ---------------------------------------------------------------------------
// Engine state
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
struct DirtyItem {
    dim: Dimension,
    pos: Pos,
    src: Pos,
    /// 0 = direct neighbor of the changed block, 1 = reached through a conductor.
    hop: u8,
}

#[derive(Default)]
struct Dirty {
    queue: VecDeque<DirtyItem>,
    seen: HashSet<(Key, Pos, u8)>,
}

#[derive(Clone, Debug)]
struct PrimedTnt {
    id: i32,
    dim: Dimension,
    pos: [f64; 3],
    fuse: u32,
}

#[derive(Default)]
struct Inner {
    tick: u64,
    next_order: u64,
    heap: BinaryHeap<Reverse<(u64, u64, u8, i32, i32, i32)>>,
    pending: HashSet<Key>,
    plates: HashSet<Key>,
    plate_last_active: HashMap<Key, u64>,
    torch_history: HashMap<Key, Vec<u64>>,
    comparator_out: HashMap<Key, u8>,
    tnts: Vec<PrimedTnt>,
    scanned: HashSet<(u8, i32, i32)>,
}

pub struct RedstoneEngine {
    world: Arc<World>,
    players: Arc<PlayerRegistry>,
    entities: Arc<EntityManager>,
    game: RwLock<Option<Arc<GameState>>>,
    dirty: Mutex<Dirty>,
    inner: Mutex<Inner>,
}

impl RedstoneEngine {
    pub fn new(
        world: Arc<World>,
        players: Arc<PlayerRegistry>,
        entities: Arc<EntityManager>,
    ) -> Arc<Self> {
        Arc::new(Self {
            world,
            players,
            entities,
            game: RwLock::new(None),
            dirty: Mutex::new(Dirty::default()),
            inner: Mutex::new(Inner::default()),
        })
    }

    /// Provides game rules / difficulty (mobGriefing, explosion damage).
    pub fn set_game(&self, game: Arc<GameState>) {
        *self.game.write().unwrap_or_else(|e| e.into_inner()) = Some(game);
    }

    fn rules(&self) -> (bool, Difficulty) {
        let guard = self.game.read().unwrap_or_else(|e| e.into_inner());
        match guard.as_ref() {
            Some(game) => (game.snapshot().rules.mob_griefing(), game.difficulty()),
            None => (true, Difficulty::Normal),
        }
    }

    fn push_dirty(&self, item: DirtyItem) {
        let mut d = self.dirty.lock().unwrap_or_else(|e| e.into_inner());
        if d.queue.len() >= MAX_DIRTY_QUEUE {
            return;
        }
        if d.seen.insert(((item.dim, item.pos), item.src, item.hop)) {
            d.queue.push_back(item);
        }
    }

    fn pop_dirty(&self) -> Option<DirtyItem> {
        let mut d = self.dirty.lock().unwrap_or_else(|e| e.into_inner());
        let item = d.queue.pop_front()?;
        d.seen.remove(&((item.dim, item.pos), item.src, item.hop));
        Some(item)
    }

    /// Number of queued neighbor updates.
    pub fn dirty_len(&self) -> usize {
        self.dirty.lock().unwrap_or_else(|e| e.into_inner()).queue.len()
    }

    /// Number of scheduled component ticks.
    pub fn pending_events(&self) -> usize {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).pending.len()
    }

    /// Number of primed TNT entities.
    pub fn primed_tnt_count(&self) -> usize {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).tnts.len()
    }

    /// World block-change hook: queues the changed block and its neighbors.
    pub fn on_block_change(&self, dim: Dimension, x: i32, y: i32, z: i32, _old: u32, _new: u32) {
        let src = (x, y, z);
        self.push_dirty(DirtyItem { dim, pos: src, src, hop: 0 });
        for d in Dir::ALL {
            self.push_dirty(DirtyItem { dim, pos: step(src, d), src, hop: 0 });
        }
    }

    fn notify_neighbors(&self, dim: Dimension, pos: Pos) {
        for d in Dir::ALL {
            self.push_dirty(DirtyItem { dim, pos: step(pos, d), src: pos, hop: 0 });
        }
    }

    /// Advances the redstone simulation by one game tick.
    pub fn tick(&self) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.tick += 1;
        let mut sim = Sim { e: self, inner: &mut guard, cache: HashMap::new(), changed: Vec::new() };
        sim.rescan();
        sim.run_scheduled();
        sim.run_plates();
        sim.run_tnt();
        sim.run_dirty();
        let changed = std::mem::take(&mut sim.changed);
        drop(guard);
        let mut by_dim: HashMap<Dimension, Vec<(i32, i32, i32, u32)>> = HashMap::new();
        for (dim, p, state) in changed {
            by_dim.entry(dim).or_default().push((p.0, p.1, p.2, state));
        }
        for (dim, list) in by_dim {
            self.players.broadcast_block_changes_in(dim, &list, None);
        }
        for (dim, pos) in crate::hopper::tick_all(&self.world, &self.entities) {
            self.notify_neighbors(dim, pos);
            if let Ok(s) = self.world.block_state_sync_in(dim, pos.0, pos.1, pos.2) {
                if crate::farming::nm(s) == "composter" {
                    self.players.broadcast_block_changes_in(dim, &[(pos.0, pos.1, pos.2, s)], None);
                }
            }
        }
    }

    /// Primes a TNT block (if `pos` is TNT) with the default fuse. Returns whether it was TNT.
    pub fn prime_tnt(&self, dim: Dimension, pos: Pos) -> bool {
        let Ok(state) = self.world.block_state_sync_in(dim, pos.0, pos.1, pos.2) else {
            return false;
        };
        if kind(state) != Kind::Tnt {
            return false;
        }
        let unstable = blocks::by_state(state).map_or(state, |d| d.with_prop(state, "unstable", "true"));
        let _ = self.world.set_block_sync_in(dim, pos.0, pos.1, pos.2, unstable);
        true
    }
}

/// Lights the TNT block at `pos` (flint and steel): marks it unstable, the engine
/// then replaces it with a primed TNT entity on the next tick. Returns whether `pos` was TNT.
pub fn ignite_tnt(world: &World, dim: Dimension, pos: Pos) -> bool {
    let Ok(state) = world.block_state_sync_in(dim, pos.0, pos.1, pos.2) else {
        return false;
    };
    if kind(state) != Kind::Tnt {
        return false;
    }
    let unstable = blocks::by_state(state).map_or(state, |d| d.with_prop(state, "unstable", "true"));
    world.set_block_sync_in(dim, pos.0, pos.1, pos.2, unstable).is_ok()
}

// ---------------------------------------------------------------------------
// Simulation
// ---------------------------------------------------------------------------

/// Lets the rail power search read the simulation.
struct SimRails<'a, 'b> {
    sim: &'a mut Sim<'b>,
    dim: Dimension,
}

impl crate::rails::RailSignals for SimRails<'_, '_> {
    fn state(&mut self, pos: Pos) -> u32 {
        self.sim.state(self.dim, pos)
    }

    fn has_neighbor_signal(&mut self, pos: Pos) -> bool {
        self.sim.has_neighbor_signal(self.dim, pos)
    }
}

struct Sim<'a> {
    e: &'a RedstoneEngine,
    inner: &'a mut Inner,
    cache: HashMap<Key, u32>,
    changed: Vec<(Dimension, Pos, u32)>,
}

impl Sim<'_> {
    // ---- world access ----

    fn state(&mut self, dim: Dimension, p: Pos) -> u32 {
        if let Some(s) = self.cache.get(&(dim, p)) {
            return *s;
        }
        let s = self.e.world.block_state_sync_in(dim, p.0, p.1, p.2).unwrap_or(blocks::AIR);
        self.cache.insert((dim, p), s);
        s
    }

    fn set(&mut self, dim: Dimension, p: Pos, new: u32) -> bool {
        let old = self.state(dim, p);
        if old == new {
            return false;
        }
        if self.e.world.set_block_sync_in(dim, p.0, p.1, p.2, new).is_err() {
            return false;
        }
        self.cache.insert((dim, p), new);
        self.changed.push((dim, p, new));
        true
    }

    fn schedule(&mut self, dim: Dimension, p: Pos, delay: u64) {
        let key = (dim, p);
        if !self.inner.pending.insert(key) {
            return;
        }
        let due = self.inner.tick + delay.max(1);
        let order = self.inner.next_order;
        self.inner.next_order = order.wrapping_add(1);
        self.inner
            .heap
            .push(Reverse((due, order, dim.id(), p.0, p.1, p.2)));
    }

    fn is_pending(&self, dim: Dimension, p: Pos) -> bool {
        self.inner.pending.contains(&(dim, p))
    }

    fn play(&self, dim: Dimension, sound: &str, p: Pos, volume: f32, pitch: f32) {
        sounds::play_at_in(
            &self.e.players,
            dim,
            sound,
            SoundCategory::Blocks,
            [f64::from(p.0) + 0.5, f64::from(p.1) + 0.5, f64::from(p.2) + 0.5],
            volume,
            pitch,
            None,
        );
    }

    fn drop_item(&self, dim: Dimension, p: Pos, stack: ItemStack) {
        self.e.entities.drop_block_item_in(dim, p.0, p.1, p.2, stack);
    }

    // ---- power model ----

    /// Vanilla `Level.getSignal(src, dir)`: power `src` supplies toward the asker
    /// (`dir` points from the asker to `src`), including strong power passed through conductors.
    fn get_signal(&mut self, dim: Dimension, src: Pos, d: Dir, no_wire: bool) -> u8 {
        let s = self.state(dim, src);
        let own = self.emit(dim, src, s, d, no_wire, false);
        if own >= 15 {
            return own;
        }
        if is_conductor(s) {
            own.max(self.direct_signal_to(dim, src, no_wire))
        } else {
            own
        }
    }

    fn direct_signal_to(&mut self, dim: Dimension, p: Pos, no_wire: bool) -> u8 {
        let mut best = 0;
        for d in Dir::ALL {
            let q = step(p, d);
            let s = self.state(dim, q);
            let v = self.emit(dim, q, s, d, no_wire, true);
            if v > best {
                best = v;
                if best >= 15 {
                    return 15;
                }
            }
        }
        best
    }

    /// Signal block `s` at `q` emits toward a receiver in direction `d` (receiver -> `q`).
    fn emit(&mut self, dim: Dimension, q: Pos, s: u32, d: Dir, no_wire: bool, direct: bool) -> u8 {
        match kind(s) {
            Kind::Lever | Kind::Button => {
                if !is_true(s, "powered") {
                    0
                } else if direct {
                    if connected_dir(s) == Some(d) { 15 } else { 0 }
                } else {
                    15
                }
            }
            Kind::Plate => {
                if is_true(s, "powered") && (!direct || d == Dir::Up) { 15 } else { 0 }
            }
            Kind::DetectorRail => {
                if is_true(s, "powered") && (!direct || d == Dir::Up) { 15 } else { 0 }
            }
            Kind::WeightedPlate => {
                if !direct || d == Dir::Up {
                    prop(s, "power").and_then(|v| v.parse().ok()).unwrap_or(0)
                } else {
                    0
                }
            }
            Kind::Torch => {
                let lit = is_true(s, "lit");
                if direct {
                    if lit && d == Dir::Down { 15 } else { 0 }
                } else if lit && d != Dir::Up {
                    15
                } else {
                    0
                }
            }
            Kind::WallTorch => {
                let lit = is_true(s, "lit");
                let weak = lit && facing(s) != Some(d);
                if direct {
                    if weak && d == Dir::Down { 15 } else { 0 }
                } else if weak {
                    15
                } else {
                    0
                }
            }
            Kind::RedstoneBlock => {
                if direct { 0 } else { 15 }
            }
            Kind::Repeater => {
                if is_true(s, "powered") && facing(s) == Some(d) { 15 } else { 0 }
            }
            Kind::Observer => {
                if is_true(s, "powered") && facing(s) == Some(d) { 15 } else { 0 }
            }
            Kind::Comparator => {
                if facing(s) == Some(d) && is_true(s, "powered") {
                    self.inner.comparator_out.get(&(dim, q)).copied().unwrap_or(15)
                } else {
                    0
                }
            }
            Kind::Wire => {
                if no_wire {
                    return 0;
                }
                let power = wire_power(s);
                if power == 0 || d == Dir::Down {
                    return 0;
                }
                if d == Dir::Up {
                    return power;
                }
                let sides = self.wire_sides(dim, q);
                if sides[d.opposite().horizontal_index()] != Side::None { power } else { 0 }
            }
            _ => 0,
        }
    }

    fn best_neighbor_signal(&mut self, dim: Dimension, p: Pos, no_wire: bool) -> u8 {
        let mut best = 0;
        for d in Dir::ALL {
            let v = self.get_signal(dim, step(p, d), d, no_wire);
            if v >= 15 {
                return 15;
            }
            best = best.max(v);
        }
        best
    }

    fn has_neighbor_signal(&mut self, dim: Dimension, p: Pos) -> bool {
        Dir::ALL.iter().any(|&d| self.get_signal(dim, step(p, d), d, false) > 0)
    }

    // ---- wire ----

    fn connecting_side(&mut self, dim: Dimension, p: Pos, d: Dir, non_cube_above: bool) -> Side {
        let q = step(p, d);
        let sq = self.state(dim, q);
        if non_cube_above {
            let can_stand = is_sturdy(sq) || classify_trapdoor(sq);
            if can_stand && kind(self.state(dim, step(q, Dir::Up))) == Kind::Wire {
                return if is_sturdy(sq) { Side::Up } else { Side::Side };
            }
        }
        if should_connect_to(sq, d)
            || (!is_conductor(sq) && kind(self.state(dim, step(q, Dir::Down))) == Kind::Wire)
        {
            Side::Side
        } else {
            Side::None
        }
    }

    /// Wire connections (N, E, S, W) as vanilla draws them, including the
    /// "single connection extends to a straight line" rule.
    fn wire_sides(&mut self, dim: Dimension, p: Pos) -> [Side; 4] {
        let above_cond = {
            let s = self.state(dim, step(p, Dir::Up));
            is_conductor(s)
        };
        let mut sides = [Side::None; 4];
        for (i, d) in Dir::HORIZONTAL.iter().enumerate() {
            sides[i] = self.connecting_side(dim, p, *d, !above_cond);
        }
        let (n, e, s, w) = (
            sides[0] != Side::None,
            sides[1] != Side::None,
            sides[2] != Side::None,
            sides[3] != Side::None,
        );
        let no_ns = !n && !s;
        let no_ew = !e && !w;
        if !w && no_ns {
            sides[3] = Side::Side;
        }
        if !e && no_ns {
            sides[1] = Side::Side;
        }
        if !n && no_ew {
            sides[0] = Side::Side;
        }
        if !s && no_ew {
            sides[2] = Side::Side;
        }
        sides
    }

    fn wire_state(&mut self, dim: Dimension, p: Pos, power: u8) -> u32 {
        let sides = self.wire_sides(dim, p);
        wire_def().state_with(&[
            ("north", sides[0].name()),
            ("east", sides[1].name()),
            ("south", sides[2].name()),
            ("west", sides[3].name()),
            ("power", POWER_STR[usize::from(power.min(15))]),
        ])
    }

    fn calc_wire_target(&mut self, dim: Dimension, p: Pos) -> u8 {
        let i = self.best_neighbor_signal(dim, p, true);
        if i >= 15 {
            return 15;
        }
        let mut j = 0u8;
        let above = self.state(dim, step(p, Dir::Up));
        let above_cond = is_conductor(above);
        for d in Dir::HORIZONTAL {
            let q = step(p, d);
            let sq = self.state(dim, q);
            j = j.max(wire_power(sq));
            let q_cond = is_conductor(sq);
            if q_cond && !above_cond {
                let up = self.state(dim, step(q, Dir::Up));
                j = j.max(wire_power(up));
            } else if !q_cond {
                let down = self.state(dim, step(q, Dir::Down));
                j = j.max(wire_power(down));
            }
        }
        i.max(j.saturating_sub(1))
    }

    fn update_wire(&mut self, dim: Dimension, p: Pos, st: u32) {
        let target = self.calc_wire_target(dim, p);
        let new_state = self.wire_state(dim, p, target);
        if new_state != st && self.set(dim, p, new_state) {
            // Wires reach diagonally up/down through their horizontal neighbors.
            for d in Dir::HORIZONTAL {
                let q = step(p, d);
                for y in [1, -1] {
                    self.e.push_dirty(DirtyItem { dim, pos: (q.0, q.1 + y, q.2), src: p, hop: 1 });
                }
            }
        }
    }

    // ---- diodes ----

    fn repeater_input(&mut self, dim: Dimension, p: Pos, f: Dir) -> u8 {
        let q = step(p, f);
        let i = self.get_signal(dim, q, f, false);
        if i >= 15 {
            return i;
        }
        let sq = self.state(dim, q);
        i.max(wire_power(sq))
    }

    fn control_input(&mut self, dim: Dimension, q: Pos, d: Dir, diodes_only: bool) -> u8 {
        let s = self.state(dim, q);
        if diodes_only {
            if matches!(kind(s), Kind::Repeater | Kind::Comparator) {
                self.get_signal(dim, q, d, false)
            } else {
                0
            }
        } else if kind(s) == Kind::RedstoneBlock {
            15
        } else if kind(s) == Kind::Wire {
            wire_power(s)
        } else {
            self.get_signal(dim, q, d, false)
        }
    }

    fn alt_signal(&mut self, dim: Dimension, p: Pos, f: Dir, diodes_only: bool) -> u8 {
        let a = f.clockwise();
        let c = f.counter_clockwise();
        let x = self.control_input(dim, step(p, a), a, diodes_only);
        let y = self.control_input(dim, step(p, c), c, diodes_only);
        x.max(y)
    }

    fn handle_repeater(&mut self, dim: Dimension, p: Pos, mut st: u32) {
        let Some(f) = facing(st) else { return };
        let locked = self.alt_signal(dim, p, f, true) > 0;
        if locked != is_true(st, "locked") {
            st = with(st, "locked", b(locked));
            self.set(dim, p, st);
        }
        if locked {
            return;
        }
        let powered = is_true(st, "powered");
        let should = self.repeater_input(dim, p, f) > 0;
        if powered != should && !self.is_pending(dim, p) {
            let delay = prop(st, "delay").and_then(|v| v.parse::<u64>().ok()).unwrap_or(1);
            self.schedule(dim, p, delay * 2);
        }
    }

    fn tick_repeater(&mut self, dim: Dimension, p: Pos, st: u32) {
        let Some(f) = facing(st) else { return };
        if self.alt_signal(dim, p, f, true) > 0 {
            return; // locked
        }
        let powered = is_true(st, "powered");
        let should = self.repeater_input(dim, p, f) > 0;
        if powered && !should {
            self.set(dim, p, with(st, "powered", "false"));
        } else if !powered {
            self.set(dim, p, with(st, "powered", "true"));
            if !should {
                let delay = prop(st, "delay").and_then(|v| v.parse::<u64>().ok()).unwrap_or(1);
                self.schedule(dim, p, delay * 2);
            }
        }
    }

    fn container_signal(&mut self, dim: Dimension, q: Pos, s: u32) -> Option<u8> {
        if blocks::by_state(s).is_some_and(|block| block.name == "composter") {
            return Some(prop(s, "level").and_then(|value| value.parse().ok()).unwrap_or(0));
        }
        let root = self.e.world.dim_root(dim);
        if crate::container::is_chest(s) {
            let store = crate::container::ChestStore::shared(&root);
            let items = store.get(q);
            return Some(analog_signal(items.iter().map(|st| (st.count, st.max())), items.len()));
        }
        if crate::furnace::kind_of_state(s).is_some() {
            let store = crate::furnace::FurnaceStore::shared(&root);
            return Some(match store.snapshot(q) {
                Some(f) => analog_signal(f.slots.iter().map(|st| (st.count, st.max())), f.slots.len()),
                None => 0,
            });
        }
        crate::hopper::comparator_signal(&root, s, q)
    }

    fn comparator_input(&mut self, dim: Dimension, p: Pos, f: Dir) -> u8 {
        let mut i = self.repeater_input(dim, p, f);
        let q = step(p, f);
        let sq = self.state(dim, q);
        if let Some(c) = self.container_signal(dim, q, sq) {
            return c;
        }
        if i < 15 && is_conductor(sq) {
            let q2 = step(q, f);
            let s2 = self.state(dim, q2);
            if let Some(c) = self.container_signal(dim, q2, s2) {
                i = c;
            }
        }
        i
    }

    fn comparator_calc(&mut self, dim: Dimension, p: Pos, st: u32) -> u8 {
        let Some(f) = facing(st) else { return 0 };
        let i = self.comparator_input(dim, p, f);
        if i == 0 {
            return 0;
        }
        let j = self.alt_signal(dim, p, f, false);
        if j > i {
            return 0;
        }
        if prop(st, "mode") == Some("subtract") { i - j } else { i }
    }

    fn comparator_should_turn_on(&mut self, dim: Dimension, p: Pos, st: u32) -> bool {
        let Some(f) = facing(st) else { return false };
        let i = self.comparator_input(dim, p, f);
        if i == 0 {
            return false;
        }
        let j = self.alt_signal(dim, p, f, false);
        i > j || (i == j && prop(st, "mode") == Some("compare"))
    }

    fn handle_comparator(&mut self, dim: Dimension, p: Pos, st: u32) {
        if self.is_pending(dim, p) {
            return;
        }
        let out = self.comparator_calc(dim, p, st);
        let old = self.inner.comparator_out.get(&(dim, p)).copied().unwrap_or(0);
        if out != old || is_true(st, "powered") != self.comparator_should_turn_on(dim, p, st) {
            self.schedule(dim, p, 2);
        }
    }

    fn tick_comparator(&mut self, dim: Dimension, p: Pos, st: u32) {
        let out = self.comparator_calc(dim, p, st);
        let old = self.inner.comparator_out.insert((dim, p), out).unwrap_or(0);
        if old != out || prop(st, "mode") == Some("compare") {
            let should = self.comparator_should_turn_on(dim, p, st);
            let powered = is_true(st, "powered");
            if powered && !should {
                self.set(dim, p, with(st, "powered", "false"));
            } else if !powered && should {
                self.set(dim, p, with(st, "powered", "true"));
            }
        }
        if old != out {
            // Output strength changed without necessarily changing the block state.
            self.e.notify_neighbors(dim, p);
        }
    }

    // ---- torches ----

    fn torch_has_signal(&mut self, dim: Dimension, p: Pos, st: u32) -> bool {
        let dir = match kind(st) {
            Kind::WallTorch => facing(st).map_or(Dir::Down, Dir::opposite),
            _ => Dir::Down,
        };
        self.get_signal(dim, step(p, dir), dir, false) > 0
    }

    fn handle_torch(&mut self, dim: Dimension, p: Pos, st: u32) {
        let lit = is_true(st, "lit");
        if lit == self.torch_has_signal(dim, p, st) && !self.is_pending(dim, p) {
            self.schedule(dim, p, 2);
        }
    }

    fn tick_torch(&mut self, dim: Dimension, p: Pos, st: u32) {
        let now = self.inner.tick;
        let signal = self.torch_has_signal(dim, p, st);
        let lit = is_true(st, "lit");
        let history = self.inner.torch_history.entry((dim, p)).or_default();
        history.retain(|t| now.saturating_sub(*t) <= TORCH_BURNOUT_WINDOW);
        if lit {
            if signal {
                history.push(now);
                let burned = history.len() >= TORCH_BURNOUT_LIMIT;
                self.set(dim, p, with(st, "lit", "false"));
                if burned {
                    self.play(dim, "minecraft:block.fire.extinguish", p, 0.5, 2.6);
                    self.schedule(dim, p, TORCH_BURNOUT_RECOVERY);
                }
            }
        } else if !signal && history.len() < TORCH_BURNOUT_LIMIT {
            self.set(dim, p, with(st, "lit", "true"));
        }
    }

    // ---- lamp / doors / gates / note blocks ----

    fn handle_lamp(&mut self, dim: Dimension, p: Pos, st: u32) {
        let lit = is_true(st, "lit");
        let signal = self.has_neighbor_signal(dim, p);
        if lit && !signal {
            self.schedule(dim, p, 4);
        } else if !lit && signal {
            self.set(dim, p, with(st, "lit", "true"));
        }
    }

    fn tick_lamp(&mut self, dim: Dimension, p: Pos, st: u32) {
        if is_true(st, "lit") && !self.has_neighbor_signal(dim, p) {
            self.set(dim, p, with(st, "lit", "false"));
        }
    }

    fn toggle_sound(name: &str, open: bool) -> &'static str {
        let o = open;
        if name.ends_with("_fence_gate") {
            if o { "minecraft:block.fence_gate.open" } else { "minecraft:block.fence_gate.close" }
        } else if name.ends_with("_trapdoor") {
            if name.starts_with("iron") || name.contains("copper") {
                if o { "minecraft:block.iron_trapdoor.open" } else { "minecraft:block.iron_trapdoor.close" }
            } else if o {
                "minecraft:block.wooden_trapdoor.open"
            } else {
                "minecraft:block.wooden_trapdoor.close"
            }
        } else if name.starts_with("iron") {
            if o { "minecraft:block.iron_door.open" } else { "minecraft:block.iron_door.close" }
        } else if o {
            "minecraft:block.wooden_door.open"
        } else {
            "minecraft:block.wooden_door.close"
        }
    }

    fn handle_door(&mut self, dim: Dimension, p: Pos, st: u32) {
        let lower = prop(st, "half") == Some("lower");
        let other = step(p, if lower { Dir::Up } else { Dir::Down });
        let powered = self.has_neighbor_signal(dim, p) || self.has_neighbor_signal(dim, other);
        if powered == is_true(st, "powered") {
            return;
        }
        let open_changes = powered != is_true(st, "open");
        let name = blocks::by_state(st).map_or("", |d| d.name);
        let new = with(with(st, "powered", b(powered)), "open", b(powered));
        self.set(dim, p, new);
        let os = self.state(dim, other);
        if blocks::by_state(os).is_some_and(|d| d.name == name) {
            self.set(dim, other, with(with(os, "powered", b(powered)), "open", b(powered)));
        }
        if open_changes {
            self.play(dim, Self::toggle_sound(name, powered), p, 1.0, 0.9);
        }
    }

    fn handle_openable(&mut self, dim: Dimension, p: Pos, st: u32) {
        let powered = self.has_neighbor_signal(dim, p);
        if powered == is_true(st, "powered") {
            return;
        }
        let open_changes = powered != is_true(st, "open");
        let name = blocks::by_state(st).map_or("", |d| d.name);
        self.set(dim, p, with(with(st, "powered", b(powered)), "open", b(powered)));
        if open_changes {
            self.play(dim, Self::toggle_sound(name, powered), p, 1.0, 0.9);
        }
    }

    fn handle_note_block(&mut self, dim: Dimension, p: Pos, st: u32) {
        let signal = self.has_neighbor_signal(dim, p);
        if signal == is_true(st, "powered") {
            return;
        }
        self.set(dim, p, with(st, "powered", b(signal)));
        if signal {
            let above = self.state(dim, step(p, Dir::Up));
            if above == blocks::AIR {
                let note: i32 = prop(st, "note").and_then(|v| v.parse().ok()).unwrap_or(0);
                let instrument = prop(st, "instrument").unwrap_or("harp");
                let sound = format!("minecraft:block.note_block.{instrument}");
                let pitch = 2f32.powf((note - 12) as f32 / 12.0);
                self.play(dim, &sound, p, 3.0, pitch);
            }
        }
    }

    fn handle_dispenser(&mut self, dim: Dimension, p: Pos, st: u32) {
        let powered = self.has_neighbor_signal(dim, p) || self.has_neighbor_signal(dim, step(p, Dir::Up));
        let triggered = is_true(st, "triggered");
        if powered && !triggered {
            // Rising edge: fire four ticks later (vanilla).
            self.set(dim, p, with(st, "triggered", "true"));
            self.schedule(dim, p, 4);
        } else if !powered && triggered {
            self.set(dim, p, with(st, "triggered", "false"));
        }
    }

    fn tick_dispenser(&mut self, dim: Dimension, p: Pos, st: u32) {
        let ctx = crate::dispenser::Ctx {
            world: &self.e.world,
            entities: &self.e.entities,
            players: &self.e.players,
        };
        let fired = crate::dispenser::dispense(&ctx, dim, p, st);
        for (q, state) in fired.changes {
            self.cache.insert((dim, q), state);
            self.changed.push((dim, q, state));
        }
        for at in fired.tnt {
            self.spawn_tnt(dim, at, TNT_FUSE_TICKS);
        }
        for q in fired.touched {
            self.e.notify_neighbors(dim, q);
        }
    }

    /// Hoppers are locked while powered; every hopper is registered for ticking.
    fn handle_hopper(&mut self, dim: Dimension, p: Pos, st: u32) {
        let enabled = !self.has_neighbor_signal(dim, p);
        if is_true(st, "enabled") != enabled {
            self.set(dim, p, with(st, "enabled", b(enabled)));
        }
        crate::hopper::register(&self.e.world, dim, p);
    }

    // ---- observers ----

    fn tick_observer(&mut self, dim: Dimension, p: Pos, st: u32) {
        if is_true(st, "powered") {
            self.set(dim, p, with(st, "powered", "false"));
        } else {
            self.set(dim, p, with(st, "powered", "true"));
            self.schedule(dim, p, 2);
        }
    }

    // ---- pistons ----

    fn push_piston_entities(&mut self, dim: Dimension, destinations: &[Pos], f: Dir) {
        let direction = f.off();
        for player in self.e.players.list_in(dim) {
            if player.game_mode == 3 { continue; }
            let pos = [player.x, player.y, player.z];
            let Some(delta) = piston_displacement(pos, 0.3, 1.8, destinations, direction) else { continue };
            let next = [pos[0] + delta[0], pos[1] + delta[1], pos[2] + delta[2]];
            // Do not teleport through a solid wall or outside the dimension.
            let min = [(next[0] - 0.3 + 1e-7).floor() as i32, (next[1] + 1e-7).floor() as i32, (next[2] - 0.3 + 1e-7).floor() as i32];
            let max = [(next[0] + 0.3 - 1e-7).floor() as i32, (next[1] + 1.8 - 1e-7).floor() as i32, (next[2] + 0.3 - 1e-7).floor() as i32];
            if min[1] < dim.min_y() || max[1] >= dim.max_y() { continue; }
            let mut blocked = false;
            for x in min[0]..=max[0] { for y in min[1]..=max[1] { for z in min[2]..=max[2] {
                if blocks::by_state(self.state(dim, (x, y, z))).is_some_and(|b| b.solid) { blocked = true; }
            } } }
            if !blocked {
                self.e.players.send_command(player.entity_id, PlayerCommand::Teleport {
                    x: next[0], y: next[1], z: next[2], yaw: None, pitch: None,
                });
            }
        }
        self.e.entities.push_by_piston(dim, destinations, direction);
    }

    fn piston_has_signal(&mut self, dim: Dimension, p: Pos, f: Dir) -> bool {
        for d in Dir::ALL {
            if d != f && self.get_signal(dim, step(p, d), d, false) > 0 {
                return true;
            }
        }
        if self.get_signal(dim, p, Dir::Down, false) > 0 {
            return true;
        }
        let up = step(p, Dir::Up);
        for d in Dir::ALL {
            if d != Dir::Down && self.get_signal(dim, step(up, d), d, false) > 0 {
                return true;
            }
        }
        false
    }

    fn handle_piston(&mut self, dim: Dimension, p: Pos, st: u32) {
        let Some(f) = facing(st) else { return };
        let should = self.piston_has_signal(dim, p, f);
        if should != is_true(st, "extended") && !self.is_pending(dim, p) {
            self.schedule(dim, p, 1);
        }
    }

    /// Blocks a piston at `p` facing `f` would push (nearest first) and destroy.
    fn resolve_push(&mut self, dim: Dimension, p: Pos, f: Dir) -> Option<(Vec<Pos>, Vec<Pos>)> {
        let mut push = Vec::new();
        let mut destroy = Vec::new();
        let mut cur = step(p, f);
        loop {
            if !(dim.min_y()..dim.max_y()).contains(&cur.1) {
                return None;
            }
            let s = self.state(dim, cur);
            match push_reaction(s) {
                Push::Air => break,
                Push::Destroy => {
                    destroy.push(cur);
                    break;
                }
                Push::Block => return None,
                Push::Normal => {
                    if push.len() >= PISTON_PUSH_LIMIT {
                        return None;
                    }
                    push.push(cur);
                    cur = step(cur, f);
                }
            }
        }
        // The destination of the last pushed block must be inside the world.
        if let Some(&last) = push.last() {
            let to = step(last, f);
            if !(dim.min_y()..dim.max_y()).contains(&to.1) {
                return None;
            }
        }
        Some((push, destroy))
    }

    fn piston_extend(&mut self, dim: Dimension, p: Pos, st: u32, f: Dir) -> bool {
        let Some((push, destroy)) = self.resolve_push(dim, p, f) else {
            return false;
        };
        for q in destroy {
            let s = self.state(dim, q);
            if let Some(stack) = destroy_drop(s) {
                self.drop_item(dim, q, stack);
            }
            self.set(dim, q, blocks::AIR);
        }
        for &q in push.iter().rev() {
            let s = self.state(dim, q);
            self.set(dim, step(q, f), s);
        }
        let sticky = blocks::by_state(st).is_some_and(|d| d.name == "sticky_piston");
        let head = piston_head_def().state_with(&[
            ("facing", f.name()),
            ("type", if sticky { "sticky" } else { "normal" }),
            ("short", "false"),
        ]);
        self.set(dim, step(p, f), head);
        self.set(dim, p, with(st, "extended", "true"));
        let mut destinations: Vec<Pos> = push.iter().map(|&q| step(q, f)).collect();
        destinations.push(step(p, f));
        self.push_piston_entities(dim, &destinations, f);
        self.play(dim, "minecraft:block.piston.extend", p, 0.5, 0.75);
        true
    }

    fn piston_retract(&mut self, dim: Dimension, p: Pos, st: u32, f: Dir) {
        let head_pos = step(p, f);
        let hs = self.state(dim, head_pos);
        if kind(hs) == Kind::PistonHead && facing(hs) == Some(f) {
            self.set(dim, head_pos, blocks::AIR);
        }
        self.set(dim, p, with(st, "extended", "false"));
        let sticky = blocks::by_state(st).is_some_and(|d| d.name == "sticky_piston");
        if sticky && self.state(dim, head_pos) == blocks::AIR {
            let from = step(head_pos, f);
            let s = self.state(dim, from);
            if push_reaction(s) == Push::Normal {
                self.set(dim, head_pos, s);
                self.set(dim, from, blocks::AIR);
                self.push_piston_entities(dim, &[head_pos], f.opposite());
            }
        }
        self.play(dim, "minecraft:block.piston.contract", p, 0.5, 0.65);
    }

    fn tick_piston(&mut self, dim: Dimension, p: Pos, st: u32) {
        let Some(f) = facing(st) else { return };
        let extended = is_true(st, "extended");
        let should = self.piston_has_signal(dim, p, f);
        if should && !extended {
            self.piston_extend(dim, p, st, f);
        } else if !should && extended {
            self.piston_retract(dim, p, st, f);
        }
    }

    fn handle_piston_head(&mut self, dim: Dimension, p: Pos, st: u32) {
        let Some(f) = facing(st) else { return };
        let base = self.state(dim, step(p, f.opposite()));
        let ok = kind(base) == Kind::Piston && is_true(base, "extended") && facing(base) == Some(f);
        if !ok {
            self.set(dim, p, blocks::AIR);
        }
    }

    // ---- TNT ----

    fn spawn_tnt(&mut self, dim: Dimension, pos: [f64; 3], fuse: u32) {
        let id = self.e.players.allocate_entity_id();
        let uuid = Uuid::from_u128(rand::random::<u128>());
        let payload = entities::encode_spawn_entity(id, uuid, TNT_ENTITY_TYPE, pos, [0.0, 0.0, 0.0]);
        self.e.players.broadcast_near(
            dim,
            pos[0],
            pos[2],
            Packet::new(play::SERVER_SPAWN_ENTITY_ID, payload),
            None,
        );
        self.inner.tnts.push(PrimedTnt { id, dim, pos, fuse });
        sounds::play_at_in(
            &self.e.players,
            dim,
            "minecraft:entity.tnt.primed",
            SoundCategory::Blocks,
            pos,
            1.0,
            1.0,
            None,
        );
    }

    fn prime_block(&mut self, dim: Dimension, p: Pos, fuse: u32) {
        self.set(dim, p, blocks::AIR);
        self.spawn_tnt(dim, [f64::from(p.0) + 0.5, f64::from(p.1), f64::from(p.2) + 0.5], fuse);
    }

    fn handle_tnt(&mut self, dim: Dimension, p: Pos, st: u32) {
        if is_true(st, "unstable") || self.has_neighbor_signal(dim, p) {
            self.prime_block(dim, p, TNT_FUSE_TICKS);
        }
    }

    fn run_tnt(&mut self) {
        if self.inner.tnts.is_empty() {
            return;
        }
        let mut due = Vec::new();
        self.inner.tnts.retain_mut(|t| {
            t.fuse = t.fuse.saturating_sub(1);
            if t.fuse == 0 {
                due.push(t.clone());
                false
            } else {
                true
            }
        });
        for t in due {
            self.e.players.broadcast_near(
                t.dim,
                t.pos[0],
                t.pos[2],
                Packet::new(play::SERVER_ENTITY_DESTROY_ID, play::encode_remove_entities(&[t.id])),
                None,
            );
            self.explode_tnt(&t);
        }
    }

    fn explode_tnt(&mut self, t: &PrimedTnt) {
        let (griefing, difficulty) = self.e.rules();
        let center = [t.pos[0], t.pos[1] + 0.0625, t.pos[2]];
        if griefing {
            // Nearby TNT blocks are primed with a short random fuse (chain reaction).
            for (x, y, z) in mobs::explosion_block_positions(center, TNT_EXPLOSION_RADIUS) {
                let s = self.state(t.dim, (x, y, z));
                if kind(s) == Kind::Tnt {
                    let fuse = 10 + rand::random::<u32>() % 20;
                    self.prime_block(t.dim, (x, y, z), fuse);
                }
            }
        }
        mobs::explode_in_dimension(
            t.dim,
            center,
            TNT_EXPLOSION_RADIUS,
            &self.e.world,
            &self.e.players,
            difficulty,
            griefing,
            DamageSource::Explosion,
            None,
        );
        self.cache.clear();
    }

    // ---- pressure plates ----

    fn count_on_plate(&mut self, dim: Dimension, p: Pos, st: u32) -> usize {
        let name = blocks::by_state(st).map_or("", |d| d.name);
        let living_only = kind(st) == Kind::Plate
            && (name.starts_with("stone") || name.starts_with("polished_blackstone"));
        let (x0, x1) = (f64::from(p.0) + 0.0625, f64::from(p.0) + 0.9375);
        let (y0, y1) = (f64::from(p.1), f64::from(p.1) + 0.25);
        let (z0, z1) = (f64::from(p.2) + 0.0625, f64::from(p.2) + 0.9375);
        let overlaps = |pos: [f64; 3], hw: f64, h: f64| {
            pos[0] + hw > x0
                && pos[0] - hw < x1
                && pos[1] + h > y0
                && pos[1] < y1
                && pos[2] + hw > z0
                && pos[2] - hw < z1
        };
        let mut count = 0;
        for pl in self.e.players.list_in(dim) {
            if pl.game_mode == 3 {
                continue;
            }
            if overlaps([pl.x, pl.y, pl.z], 0.3, 1.8) {
                count += 1;
            }
        }
        let center = [f64::from(p.0) + 0.5, f64::from(p.1) + 0.1, f64::from(p.2) + 0.5];
        for ent in self.e.entities.nearby_in(dim, center, 3.0) {
            let is_mob = matches!(ent.kind, EntityKind::Mob(_));
            if living_only && !is_mob {
                continue;
            }
            if ent.health <= 0.0 {
                continue;
            }
            if overlaps(ent.pos, ent.kind.half_width(), ent.kind.height()) {
                count += 1;
            }
        }
        count
    }

    // ---- rails ----

    fn handle_powered_rail(&mut self, dim: Dimension, p: Pos, st: u32) {
        let Some(info) = crate::rails::info(st) else { return };
        let target = {
            let mut sig = SimRails { sim: self, dim };
            crate::rails::should_power(&mut sig, p)
        };
        if target != info.powered {
            self.set(dim, p, crate::rails::with_powered(st, target));
            self.e.notify_neighbors(dim, step(p, Dir::Down));
            if info.shape.is_ascending() {
                self.e.notify_neighbors(dim, step(p, Dir::Up));
            }
        }
    }

    /// Plain rails only re-shape when a power source next to a three-way
    /// junction changes (`RailBlock.updateState`).
    fn handle_plain_rail(&mut self, dim: Dimension, p: Pos, st: u32, it: &DirtyItem) {
        if it.hop != 0 || it.src == p || kind(self.state(dim, it.src)) == Kind::None {
            return;
        }
        let signal = self.has_neighbor_signal(dim, p);
        let changes = {
            let sim = std::cell::RefCell::new(&mut *self);
            let get = |q: Pos| sim.borrow_mut().state(dim, q);
            crate::rails::reshape_for_signal(&get, p, signal)
        };
        let _ = st;
        for (q, state) in changes {
            self.set(dim, q, state);
        }
    }

    fn run_detector_rail(&mut self, key: Key, st: u32) {
        let (dim, p) = key;
        let Some(info) = crate::rails::info(st) else { return };
        let lo = [f64::from(p.0) + 0.2, f64::from(p.1), f64::from(p.2) + 0.2];
        let hi = [f64::from(p.0) + 0.8, f64::from(p.1) + 0.8, f64::from(p.2) + 0.8];
        let now = self.inner.tick;
        let desired = if self.e.entities.cart_overlaps(dim, lo, hi) {
            self.inner.plate_last_active.insert(key, now);
            true
        } else {
            let last = self.inner.plate_last_active.get(&key).copied().unwrap_or(0);
            info.powered && now.saturating_sub(last) < PLATE_RELEASE_TICKS
        };
        if desired != info.powered {
            self.set(dim, p, crate::rails::with_powered(st, desired));
            self.e.notify_neighbors(dim, step(p, Dir::Down));
        }
    }

    fn run_plates(&mut self) {
        if self.inner.tick % 2 != 0 || self.inner.plates.is_empty() {
            return;
        }
        let keys: Vec<Key> = self.inner.plates.iter().copied().collect();
        for key in keys {
            let (dim, p) = key;
            let st = self.state(dim, p);
            let k = kind(st);
            if k == Kind::DetectorRail {
                self.run_detector_rail(key, st);
                continue;
            }
            if !matches!(k, Kind::Plate | Kind::WeightedPlate) {
                self.inner.plates.remove(&key);
                self.inner.plate_last_active.remove(&key);
                continue;
            }
            let count = self.count_on_plate(dim, p, st);
            let now = self.inner.tick;
            let desired: u8 = if count > 0 {
                self.inner.plate_last_active.insert(key, now);
                match k {
                    Kind::Plate => 1,
                    _ => {
                        let name = blocks::by_state(st).map_or("", |d| d.name);
                        if name.starts_with("light") {
                            count.min(15) as u8
                        } else {
                            (count.min(150) as u8).div_ceil(10).max(1)
                        }
                    }
                }
            } else {
                let last = self.inner.plate_last_active.get(&key).copied().unwrap_or(0);
                let current = if k == Kind::Plate {
                    u8::from(is_true(st, "powered"))
                } else {
                    prop(st, "power").and_then(|v| v.parse().ok()).unwrap_or(0)
                };
                if current > 0 && now.saturating_sub(last) < PLATE_RELEASE_TICKS { current } else { 0 }
            };
            let new = if k == Kind::Plate {
                with(st, "powered", b(desired > 0))
            } else {
                with(st, "power", POWER_STR[usize::from(desired.min(15))])
            };
            if self.set(dim, p, new) {
                let was_on = !(if k == Kind::Plate {
                    !is_true(st, "powered")
                } else {
                    prop(st, "power") == Some("0")
                });
                let is_on = desired > 0;
                if was_on != is_on {
                    let name = blocks::by_state(st).map_or("", |d| d.name);
                    let kind_name = if name.contains("weighted") {
                        "metal"
                    } else if name.starts_with("stone") || name.starts_with("polished_blackstone") {
                        "stone"
                    } else {
                        "wooden"
                    };
                    let sound = format!(
                        "minecraft:block.{kind_name}_pressure_plate.click_{}",
                        if is_on { "on" } else { "off" }
                    );
                    self.play(dim, &sound, p, 0.3, if is_on { 0.6 } else { 0.5 });
                }
            }
        }
    }

    // ---- support ----

    fn supported(&mut self, dim: Dimension, p: Pos, st: u32, k: Kind) -> bool {
        match k {
            Kind::Wire | Kind::Repeater | Kind::Comparator | Kind::Plate | Kind::WeightedPlate
            | Kind::Torch => {
                let below = self.state(dim, step(p, Dir::Down));
                is_sturdy(below) || (k == Kind::Wire && below_is_hopper(below))
            }
            Kind::Rail | Kind::PoweredRail | Kind::DetectorRail => {
                let below = self.state(dim, step(p, Dir::Down));
                if !is_sturdy(below) {
                    return false;
                }
                match crate::rails::info(st).map(|i| i.shape) {
                    Some(crate::rails::Shape::AscendingEast) => is_sturdy(self.state(dim, step(p, Dir::East))),
                    Some(crate::rails::Shape::AscendingWest) => is_sturdy(self.state(dim, step(p, Dir::West))),
                    Some(crate::rails::Shape::AscendingNorth) => is_sturdy(self.state(dim, step(p, Dir::North))),
                    Some(crate::rails::Shape::AscendingSouth) => is_sturdy(self.state(dim, step(p, Dir::South))),
                    _ => true,
                }
            }
            Kind::WallTorch => match facing(st) {
                Some(f) => {
                    let s = self.state(dim, step(p, f.opposite()));
                    is_sturdy(s)
                }
                None => true,
            },
            Kind::Lever | Kind::Button => match connected_dir(st) {
                Some(c) => {
                    let s = self.state(dim, step(p, c.opposite()));
                    is_sturdy(s)
                }
                None => true,
            },
            _ => true,
        }
    }

    fn break_unsupported(&mut self, dim: Dimension, p: Pos, st: u32) {
        if let Some(stack) = destroy_drop(st) {
            self.drop_item(dim, p, stack);
        }
        self.set(dim, p, blocks::AIR);
    }

    // ---- dispatch ----

    fn process_dirty(&mut self, it: DirtyItem) {
        let (dim, p) = (it.dim, it.pos);
        let st = self.state(dim, p);
        // Strong power passes through conductors: update their neighbors too.
        if it.hop == 0 && p != it.src && is_conductor(st) {
            for d in Dir::ALL {
                let n = step(p, d);
                if n != it.src {
                    self.e.push_dirty(DirtyItem { dim, pos: n, src: it.src, hop: 1 });
                }
            }
        }
        let k = kind(st);
        if k == Kind::None {
            return;
        }
        if !self.supported(dim, p, st, k) {
            self.break_unsupported(dim, p, st);
            return;
        }
        match k {
            Kind::Wire => self.update_wire(dim, p, st),
            Kind::Repeater => self.handle_repeater(dim, p, st),
            Kind::Comparator => self.handle_comparator(dim, p, st),
            Kind::Torch | Kind::WallTorch => self.handle_torch(dim, p, st),
            Kind::Lamp => self.handle_lamp(dim, p, st),
            Kind::Door => self.handle_door(dim, p, st),
            Kind::Trapdoor | Kind::Gate => self.handle_openable(dim, p, st),
            Kind::Piston => self.handle_piston(dim, p, st),
            Kind::PistonHead => self.handle_piston_head(dim, p, st),
            Kind::Tnt => self.handle_tnt(dim, p, st),
            Kind::NoteBlock => self.handle_note_block(dim, p, st),
            Kind::Dispenser => self.handle_dispenser(dim, p, st),
            Kind::Hopper => self.handle_hopper(dim, p, st),
            Kind::PoweredRail => self.handle_powered_rail(dim, p, st),
            Kind::Rail => self.handle_plain_rail(dim, p, st, &it),
            Kind::DetectorRail => {
                self.inner.plates.insert((dim, p));
            }
            Kind::Plate | Kind::WeightedPlate => {
                self.inner.plates.insert((dim, p));
            }
            Kind::Observer => {
                if it.hop == 0
                    && it.src != p
                    && facing(st).map(|f| step(p, f)) == Some(it.src)
                    && !is_true(st, "powered")
                    && !self.is_pending(dim, p)
                {
                    self.schedule(dim, p, 2);
                }
            }
            Kind::Lever | Kind::Button | Kind::RedstoneBlock | Kind::None => {}
        }
    }

    fn scheduled_tick(&mut self, dim: Dimension, p: Pos) {
        let st = self.state(dim, p);
        match kind(st) {
            Kind::Repeater => self.tick_repeater(dim, p, st),
            Kind::Comparator => self.tick_comparator(dim, p, st),
            Kind::Torch | Kind::WallTorch => self.tick_torch(dim, p, st),
            Kind::Lamp => self.tick_lamp(dim, p, st),
            Kind::Observer => self.tick_observer(dim, p, st),
            Kind::Piston => self.tick_piston(dim, p, st),
            Kind::Dispenser => self.tick_dispenser(dim, p, st),
            _ => {}
        }
    }

    fn run_scheduled(&mut self) {
        let now = self.inner.tick;
        let mut processed = 0;
        while processed < MAX_EVENTS_PER_TICK {
            let Some(&Reverse((due, _, dim_id, x, y, z))) = self.inner.heap.peek() else {
                break;
            };
            if due > now {
                break;
            }
            self.inner.heap.pop();
            let dim = Dimension::from_id(dim_id).unwrap_or(Dimension::Overworld);
            self.inner.pending.remove(&(dim, (x, y, z)));
            self.scheduled_tick(dim, (x, y, z));
            processed += 1;
        }
    }

    fn run_dirty(&mut self) {
        let mut processed = 0;
        while processed < MAX_DIRTY_PER_TICK {
            let Some(item) = self.e.pop_dirty() else { break };
            self.process_dirty(item);
            processed += 1;
        }
    }

    /// Finds placed redstone components in chunks near players that were never
    /// inspected (after a restart) and queues them for a neighbor update.
    fn rescan(&mut self) {
        if self.inner.tick % RESCAN_INTERVAL != 1 {
            return;
        }
        for dim in [Dimension::Overworld, Dimension::Nether, Dimension::End] {
            for pl in self.e.players.list_in(dim) {
                let (pcx, pcz) = pl.chunk_pos();
                for cx in pcx - 3..=pcx + 3 {
                    for cz in pcz - 3..=pcz + 3 {
                        if !self.inner.scanned.insert((dim.id(), cx, cz)) {
                            continue;
                        }
                        let found = self.e.world.find_modified_blocks_in_radius(
                            dim,
                            cx * 16 + 8,
                            cz * 16 + 8,
                            8,
                            |s| kind(s) != Kind::None,
                        );
                        for (x, y, z, _) in found {
                            if x.div_euclid(16) == cx && z.div_euclid(16) == cz {
                                self.e.push_dirty(DirtyItem { dim, pos: (x, y, z), src: (x, y, z), hop: 1 });
                            }
                        }
                    }
                }
            }
        }
    }
}

fn classify_trapdoor(state: u32) -> bool {
    kind(state) == Kind::Trapdoor
}

fn below_is_hopper(state: u32) -> bool {
    blocks::by_state(state).is_some_and(|d| d.name == "hopper")
}

/// Vanilla `AbstractContainerMenu.getRedstoneSignalFromContainer`.
pub fn analog_signal(slots: impl Iterator<Item = (u8, u8)>, size: usize) -> u8 {
    if size == 0 {
        return 0;
    }
    let mut f = 0.0f32;
    for (count, max) in slots {
        if count > 0 && max > 0 {
            f += f32::from(count) / f32::from(max.min(64));
        }
    }
    f /= size as f32;
    ((f * 14.0).floor() as u8) + u8::from(f > 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        block_ticks::BlockTickManager,
        config::WorldConfig,
        game_state::LevelState,
        players::JoinInfo,
    };

    struct H {
        world: Arc<World>,
        players: Arc<PlayerRegistry>,
        entities: Arc<EntityManager>,
        ticks: Arc<BlockTickManager>,
    }

    impl H {
        fn new() -> Self {
            let world = Arc::new(
                World::open(WorldConfig {
                    path: std::env::temp_dir().join(format!("rustmc-redstone-{}", rand::random::<u64>())),
                    ..WorldConfig::default()
                })
                .unwrap(),
            );
            let players = Arc::new(PlayerRegistry::new());
            let entities = EntityManager::new(players.clone(), world.clone());
            let ticks = BlockTickManager::new(world.clone(), players.clone(), entities.clone());
            let h = Self { world, players, entities, ticks };
            // Stone floor y=100 (x -2..=20, z -3..=3), air above up to y=104.
            for x in -2..=20 {
                for z in -3..=3 {
                    h.put(x, 100, z, blocks::STONE);
                    for y in 101..=104 {
                        h.put(x, y, z, blocks::AIR);
                    }
                }
            }
            h
        }

        fn put(&self, x: i32, y: i32, z: i32, s: u32) {
            self.world.set_block_sync(x, y, z, s).unwrap();
        }

        fn at(&self, x: i32, y: i32, z: i32) -> u32 {
            self.world.block_state_sync(x, y, z).unwrap()
        }

        fn step(&self, n: usize) {
            for _ in 0..n {
                self.ticks.tick();
            }
        }

        fn put_named(&self, x: i32, y: i32, z: i32, name: &str, props: &[(&str, &str)]) {
            self.put(x, y, z, blocks::by_name(name).unwrap().state_with(props));
        }

        fn power_at(&self, x: i32, y: i32, z: i32) -> u8 {
            wire_power(self.at(x, y, z))
        }

        fn get(&self, x: i32, y: i32, z: i32, name: &str) -> Option<&'static str> {
            prop(self.at(x, y, z), name)
        }
    }

    impl Drop for H {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(self.world.root());
        }
    }

    const REDSTONE_BLOCK: u32 = 11109;

    #[test]
    fn wire_power_falls_off_by_one_per_block() {
        let h = H::new();
        for x in 1..=17 {
            h.put_named(x, 101, 0, "redstone_wire", &[]);
        }
        h.put(0, 101, 0, REDSTONE_BLOCK);
        h.step(5);
        assert_eq!(h.power_at(1, 101, 0), 15);
        assert_eq!(h.power_at(2, 101, 0), 14);
        assert_eq!(h.power_at(8, 101, 0), 8);
        assert_eq!(h.power_at(15, 101, 0), 1);
        assert_eq!(h.power_at(16, 101, 0), 0);
        assert_eq!(h.power_at(17, 101, 0), 0);
        // Removing the source drains the line.
        h.put(0, 101, 0, blocks::AIR);
        h.step(40);
        for x in 1..=17 {
            assert_eq!(h.power_at(x, 101, 0), 0, "x={x}");
        }
    }

    #[test]
    fn wire_connections_look_right() {
        let h = H::new();
        h.put_named(1, 101, 0, "redstone_wire", &[]);
        h.put_named(2, 101, 0, "redstone_wire", &[]);
        h.put_named(2, 101, 1, "redstone_wire", &[]);
        h.step(3);
        let s = h.at(2, 101, 0);
        assert_eq!(prop(s, "west"), Some("side"));
        assert_eq!(prop(s, "south"), Some("side"));
        assert_eq!(prop(s, "north"), Some("none"));
        assert_eq!(prop(s, "east"), Some("none"));
        // A lone end of a line extends to a straight line.
        let end = h.at(1, 101, 0);
        assert_eq!(prop(end, "east"), Some("side"));
        assert_eq!(prop(end, "west"), Some("side"));
        assert_eq!(prop(end, "north"), Some("none"));
        // Wire climbing a block connects "up".
        h.put(4, 101, 0, blocks::STONE);
        h.put_named(4, 102, 0, "redstone_wire", &[]);
        h.put_named(3, 101, 0, "redstone_wire", &[]);
        h.step(3);
        assert_eq!(prop(h.at(3, 101, 0), "east"), Some("up"));
    }

    #[test]
    fn torch_inverts_a_powered_block() {
        let h = H::new();
        h.put(0, 101, 0, blocks::STONE);
        // Wall torch on the east face of the stone block.
        h.put_named(1, 101, 0, "redstone_wall_torch", &[("facing", "east"), ("lit", "true")]);
        h.step(5);
        assert_eq!(h.get(1, 101, 0, "lit"), Some("true"));
        // Lever on the west face strongly powers the stone block.
        h.put_named(-1, 101, 0, "lever", &[("face", "wall"), ("facing", "west"), ("powered", "true")]);
        h.step(1);
        assert_eq!(h.get(1, 101, 0, "lit"), Some("true"), "torch reacts after 2 ticks");
        h.step(3);
        assert_eq!(h.get(1, 101, 0, "lit"), Some("false"));
        // Turning the lever off relights the torch.
        h.put_named(-1, 101, 0, "lever", &[("face", "wall"), ("facing", "west"), ("powered", "false")]);
        h.step(4);
        assert_eq!(h.get(1, 101, 0, "lit"), Some("true"));
    }

    #[test]
    fn standing_torch_powers_wire_and_block_above() {
        let h = H::new();
        h.put_named(0, 101, 0, "redstone_torch", &[("lit", "true")]);
        h.put_named(1, 101, 0, "redstone_wire", &[]);
        h.put(0, 102, 0, blocks::STONE);
        h.put_named(0, 103, 0, "redstone_lamp", &[("lit", "false")]);
        h.step(5);
        assert_eq!(h.power_at(1, 101, 0), 15);
        // The stone above the torch is strongly powered, so the lamp above lights.
        assert_eq!(h.get(0, 103, 0, "lit"), Some("true"));
    }

    #[test]
    fn repeater_delays_by_two_ticks_per_setting() {
        for delay in 1..=4u64 {
            let h = H::new();
            let d = delay.to_string();
            h.put_named(1, 101, 0, "repeater", &[("facing", "west"), ("delay", &d), ("powered", "false")]);
            h.put_named(2, 101, 0, "redstone_lamp", &[("lit", "false")]);
            h.step(2);
            assert_eq!(h.get(1, 101, 0, "powered"), Some("false"));
            h.put(0, 101, 0, REDSTONE_BLOCK);
            // First tick queues the repeater, then it waits 2 * delay ticks.
            h.step(delay as usize * 2);
            assert_eq!(h.get(1, 101, 0, "powered"), Some("false"), "delay {delay} too early");
            h.step(2);
            assert_eq!(h.get(1, 101, 0, "powered"), Some("true"), "delay {delay} too late");
            h.step(1);
            assert_eq!(h.get(2, 101, 0, "lit"), Some("true"));
            // Direction: nothing is powered behind the repeater.
            h.put(0, 101, 0, blocks::AIR);
            h.step(delay as usize * 2 + 3);
            assert_eq!(h.get(1, 101, 0, "powered"), Some("false"));
            h.step(8);
            assert_eq!(h.get(2, 101, 0, "lit"), Some("false"));
        }
    }

    #[test]
    fn repeater_locks_when_powered_from_the_side() {
        let h = H::new();
        // Main repeater at x=3 facing west (input at x=2, output east).
        h.put_named(3, 101, 0, "repeater", &[("facing", "west"), ("delay", "1"), ("powered", "false")]);
        // Side repeater at z=1 pointing into it (facing north => input from the south, output north).
        h.put_named(3, 101, 1, "repeater", &[("facing", "south"), ("delay", "1"), ("powered", "true")]);
        h.put(3, 101, 2, REDSTONE_BLOCK);
        h.step(3);
        assert_eq!(h.get(3, 101, 0, "locked"), Some("true"));
        h.put(2, 101, 0, REDSTONE_BLOCK);
        h.step(10);
        assert_eq!(h.get(3, 101, 0, "powered"), Some("false"), "locked repeater must not turn on");
    }

    #[test]
    fn lamp_follows_wire_and_lever() {
        let h = H::new();
        h.put_named(0, 101, 0, "lever", &[("face", "floor"), ("facing", "north"), ("powered", "false")]);
        for x in 1..=3 {
            h.put_named(x, 101, 0, "redstone_wire", &[]);
        }
        h.put_named(4, 101, 0, "redstone_lamp", &[("lit", "false")]);
        h.step(4);
        assert_eq!(h.get(4, 101, 0, "lit"), Some("false"));
        h.put_named(0, 101, 0, "lever", &[("face", "floor"), ("facing", "north"), ("powered", "true")]);
        h.step(4);
        assert_eq!(h.power_at(1, 101, 0), 15);
        assert_eq!(h.power_at(3, 101, 0), 13);
        assert_eq!(h.get(4, 101, 0, "lit"), Some("true"));
        h.put_named(0, 101, 0, "lever", &[("face", "floor"), ("facing", "north"), ("powered", "false")]);
        h.step(3);
        assert_eq!(h.get(4, 101, 0, "lit"), Some("true"), "lamp turns off with a 4 tick delay");
        h.step(8);
        assert_eq!(h.get(4, 101, 0, "lit"), Some("false"));
    }

    #[test]
    fn door_opens_when_lever_is_powered() {
        let h = H::new();
        h.put_named(3, 101, 0, "oak_door", &[("half", "lower"), ("facing", "south")]);
        h.put_named(3, 102, 0, "oak_door", &[("half", "upper"), ("facing", "south")]);
        h.put_named(4, 101, 0, "lever", &[("face", "floor"), ("facing", "north"), ("powered", "false")]);
        h.step(3);
        assert_eq!(h.get(3, 101, 0, "open"), Some("false"));
        h.put_named(4, 101, 0, "lever", &[("face", "floor"), ("facing", "north"), ("powered", "true")]);
        h.step(2);
        for y in [101, 102] {
            assert_eq!(h.get(3, y, 0, "open"), Some("true"), "y={y}");
            assert_eq!(h.get(3, y, 0, "powered"), Some("true"));
        }
        h.put_named(4, 101, 0, "lever", &[("face", "floor"), ("facing", "north"), ("powered", "false")]);
        h.step(2);
        assert_eq!(h.get(3, 101, 0, "open"), Some("false"));
        assert_eq!(h.get(3, 102, 0, "open"), Some("false"));
        // Trapdoor and fence gate too.
        h.put_named(8, 101, 0, "oak_trapdoor", &[("facing", "north")]);
        h.put_named(10, 101, 0, "oak_fence_gate", &[("facing", "north")]);
        h.put(9, 101, 0, REDSTONE_BLOCK);
        h.step(2);
        assert_eq!(h.get(8, 101, 0, "open"), Some("true"));
        assert_eq!(h.get(10, 101, 0, "open"), Some("true"));
    }

    #[test]
    fn piston_pushes_up_to_twelve_blocks_and_retracts() {
        let h = H::new();
        h.put_named(0, 101, 0, "piston", &[("facing", "east"), ("extended", "false")]);
        for x in 1..=12 {
            h.put(x, 101, 0, blocks::COBBLESTONE);
        }
        h.put(0, 102, 0, REDSTONE_BLOCK);
        h.step(4);
        assert_eq!(h.get(0, 101, 0, "extended"), Some("true"));
        assert_eq!(kind(h.at(1, 101, 0)), Kind::PistonHead);
        for x in 2..=13 {
            assert_eq!(h.at(x, 101, 0), blocks::COBBLESTONE, "x={x}");
        }
        // Retracting a plain piston leaves the pushed blocks behind.
        h.put(0, 102, 0, blocks::AIR);
        h.step(4);
        assert_eq!(h.get(0, 101, 0, "extended"), Some("false"));
        assert_eq!(h.at(1, 101, 0), blocks::AIR);
        assert_eq!(h.at(2, 101, 0), blocks::COBBLESTONE);

        // 13 blocks cannot be pushed.
        let h = H::new();
        h.put_named(0, 101, 0, "piston", &[("facing", "east"), ("extended", "false")]);
        for x in 1..=13 {
            h.put(x, 101, 0, blocks::COBBLESTONE);
        }
        h.put(0, 102, 0, REDSTONE_BLOCK);
        h.step(6);
        assert_eq!(h.get(0, 101, 0, "extended"), Some("false"));
        assert_eq!(h.at(1, 101, 0), blocks::COBBLESTONE);
        assert_eq!(h.at(14, 101, 0), blocks::AIR);

        // Obsidian is immovable.
        let h = H::new();
        h.put_named(0, 101, 0, "piston", &[("facing", "east"), ("extended", "false")]);
        h.put(1, 101, 0, blocks::OBSIDIAN);
        h.put(0, 102, 0, REDSTONE_BLOCK);
        h.step(6);
        assert_eq!(h.get(0, 101, 0, "extended"), Some("false"));
        assert_eq!(h.at(1, 101, 0), blocks::OBSIDIAN);
    }

    #[test]
    fn sticky_piston_pulls_a_block_back() {
        let h = H::new();
        h.put_named(0, 101, 0, "sticky_piston", &[("facing", "east"), ("extended", "false")]);
        h.put(1, 101, 0, blocks::COBBLESTONE);
        h.put(0, 102, 0, REDSTONE_BLOCK);
        h.step(4);
        assert_eq!(h.at(2, 101, 0), blocks::COBBLESTONE);
        assert_eq!(prop(h.at(1, 101, 0), "type"), Some("sticky"));
        h.put(0, 102, 0, blocks::AIR);
        h.step(4);
        assert_eq!(h.at(1, 101, 0), blocks::COBBLESTONE);
        assert_eq!(h.at(2, 101, 0), blocks::AIR);
        assert_eq!(h.get(0, 101, 0, "extended"), Some("false"));
    }

    #[test]
    fn piston_breaks_destroyable_blocks() {
        let h = H::new();
        h.put_named(0, 101, 0, "piston", &[("facing", "east"), ("extended", "false")]);
        h.put(1, 101, 0, blocks::TORCH);
        h.put(0, 102, 0, REDSTONE_BLOCK);
        h.step(4);
        assert_eq!(h.get(0, 101, 0, "extended"), Some("true"));
        assert_eq!(kind(h.at(1, 101, 0)), Kind::PistonHead);
    }

    #[test]
    fn piston_moves_players_and_respects_solid_walls() {
        for wall in [false, true] {
            let h = H::new();
            let id = h.players.allocate_entity_id();
            let (_packets, mut commands) = h.players.join_with_commands(JoinInfo {
                entity_id: id, uuid: Uuid::from_u128(100), username: "Pushed".into(),
                properties: Vec::new(), game_mode: 0, x: 1.5, y: 101.0, z: 0.5,
                yaw: 0.0, pitch: 0.0,
            }, None).unwrap();
            h.put_named(0, 101, 0, "piston", &[("facing", "east"), ("extended", "false")]);
            if wall { h.put(2, 101, 0, blocks::OBSIDIAN); }
            h.put(0, 102, 0, REDSTONE_BLOCK);
            h.step(4);
            match commands.try_recv() {
                Ok(PlayerCommand::Teleport { x, y, z, .. }) if !wall => {
                    assert!((x - 2.3).abs() < 1e-6);
                    assert_eq!((y, z), (101.0, 0.5));
                }
                Err(_) if wall => {},
                other => panic!("unexpected piston movement: {other:?}"),
            }
        }
    }

    #[test]
    fn blocked_piston_does_not_push_players() {
        let h = H::new();
        let id = h.players.allocate_entity_id();
        let (_packets, mut commands) = h.players.join_with_commands(JoinInfo {
            entity_id: id, uuid: Uuid::from_u128(101), username: "Visitor".into(),
            properties: Vec::new(), game_mode: 0, x: 1.5, y: 101.0, z: 0.5,
            yaw: 0.0, pitch: 0.0,
        }, None).unwrap();
        h.put_named(0, 101, 0, "piston", &[("facing", "east"), ("extended", "false")]);
        h.put(1, 101, 0, blocks::OBSIDIAN);
        h.put(0, 102, 0, REDSTONE_BLOCK);
        h.step(4);
        assert!(commands.try_recv().is_err());
        assert_eq!(h.get(0, 101, 0, "extended"), Some("false"));
    }

    #[test]
    fn tnt_is_primed_by_power_and_explodes_after_eighty_ticks() {
        let h = H::new();
        let pid = h.players.allocate_entity_id();
        let mut rx = h
            .players
            .join(JoinInfo {
                entity_id: pid,
                uuid: Uuid::from_u128(7),
                username: "Watcher".into(),
                properties: Vec::new(),
                game_mode: 1,
                x: 0.5,
                y: 120.0,
                z: 8.5,
                yaw: 0.0,
                pitch: 0.0,
            })
            .unwrap();
        while rx.try_recv().is_ok() {}
        h.put(5, 101, 0, blocks::by_name("tnt").unwrap().default_state);
        h.put(6, 101, 0, blocks::DIRT);
        h.put(5, 102, 0, blocks::DIRT);
        h.put(5, 101, 1, REDSTONE_BLOCK);
        h.step(2);
        assert_eq!(h.at(5, 101, 0), blocks::AIR, "TNT block replaced by primed entity");
        assert_eq!(h.ticks.redstone().primed_tnt_count(), 1);
        let mut saw_spawn = false;
        while let Ok(p) = rx.try_recv() {
            if p.id == play::SERVER_SPAWN_ENTITY_ID {
                saw_spawn = true;
            }
        }
        assert!(saw_spawn, "primed TNT spawn packet sent");
        h.step(77);
        assert_eq!(h.ticks.redstone().primed_tnt_count(), 1, "still fusing");
        assert_eq!(h.at(6, 101, 0), blocks::DIRT);
        h.step(2);
        assert_eq!(h.ticks.redstone().primed_tnt_count(), 0);
        assert_eq!(h.at(6, 101, 0), blocks::AIR, "explosion destroys nearby blocks");
        assert_eq!(h.at(5, 102, 0), blocks::AIR);
        let mut saw_explosion = false;
        let mut saw_destroy = false;
        while let Ok(p) = rx.try_recv() {
            saw_explosion |= p.id == play::SERVER_EXPLOSION_ID;
            saw_destroy |= p.id == play::SERVER_ENTITY_DESTROY_ID;
        }
        assert!(saw_explosion && saw_destroy);
    }

    #[test]
    fn tnt_respects_mob_griefing_and_chains() {
        let h = H::new();
        let mut level = LevelState::default();
        level.rules.set("mobGriefing", "false").unwrap();
        h.ticks.redstone().set_game(GameState::in_memory(level));
        h.put(5, 101, 0, blocks::by_name("tnt").unwrap().default_state);
        h.put(6, 101, 0, blocks::DIRT);
        assert!(ignite_tnt(&h.world, Dimension::Overworld, (5, 101, 0)));
        h.step(85);
        assert_eq!(h.ticks.redstone().primed_tnt_count(), 0);
        assert_eq!(h.at(6, 101, 0), blocks::DIRT, "no block damage with mobGriefing=false");

        // With griefing, neighboring TNT chains.
        let h = H::new();
        let tnt = blocks::by_name("tnt").unwrap().default_state;
        h.put(5, 101, 0, tnt);
        h.put(7, 101, 0, tnt);
        assert!(ignite_tnt(&h.world, Dimension::Overworld, (5, 101, 0)));
        h.step(2);
        assert_eq!(h.ticks.redstone().primed_tnt_count(), 1);
        h.step(80);
        assert_eq!(h.at(7, 101, 0), blocks::AIR);
        assert_eq!(h.ticks.redstone().primed_tnt_count(), 1, "chained TNT is primed with a short fuse");
        h.step(40);
        assert_eq!(h.ticks.redstone().primed_tnt_count(), 0);
    }

    #[test]
    fn torch_clock_is_bounded_and_burns_out() {
        let h = H::new();
        // Classic burnout clock: torch on a block, wire loop feeding the block back.
        h.put(0, 101, 0, blocks::STONE);
        h.put_named(1, 101, 0, "redstone_wall_torch", &[("facing", "east"), ("lit", "true")]);
        // The stone above the torch is strongly powered by it; a wire on top of the first
        // stone block reads it and strongly powers the first block, turning the torch off.
        h.put(1, 102, 0, blocks::STONE);
        h.put_named(0, 102, 0, "redstone_wire", &[]);
        let mut max_dirty = 0;
        let mut toggles = 0;
        let mut last = h.get(1, 101, 0, "lit");
        for _ in 0..400 {
            h.step(1);
            max_dirty = max_dirty.max(h.ticks.redstone().dirty_len());
            let now = h.get(1, 101, 0, "lit");
            if now != last {
                toggles += 1;
                last = now;
            }
        }
        assert!(max_dirty < MAX_DIRTY_PER_TICK, "dirty queue stays bounded: {max_dirty}");
        assert!(toggles >= 2, "clock toggled at least once: {toggles}");
        assert!(h.ticks.redstone().pending_events() <= 2);
    }

    #[test]
    fn plain_torch_inverter_chain_does_not_explode() {
        // A torch powering a block that powers a torch that powers ... bounded per tick.
        let h = H::new();
        for i in 0..6 {
            let x = i * 2;
            h.put(x, 101, 0, blocks::STONE);
            h.put_named(x + 1, 101, 0, "redstone_wall_torch", &[("facing", "east"), ("lit", "true")]);
        }
        h.put_named(-1, 101, 0, "lever", &[("face", "wall"), ("facing", "west"), ("powered", "true")]);
        h.step(40);
        // Torch outputs strongly power the stone *above* them only; the chain is stable and bounded.
        assert!(h.ticks.redstone().dirty_len() < 100);
    }

    #[test]
    fn comparator_reads_chest_and_compares() {
        let h = H::new();
        let chest = blocks::CHEST;
        h.put(0, 101, 0, chest);
        let store = crate::container::ChestStore::shared(&h.world.dim_root(Dimension::Overworld));
        let mut items = [ItemStack::EMPTY; crate::container::CHEST_SIZE];
        // 27 slots each 64 cobblestone => full => 15.
        for it in items.iter_mut() {
            *it = ItemStack::new(14, 64);
        }
        store.set((0, 101, 0), items);
        // Comparator at x=1 facing west (input from the chest), output east into a lamp.
        h.put_named(1, 101, 0, "comparator", &[("facing", "west"), ("mode", "compare"), ("powered", "false")]);
        h.put_named(2, 101, 0, "redstone_lamp", &[("lit", "false")]);
        h.step(6);
        assert_eq!(h.get(1, 101, 0, "powered"), Some("true"));
        assert_eq!(h.get(2, 101, 0, "lit"), Some("true"));
        assert_eq!(h.ticks.redstone().inner.lock().unwrap().comparator_out.get(&(Dimension::Overworld, (1, 101, 0))), Some(&15));
        // Subtract mode with a side signal of 15 cancels the output.
        h.put_named(1, 101, 0, "comparator", &[("facing", "west"), ("mode", "subtract"), ("powered", "true")]);
        h.put(1, 101, 1, REDSTONE_BLOCK);
        h.step(12);
        assert_eq!(h.get(1, 101, 0, "powered"), Some("false"));
        assert_eq!(h.get(2, 101, 0, "lit"), Some("false"));
        assert_eq!(analog_signal([(64u8, 64u8)].into_iter(), 1), 15);
        assert_eq!(analog_signal([(1u8, 64u8)].into_iter(), 27), 1);
        assert_eq!(analog_signal(std::iter::empty(), 27), 0);
    }

    #[test]
    fn comparator_tracks_composter_fill_level() {
        let h = H::new();
        h.put_named(0, 101, 0, "composter", &[("level", "0")]);
        h.put_named(1, 101, 0, "comparator", &[("facing", "west"), ("mode", "compare"), ("powered", "false")]);
        h.step(6);
        assert_eq!(h.get(1, 101, 0, "powered"), Some("false"));
        for (level, expected) in [("3", 3), ("8", 8), ("0", 0)] {
            h.put_named(0, 101, 0, "composter", &[("level", level)]);
            h.step(6);
            let signal = h.ticks.redstone().inner.lock().unwrap().comparator_out
                .get(&(Dimension::Overworld, (1, 101, 0))).copied().unwrap_or(0);
            assert_eq!(signal, expected);
            assert_eq!(h.get(1, 101, 0, "powered"), Some(if expected == 0 { "false" } else { "true" }));
        }
    }

    #[test]
    fn observer_pulses_when_front_block_changes() {
        let h = H::new();
        // Observer at x=1 watching west (x=0); output east into a lamp at x=2.
        h.put_named(1, 101, 0, "observer", &[("facing", "west"), ("powered", "false")]);
        h.put_named(2, 101, 0, "redstone_lamp", &[("lit", "false")]);
        h.step(3);
        assert_eq!(h.get(2, 101, 0, "lit"), Some("false"));
        h.put(0, 101, 0, blocks::STONE);
        h.step(3);
        assert_eq!(h.get(1, 101, 0, "powered"), Some("true"));
        assert_eq!(h.get(2, 101, 0, "lit"), Some("true"));
        h.step(10);
        assert_eq!(h.get(1, 101, 0, "powered"), Some("false"));
        assert_eq!(h.get(2, 101, 0, "lit"), Some("false"));
    }

    #[test]
    fn wooden_pressure_plate_is_pressed_by_items_and_releases() {
        let h = H::new();
        h.put_named(3, 101, 0, "oak_pressure_plate", &[("powered", "false")]);
        h.put_named(4, 101, 0, "redstone_lamp", &[("lit", "false")]);
        h.step(2);
        let item = h
            .entities
            .spawn_item_in(Dimension::Overworld, ItemStack::new(14, 1), [3.5, 101.05, 0.5], [0.0; 3], 0)
            .unwrap();
        h.step(4);
        assert_eq!(h.get(3, 101, 0, "powered"), Some("true"));
        assert_eq!(h.get(4, 101, 0, "lit"), Some("true"));
        h.entities.remove(item);
        h.step(30);
        assert_eq!(h.get(3, 101, 0, "powered"), Some("false"));
        // Stone plates ignore items.
        h.put_named(8, 101, 0, "stone_pressure_plate", &[("powered", "false")]);
        h.entities
            .spawn_item_in(Dimension::Overworld, ItemStack::new(14, 1), [8.5, 101.05, 0.5], [0.0; 3], 0)
            .unwrap();
        h.step(6);
        assert_eq!(h.get(8, 101, 0, "powered"), Some("false"));
    }

    #[test]
    fn powered_rails_spread_power_nine_rails_from_a_source() {
        let h = H::new();
        for x in 1..=12 {
            h.put_named(x, 101, 0, "powered_rail", &[("shape", "east_west")]);
        }
        h.put(0, 101, 0, REDSTONE_BLOCK);
        h.step(6);
        for x in 1..=9 {
            assert_eq!(h.get(x, 101, 0, "powered"), Some("true"), "rail {x}");
        }
        assert_eq!(h.get(10, 101, 0, "powered"), Some("false"), "out of range");
        h.put(0, 101, 0, blocks::AIR);
        h.step(6);
        for x in 1..=12 {
            assert_eq!(h.get(x, 101, 0, "powered"), Some("false"), "rail {x} unpowers again");
        }
    }

    #[test]
    fn activator_rails_take_power_from_levers_beside_them() {
        let h = H::new();
        h.put_named(3, 101, 0, "activator_rail", &[("shape", "east_west")]);
        h.put_named(3, 101, 1, "lever", &[("face", "floor"), ("facing", "north"), ("powered", "true")]);
        h.step(3);
        assert_eq!(h.get(3, 101, 0, "powered"), Some("true"));
    }

    #[test]
    fn detector_rail_is_powered_by_a_minecart_and_powers_neighbours() {
        let h = H::new();
        h.put_named(3, 101, 0, "detector_rail", &[("shape", "east_west")]);
        h.put_named(4, 101, 0, "redstone_lamp", &[]);
        h.step(4);
        assert_eq!(h.get(3, 101, 0, "powered"), Some("false"));
        let cart = h.entities.spawn_minecart(Dimension::Overworld, [3.5, 101.0625, 0.5], crate::vehicles::CartKind::Rideable);
        h.step(6);
        assert_eq!(h.get(3, 101, 0, "powered"), Some("true"), "cart on the rail");
        assert_eq!(h.get(4, 101, 0, "lit"), Some("true"), "detector rails power adjacent lamps");
        h.entities.remove(cart);
        h.step(40);
        assert_eq!(h.get(3, 101, 0, "powered"), Some("false"), "released after the cart left");
        assert_eq!(h.get(4, 101, 0, "lit"), Some("false"));
    }

    #[test]
    fn rails_without_support_break() {
        let h = H::new();
        h.put_named(5, 105, 0, "rail", &[("shape", "north_south")]);
        h.step(3);
        assert_eq!(h.at(5, 105, 0), blocks::AIR);
        h.put_named(5, 101, 0, "rail", &[("shape", "north_south")]);
        h.step(3);
        assert_eq!(kind(h.at(5, 101, 0)), Kind::Rail);
    }

    #[test]
    fn unsupported_components_drop_off() {
        let h = H::new();
        h.put(0, 101, 0, blocks::STONE);
        h.put_named(0, 102, 0, "redstone_wire", &[]);
        h.step(2);
        assert_eq!(kind(h.at(0, 102, 0)), Kind::Wire);
        h.put(0, 101, 0, blocks::AIR);
        h.step(2);
        assert_eq!(h.at(0, 102, 0), blocks::AIR);
    }

    #[test]
    fn note_block_plays_on_power() {
        let h = H::new();
        h.put_named(2, 101, 0, "note_block", &[("note", "5"), ("powered", "false")]);
        h.put(3, 101, 0, REDSTONE_BLOCK);
        h.step(2);
        assert_eq!(h.get(2, 101, 0, "powered"), Some("true"));
    }

    #[test]
    fn right_click_hooks_cycle_repeater_and_comparator() {
        let rep = blocks::by_name("repeater").unwrap();
        let s = rep.state_with(&[("delay", "4")]);
        let plan = crate::interact::plan_use(s, &|_| 0).unwrap();
        assert_eq!(rep.prop_value(plan.changes[0].1, "delay"), Some("1"));
        let s = rep.state_with(&[("delay", "1")]);
        let plan = crate::interact::plan_use(s, &|_| 0).unwrap();
        assert_eq!(rep.prop_value(plan.changes[0].1, "delay"), Some("2"));
        let cmp = blocks::by_name("comparator").unwrap();
        let s = cmp.state_with(&[("mode", "compare")]);
        let plan = crate::interact::plan_use(s, &|_| 0).unwrap();
        assert_eq!(cmp.prop_value(plan.changes[0].1, "mode"), Some("subtract"));
    }

    #[test]
    fn idle_tick_is_cheap_and_dirty_queue_drains() {
        let h = H::new();
        h.step(3);
        assert_eq!(h.ticks.redstone().dirty_len(), 0);
        assert_eq!(h.ticks.redstone().pending_events(), 0);
    }
}
