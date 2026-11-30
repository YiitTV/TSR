#![allow(dead_code)]

//! Potions and brewing stands.
//!
//! * Potion registry: the 46 vanilla potions in `minecraft:potion` registration
//!   order (read from the 1.21.11 client jar, class `Potions`); the order is the
//!   wire id used by `minecraft:potion_contents` (component 49).
//! * Mob effect ids come from `MobEffects` of the same jar (see `effects.rs`).
//! * Brewing stand: slots 0-2 bottles, 3 ingredient, 4 fuel (blaze powder, 20
//!   brews per powder), 400 tick brew time, persistence in `brewing.bin`.
//!   Window properties: 0 brew time, 1 fuel.
//! * Splash potions use the shared projectile code; lingering potions simply
//!   behave like splash potions (no area effect cloud entity), with the
//!   vanilla 1/4 duration of a cloud.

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
    effects::{self, EffectCommand, EffectType},
    entities::{EntityKind, EntityManager},
    inventory::ItemStack,
    players::{Packet, PlayerCommand, PlayerRegistry},
    world::{Dimension, World},
};

// ---------------------------------------------------------------------------
// Items
// ---------------------------------------------------------------------------

pub const GLASS_BOTTLE: u32 = 1120;
pub const POTION: u32 = 1121;
pub const SPLASH_POTION: u32 = 1291;
pub const TIPPED_ARROW: u32 = 1293;
pub const LINGERING_POTION: u32 = 1294;
pub const BLAZE_POWDER: u32 = 1124;

const NETHER_WART: u32 = 1119;
const SUGAR: u32 = 1084;
const RABBIT_FOOT: u32 = 1252;
const GLISTERING_MELON: u32 = 1129;
const SPIDER_EYE: u32 = 1122;
const FERMENTED_SPIDER_EYE: u32 = 1123;
const GHAST_TEAR: u32 = 1117;
const MAGMA_CREAM: u32 = 1125;
const GOLDEN_CARROT: u32 = 1232;
const PUFFERFISH: u32 = 1060;
const PHANTOM_MEMBRANE: u32 = 861;
const TURTLE_HELMET: u32 = 887;
const REDSTONE: u32 = 717;
const GLOWSTONE_DUST: u32 = 1056;
const GUNPOWDER: u32 = 950;
const DRAGON_BREATH: u32 = 1290;

/// Items that carry `minecraft:potion_contents` with a potion id.
pub fn is_potion_item(item: u32) -> bool {
    matches!(item, POTION | SPLASH_POTION | LINGERING_POTION | TIPPED_ARROW)
}

/// Items that can sit in a brewing stand bottle slot.
pub fn is_bottle_item(item: u32) -> bool {
    matches!(item, GLASS_BOTTLE | POTION | SPLASH_POTION | LINGERING_POTION)
}

/// A potion item (or arrow) holding `potion`.
pub fn potion_stack(item: u32, potion: u8) -> ItemStack {
    let mut stack = ItemStack::new(item, 1);
    stack.set_potion(Some(potion));
    stack
}

// ---------------------------------------------------------------------------
// Potion registry
// ---------------------------------------------------------------------------

pub const POTION_COUNT: usize = 46;

/// Potion ids (registry order).
pub mod id {
    pub const WATER: u8 = 0;
    pub const MUNDANE: u8 = 1;
    pub const THICK: u8 = 2;
    pub const AWKWARD: u8 = 3;
    pub const NIGHT_VISION: u8 = 4;
    pub const LONG_NIGHT_VISION: u8 = 5;
    pub const INVISIBILITY: u8 = 6;
    pub const LONG_INVISIBILITY: u8 = 7;
    pub const LEAPING: u8 = 8;
    pub const LONG_LEAPING: u8 = 9;
    pub const STRONG_LEAPING: u8 = 10;
    pub const FIRE_RESISTANCE: u8 = 11;
    pub const LONG_FIRE_RESISTANCE: u8 = 12;
    pub const SWIFTNESS: u8 = 13;
    pub const LONG_SWIFTNESS: u8 = 14;
    pub const STRONG_SWIFTNESS: u8 = 15;
    pub const SLOWNESS: u8 = 16;
    pub const LONG_SLOWNESS: u8 = 17;
    pub const STRONG_SLOWNESS: u8 = 18;
    pub const TURTLE_MASTER: u8 = 19;
    pub const LONG_TURTLE_MASTER: u8 = 20;
    pub const STRONG_TURTLE_MASTER: u8 = 21;
    pub const WATER_BREATHING: u8 = 22;
    pub const LONG_WATER_BREATHING: u8 = 23;
    pub const HEALING: u8 = 24;
    pub const STRONG_HEALING: u8 = 25;
    pub const HARMING: u8 = 26;
    pub const STRONG_HARMING: u8 = 27;
    pub const POISON: u8 = 28;
    pub const LONG_POISON: u8 = 29;
    pub const STRONG_POISON: u8 = 30;
    pub const REGENERATION: u8 = 31;
    pub const LONG_REGENERATION: u8 = 32;
    pub const STRONG_REGENERATION: u8 = 33;
    pub const STRENGTH: u8 = 34;
    pub const LONG_STRENGTH: u8 = 35;
    pub const STRONG_STRENGTH: u8 = 36;
    pub const WEAKNESS: u8 = 37;
    pub const LONG_WEAKNESS: u8 = 38;
    pub const LUCK: u8 = 39;
    pub const SLOW_FALLING: u8 = 40;
    pub const LONG_SLOW_FALLING: u8 = 41;
}

/// `(effect, duration in ticks, amplifier)`; instant effects use duration 1.
pub type PotionEffect = (EffectType, i32, u8);

pub struct PotionDef {
    pub name: &'static str,
    pub effects: &'static [PotionEffect],
}

use EffectType as E;

const fn def(name: &'static str, effects: &'static [PotionEffect]) -> PotionDef {
    PotionDef { name, effects }
}

