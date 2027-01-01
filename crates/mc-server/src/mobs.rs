//! Basic passive and hostile mobs: definitions, metadata, simple AI, natural
//! spawning/despawning, creeper explosions, and death loot.
//!
//! Entity type ids, hitbox widths/heights, and metadata indexes are verified
//! against PrismarineJS/minecraft-data `pc/1.21.11` (`entities.json`,
//! `items.json`, `protocol.json`, protocol 774).
//!
//! Note: skeletons currently use a melee-only fallback (no arrow projectiles).

use mc_protocol::{codec::PacketWriter, play};
use rand::Rng;

use crate::{
    blocks,
    combat::{Attacker, DamageSource, Knockback},
    inventory::ItemStack,
    nether_mobs,
    players::{Packet, PlayerCommand, PlayerRegistry, PlayerSnapshot},
    terrain,
    world::{Dimension, World},
    game_state::Difficulty,
};

// ---------------------------------------------------------------------------
// Constants (verified against 1.21.11 entities.json / items.json / protocol.json)
// ---------------------------------------------------------------------------

pub const ENTITY_TYPE_CHICKEN: i32 = 26;
pub const ENTITY_TYPE_COW: i32 = 30;
pub const ENTITY_TYPE_CREEPER: i32 = 32;
pub const ENTITY_TYPE_PIG: i32 = 100;
pub const ENTITY_TYPE_SHEEP: i32 = 111;
pub const ENTITY_TYPE_SKELETON: i32 = 115;
pub const ENTITY_TYPE_SPIDER: i32 = 124;
/// Entity type id of `minecraft:villager` (entities.json, 1.21.11).
pub const ENTITY_TYPE_VILLAGER: i32 = 139;
pub const ENTITY_TYPE_ZOMBIE: i32 = 150;

/// `LivingEntity` health metadata index (serializer 3 = float).
pub const META_LIVING_HEALTH: u8 = 9;
/// `Creeper` swell direction metadata index (serializer 1 = varint: -1 idle, 1 fusing).
pub const META_CREEPER_SWELL_DIR: u8 = 16;
/// `Sheep` wool byte metadata index (serializer 0 = byte: color 0..15 | sheared 0x10).
pub const META_SHEEP_WOOL: u8 = 17;

pub const SERIALIZER_BYTE: i32 = 0;
pub const SERIALIZER_INT: i32 = 1;
pub const SERIALIZER_FLOAT: i32 = 3;

// Item ids from 1.21.11 items.json.
pub const ITEM_WHITE_WOOL: u32 = 213;
pub const ITEM_ARROW: u32 = 895;
pub const ITEM_STRING: u32 = 948;
pub const ITEM_FEATHER: u32 = 949;
pub const ITEM_GUNPOWDER: u32 = 950;
pub const ITEM_PORKCHOP: u32 = 983;
pub const ITEM_LEATHER: u32 = 1017;
pub const ITEM_BONE: u32 = 1083;
pub const ITEM_BEEF: u32 = 1110;
pub const ITEM_CHICKEN: u32 = 1112;
pub const ITEM_ROTTEN_FLESH: u32 = 1114;
pub const ITEM_MUTTON: u32 = 1264;

pub const PASSIVE_CAP_PER_PLAYER: usize = 10;
pub const HOSTILE_CAP_PER_PLAYER: usize = 15;
pub const PASSIVE_MIN_SPAWN_DIST: f64 = 16.0;
pub const PASSIVE_MAX_SPAWN_DIST: f64 = 48.0;
pub const HOSTILE_MIN_SPAWN_DIST: f64 = 24.0;
pub const HOSTILE_MAX_SPAWN_DIST: f64 = 64.0;
pub const HOSTILE_DESPAWN_RANGE: f64 = 128.0;

pub const AGGRO_RANGE: f64 = 16.0;
pub const ATTACK_COOLDOWN_TICKS: u16 = 20;
pub const SKELETON_RANGE: f64 = 15.0;
pub const SKELETON_MIN_DIST: f64 = 6.0;
pub const SKELETON_MAX_DIST: f64 = 10.0;
pub const SKELETON_COOLDOWN_MIN: u16 = 20;
pub const SKELETON_COOLDOWN_MAX: u16 = 40;
pub const SKELETON_ARROW_SPEED: f64 = 1.6;
pub const PANIC_DURATION_TICKS: u16 = 100;
pub const DEATH_REMOVE_TICKS: u8 = 20;

pub const CREEPER_FUSE_START_RANGE: f64 = 3.0;
pub const CREEPER_FUSE_CANCEL_RANGE: f64 = 7.0;
pub const CREEPER_FUSE_TICKS: u8 = 30;
pub const CREEPER_EXPLOSION_RADIUS: f32 = 3.0;

/// Living entity gravity (blocks/tick^2) for mobs.
pub const MOB_GRAVITY: f64 = 0.08;
pub const MOB_DRAG: f64 = 0.98;
pub const MOB_GROUND_FRICTION: f64 = 0.6;

/// Night window for hostile spawning (ticks within 0..24000).
pub const NIGHT_START: i64 = 13_000;
pub const NIGHT_END: i64 = 23_000;

const PASSIVE_SPAWN_INTERVAL: u64 = 200;
const HOSTILE_SPAWN_INTERVAL: u64 = 20;

// ---------------------------------------------------------------------------
// Mob kind definitions
// ---------------------------------------------------------------------------

/// Pattern matching every animal kind owned by `animals` (wave 9 B).
macro_rules! animal_kinds {
    () => {
        MobKind::Rabbit
            | MobKind::Wolf
            | MobKind::Cat
            | MobKind::Ocelot
            | MobKind::Parrot
            | MobKind::Fox
            | MobKind::Horse
            | MobKind::Donkey
            | MobKind::Mule
            | MobKind::Llama
            | MobKind::TraderLlama
            | MobKind::SkeletonHorse
            | MobKind::ZombieHorse
            | MobKind::Camel
            | MobKind::Strider
    };
}
pub(crate) use animal_kinds;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum MobKind {
    Cod,
    Cow,
    Pig,
    Sheep,
    Chicken,
    Zombie,
    Skeleton,
    Creeper,
    Spider,
    // Nether mobs (see `nether_mobs`).
    ZombifiedPiglin,
    Ghast,
    Blaze,
    MagmaCube,
    WitherSkeleton,
    Piglin,
    Hoglin,
    Villager,
    // End mobs (see `end_mobs`).
    Enderman,
    // Stronghold / ocean monument mobs (see `sea_mobs`).
    Silverfish,
    Guardian,
    ElderGuardian,
    // Swamp hut / woodland mansion mobs (see `illager_mobs`).
    Witch,
    Vindicator,
    Evoker,
    // Shared animals (see `animals`).
    Rabbit,
    Wolf,
    Cat,
    Ocelot,
    Parrot,
    Fox,
    Horse,
    Donkey,
    Mule,
    Llama,
    TraderLlama,
    SkeletonHorse,
    ZombieHorse,
    Camel,
    Strider,
}

