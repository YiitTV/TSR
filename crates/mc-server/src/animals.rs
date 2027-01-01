//! Shared animal systems (wave 9 B): Ageable babies, breeding, tempting,
//! taming, leads, variants, riding data and data-driven creature spawning.
//!
//! Pure rules, state, metadata/packet encoding and the movement step live
//! here; the manager integration (ticking, interaction, spawning) lives in
//! `entities/animal_ext.rs`.
//!
//! Ids verified against 1.21.11 `entities.json`, `items.json` and
//! `protocol.json` (protocol 774):
//! * entity types: chicken 26, cow 30, pig 100, sheep 111, rabbit 108, wolf 148,
//!   cat 21, ocelot 91, parrot 98, fox 54, horse 66, donkey 36, mule 87,
//!   llama 78, trader_llama 134, skeleton_horse 116, zombie_horse 151,
//!   camel 19, strider 129
//! * metadata serializers: byte 0, int 1, long 2, float 3, boolean 8,
//!   optional_uuid 13, optional_unsigned_int 19, cat_variant 21, cow_variant 22,
//!   wolf_variant 23, wolf_sound_variant 24, pig_variant 26, chicken_variant 27
//! * metadata indexes (Entity 0-7, LivingEntity 8-14, Mob 15, AgeableMob baby 16):
//!   sheep wool 17; cow variant 17; pig boost 17 + variant 18; chicken variant 17;
//!   tamable flags 17 (1 sitting, 4 tamed) + owner 18; wolf interested 19, collar 20,
//!   anger 21, variant 22, sound variant 23; cat variant 19, lying 20, relax 21,
//!   collar 22; ocelot trusting 17; parrot variant 19; fox type 17, flags 18,
//!   trusted 19/20; rabbit type 17; horse flags 17 (2 tame, 8 bred, 16 eating,
//!   32 standing, 64 mouth open), horse variant 18; donkey/mule/llama chest 18,
//!   llama strength 19 + variant 20; camel dash 18, pose tick 19; strider
//!   boost 17 + suffocating 18
//! * packets: Set Entity Link 0x62 (`i32 entity, i32 holder`, 0 = detached),
//!   Open Horse Screen 0x28, Set Equipment 0x64, Set Passengers 0x69,
//!   Entity Event 0x22; serverbound Move Vehicle 0x21, Player Input 0x2a,
//!   Player Command 0x29 (3 start jump, 4 stop jump, 5 open vehicle inventory).

use mc_protocol::{codec::PacketWriter, play};
use rand::Rng;
use uuid::Uuid;

use crate::{
    animal_spawn_data::ANIMAL_SPAWNS,
    animal_variant_data as vdata,
    inventory::ItemStack,
    mobs::{MobKind, MobState, MobStepOutcome},
};

// ---------------------------------------------------------------------------
// Packet ids and metadata serializers
// ---------------------------------------------------------------------------

pub const SERVER_SET_ENTITY_LINK_ID: i32 = 0x62;
pub const SERVER_OPEN_HORSE_SCREEN_ID: i32 = 0x28;
pub const SERVER_SET_EQUIPMENT_ID: i32 = 0x64;
pub const SERVER_SET_PASSENGERS_ID: i32 = 0x69;
pub const SERVER_ENTITY_EVENT_ID: i32 = 0x22;
pub const CLIENT_MOVE_VEHICLE_ID: i32 = 0x21;

pub const SER_BYTE: i32 = 0;
pub const SER_INT: i32 = 1;
pub const SER_LONG: i32 = 2;
pub const SER_BOOL: i32 = 8;
pub const SER_OPT_UUID: i32 = 13;
pub const SER_OPT_UINT: i32 = 19;
pub const SER_CAT_VARIANT: i32 = 21;
pub const SER_COW_VARIANT: i32 = 22;
pub const SER_WOLF_VARIANT: i32 = 23;
pub const SER_WOLF_SOUND_VARIANT: i32 = 24;
pub const SER_PIG_VARIANT: i32 = 26;
pub const SER_CHICKEN_VARIANT: i32 = 27;

/// Entity Event ids used by animals.
pub const EVENT_TAME_FAIL: i8 = 6;
pub const EVENT_TAME_SUCCESS: i8 = 7;
pub const EVENT_WOLF_SHAKE: i8 = 8;
pub const EVENT_LOVE_HEARTS: i8 = 18;

/// Equipment slot ids of 1.21.11 (`EquipmentSlot` order).
pub const SLOT_BODY: i8 = 6;
pub const SLOT_SADDLE: i8 = 7;

// ---------------------------------------------------------------------------
// Tunables (vanilla values)
// ---------------------------------------------------------------------------

/// Age of a newborn (ticks until adulthood, negative).
pub const BABY_AGE: i32 = -24_000;
/// Breeding cooldown after mating.
pub const BREED_COOLDOWN: i32 = 6_000;
/// Ticks an animal stays in love after being fed.
pub const LOVE_TICKS: i32 = 600;
/// Ticks two lovers must stand close to each other before breeding.
pub const BREED_DELAY: u16 = 60;
/// Distance at which a lead snaps.
pub const LEASH_BREAK_DISTANCE: f64 = 10.0;
/// Distance beyond which a leashed animal is pulled towards its holder.
pub const LEASH_PULL_DISTANCE: f64 = 6.0;
/// Tempt range for animals following a held food item.
pub const TEMPT_RANGE: f64 = 10.0;
/// Distance at which a tamed animal starts following its owner.
pub const FOLLOW_START: f64 = 10.0;
/// Distance beyond which a tamed animal teleports to its owner.
pub const TELEPORT_DISTANCE: f64 = 12.0;
/// Wolf max health wild / tamed.
pub const WOLF_HEALTH_WILD: f32 = 8.0;
pub const WOLF_HEALTH_TAMED: f32 = 40.0;
/// Wolf anger duration after being hurt.
pub const WOLF_ANGER_TICKS: i32 = 600;
pub const WOLF_BITE_DAMAGE: f32 = 4.0;

// ---------------------------------------------------------------------------
// Item ids (items.json 1.21.11)
// ---------------------------------------------------------------------------

pub const ITEM_APPLE: u32 = 893;
pub const ITEM_WHEAT: u32 = 952;
pub const ITEM_WHEAT_SEEDS: u32 = 951;
pub const ITEM_MELON_SEEDS: u32 = 1109;
pub const ITEM_PUMPKIN_SEEDS: u32 = 1108;
pub const ITEM_BEETROOT_SEEDS: u32 = 1288;
pub const ITEM_TORCHFLOWER_SEEDS: u32 = 1285;
pub const ITEM_PITCHER_POD: u32 = 1286;
pub const ITEM_CARROT: u32 = 1227;
pub const ITEM_POTATO: u32 = 1228;
pub const ITEM_BEETROOT: u32 = 1287;
pub const ITEM_GOLDEN_APPLE: u32 = 986;
pub const ITEM_ENCHANTED_GOLDEN_APPLE: u32 = 987;
pub const ITEM_GOLDEN_CARROT: u32 = 1232;
pub const ITEM_SUGAR: u32 = 1084;
pub const ITEM_HAY_BLOCK: u32 = 504;
pub const ITEM_DANDELION: u32 = 229;
pub const ITEM_BONE: u32 = 1083;
pub const ITEM_RABBIT_FOOT: u32 = 1252;
pub const ITEM_RABBIT_HIDE: u32 = 1253;
pub const ITEM_RAW_RABBIT: u32 = 1249;
pub const ITEM_SADDLE: u32 = 837;
pub const ITEM_LEAD: u32 = 1261;
pub const ITEM_SHEARS: u32 = 1105;
pub const ITEM_BUCKET: u32 = 1012;
pub const ITEM_MILK_BUCKET: u32 = 1018;
pub const ITEM_EGG: u32 = 1031;
pub const ITEM_COD: u32 = 1057;
pub const ITEM_SALMON: u32 = 1058;
pub const ITEM_SWEET_BERRIES: u32 = 1373;
pub const ITEM_GLOW_BERRIES: u32 = 1374;
pub const ITEM_WARPED_FUNGUS: u32 = 250;
pub const ITEM_WARPED_FUNGUS_ON_A_STICK: u32 = 860;
pub const ITEM_CARROT_ON_A_STICK: u32 = 859;
pub const ITEM_CACTUS: u32 = 340;
pub const ITEM_CHEST: u32 = 331;
pub const ITEM_COOKIE: u32 = 1102;
pub const ITEM_WOLF_ARMOR: u32 = 890;
pub const ITEM_LEATHER: u32 = 1017;
pub const ITEM_FEATHER: u32 = 949;
pub const ITEM_MUTTON: u32 = 1264;
pub const ITEM_CHICKEN: u32 = 1112;
pub const ITEM_BEEF: u32 = 1110;
pub const ITEM_PORKCHOP: u32 = 983;
pub const ITEM_ROTTEN_FLESH: u32 = 1114;
pub const ITEM_WHITE_WOOL: u32 = 213;
pub const ITEM_WHITE_CARPET: u32 = 505;
pub const ITEM_DYE_FIRST: u32 = 1066;
/// `leather, copper, iron, golden, diamond, netherite` horse armor items.
pub const HORSE_ARMOR_ITEMS: [u32; 6] = [1260, 1255, 1256, 1257, 1258, 1259];