pub static POTIONS: [PotionDef; POTION_COUNT] = [
    def("water", &[]),
    def("mundane", &[]),
    def("thick", &[]),
    def("awkward", &[]),
    def("night_vision", &[(E::NightVision, 3600, 0)]),
    def("long_night_vision", &[(E::NightVision, 9600, 0)]),
    def("invisibility", &[(E::Invisibility, 3600, 0)]),
    def("long_invisibility", &[(E::Invisibility, 9600, 0)]),
    def("leaping", &[(E::JumpBoost, 3600, 0)]),
    def("long_leaping", &[(E::JumpBoost, 9600, 0)]),
    def("strong_leaping", &[(E::JumpBoost, 1800, 1)]),
    def("fire_resistance", &[(E::FireResistance, 3600, 0)]),
    def("long_fire_resistance", &[(E::FireResistance, 9600, 0)]),
    def("swiftness", &[(E::Speed, 3600, 0)]),
    def("long_swiftness", &[(E::Speed, 9600, 0)]),
    def("strong_swiftness", &[(E::Speed, 1800, 1)]),
    def("slowness", &[(E::Slowness, 1800, 0)]),
    def("long_slowness", &[(E::Slowness, 4800, 0)]),
    def("strong_slowness", &[(E::Slowness, 400, 3)]),
    def("turtle_master", &[(E::Slowness, 400, 3), (E::Resistance, 400, 2)]),
    def("long_turtle_master", &[(E::Slowness, 800, 3), (E::Resistance, 800, 2)]),
    def("strong_turtle_master", &[(E::Slowness, 400, 5), (E::Resistance, 400, 3)]),
    def("water_breathing", &[(E::WaterBreathing, 3600, 0)]),
    def("long_water_breathing", &[(E::WaterBreathing, 9600, 0)]),
    def("healing", &[(E::InstantHealth, 1, 0)]),
    def("strong_healing", &[(E::InstantHealth, 1, 1)]),
    def("harming", &[(E::InstantDamage, 1, 0)]),
    def("strong_harming", &[(E::InstantDamage, 1, 1)]),
    def("poison", &[(E::Poison, 900, 0)]),
    def("long_poison", &[(E::Poison, 1800, 0)]),
    def("strong_poison", &[(E::Poison, 432, 1)]),
    def("regeneration", &[(E::Regeneration, 900, 0)]),
    def("long_regeneration", &[(E::Regeneration, 1800, 0)]),
    def("strong_regeneration", &[(E::Regeneration, 450, 1)]),
    def("strength", &[(E::Strength, 3600, 0)]),
    def("long_strength", &[(E::Strength, 9600, 0)]),
    def("strong_strength", &[(E::Strength, 1800, 1)]),
    def("weakness", &[(E::Weakness, 1800, 0)]),
    def("long_weakness", &[(E::Weakness, 4800, 0)]),
    def("luck", &[(E::Luck, 6000, 0)]),
    def("slow_falling", &[(E::SlowFalling, 1800, 0)]),
    def("long_slow_falling", &[(E::SlowFalling, 4800, 0)]),
    def("wind_charged", &[]),
    def("weaving", &[]),
    def("oozing", &[]),
    def("infested", &[]),
];

pub fn potion_name(potion: u8) -> Option<&'static str> {
    POTIONS.get(usize::from(potion)).map(|p| p.name)
}

pub fn potion_by_name(name: &str) -> Option<u8> {
    let key = name.strip_prefix("minecraft:").unwrap_or(name);
    POTIONS.iter().position(|p| p.name == key).map(|i| i as u8)
}

pub fn effects_of(potion: u8) -> &'static [PotionEffect] {
    POTIONS.get(usize::from(potion)).map_or(&[], |p| p.effects)
}

/// Particle / splash colour of an effect (`MobEffect` colour in the jar).
fn effect_color(effect: EffectType) -> u32 {
    match effect {
        E::Speed => 0x33_EB_FF,
        E::Slowness => 0x8B_AF_E0,
        E::Haste => 0xD9_C0_43,
        E::Strength => 0xFF_C7_00,
        E::InstantHealth => 0xF8_24_23,
        E::InstantDamage => 0x43_0A_09,
        E::JumpBoost => 0x22_FF_4C,
        E::Regeneration => 0xCD_5C_AB,
        E::Resistance => 0x99_45_3A,
        E::FireResistance => 0xFF_99_00,
        E::WaterBreathing => 0x98_DA_C0,
        E::Invisibility => 0x7F_83_92,
        E::NightVision => 0x1F_1F_A1,
        E::Weakness => 0x48_4D_48,
        E::Poison => 0x87_A3_63,
        E::Luck => 0x59_C1_06,
        E::SlowFalling => 0xF3_CF_B9,
    }
}

const WATER_COLOR: u32 = 0x38_5D_C6;

/// Colour of a potion: the amplifier weighted average of its effect colours.
pub fn potion_color(potion: u8) -> u32 {
    let effects = effects_of(potion);
    if effects.is_empty() {
        return WATER_COLOR;
    }
    let (mut r, mut g, mut b, mut total) = (0u32, 0u32, 0u32, 0u32);
    for &(effect, _, amp) in effects {
        let weight = u32::from(amp) + 1;
        let c = effect_color(effect);
        r += ((c >> 16) & 0xff) * weight;
        g += ((c >> 8) & 0xff) * weight;
        b += (c & 0xff) * weight;
        total += weight;
    }
    ((r / total) << 16) | ((g / total) << 8) | (b / total)
}

// ---------------------------------------------------------------------------
// Brewing recipes
// ---------------------------------------------------------------------------