impl MobKind {
    pub const ALL: &'static [MobKind] = &[
        MobKind::Cod,
        MobKind::Cow,
        MobKind::Pig,
        MobKind::Sheep,
        MobKind::Chicken,
        MobKind::Zombie,
        MobKind::Skeleton,
        MobKind::Creeper,
        MobKind::Spider,
        MobKind::ZombifiedPiglin,
        MobKind::Ghast,
        MobKind::Blaze,
        MobKind::MagmaCube,
        MobKind::WitherSkeleton,
        MobKind::Piglin,
        MobKind::Hoglin,
        MobKind::Villager,
        MobKind::Enderman,
        MobKind::Silverfish,
        MobKind::Guardian,
        MobKind::ElderGuardian,
        MobKind::Witch,
        MobKind::Vindicator,
        MobKind::Evoker,
        MobKind::Rabbit,
        MobKind::Wolf,
        MobKind::Cat,
        MobKind::Ocelot,
        MobKind::Parrot,
        MobKind::Fox,
        MobKind::Horse,
        MobKind::Donkey,
        MobKind::Mule,
        MobKind::Llama,
        MobKind::TraderLlama,
        MobKind::SkeletonHorse,
        MobKind::ZombieHorse,
        MobKind::Camel,
        MobKind::Strider,
    ];

    pub const PASSIVE: &'static [MobKind] = &[
        MobKind::Cow,
        MobKind::Pig,
        MobKind::Sheep,
        MobKind::Chicken,
    ];

    pub const HOSTILE: &'static [MobKind] = &[
        MobKind::Zombie,
        MobKind::Skeleton,
        MobKind::Creeper,
        MobKind::Spider,
    ];

    /// Parses a mob identifier (`cow`, `minecraft:cow`, case-insensitive).
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim().to_ascii_lowercase();
        let name = trimmed.strip_prefix("minecraft:").unwrap_or(&trimmed);
        match name {
            "cod" => Some(Self::Cod),
            "cow" => Some(Self::Cow),
            "pig" => Some(Self::Pig),
            "sheep" => Some(Self::Sheep),
            "chicken" => Some(Self::Chicken),
            "zombie" => Some(Self::Zombie),
            "skeleton" => Some(Self::Skeleton),
            "creeper" => Some(Self::Creeper),
            "spider" => Some(Self::Spider),
            "zombified_piglin" => Some(Self::ZombifiedPiglin),
            "ghast" => Some(Self::Ghast),
            "blaze" => Some(Self::Blaze),
            "magma_cube" => Some(Self::MagmaCube),
            "wither_skeleton" => Some(Self::WitherSkeleton),
            "piglin" => Some(Self::Piglin),
            "hoglin" => Some(Self::Hoglin),
            "villager" => Some(Self::Villager),
            "enderman" => Some(Self::Enderman),
            "silverfish" => Some(Self::Silverfish),
            "guardian" => Some(Self::Guardian),
            "elder_guardian" => Some(Self::ElderGuardian),
            "witch" => Some(Self::Witch),
            "vindicator" => Some(Self::Vindicator),
            "evoker" => Some(Self::Evoker),
            "rabbit" => Some(Self::Rabbit),
            "wolf" => Some(Self::Wolf),
            "cat" => Some(Self::Cat),
            "ocelot" => Some(Self::Ocelot),
            "parrot" => Some(Self::Parrot),
            "fox" => Some(Self::Fox),
            "horse" => Some(Self::Horse),
            "donkey" => Some(Self::Donkey),
            "mule" => Some(Self::Mule),
            "llama" => Some(Self::Llama),
            "trader_llama" => Some(Self::TraderLlama),
            "skeleton_horse" => Some(Self::SkeletonHorse),
            "zombie_horse" => Some(Self::ZombieHorse),
            "camel" => Some(Self::Camel),
            "strider" => Some(Self::Strider),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Cod => "cod",
            Self::Cow => "cow",
            Self::Pig => "pig",
            Self::Sheep => "sheep",
            Self::Chicken => "chicken",
            Self::Zombie => "zombie",
            Self::Skeleton => "skeleton",
            Self::Creeper => "creeper",
            Self::Spider => "spider",
            Self::ZombifiedPiglin => "zombified_piglin",
            Self::Ghast => "ghast",
            Self::Blaze => "blaze",
            Self::MagmaCube => "magma_cube",
            Self::WitherSkeleton => "wither_skeleton",
            Self::Piglin => "piglin",
            Self::Hoglin => "hoglin",
            Self::Villager => "villager",
            Self::Enderman => "enderman",
            Self::Silverfish => "silverfish",
            Self::Guardian => "guardian",
            Self::ElderGuardian => "elder_guardian",
            Self::Witch => "witch",
            Self::Vindicator => "vindicator",
            Self::Evoker => "evoker",
            k @ animal_kinds!() => crate::animals::name(k),
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Cod => "Cod",
            Self::Cow => "Cow",
            Self::Pig => "Pig",
            Self::Sheep => "Sheep",
            Self::Chicken => "Chicken",
            Self::Zombie => "Zombie",
            Self::Skeleton => "Skeleton",
            Self::Creeper => "Creeper",
            Self::Spider => "Spider",
            Self::ZombifiedPiglin => "Zombified Piglin",
            Self::Ghast => "Ghast",
            Self::Blaze => "Blaze",
            Self::MagmaCube => "Magma Cube",
            Self::WitherSkeleton => "Wither Skeleton",
            Self::Piglin => "Piglin",
            Self::Hoglin => "Hoglin",
            Self::Villager => "Villager",
            Self::Enderman => "Enderman",
            Self::Silverfish => "Silverfish",
            Self::Guardian => "Guardian",
            Self::ElderGuardian => "Elder Guardian",
            Self::Witch => "Witch",
            Self::Vindicator => "Vindicator",
            Self::Evoker => "Evoker",
            k @ animal_kinds!() => crate::animals::display_name(k),
        }
    }

    pub fn type_id(self) -> i32 {
        match self {
            Self::Cod => crate::aqua_mobs::AquaKind::Cod.type_id(),
            Self::Cow => ENTITY_TYPE_COW,
            Self::Pig => ENTITY_TYPE_PIG,
            Self::Sheep => ENTITY_TYPE_SHEEP,
            Self::Chicken => ENTITY_TYPE_CHICKEN,
            Self::Zombie => ENTITY_TYPE_ZOMBIE,
            Self::Skeleton => ENTITY_TYPE_SKELETON,
            Self::Creeper => ENTITY_TYPE_CREEPER,
            Self::Spider => ENTITY_TYPE_SPIDER,
            Self::ZombifiedPiglin => nether_mobs::ENTITY_TYPE_ZOMBIFIED_PIGLIN,
            Self::Ghast => nether_mobs::ENTITY_TYPE_GHAST,
            Self::Blaze => nether_mobs::ENTITY_TYPE_BLAZE,
            Self::MagmaCube => nether_mobs::ENTITY_TYPE_MAGMA_CUBE,
            Self::WitherSkeleton => nether_mobs::ENTITY_TYPE_WITHER_SKELETON,
            Self::Piglin => nether_mobs::ENTITY_TYPE_PIGLIN,
            Self::Hoglin => nether_mobs::ENTITY_TYPE_HOGLIN,
            Self::Villager => ENTITY_TYPE_VILLAGER,
            Self::Enderman => crate::end_mobs::ENTITY_TYPE_ENDERMAN,
            Self::Silverfish => crate::sea_mobs::ENTITY_TYPE_SILVERFISH,
            Self::Guardian => crate::sea_mobs::ENTITY_TYPE_GUARDIAN,
            Self::ElderGuardian => crate::sea_mobs::ENTITY_TYPE_ELDER_GUARDIAN,
            Self::Witch => crate::illager_mobs::ENTITY_TYPE_WITCH,
            Self::Vindicator => crate::illager_mobs::ENTITY_TYPE_VINDICATOR,
            Self::Evoker => crate::illager_mobs::ENTITY_TYPE_EVOKER,
            k @ animal_kinds!() => crate::animals::type_id(k),
        }
    }

    /// Hitbox width from 1.21.11 `entities.json`.
    pub fn width(self) -> f64 {
        match self {
            Self::Cod => crate::aqua_mobs::AquaKind::Cod.size().0,
            Self::Witch | Self::Vindicator | Self::Evoker => 0.6,
            Self::Chicken => 0.4,
            Self::Cow | Self::Pig | Self::Sheep => 0.9,
            Self::Zombie | Self::Skeleton | Self::Creeper => 0.6,
            Self::Spider => 1.4,
            Self::ZombifiedPiglin | Self::Piglin => 0.6,
            Self::Ghast => 4.0,
            Self::Blaze => 0.6,
            // Base (size 1) box; scaled by size via `MobState::half_width`.
            Self::MagmaCube => 0.52,
            Self::WitherSkeleton => 0.7,
            Self::Hoglin => 1.3964844,
            Self::Villager => 0.6,
            Self::Enderman => 0.6,
            Self::Silverfish => 0.4,
            Self::Guardian => 0.85,
            Self::ElderGuardian => 1.9975,
            k @ animal_kinds!() => crate::animals::width(k),
        }
    }

    /// Hitbox height from 1.21.11 `entities.json`.
    pub fn height(self) -> f64 {
        match self {
            Self::Cod => crate::aqua_mobs::AquaKind::Cod.size().1,
            Self::Witch | Self::Vindicator | Self::Evoker => 1.95,
            Self::Chicken => 0.7,
            Self::Cow => 1.4,
            Self::Pig => 0.9,
            Self::Sheep => 1.3,
            Self::Zombie => 1.95,
            Self::Skeleton => 1.99,
            Self::Creeper => 1.7,
            Self::Spider => 0.9,
            Self::ZombifiedPiglin | Self::Piglin => 1.95,
            Self::Ghast => 4.0,
            Self::Blaze => 1.8,
            Self::MagmaCube => 0.52,
            Self::WitherSkeleton => 2.4,
            Self::Hoglin => 1.4,
            Self::Villager => 1.95,
            Self::Enderman => 2.9,
            Self::Silverfish => 0.3,
            Self::Guardian => 0.85,
            Self::ElderGuardian => 1.9975,
            k @ animal_kinds!() => crate::animals::height(k),
        }
    }

    pub fn half_width(self) -> f64 {
        self.width() * 0.5
    }

    pub fn max_health(self) -> f32 {
        match self {
            Self::Cod => crate::aqua_mobs::AquaKind::Cod.max_health(),
            Self::Witch => 26.0,
            Self::Vindicator => 24.0,
            Self::Evoker => 24.0,
            Self::Cow | Self::Pig => 10.0,
            Self::Sheep => 8.0,
            Self::Chicken => 4.0,
            Self::Zombie | Self::Skeleton | Self::Creeper => 20.0,
            Self::Spider => 16.0,
            Self::ZombifiedPiglin | Self::Blaze | Self::WitherSkeleton => 20.0,
            Self::Ghast => 10.0,
            // Base (size 1) health; scaled by size via `MobState::max_health`.
            Self::MagmaCube => 1.0,
            Self::Piglin => 16.0,
            Self::Hoglin => 40.0,
            Self::Villager => 20.0,
            Self::Enderman => 40.0,
            Self::Silverfish => 8.0,
            Self::Guardian => 30.0,
            Self::ElderGuardian => 80.0,
            k @ animal_kinds!() => crate::animals::max_health(k),
        }
    }

    pub fn is_hostile(self) -> bool {
        matches!(
            self,
            Self::Zombie
                | Self::Skeleton
                | Self::Creeper
                | Self::Spider
                | Self::ZombifiedPiglin
                | Self::Ghast
                | Self::Blaze
                | Self::MagmaCube
                | Self::WitherSkeleton
                | Self::Piglin
                | Self::Hoglin
                | Self::Enderman
                | Self::Silverfish
                | Self::Guardian
                | Self::ElderGuardian
                | Self::Witch
                | Self::Vindicator
                | Self::Evoker
        )
    }

    pub fn is_passive(self) -> bool {
        !self.is_hostile()
    }

    pub fn burns_in_daylight(self) -> bool {
        matches!(self, Self::Zombie | Self::Skeleton)
    }

    /// Walk speed in blocks per tick.
    pub fn walk_speed(self) -> f64 {
        match self {
            Self::Cod => 0.08,
            Self::Witch => 0.125,
            Self::Vindicator => 0.175,
            Self::Evoker => 0.15,
            Self::Cow | Self::Pig | Self::Sheep => 0.09,
            Self::Chicken => 0.10,
            Self::Zombie | Self::Creeper => 0.115,
            Self::Skeleton => 0.12,
            Self::Spider => 0.15,
            Self::ZombifiedPiglin | Self::Piglin => 0.115,
            Self::Ghast => 0.07,
            Self::Blaze => 0.09,
            Self::MagmaCube => 0.11,
            Self::WitherSkeleton => 0.12,
            Self::Hoglin => 0.14,
            Self::Villager => 0.08,
            Self::Enderman => 0.15,
            Self::Silverfish => 0.125,
            Self::Guardian => 0.1,
            Self::ElderGuardian => 0.08,
            k @ animal_kinds!() => crate::animals::walk_speed(k),
        }
    }

    /// Panic speed in blocks per tick (passive mobs after being hurt).
    pub fn panic_speed(self) -> f64 {
        self.walk_speed() * 1.9
    }

    /// Base melee damage on Normal difficulty.
    pub fn base_melee_damage(self) -> f32 {
        match self {
            // Vindicator (iron axe) and a weak evoker melee stand in for illager attacks.
            Self::Vindicator => 13.0,
            Self::Evoker => 3.0,
            Self::Zombie => 3.0,
            Self::Skeleton | Self::Spider => 2.0,
            Self::ZombifiedPiglin | Self::Piglin => 5.0,
            Self::WitherSkeleton => 8.0,
            Self::Hoglin => 6.0,
            Self::Enderman => 7.0,
            Self::Silverfish => 1.0,
            _ => 0.0,
        }
    }

    pub fn melee_damage(self, difficulty: Difficulty) -> f32 {
        scale_mob_damage(self.base_melee_damage(), difficulty)
    }

    pub fn melee_range(self) -> f64 {
        (self.half_width() + 1.5).max(2.0)
    }
}

