//! Aquatic and miscellaneous passive mobs plus golems (wave 9 C).
//!
//! Self-contained rules and data: entity ids / sizes / health from 1.21.11 `entities.json`, item
//! ids from `items.json`, block state layouts from `blocks.json`, biome spawner entries generated
//! by `tools/gen_aqua_spawns.py` into `aqua_spawn_data.rs`. Nothing here touches `MobKind`; the
//! entity manager calls these helpers (see the wave 9 C report for what is wired).

use rand::Rng;

use crate::aqua_spawn_data::{AQUA_SPAWNS, FROG_COLD_BIOMES, FROG_WARM_BIOMES};

// ---------------------------------------------------------------------------
// Items / blocks
// ---------------------------------------------------------------------------

pub const ITEM_BUCKET: u32 = 1012;
pub const ITEM_WATER_BUCKET: u32 = 1013;
pub const ITEM_PUFFERFISH_BUCKET: u32 = 1019;
pub const ITEM_SALMON_BUCKET: u32 = 1020;
pub const ITEM_COD_BUCKET: u32 = 1021;
pub const ITEM_TROPICAL_FISH_BUCKET: u32 = 1022;
pub const ITEM_AXOLOTL_BUCKET: u32 = 1023;
pub const ITEM_TADPOLE_BUCKET: u32 = 1024;
pub const ITEM_IRON_INGOT: u32 = 904;
pub const ITEM_POPPY: u32 = 232;
pub const ITEM_SNOWBALL: u32 = 1016;
pub const ITEM_CARVED_PUMPKIN: u32 = 357;
pub const ITEM_SHEARS: u32 = 1105;
pub const ITEM_GLASS_BOTTLE: u32 = 1120;
pub const ITEM_HONEY_BOTTLE: u32 = 1381;
pub const ITEM_HONEYCOMB: u32 = 1378;
pub const ITEM_INK_SAC: u32 = 1063;
pub const ITEM_GLOW_INK_SAC: u32 = 1064;
pub const ITEM_TURTLE_SCUTE: u32 = 888;
pub const ITEM_ARMADILLO_SCUTE: u32 = 889;
pub const ITEM_GOAT_HORN: u32 = 1352;
pub const ITEM_BOWL: u32 = 892;
pub const ITEM_BEEHIVE: u32 = 1380;
pub const ITEM_BEE_NEST: u32 = 1379;
pub const ITEM_RED_MUSHROOM: u32 = 248;
pub const ITEM_BROWN_MUSHROOM: u32 = 247;
pub const ITEM_MUSHROOM_STEW: u32 = 947;
pub const ITEM_OCHRE_FROGLIGHT: u32 = 1420;
pub const ITEM_VERDANT_FROGLIGHT: u32 = 1421;
pub const ITEM_PEARLESCENT_FROGLIGHT: u32 = 1422;

pub const BLOCK_IRON_BLOCK: u32 = 2138;
pub const BLOCK_SNOW_BLOCK: u32 = 6727;
/// `carved_pumpkin` and `jack_o_lantern` state ranges (4 facings each).
pub const BLOCK_CARVED_PUMPKIN_MIN: u32 = 6818;
pub const BLOCK_JACK_O_LANTERN_MAX: u32 = 6825;
pub const BLOCK_TURTLE_EGG_MIN: u32 = 14888;
pub const BLOCK_BEE_NEST_MIN: u32 = 21566;
pub const BLOCK_BEEHIVE_MIN: u32 = 21590;

// ---------------------------------------------------------------------------
// Kinds
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum AquaKind {
    Squid,
    GlowSquid,
    Dolphin,
    Cod,
    Salmon,
    TropicalFish,
    Pufferfish,
    Axolotl,
    Turtle,
    Frog,
    Tadpole,
    Goat,
    Bee,
    Camel,
    Sniffer,
    Armadillo,
    Panda,
    PolarBear,
    Bat,
    Mooshroom,
    Allay,
    IronGolem,
    SnowGolem,
}