/// Dye item (`white_dye`..`black_dye`) -> colour 0..15.
pub fn dye_color(item: u32) -> Option<u8> {
    (ITEM_DYE_FIRST..ITEM_DYE_FIRST + 16)
        .contains(&item)
        .then(|| (item - ITEM_DYE_FIRST) as u8)
}

/// Carpet item -> colour 0..15 (llama decor).
pub fn carpet_color(item: u32) -> Option<u8> {
    (ITEM_WHITE_CARPET..ITEM_WHITE_CARPET + 16)
        .contains(&item)
        .then(|| (item - ITEM_WHITE_CARPET) as u8)
}

fn is_raw_or_cooked_meat(item: u32) -> bool {
    // beef, cooked beef, porkchop, cooked porkchop, chicken, cooked chicken,
    // mutton, cooked mutton, rabbit, cooked rabbit, rotten flesh
    matches!(
        item,
        1110 | 1111 | 983 | 984 | 1112 | 1113 | 1264 | 1265 | 1249 | 1250 | 1114
    )
}

// ---------------------------------------------------------------------------
// Kind data
// ---------------------------------------------------------------------------

/// Kinds that carry an [`AnimalState`].
pub fn is_animal(kind: MobKind) -> bool {
    matches!(kind, MobKind::Cow | MobKind::Pig | MobKind::Sheep | MobKind::Chicken)
        || is_new_kind(kind)
}

/// The kinds added by this module.
pub fn is_new_kind(kind: MobKind) -> bool {
    matches!(kind, crate::mobs::animal_kinds!())
}

/// Kinds with an AgeableMob baby flag (metadata index 16).
pub fn is_ageable(kind: MobKind) -> bool {
    is_animal(kind) && !matches!(kind, MobKind::SkeletonHorse | MobKind::ZombieHorse)
}

pub fn is_horse_like(kind: MobKind) -> bool {
    matches!(
        kind,
        MobKind::Horse
            | MobKind::Donkey
            | MobKind::Mule
            | MobKind::SkeletonHorse
            | MobKind::ZombieHorse
            | MobKind::Camel
    )
}

pub fn is_llama(kind: MobKind) -> bool {
    matches!(kind, MobKind::Llama | MobKind::TraderLlama)
}

pub fn is_tamable(kind: MobKind) -> bool {
    matches!(kind, MobKind::Wolf | MobKind::Cat | MobKind::Parrot)
}

/// Can a player sit on it (needs a saddle where relevant)?
pub fn is_rideable(kind: MobKind) -> bool {
    is_horse_like(kind) || matches!(kind, MobKind::Pig | MobKind::Strider)
}

pub fn name(kind: MobKind) -> &'static str {
    match kind {
        MobKind::Rabbit => "rabbit",
        MobKind::Wolf => "wolf",
        MobKind::Cat => "cat",
        MobKind::Ocelot => "ocelot",
        MobKind::Parrot => "parrot",
        MobKind::Fox => "fox",
        MobKind::Horse => "horse",
        MobKind::Donkey => "donkey",
        MobKind::Mule => "mule",
        MobKind::Llama => "llama",
        MobKind::TraderLlama => "trader_llama",
        MobKind::SkeletonHorse => "skeleton_horse",
        MobKind::ZombieHorse => "zombie_horse",
        MobKind::Camel => "camel",
        MobKind::Strider => "strider",
        other => other.name(),
    }
}

pub fn display_name(kind: MobKind) -> &'static str {
    match kind {
        MobKind::Rabbit => "Rabbit",
        MobKind::Wolf => "Wolf",
        MobKind::Cat => "Cat",
        MobKind::Ocelot => "Ocelot",
        MobKind::Parrot => "Parrot",
        MobKind::Fox => "Fox",
        MobKind::Horse => "Horse",
        MobKind::Donkey => "Donkey",
        MobKind::Mule => "Mule",
        MobKind::Llama => "Llama",
        MobKind::TraderLlama => "Trader Llama",
        MobKind::SkeletonHorse => "Skeleton Horse",
        MobKind::ZombieHorse => "Zombie Horse",
        MobKind::Camel => "Camel",
        MobKind::Strider => "Strider",
        other => other.display_name(),
    }
}

pub fn type_id(kind: MobKind) -> i32 {
    match kind {
        MobKind::Rabbit => 108,
        MobKind::Wolf => 148,
        MobKind::Cat => 21,
        MobKind::Ocelot => 91,
        MobKind::Parrot => 98,
        MobKind::Fox => 54,
        MobKind::Horse => 66,
        MobKind::Donkey => 36,
        MobKind::Mule => 87,
        MobKind::Llama => 78,
        MobKind::TraderLlama => 134,
        MobKind::SkeletonHorse => 116,
        MobKind::ZombieHorse => 151,
        MobKind::Camel => 19,
        MobKind::Strider => 129,
        other => other.type_id(),
    }
}

pub fn width(kind: MobKind) -> f64 {
    match kind {
        MobKind::Rabbit => 0.4,
        MobKind::Wolf | MobKind::Cat | MobKind::Ocelot | MobKind::Fox => 0.6,
        MobKind::Parrot => 0.5,
        MobKind::Horse | MobKind::Donkey | MobKind::Mule | MobKind::SkeletonHorse | MobKind::ZombieHorse => {
            1.3964844
        }
        MobKind::Llama | MobKind::TraderLlama | MobKind::Strider => 0.9,
        MobKind::Camel => 1.7,
        other => other.width(),
    }
}

pub fn height(kind: MobKind) -> f64 {
    match kind {
        MobKind::Rabbit => 0.5,
        MobKind::Wolf => 0.85,
        MobKind::Cat | MobKind::Ocelot | MobKind::Fox => 0.7,
        MobKind::Parrot => 0.9,
        MobKind::Horse | MobKind::Mule | MobKind::SkeletonHorse | MobKind::ZombieHorse => 1.6,
        MobKind::Donkey => 1.5,
        MobKind::Llama | MobKind::TraderLlama => 1.87,
        MobKind::Camel => 2.375,
        MobKind::Strider => 1.7,
        other => other.height(),
    }
}

/// Vanilla base max health (wild wolves use [`WOLF_HEALTH_WILD`]).
pub fn max_health(kind: MobKind) -> f32 {
    match kind {
        MobKind::Rabbit => 3.0,
        MobKind::Wolf => WOLF_HEALTH_WILD,
        MobKind::Cat | MobKind::Ocelot => 10.0,
        MobKind::Parrot => 6.0,
        MobKind::Fox => 10.0,
        // Horses roll 15..=30 in vanilla; the base stands in for the mean.
        MobKind::Horse | MobKind::Donkey | MobKind::Mule | MobKind::SkeletonHorse | MobKind::ZombieHorse => 22.0,
        MobKind::Llama | MobKind::TraderLlama => 22.0,
        MobKind::Camel => 32.0,
        MobKind::Strider => 20.0,
        other => other.max_health(),
    }
}

/// Walk speed in blocks per tick (attribute movement speed).
pub fn walk_speed(kind: MobKind) -> f64 {
    match kind {
        MobKind::Rabbit => 0.15,
        MobKind::Wolf => 0.15,
        MobKind::Cat | MobKind::Ocelot => 0.12,
        MobKind::Parrot => 0.1,
        MobKind::Fox => 0.15,
        MobKind::Horse | MobKind::Donkey | MobKind::Mule => 0.1,
        MobKind::SkeletonHorse | MobKind::ZombieHorse => 0.1,
        MobKind::Llama | MobKind::TraderLlama => 0.09,
        MobKind::Camel => 0.08,
        MobKind::Strider => 0.085,
        other => other.walk_speed(),
    }
}

/// Size multiplier for babies (hitbox and render scale).
pub fn size_scale(mob: &MobState) -> f64 {
    if mob.animal.as_ref().is_some_and(|a| a.is_baby()) {
        0.5
    } else {
        1.0
    }
}

// ---------------------------------------------------------------------------
// Food and breeding rules
// ---------------------------------------------------------------------------