/// `(from potion, ingredient item, to potion)` as in `PotionBrewing`.
static MIXES: &[(u8, u32, u8)] = &[
    // water bottle
    (id::WATER, NETHER_WART, id::AWKWARD),
    (id::WATER, REDSTONE, id::MUNDANE),
    (id::WATER, GLOWSTONE_DUST, id::THICK),
    (id::WATER, FERMENTED_SPIDER_EYE, id::WEAKNESS),
    (id::WATER, SUGAR, id::MUNDANE),
    (id::WATER, GLISTERING_MELON, id::MUNDANE),
    (id::WATER, SPIDER_EYE, id::MUNDANE),
    (id::WATER, GHAST_TEAR, id::MUNDANE),
    (id::WATER, RABBIT_FOOT, id::MUNDANE),
    (id::WATER, BLAZE_POWDER, id::MUNDANE),
    (id::WATER, MAGMA_CREAM, id::MUNDANE),
    // awkward potion
    (id::AWKWARD, GOLDEN_CARROT, id::NIGHT_VISION),
    (id::AWKWARD, MAGMA_CREAM, id::FIRE_RESISTANCE),
    (id::AWKWARD, RABBIT_FOOT, id::LEAPING),
    (id::AWKWARD, SUGAR, id::SWIFTNESS),
    (id::AWKWARD, TURTLE_HELMET, id::TURTLE_MASTER),
    (id::AWKWARD, PUFFERFISH, id::WATER_BREATHING),
    (id::AWKWARD, GLISTERING_MELON, id::HEALING),
    (id::AWKWARD, SPIDER_EYE, id::POISON),
    (id::AWKWARD, GHAST_TEAR, id::REGENERATION),
    (id::AWKWARD, BLAZE_POWDER, id::STRENGTH),
    (id::AWKWARD, PHANTOM_MEMBRANE, id::SLOW_FALLING),
    // extended duration (redstone)
    (id::NIGHT_VISION, REDSTONE, id::LONG_NIGHT_VISION),
    (id::INVISIBILITY, REDSTONE, id::LONG_INVISIBILITY),
    (id::FIRE_RESISTANCE, REDSTONE, id::LONG_FIRE_RESISTANCE),
    (id::LEAPING, REDSTONE, id::LONG_LEAPING),
    (id::SWIFTNESS, REDSTONE, id::LONG_SWIFTNESS),
    (id::SLOWNESS, REDSTONE, id::LONG_SLOWNESS),
    (id::TURTLE_MASTER, REDSTONE, id::LONG_TURTLE_MASTER),
    (id::WATER_BREATHING, REDSTONE, id::LONG_WATER_BREATHING),
    (id::POISON, REDSTONE, id::LONG_POISON),
    (id::REGENERATION, REDSTONE, id::LONG_REGENERATION),
    (id::STRENGTH, REDSTONE, id::LONG_STRENGTH),
    (id::WEAKNESS, REDSTONE, id::LONG_WEAKNESS),
    (id::SLOW_FALLING, REDSTONE, id::LONG_SLOW_FALLING),
    // stronger (glowstone)
    (id::LEAPING, GLOWSTONE_DUST, id::STRONG_LEAPING),
    (id::SWIFTNESS, GLOWSTONE_DUST, id::STRONG_SWIFTNESS),
    (id::SLOWNESS, GLOWSTONE_DUST, id::STRONG_SLOWNESS),
    (id::TURTLE_MASTER, GLOWSTONE_DUST, id::STRONG_TURTLE_MASTER),
    (id::HEALING, GLOWSTONE_DUST, id::STRONG_HEALING),
    (id::HARMING, GLOWSTONE_DUST, id::STRONG_HARMING),
    (id::POISON, GLOWSTONE_DUST, id::STRONG_POISON),
    (id::REGENERATION, GLOWSTONE_DUST, id::STRONG_REGENERATION),
    (id::STRENGTH, GLOWSTONE_DUST, id::STRONG_STRENGTH),
    // corruption (fermented spider eye)
    (id::NIGHT_VISION, FERMENTED_SPIDER_EYE, id::INVISIBILITY),
    (id::LONG_NIGHT_VISION, FERMENTED_SPIDER_EYE, id::LONG_INVISIBILITY),
    (id::FIRE_RESISTANCE, FERMENTED_SPIDER_EYE, id::SLOWNESS),
    (id::LONG_FIRE_RESISTANCE, FERMENTED_SPIDER_EYE, id::LONG_SLOWNESS),
    (id::LEAPING, FERMENTED_SPIDER_EYE, id::SLOWNESS),
    (id::LONG_LEAPING, FERMENTED_SPIDER_EYE, id::LONG_SLOWNESS),
    (id::STRONG_LEAPING, FERMENTED_SPIDER_EYE, id::SLOWNESS),
    (id::SWIFTNESS, FERMENTED_SPIDER_EYE, id::SLOWNESS),
    (id::LONG_SWIFTNESS, FERMENTED_SPIDER_EYE, id::LONG_SLOWNESS),
    (id::STRONG_SWIFTNESS, FERMENTED_SPIDER_EYE, id::SLOWNESS),
    (id::WATER_BREATHING, FERMENTED_SPIDER_EYE, id::HARMING),
    (id::LONG_WATER_BREATHING, FERMENTED_SPIDER_EYE, id::HARMING),
    (id::HEALING, FERMENTED_SPIDER_EYE, id::HARMING),
    (id::STRONG_HEALING, FERMENTED_SPIDER_EYE, id::STRONG_HARMING),
    (id::POISON, FERMENTED_SPIDER_EYE, id::HARMING),
    (id::LONG_POISON, FERMENTED_SPIDER_EYE, id::HARMING),
    (id::STRONG_POISON, FERMENTED_SPIDER_EYE, id::STRONG_HARMING),
];

/// Whether `item` is accepted by the brewing stand ingredient slot.
pub fn is_ingredient(item: u32) -> bool {
    item == GUNPOWDER || item == DRAGON_BREATH || MIXES.iter().any(|&(_, ingredient, _)| ingredient == item)
}

/// Result of brewing `ingredient` into the bottle `input`, if a recipe applies.
pub fn brew_result(input: ItemStack, ingredient: ItemStack) -> Option<ItemStack> {
    if input.is_empty() || ingredient.is_empty() {
        return None;
    }
    // Container conversion keeps the potion.
    let converted = match (input.item_id, ingredient.item_id) {
        (POTION, GUNPOWDER) => Some(SPLASH_POTION),
        (SPLASH_POTION, DRAGON_BREATH) => Some(LINGERING_POTION),
        _ => None,
    };
    if let Some(item) = converted {
        let mut out = input;
        out.item_id = item;
        out.count = 1;
        return Some(out);
    }
    if !matches!(input.item_id, POTION | SPLASH_POTION | LINGERING_POTION) {
        return None;
    }
    let from = input.potion()?;
    let &(_, _, to) = MIXES
        .iter()
        .find(|&&(f, ingredient_item, _)| f == from && ingredient_item == ingredient.item_id)?;
    let mut out = input;
    out.set_potion(Some(to));
    Some(out)
}