impl AquaKind {
    pub const ALL: &'static [AquaKind] = &[
        Self::Squid, Self::GlowSquid, Self::Dolphin, Self::Cod, Self::Salmon, Self::TropicalFish,
        Self::Pufferfish, Self::Axolotl, Self::Turtle, Self::Frog, Self::Tadpole, Self::Goat,
        Self::Bee, Self::Camel, Self::Sniffer, Self::Armadillo, Self::Panda, Self::PolarBear,
        Self::Bat, Self::Mooshroom, Self::Allay, Self::IronGolem, Self::SnowGolem,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Squid => "squid",
            Self::GlowSquid => "glow_squid",
            Self::Dolphin => "dolphin",
            Self::Cod => "cod",
            Self::Salmon => "salmon",
            Self::TropicalFish => "tropical_fish",
            Self::Pufferfish => "pufferfish",
            Self::Axolotl => "axolotl",
            Self::Turtle => "turtle",
            Self::Frog => "frog",
            Self::Tadpole => "tadpole",
            Self::Goat => "goat",
            Self::Bee => "bee",
            Self::Camel => "camel",
            Self::Sniffer => "sniffer",
            Self::Armadillo => "armadillo",
            Self::Panda => "panda",
            Self::PolarBear => "polar_bear",
            Self::Bat => "bat",
            Self::Mooshroom => "mooshroom",
            Self::Allay => "allay",
            Self::IronGolem => "iron_golem",
            Self::SnowGolem => "snow_golem",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        let l = raw.trim().to_ascii_lowercase();
        let n = l.strip_prefix("minecraft:").unwrap_or(&l);
        Self::ALL.iter().copied().find(|k| k.name() == n)
    }

    /// Registry id (1.21.11 `entities.json`).
    pub fn type_id(self) -> i32 {
        match self {
            Self::Allay => 2,
            Self::Armadillo => 4,
            Self::Axolotl => 7,
            Self::Bat => 10,
            Self::Bee => 11,
            Self::Camel => 19,
            Self::Cod => 27,
            Self::Dolphin => 35,
            Self::Frog => 55,
            Self::GlowSquid => 61,
            Self::Goat => 62,
            Self::IronGolem => 70,
            Self::Mooshroom => 86,
            Self::Panda => 96,
            Self::PolarBear => 104,
            Self::Pufferfish => 107,
            Self::Salmon => 110,
            Self::Sniffer => 119,
            Self::SnowGolem => 121,
            Self::Squid => 127,
            Self::Tadpole => 130,
            Self::TropicalFish => 136,
            Self::Turtle => 137,
        }
    }

    pub fn from_type_id(id: i32) -> Option<Self> {
        Self::ALL.iter().copied().find(|k| k.type_id() == id)
    }

    /// (width, height).
    pub fn size(self) -> (f64, f64) {
        match self {
            Self::Allay => (0.35, 0.6),
            Self::Armadillo => (0.7, 0.65),
            Self::Axolotl => (0.75, 0.42),
            Self::Bat => (0.5, 0.9),
            Self::Bee => (0.7, 0.6),
            Self::Camel => (1.7, 2.375),
            Self::Cod => (0.5, 0.3),
            Self::Dolphin => (0.9, 0.6),
            Self::Frog => (0.5, 0.5),
            Self::GlowSquid | Self::Squid => (0.8, 0.8),
            Self::Goat => (0.9, 1.3),
            Self::IronGolem => (1.4, 2.7),
            Self::Mooshroom => (0.9, 1.4),
            Self::Panda => (1.3, 1.25),
            Self::PolarBear => (1.4, 1.4),
            Self::Pufferfish => (0.7, 0.7),
            Self::Salmon => (0.7, 0.4),
            Self::Sniffer => (1.9, 1.75),
            Self::SnowGolem => (0.7, 1.9),
            Self::Tadpole => (0.4, 0.3),
            Self::TropicalFish => (0.5, 0.4),
            Self::Turtle => (1.2, 0.4),
        }
    }

    pub fn max_health(self) -> f32 {
        match self {
            Self::Squid | Self::GlowSquid | Self::Dolphin | Self::Frog | Self::Goat | Self::Bee | Self::Mooshroom => 10.0,
            Self::Cod | Self::Salmon | Self::TropicalFish | Self::Pufferfish => 3.0,
            Self::Axolotl => 14.0,
            Self::Turtle | Self::PolarBear => 30.0,
            Self::Tadpole => 6.0,
            Self::Camel => 32.0,
            Self::Sniffer => 14.0,
            Self::Armadillo => 12.0,
            Self::Panda | Self::Allay => 20.0,
            Self::Bat => 6.0,
            Self::IronGolem => 100.0,
            Self::SnowGolem => 4.0,
        }
    }

    pub fn is_fish(self) -> bool {
        matches!(self, Self::Cod | Self::Salmon | Self::TropicalFish | Self::Pufferfish)
    }

    /// Lives in water and is confined to it by the physics step.
    pub fn is_aquatic(self) -> bool {
        self.is_fish() || matches!(self, Self::Squid | Self::GlowSquid | Self::Dolphin | Self::Tadpole)
    }

    pub fn is_golem(self) -> bool {
        matches!(self, Self::IronGolem | Self::SnowGolem)
    }

    /// Mobs that never spawn naturally in the world (golems, tadpoles, allays...).
    pub fn spawns_naturally(self) -> bool {
        !matches!(self, Self::IronGolem | Self::SnowGolem | Self::Tadpole | Self::Allay)
    }

    /// Entity-metadata index of the "baby" flag for ageable kinds (index 16).
    pub fn has_baby_flag(self) -> bool {
        matches!(
            self,
            Self::Squid | Self::GlowSquid | Self::Dolphin | Self::Axolotl | Self::Turtle | Self::Frog
                | Self::Goat | Self::Bee | Self::Camel | Self::Sniffer | Self::Armadillo | Self::Panda
                | Self::PolarBear | Self::Mooshroom
        )
    }
}

// ---------------------------------------------------------------------------
// Spawn categories, caps and biome tables
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum SpawnCategory {
    Monster,
    Creature,
    Ambient,
    Axolotls,
    UndergroundWaterCreature,
    WaterCreature,
    WaterAmbient,
}

impl SpawnCategory {
    pub fn from_name(n: &str) -> Option<Self> {
        Some(match n {
            "monster" => Self::Monster,
            "creature" => Self::Creature,
            "ambient" => Self::Ambient,
            "axolotls" => Self::Axolotls,
            "underground_water_creature" => Self::UndergroundWaterCreature,
            "water_creature" => Self::WaterCreature,
            "water_ambient" => Self::WaterAmbient,
            _ => return None,
        })
    }

    /// Vanilla `MobCategory` max instances per 289 (17x17) spawnable chunks.
    pub fn base_cap(self) -> usize {
        match self {
            Self::Monster => 70,
            Self::Creature => 10,
            Self::Ambient => 15,
            Self::Axolotls | Self::UndergroundWaterCreature | Self::WaterCreature => 5,
            Self::WaterAmbient => 20,
        }
    }

    /// Cap scaled by the number of loaded spawnable chunks (`cap * chunks / 289`).
    pub fn cap(self, spawnable_chunks: usize) -> usize {
        self.base_cap() * spawnable_chunks / 289
    }

    pub fn is_water(self) -> bool {
        matches!(self, Self::Axolotls | Self::UndergroundWaterCreature | Self::WaterCreature | Self::WaterAmbient)
    }

    /// Category an entity belongs to for caps (None for golems etc., which are `misc`).
    pub fn of(kind: AquaKind) -> Option<Self> {
        Some(match kind {
            AquaKind::Squid | AquaKind::Dolphin => Self::WaterCreature,
            AquaKind::GlowSquid => Self::UndergroundWaterCreature,
            AquaKind::Cod | AquaKind::Salmon | AquaKind::TropicalFish | AquaKind::Pufferfish => Self::WaterAmbient,
            AquaKind::Axolotl => Self::Axolotls,
            AquaKind::Bat => Self::Ambient,
            AquaKind::Turtle | AquaKind::Frog | AquaKind::Goat | AquaKind::Bee | AquaKind::Camel
            | AquaKind::Sniffer | AquaKind::Armadillo | AquaKind::Panda | AquaKind::PolarBear
            | AquaKind::Mooshroom => Self::Creature,
            AquaKind::Tadpole | AquaKind::Allay | AquaKind::IronGolem | AquaKind::SnowGolem => return None,
        })
    }

    /// Whether another mob of this category may spawn given the current count.
    pub fn may_spawn(self, current: usize, spawnable_chunks: usize) -> bool {
        current < self.cap(spawnable_chunks)
    }
}

/// One biome spawner entry.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SpawnEntry {
    pub kind: AquaKind,
    pub weight: u32,
    pub min_count: u8,
    pub max_count: u8,
}