/// Food that puts the animal into love mode (breeding food).
pub fn is_breeding_food(kind: MobKind, item: u32) -> bool {
    match kind {
        MobKind::Cow | MobKind::Sheep => item == ITEM_WHEAT,
        MobKind::Pig => matches!(item, ITEM_CARROT | ITEM_POTATO | ITEM_BEETROOT),
        MobKind::Chicken => matches!(
            item,
            ITEM_WHEAT_SEEDS | ITEM_MELON_SEEDS | ITEM_PUMPKIN_SEEDS | ITEM_BEETROOT_SEEDS | ITEM_TORCHFLOWER_SEEDS | ITEM_PITCHER_POD
        ),
        MobKind::Rabbit => matches!(item, ITEM_CARROT | ITEM_GOLDEN_CARROT | ITEM_DANDELION),
        MobKind::Wolf => is_raw_or_cooked_meat(item),
        MobKind::Cat | MobKind::Ocelot => matches!(item, ITEM_COD | ITEM_SALMON),
        MobKind::Fox => matches!(item, ITEM_SWEET_BERRIES | ITEM_GLOW_BERRIES),
        MobKind::Horse | MobKind::Donkey => {
            matches!(item, ITEM_GOLDEN_APPLE | ITEM_ENCHANTED_GOLDEN_APPLE | ITEM_GOLDEN_CARROT)
        }
        MobKind::Llama | MobKind::TraderLlama => item == ITEM_HAY_BLOCK,
        MobKind::Camel => item == ITEM_CACTUS,
        MobKind::Strider => item == ITEM_WARPED_FUNGUS,
        MobKind::Mule | MobKind::Parrot | MobKind::SkeletonHorse | MobKind::ZombieHorse => false,
        _ => false,
    }
}

/// Healing/taming food for horse-likes and llamas that is not breeding food.
pub fn is_mount_feed(kind: MobKind, item: u32) -> bool {
    (is_horse_like(kind) && kind != MobKind::Camel && matches!(item, ITEM_SUGAR | ITEM_WHEAT | ITEM_APPLE | ITEM_HAY_BLOCK))
        || (is_llama(kind) && matches!(item, ITEM_WHEAT))
}

/// Items an animal is tempted by (follows while a player holds one).
pub fn is_tempt_item(kind: MobKind, item: u32) -> bool {
    match kind {
        MobKind::Pig => {
            is_breeding_food(kind, item) || item == ITEM_CARROT_ON_A_STICK
        }
        MobKind::Strider => item == ITEM_WARPED_FUNGUS || item == ITEM_WARPED_FUNGUS_ON_A_STICK,
        MobKind::Cat | MobKind::Ocelot => is_breeding_food(kind, item),
        MobKind::Cow | MobKind::Sheep | MobKind::Chicken | MobKind::Rabbit | MobKind::Llama
        | MobKind::TraderLlama | MobKind::Camel | MobKind::Fox => is_breeding_food(kind, item),
        _ => false,
    }
}

/// Which kind a baby of `a` x `b` is, if the pair can mate.
pub fn offspring_kind(a: MobKind, b: MobKind) -> Option<MobKind> {
    if a == b {
        return match a {
            MobKind::Mule | MobKind::Parrot | MobKind::SkeletonHorse | MobKind::ZombieHorse => None,
            other if is_animal(other) => Some(other),
            _ => None,
        };
    }
    match (a, b) {
        (MobKind::Horse, MobKind::Donkey) | (MobKind::Donkey, MobKind::Horse) => Some(MobKind::Mule),
        _ => None,
    }
}

/// Vanilla `getSpeedUpSecondsWhenFeeding`: seconds shaved off a baby's remaining growth.
pub fn feed_growth_ticks(age: i32) -> i32 {
    let remaining = (-age).max(0);
    (((remaining / 20) as f32 * 0.1) as i32) * 20
}

/// Sheep colour of a child from two parent colours (dye recipe mixes, else a parent).
pub fn mix_wool_color(a: u8, b: u8, rng: &mut impl Rng) -> u8 {
    // 0 white 1 orange 2 magenta 3 light_blue 4 yellow 5 lime 6 pink 7 gray
    // 8 light_gray 9 cyan 10 purple 11 blue 12 brown 13 green 14 red 15 black
    let key = (a.min(b), a.max(b));
    let mixed = match key {
        (0, 14) => Some(6),   // red + white -> pink
        (0, 11) => Some(3),   // blue + white -> light blue
        (0, 13) => Some(5),   // green + white -> lime
        (0, 15) => Some(7),   // black + white -> gray
        (0, 7) => Some(8),    // gray + white -> light gray
        (4, 14) => Some(1),   // red + yellow -> orange
        (11, 13) => Some(9),  // blue + green -> cyan
        (11, 14) => Some(10), // blue + red -> purple
        (6, 10) => Some(2),   // pink + purple -> magenta
        _ => None,
    };
    mixed.unwrap_or(if rng.gen_bool(0.5) { a } else { b })
}

/// Natural sheep colour roll (vanilla weights).
pub fn random_sheep_color(rng: &mut impl Rng) -> u8 {
    let roll: u32 = rng.gen_range(0..10_000);
    match roll {
        0..=499 => 15,      // black 5%
        500..=999 => 7,     // gray 5%
        1000..=1499 => 8,   // light gray 5%
        1500..=1799 => 12,  // brown 3%
        1800..=1815 => 6,   // pink 0.164%
        _ => 0,
    }
}

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

/// Navigation goal computed by the manager pass before the AI step.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Nav {
    pub target: Option<[f64; 3]>,
    /// Multiplier on the kind's walk speed.
    pub speed: f64,
    /// Stop when closer than this (blocks).
    pub stop_dist: f64,
}

/// Per-animal runtime state (stored in `MobState::animal`).
#[derive(Clone, Debug, PartialEq)]
pub struct AnimalState {
    /// `< 0` baby (ticks until adult), `> 0` breeding cooldown, `0` adult.
    pub age: i32,
    /// Ticks left in love mode.
    pub love: i32,
    pub breed_progress: u16,
    /// Variant registry index (cow/pig/chicken/wolf/cat), type (rabbit/fox),
    /// colour|marking<<8 (horse), variant (llama/parrot).
    pub variant: i32,
    pub sheared: bool,
    pub egg_timer: i32,
    pub owner: Option<Uuid>,
    pub tamed: bool,
    pub sitting: bool,
    /// Wolf anger ticks (`> 0` hostile to its target).
    pub anger: i32,
    pub collar: u8,
    pub saddled: bool,
    /// Body armor item id (horse armor, wolf armor, llama carpet), 0 = none.
    pub armor: u32,
    pub chest: bool,
    /// Carried chest contents (donkey/mule/llama).
    pub chest_items: Vec<ItemStack>,
    pub temper: i32,
    pub jump_strength: f32,
    /// Llama strength 1..=5.
    pub strength: u8,
    /// Entity id of the lead holder (player or knot).
    pub leash: Option<i32>,
    /// Player entity id currently riding.
    pub rider: Option<i32>,
    /// Remaining boost ticks / total (pig and strider).
    pub boost_ticks: i32,
    pub boost_total: i32,
    pub trusting: bool,
    /// Ticks until a wolf may bite again.
    pub attack_cooldown: u8,
    pub nav: Nav,
    /// Metadata entries last sent to viewers (without id/terminator).
    pub last_meta: Vec<u8>,
}

impl Default for AnimalState {
    fn default() -> Self {
        Self {
            age: 0,
            love: 0,
            breed_progress: 0,
            variant: 0,
            sheared: false,
            egg_timer: 6000,
            owner: None,
            tamed: false,
            sitting: false,
            anger: 0,
            collar: 14,
            saddled: false,
            armor: 0,
            chest: false,
            chest_items: Vec::new(),
            temper: 0,
            jump_strength: 0.7,
            strength: 1,
            leash: None,
            rider: None,
            boost_ticks: 0,
            boost_total: 0,
            trusting: false,
            attack_cooldown: 0,
            nav: Nav::default(),
            last_meta: Vec::new(),
        }
    }
}

impl AnimalState {
    pub fn new(kind: MobKind, rng: &mut impl Rng) -> Self {
        let mut state = Self::default();
        state.egg_timer = rng.gen_range(0..6000) + 6000;
        match kind {
            MobKind::Cow | MobKind::Pig | MobKind::Chicken => state.variant = VARIANT_TEMPERATE,
            MobKind::Wolf => state.variant = WOLF_PALE,
            MobKind::Cat => state.variant = rng.gen_range(0..CAT_VARIANTS),
            MobKind::Parrot => state.variant = rng.gen_range(0..5),
            MobKind::Rabbit => state.variant = rabbit_type(None, rng),
            MobKind::Horse => state.variant = rng.gen_range(0..7) | (rng.gen_range(0..5) << 8),
            MobKind::Llama | MobKind::TraderLlama => {
                state.variant = rng.gen_range(0..4);
                state.strength = rng.gen_range(1..=5);
            }
            _ => {}
        }
        if is_horse_like(kind) {
            state.jump_strength = rng.gen_range(0.4..=1.0);
        }
        if matches!(kind, MobKind::SkeletonHorse) {
            state.tamed = true;
        }
        state
    }