// ---------------------------------------------------------------------------
// Block states
// ---------------------------------------------------------------------------

/// brewing_stand states (blocks.json): has_bottle_0..2, `true` is the lower
/// value of each bit; the default (no bottles) is the last state.
const STAND_STATES: std::ops::RangeInclusive<u32> = 9251..=9258;

pub fn is_brewing_state(state: u32) -> bool {
    STAND_STATES.contains(&state)
}

pub fn state_with_bottles(bottles: [bool; 3]) -> u32 {
    let bit = |has: bool| u32::from(!has);
    *STAND_STATES.start() + (bit(bottles[0]) << 2) + (bit(bottles[1]) << 1) + bit(bottles[2])
}

pub fn bottles_of_state(state: u32) -> [bool; 3] {
    let offset = state.saturating_sub(*STAND_STATES.start());
    [offset & 4 == 0, offset & 2 == 0, offset & 1 == 0]
}

// ---------------------------------------------------------------------------
// Brewing stand
// ---------------------------------------------------------------------------

pub const BREW_TIME: u32 = 400;
pub const FUEL_USES: u32 = 20;

#[derive(Clone, Debug, PartialEq)]
pub struct BrewingStand {
    /// 0-2 bottles, 3 ingredient, 4 fuel.
    pub slots: [ItemStack; 5],
    /// Ticks of brewing left (property 0).
    pub brew_time: u32,
    /// Brews left from the burnt blaze powder (property 1).
    pub fuel: u32,
    ingredient_item: u32,
    last_tick: u64,
    published: [bool; 3],
    /// Set when a brew finished since the ticker looked last.
    brewed: bool,
}

impl BrewingStand {
    pub fn new(now: u64) -> Self {
        Self {
            slots: [ItemStack::EMPTY; 5],
            brew_time: 0,
            fuel: 0,
            ingredient_item: 0,
            last_tick: now,
            published: [false; 3],
            brewed: false,
        }
    }

    pub fn bottles(&self) -> [bool; 3] {
        [!self.slots[0].is_empty(), !self.slots[1].is_empty(), !self.slots[2].is_empty()]
    }

    fn is_empty(&self) -> bool {
        self.slots.iter().all(|s| s.is_empty()) && self.brew_time == 0 && self.fuel == 0
    }

    fn can_brew(&self) -> bool {
        let ingredient = self.slots[3];
        !ingredient.is_empty() && (0..3).any(|i| brew_result(self.slots[i], ingredient).is_some())
    }

    fn do_brew(&mut self) {
        let ingredient = self.slots[3];
        for i in 0..3 {
            if let Some(result) = brew_result(self.slots[i], ingredient) {
                self.slots[i] = result;
            }
        }
        self.slots[3].shrink(1);
        self.brewed = true;
    }

    /// One game tick of `BrewingStandBlockEntity.serverTick`.
    pub fn tick(&mut self) {
        if self.fuel == 0 && self.slots[4].item_id == BLAZE_POWDER && !self.slots[4].is_empty() {
            self.fuel = FUEL_USES;
            self.slots[4].shrink(1);
        }
        let brewable = self.can_brew();
        if self.brew_time > 0 {
            self.brew_time -= 1;
            if self.brew_time == 0 && brewable {
                self.do_brew();
            } else if !brewable || self.ingredient_item != self.slots[3].item_id {
                self.brew_time = 0;
            }
        } else if brewable && self.fuel > 0 {
            self.fuel -= 1;
            self.brew_time = BREW_TIME;
            self.ingredient_item = self.slots[3].item_id;
        }
    }

    fn idle(&self) -> bool {
        let wants_fuel = self.fuel == 0 && self.slots[4].item_id == BLAZE_POWDER && !self.slots[4].is_empty();
        self.brew_time == 0 && !wants_fuel && !(self.fuel > 0 && self.can_brew())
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

    /// Window properties: brew time left, fuel uses left.
    pub fn properties(&self) -> [i16; 2] {
        [self.brew_time.min(i16::MAX as u32) as i16, self.fuel.min(i16::MAX as u32) as i16]
    }
}

// ---------------------------------------------------------------------------
// Store
// ---------------------------------------------------------------------------

const FILE_VERSION: u8 = 1;
const MAX_STANDS: i32 = 1_000_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BottleChange {
    pub pos: BlockPos,
    pub bottles: [bool; 3],
}

#[derive(Debug, Default, Eq, PartialEq)]
pub struct TickReport {
    pub changes: Vec<BottleChange>,
    pub brewed: Vec<BlockPos>,
}

struct Inner {
    stands: HashMap<BlockPos, BrewingStand>,
    dirty: bool,
}

pub struct BrewingStore {
    path: PathBuf,
    start: Instant,
    inner: Mutex<Inner>,
    ticker: AtomicBool,
}

impl BrewingStore {
    pub fn shared(root: &Path) -> Arc<BrewingStore> {
        static STORES: OnceLock<Mutex<HashMap<PathBuf, Arc<BrewingStore>>>> = OnceLock::new();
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
        let path = root.join("brewing.bin");
        let stands = match fs::read(&path) {
            Ok(bytes) => decode(&bytes).unwrap_or_else(|| {
                warn!(path = %path.display(), "ignoring unreadable brewing stand file");
                HashMap::new()
            }),
            Err(_) => HashMap::new(),
        };
        Self {
            path,
            start: Instant::now(),
            inner: Mutex::new(Inner { stands, dirty: false }),
            ticker: AtomicBool::new(false),
        }
    }