/// Vanilla-like difficulty damage scaling:
/// - Peaceful: 0
/// - Easy: `min(base * 0.5 + 1.0, base)`
/// - Normal: `base`
/// - Hard: `base * 1.5`
pub fn scale_mob_damage(base_normal: f32, difficulty: Difficulty) -> f32 {
    if base_normal <= 0.0 {
        return 0.0;
    }
    match difficulty {
        Difficulty::Peaceful => 0.0,
        Difficulty::Easy => (base_normal * 0.5 + 1.0).min(base_normal),
        Difficulty::Normal => base_normal,
        Difficulty::Hard => base_normal * 1.5,
    }
}

// ---------------------------------------------------------------------------
// Per-mob runtime state
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct MobState {
    pub kind: MobKind,
    /// Persistent mobs (e.g. from `/summon`) do not despawn from distance or
    /// daylight (they still despawn in Peaceful difficulty).
    pub persistent: bool,
    pub wander_ticks: u16,
    pub move_yaw: f32,
    pub wandering: bool,
    pub panic_ticks: u16,
    pub attack_cooldown: u16,
    /// Creeper fuse counter (`0..=CREEPER_FUSE_TICKS`).
    pub fuse: u8,
    /// Whether `swell_dir = 1` metadata has been sent to viewers.
    pub swelling: bool,
    /// Sheep wool color (0 = white, unsheared).
    pub wool_color: u8,
    /// Magma cube size (1, 2 or 4); unused for other kinds.
    pub size: u8,
    /// Nether mob AI state (anger, flying, volleys, hops).
    pub nether: nether_mobs::NetherMobState,
    /// Enderman state (stare provocation, teleport requests).
    pub end: crate::end_mobs::EndMobState,
    /// Villager profession, level and trades (villagers only).
    pub villager: Option<Box<crate::trading::VillagerData>>,
    /// Burning state (fire blocks, lava, sunlight, fire aspect).
    pub fire: crate::fire::FireTicks,
    /// Guardian beam / elder curse state.
    pub sea: crate::sea_mobs::SeaMobState,
    /// Shared animal state (age, love, variants, taming, leads; see `animals`).
    pub animal: Option<Box<crate::animals::AnimalState>>,
}

impl MobState {
    pub fn new(kind: MobKind, persistent: bool) -> Self {
        Self {
            kind,
            persistent,
            wander_ticks: 20,
            move_yaw: 0.0,
            wandering: false,
            panic_ticks: 0,
            attack_cooldown: 0,
            fuse: 0,
            swelling: false,
            wool_color: 0,
            size: if kind == MobKind::MagmaCube { nether_mobs::DEFAULT_MAGMA_SIZE } else { 1 },
            nether: Default::default(),
            end: Default::default(),
            villager: (kind == MobKind::Villager)
                .then(|| Box::new(crate::trading::VillagerData::random(&mut rand::thread_rng()))),
            fire: Default::default(),
            sea: Default::default(),
            animal: crate::animals::is_animal(kind)
                .then(|| Box::new(crate::animals::AnimalState::new(kind, &mut rand::thread_rng()))),
        }
    }

    /// Reacts to taking non-lethal damage.
    pub fn on_hurt(&mut self, rng: &mut impl Rng) {
        if self.kind == MobKind::Enderman && self.end.angry_at.is_none() && rng.gen_ratio(9, 10) {
            // Hurt by something other than a provoking player: blink away.
            self.end.teleport = Some(crate::end_mobs::TeleportRequest::Random);
        }
        if let Some(animal) = self.animal.as_mut() {
            // Hurt wolves turn on whoever is nearby; tamed animals do not panic.
            if self.kind == MobKind::Wolf && !animal.tamed {
                animal.anger = crate::animals::WOLF_ANGER_TICKS;
            }
            if animal.tamed && matches!(self.kind, MobKind::Wolf | MobKind::Cat) {
                return;
            }
        }
        if self.kind.is_passive() {
            self.panic_ticks = PANIC_DURATION_TICKS;
            self.move_yaw = rng.gen_range(-180.0_f32..180.0_f32);
            self.wandering = true;
        }
    }
}

// ---------------------------------------------------------------------------
// Metadata encoding (Set Entity Metadata 0x61)
// ---------------------------------------------------------------------------

/// Encodes initial metadata for a mob (health, plus sheep wool color or creeper swell).
pub fn encode_mob_spawn_metadata(id: i32, mob: &MobState, health: f32) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_varint(id);
    if mob.fire.on_fire() {
        // Index 0: shared flags, 0x01 = on fire.
        writer.put_u8(0);
        writer.put_varint(SERIALIZER_BYTE);
        writer.put_i8(crate::fire::FLAG_ON_FIRE);
    }
    // Index 9: LivingEntity health (float, serializer 3)
    writer.put_u8(META_LIVING_HEALTH);
    writer.put_varint(SERIALIZER_FLOAT);
    writer.put_f32(health);
    // Ageable baby flag, sheep wool, variants, taming flags (see `animals`).
    crate::animals::put_spawn_metadata(&mut writer, mob);
    if mob.kind == MobKind::Creeper && mob.swelling {
        // Index 16: Creeper swell_dir (varint, serializer 1)
        writer.put_u8(META_CREEPER_SWELL_DIR);
        writer.put_varint(SERIALIZER_INT);
        writer.put_varint(1);
    }
    nether_mobs::put_spawn_metadata(&mut writer, mob);
    crate::end_mobs::put_spawn_metadata(&mut writer, mob);
    if let Some(villager) = &mob.villager {
        crate::trading::put_villager_data_metadata(&mut writer, villager);
    }
    writer.put_u8(0xff);
    writer.into_inner()
}

/// Encodes only the health metadata entry (index 9, float).
pub fn encode_health_metadata(id: i32, health: f32) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_varint(id);
    writer.put_u8(META_LIVING_HEALTH);
    writer.put_varint(SERIALIZER_FLOAT);
    writer.put_f32(health);
    writer.put_u8(0xff);
    writer.into_inner()
}

/// Encodes creeper swell state (index 16, varint: 1 = fusing, -1 = idle).
pub fn encode_creeper_swell_metadata(id: i32, swelling: bool) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_varint(id);
    writer.put_u8(META_CREEPER_SWELL_DIR);
    writer.put_varint(SERIALIZER_INT);
    writer.put_varint(if swelling { 1 } else { -1 });
    writer.put_u8(0xff);
    writer.into_inner()
}

// ---------------------------------------------------------------------------
// Loot drops
// ---------------------------------------------------------------------------

/// Rolls death loot stacks for `kind`.
pub fn roll_loot(kind: MobKind, rng: &mut impl Rng) -> Vec<ItemStack> {
    if nether_mobs::is_nether_kind(kind) {
        return nether_mobs::roll_loot(kind, nether_mobs::DEFAULT_MAGMA_SIZE, rng);
    }
    if crate::sea_mobs::is_sea_mob(kind) {
        return crate::sea_mobs::roll_loot(kind, rng);
    }
    if crate::illager_mobs::is_illager_kind(kind) {
        return crate::illager_mobs::roll_loot(kind, rng);
    }
    if crate::animals::is_new_kind(kind) {
        return crate::animals::roll_loot(kind, rng);
    }
    let mut out = Vec::new();
    let mut push = |item_id: u32, min: u8, max: u8| {
        let count = if min == max {
            min
        } else {
            rng.gen_range(min..=max)
        };
        if count > 0 {
            out.push(ItemStack::new(item_id, count));
        }
    };
    match kind {
        MobKind::Cod => {
            push(crate::farming::item_id("cod"), 1, 1);
        }
        MobKind::Cow => {
            push(ITEM_BEEF, 1, 3);
            push(ITEM_LEATHER, 0, 2);
        }
        MobKind::Pig => {
            push(ITEM_PORKCHOP, 1, 3);
        }
        MobKind::Sheep => {
            push(ITEM_WHITE_WOOL, 1, 1);
            push(ITEM_MUTTON, 1, 2);
        }
        MobKind::Chicken => {
            push(ITEM_CHICKEN, 1, 1);
            push(ITEM_FEATHER, 0, 2);
        }
        MobKind::Zombie => {
            push(ITEM_ROTTEN_FLESH, 0, 2);
        }
        MobKind::Skeleton => {
            push(ITEM_BONE, 0, 2);
            push(ITEM_ARROW, 0, 2);
        }
        MobKind::Spider => {
            push(ITEM_STRING, 0, 2);
        }
        MobKind::Creeper => {
            push(ITEM_GUNPOWDER, 0, 2);
        }
        MobKind::Enderman => {
            push(crate::end_mobs::ITEM_ENDER_PEARL, 0, 1);
        }
        _ => {}
    }
    out
}

// ---------------------------------------------------------------------------
// AI
// ---------------------------------------------------------------------------

/// Finds the nearest Survival (0) or Adventure (2) player within `range` blocks.
pub fn find_hostile_target<'a>(
    mob_pos: [f64; 3],
    players: &'a [PlayerSnapshot],
    range: f64,
) -> Option<&'a PlayerSnapshot> {
    let max_d2 = range * range;
    let mut best: Option<(f64, &'a PlayerSnapshot)> = None;
    for player in players {
        if !matches!(player.game_mode, 0 | 2) {
            continue;
        }
        let d2 = dist2(mob_pos, [player.x, player.y, player.z]);
        if d2 <= max_d2 && best.is_none_or(|(best_d2, _)| d2 < best_d2) {
            best = Some((d2, player));
        }
    }
    best.map(|(_, p)| p)
}

/// Computes Minecraft `(yaw, pitch)` in degrees looking from `from` to `to`.
/// Yaw 0 faces +Z, yaw -90 faces +X.
pub fn look_at(from: [f64; 3], to: [f64; 3]) -> (f32, f32) {
    let dx = to[0] - from[0];
    let dy = to[1] - from[1];
    let dz = to[2] - from[2];
    let horiz = dx.hypot(dz);
    let yaw = (-dx).atan2(dz).to_degrees() as f32;
    let pitch = (-dy).atan2(horiz).to_degrees().clamp(-90.0, 90.0) as f32;
    (yaw, pitch)
}