    pub fn is_baby(&self) -> bool {
        self.age < 0
    }

    /// Adult with no cooldown and not already in love.
    pub fn can_fall_in_love(&self) -> bool {
        self.age == 0 && self.love <= 0
    }

    pub fn is_in_love(&self) -> bool {
        self.love > 0
    }

    /// Ready to mate right now.
    pub fn can_mate(&self) -> bool {
        self.age == 0 && self.love > 0
    }

    /// Feeding a baby grows it faster; returns the ticks removed.
    pub fn feed_baby(&mut self) -> i32 {
        let ticks = feed_growth_ticks(self.age);
        self.age = (self.age + ticks).min(0);
        ticks
    }

    /// One tick of ageing/love/cooldown. Returns true when the age flipped
    /// between baby and adult (metadata must be re-sent).
    pub fn tick_age(&mut self) -> bool {
        let was_baby = self.age < 0;
        if self.age < 0 {
            self.age += 1;
        } else if self.age > 0 {
            self.age -= 1;
        }
        if self.love > 0 {
            self.love -= 1;
        } else {
            self.breed_progress = 0;
        }
        was_baby && self.age >= 0
    }

    /// State after a successful mating: cooldown, no love.
    pub fn after_breeding(&mut self) {
        self.age = BREED_COOLDOWN;
        self.love = 0;
        self.breed_progress = 0;
    }

    pub fn flags_byte(&self) -> u8 {
        u8::from(self.sitting) | if self.tamed { 4 } else { 0 }
    }

    /// Horse flags byte (metadata 17): tame 2, bred 8 (unused), eating 16, standing 32, mouth 64.
    pub fn horse_flags(&self) -> u8 {
        if self.tamed {
            2
        } else {
            0
        }
    }

    /// Is the mob controlled by a rider right now (stands still for the AI)?
    pub fn is_ridden(&self) -> bool {
        self.rider.is_some()
    }

    pub fn max_health_for(&self, kind: MobKind) -> f32 {
        if kind == MobKind::Wolf && self.tamed {
            WOLF_HEALTH_TAMED
        } else {
            max_health(kind)
        }
    }
}

pub const VARIANT_COLD: i32 = 0;
pub const VARIANT_TEMPERATE: i32 = 1;
pub const VARIANT_WARM: i32 = 2;
pub const WOLF_PALE: i32 = 3;
pub const CAT_VARIANTS: i32 = 11;
/// `cat_variant` registry index of `black` (swamp huts) and `all_black`.
pub const CAT_BLACK: i32 = 1;

// ---------------------------------------------------------------------------
// Variants
// ---------------------------------------------------------------------------

/// Cow/pig/chicken temperature variant for a biome (`registries.rs` order: cold, temperate, warm).
pub fn farm_variant(biome: &str) -> i32 {
    if vdata::COLD_FARM_BIOMES.contains(&biome) {
        VARIANT_COLD
    } else if vdata::WARM_FARM_BIOMES.contains(&biome) {
        VARIANT_WARM
    } else {
        VARIANT_TEMPERATE
    }
}

/// Wolf variant (`wolf_variant` registry index) for a spawn biome.
pub fn wolf_variant(biome: &str) -> i32 {
    vdata::WOLF_BIOME_VARIANTS
        .iter()
        .find(|(b, _)| *b == biome)
        .map(|(_, v)| *v)
        .unwrap_or(WOLF_PALE)
}

/// Rabbit type for a biome (0 brown, 1 white, 2 black, 3 black&white, 4 gold, 5 salt&pepper).
pub fn rabbit_type(biome: Option<&str>, rng: &mut impl Rng) -> i32 {
    let roll = rng.gen_range(0..100);
    if let Some(b) = biome {
        if vdata::WHITE_RABBIT_BIOMES.contains(&b) {
            return if roll < 80 { 1 } else { 3 };
        }
        if vdata::GOLD_RABBIT_BIOMES.contains(&b) {
            return 4;
        }
    }
    if roll < 50 {
        0
    } else if roll < 90 {
        5
    } else {
        2
    }
}

/// Fox type for a biome (0 red, 1 snow).
pub fn fox_type(biome: &str) -> i32 {
    i32::from(vdata::SNOW_FOX_BIOMES.contains(&biome))
}

/// Applies biome-dependent variants to a freshly spawned animal.
pub fn apply_biome_variant(kind: MobKind, state: &mut AnimalState, biome: &str, rng: &mut impl Rng) {
    match kind {
        MobKind::Cow | MobKind::Pig | MobKind::Chicken => state.variant = farm_variant(biome),
        MobKind::Wolf => state.variant = wolf_variant(biome),
        MobKind::Rabbit => state.variant = rabbit_type(Some(biome), rng),
        MobKind::Fox => state.variant = fox_type(biome),
        MobKind::Sheep => {}
        _ => {}
    }
}

/// Horse colour + marking child variant (vanilla: random parent colour, 1/3 mutation).
pub fn child_horse_variant(a: i32, b: i32, rng: &mut impl Rng) -> i32 {
    let color = match rng.gen_range(0..4) {
        0 => a & 0xff,
        1 => b & 0xff,
        _ => rng.gen_range(0..7),
    };
    let marking = (a >> 8) & 0xff;
    let marking = if rng.gen_bool(0.5) { marking } else { (b >> 8) & 0xff };
    color | (marking << 8)
}

// ---------------------------------------------------------------------------
// Metadata
// ---------------------------------------------------------------------------

fn put_entry(writer: &mut PacketWriter, index: u8, serializer: i32) {
    writer.put_u8(index);
    writer.put_varint(serializer);
}

/// Appends the Ageable/animal metadata entries of `mob` (no terminator).
pub fn put_spawn_metadata(writer: &mut PacketWriter, mob: &MobState) {
    let Some(a) = mob.animal.as_ref() else { return };
    writer.put_bytes(&metadata_entries(mob.kind, a));
}

/// All animal metadata entries, in index order, without id and terminator.
pub fn metadata_entries(kind: MobKind, a: &AnimalState) -> Vec<u8> {
    let mut w = PacketWriter::new();
    if is_ageable(kind) {
        put_entry(&mut w, 16, SER_BOOL);
        w.put_bool(a.is_baby());
    }
    let owner = |w: &mut PacketWriter| {
        put_entry(w, 17, SER_BYTE);
        w.put_i8(a.flags_byte() as i8);
        put_entry(w, 18, SER_OPT_UUID);
        match a.owner {
            Some(uuid) => {
                w.put_bool(true);
                w.put_uuid(uuid);
            }
            None => w.put_bool(false),
        }
    };
    match kind {
        MobKind::Sheep => {
            put_entry(&mut w, 17, SER_BYTE);
            w.put_i8((a.variant as u8 & 0x0f | if a.sheared { 0x10 } else { 0 }) as i8);
        }
        MobKind::Cow => {
            put_entry(&mut w, 17, SER_COW_VARIANT);
            w.put_varint(a.variant);
        }
        MobKind::Pig => {
            put_entry(&mut w, 17, SER_INT);
            w.put_varint(a.boost_total);
            put_entry(&mut w, 18, SER_PIG_VARIANT);
            w.put_varint(a.variant);
        }
        MobKind::Chicken => {
            put_entry(&mut w, 17, SER_CHICKEN_VARIANT);
            w.put_varint(a.variant);
        }
        MobKind::Wolf => {
            owner(&mut w);
            put_entry(&mut w, 19, SER_BOOL);
            w.put_bool(false);
            put_entry(&mut w, 20, SER_INT);
            w.put_varint(i32::from(a.collar));
            put_entry(&mut w, 21, SER_INT);
            w.put_varint(a.anger.max(0));
            put_entry(&mut w, 22, SER_WOLF_VARIANT);
            w.put_varint(a.variant);
            put_entry(&mut w, 23, SER_WOLF_SOUND_VARIANT);
            // `classic` in the wolf_sound_variant registry order.
            w.put_varint(2);
        }
        MobKind::Cat => {
            owner(&mut w);
            put_entry(&mut w, 19, SER_CAT_VARIANT);
            w.put_varint(a.variant);
            put_entry(&mut w, 20, SER_BOOL);
            w.put_bool(a.sitting && a.tamed);
            put_entry(&mut w, 21, SER_BOOL);
            w.put_bool(false);
            put_entry(&mut w, 22, SER_INT);
            w.put_varint(i32::from(a.collar));
        }
        MobKind::Ocelot => {
            put_entry(&mut w, 17, SER_BOOL);
            w.put_bool(a.trusting);
        }
        MobKind::Parrot => {
            owner(&mut w);
            put_entry(&mut w, 19, SER_INT);
            w.put_varint(a.variant);
        }
        MobKind::Fox => {
            put_entry(&mut w, 17, SER_INT);
            w.put_varint(a.variant);
            put_entry(&mut w, 18, SER_BYTE);
            w.put_i8(0);
        }
        MobKind::Rabbit => {
            put_entry(&mut w, 17, SER_INT);
            w.put_varint(a.variant);
        }
        MobKind::Horse | MobKind::Donkey | MobKind::Mule | MobKind::SkeletonHorse | MobKind::ZombieHorse
        | MobKind::Llama | MobKind::TraderLlama | MobKind::Camel => {
            put_entry(&mut w, 17, SER_BYTE);
            w.put_i8(a.horse_flags() as i8);
            match kind {
                MobKind::Horse => {
                    put_entry(&mut w, 18, SER_INT);
                    w.put_varint(a.variant);
                }
                MobKind::Donkey | MobKind::Mule => {
                    put_entry(&mut w, 18, SER_BOOL);
                    w.put_bool(a.chest);
                }
                MobKind::Llama | MobKind::TraderLlama => {
                    put_entry(&mut w, 18, SER_BOOL);
                    w.put_bool(a.chest);
                    put_entry(&mut w, 19, SER_INT);
                    w.put_varint(i32::from(a.strength));
                    put_entry(&mut w, 20, SER_INT);
                    w.put_varint(a.variant);
                }
                MobKind::Camel => {
                    put_entry(&mut w, 18, SER_BOOL);
                    w.put_bool(false);
                    put_entry(&mut w, 19, SER_LONG);
                    w.put_varlong(0);
                }
                _ => {}
            }
        }
        MobKind::Strider => {
            put_entry(&mut w, 17, SER_INT);
            w.put_varint(a.boost_total);
            put_entry(&mut w, 18, SER_BOOL);
            w.put_bool(false);
        }
        _ => {}
    }
    w.into_inner()
}