    fn now(&self) -> u64 {
        (self.start.elapsed().as_millis() / 50) as u64
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// Runs `f` on the stand at `pos` (created empty when missing) after
    /// catching it up to the current tick.
    pub fn edit<R>(&self, pos: BlockPos, f: impl FnOnce(&mut BrewingStand) -> R) -> R {
        let now = self.now();
        let mut inner = self.lock();
        let stand = inner.stands.entry(pos).or_insert_with(|| BrewingStand::new(now));
        stand.advance_to(now);
        let before = stand.clone();
        let result = f(stand);
        let changed = *stand != before;
        inner.dirty |= changed;
        result
    }

    /// Current state (caught up), without creating an entry.
    pub fn snapshot(&self, pos: BlockPos) -> Option<BrewingStand> {
        let now = self.now();
        let mut inner = self.lock();
        let stand = inner.stands.get_mut(&pos)?;
        stand.advance_to(now);
        Some(stand.clone())
    }

    /// Removes a stand and returns its items.
    pub fn remove(&self, pos: BlockPos) -> Vec<ItemStack> {
        let mut inner = self.lock();
        match inner.stands.remove(&pos) {
            Some(stand) => {
                inner.dirty = true;
                stand.slots.into_iter().filter(|s| !s.is_empty()).collect()
            }
            None => Vec::new(),
        }
    }

    /// Catches every stand up; returns block state and sound events to publish.
    pub fn tick_all(&self) -> TickReport {
        let now = self.now();
        let mut inner = self.lock();
        let mut report = TickReport::default();
        let mut emptied = Vec::new();
        for (&pos, stand) in inner.stands.iter_mut() {
            stand.advance_to(now);
            let bottles = stand.bottles();
            if bottles != stand.published {
                stand.published = bottles;
                report.changes.push(BottleChange { pos, bottles });
            }
            if std::mem::take(&mut stand.brewed) {
                report.brewed.push(pos);
            }
            if stand.is_empty() {
                emptied.push(pos);
            }
        }
        for pos in emptied {
            inner.stands.remove(&pos);
            inner.dirty = true;
        }
        report
    }

    pub fn save_if_dirty(&self) {
        let mut inner = self.lock();
        if !inner.dirty {
            return;
        }
        inner.dirty = false;
        let bytes = encode(&inner.stands);
        drop(inner);
        let temporary = self.path.with_extension("tmp");
        if let Err(error) = fs::write(&temporary, bytes).and_then(|()| fs::rename(&temporary, &self.path)) {
            warn!(%error, "could not save brewing stands");
        }
    }

    /// Starts the server-wide ticker for `dim` (once per store).
    pub fn ensure_ticker_in(self: &Arc<Self>, dim: Dimension, world: Arc<World>, players: Arc<PlayerRegistry>) {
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
                let report = store.tick_all();
                for change in report.changes {
                    let (x, y, z) = change.pos;
                    if let Ok(state) = world.block_state_in(dim, x, y, z).await {
                        let new_state = state_with_bottles(change.bottles);
                        if is_brewing_state(state) && state != new_state && world.set_block_in(dim, x, y, z, new_state).await.is_ok() {
                            players.broadcast_block_change_in(dim, x, y, z, new_state, None);
                        }
                    }
                }
                for (x, y, z) in report.brewed {
                    crate::sounds::play_at_in(
                        &players,
                        dim,
                        "minecraft:block.brewing_stand.brew",
                        crate::sounds::SoundCategory::Blocks,
                        [f64::from(x) + 0.5, f64::from(y) + 0.5, f64::from(z) + 0.5],
                        1.0,
                        1.0,
                        None,
                    );
                }
                counter += 1;
                if counter % 100 == 0 {
                    store.save_if_dirty();
                }
            }
        });
    }
}

/// Spills the contents of a removed brewing stand as item entities.
pub fn drop_contents_in(store: &BrewingStore, entities: &EntityManager, dim: Dimension, pos: BlockPos) {
    for stack in store.remove(pos) {
        entities.drop_block_item_in(dim, pos.0, pos.1, pos.2, stack);
    }
    store.save_if_dirty();
}

fn encode(stands: &HashMap<BlockPos, BrewingStand>) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_u8(FILE_VERSION);
    writer.put_varint(stands.len() as i32);
    let mut positions: Vec<_> = stands.keys().copied().collect();
    positions.sort_unstable();
    for pos in positions {
        let stand = &stands[&pos];
        writer.put_i32(pos.0);
        writer.put_i32(pos.1);
        writer.put_i32(pos.2);
        for stack in stand.slots {
            writer.put_varint(crate::enchant::stored_id(&stack));
            writer.put_varint(i32::from(stack.count));
            crate::enchant::write_meta_tail(&mut writer, &stack);
        }
        writer.put_varint(stand.brew_time as i32);
        writer.put_varint(stand.fuel as i32);
        writer.put_varint(stand.ingredient_item as i32);
    }
    writer.into_inner()
}