#[derive(Clone, Debug, PartialEq)]
pub struct MeleeHit {
    pub target_entity_id: i32,
    pub amount: f32,
    pub attacker: Attacker,
    pub knockback: Vec<Knockback>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RangedShot {
    pub shooter_id: i32,
    pub shooter_name: String,
    pub origin: [f64; 3],
    pub vel: [f64; 3],
    pub base_damage: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MobStepOutcome {
    /// Desired horizontal displacement `(dx, dz)` for this tick.
    pub desired_move: [f64; 2],
    pub yaw: f32,
    pub pitch: f32,
    pub melee_attack: Option<MeleeHit>,
    pub ranged_attack: Option<RangedShot>,
    /// `Some(true)` when creeper starts swelling, `Some(false)` when it stops.
    pub swell_changed: Option<bool>,
    pub explode: bool,
}

/// Runs one tick of mob AI with an unobstructed world assumption (tests).
#[allow(dead_code, clippy::too_many_arguments)]
pub fn step_mob_ai(
    mob: &mut MobState,
    mob_id: i32,
    pos: [f64; 3],
    current_yaw: f32,
    players: &[PlayerSnapshot],
    difficulty: Difficulty,
    blocked_horizontally: bool,
    rng: &mut impl Rng,
) -> MobStepOutcome {
    step_mob_ai_with_world(
        mob,
        mob_id,
        pos,
        current_yaw,
        players,
        difficulty,
        blocked_horizontally,
        &|_, _, _| false,
        rng,
    )
}

/// Runs one tick of mob AI using `solid` for skeleton line-of-sight checks.
#[allow(clippy::too_many_arguments)]
pub fn step_mob_ai_with_world(
    mob: &mut MobState,
    mob_id: i32,
    pos: [f64; 3],
    current_yaw: f32,
    players: &[PlayerSnapshot],
    difficulty: Difficulty,
    blocked_horizontally: bool,
    solid: &dyn Fn(i32, i32, i32) -> bool,
    rng: &mut impl Rng,
) -> MobStepOutcome {
    mob.attack_cooldown = mob.attack_cooldown.saturating_sub(1);

    if let Some(outcome) = nether_mobs::step_nether_ai(
        mob,
        mob_id,
        pos,
        current_yaw,
        players,
        difficulty,
        blocked_horizontally,
        solid,
        rng,
    ) {
        return outcome;
    }
    if let Some(outcome) = crate::end_mobs::step_end_ai(
        mob,
        mob_id,
        pos,
        current_yaw,
        players,
        difficulty,
        blocked_horizontally,
        solid,
        rng,
    ) {
        return outcome;
    }
    if let Some(outcome) = crate::sea_mobs::step_sea_ai(
        mob,
        mob_id,
        pos,
        current_yaw,
        players,
        difficulty,
        blocked_horizontally,
        solid,
        rng,
    ) {
        return outcome;
    }

    if mob.animal.is_some() && mob.panic_ticks == 0 {
        if let Some(outcome) = crate::animals::step_animal_ai(mob, pos, current_yaw) {
            return outcome;
        }
    }

    if mob.kind.is_hostile() {
        if let Some(target) = find_hostile_target(pos, players, AGGRO_RANGE) {
            let target_pos = [target.x, target.y, target.z];
            let eye_from = [pos[0], pos[1] + mob.kind.height() * 0.85, pos[2]];
            let eye_to = [target.x, target.y + 1.4, target.z];
            let (yaw, pitch) = look_at(eye_from, eye_to);
            let dist = dist2(pos, target_pos).sqrt();

            if mob.kind == MobKind::Witch {
                return crate::illager_mobs::step_witch_target(mob, mob_id, pos, eye_from, target_pos, dist, yaw, pitch, difficulty, rng);
            }
            if mob.kind == MobKind::Creeper {
                return step_creeper_target(mob, pos, target_pos, dist, yaw, pitch);
            }
            if mob.kind == MobKind::Skeleton {
                return step_skeleton_target(
                    mob,
                    mob_id,
                    pos,
                    eye_from,
                    target_pos,
                    eye_to,
                    dist,
                    yaw,
                    pitch,
                    difficulty,
                    solid,
                    rng,
                );
            }

            // Walk straight toward target until close enough to melee.
            let melee_range = mob.kind.melee_range();
            let desired_move = if dist > melee_range * 0.7 {
                let horiz = (target.x - pos[0]).hypot(target.z - pos[2]);
                if horiz > 1e-4 {
                    let speed = mob.kind.walk_speed();
                    [(target.x - pos[0]) / horiz * speed, (target.z - pos[2]) / horiz * speed]
                } else {
                    [0.0, 0.0]
                }
            } else {
                [0.0, 0.0]
            };

            let melee_attack = if dist <= melee_range && mob.attack_cooldown == 0 {
                let amount = mob.kind.melee_damage(difficulty);
                if amount > 0.0 {
                    mob.attack_cooldown = ATTACK_COOLDOWN_TICKS;
                    Some(MeleeHit {
                        target_entity_id: target.entity_id,
                        amount,
                        attacker: Attacker {
                            id: mob_id,
                            name: mob.kind.display_name().to_owned(),
                            pos,
                        },
                        knockback: vec![Knockback {
                            strength: 0.4,
                            dx: pos[0] - target.x,
                            dz: pos[2] - target.z,
                        }],
                    })
                } else {
                    None
                }
            } else {
                None
            };

            return MobStepOutcome {
                desired_move,
                yaw,
                pitch,
                melee_attack,
                ranged_attack: None,
                swell_changed: None,
                explode: false,
            };
        }

        // No target: defuse creeper if it was swelling.
        if mob.kind == MobKind::Creeper && (mob.fuse > 0 || mob.swelling) {
            mob.fuse = mob.fuse.saturating_sub(1);
            let swell_changed = if mob.swelling {
                mob.swelling = false;
                Some(false)
            } else {
                None
            };
            let mut outcome = step_wander(mob, current_yaw, blocked_horizontally, rng);
            outcome.swell_changed = swell_changed;
            return outcome;
        }
    }

    // Passive panic run after being hurt.
    if mob.panic_ticks > 0 {
        mob.panic_ticks -= 1;
        if blocked_horizontally || mob.panic_ticks % 20 == 0 {
            mob.move_yaw = rng.gen_range(-180.0_f32..180.0_f32);
        }
        let rad = f64::from(mob.move_yaw).to_radians();
        let speed = mob.kind.panic_speed();
        return MobStepOutcome {
            desired_move: [-rad.sin() * speed, rad.cos() * speed],
            yaw: mob.move_yaw,
            pitch: 0.0,
            melee_attack: None,
            ranged_attack: None,
            swell_changed: None,
            explode: false,
        };
    }

    step_wander(mob, current_yaw, blocked_horizontally, rng)
}

#[allow(clippy::too_many_arguments)]
fn step_skeleton_target(
    mob: &mut MobState,
    mob_id: i32,
    pos: [f64; 3],
    eye_from: [f64; 3],
    target_pos: [f64; 3],
    eye_to: [f64; 3],
    dist: f64,
    yaw: f32,
    pitch: f32,
    difficulty: Difficulty,
    solid: &dyn Fn(i32, i32, i32) -> bool,
    rng: &mut impl Rng,
) -> MobStepOutcome {
    let has_los = crate::projectiles::has_line_of_sight(eye_from, eye_to, solid);
    let horiz = (target_pos[0] - pos[0]).hypot(target_pos[2] - pos[2]);
    let speed = mob.kind.walk_speed();

    // Keep 6-10 blocks distance when line of sight is clear; otherwise approach.
    let desired_move = if horiz > 1e-4 {
        let dir_x = (target_pos[0] - pos[0]) / horiz;
        let dir_z = (target_pos[2] - pos[2]) / horiz;
        if !has_los || dist > SKELETON_MAX_DIST {
            [dir_x * speed, dir_z * speed]
        } else if dist < SKELETON_MIN_DIST {
            [-dir_x * speed * 0.8, -dir_z * speed * 0.8]
        } else {
            [0.0, 0.0]
        }
    } else {
        [0.0, 0.0]
    };

    let ranged_attack = if dist <= SKELETON_RANGE
        && has_los
        && mob.attack_cooldown == 0
        && difficulty != Difficulty::Peaceful
    {
        mob.attack_cooldown = rng.gen_range(SKELETON_COOLDOWN_MIN..=SKELETON_COOLDOWN_MAX);
        let dx = target_pos[0] - eye_from[0];
        let dz = target_pos[2] - eye_from[2];
        let h = dx.hypot(dz);
        // Compensate for arrow gravity along the ballistic arc (vanilla `horiz * 0.2`).
        let dy = (target_pos[1] + 1.1) - eye_from[1] + h * 0.2;
        let len = (dx * dx + dy * dy + dz * dz).sqrt().max(1e-6);
        let vel = [
            dx / len * SKELETON_ARROW_SPEED,
            dy / len * SKELETON_ARROW_SPEED,
            dz / len * SKELETON_ARROW_SPEED,
        ];
        let base_damage = match difficulty {
            Difficulty::Peaceful => 0.0,
            Difficulty::Easy => 1.5,
            Difficulty::Normal => 2.0,
            Difficulty::Hard => 2.5,
        };
        Some(RangedShot {
            shooter_id: mob_id,
            shooter_name: mob.kind.display_name().to_owned(),
            origin: eye_from,
            vel,
            base_damage,
        })
    } else {
        None
    };

    MobStepOutcome {
        desired_move,
        yaw,
        pitch,
        melee_attack: None,
        ranged_attack,
        swell_changed: None,
        explode: false,
    }
}

fn step_creeper_target(
    mob: &mut MobState,
    pos: [f64; 3],
    target_pos: [f64; 3],
    dist: f64,
    yaw: f32,
    pitch: f32,
) -> MobStepOutcome {
    let should_fuse = if mob.swelling {
        dist <= CREEPER_FUSE_CANCEL_RANGE
    } else {
        dist <= CREEPER_FUSE_START_RANGE
    };

    if should_fuse {
        let swell_changed = if !mob.swelling {
            mob.swelling = true;
            Some(true)
        } else {
            None
        };
        mob.fuse = mob.fuse.saturating_add(1);
        let explode = mob.fuse >= CREEPER_FUSE_TICKS;
        return MobStepOutcome {
            desired_move: [0.0, 0.0],
            yaw,
            pitch,
            melee_attack: None,
            ranged_attack: None,
            swell_changed,
            explode,
        };
    }

    let swell_changed = if mob.swelling {
        mob.swelling = false;
        Some(false)
    } else {
        None
    };
    mob.fuse = mob.fuse.saturating_sub(1);

    let horiz = (target_pos[0] - pos[0]).hypot(target_pos[2] - pos[2]);
    let desired_move = if horiz > 1e-4 {
        let speed = mob.kind.walk_speed();
        [
            (target_pos[0] - pos[0]) / horiz * speed,
            (target_pos[2] - pos[2]) / horiz * speed,
        ]
    } else {
        [0.0, 0.0]
    };

    MobStepOutcome {
        desired_move,
        yaw,
        pitch,
        melee_attack: None,
        ranged_attack: None,
        swell_changed,
        explode: false,
    }
}

pub(crate) fn step_wander(
    mob: &mut MobState,
    current_yaw: f32,
    blocked_horizontally: bool,
    rng: &mut impl Rng,
) -> MobStepOutcome {
    if mob.wander_ticks == 0 || (mob.wandering && blocked_horizontally) {
        if mob.wandering {
            // Switch to idle pause.
            mob.wandering = false;
            mob.wander_ticks = rng.gen_range(40..=100);
        } else {
            // Pick a new direction and walk.
            mob.wandering = true;
            mob.move_yaw = rng.gen_range(-180.0_f32..180.0_f32);
            mob.wander_ticks = rng.gen_range(30..=80);
        }
    } else {
        mob.wander_ticks -= 1;
    }

    if mob.wandering {
        let rad = f64::from(mob.move_yaw).to_radians();
        let speed = mob.kind.walk_speed();
        MobStepOutcome {
            desired_move: [-rad.sin() * speed, rad.cos() * speed],
            yaw: mob.move_yaw,
            pitch: 0.0,
            melee_attack: None,
            ranged_attack: None,
            swell_changed: None,
            explode: false,
        }
    } else {
        MobStepOutcome {
            desired_move: [0.0, 0.0],
            yaw: current_yaw,
            pitch: 0.0,
            melee_attack: None,
            ranged_attack: None,
            swell_changed: None,
            explode: false,
        }
    }
}

// ---------------------------------------------------------------------------
// Creeper explosion
// ---------------------------------------------------------------------------

/// Integer block coordinates whose centers lie within `radius` blocks of `center`.
pub fn explosion_block_positions(center: [f64; 3], radius: f32) -> Vec<(i32, i32, i32)> {
    let r = f64::from(radius);
    let r2 = r * r;
    let ir = r.ceil() as i32;
    let cx = center[0].floor() as i32;
    let cy = center[1].floor() as i32;
    let cz = center[2].floor() as i32;
    let mut blocks_hit = Vec::new();
    for dy in -ir..=ir {
        let by = cy + dy;
        if !(terrain::MIN_Y + 1..320).contains(&by) {
            continue;
        }
        for dz in -ir..=ir {
            let bz = cz + dz;
            for dx in -ir..=ir {
                let bx = cx + dx;
                let d2 = dist2(center, [f64::from(bx) + 0.5, f64::from(by) + 0.5, f64::from(bz) + 0.5]);
                if d2 <= r2 {
                    blocks_hit.push((bx, by, bz));
                }
            }
        }
    }
    blocks_hit
}

/// Whether an explosion can destroy a block with `state`.
pub fn is_explosion_breakable(state: u32) -> bool {
    if state == blocks::AIR {
        return false;
    }
    let Some(def) = blocks::by_state(state) else {
        return false;
    };
    if def.hardness < 0.0 || def.hardness >= 50.0 {
        return false;
    }
    !matches!(def.name, "water" | "lava")
}

/// Vanilla-like explosion damage scaled by distance and difficulty.
pub fn explosion_damage(
    center: [f64; 3],
    target: [f64; 3],
    radius: f32,
    difficulty: Difficulty,
) -> f32 {
    if difficulty == Difficulty::Peaceful || radius <= 0.0 {
        return 0.0;
    }
    let diameter = f64::from(radius) * 2.0;
    let dist = dist2(center, target).sqrt();
    if dist >= diameter {
        return 0.0;
    }
    let impact = 1.0 - dist / diameter;
    let base_normal = (((impact * impact + impact) * 0.5) * 7.0 * diameter + 1.0) as f32;
    scale_mob_damage(base_normal, difficulty)
}

/// Executes a creeper explosion in the Overworld.
#[allow(dead_code)]
pub fn explode_creeper(
    center: [f64; 3],
    creeper_id: i32,
    world: &World,
    players: &PlayerRegistry,
    difficulty: Difficulty,
    mob_griefing: bool,
) -> usize {
    explode_in_dimension(
        Dimension::Overworld,
        center,
        CREEPER_EXPLOSION_RADIUS,
        world,
        players,
        difficulty,
        mob_griefing,
        DamageSource::Explosion,
        Some(Attacker {
            id: creeper_id,
            name: "Creeper".to_owned(),
            pos: center,
        }),
    )
}

/// Executes an explosion in `dim`: breaks blocks if `break_blocks` is true,
/// damages nearby players in `dim`, and sends the Explosion (`0x24`) packet to nearby clients in `dim`.
#[allow(clippy::too_many_arguments)]
pub fn explode_in_dimension(
    dim: Dimension,
    center: [f64; 3],
    radius: f32,
    world: &World,
    players: &PlayerRegistry,
    difficulty: Difficulty,
    break_blocks: bool,
    source: DamageSource,
    attacker: Option<Attacker>,
) -> usize {
    let mut destroyed = 0_usize;
    let mut changed = Vec::new();
    let (min_y, max_y) = (dim.min_y(), dim.max_y());
    if break_blocks {
        for (bx, by, bz) in explosion_block_positions(center, radius) {
            if !(min_y + 1..max_y).contains(&by) {
                continue;
            }
            if let Ok(state) = world.block_state_sync_in(dim, bx, by, bz) {
                if is_explosion_breakable(state)
                    && world.set_block_sync_in(dim, bx, by, bz, blocks::AIR).is_ok()
                {
                    changed.push((bx, by, bz, blocks::AIR));
                    destroyed += 1;
                }
            }
        }
    }
    if !changed.is_empty() {
        players.broadcast_block_changes_in(dim, &changed, None);
    }

    let diameter = f64::from(radius) * 2.0;
    let payload = play::encode_explosion(center, radius, destroyed as i32, None);
    for player in players.list_in(dim) {
        let ppos = [player.x, player.y, player.z];
        let d2 = dist2(center, ppos);
        if d2 <= 64.0 * 64.0 {
            players.send_to_entity(
                player.entity_id,
                Packet::new(play::SERVER_EXPLOSION_ID, payload.clone()),
            );
        }
        if matches!(player.game_mode, 0 | 2) && d2 < diameter * diameter {
            let amount = explosion_damage(center, ppos, radius, difficulty);
            if amount > 0.0 {
                let dist = d2.sqrt().max(1e-4);
                let strength = (1.0 - dist / diameter).clamp(0.1, 1.0);
                players.send_command(
                    player.entity_id,
                    PlayerCommand::Damage {
                        amount,
                        source,
                        attacker: attacker.clone(),
                        knockback: vec![Knockback {
                            strength,
                            dx: center[0] - player.x,
                            dz: center[2] - player.z,
                        }],
                    },
                );
            }
        }
    }
    destroyed
}

// ---------------------------------------------------------------------------
// Natural spawning & despawning
// ---------------------------------------------------------------------------

pub fn is_night(day_time: i64) -> bool {
    (NIGHT_START..=NIGHT_END).contains(&day_time)
}

pub fn is_daytime(day_time: i64) -> bool {
    !is_night(day_time)
}

pub fn passive_cap(player_count: usize) -> usize {
    player_count.saturating_mul(PASSIVE_CAP_PER_PLAYER)
}

pub fn hostile_cap(player_count: usize) -> usize {
    player_count.saturating_mul(HOSTILE_CAP_PER_PLAYER)
}

/// Decides whether an existing mob should despawn on this tick.
pub fn should_despawn_hostile(
    kind: MobKind,
    persistent: bool,
    difficulty: Difficulty,
    day_time: i64,
    nearest_player_dist_sq: Option<f64>,
) -> bool {
    if !kind.is_hostile() {
        return false;
    }
    if difficulty == Difficulty::Peaceful {
        return true;
    }
    if persistent {
        return false;
    }
    // Zombies and skeletons no longer despawn at dawn: they burn in the sun (see `fire`).
    let _ = day_time;
    if let Some(d2) = nearest_player_dist_sq {
        if d2 > HOSTILE_DESPAWN_RANGE * HOSTILE_DESPAWN_RANGE {
            return true;
        }
    }
    false
}

/// Finds the top solid block Y near the terrain surface at `(x, z)`.
pub fn find_surface_y(world: &World, x: i32, z: i32) -> Option<i32> {
    let hint = terrain::column(x, z).height;
    let top = (hint + 16).min(318);
    let bottom = (hint - 16).max(terrain::MIN_Y + 1);
    for y in (bottom..=top).rev() {
        let Ok(state) = world.block_state_sync(x, y, z) else {
            continue;
        };
        if blocks::is_solid(state) {
            return Some(y);
        }
    }
    None
}

fn is_clear_for_mob(world: &World, x: i32, foot_y: i32, z: i32, height: f64) -> bool {
    let needed = height.ceil() as i32;
    for dy in 0..needed.max(1) {
        let Ok(state) = world.block_state_sync(x, foot_y + dy, z) else {
            return false;
        };
        if blocks::is_solid(state) || is_fluid_state(state) {
            return false;
        }
    }
    true
}

fn is_fluid_state(state: u32) -> bool {
    matches!(blocks::by_state(state).map(|b| b.name), Some("water" | "lava"))
}

fn is_leaves_state(state: u32) -> bool {
    blocks::by_state(state).is_some_and(|b| b.name.ends_with("_leaves"))
}

/// Plan water-ambient spawns using the biome table, the active view area and
/// water at both the fish's position and the block above it.
pub fn plan_cod_spawns(
    tick: u64,
    players: &[PlayerSnapshot],
    world: &World,
    current: usize,
    rng: &mut impl Rng,
) -> Vec<[f64; 3]> {
    use crate::aqua_mobs::{self, AquaKind, SpawnCategory};
    if tick % 20 != 0 {
        return Vec::new();
    }
    let active: Vec<_> = players.iter().filter(|p| matches!(p.game_mode, 0 | 2)).collect();
    if active.is_empty() {
        return Vec::new();
    }
    let chunks = crate::random_ticks::tick_chunks(active.iter().map(|p| (p.chunk_pos(), p.view_distance)), 8);
    let cap = SpawnCategory::WaterAmbient.cap(chunks.len());
    if current >= cap {
        return Vec::new();
    }
    let anchor = active[rng.gen_range(0..active.len())];
    let angle = rng.gen_range(0.0..std::f64::consts::TAU);
    let distance = rng.gen_range(24.0..=32.0);
    let x = (anchor.x + angle.cos() * distance).floor() as i32;
    let z = (anchor.z + angle.sin() * distance).floor() as i32;
    if !chunks.contains(&(x.div_euclid(16), z.div_euclid(16))) || active.iter().any(|p| {
        (p.x - (f64::from(x) + 0.5)).hypot(p.z - (f64::from(z) + 0.5)) < 24.0
    }) {
        return Vec::new();
    }
    let entries = aqua_mobs::spawn_entries(terrain::biome_at(x, z).name(), SpawnCategory::WaterAmbient);
    let Some((AquaKind::Cod, group)) = aqua_mobs::pick_spawn(&entries, rng) else { return Vec::new() };
    let y = rng.gen_range(50..=62);
    let water = |x: i32, y: i32, z: i32| {
        world.with_cached_chunk(Dimension::Overworld, (x.div_euclid(16), z.div_euclid(16)), |cache| {
            cache.cell((x, y, z)).is_some_and(|cell| blocks::is_water_state(cell.0))
        }).unwrap_or(false)
    };
    if !water(x, y, z) || !water(x, y + 1, z) {
        return Vec::new();
    }
    // Each fish occupies its own cell; do not put an entire school at one point.
    let mut out = Vec::new();
    for dx in 0..i32::from(group) {
        if out.len() >= cap - current { break; }
        let px = x + dx;
        if chunks.contains(&(px.div_euclid(16), z.div_euclid(16)))
            && active.iter().all(|p| (p.x - (f64::from(px) + 0.5)).hypot(p.z - (f64::from(z) + 0.5)) >= 24.0)
            && water(px, y, z)
            && water(px, y + 1, z)
            && terrain::biome_at(px, z).name() == terrain::biome_at(x, z).name()
        {
            out.push([f64::from(px) + 0.5, f64::from(y), f64::from(z) + 0.5]);
        }
    }
    out
}

/// Plans natural passive and hostile mob spawns for this tick.
#[allow(clippy::too_many_arguments)]
pub fn plan_natural_spawns(
    tick: u64,
    players: &[PlayerSnapshot],
    world: &World,
    difficulty: Difficulty,
    day_time: i64,
    do_mob_spawning: bool,
    passive_count: usize,
    hostile_count: usize,
    rng: &mut impl Rng,
) -> Vec<(MobKind, [f64; 3])> {
    if !do_mob_spawning || players.is_empty() {
        return Vec::new();
    }
    let mut spawns = Vec::new();

    // Passive mobs: small groups on grass near players at a low rate.
    let p_cap = passive_cap(players.len());
    if tick % PASSIVE_SPAWN_INTERVAL == 0 && passive_count < p_cap {
        let mut remaining = p_cap - passive_count;
        let anchor = &players[rng.gen_range(0..players.len())];
        let angle = rng.gen_range(0.0..std::f64::consts::TAU);
        let dist = rng.gen_range(PASSIVE_MIN_SPAWN_DIST..=PASSIVE_MAX_SPAWN_DIST);
        let cx = (anchor.x + angle.cos() * dist).floor() as i32;
        let cz = (anchor.z + angle.sin() * dist).floor() as i32;
        // Data-driven: weighted pick from the biome's `spawners.creature` list.
        let spawn_biome = terrain::biome_at(cx, cz);
        let (kind, group_size) = match crate::animals::pick_creature(spawn_biome.name(), rng) {
            Some((kind, group)) => (kind, usize::from(group).min(remaining)),
            None => (MobKind::Cow, 0),
        };
        for _ in 0..group_size {
            let x = cx + rng.gen_range(-3..=3);
            let z = cz + rng.gen_range(-3..=3);
            let Some(surface_y) = find_surface_y(world, x, z) else {
                continue;
            };
            let ground = world.block_state_sync(x, surface_y, z).ok();
            let rabbit_ground = kind == MobKind::Rabbit
                && matches!(ground, Some(blocks::SAND | blocks::SNOW_BLOCK));
            if ground != Some(blocks::GRASS_BLOCK) && !rabbit_ground {
                continue;
            }
            // Biome rules: none in deserts/oceans/rivers, more on plains and forests.
            let weight = terrain::biome_at(x, z).passive_spawn_weight();
            if weight == 0 || rng.gen_range(0..3_u32) >= weight {
                continue;
            }
            let foot_y = surface_y + 1;
            if !is_clear_for_mob(world, x, foot_y, z, kind.height()) {
                continue;
            }
            spawns.push((kind, [f64::from(x) + 0.5, f64::from(foot_y), f64::from(z) + 0.5]));
            remaining = remaining.saturating_sub(1);
            if remaining == 0 {
                break;
            }
        }
    }

    // Hostile mobs: at night, 24-64 blocks from a player (and >= 24 from all players).
    let h_cap = hostile_cap(players.len());
    if tick % HOSTILE_SPAWN_INTERVAL == 0
        && difficulty != Difficulty::Peaceful
        && is_night(day_time)
        && hostile_count < h_cap
    {
        let mut remaining = h_cap - hostile_count;
        let min_d2 = HOSTILE_MIN_SPAWN_DIST * HOSTILE_MIN_SPAWN_DIST;
        for anchor in players {
            if remaining == 0 {
                break;
            }
            for _ in 0..4 {
                if remaining == 0 {
                    break;
                }
                let angle = rng.gen_range(0.0..std::f64::consts::TAU);
                let dist = rng.gen_range(HOSTILE_MIN_SPAWN_DIST..=HOSTILE_MAX_SPAWN_DIST);
                let x = (anchor.x + angle.cos() * dist).floor() as i32;
                let z = (anchor.z + angle.sin() * dist).floor() as i32;
                let pos_xz = [f64::from(x) + 0.5, f64::from(z) + 0.5];
                let too_close = players.iter().any(|p| {
                    let dx = p.x - pos_xz[0];
                    let dz = p.z - pos_xz[1];
                    dx * dx + dz * dz < min_d2
                });
                if too_close {
                    continue;
                }
                let Some(surface_y) = find_surface_y(world, x, z) else {
                    continue;
                };
                let Ok(ground) = world.block_state_sync(x, surface_y, z) else {
                    continue;
                };
                if is_fluid_state(ground) || is_leaves_state(ground) {
                    continue;
                }
                // Use the biome's weighted monster table. Unsupported kinds are skipped
                // rather than silently replaced with a different species.
                let Some((name, _)) = crate::hostile_mobs::pick_monster(terrain::biome_at(x, z).name(), rng) else {
                    continue;
                };
                let Some(kind) = MobKind::parse(name).filter(|kind| kind.is_hostile()) else {
                    continue;
                };
                let foot_y = surface_y + 1;
                if !is_clear_for_mob(world, x, foot_y, z, kind.height()) {
                    continue;
                }
                // Overworld monsters require block light level zero, including at night.
                if world.block_light_sync(x, foot_y, z) != 0 {
                    continue;
                }
                spawns.push((kind, [pos_xz[0], f64::from(foot_y), pos_xz[1]]));
                remaining -= 1;
                break; // at most one spawn per player per interval
            }
        }
    }

    spawns
}

fn dist2(a: [f64; 3], b: [f64; 3]) -> f64 {
    (a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)
}

#[cfg(test)]
mod tests {
    use rand::{SeedableRng, rngs::StdRng};
    use uuid::Uuid;

    use super::*;
    use crate::{config::WorldConfig, players::JoinInfo};

    fn make_player(id: i32, game_mode: u8, pos: [f64; 3]) -> PlayerSnapshot {
        PlayerSnapshot {
            entity_id: id,
            uuid: Uuid::from_u128(id as u128),
            username: format!("P{id}"),
            game_mode,
            x: pos[0],
            y: pos[1],
            z: pos[2],
            yaw: 0.0,
            pitch: 0.0,
            on_ground: true,
            sneaking: false,
            sprinting: false,
            sleeping: None,
            dimension: Dimension::Overworld,
            view_distance: crate::players::DEFAULT_VIEW_DISTANCE,
        }
    }

    #[test]
    fn mob_kind_ids_health_and_parsing() {
        assert_eq!(MobKind::parse("minecraft:cod"), Some(MobKind::Cod));
        assert_eq!(MobKind::Cod.type_id(), 27);
        assert_eq!(MobKind::Cod.max_health(), 3.0);
        assert_eq!(MobKind::Cow.type_id(), 30);
        assert_eq!(MobKind::Pig.type_id(), 100);
        assert_eq!(MobKind::Sheep.type_id(), 111);
        assert_eq!(MobKind::Chicken.type_id(), 26);
        assert_eq!(MobKind::Zombie.type_id(), 150);
        assert_eq!(MobKind::Skeleton.type_id(), 115);
        assert_eq!(MobKind::Creeper.type_id(), 32);
        assert_eq!(MobKind::Spider.type_id(), 124);

        assert_eq!(MobKind::Cow.max_health(), 10.0);
        assert_eq!(MobKind::Pig.max_health(), 10.0);
        assert_eq!(MobKind::Sheep.max_health(), 8.0);
        assert_eq!(MobKind::Chicken.max_health(), 4.0);
        assert_eq!(MobKind::Zombie.max_health(), 20.0);
        assert_eq!(MobKind::Skeleton.max_health(), 20.0);
        assert_eq!(MobKind::Creeper.max_health(), 20.0);
        assert_eq!(MobKind::Spider.max_health(), 16.0);

        assert_eq!(MobKind::parse("cow"), Some(MobKind::Cow));
        assert_eq!(MobKind::parse("minecraft:ZOMBIE"), Some(MobKind::Zombie));
        assert_eq!(MobKind::parse("minecraft:creeper"), Some(MobKind::Creeper));
        assert_eq!(MobKind::parse("ender_dragon"), None);
    }

    #[test]
    fn cod_natural_spawns_obey_biome_water_and_cap() {
        let world = World::open(WorldConfig {
            path: std::env::temp_dir().join(format!("tsr-cod-spawn-{}", rand::random::<u64>())),
            ..WorldConfig::default()
        }).unwrap();
        let ocean = world.with_generation_seed(|| {
            (-16..=16).flat_map(|x| (-16..=16).map(move |z| (x * 128, z * 128)))
                .find(|&(x, z)| {
                    crate::aqua_mobs::spawn_entries(terrain::biome_at(x, z).name(), crate::aqua_mobs::SpawnCategory::WaterAmbient)
                        .iter().any(|e| e.kind == crate::aqua_mobs::AquaKind::Cod)
                        && terrain::column(x, z).height < 50
                }).expect("a deep cod biome")
        });
        let players = vec![make_player(1, 0, [f64::from(ocean.0), 64.0, f64::from(ocean.1)])];
        let (cx, cz) = (ocean.0.div_euclid(16), ocean.1.div_euclid(16));
        for x in cx - 2..=cx + 2 {
            for z in cz - 2..=cz + 2 {
                world.chunk_packet_sync_in(Dimension::Overworld, x, z).unwrap();
            }
        }
        let mut rng = StdRng::seed_from_u64(712);
        let spawns = world.with_generation_seed(|| {
            (0..1000).find_map(|n| {
                let fish = plan_cod_spawns(n * 20, &players, &world, 0, &mut rng);
                (!fish.is_empty()).then_some(fish)
            }).expect("cod should spawn in a deep ocean")
        });
        for pos in spawns {
            let (x, y, z) = (pos[0] as i32, pos[1] as i32, pos[2] as i32);
            assert!(world.block_state_sync(x, y, z).is_ok_and(blocks::is_water_state));
            assert!(crate::aqua_mobs::spawn_entries(terrain::biome_at(x, z).name(), crate::aqua_mobs::SpawnCategory::WaterAmbient)
                .iter().any(|e| e.kind == crate::aqua_mobs::AquaKind::Cod));
        }
        assert!(plan_cod_spawns(20, &players, &world, usize::MAX, &mut rng).is_empty());
        let _ = std::fs::remove_dir_all(world.root());
    }

    #[test]
    fn damage_scales_by_difficulty() {
        assert_eq!(MobKind::Zombie.melee_damage(Difficulty::Peaceful), 0.0);
        assert_eq!(MobKind::Zombie.melee_damage(Difficulty::Easy), 2.5);
        assert_eq!(MobKind::Zombie.melee_damage(Difficulty::Normal), 3.0);
        assert_eq!(MobKind::Zombie.melee_damage(Difficulty::Hard), 4.5);

        assert_eq!(MobKind::Spider.melee_damage(Difficulty::Peaceful), 0.0);
        assert_eq!(MobKind::Spider.melee_damage(Difficulty::Easy), 2.0);
        assert_eq!(MobKind::Spider.melee_damage(Difficulty::Normal), 2.0);
        assert_eq!(MobKind::Spider.melee_damage(Difficulty::Hard), 3.0);

        assert_eq!(MobKind::Skeleton.melee_damage(Difficulty::Normal), 2.0);
        assert_eq!(MobKind::Skeleton.melee_damage(Difficulty::Hard), 3.0);
        assert_eq!(MobKind::Cow.melee_damage(Difficulty::Hard), 0.0);
    }

    #[test]
    fn ai_targets_nearest_survival_or_adventure_within_range() {
        let players = vec![
            make_player(1, 1, [2.0, 65.0, 0.0]),  // creative: ignored
            make_player(2, 3, [3.0, 65.0, 0.0]),  // spectator: ignored
            make_player(3, 0, [14.0, 65.0, 0.0]), // survival at 14
            make_player(4, 2, [8.0, 65.0, 0.0]),  // adventure at 8 (nearest valid)
            make_player(5, 0, [20.0, 65.0, 0.0]), // out of 16-block range
        ];
        let target = find_hostile_target([0.0, 65.0, 0.0], &players, AGGRO_RANGE).unwrap();
        assert_eq!(target.entity_id, 4);

        let far_only = vec![make_player(5, 0, [17.0, 65.0, 0.0])];
        assert!(find_hostile_target([0.0, 65.0, 0.0], &far_only, AGGRO_RANGE).is_none());
    }

    #[test]
    fn passive_panic_and_creeper_fuse_and_zombie_melee() {
        let mut rng = StdRng::seed_from_u64(42);
        let mut cow = MobState::new(MobKind::Cow, false);
        cow.on_hurt(&mut rng);
        assert_eq!(cow.panic_ticks, PANIC_DURATION_TICKS);
        let out = step_mob_ai(&mut cow, 1, [0.0, 65.0, 0.0], 0.0, &[], Difficulty::Normal, false, &mut rng);
        let speed = out.desired_move[0].hypot(out.desired_move[1]);
        assert!((speed - MobKind::Cow.panic_speed()).abs() < 1e-6);

        // Zombie melee hits adjacent survival player and respects cooldown.
        let mut zombie = MobState::new(MobKind::Zombie, false);
        let victim = vec![make_player(10, 0, [1.0, 65.0, 0.0])];
        let hit1 = step_mob_ai(&mut zombie, 2, [0.0, 65.0, 0.0], 0.0, &victim, Difficulty::Normal, false, &mut rng);
        let melee = hit1.melee_attack.expect("zombie should strike");
        assert_eq!(melee.target_entity_id, 10);
        assert_eq!(melee.amount, 3.0);
        let hit2 = step_mob_ai(&mut zombie, 2, [0.0, 65.0, 0.0], 0.0, &victim, Difficulty::Normal, false, &mut rng);
        assert!(hit2.melee_attack.is_none()); // on cooldown

        // Creeper fuses over 30 ticks when within 3 blocks, and defuses when target retreats > 7 blocks.
        let mut creeper = MobState::new(MobKind::Creeper, false);
        let close = vec![make_player(10, 0, [2.0, 65.0, 0.0])];
        let first = step_mob_ai(&mut creeper, 3, [0.0, 65.0, 0.0], 0.0, &close, Difficulty::Normal, false, &mut rng);
        assert_eq!(first.swell_changed, Some(true));
        assert!(!first.explode);
        let far = vec![make_player(10, 0, [10.0, 65.0, 0.0])];
        let defuse = step_mob_ai(&mut creeper, 3, [0.0, 65.0, 0.0], 0.0, &far, Difficulty::Normal, false, &mut rng);
        assert_eq!(defuse.swell_changed, Some(false));
        assert_eq!(creeper.fuse, 0);

        let mut exploded = false;
        for _ in 0..CREEPER_FUSE_TICKS {
            let res = step_mob_ai(&mut creeper, 3, [0.0, 65.0, 0.0], 0.0, &close, Difficulty::Normal, false, &mut rng);
            exploded |= res.explode;
        }
        assert!(exploded);
    }

    #[test]
    fn loot_drop_ranges_match_spec() {
        let mut rng = StdRng::seed_from_u64(12345);
        for _ in 0..200 {
            let cow = roll_loot(MobKind::Cow, &mut rng);
            let beef = cow.iter().find(|s| s.item_id == ITEM_BEEF).map_or(0, |s| s.count);
            let leather = cow.iter().find(|s| s.item_id == ITEM_LEATHER).map_or(0, |s| s.count);
            assert!((1..=3).contains(&beef));
            assert!((0..=2).contains(&leather));

            let pig = roll_loot(MobKind::Pig, &mut rng);
            let pork = pig.iter().find(|s| s.item_id == ITEM_PORKCHOP).map_or(0, |s| s.count);
            assert!((1..=3).contains(&pork));

            let sheep = roll_loot(MobKind::Sheep, &mut rng);
            let wool = sheep.iter().find(|s| s.item_id == ITEM_WHITE_WOOL).map_or(0, |s| s.count);
            let mutton = sheep.iter().find(|s| s.item_id == ITEM_MUTTON).map_or(0, |s| s.count);
            assert_eq!(wool, 1);
            assert!((1..=2).contains(&mutton));

            let chicken = roll_loot(MobKind::Chicken, &mut rng);
            let meat = chicken.iter().find(|s| s.item_id == ITEM_CHICKEN).map_or(0, |s| s.count);
            let feather = chicken.iter().find(|s| s.item_id == ITEM_FEATHER).map_or(0, |s| s.count);
            assert_eq!(meat, 1);
            assert!((0..=2).contains(&feather));

            let zombie = roll_loot(MobKind::Zombie, &mut rng);
            let flesh = zombie.iter().find(|s| s.item_id == ITEM_ROTTEN_FLESH).map_or(0, |s| s.count);
            assert!((0..=2).contains(&flesh));

            let skeleton = roll_loot(MobKind::Skeleton, &mut rng);
            let bone = skeleton.iter().find(|s| s.item_id == ITEM_BONE).map_or(0, |s| s.count);
            let arrow = skeleton.iter().find(|s| s.item_id == ITEM_ARROW).map_or(0, |s| s.count);
            assert!((0..=2).contains(&bone));
            assert!((0..=2).contains(&arrow));

            let spider = roll_loot(MobKind::Spider, &mut rng);
            let string = spider.iter().find(|s| s.item_id == ITEM_STRING).map_or(0, |s| s.count);
            assert!((0..=2).contains(&string));

            let creeper = roll_loot(MobKind::Creeper, &mut rng);
            let powder = creeper.iter().find(|s| s.item_id == ITEM_GUNPOWDER).map_or(0, |s| s.count);
            assert!((0..=2).contains(&powder));
        }
    }

    #[test]
    fn spawn_caps_and_despawn_rules() {
        assert_eq!(passive_cap(0), 0);
        assert_eq!(passive_cap(2), 20);
        assert_eq!(hostile_cap(2), 30);

        // Peaceful despawns all hostiles (even persistent ones), never passive.
        assert!(should_despawn_hostile(MobKind::Zombie, true, Difficulty::Peaceful, 18_000, Some(100.0)));
        assert!(!should_despawn_hostile(MobKind::Cow, false, Difficulty::Peaceful, 18_000, Some(99999.0)));

        // Zombies/skeletons no longer despawn in daytime (they burn instead).
        assert!(!should_despawn_hostile(MobKind::Zombie, false, Difficulty::Normal, 6_000, Some(100.0)));
        assert!(!should_despawn_hostile(MobKind::Skeleton, false, Difficulty::Normal, 6_000, Some(100.0)));
        assert!(!should_despawn_hostile(MobKind::Spider, false, Difficulty::Normal, 6_000, Some(100.0)));
        assert!(!should_despawn_hostile(MobKind::Zombie, true, Difficulty::Normal, 6_000, Some(100.0)));

        // Distance > 128 despawns non-persistent hostiles even at night.
        assert!(should_despawn_hostile(MobKind::Creeper, false, Difficulty::Normal, 18_000, Some(130.0 * 130.0)));
        assert!(!should_despawn_hostile(MobKind::Creeper, false, Difficulty::Normal, 18_000, Some(100.0 * 100.0)));

        let world = World::open(WorldConfig {
            path: std::env::temp_dir().join(format!("rustmc-mobs-cap-{}", rand::random::<u64>())),
            ..WorldConfig::default()
        })
        .unwrap();
        let players = vec![make_player(1, 0, [0.5, 65.0, 0.5])];
        let mut rng = StdRng::seed_from_u64(99);
        // At cap: nothing spawns.
        assert!(plan_natural_spawns(200, &players, &world, Difficulty::Normal, 18_000, true, 10, 15, &mut rng).is_empty());
        // doMobSpawning false: nothing spawns.
        assert!(plan_natural_spawns(200, &players, &world, Difficulty::Normal, 18_000, false, 0, 0, &mut rng).is_empty());
        // Peaceful: passive can spawn, hostiles cannot.
        let peaceful_spawns = plan_natural_spawns(200, &players, &world, Difficulty::Peaceful, 18_000, true, 0, 0, &mut rng);
        assert!(peaceful_spawns.iter().all(|(k, _)| k.is_passive()));
        // Night with 0 hostiles: spawns at least one hostile at 24..64 blocks.
        let mut hostile_spawns = Vec::new();
        for step in 0..10 {
            hostile_spawns.extend(plan_natural_spawns(
                step * 20 + 20,
                &players,
                &world,
                Difficulty::Normal,
                18_000,
                true,
                10,
                0,
                &mut rng,
            ));
        }
        assert!(!hostile_spawns.is_empty());
        for (kind, pos) in hostile_spawns {
            assert!(kind.is_hostile());
            let (x, y, z) = (pos[0].floor() as i32, pos[1].floor() as i32, pos[2].floor() as i32);
            let biome = terrain::biome_at(x, z);
            assert!(crate::hostile_mobs::monster_spawn_list(biome.name()).iter().any(|entry| entry.0 == kind.name()));
            assert_eq!(world.block_light_sync(x, y, z), 0);
            let d = (pos[0] - 0.5).hypot(pos[2] - 0.5);
            assert!(d >= HOSTILE_MIN_SPAWN_DIST - 1.0 && d <= HOSTILE_MAX_SPAWN_DIST + 2.0, "dist = {d}");
        }
        let _ = std::fs::remove_dir_all(world.root());
    }

    #[test]
    fn creeper_explosion_radius_griefing_and_player_damage() {
        let center = [0.5, 65.0, 0.5];
        let positions = explosion_block_positions(center, CREEPER_EXPLOSION_RADIUS);
        assert!(!positions.is_empty());
        for &(bx, by, bz) in &positions {
            let d = dist2(center, [bx as f64 + 0.5, by as f64 + 0.5, bz as f64 + 0.5]).sqrt();
            assert!(d <= f64::from(CREEPER_EXPLOSION_RADIUS) + 1e-9);
        }
        assert!(!is_explosion_breakable(blocks::BEDROCK));
        assert!(!is_explosion_breakable(blocks::OBSIDIAN));
        assert!(is_explosion_breakable(blocks::GRASS_BLOCK));
        assert!(is_explosion_breakable(blocks::DIRT));

        // Distance falloff & difficulty scaling.
        let close_normal = explosion_damage(center, [1.5, 65.0, 0.5], 3.0, Difficulty::Normal);
        let far_normal = explosion_damage(center, [5.0, 65.0, 0.5], 3.0, Difficulty::Normal);
        let out_of_range = explosion_damage(center, [7.0, 65.0, 0.5], 3.0, Difficulty::Normal);
        assert!(close_normal > far_normal && far_normal > 0.0);
        assert_eq!(out_of_range, 0.0);
        assert_eq!(explosion_damage(center, [1.5, 65.0, 0.5], 3.0, Difficulty::Peaceful), 0.0);
        assert!(explosion_damage(center, [1.5, 65.0, 0.5], 3.0, Difficulty::Hard) > close_normal);

        // mobGriefing=false keeps blocks intact; mobGriefing=true removes them and damages player.
        let world = World::open(WorldConfig {
            path: std::env::temp_dir().join(format!("rustmc-creeper-{}", rand::random::<u64>())),
            ..WorldConfig::default()
        })
        .unwrap();
        world.set_block_sync(0, 64, 0, blocks::GRASS_BLOCK).unwrap();
        let players = PlayerRegistry::new();
        let pid = players.allocate_entity_id();
        let (mut pkt_rx, mut cmd_rx) = players
            .join_with_commands(
                JoinInfo {
                    entity_id: pid,
                    uuid: Uuid::from_u128(77),
                    username: "Victim".into(),
                    properties: Vec::new(),
                    game_mode: 0,
                    x: 2.5,
                    y: 65.0,
                    z: 0.5,
                    yaw: 0.0,
                    pitch: 0.0,
                },
                None,
            )
            .unwrap();

        let broken_no_grief = explode_creeper(center, 99, &world, &players, Difficulty::Normal, false);
        assert_eq!(broken_no_grief, 0);
        assert_eq!(world.block_state_sync(0, 64, 0).unwrap(), blocks::GRASS_BLOCK);
        assert!(matches!(cmd_rx.try_recv().unwrap(), PlayerCommand::Damage { source: DamageSource::Explosion, .. }));
        assert_eq!(pkt_rx.try_recv().unwrap().id, play::SERVER_EXPLOSION_ID);

        let broken_grief = explode_creeper(center, 99, &world, &players, Difficulty::Normal, true);
        assert!(broken_grief > 0);
        assert_eq!(world.block_state_sync(0, 64, 0).unwrap(), blocks::AIR);
        let _ = std::fs::remove_dir_all(world.root());
    }

    #[test]
    fn metadata_packets_match_1_21_11_layout() {
        let sheep = MobState::new(MobKind::Sheep, false);
        let bytes = encode_mob_spawn_metadata(5, &sheep, 8.0);
        let mut expected = vec![5, META_LIVING_HEALTH, SERIALIZER_FLOAT as u8];
        expected.extend_from_slice(&8.0_f32.to_be_bytes());
        // AgeableMob baby flag (16, boolean=false) precedes the wool byte.
        expected.extend_from_slice(&[16, 8, 0, META_SHEEP_WOOL, SERIALIZER_BYTE as u8, 0, 0xff]);
        assert_eq!(bytes, expected);

        let swell = encode_creeper_swell_metadata(7, true);
        assert_eq!(swell, vec![7, META_CREEPER_SWELL_DIR, SERIALIZER_INT as u8, 1, 0xff]);
    }

    #[test]
    fn skeleton_ranged_cooldown_los_and_spacing() {
        let mut rng = StdRng::seed_from_u64(101);
        let mut skel = MobState::new(MobKind::Skeleton, true);
        let target_8 = vec![make_player(10, 0, [8.0, 65.0, 0.0])];

        // Clear LOS at 8 blocks: holds position and fires immediately, setting 20..=40 tick cooldown.
        let out = step_mob_ai_with_world(
            &mut skel,
            2,
            [0.0, 65.0, 0.0],
            0.0,
            &target_8,
            Difficulty::Normal,
            false,
            &|_, _, _| false,
            &mut rng,
        );
        assert!(out.melee_attack.is_none());
        let shot = out.ranged_attack.expect("skeleton should shoot at 8 blocks");
        assert_eq!(shot.shooter_id, 2);
        assert!(shot.vel[0] > 0.5);
        assert_eq!(out.desired_move, [0.0, 0.0]);
        assert!((SKELETON_COOLDOWN_MIN..=SKELETON_COOLDOWN_MAX).contains(&skel.attack_cooldown));
        let cooldown = skel.attack_cooldown;

        // Does not fire again until cooldown ticks down to zero.
        for _ in 0..cooldown - 1 {
            let o = step_mob_ai_with_world(
                &mut skel,
                2,
                [0.0, 65.0, 0.0],
                0.0,
                &target_8,
                Difficulty::Normal,
                false,
                &|_, _, _| false,
                &mut rng,
            );
            assert!(o.ranged_attack.is_none());
        }
        let next = step_mob_ai_with_world(
            &mut skel,
            2,
            [0.0, 65.0, 0.0],
            0.0,
            &target_8,
            Difficulty::Normal,
            false,
            &|_, _, _| false,
            &mut rng,
        );
        assert!(next.ranged_attack.is_some());

        // Solid wall between skeleton and player blocks LOS: approaches instead of shooting.
        skel.attack_cooldown = 0;
        let wall = |x: i32, _y: i32, _z: i32| x == 4;
        let blocked = step_mob_ai_with_world(
            &mut skel,
            2,
            [0.0, 65.0, 0.0],
            0.0,
            &target_8,
            Difficulty::Normal,
            false,
            &wall,
            &mut rng,
        );
        assert!(blocked.ranged_attack.is_none());
        assert!(blocked.desired_move[0] > 0.0);

        // Closer than 6 blocks: backs away.
        let target_3 = vec![make_player(10, 0, [3.0, 65.0, 0.0])];
        let close = step_mob_ai_with_world(
            &mut skel,
            2,
            [0.0, 65.0, 0.0],
            0.0,
            &target_3,
            Difficulty::Normal,
            false,
            &|_, _, _| false,
            &mut rng,
        );
        assert!(close.desired_move[0] < 0.0);

        // Farther than 10 blocks (at 13): approaches while still firing within 15 blocks.
        skel.attack_cooldown = 0;
        let target_13 = vec![make_player(10, 0, [13.0, 65.0, 0.0])];
        let far = step_mob_ai_with_world(
            &mut skel,
            2,
            [0.0, 65.0, 0.0],
            0.0,
            &target_13,
            Difficulty::Normal,
            false,
            &|_, _, _| false,
            &mut rng,
        );
        assert!(far.desired_move[0] > 0.0);
        assert!(far.ranged_attack.is_some());

        // Beyond 15 blocks (at 15.5, still within AGGRO_RANGE 16): approaches and does not shoot.
        skel.attack_cooldown = 0;
        let target_155 = vec![make_player(10, 0, [15.5, 65.0, 0.0])];
        let too_far = step_mob_ai_with_world(
            &mut skel,
            2,
            [0.0, 65.0, 0.0],
            0.0,
            &target_155,
            Difficulty::Normal,
            false,
            &|_, _, _| false,
            &mut rng,
        );
        assert!(too_far.desired_move[0] > 0.0);
        assert!(too_far.ranged_attack.is_none());
    }
}