/// Full Set Entity Metadata payload for the animal entries (id + entries + terminator).
pub fn metadata_packet(id: i32, entries: &[u8]) -> Vec<u8> {
    let mut w = PacketWriter::new();
    w.put_varint(id);
    w.put_bytes(entries);
    w.put_u8(0xff);
    w.into_inner()
}

// ---------------------------------------------------------------------------
// Packets
// ---------------------------------------------------------------------------

/// Set Entity Link (leash): `holder` 0 detaches.
pub fn encode_set_entity_link(entity: i32, holder: i32) -> Vec<u8> {
    let mut w = PacketWriter::new();
    w.put_i32(entity);
    w.put_i32(holder);
    w.into_inner()
}

/// Set Passengers payload.
pub fn encode_set_passengers(vehicle: i32, passengers: &[i32]) -> Vec<u8> {
    let mut w = PacketWriter::new();
    w.put_varint(vehicle);
    w.put_varint(passengers.len() as i32);
    for p in passengers {
        w.put_varint(*p);
    }
    w.into_inner()
}

/// Open Horse Screen: window id, inventory columns, entity id.
///
/// 1.21.11 sends the number of chest *columns* (`AbstractHorse#getInventoryColumns`:
/// 0 for plain horses, 5 for chested donkeys/mules, llama strength); the
/// client builds `2 + 3 * columns` slots (saddle, armor, chest).
pub fn encode_open_horse_screen(window_id: u8, columns: i32, entity: i32) -> Vec<u8> {
    let mut w = PacketWriter::new();
    w.put_u8(window_id);
    w.put_varint(columns);
    w.put_i32(entity);
    w.into_inner()
}

/// Inventory columns shown by the horse screen.
pub fn inventory_columns(kind: MobKind, a: &AnimalState) -> i32 {
    if !a.chest {
        0
    } else if is_llama(kind) {
        i32::from(a.strength)
    } else {
        5
    }
}

fn put_stack(w: &mut PacketWriter, stack: ItemStack) {
    mc_protocol::slot::put_slot_data(w, &crate::enchant::to_slot(&stack));
}

/// Set Equipment for one slot (single entry, no continuation bit).
pub fn encode_equipment(entity: i32, slot: i8, item: u32) -> Vec<u8> {
    let mut w = PacketWriter::new();
    w.put_varint(entity);
    w.put_i8(slot);
    put_stack(&mut w, ItemStack::new(item, 1));
    w.into_inner()
}

/// Saddle + body armor equipment packets for `a` (only non-empty slots, one packet).
pub fn encode_gear(entity: i32, kind: MobKind, a: &AnimalState) -> Option<Vec<u8>> {
    let mut slots: Vec<(i8, u32)> = Vec::new();
    if a.saddled && is_rideable(kind) {
        slots.push((SLOT_SADDLE, ITEM_SADDLE));
    }
    if a.armor != 0 {
        slots.push((SLOT_BODY, a.armor));
    }
    if slots.is_empty() {
        return None;
    }
    let mut w = PacketWriter::new();
    w.put_varint(entity);
    let last = slots.len() - 1;
    for (i, (slot, item)) in slots.iter().enumerate() {
        w.put_i8(if i == last { *slot } else { *slot | -128 });
        put_stack(&mut w, ItemStack::new(*item, 1));
    }
    Some(w.into_inner())
}

pub fn encode_entity_event(entity: i32, status: i8) -> Vec<u8> {
    play::encode_entity_status(entity, status)
}

/// Shoulder parrot metadata entry for a player (`optional_unsigned_int`, variant + 1, 0 = none).
pub fn encode_shoulder_metadata(player: i32, left: Option<i32>, right: Option<i32>) -> Vec<u8> {
    let mut w = PacketWriter::new();
    w.put_varint(player);
    for (index, v) in [(19_u8, left), (20_u8, right)] {
        put_entry(&mut w, index, SER_OPT_UINT);
        w.put_varint(v.map_or(0, |v| v + 1));
    }
    w.put_u8(0xff);
    w.into_inner()
}

/// Decodes a Move Vehicle payload: `(x, y, z, yaw, pitch, on_ground)`.
pub fn decode_move_vehicle(payload: &[u8]) -> Result<([f64; 3], f32, f32, bool), mc_protocol::codec::CodecError> {
    let mut r = mc_protocol::codec::PacketReader::new(payload);
    let x = r.read_f64()?;
    let y = r.read_f64()?;
    let z = r.read_f64()?;
    let yaw = r.read_f32()?;
    let pitch = r.read_f32()?;
    let on_ground = r.read_bool()?;
    r.finish()?;
    Ok(([x, y, z], yaw, pitch, on_ground))
}

// ---------------------------------------------------------------------------
// Leash
// ---------------------------------------------------------------------------

/// What a lead does at `distance` blocks from its holder.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LeashAction {
    Hold,
    Pull,
    Break,
}

pub fn leash_action(distance: f64) -> LeashAction {
    if distance > LEASH_BREAK_DISTANCE {
        LeashAction::Break
    } else if distance > LEASH_PULL_DISTANCE {
        LeashAction::Pull
    } else {
        LeashAction::Hold
    }
}

/// Mobs vanilla refuses to leash (hostile mobs / bosses).
pub fn can_leash(kind: MobKind) -> bool {
    is_animal(kind) || matches!(kind, MobKind::Villager)
}

// ---------------------------------------------------------------------------
// Shearing / milking / eggs
// ---------------------------------------------------------------------------

/// Wool drop of a sheared sheep: colour wool item x 1..=3.
pub fn shear_drop(color: u8, rng: &mut impl Rng) -> ItemStack {
    ItemStack::new(ITEM_WHITE_WOOL + u32::from(color & 0x0f), rng.gen_range(1..=3))
}

/// Next egg laying delay.
pub fn next_egg_delay(rng: &mut impl Rng) -> i32 {
    rng.gen_range(0..6000) + 6000
}

// ---------------------------------------------------------------------------
// Taming
// ---------------------------------------------------------------------------

/// Wolf / cat / parrot: one in three food items tames (vanilla).
pub fn tame_succeeds(rng: &mut impl Rng) -> bool {
    rng.gen_range(0..3) == 0
}

/// Horse family: attempting to mount raises temper by 5; tamed when it beats
/// `random(max_temper = 100)`.
pub fn horse_tame_attempt(temper: &mut i32, rng: &mut impl Rng) -> bool {
    *temper += 5;
    *temper > rng.gen_range(0..100)
}

// ---------------------------------------------------------------------------
// Loot
// ---------------------------------------------------------------------------