/// Spawner entries of `biome` (no namespace) for `category`.
pub fn spawn_entries(biome: &str, category: SpawnCategory) -> Vec<SpawnEntry> {
    AQUA_SPAWNS
        .iter()
        .filter(|(b, c, ..)| *b == biome && SpawnCategory::from_name(c) == Some(category))
        .filter_map(|(_, _, e, w, lo, hi)| {
            Some(SpawnEntry { kind: AquaKind::parse(e)?, weight: *w, min_count: *lo, max_count: *hi })
        })
        .collect()
}

/// Weighted pick among the entries; returns the kind and a group size.
pub fn pick_spawn(entries: &[SpawnEntry], rng: &mut impl Rng) -> Option<(AquaKind, u8)> {
    let total: u32 = entries.iter().map(|e| e.weight).sum();
    if total == 0 {
        return None;
    }
    let mut roll = rng.gen_range(0..total);
    for e in entries {
        if roll < e.weight {
            let n = if e.max_count > e.min_count { rng.gen_range(e.min_count..=e.max_count) } else { e.min_count };
            return Some((e.kind, n));
        }
        roll -= e.weight;
    }
    None
}

// ---------------------------------------------------------------------------
// Fish buckets
// ---------------------------------------------------------------------------

/// Bucket item for a capturable creature.
pub fn bucket_item(kind: AquaKind) -> Option<u32> {
    Some(match kind {
        AquaKind::Cod => ITEM_COD_BUCKET,
        AquaKind::Salmon => ITEM_SALMON_BUCKET,
        AquaKind::TropicalFish => ITEM_TROPICAL_FISH_BUCKET,
        AquaKind::Pufferfish => ITEM_PUFFERFISH_BUCKET,
        AquaKind::Axolotl => ITEM_AXOLOTL_BUCKET,
        AquaKind::Tadpole => ITEM_TADPOLE_BUCKET,
        _ => return None,
    })
}

pub fn kind_from_bucket(item: u32) -> Option<AquaKind> {
    [
        AquaKind::Cod, AquaKind::Salmon, AquaKind::TropicalFish, AquaKind::Pufferfish, AquaKind::Axolotl,
        AquaKind::Tadpole,
    ]
    .into_iter()
    .find(|k| bucket_item(*k) == Some(item))
}

/// Entity data stored in the bucket (`minecraft:bucket_entity_data`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BucketData {
    pub kind: AquaKind,
    /// Variant (tropical fish packed variant, axolotl variant, salmon size) or 0.
    pub variant: u32,
    pub health: f32,
}

/// Right-clicking a living fish with a water bucket. Returns the filled bucket item and its data.
pub fn capture(held_item: u32, kind: AquaKind, variant: u32, health: f32, alive: bool) -> Option<(u32, BucketData)> {
    if held_item != ITEM_WATER_BUCKET || !alive {
        return None;
    }
    Some((bucket_item(kind)?, BucketData { kind, variant, health }))
}

/// Using a filled bucket on water: the creature is released and the item becomes an empty bucket.
pub fn release(item: u32, data: Option<BucketData>) -> Option<(BucketData, u32)> {
    let kind = kind_from_bucket(item)?;
    let data = data.filter(|d| d.kind == kind).unwrap_or(BucketData { kind, variant: 0, health: kind.max_health() });
    Some((data, ITEM_BUCKET))
}

// ---------------------------------------------------------------------------
// Pufferfish
// ---------------------------------------------------------------------------

/// Puff state from the distance to the nearest enemy (player / hostile): metadata `puff_state`.
pub fn puff_target_state(nearest_enemy: Option<f64>) -> u8 {
    match nearest_enemy {
        Some(d) if d <= 1.5 => 2,
        Some(d) if d <= 2.5 => 1,
        _ => 0,
    }
}

/// Damage and poison duration (ticks) when a player touches a pufferfish.
pub fn puffer_touch(puff_state: u8) -> (f32, i32) {
    let s = puff_state.min(2) as i32;
    (1.0 + s as f32, 60 * s)
}

/// Dolphin's Grace duration (ticks) granted to a player swimming near dolphins.
pub const DOLPHINS_GRACE_TICKS: i32 = 100;

// ---------------------------------------------------------------------------
// Axolotl / tropical fish / salmon / frog variants
// ---------------------------------------------------------------------------

pub const AXOLOTL_VARIANTS: [&str; 5] = ["lucy", "wild", "gold", "cyan", "blue"];
pub const AXOLOTL_BLUE: u32 = 4;

/// Natural variant: blue is 1/1200, otherwise one of the four common colours.
pub fn axolotl_random_variant(rng: &mut impl Rng) -> u32 {
    if rng.gen_ratio(1, 1200) { AXOLOTL_BLUE } else { rng.gen_range(0..4) }
}

/// Bred variant: 1/1200 mutation to blue, else one parent's colour.
pub fn axolotl_child_variant(a: u32, b: u32, rng: &mut impl Rng) -> u32 {
    if rng.gen_ratio(1, 1200) { AXOLOTL_BLUE } else if rng.gen_bool(0.5) { a } else { b }
}

/// Plays dead when hurt and below half health (or 1/10 otherwise... vanilla uses a random chance).
pub fn axolotl_plays_dead(health: f32, rng: &mut impl Rng) -> bool {
    health < 7.0 || rng.gen_ratio(1, 10)
}

pub const PLAY_DEAD_TICKS: i32 = 200;

/// Mobs an axolotl hunts (the `axolotl_hunt_targets` tag + drowned/guardian excluded).
pub fn axolotl_prey(kind: AquaKind) -> bool {
    matches!(kind, AquaKind::Cod | AquaKind::Salmon | AquaKind::TropicalFish | AquaKind::Pufferfish | AquaKind::Tadpole)
}

/// Packed `type_variant` of a tropical fish: `pattern_id | body << 16 | pattern_color << 24`,
/// where `pattern_id = (large as u32) | (index << 8)`.
pub fn tropical_pack(large: bool, pattern: u8, body_color: u8, pattern_color: u8) -> u32 {
    ((large as u32) | ((pattern as u32) << 8)) | ((body_color as u32) << 16) | ((pattern_color as u32) << 24)
}

pub fn tropical_random(rng: &mut impl Rng) -> u32 {
    tropical_pack(rng.gen_bool(0.5), rng.gen_range(0..6), rng.gen_range(0..16), rng.gen_range(0..16))
}