fn decode(bytes: &[u8]) -> Option<HashMap<BlockPos, BrewingStand>> {
    let mut reader = PacketReader::new(bytes);
    if reader.read_u8().ok()? != FILE_VERSION {
        return None;
    }
    let count = reader.read_varint().ok()?;
    if !(0..=MAX_STANDS).contains(&count) {
        return None;
    }
    let mut stands = HashMap::new();
    for _ in 0..count {
        let pos = (reader.read_i32().ok()?, reader.read_i32().ok()?, reader.read_i32().ok()?);
        let mut stand = BrewingStand::new(0);
        for slot in &mut stand.slots {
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
        stand.brew_time = number()?;
        stand.fuel = number()?;
        stand.ingredient_item = number()?;
        stand.published = stand.bottles();
        stands.insert(pos, stand);
    }
    reader.finish().ok()?;
    Some(stands)
}

// ---------------------------------------------------------------------------
// Drinking and splashing
// ---------------------------------------------------------------------------

/// Effect commands for a player who drank `potion` (full strength).
pub fn drink_commands(potion: u8) -> Vec<EffectCommand> {
    effect_commands(potion, 1.0, 1.0)
}

/// Effect commands of `potion` at `intensity` (1.0 = direct hit / drinking).
/// Non-instant durations are scaled by `intensity * duration_scale` and
/// dropped when they would last 20 ticks or less (vanilla).
pub fn effect_commands(potion: u8, intensity: f32, duration_scale: f32) -> Vec<EffectCommand> {
    let mut commands = Vec::new();
    for &(effect, duration, amplifier) in effects_of(potion) {
        if effect.is_instant() {
            commands.push(EffectCommand::Give {
                effect,
                duration_ticks: effects::instant_intensity_duration(intensity),
                amplifier,
                hide_particles: false,
            });
        } else {
            let scaled = (f64::from(duration) * f64::from(intensity) * f64::from(duration_scale) + 0.5) as i32;
            if scaled > 20 {
                commands.push(EffectCommand::Give {
                    effect,
                    duration_ticks: scaled,
                    amplifier,
                    hide_particles: false,
                });
            }
        }
    }
    commands
}

/// Vanilla splash radius: targets closer than 4 blocks are hit with
/// `1 - distance / 4` intensity; the entity that was hit directly gets 1.
pub const SPLASH_RADIUS: f64 = 4.0;

pub fn splash_intensity(impact: [f64; 3], target_feet: [f64; 3], target_height: f64, direct: bool) -> Option<f32> {
    let dx = target_feet[0] - impact[0];
    let dy = target_feet[1] - impact[1];
    let dz = target_feet[2] - impact[2];
    // The vanilla search box is the potion's box inflated by (4, 2, 4).
    if dy > 2.125 || dy < -(target_height + 2.0) {
        return None;
    }
    let dist_sq = dx * dx + dy * dy + dz * dz;
    if dist_sq >= SPLASH_RADIUS * SPLASH_RADIUS {
        return None;
    }
    if direct {
        return Some(1.0);
    }
    Some((1.0 - dist_sq.sqrt() / SPLASH_RADIUS) as f32)
}

/// Healing / harming amount at `intensity` (`(int)(amount * intensity + 0.5)`).
pub fn scaled_instant(amount: f32, intensity: f32) -> f32 {
    effects::scaled_instant(amount, intensity)
}

/// Shatters a splash (or lingering) potion at `pos`: client particles/sound
/// plus effects on every player and mob within 4 blocks.
pub fn shatter(
    entities: &EntityManager,
    players: &PlayerRegistry,
    dim: Dimension,
    pos: [f64; 3],
    potion: u8,
    lingering: bool,
    direct_hit: Option<i32>,
) {
    let instant = effects_of(potion).iter().any(|e| e.0.is_instant());
    let mut event = PacketWriter::new();
    event.put_i32(if instant { 2007 } else { 2002 });
    event.put_position(pos[0].floor() as i32, pos[1].floor() as i32, pos[2].floor() as i32);
    event.put_i32(potion_color(potion) as i32);
    event.put_u8(0);
    players.broadcast_near(dim, pos[0], pos[2], Packet::new(WORLD_EVENT_ID, event.into_inner()), None);

    let scale = if lingering { 0.25 } else { 0.75 };
    if effects_of(potion).is_empty() {
        return;
    }
    for player in players.list_in(dim) {
        if player.game_mode == 3 {
            continue;
        }
        let direct = direct_hit == Some(player.entity_id);
        let Some(intensity) = splash_intensity(pos, [player.x, player.y, player.z], 1.8, direct) else {
            continue;
        };
        for command in effect_commands(potion, intensity, scale) {
            players.send_command(player.entity_id, PlayerCommand::Effect(command));
        }
    }
    for entity in entities.nearby_in(dim, pos, SPLASH_RADIUS + 2.0) {
        let EntityKind::Mob(ref mob) = entity.kind else {
            continue;
        };
        let direct = direct_hit == Some(entity.id);
        let Some(intensity) = splash_intensity(pos, entity.pos, mob.kind.height(), direct) else {
            continue;
        };
        let undead = entity.kind.is_undead();
        for &(effect, _, amplifier) in effects_of(potion) {
            // Mobs have no status effect state: only instant effects apply.
            let heal = match effect {
                E::InstantHealth => !undead,
                E::InstantDamage => undead,
                _ => continue,
            };
            let base = if effect == E::InstantHealth {
                effects::instant_health_amount(amplifier)
            } else {
                effects::instant_damage_amount(amplifier)
            };
            let amount = scaled_instant(base, intensity);
            if heal {
                entities.heal(entity.id, amount);
            } else {
                entities.damage(entity.id, amount);
            }
        }
    }
}

/// Level Event / World Event (`world_event`, protocol.json 0x2d).
const WORLD_EVENT_ID: i32 = 0x2d;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{config::WorldConfig, interact::Interaction};

    fn bottle(potion: u8) -> ItemStack {
        potion_stack(POTION, potion)
    }

    fn brew(input: ItemStack, ingredient: u32) -> Option<ItemStack> {
        brew_result(input, ItemStack::new(ingredient, 1))
    }

    #[test]
    fn registry_order_matches_the_jar() {
        assert_eq!(POTIONS.len(), 46);
        assert_eq!(potion_name(id::WATER), Some("water"));
        assert_eq!(potion_name(id::AWKWARD), Some("awkward"));
        assert_eq!(potion_name(id::SWIFTNESS), Some("swiftness"));
        assert_eq!(potion_name(id::STRONG_HARMING), Some("strong_harming"));
        assert_eq!(potion_name(id::LUCK), Some("luck"));
        assert_eq!(potion_name(id::LONG_SLOW_FALLING), Some("long_slow_falling"));
        assert_eq!(potion_name(45), Some("infested"));
        assert_eq!(potion_by_name("minecraft:regeneration"), Some(id::REGENERATION));
        assert_eq!(u32::from(id::STRONG_REGENERATION), 33);
        assert_eq!(potion_color(id::WATER), WATER_COLOR);
        assert_eq!(potion_color(id::SWIFTNESS), 0x33EBFF);
    }

    #[test]
    fn recipes_follow_the_vanilla_brewing_chain() {
        let water = bottle(id::WATER);
        let awkward = brew(water, NETHER_WART).unwrap();
        assert_eq!(awkward.potion(), Some(id::AWKWARD));
        assert_eq!(awkward.item_id, POTION);
        let swift = brew(awkward, SUGAR).unwrap();
        assert_eq!(swift.potion(), Some(id::SWIFTNESS));
        let long = brew(swift, REDSTONE).unwrap();
        assert_eq!(long.potion(), Some(id::LONG_SWIFTNESS));
        assert_eq!(brew(swift, GLOWSTONE_DUST).unwrap().potion(), Some(id::STRONG_SWIFTNESS));
        // corruption
        assert_eq!(brew(swift, FERMENTED_SPIDER_EYE).unwrap().potion(), Some(id::SLOWNESS));
        assert_eq!(brew(long, FERMENTED_SPIDER_EYE).unwrap().potion(), Some(id::LONG_SLOWNESS));
        let healing = brew(awkward, GLISTERING_MELON).unwrap();
        assert_eq!(brew(healing, FERMENTED_SPIDER_EYE).unwrap().potion(), Some(id::HARMING));
        let poison = brew(awkward, SPIDER_EYE).unwrap();
        assert_eq!(brew(poison, GLOWSTONE_DUST).unwrap().potion(), Some(id::STRONG_POISON));
        assert_eq!(brew(water, FERMENTED_SPIDER_EYE).unwrap().potion(), Some(id::WEAKNESS));
        assert_eq!(brew(water, REDSTONE).unwrap().potion(), Some(id::MUNDANE));
        assert_eq!(brew(water, GLOWSTONE_DUST).unwrap().potion(), Some(id::THICK));
        // the standard potions all come from awkward
        for (ingredient, expected) in [
            (GOLDEN_CARROT, id::NIGHT_VISION),
            (MAGMA_CREAM, id::FIRE_RESISTANCE),
            (RABBIT_FOOT, id::LEAPING),
            (PUFFERFISH, id::WATER_BREATHING),
            (GHAST_TEAR, id::REGENERATION),
            (BLAZE_POWDER, id::STRENGTH),
            (PHANTOM_MEMBRANE, id::SLOW_FALLING),
        ] {
            assert_eq!(brew(awkward, ingredient).unwrap().potion(), Some(expected));
        }
        // nothing happens for a bad pair or a plain bottle
        assert!(brew(swift, NETHER_WART).is_none());
        assert!(brew_result(ItemStack::new(GLASS_BOTTLE, 1), ItemStack::new(NETHER_WART, 1)).is_none());
        // splash and lingering keep the potion
        let splash = brew(swift, GUNPOWDER).unwrap();
        assert_eq!((splash.item_id, splash.potion()), (SPLASH_POTION, Some(id::SWIFTNESS)));
        let lingering = brew(splash, DRAGON_BREATH).unwrap();
        assert_eq!((lingering.item_id, lingering.potion()), (LINGERING_POTION, Some(id::SWIFTNESS)));
        assert!(brew(lingering, DRAGON_BREATH).is_none());
        // splash potions can still be mixed
        assert_eq!(brew(splash, REDSTONE).unwrap().item_id, SPLASH_POTION);
        assert!(is_ingredient(GUNPOWDER) && is_ingredient(NETHER_WART) && !is_ingredient(1));
    }

    #[test]
    fn brewing_progress_uses_fuel_and_finishes_after_400_ticks() {
        let mut stand = BrewingStand::new(0);
        stand.slots[0] = bottle(id::WATER);
        stand.slots[1] = bottle(id::WATER);
        stand.slots[3] = ItemStack::new(NETHER_WART, 1);
        stand.tick();
        // no fuel: nothing starts
        assert_eq!(stand.brew_time, 0);
        stand.slots[4] = ItemStack::new(BLAZE_POWDER, 2);
        stand.tick();
        assert_eq!(stand.fuel, FUEL_USES - 1);
        assert_eq!(stand.brew_time, BREW_TIME);
        assert_eq!(stand.slots[4].count, 1);
        for _ in 0..399 {
            stand.tick();
            assert_eq!(stand.slots[0].potion(), Some(id::WATER));
        }
        stand.tick();
        assert_eq!(stand.brew_time, 0);
        assert_eq!(stand.slots[0].potion(), Some(id::AWKWARD));
        assert_eq!(stand.slots[1].potion(), Some(id::AWKWARD));
        assert!(stand.slots[2].is_empty());
        assert!(stand.slots[3].is_empty());
        assert!(stand.brewed);
        assert_eq!(stand.properties(), [0, 19]);
        // removing the ingredient mid-brew cancels it
        stand.slots[3] = ItemStack::new(SUGAR, 1);
        stand.tick();
        assert_eq!(stand.brew_time, BREW_TIME);
        stand.slots[3] = ItemStack::EMPTY;
        stand.tick();
        assert_eq!(stand.brew_time, 0);
    }

    #[test]
    fn twenty_brews_per_blaze_powder() {
        let mut stand = BrewingStand::new(0);
        stand.slots[0] = bottle(id::AWKWARD);
        stand.slots[4] = ItemStack::new(BLAZE_POWDER, 1);
        for round in 0..FUEL_USES {
            // alternate sugar / redstone-free chain: use a bottle that stays brewable
            stand.slots[0] = bottle(id::AWKWARD);
            stand.slots[3] = ItemStack::new(SUGAR, 1);
            for _ in 0..=BREW_TIME {
                stand.tick();
            }
            assert_eq!(stand.slots[0].potion(), Some(id::SWIFTNESS), "round {round}");
        }
        assert_eq!(stand.fuel, 0);
        stand.slots[0] = bottle(id::AWKWARD);
        stand.slots[3] = ItemStack::new(SUGAR, 1);
        for _ in 0..=BREW_TIME + 2 {
            stand.tick();
        }
        assert_eq!(stand.slots[0].potion(), Some(id::AWKWARD));
    }

    #[test]
    fn block_state_helpers_match_blocks_json() {
        let block = crate::blocks::by_name("brewing_stand").unwrap();
        assert_eq!(block.min_state, 9251);
        assert_eq!(block.default_state, state_with_bottles([false; 3]));
        for bits in 0..8u32 {
            let b = [bits & 4 != 0, bits & 2 != 0, bits & 1 != 0];
            let expected = block.state_with(&[
                ("has_bottle_0", if b[0] { "true" } else { "false" }),
                ("has_bottle_1", if b[1] { "true" } else { "false" }),
                ("has_bottle_2", if b[2] { "true" } else { "false" }),
            ]);
            assert_eq!(state_with_bottles(b), expected);
            assert_eq!(bottles_of_state(expected), b);
            assert!(is_brewing_state(expected));
        }
    }

    #[test]
    fn store_ticks_persists_and_reports_state_changes() {
        let dir = std::env::temp_dir().join(format!("rustmc-brewing-{}", rand::random::<u64>()));
        fs::create_dir_all(&dir).unwrap();
        let store = BrewingStore::open(&dir);
        store.edit((1, 2, 3), |s| {
            s.slots[0] = bottle(id::WATER);
            s.slots[3] = ItemStack::new(NETHER_WART, 1);
            s.slots[4] = ItemStack::new(BLAZE_POWDER, 1);
        });
        std::thread::sleep(Duration::from_millis(120));
        let report = store.tick_all();
        assert_eq!(
            report.changes,
            vec![BottleChange { pos: (1, 2, 3), bottles: [true, false, false] }]
        );
        store.save_if_dirty();
        let reopened = BrewingStore::open(&dir);
        let snap = reopened.snapshot((1, 2, 3)).unwrap();
        assert_eq!(snap.slots[0].potion(), Some(id::WATER));
        assert_eq!(snap.slots[0].item_id, POTION);
        assert!(snap.brew_time > 0 && snap.brew_time < BREW_TIME);
        assert_eq!(snap.fuel, FUEL_USES - 1);
        assert_eq!(reopened.remove((1, 2, 3)).len(), 2); // bottle + the nether wart being brewed
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn drinking_applies_effects_and_returns_a_bottle() {
        let path = std::env::temp_dir().join(format!("rustmc-drink-{}", rand::random::<u64>()));
        let world = World::open(WorldConfig { path: path.clone(), ..WorldConfig::default() }).unwrap();
        let mut state = world.spawn_state();
        let _ = fs::remove_dir_all(path);
        state.game_mode = 0;
        state.food = 20;
        *state.inventory.selected_slot_mut() = potion_stack(POTION, id::SWIFTNESS);
        let mut interaction = Interaction::default();
        assert!(interaction.start_eating(&state), "potions can be drunk with full hunger");
        for _ in 0..31 {
            assert_eq!(interaction.tick(&mut state), None);
        }
        let slot = interaction.tick(&mut state).expect("drunk on tick 32");
        assert_eq!(state.inventory.slots[slot], ItemStack::new(GLASS_BOTTLE, 1));
        let potion = interaction.take_drunk().expect("drunk potion reported");
        assert_eq!(potion, id::SWIFTNESS);
        assert_eq!(
            drink_commands(potion),
            vec![EffectCommand::Give {
                effect: EffectType::Speed,
                duration_ticks: 3600,
                amplifier: 0,
                hide_particles: false
            }]
        );
        // a stack of potions never exists, but the bottle goes to the inventory otherwise
        assert!(interaction.take_drunk().is_none());
        // instant healing encodes full intensity
        let healing = drink_commands(id::STRONG_HEALING);
        let EffectCommand::Give { duration_ticks, amplifier, .. } = healing[0] else { panic!() };
        assert_eq!(amplifier, 1);
        assert_eq!(effects::instant_intensity(duration_ticks), 1.0);
    }

    #[test]
    fn splash_distance_scaling() {
        let impact = [0.0, 64.0, 0.0];
        // direct hit is always full strength
        assert_eq!(splash_intensity(impact, [3.0, 64.0, 0.0], 1.8, true), Some(1.0));
        let near = splash_intensity(impact, [1.0, 64.0, 0.0], 1.8, false).unwrap();
        let far = splash_intensity(impact, [3.0, 64.0, 0.0], 1.8, false).unwrap();
        assert!((near - 0.75).abs() < 1e-6);
        assert!((far - 0.25).abs() < 1e-6);
        assert_eq!(splash_intensity(impact, [4.0, 64.0, 0.0], 1.8, false), None);
        assert_eq!(splash_intensity(impact, [0.0, 70.0, 0.0], 1.8, false), None);
        // duration scaling: swiftness 3600 * 0.75 (splash) * intensity
        let commands = effect_commands(id::SWIFTNESS, 0.5, 0.75);
        let EffectCommand::Give { duration_ticks, .. } = commands[0] else { panic!() };
        assert_eq!(duration_ticks, 1350);
        // tiny durations are dropped
        assert!(effect_commands(id::SWIFTNESS, 0.005, 0.75).is_empty());
        // instant effects scale amount, not duration
        let commands = effect_commands(id::HEALING, 0.5, 0.75);
        let EffectCommand::Give { duration_ticks, .. } = commands[0] else { panic!() };
        assert_eq!(effects::instant_intensity(duration_ticks), 0.5);
        assert_eq!(scaled_instant(4.0, 0.5), 2.0);
        assert_eq!(scaled_instant(6.0, 0.25), 2.0);
        assert_eq!(scaled_instant(6.0, 1.0), 6.0);
    }

    #[test]
    fn potion_metadata_round_trips_through_persistence_and_the_wire() {
        let stack = potion_stack(SPLASH_POTION, id::STRONG_HEALING);
        let wire = crate::enchant::to_slot(&stack);
        assert_eq!(wire.meta.potion, Some(u32::from(id::STRONG_HEALING)));
        assert_eq!(crate::enchant::from_slot(SPLASH_POTION, 1, &wire.meta), stack);
        // out of range ids and non-potion items drop the component
        let mut bad = wire.meta.clone();
        bad.potion = Some(99);
        assert_eq!(crate::enchant::from_slot(SPLASH_POTION, 1, &bad).potion(), None);
        assert_eq!(crate::enchant::from_slot(1, 1, &wire.meta).potion(), None);
        // persisted tail
        let mut writer = PacketWriter::new();
        crate::enchant::write_meta_tail(&mut writer, &stack);
        let bytes = writer.into_inner();
        let mut reader = PacketReader::new(&bytes);
        let meta = crate::enchant::read_meta_tail(&mut reader).unwrap();
        reader.finish().unwrap();
        assert_eq!(meta, stack.meta);
        // potion id 0 (water) is distinct from "no potion"
        let water = bottle(id::WATER);
        assert_ne!(water.meta, ItemMeta::NONE);
        assert_eq!(water.potion(), Some(0));
        assert!(!water.same_item(ItemStack::new(POTION, 1)));
    }

    use crate::inventory::ItemMeta;
}