pub fn roll_loot(kind: MobKind, rng: &mut impl Rng) -> Vec<ItemStack> {
    let mut stack = |item: u32, min: u8, max: u8| {
        let n = if min == max { min } else { rng.gen_range(min..=max) };
        ItemStack::new(item, n)
    };
    let drops = match kind {
        MobKind::Rabbit => vec![stack(ITEM_RABBIT_HIDE, 0, 1), stack(ITEM_RAW_RABBIT, 0, 1)],
        MobKind::Horse | MobKind::Donkey | MobKind::Mule | MobKind::Llama | MobKind::TraderLlama => {
            vec![stack(ITEM_LEATHER, 0, 2)]
        }
        MobKind::ZombieHorse => vec![stack(ITEM_ROTTEN_FLESH, 0, 2)],
        MobKind::SkeletonHorse => vec![stack(ITEM_BONE, 0, 2)],
        MobKind::Parrot => vec![stack(ITEM_FEATHER, 1, 2)],
        _ => Vec::new(),
    };
    drops.into_iter().filter(|s| !s.is_empty()).collect()
}

// ---------------------------------------------------------------------------
// Sounds
// ---------------------------------------------------------------------------

macro_rules! snd {
    ($n:literal) => {
        (
            Some(concat!("minecraft:entity.", $n, ".ambient")),
            concat!("minecraft:entity.", $n, ".hurt"),
            concat!("minecraft:entity.", $n, ".death"),
        )
    };
}

/// `(ambient, hurt, death)` sound events of an animal kind.
pub fn sounds_of(kind: MobKind) -> (Option<&'static str>, &'static str, &'static str) {
    match kind {
        MobKind::Rabbit => snd!("rabbit"),
        MobKind::Wolf => snd!("wolf"),
        MobKind::Cat => snd!("cat"),
        MobKind::Ocelot => snd!("ocelot"),
        MobKind::Parrot => snd!("parrot"),
        MobKind::Fox => snd!("fox"),
        MobKind::Horse => snd!("horse"),
        MobKind::Donkey => snd!("donkey"),
        MobKind::Mule => snd!("mule"),
        MobKind::Llama | MobKind::TraderLlama => snd!("llama"),
        MobKind::SkeletonHorse => snd!("skeleton_horse"),
        MobKind::ZombieHorse => snd!("zombie_horse"),
        MobKind::Camel => snd!("camel"),
        MobKind::Strider => (
            Some("minecraft:entity.strider.idle"),
            "minecraft:entity.strider.hurt",
            "minecraft:entity.strider.death",
        ),
        _ => (None, "minecraft:entity.generic.hurt", "minecraft:entity.generic.death"),
    }
}

// ---------------------------------------------------------------------------
// Data-driven creature spawning (biome `spawners.creature`)
// ---------------------------------------------------------------------------

/// One biome spawner entry.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpawnEntry {
    pub kind: MobKind,
    pub weight: u32,
    pub min: u8,
    pub max: u8,
}

/// Parses `ANIMAL_SPAWNS` rows of `biome` into spawn entries (unknown entity names skipped).
pub fn spawn_entries(biome: &str) -> Vec<SpawnEntry> {
    entries_from(ANIMAL_SPAWNS, biome)
}

fn entries_from(rows: &[(&str, &str, u32, u8, u8)], biome: &str) -> Vec<SpawnEntry> {
    rows.iter()
        .filter(|(b, ..)| *b == biome)
        .filter_map(|(_, entity, weight, min, max)| {
            MobKind::parse(entity).map(|kind| SpawnEntry {
                kind,
                weight: *weight,
                min: *min,
                max: *max,
            })
        })
        .collect()
}

/// Weighted pick among `entries` (vanilla `WeightedRandomList`).
pub fn pick_spawn<'a>(entries: &'a [SpawnEntry], rng: &mut impl Rng) -> Option<&'a SpawnEntry> {
    let total: u32 = entries.iter().map(|e| e.weight).sum();
    if total == 0 {
        return None;
    }
    let mut roll = rng.gen_range(0..total);
    for e in entries {
        if roll < e.weight {
            return Some(e);
        }
        roll -= e.weight;
    }
    None
}

/// Picks the creature group to spawn in `biome`: `(kind, group size)`.
pub fn pick_creature(biome: &str, rng: &mut impl Rng) -> Option<(MobKind, u8)> {
    let entries = spawn_entries(biome);
    let entry = pick_spawn(&entries, rng)?;
    let size = if entry.max > entry.min {
        rng.gen_range(entry.min..=entry.max)
    } else {
        entry.min
    };
    Some((entry.kind, size.max(1)))
}

// ---------------------------------------------------------------------------
// AI step
// ---------------------------------------------------------------------------

fn dist2(a: [f64; 3], b: [f64; 3]) -> f64 {
    (a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)
}

/// Movement step of an animal using the navigation goal computed by the
/// manager. `None` means: use the default passive behaviour (wander/panic).
pub fn step_animal_ai(mob: &mut MobState, pos: [f64; 3], yaw: f32) -> Option<MobStepOutcome> {
    let animal = mob.animal.as_mut()?;
    let still = |yaw: f32| MobStepOutcome {
        desired_move: [0.0, 0.0],
        yaw,
        pitch: 0.0,
        melee_attack: None,
        ranged_attack: None,
        swell_changed: None,
        explode: false,
    };
    if animal.is_ridden() || (animal.sitting && animal.tamed) {
        return Some(still(yaw));
    }
    let nav = animal.nav;
    let target = nav.target?;
    let d2 = (target[0] - pos[0]).powi(2) + (target[2] - pos[2]).powi(2);
    let (look_yaw, _) = crate::mobs::look_at(pos, target);
    if d2 <= nav.stop_dist * nav.stop_dist {
        return Some(still(look_yaw));
    }
    let horiz = d2.sqrt();
    let speed = mob.kind.walk_speed() * nav.speed.max(0.1);
    Some(MobStepOutcome {
        desired_move: [(target[0] - pos[0]) / horiz * speed, (target[2] - pos[2]) / horiz * speed],
        yaw: look_yaw,
        pitch: 0.0,
        melee_attack: None,
        ranged_attack: None,
        swell_changed: None,
        explode: false,
    })
}

/// Squared distance helper used by the manager pass.
pub fn distance2(a: [f64; 3], b: [f64; 3]) -> f64 {
    dist2(a, b)
}

// ---------------------------------------------------------------------------
// Persistence (sidecar `animals.bin`, keyed by entity uuid)
// ---------------------------------------------------------------------------

const STORE_MAGIC: &[u8; 4] = b"ANM1";

/// Serialises the persistent part of an animal.
pub fn encode_state(a: &AnimalState) -> Vec<u8> {
    let mut w = PacketWriter::new();
    w.put_i32(a.age);
    w.put_i32(a.love);
    w.put_i32(a.variant);
    w.put_u8(u8::from(a.sheared) | u8::from(a.tamed) << 1 | u8::from(a.sitting) << 2 | u8::from(a.saddled) << 3
        | u8::from(a.chest) << 4 | u8::from(a.trusting) << 5);
    w.put_i32(a.egg_timer);
    w.put_bool(a.owner.is_some());
    if let Some(o) = a.owner {
        w.put_uuid(o);
    }
    w.put_u8(a.collar);
    w.put_i32(a.armor as i32);
    w.put_i32(a.temper);
    w.put_f32(a.jump_strength);
    w.put_u8(a.strength);
    w.put_varint(a.chest_items.len() as i32);
    for s in &a.chest_items {
        w.put_i32(s.item_id as i32);
        w.put_u8(s.count);
    }
    w.into_inner()
}

pub fn decode_state(bytes: &[u8]) -> Option<AnimalState> {
    let mut r = mc_protocol::codec::PacketReader::new(bytes);
    let mut a = AnimalState::default();
    a.age = r.read_i32().ok()?;
    a.love = r.read_i32().ok()?;
    a.variant = r.read_i32().ok()?;
    let flags = r.read_u8().ok()?;
    a.sheared = flags & 1 != 0;
    a.tamed = flags & 2 != 0;
    a.sitting = flags & 4 != 0;
    a.saddled = flags & 8 != 0;
    a.chest = flags & 16 != 0;
    a.trusting = flags & 32 != 0;
    a.egg_timer = r.read_i32().ok()?;
    if r.read_bool().ok()? {
        a.owner = Some(r.read_uuid().ok()?);
    }
    a.collar = r.read_u8().ok()?;
    a.armor = r.read_i32().ok()? as u32;
    a.temper = r.read_i32().ok()?;
    a.jump_strength = r.read_f32().ok()?;
    a.strength = r.read_u8().ok()?;
    let n = r.read_varint().ok()?;
    if !(0..=64).contains(&n) {
        return None;
    }
    for _ in 0..n {
        let id = r.read_i32().ok()? as u32;
        let count = r.read_u8().ok()?;
        a.chest_items.push(ItemStack::new(id, count));
    }
    r.finish().ok()?;
    Some(a)
}

/// Encodes `(uuid, state)` records into the sidecar file format.
pub fn encode_store(records: &[(Uuid, Vec<u8>)]) -> Vec<u8> {
    let mut w = PacketWriter::new();
    w.put_bytes(STORE_MAGIC);
    w.put_varint(records.len() as i32);
    for (uuid, bytes) in records {
        w.put_uuid(*uuid);
        w.put_varint(bytes.len() as i32);
        w.put_bytes(bytes);
    }
    w.into_inner()
}