/// Salmon size metadata (`type`): 0 small, 1 medium, 2 large. Vanilla weights 30/50/15 of 95.
pub fn salmon_random_size(rng: &mut impl Rng) -> u8 {
    let r = rng.gen_range(0..95);
    if r < 30 { 0 } else if r < 80 { 1 } else { 2 }
}

/// Frog variant registry index: temperate 0, warm 1, cold 2.
pub fn frog_variant_for_biome(biome: &str) -> u32 {
    if FROG_WARM_BIOMES.contains(&biome) {
        1
    } else if FROG_COLD_BIOMES.contains(&biome) {
        2
    } else {
        0
    }
}

/// Froglight item produced when a frog eats a magma cube, by frog variant.
pub fn froglight_for_variant(variant: u32) -> u32 {
    match variant {
        1 => ITEM_PEARLESCENT_FROGLIGHT,
        2 => ITEM_VERDANT_FROGLIGHT,
        _ => ITEM_OCHRE_FROGLIGHT,
    }
}

/// Frogs eat small slimes / magma cubes (size <= 2) and are the only legal tongue targets.
pub fn frog_can_eat(is_slime_like: bool, size: u8) -> bool {
    is_slime_like && size <= 2
}

/// Drops of a squid kind (ink sac 1-3, glow ink sac 1-3).
pub fn squid_drops(kind: AquaKind, rng: &mut impl Rng) -> Option<(u32, u8)> {
    let item = match kind {
        AquaKind::Squid => ITEM_INK_SAC,
        AquaKind::GlowSquid => ITEM_GLOW_INK_SAC,
        _ => return None,
    };
    Some((item, rng.gen_range(1..=3)))
}

// ---------------------------------------------------------------------------
// Turtle
// ---------------------------------------------------------------------------

/// Turtle egg block state: `eggs` 1..=4, `hatch` 0..=2 (property order eggs, hatch).
pub fn turtle_egg_state(eggs: u8, hatch: u8) -> u32 {
    BLOCK_TURTLE_EGG_MIN + (eggs.clamp(1, 4) as u32 - 1) * 3 + hatch.min(2) as u32
}

pub fn turtle_egg_props(state: u32) -> Option<(u8, u8)> {
    let off = state.checked_sub(BLOCK_TURTLE_EGG_MIN)?;
    (off < 12).then(|| ((off / 3) as u8 + 1, (off % 3) as u8))
}

/// Result of a turtle egg random tick.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EggTick {
    Nothing,
    /// New hatch stage (crack).
    Crack(u8),
    /// The egg block is removed and this many baby turtles spawn.
    Hatch(u8),
}

/// Vanilla `TurtleEggBlock.randomTick`: hatching progresses at dawn (time of day 0.65..0.69, i.e.
/// ticks 15600..16560 of the 24000 day... vanilla `getTimeOfDay`) or 1/500 otherwise, on sand only.
pub fn turtle_egg_random_tick(eggs: u8, hatch: u8, on_sand: bool, day_time: i64, rng: &mut impl Rng) -> EggTick {
    if !on_sand {
        return EggTick::Nothing;
    }
    let tod = (day_time.rem_euclid(24_000) as f64) / 24_000.0;
    let dawn = tod > 0.65 && tod < 0.69;
    if !(dawn || rng.gen_range(0..500) == 0) {
        return EggTick::Nothing;
    }
    if hatch < 2 { EggTick::Crack(hatch + 1) } else { EggTick::Hatch(eggs) }
}

/// Own-timer fallback: ticks an egg and returns the same outcomes without the random tick system.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TurtleEggTimer {
    pub eggs: u8,
    pub hatch: u8,
    pub ticks: u32,
}

/// Ticks per hatch stage for the standalone timer (about 500 random-tick-equivalents of 3 ticks/s).
pub const EGG_STAGE_TICKS: u32 = 2400;

impl TurtleEggTimer {
    pub fn new(eggs: u8) -> Self {
        Self { eggs, hatch: 0, ticks: 0 }
    }

    pub fn tick(&mut self, on_sand: bool) -> EggTick {
        if !on_sand {
            return EggTick::Nothing;
        }
        self.ticks += 1;
        if self.ticks < EGG_STAGE_TICKS {
            return EggTick::Nothing;
        }
        self.ticks = 0;
        if self.hatch < 2 {
            self.hatch += 1;
            EggTick::Crack(self.hatch)
        } else {
            EggTick::Hatch(self.eggs)
        }
    }
}

/// Baby turtle grows up: drops one scute.
pub fn turtle_grow_drop() -> (u32, u8) {
    (ITEM_TURTLE_SCUTE, 1)
}

/// Eggs laid per visit (1-4).
pub fn turtle_eggs_to_lay(rng: &mut impl Rng) -> u8 {
    rng.gen_range(1..=4)
}

/// Armadillo scute drop interval: 5 to 10 minutes of ticks.
pub fn armadillo_scute_delay(rng: &mut impl Rng) -> u32 {
    rng.gen_range(6000..=12000)
}

// ---------------------------------------------------------------------------
// Goat
// ---------------------------------------------------------------------------

pub const GOAT_REGULAR_HORNS: [&str; 4] = ["ponder_goat_horn", "sing_goat_horn", "seek_goat_horn", "feel_goat_horn"];
pub const GOAT_SCREAMING_HORNS: [&str; 4] = ["admire_goat_horn", "call_goat_horn", "yearn_goat_horn", "dream_goat_horn"];

/// 2% of goats are screaming.
pub fn goat_is_screaming(rng: &mut impl Rng) -> bool {
    rng.gen_bool(0.02)
}

pub fn goat_horn_instrument(screaming: bool, rng: &mut impl Rng) -> &'static str {
    let list = if screaming { &GOAT_SCREAMING_HORNS } else { &GOAT_REGULAR_HORNS };
    list[rng.gen_range(0..4)]
}

/// Ram attack damage (`ATTACK_DAMAGE` 2 * 2 on normal... vanilla: attack damage attribute * 1,
/// plus knockback strength 2.5 / 3.0).
pub fn goat_ram_damage(attack_damage_attr: f32) -> f32 {
    attack_damage_attr
}

/// Cooldown in ticks after a ram (30-60 s).
pub fn goat_ram_cooldown(rng: &mut impl Rng) -> u32 {
    rng.gen_range(600..=1200)
}