pub fn decode_store(bytes: &[u8]) -> Option<Vec<(Uuid, AnimalState)>> {
    let mut out = Vec::new();
    if bytes.len() < 4 || &bytes[..4] != STORE_MAGIC {
        return None;
    }
    let mut r = mc_protocol::codec::PacketReader::new(&bytes[4..]);
    let count = r.read_varint().ok()?;
    if !(0..=1_000_000).contains(&count) {
        return None;
    }
    for _ in 0..count {
        let uuid = r.read_uuid().ok()?;
        let buf = r.read_byte_array(bytes.len()).ok()?;
        out.push((uuid, decode_state(&buf)?));
    }
    r.finish().ok()?;
    Some(out)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use rand::{SeedableRng, rngs::StdRng};

    fn rng() -> StdRng {
        StdRng::seed_from_u64(7)
    }

    #[test]
    fn baby_grows_up_in_24000_ticks() {
        let mut a = AnimalState::default();
        a.age = BABY_AGE;
        assert!(a.is_baby());
        let mut flipped = 0;
        for _ in 0..24_000 {
            if a.tick_age() {
                flipped += 1;
            }
        }
        assert_eq!(flipped, 1);
        assert_eq!(a.age, 0);
        assert!(!a.is_baby());
    }

    #[test]
    fn feeding_baby_shaves_ten_percent() {
        let mut a = AnimalState::default();
        a.age = BABY_AGE;
        assert_eq!(a.feed_baby(), 2400);
        assert_eq!(a.age, -21_600);
        a.age = -100;
        assert_eq!(feed_growth_ticks(-100), 0);
    }

    #[test]
    fn breeding_sets_cooldown_and_counts_down() {
        let mut a = AnimalState::default();
        assert!(a.can_fall_in_love());
        a.love = LOVE_TICKS;
        assert!(a.can_mate());
        a.after_breeding();
        assert_eq!(a.age, 6000);
        assert!(!a.can_mate());
        assert!(!a.can_fall_in_love());
        for _ in 0..6000 {
            a.tick_age();
        }
        assert!(a.can_fall_in_love());
    }

    #[test]
    fn breeding_food_per_species() {
        assert!(is_breeding_food(MobKind::Cow, ITEM_WHEAT));
        assert!(!is_breeding_food(MobKind::Cow, ITEM_CARROT));
        assert!(is_breeding_food(MobKind::Pig, ITEM_BEETROOT));
        assert!(is_breeding_food(MobKind::Chicken, ITEM_PITCHER_POD));
        assert!(is_breeding_food(MobKind::Rabbit, ITEM_DANDELION));
        assert!(is_breeding_food(MobKind::Wolf, 1110));
        assert!(is_breeding_food(MobKind::Cat, ITEM_SALMON));
        assert!(is_breeding_food(MobKind::Fox, ITEM_GLOW_BERRIES));
        assert!(is_breeding_food(MobKind::Horse, ITEM_GOLDEN_CARROT));
        assert!(!is_breeding_food(MobKind::Mule, ITEM_GOLDEN_APPLE));
        assert!(is_breeding_food(MobKind::Llama, ITEM_HAY_BLOCK));
        assert!(is_breeding_food(MobKind::Camel, ITEM_CACTUS));
        assert!(is_breeding_food(MobKind::Strider, ITEM_WARPED_FUNGUS));
    }

    #[test]
    fn offspring_rules() {
        assert_eq!(offspring_kind(MobKind::Cow, MobKind::Cow), Some(MobKind::Cow));
        assert_eq!(offspring_kind(MobKind::Horse, MobKind::Donkey), Some(MobKind::Mule));
        assert_eq!(offspring_kind(MobKind::Donkey, MobKind::Horse), Some(MobKind::Mule));
        assert_eq!(offspring_kind(MobKind::Mule, MobKind::Mule), None);
        assert_eq!(offspring_kind(MobKind::Cow, MobKind::Pig), None);
        assert_eq!(offspring_kind(MobKind::Parrot, MobKind::Parrot), None);
    }

    #[test]
    fn wool_mixing_and_natural_colours() {
        let mut r = rng();
        assert_eq!(mix_wool_color(14, 4, &mut r), 1); // red + yellow = orange
        assert_eq!(mix_wool_color(0, 15, &mut r), 7);
        assert_eq!(mix_wool_color(11, 14, &mut r), 10);
        let c = mix_wool_color(3, 3, &mut r);
        assert_eq!(c, 3);
        let mut white = 0;
        for _ in 0..2000 {
            if random_sheep_color(&mut r) == 0 {
                white += 1;
            }
        }
        assert!(white > 1500 && white < 1850, "{white}");
    }

    #[test]
    fn shearing_drops_one_to_three_matching_wool() {
        let mut r = rng();
        for _ in 0..50 {
            let drop = shear_drop(14, &mut r);
            assert_eq!(drop.item_id, ITEM_WHITE_WOOL + 14);
            assert!((1..=3).contains(&drop.count));
        }
        assert_eq!(dye_color(ITEM_DYE_FIRST + 5), Some(5));
        assert_eq!(dye_color(ITEM_WHEAT), None);
    }

    #[test]
    fn sheep_metadata_carries_colour_and_sheared_bit() {
        let mut a = AnimalState::default();
        a.variant = 14;
        a.sheared = true;
        let bytes = metadata_entries(MobKind::Sheep, &a);
        // baby flag (16, bool=false) then wool byte (17, byte 0x1e)
        assert_eq!(bytes, vec![16, 8, 0, 17, 0, 0x1e]);
    }

    #[test]
    fn ageable_baby_metadata_bytes() {
        let mut a = AnimalState::default();
        a.age = BABY_AGE;
        a.variant = VARIANT_WARM;
        let bytes = metadata_entries(MobKind::Cow, &a);
        assert_eq!(bytes, vec![16, 8, 1, 17, 22, 2]);
        let pkt = metadata_packet(5, &bytes);
        assert_eq!(pkt, vec![5, 16, 8, 1, 17, 22, 2, 0xff]);
        let chicken = metadata_entries(MobKind::Chicken, &a);
        assert_eq!(chicken, vec![16, 8, 1, 17, 27, 2]);
        let pig = metadata_entries(MobKind::Pig, &a);
        assert_eq!(pig, vec![16, 8, 1, 17, 1, 0, 18, 26, 2]);
    }

    #[test]
    fn wolf_metadata_layout() {
        let mut a = AnimalState::default();
        a.tamed = true;
        a.sitting = true;
        a.collar = 3;
        a.variant = 5;
        let owner = Uuid::from_u128(0x1234);
        a.owner = Some(owner);
        let bytes = metadata_entries(MobKind::Wolf, &a);
        let mut expect = vec![16, 8, 0, 17, 0, 5, 18, 13, 1];
        expect.extend_from_slice(owner.as_bytes());
        expect.extend_from_slice(&[19, 8, 0, 20, 1, 3, 21, 1, 0, 22, 23, 5, 23, 24, 2]);
        assert_eq!(bytes, expect);
    }

    #[test]
    fn horse_family_metadata() {
        let mut a = AnimalState::default();
        a.tamed = true;
        a.variant = 2 | (3 << 8);
        let horse = metadata_entries(MobKind::Horse, &a);
        assert_eq!(horse, vec![16, 8, 0, 17, 0, 2, 18, 1, 0x82, 0x06]);
        a.chest = true;
        let donkey = metadata_entries(MobKind::Donkey, &a);
        assert_eq!(donkey, vec![16, 8, 0, 17, 0, 2, 18, 8, 1]);
        a.strength = 3;
        a.variant = 1;
        let llama = metadata_entries(MobKind::Llama, &a);
        assert_eq!(llama, vec![16, 8, 0, 17, 0, 2, 18, 8, 1, 19, 1, 3, 20, 1, 1]);
        // skeleton horse is not ageable
        let skel = metadata_entries(MobKind::SkeletonHorse, &a);
        assert_eq!(skel, vec![17, 0, 2]);
    }

    #[test]
    fn leash_packet_and_distance_rules() {
        assert_eq!(encode_set_entity_link(0x0102, 7), vec![0, 0, 1, 2, 0, 0, 0, 7]);
        assert_eq!(encode_set_entity_link(9, 0), vec![0, 0, 0, 9, 0, 0, 0, 0]);
        assert_eq!(leash_action(3.0), LeashAction::Hold);
        assert_eq!(leash_action(6.0), LeashAction::Hold);
        assert_eq!(leash_action(6.5), LeashAction::Pull);
        assert_eq!(leash_action(10.0), LeashAction::Pull);
        assert_eq!(leash_action(10.01), LeashAction::Break);
        assert!(can_leash(MobKind::Cow));
        assert!(!can_leash(MobKind::Zombie));
    }

    #[test]
    fn riding_packet_bytes() {
        assert_eq!(encode_set_passengers(300, &[5]), vec![0xac, 0x02, 1, 5]);
        assert_eq!(encode_set_passengers(300, &[]), vec![0xac, 0x02, 0]);
        // open horse screen: window 3, 5 columns, entity 0x00000102
        assert_eq!(encode_open_horse_screen(3, 5, 0x102), vec![3, 5, 0, 0, 1, 2]);
        assert_eq!(SERVER_OPEN_HORSE_SCREEN_ID, 0x28);
        assert_eq!(SERVER_SET_PASSENGERS_ID, 0x69);
        assert_eq!(SERVER_SET_ENTITY_LINK_ID, 0x62);
        let mut a = AnimalState::default();
        a.saddled = true;
        a.armor = HORSE_ARMOR_ITEMS[2];
        let gear = encode_gear(9, MobKind::Horse, &a).unwrap();
        // entity 9; saddle slot with continuation bit; stack; body slot; stack
        assert_eq!(gear[0], 9);
        assert_eq!(gear[1] as i8, SLOT_SADDLE | -128);
        assert!(encode_gear(9, MobKind::Cow, &AnimalState::default()).is_none());
    }

    #[test]
    fn move_vehicle_decode_round_trip() {
        let mut w = PacketWriter::new();
        w.put_f64(1.5);
        w.put_f64(64.0);
        w.put_f64(-3.25);
        w.put_f32(90.0);
        w.put_f32(10.0);
        w.put_bool(true);
        let (pos, yaw, pitch, ground) = decode_move_vehicle(&w.into_inner()).unwrap();
        assert_eq!(pos, [1.5, 64.0, -3.25]);
        assert_eq!((yaw, pitch, ground), (90.0, 10.0, true));
        assert!(decode_move_vehicle(&[1, 2, 3]).is_err());
    }

    #[test]
    fn taming_is_one_in_three_and_horse_temper_climbs() {
        let mut r = rng();
        let wins = (0..3000).filter(|_| tame_succeeds(&mut r)).count();
        assert!(wins > 850 && wins < 1150, "{wins}");
        let mut temper = 0;
        let mut attempts = 0;
        while !horse_tame_attempt(&mut temper, &mut r) {
            attempts += 1;
            assert!(attempts < 40);
        }
        assert!(temper >= 5);
    }

    #[test]
    fn variants_follow_biome_data() {
        assert_eq!(farm_variant("snowy_plains"), VARIANT_COLD);
        assert_eq!(farm_variant("desert"), VARIANT_WARM);
        assert_eq!(farm_variant("plains"), VARIANT_TEMPERATE);
        assert_eq!(wolf_variant("snowy_taiga"), 0); // ashen
        assert_eq!(wolf_variant("grove"), 5); // snowy
        assert_eq!(wolf_variant("forest"), 8); // woods
        assert_eq!(wolf_variant("plains"), WOLF_PALE);
        assert_eq!(fox_type("taiga"), 0);
        assert_eq!(fox_type("snowy_plains"), 1);
        let mut r = rng();
        assert_eq!(rabbit_type(Some("desert"), &mut r), 4);
        assert!(matches!(rabbit_type(Some("snowy_plains"), &mut r), 1 | 3));
        let mut s = AnimalState::default();
        apply_biome_variant(MobKind::Cow, &mut s, "badlands", &mut r);
        assert_eq!(s.variant, VARIANT_WARM);
    }

    #[test]
    fn spawn_list_parsing_from_biome_data() {
        let forest = spawn_entries("forest");
        let kinds: Vec<_> = forest.iter().map(|e| e.kind).collect();
        assert!(kinds.contains(&MobKind::Sheep) && kinds.contains(&MobKind::Wolf));
        let wolf = forest.iter().find(|e| e.kind == MobKind::Wolf).unwrap();
        assert_eq!((wolf.weight, wolf.min, wolf.max), (5, 4, 4));
        // unknown entities (owned by other modules) are skipped, not parsed as animals
        let rows = [("x", "cow", 8, 4, 4), ("x", "mooshroom_unknown", 1, 1, 1), ("y", "pig", 1, 1, 1)];
        let parsed = entries_from(&rows, "x");
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].kind, MobKind::Cow);
        let mut r = rng();
        let mut counts = std::collections::HashMap::new();
        for _ in 0..5000 {
            let (k, n) = pick_creature("forest", &mut r).unwrap();
            assert!(n >= 1);
            *counts.entry(k).or_insert(0) += 1;
        }
        // weights 12/10/10/8/5: sheep most frequent, wolf least
        assert!(counts[&MobKind::Sheep] > counts[&MobKind::Cow]);
        assert!(counts[&MobKind::Cow] > counts[&MobKind::Wolf]);
        assert!(pick_creature("ocean", &mut r).is_none());
        assert!(pick_spawn(&[], &mut r).is_none());
    }

    #[test]
    fn entity_type_ids_match_registry() {
        let all = [
            (MobKind::Rabbit, 108),
            (MobKind::Wolf, 148),
            (MobKind::Cat, 21),
            (MobKind::Ocelot, 91),
            (MobKind::Parrot, 98),
            (MobKind::Fox, 54),
            (MobKind::Horse, 66),
            (MobKind::Donkey, 36),
            (MobKind::Mule, 87),
            (MobKind::Llama, 78),
            (MobKind::TraderLlama, 134),
            (MobKind::SkeletonHorse, 116),
            (MobKind::ZombieHorse, 151),
            (MobKind::Camel, 19),
            (MobKind::Strider, 129),
        ];
        for (kind, id) in all {
            assert_eq!(kind.type_id(), id, "{kind:?}");
            assert_eq!(MobKind::parse(kind.name()), Some(kind));
        }
    }

    #[test]
    fn state_persistence_round_trip() {
        let mut a = AnimalState::default();
        a.age = -500;
        a.tamed = true;
        a.sitting = true;
        a.owner = Some(Uuid::from_u128(77));
        a.collar = 3;
        a.chest = true;
        a.chest_items = vec![ItemStack::new(ITEM_WHEAT, 5)];
        a.variant = 4;
        let uuid = Uuid::from_u128(5);
        let file = encode_store(&[(uuid, encode_state(&a))]);
        assert!(decode_store(&file[..file.len() - 1]).is_none());
        let back = decode_store(&file).unwrap();
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].0, uuid);
        assert_eq!(back[0].1.age, -500);
        assert!(back[0].1.tamed && back[0].1.sitting && back[0].1.chest);
        assert_eq!(back[0].1.owner, a.owner);
        assert_eq!(back[0].1.chest_items, a.chest_items);
        assert!(decode_store(b"junk").is_none());
    }

    #[test]
    fn ai_steps_toward_goal_and_stays_when_sitting_or_ridden() {
        let mut mob = MobState::new(MobKind::Wolf, true);
        let a = mob.animal.as_mut().unwrap();
        a.nav = Nav { target: Some([10.0, 64.0, 0.0]), speed: 1.0, stop_dist: 2.0 };
        let out = step_animal_ai(&mut mob, [0.0, 64.0, 0.0], 0.0).unwrap();
        assert!(out.desired_move[0] > 0.0 && out.desired_move[1].abs() < 1e-9);
        let a = mob.animal.as_mut().unwrap();
        a.tamed = true;
        a.sitting = true;
        let out = step_animal_ai(&mut mob, [0.0, 64.0, 0.0], 0.0).unwrap();
        assert_eq!(out.desired_move, [0.0, 0.0]);
        let a = mob.animal.as_mut().unwrap();
        a.sitting = false;
        a.rider = Some(3);
        assert_eq!(step_animal_ai(&mut mob, [0.0; 3], 0.0).unwrap().desired_move, [0.0, 0.0]);
        let a = mob.animal.as_mut().unwrap();
        a.rider = None;
        a.nav.target = Some([0.5, 64.0, 0.0]);
        assert_eq!(step_animal_ai(&mut mob, [0.0, 64.0, 0.0], 0.0).unwrap().desired_move, [0.0, 0.0]);
    }

    #[test]
    fn shoulder_metadata_bytes() {
        assert_eq!(encode_shoulder_metadata(4, Some(2), None), vec![4, 19, 19, 3, 20, 19, 0, 0xff]);
    }

    #[test]
    fn baby_hitbox_is_half_size() {
        let mut mob = MobState::new(MobKind::Cow, true);
        mob.animal.as_mut().unwrap().age = BABY_AGE;
        assert_eq!(size_scale(&mob), 0.5);
        assert_eq!(mob.half_width(), MobKind::Cow.half_width() * 0.5);
        assert_eq!(mob.height(), MobKind::Cow.height() * 0.5);
    }
}