/// A ram hitting a block that `snaps_goat_horn` (natural overworld logs, stone, packed ice, iron /
/// coal / copper / emerald ore) drops a horn if the goat still has one. Returns
/// `Some(left_horn)` which horn was shed.
pub fn goat_ram_block(snaps_horn: bool, has_left: bool, has_right: bool, rng: &mut impl Rng) -> Option<bool> {
    if !snaps_horn {
        return None;
    }
    match (has_left, has_right) {
        (false, false) => None,
        (true, false) => Some(true),
        (false, true) => Some(false),
        (true, true) => Some(rng.gen_bool(0.5)),
    }
}

// ---------------------------------------------------------------------------
// Bees and hives
// ---------------------------------------------------------------------------

pub const HIVE_MAX_BEES: usize = 3;
pub const HIVE_MAX_HONEY: u8 = 5;

pub fn is_beehive_state(state: u32) -> bool {
    (BLOCK_BEEHIVE_MIN..BLOCK_BEEHIVE_MIN + 24).contains(&state)
}

pub fn is_bee_nest_state(state: u32) -> bool {
    (BLOCK_BEE_NEST_MIN..BLOCK_BEE_NEST_MIN + 24).contains(&state)
}

/// Honey level of a beehive/bee nest state (facing x 6 + honey_level).
pub fn hive_honey_level(state: u32) -> Option<u8> {
    let base = if is_beehive_state(state) {
        BLOCK_BEEHIVE_MIN
    } else if is_bee_nest_state(state) {
        BLOCK_BEE_NEST_MIN
    } else {
        return None;
    };
    Some(((state - base) % 6) as u8)
}

pub fn hive_state_with_honey(state: u32, honey: u8) -> Option<u32> {
    let base = if is_beehive_state(state) { BLOCK_BEEHIVE_MIN } else if is_bee_nest_state(state) { BLOCK_BEE_NEST_MIN } else { return None };
    let facing = (state - base) / 6;
    Some(base + facing * 6 + honey.min(HIVE_MAX_HONEY) as u32)
}

/// A bee stored in a hive block entity.
#[derive(Clone, Debug, PartialEq)]
pub struct HiveBee {
    pub ticks_in_hive: i32,
    pub min_ticks_in_hive: i32,
    pub has_nectar: bool,
}

impl HiveBee {
    /// A bee entering: 2400 minimum ticks with nectar, 600 without.
    pub fn enter(has_nectar: bool) -> Self {
        Self { ticks_in_hive: 0, min_ticks_in_hive: if has_nectar { 2400 } else { 600 }, has_nectar }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Hive {
    pub honey_level: u8,
    pub bees: Vec<HiveBee>,
}

/// A bee that left the hive.
#[derive(Clone, Debug, PartialEq)]
pub struct ExitedBee {
    pub had_nectar: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct HarvestResult {
    /// (item id, count) given to the player or dropped.
    pub drops: Vec<(u32, u8)>,
    pub honey_level: u8,
    /// Item consumed (glass bottle) when harvesting with a bottle.
    pub consumed: Option<(u32, u8)>,
    /// All bees in the hive become angry at the player unless a lit campfire is below.
    pub angry_bees: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BreakResult {
    /// Bees transferred out of the removed hive, either into the dropped hive or into the world.
    pub bees: Vec<HiveBee>,
    /// Bees released into the world become angry unless campfire smoke protects them.
    pub angry: bool,
    /// With Silk Touch the hive keeps its bees as block entity data.
    pub drops_hive_with_bees: bool,
}

impl Hive {
    pub fn is_full(&self) -> bool {
        self.bees.len() >= HIVE_MAX_BEES
    }

    pub fn try_enter(&mut self, has_nectar: bool) -> bool {
        if self.is_full() {
            return false;
        }
        self.bees.push(HiveBee::enter(has_nectar));
        true
    }

    /// Advances occupants; those past their minimum stay may leave (day, no rain, smoke-free).
    /// A bee leaving with nectar raises the honey level by one (by two with 1% chance).
    pub fn tick(&mut self, can_leave: bool, rng: &mut impl Rng) -> Vec<ExitedBee> {
        let mut out = Vec::new();
        let mut i = 0;
        while i < self.bees.len() {
            self.bees[i].ticks_in_hive += 1;
            let b = &self.bees[i];
            if can_leave && b.ticks_in_hive > b.min_ticks_in_hive {
                let b = self.bees.remove(i);
                if b.has_nectar && self.honey_level < HIVE_MAX_HONEY {
                    let add = if rng.gen_range(0..100) == 0 { 2 } else { 1 };
                    self.honey_level = (self.honey_level + add).min(HIVE_MAX_HONEY);
                }
                out.push(ExitedBee { had_nectar: b.has_nectar });
            } else {
                i += 1;
            }
        }
        out
    }

    /// Harvest with a glass bottle (honey bottle) or shears (3 honeycomb). Needs honey level 5.
    pub fn harvest(&mut self, tool: u32, campfire_below: bool) -> Option<HarvestResult> {
        if self.honey_level < HIVE_MAX_HONEY {
            return None;
        }
        let (drops, consumed) = match tool {
            ITEM_SHEARS => (vec![(ITEM_HONEYCOMB, 3)], None),
            ITEM_GLASS_BOTTLE => (vec![(ITEM_HONEY_BOTTLE, 1)], Some((ITEM_GLASS_BOTTLE, 1))),
            _ => return None,
        };
        self.honey_level = 0;
        Some(HarvestResult { drops, honey_level: 0, consumed, angry_bees: !campfire_below && !self.bees.is_empty() })
    }

    /// Breaking the hive block.
    pub fn on_break(&mut self, silk_touch: bool, campfire_below: bool) -> BreakResult {
        let bees = std::mem::take(&mut self.bees);
        let drops_hive_with_bees = silk_touch;
        let angry = !silk_touch && !campfire_below && !bees.is_empty();
        BreakResult { bees, angry, drops_hive_with_bees }
    }
}

/// Pollination: a bee that spent time on a flower gets nectar; also grows a crop one stage.
pub const POLLINATE_TICKS: u32 = 400;

/// Extra crop growth when a bee with nectar visits (vanilla `Bee.pollinate` -> `age + 1` roughly).
pub fn bee_crop_growth_boost(age: u8, max_age: u8) -> u8 {
    (age + 1).min(max_age)
}

// ---------------------------------------------------------------------------
// Mooshroom
// ---------------------------------------------------------------------------

/// Mooshroom `type` metadata: 0 red, 1 brown.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MooshroomType {
    Red,
    Brown,
}

impl MooshroomType {
    pub fn id(self) -> u8 {
        match self { Self::Red => 0, Self::Brown => 1 }
    }

    pub fn mushroom_item(self) -> u32 {
        match self { Self::Red => ITEM_RED_MUSHROOM, Self::Brown => ITEM_BROWN_MUSHROOM }
    }
}

/// Shearing: becomes a cow and drops five mushrooms.
pub fn mooshroom_shear(t: MooshroomType) -> (u32, u8) {
    (t.mushroom_item(), 5)
}

/// Bowl on a mooshroom gives mushroom stew.
pub fn mooshroom_bowl() -> u32 {
    ITEM_MUSHROOM_STEW
}

/// Lightning turns red into brown and back.
pub fn mooshroom_struck(t: MooshroomType) -> MooshroomType {
    match t { MooshroomType::Red => MooshroomType::Brown, MooshroomType::Brown => MooshroomType::Red }
}

// ---------------------------------------------------------------------------
// Golems
// ---------------------------------------------------------------------------

fn is_pumpkin_head(state: u32) -> bool {
    (BLOCK_CARVED_PUMPKIN_MIN..=BLOCK_JACK_O_LANTERN_MAX).contains(&state)
}

/// A recognised golem build.
#[derive(Clone, Debug, PartialEq)]
pub struct GolemBuild {
    pub kind: AquaKind,
    /// Blocks to clear (the whole pattern).
    pub clear: Vec<[i32; 3]>,
    /// Feet position of the new golem (block coordinates).
    pub spawn: [i32; 3],
}

/// Detects a golem completed by placing a pumpkin head (or iron/snow block) at `placed`.
/// `state_at` returns block state ids.
pub fn detect_golem(state_at: &dyn Fn(i32, i32, i32) -> u32, placed: [i32; 3]) -> Option<GolemBuild> {
    let [px, py, pz] = placed;
    // Candidate head positions: the placed block itself, or any of the 3-wide pattern around it.
    let mut heads = vec![placed];
    for dx in -1..=1 {
        for dy in 0..=3 {
            for dz in -1..=1 {
                heads.push([px + dx, py + dy, pz + dz]);
            }
        }
    }
    for h in heads {
        if !is_pumpkin_head(state_at(h[0], h[1], h[2])) {
            continue;
        }
        if let Some(b) = detect_snow(state_at, h).or_else(|| detect_iron(state_at, h)) {
            if b.clear.contains(&placed) {
                return Some(b);
            }
        }
    }
    None
}

fn detect_snow(state_at: &dyn Fn(i32, i32, i32) -> u32, h: [i32; 3]) -> Option<GolemBuild> {
    let (x, y, z) = (h[0], h[1], h[2]);
    (state_at(x, y - 1, z) == BLOCK_SNOW_BLOCK && state_at(x, y - 2, z) == BLOCK_SNOW_BLOCK).then(|| GolemBuild {
        kind: AquaKind::SnowGolem,
        clear: vec![[x, y, z], [x, y - 1, z], [x, y - 2, z]],
        spawn: [x, y - 2, z],
    })
}

/// T shape: pumpkin on top, three iron blocks across below it, one iron block below the middle.
fn detect_iron(state_at: &dyn Fn(i32, i32, i32) -> u32, h: [i32; 3]) -> Option<GolemBuild> {
    let (x, y, z) = (h[0], h[1], h[2]);
    let iron = |a: i32, b: i32, c: i32| state_at(a, b, c) == BLOCK_IRON_BLOCK;
    if !(iron(x, y - 1, z) && iron(x, y - 2, z)) {
        return None;
    }
    for (dx, dz) in [(1, 0), (0, 1)] {
        if iron(x - dx, y - 1, z - dz) && iron(x + dx, y - 1, z + dz) {
            return Some(GolemBuild {
                kind: AquaKind::IronGolem,
                clear: vec![
                    [x, y, z],
                    [x, y - 1, z],
                    [x - dx, y - 1, z - dz],
                    [x + dx, y - 1, z + dz],
                    [x, y - 2, z],
                ],
                spawn: [x, y - 2, z],
            });
        }
    }
    None
}

/// Village rule (simplified): one iron golem per village once it has at least 10 villagers.
pub fn village_needs_golem(villagers: usize, golems: usize) -> bool {
    villagers >= 10 && golems == 0
}

/// Iron golem melee damage: `7 / 2 + rand(0..7)`.
pub fn iron_golem_damage(rng: &mut impl Rng) -> f32 {
    3.5 + rng.gen_range(0..7) as f32
}

/// Repairing with an iron ingot heals 25 and consumes the ingot.
pub fn iron_golem_repair(item: u32, health: f32) -> Option<f32> {
    (item == ITEM_IRON_INGOT && health < AquaKind::IronGolem.max_health())
        .then(|| (health + 25.0).min(AquaKind::IronGolem.max_health()))
}

/// Snowball damage: 3 against blazes, else 0 (knockback only).
pub fn snow_golem_snowball_damage(target_is_blaze: bool) -> f32 {
    if target_is_blaze { 3.0 } else { 0.0 }
}

/// Snow golems leave a snow layer where the biome is cold enough (< 0.8) and hurt in hot ones.
pub fn snow_trail_allowed(biome_temperature: f32) -> bool {
    biome_temperature < 0.8
}

pub fn snow_golem_melts(biome_temperature: f32) -> bool {
    biome_temperature > 1.0
}

/// Shearing a snow golem removes the pumpkin and drops a carved pumpkin.
pub fn snow_golem_shear(has_pumpkin: bool) -> Option<(u32, u8)> {
    has_pumpkin.then_some((ITEM_CARVED_PUMPKIN, 1))
}

// ---------------------------------------------------------------------------
// Misc
// ---------------------------------------------------------------------------

/// Polar bears are neutral but attack when a cub is nearby (within 8 blocks) and a player is close.
pub fn polar_bear_hostile(cub_nearby: bool, baby: bool) -> bool {
    cub_nearby && !baby
}

/// Dolphin follows players on boats / swimming within this range.
pub const DOLPHIN_FOLLOW_RANGE: f64 = 16.0;

#[cfg(test)]
mod tests {
    use super::*;
    use rand::{rngs::StdRng, SeedableRng};

    fn rng() -> StdRng {
        StdRng::seed_from_u64(7)
    }

    #[test]
    fn ids_match_entities_json() {
        assert_eq!(AquaKind::Squid.type_id(), 127);
        assert_eq!(AquaKind::IronGolem.type_id(), 70);
        assert_eq!(AquaKind::TropicalFish.type_id(), 136);
        for k in AquaKind::ALL {
            assert_eq!(AquaKind::from_type_id(k.type_id()), Some(*k));
            assert_eq!(AquaKind::parse(&format!("minecraft:{}", k.name())), Some(*k));
        }
    }

    #[test]
    fn fish_bucket_capture_and_release() {
        let (item, data) = capture(ITEM_WATER_BUCKET, AquaKind::TropicalFish, 0x01_02_0101, 3.0, true).unwrap();
        assert_eq!(item, ITEM_TROPICAL_FISH_BUCKET);
        assert!(capture(ITEM_BUCKET, AquaKind::Cod, 0, 3.0, true).is_none());
        assert!(capture(ITEM_WATER_BUCKET, AquaKind::Squid, 0, 10.0, true).is_none());
        assert!(capture(ITEM_WATER_BUCKET, AquaKind::Cod, 0, 3.0, false).is_none());
        let (back, empty) = release(item, Some(data)).unwrap();
        assert_eq!(back.variant, 0x01_02_0101);
        assert_eq!(empty, ITEM_BUCKET);
        assert_eq!(kind_from_bucket(ITEM_AXOLOTL_BUCKET), Some(AquaKind::Axolotl));
    }

    #[test]
    fn pufferfish_poison() {
        assert_eq!(puff_target_state(None), 0);
        assert_eq!(puff_target_state(Some(1.0)), 2);
        assert_eq!(puffer_touch(0), (1.0, 0));
        assert_eq!(puffer_touch(1), (2.0, 60));
        assert_eq!(puffer_touch(2), (3.0, 120));
    }

    #[test]
    fn axolotl_variants() {
        let mut r = rng();
        let mut seen = [false; 5];
        for _ in 0..20000 {
            seen[axolotl_random_variant(&mut r) as usize] = true;
        }
        assert!(seen[..4].iter().all(|s| *s));
        assert!(seen[4], "blue should appear in 20000 rolls");
        assert!(axolotl_child_variant(1, 2, &mut r) <= 4);
        assert!(axolotl_prey(AquaKind::Cod) && !axolotl_prey(AquaKind::Squid));
    }

    #[test]
    fn tropical_variant_packing() {
        assert_eq!(tropical_pack(true, 3, 5, 9), 1 | (3 << 8) | (5 << 16) | (9 << 24));
        assert_eq!(frog_variant_for_biome("desert"), 1);
        assert_eq!(frog_variant_for_biome("snowy_plains"), 2);
        assert_eq!(frog_variant_for_biome("plains"), 0);
        assert_eq!(froglight_for_variant(2), ITEM_VERDANT_FROGLIGHT);
    }

    #[test]
    fn turtle_egg_hatching() {
        assert_eq!(turtle_egg_props(turtle_egg_state(3, 2)), Some((3, 2)));
        assert_eq!(turtle_egg_state(1, 0), 14888);
        assert_eq!(turtle_egg_state(4, 2), 14899);
        // Own timer: crack, crack, hatch.
        let mut t = TurtleEggTimer::new(2);
        let mut events = Vec::new();
        for _ in 0..EGG_STAGE_TICKS * 3 {
            match t.tick(true) {
                EggTick::Nothing => {}
                e => events.push(e),
            }
        }
        assert_eq!(events, vec![EggTick::Crack(1), EggTick::Crack(2), EggTick::Hatch(2)]);
        let mut off = TurtleEggTimer::new(1);
        assert!((0..5000).all(|_| off.tick(false) == EggTick::Nothing));
        // Dawn always progresses; not on sand never.
        let mut r = rng();
        assert_eq!(turtle_egg_random_tick(2, 0, true, 16_000, &mut r), EggTick::Crack(1));
        assert_eq!(turtle_egg_random_tick(2, 2, true, 16_000, &mut r), EggTick::Hatch(2));
        assert_eq!(turtle_egg_random_tick(2, 0, false, 16_000, &mut r), EggTick::Nothing);
        assert_eq!(turtle_grow_drop(), (ITEM_TURTLE_SCUTE, 1));
    }

    #[test]
    fn goat_ram_drops_horn() {
        let mut r = rng();
        assert_eq!(goat_ram_block(true, true, false, &mut r), Some(true));
        assert_eq!(goat_ram_block(true, false, true, &mut r), Some(false));
        assert_eq!(goat_ram_block(true, false, false, &mut r), None);
        assert_eq!(goat_ram_block(false, true, true, &mut r), None);
        assert!(GOAT_SCREAMING_HORNS.contains(&goat_horn_instrument(true, &mut r)));
        assert!(GOAT_REGULAR_HORNS.contains(&goat_horn_instrument(false, &mut r)));
        assert!(goat_ram_cooldown(&mut r) >= 600);
    }

    #[test]
    fn beehive_honey_and_harvest() {
        assert_eq!(hive_honey_level(BLOCK_BEEHIVE_MIN + 6 * 2 + 3), Some(3));
        assert_eq!(hive_state_with_honey(BLOCK_BEEHIVE_MIN + 6 * 2 + 3, 5), Some(BLOCK_BEEHIVE_MIN + 6 * 2 + 5));
        assert_eq!(hive_honey_level(1), None);
        let mut r = rng();
        let mut hive = Hive::default();
        assert!(hive.try_enter(true) && hive.try_enter(true) && hive.try_enter(false) && !hive.try_enter(true));
        // Nobody leaves before the minimum stay, and not when it cannot leave.
        assert!(hive.tick(true, &mut r).is_empty());
        let mut exited = 0;
        for _ in 0..2500 {
            exited += hive.tick(true, &mut r).len();
        }
        assert_eq!(exited, 3);
        assert!(hive.honey_level >= 2, "two nectar bees add honey");
        hive.honey_level = 5;
        hive.bees.push(HiveBee::enter(false));
        assert!(hive.harvest(ITEM_BEEHIVE, false).is_none());
        let res = hive.clone().harvest(ITEM_GLASS_BOTTLE, false).unwrap();
        assert_eq!(res.drops, vec![(ITEM_HONEY_BOTTLE, 1)]);
        assert!(res.angry_bees);
        let res = hive.harvest(ITEM_SHEARS, true).unwrap();
        assert_eq!(res.drops, vec![(ITEM_HONEYCOMB, 3)]);
        assert!(!res.angry_bees);
        assert_eq!(hive.honey_level, 0);
        assert!(hive.harvest(ITEM_SHEARS, true).is_none());
        let mut h2 = Hive { honey_level: 0, bees: vec![HiveBee::enter(false)] };
        let silk_break = h2.on_break(true, false);
        assert!(silk_break.drops_hive_with_bees);
        assert_eq!(silk_break.bees.len(), 1);
        assert!(h2.bees.is_empty());
        let mut h3 = Hive { honey_level: 0, bees: vec![HiveBee::enter(false)] };
        let ordinary_break = h3.on_break(false, false);
        assert_eq!(ordinary_break.bees.len(), 1);
        assert!(ordinary_break.angry);
        assert!(h3.bees.is_empty());
        let mut smoke_hive = Hive { honey_level: 0, bees: vec![HiveBee::enter(true)] };
        let smoke_break = smoke_hive.on_break(false, true);
        assert_eq!(smoke_break.bees.len(), 1);
        assert!(!smoke_break.angry);
        assert!(smoke_hive.bees.is_empty());
    }

    fn world(blocks: &[([i32; 3], u32)]) -> impl Fn(i32, i32, i32) -> u32 + '_ {
        move |x, y, z| blocks.iter().find(|(p, _)| *p == [x, y, z]).map_or(0, |(_, s)| *s)
    }

    #[test]
    fn iron_golem_t_shape() {
        let pumpkin = BLOCK_CARVED_PUMPKIN_MIN;
        let blocks = [
            ([0, 12, 0], pumpkin),
            ([0, 11, 0], BLOCK_IRON_BLOCK),
            ([-1, 11, 0], BLOCK_IRON_BLOCK),
            ([1, 11, 0], BLOCK_IRON_BLOCK),
            ([0, 10, 0], BLOCK_IRON_BLOCK),
        ];
        let b = detect_golem(&world(&blocks), [0, 12, 0]).unwrap();
        assert_eq!(b.kind, AquaKind::IronGolem);
        assert_eq!(b.clear.len(), 5);
        assert_eq!(b.spawn, [0, 10, 0]);
        // Placing the last iron block also completes it.
        assert!(detect_golem(&world(&blocks), [1, 11, 0]).is_some());
        // Z-oriented arms work too.
        let z_blocks = [
            ([5, 12, 5], pumpkin),
            ([5, 11, 5], BLOCK_IRON_BLOCK),
            ([5, 11, 4], BLOCK_IRON_BLOCK),
            ([5, 11, 6], BLOCK_IRON_BLOCK),
            ([5, 10, 5], BLOCK_IRON_BLOCK),
        ];
        assert_eq!(detect_golem(&world(&z_blocks), [5, 12, 5]).unwrap().kind, AquaKind::IronGolem);
        // Missing leg: no golem.
        assert!(detect_golem(&world(&blocks[..4]), [0, 12, 0]).is_none());
        assert!(village_needs_golem(10, 0) && !village_needs_golem(9, 0) && !village_needs_golem(12, 1));
        assert_eq!(iron_golem_repair(ITEM_IRON_INGOT, 90.0), Some(100.0));
        assert_eq!(iron_golem_repair(ITEM_IRON_INGOT, 100.0), None);
    }

    #[test]
    fn snow_golem_build_and_shear() {
        let blocks = [
            ([2, 5, 2], BLOCK_CARVED_PUMPKIN_MIN + 2),
            ([2, 4, 2], BLOCK_SNOW_BLOCK),
            ([2, 3, 2], BLOCK_SNOW_BLOCK),
        ];
        let b = detect_golem(&world(&blocks), [2, 5, 2]).unwrap();
        assert_eq!(b.kind, AquaKind::SnowGolem);
        assert_eq!(b.spawn, [2, 3, 2]);
        assert!(detect_golem(&world(&blocks[..2]), [2, 5, 2]).is_none());
        assert_eq!(snow_golem_shear(true), Some((ITEM_CARVED_PUMPKIN, 1)));
        assert_eq!(snow_golem_shear(false), None);
        assert!(snow_trail_allowed(0.5) && !snow_trail_allowed(1.0) && snow_golem_melts(2.0));
        assert_eq!(snow_golem_snowball_damage(true), 3.0);
    }

    #[test]
    fn spawn_caps_and_tables() {
        assert_eq!(SpawnCategory::WaterAmbient.cap(289), 20);
        assert_eq!(SpawnCategory::WaterCreature.cap(289), 5);
        assert_eq!(SpawnCategory::Ambient.cap(289), 15);
        assert_eq!(SpawnCategory::Axolotls.cap(289), 5);
        assert_eq!(SpawnCategory::UndergroundWaterCreature.cap(289), 5);
        assert!(SpawnCategory::WaterCreature.may_spawn(4, 289) && !SpawnCategory::WaterCreature.may_spawn(5, 289));
        let ocean = spawn_entries("ocean", SpawnCategory::WaterCreature);
        assert!(ocean.iter().any(|e| e.kind == AquaKind::Squid));
        assert!(ocean.iter().any(|e| e.kind == AquaKind::Dolphin));
        let (k, n) = pick_spawn(&ocean, &mut rng()).unwrap();
        assert!(ocean.iter().any(|e| e.kind == k && n >= e.min_count && n <= e.max_count));
        assert!(spawn_entries("lush_caves", SpawnCategory::Axolotls).iter().any(|e| e.kind == AquaKind::Axolotl));
        assert!(spawn_entries("desert", SpawnCategory::Ambient).iter().any(|e| e.kind == AquaKind::Bat));
        assert_eq!(SpawnCategory::of(AquaKind::GlowSquid), Some(SpawnCategory::UndergroundWaterCreature));
        assert_eq!(SpawnCategory::of(AquaKind::Pufferfish), Some(SpawnCategory::WaterAmbient));
    }

    #[test]
    fn misc_rules() {
        assert_eq!(mooshroom_shear(MooshroomType::Brown), (ITEM_BROWN_MUSHROOM, 5));
        assert_eq!(mooshroom_struck(MooshroomType::Red), MooshroomType::Brown);
        let mut r = rng();
        let (item, n) = squid_drops(AquaKind::GlowSquid, &mut r).unwrap();
        assert_eq!(item, ITEM_GLOW_INK_SAC);
        assert!((1..=3).contains(&n));
        assert!(frog_can_eat(true, 2) && !frog_can_eat(true, 4));
        assert_eq!(bee_crop_growth_boost(6, 7), 7);
        assert_eq!(bee_crop_growth_boost(7, 7), 7);
    }
}
