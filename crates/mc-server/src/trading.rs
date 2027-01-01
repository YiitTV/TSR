//! Villager professions and trading.
//!
//! * Trade tables for all five levels of nine professions.
//! * Packets (protocol 774): Open Screen with menu type `merchant` (19),
//!   clientbound Merchant Offers (`0x32`, `trade_list`), serverbound Select
//!   Trade (`0x32`), and the `villager_data` entity metadata (index 18,
//!   serializer 18: type, profession, level).
//! * `MerchantMenu`: the per-window trade state used by `container::Menu`
//!   (result slot calculation, input consumption, uses).
//! * `VillagerData` is stored in `MobState` and persisted with the entity
//!   (`entity_store`).

use mc_protocol::{
    codec::{CodecError, PacketReader, PacketWriter},
    slot as play_slot,
    transport::Transport,
};
use rand::{Rng, seq::SliceRandom};
use tokio::net::TcpStream;

use crate::{
    connection::ConnectionError,
    container::{Kind, Session},
    enchant,
    entities::EntityManager,
    inventory::ItemStack,
    trade_items as ti,
    world::{Dimension, PlayerState},
};

type ServerTransport = Transport<TcpStream>;

/// `minecraft:merchant` in the menu type registry.
pub const MENU_MERCHANT: i32 = 19;
/// Clientbound Merchant Offers (`trade_list`).
pub const SERVER_MERCHANT_OFFERS_ID: i32 = 0x32;
/// Serverbound Select Trade.
pub const CLIENT_SELECT_TRADE_ID: i32 = 0x32;
/// Villager entity metadata: index 18, serializer 18 (`villager_data`).
pub const META_VILLAGER_DATA: u8 = 18;
pub const SERIALIZER_VILLAGER_DATA: i32 = 18;
/// Squared distance within which a player may open the trading screen.
pub const INTERACT_REACH_SQ: f64 = 36.0;
/// A villager restocks twice per day (every 12000 ticks of world age).
pub const RESTOCK_INTERVAL: i64 = 12_000;
/// Highest villager level.
pub const MAX_LEVEL: u8 = 5;
/// Experience needed to leave level `n` (index `n`); level 5 is final.
const NEXT_LEVEL_XP: [i32; 5] = [0, 10, 70, 150, 250];

/// `minecraft:villager_type` registry order.
pub mod villager_type {
    pub const PLAINS: u8 = 2;
}

/// `minecraft:villager_profession` registry order.
pub mod profession {
    pub const NONE: u8 = 0;
    pub const ARMORER: u8 = 1;
    pub const BUTCHER: u8 = 2;
    pub const CARTOGRAPHER: u8 = 3;
    pub const CLERIC: u8 = 4;
    pub const FARMER: u8 = 5;
    pub const FLETCHER: u8 = 7;
    pub const LIBRARIAN: u8 = 9;
    pub const TOOLSMITH: u8 = 13;
    pub const WEAPONSMITH: u8 = 14;
    /// Professions that have trade tables.
    pub const TRADING: [u8; 9] =
        [ARMORER, BUTCHER, CARTOGRAPHER, CLERIC, FARMER, FLETCHER, LIBRARIAN, TOOLSMITH, WEAPONSMITH];
}

// ---------------------------------------------------------------------------
// Offers
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct Offer {
    /// Base price (before demand / special price).
    pub cost_a: ItemStack,
    pub cost_b: ItemStack,
    pub result: ItemStack,
    pub uses: i32,
    pub max_uses: i32,
    pub xp: i32,
    pub special_price: i32,
    pub price_multiplier: f32,
    pub demand: i32,
}

impl Offer {
    pub fn new(cost_a: ItemStack, cost_b: ItemStack, result: ItemStack, max_uses: i32, xp: i32, mult: f32) -> Self {
        Self {
            cost_a,
            cost_b,
            result,
            uses: 0,
            max_uses,
            xp,
            special_price: 0,
            price_multiplier: mult,
            demand: 0,
        }
    }

    pub fn is_out_of_stock(&self) -> bool {
        self.uses >= self.max_uses
    }

    /// Vanilla `MerchantOffer.getCostA`: base count plus demand and special
    /// price adjustments, clamped to `1..=max stack`.
    pub fn cost_a_now(&self) -> ItemStack {
        let count = i32::from(self.cost_a.count);
        let demand_diff = ((count * self.demand) as f32 * self.price_multiplier).floor().max(0.0) as i32;
        let total = (count + demand_diff + self.special_price).clamp(1, i32::from(self.cost_a.max()));
        self.cost_a.with_count(total as u8)
    }

    /// Whether the two offered stacks pay for this offer.
    pub fn satisfied_by(&self, a: &ItemStack, b: &ItemStack) -> bool {
        let cost_a = self.cost_a_now();
        if a.is_empty() || a.item_id != cost_a.item_id || a.count < cost_a.count {
            return false;
        }
        if self.cost_b.is_empty() {
            b.is_empty()
        } else {
            !b.is_empty() && b.item_id == self.cost_b.item_id && b.count >= self.cost_b.count
        }
    }

    /// Removes the price from the offered stacks. Does not count the use.
    pub fn take(&self, a: &mut ItemStack, b: &mut ItemStack) -> bool {
        if !self.satisfied_by(a, b) {
            return false;
        }
        a.shrink(self.cost_a_now().count);
        if !self.cost_b.is_empty() {
            b.shrink(self.cost_b.count);
        }
        true
    }
}

/// Vanilla `MerchantOffers.getRecipeFor`: the hinted offer first, then any.
pub fn find_offer(offers: &[Offer], a: &ItemStack, b: &ItemStack, hint: i32) -> Option<usize> {
    if hint >= 0 {
        if let Some(offer) = offers.get(hint as usize) {
            if !offer.is_out_of_stock() && offer.satisfied_by(a, b) {
                return Some(hint as usize);
            }
        }
    }
    offers.iter().position(|offer| !offer.is_out_of_stock() && offer.satisfied_by(a, b))
}

// ---------------------------------------------------------------------------
// Trade tables
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Listing {
    a: (u32, u8),
    b: Option<(u32, u8)>,
    out: (u32, u8),
    max: i32,
    xp: i32,
    mult: f32,
    /// Random enchanted book (librarian).
    book: bool,
}

/// `count x item` for one emerald.
const fn buy(item: u32, count: u8, max: i32, xp: i32) -> Listing {
    Listing { a: (item, count), b: None, out: (ti::EMERALD, 1), max, xp, mult: 0.05, book: false }
}

/// `emeralds` for `count x item`.
const fn sell(emeralds: u8, item: u32, count: u8, max: i32, xp: i32, mult: f32) -> Listing {
    Listing { a: (ti::EMERALD, emeralds), b: None, out: (item, count), max, xp, mult, book: false }
}

const fn book(xp: i32) -> Listing {
    Listing { a: (ti::EMERALD, 1), b: Some((ti::BOOK, 1)), out: (ti::ENCHANTED_BOOK, 1), max: 12, xp, mult: 0.2, book: true }
}

const FARMER_1: &[Listing] = &[
    buy(ti::WHEAT, 20, 16, 2),
    buy(ti::POTATO, 26, 16, 2),
    buy(ti::CARROT, 22, 16, 2),
    buy(ti::BEETROOT, 15, 16, 2),
    sell(1, ti::BREAD, 6, 16, 1, 0.05),
];
const FARMER_2: &[Listing] = &[
    buy(ti::PUMPKIN, 6, 12, 10),
    sell(1, ti::PUMPKIN_PIE, 4, 12, 5, 0.05),
    sell(1, ti::APPLE, 4, 16, 5, 0.05),
];
const LIBRARIAN_1: &[Listing] = &[buy(ti::PAPER, 24, 16, 2), book(1), sell(9, ti::BOOKSHELF, 1, 12, 1, 0.05)];
const LIBRARIAN_2: &[Listing] = &[buy(ti::BOOK, 4, 12, 10), book(5), sell(1, ti::LANTERN, 1, 12, 5, 0.05)];
const ARMORER_1: &[Listing] = &[
    buy(ti::COAL, 15, 16, 2),
    sell(5, ti::IRON_HELMET, 1, 12, 1, 0.2),
    sell(9, ti::IRON_CHESTPLATE, 1, 12, 1, 0.2),
    sell(7, ti::IRON_LEGGINGS, 1, 12, 1, 0.2),
    sell(4, ti::IRON_BOOTS, 1, 12, 1, 0.2),
];
const ARMORER_2: &[Listing] = &[
    buy(ti::IRON_INGOT, 4, 12, 10),
    sell(36, ti::BELL, 1, 12, 5, 0.2),
    sell(1, ti::CHAINMAIL_BOOTS, 1, 12, 5, 0.2),
    sell(3, ti::CHAINMAIL_LEGGINGS, 1, 12, 5, 0.2),
];
const WEAPONSMITH_1: &[Listing] = &[
    buy(ti::COAL, 15, 16, 2),
    sell(3, ti::IRON_AXE, 1, 12, 1, 0.2),
    sell(7, ti::IRON_SWORD, 1, 12, 1, 0.2),
];
const WEAPONSMITH_2: &[Listing] = &[buy(ti::IRON_INGOT, 4, 12, 10), sell(36, ti::BELL, 1, 12, 5, 0.2)];
const TOOLSMITH_1: &[Listing] = &[
    buy(ti::COAL, 15, 16, 2),
    sell(1, ti::STONE_AXE, 1, 12, 1, 0.2),
    sell(1, ti::STONE_SHOVEL, 1, 12, 1, 0.2),
    sell(1, ti::STONE_PICKAXE, 1, 12, 1, 0.2),
    sell(1, ti::STONE_HOE, 1, 12, 1, 0.2),
];
const TOOLSMITH_2: &[Listing] = &[buy(ti::IRON_INGOT, 4, 12, 10), sell(36, ti::BELL, 1, 12, 5, 0.2)];
const BUTCHER_1: &[Listing] = &[
    buy(ti::CHICKEN, 14, 16, 2),
    buy(ti::PORKCHOP, 7, 16, 2),
    buy(ti::RABBIT, 4, 16, 2),
    sell(1, ti::RABBIT_STEW, 1, 16, 1, 0.05),
];
const BUTCHER_2: &[Listing] = &[
    buy(ti::COAL, 15, 16, 2),
    sell(1, ti::COOKED_PORKCHOP, 5, 16, 5, 0.05),
    sell(1, ti::COOKED_CHICKEN, 8, 16, 5, 0.05),
];
const CLERIC_1: &[Listing] = &[buy(ti::ROTTEN_FLESH, 32, 16, 2), sell(1, ti::REDSTONE, 2, 12, 1, 0.05)];
const CLERIC_2: &[Listing] = &[buy(ti::GOLD_INGOT, 3, 12, 10), sell(1, ti::LAPIS_LAZULI, 1, 12, 5, 0.05)];
const FLETCHER_1: &[Listing] = &[
    buy(ti::STICK, 32, 16, 2),
    sell(1, ti::ARROW, 16, 12, 1, 0.05),
    Listing {
        a: (ti::GRAVEL, 10),
        b: Some((ti::EMERALD, 1)),
        out: (ti::FLINT, 10),
        max: 10,
        xp: 1,
        mult: 0.05,
        book: false,
    },
];
const FLETCHER_2: &[Listing] = &[buy(ti::FLINT, 26, 12, 10), sell(2, ti::BOW, 1, 12, 5, 0.05)];
const CARTOGRAPHER_1: &[Listing] = &[buy(ti::PAPER, 24, 16, 2), sell(7, ti::MAP, 1, 12, 1, 0.05)];
const CARTOGRAPHER_2: &[Listing] = &[
    buy(ti::GLASS_PANE, 11, 16, 10),
    sell(4, ti::COMPASS, 1, 12, 5, 0.05),
];

// Journeyman, expert and master offer pools. Each level grants two offers.
const FARMER_3: &[Listing] = &[buy(ti::MELON, 4, 12, 20), sell(3, ti::PUMPKIN_PIE, 3, 12, 10, 0.05)];
const FARMER_4: &[Listing] = &[buy(ti::PUMPKIN, 6, 12, 30), sell(1, ti::CAKE, 1, 12, 15, 0.05)];
const FARMER_5: &[Listing] = &[sell(3, ti::GOLDEN_CARROT, 3, 12, 30, 0.05), sell(1, ti::PUMPKIN_PIE, 4, 12, 30, 0.05)];
const LIBRARIAN_3: &[Listing] = &[buy(ti::INK_SAC, 5, 12, 20), sell(1, ti::CLOCK, 1, 12, 10, 0.05)];
const LIBRARIAN_4: &[Listing] = &[buy(ti::INK_SAC, 4, 12, 30), book(15)];
const LIBRARIAN_5: &[Listing] = &[sell(5, ti::NAME_TAG, 1, 12, 30, 0.05), book(30)];
const ARMORER_3: &[Listing] = &[buy(ti::LAVA_BUCKET, 1, 12, 20), sell(8, ti::IRON_CHESTPLATE, 1, 12, 10, 0.2)];
const ARMORER_4: &[Listing] = &[buy(ti::DIAMOND, 1, 12, 30), sell(16, ti::DIAMOND_CHESTPLATE, 1, 12, 15, 0.2)];
const ARMORER_5: &[Listing] = &[sell(5, ti::DIAMOND_HELMET, 1, 12, 30, 0.2), sell(8, ti::DIAMOND_BOOTS, 1, 12, 30, 0.2)];
const WEAPONSMITH_3: &[Listing] = &[buy(ti::FLINT, 24, 12, 20), sell(8, ti::IRON_SWORD, 1, 12, 10, 0.2)];
const WEAPONSMITH_4: &[Listing] = &[buy(ti::DIAMOND, 1, 12, 30), sell(13, ti::DIAMOND_SWORD, 1, 12, 15, 0.2)];
const WEAPONSMITH_5: &[Listing] = &[sell(9, ti::DIAMOND_AXE, 1, 12, 30, 0.2), sell(13, ti::DIAMOND_SWORD, 1, 12, 30, 0.2)];
const TOOLSMITH_3: &[Listing] = &[buy(ti::FLINT, 30, 12, 20), sell(8, ti::STONE_PICKAXE, 1, 12, 10, 0.2)];
const TOOLSMITH_4: &[Listing] = &[buy(ti::DIAMOND, 1, 12, 30), sell(3, ti::DIAMOND_PICKAXE, 1, 12, 15, 0.2)];
const TOOLSMITH_5: &[Listing] = &[sell(4, ti::DIAMOND_HOE, 1, 12, 30, 0.2), sell(3, ti::DIAMOND_PICKAXE, 1, 12, 30, 0.2)];
const BUTCHER_3: &[Listing] = &[buy(ti::MUTTON, 7, 16, 20), sell(1, ti::COOKED_RABBIT, 5, 12, 10, 0.05)];
const BUTCHER_4: &[Listing] = &[buy(ti::DRIED_KELP_BLOCK, 10, 12, 30), sell(1, ti::COOKED_MUTTON, 5, 12, 15, 0.05)];
const BUTCHER_5: &[Listing] = &[buy(ti::GOLDEN_CARROT, 10, 12, 30), sell(1, ti::COOKED_MUTTON, 5, 12, 30, 0.05)];
const CLERIC_3: &[Listing] = &[buy(ti::RABBIT_FOOT, 2, 12, 20), sell(1, ti::GLOWSTONE, 3, 12, 10, 0.05)];
const CLERIC_4: &[Listing] = &[buy(ti::LAVA_BUCKET, 4, 12, 30), sell(1, ti::ENDER_PEARL, 1, 12, 15, 0.05)];
const CLERIC_5: &[Listing] = &[sell(5, ti::CLOCK, 3, 12, 30, 0.05), sell(4, ti::ENDER_PEARL, 1, 12, 30, 0.05)];
const FLETCHER_3: &[Listing] = &[buy(ti::STRING, 14, 16, 20), sell(1, ti::CROSSBOW, 1, 12, 10, 0.05)];
const FLETCHER_4: &[Listing] = &[buy(ti::FEATHER, 24, 12, 30), sell(2, ti::CROSSBOW, 1, 12, 15, 0.05)];
const FLETCHER_5: &[Listing] = &[sell(2, ti::TIPPED_ARROW, 5, 12, 30, 0.05), sell(3, ti::BOW, 1, 12, 30, 0.05)];
const CARTOGRAPHER_3: &[Listing] = &[buy(ti::NAME_TAG, 1, 12, 20), sell(7, ti::ITEM_FRAME, 1, 12, 10, 0.05)];
const CARTOGRAPHER_4: &[Listing] = &[buy(ti::INK_SAC, 4, 12, 30), sell(1, ti::NAME_TAG, 1, 12, 15, 0.05)];
const CARTOGRAPHER_5: &[Listing] = &[sell(7, ti::GLOBE_BANNER_PATTERN, 1, 12, 30, 0.05), sell(3, ti::MAP, 1, 12, 30, 0.05)];

fn pool(profession: u8, level: u8) -> &'static [Listing] {
    match (profession, level) {
        (profession::FARMER, 1) => FARMER_1,
        (profession::FARMER, 2) => FARMER_2,
        (profession::LIBRARIAN, 1) => LIBRARIAN_1,
        (profession::LIBRARIAN, 2) => LIBRARIAN_2,
        (profession::ARMORER, 1) => ARMORER_1,
        (profession::ARMORER, 2) => ARMORER_2,
        (profession::WEAPONSMITH, 1) => WEAPONSMITH_1,
        (profession::WEAPONSMITH, 2) => WEAPONSMITH_2,
        (profession::TOOLSMITH, 1) => TOOLSMITH_1,
        (profession::TOOLSMITH, 2) => TOOLSMITH_2,
        (profession::BUTCHER, 1) => BUTCHER_1,
        (profession::BUTCHER, 2) => BUTCHER_2,
        (profession::CLERIC, 1) => CLERIC_1,
        (profession::CLERIC, 2) => CLERIC_2,
        (profession::FLETCHER, 1) => FLETCHER_1,
        (profession::FLETCHER, 2) => FLETCHER_2,
        (profession::CARTOGRAPHER, 1) => CARTOGRAPHER_1,
        (profession::CARTOGRAPHER, 2) => CARTOGRAPHER_2,
        (profession::FARMER, 3) => FARMER_3,
        (profession::FARMER, 4) => FARMER_4,
        (profession::FARMER, 5) => FARMER_5,
        (profession::LIBRARIAN, 3) => LIBRARIAN_3,
        (profession::LIBRARIAN, 4) => LIBRARIAN_4,
        (profession::LIBRARIAN, 5) => LIBRARIAN_5,
        (profession::ARMORER, 3) => ARMORER_3,
        (profession::ARMORER, 4) => ARMORER_4,
        (profession::ARMORER, 5) => ARMORER_5,
        (profession::WEAPONSMITH, 3) => WEAPONSMITH_3,
        (profession::WEAPONSMITH, 4) => WEAPONSMITH_4,
        (profession::WEAPONSMITH, 5) => WEAPONSMITH_5,
        (profession::TOOLSMITH, 3) => TOOLSMITH_3,
        (profession::TOOLSMITH, 4) => TOOLSMITH_4,
        (profession::TOOLSMITH, 5) => TOOLSMITH_5,
        (profession::BUTCHER, 3) => BUTCHER_3,
        (profession::BUTCHER, 4) => BUTCHER_4,
        (profession::BUTCHER, 5) => BUTCHER_5,
        (profession::CLERIC, 3) => CLERIC_3,
        (profession::CLERIC, 4) => CLERIC_4,
        (profession::CLERIC, 5) => CLERIC_5,
        (profession::FLETCHER, 3) => FLETCHER_3,
        (profession::FLETCHER, 4) => FLETCHER_4,
        (profession::FLETCHER, 5) => FLETCHER_5,
        (profession::CARTOGRAPHER, 3) => CARTOGRAPHER_3,
        (profession::CARTOGRAPHER, 4) => CARTOGRAPHER_4,
        (profession::CARTOGRAPHER, 5) => CARTOGRAPHER_5,
        _ => &[],
    }
}

/// Vanilla `EnchantBookForEmeralds`: a random tradeable enchantment at a
/// random level, priced `2 + rand(5 + 10 * level) + 3 * level` emeralds
/// (doubled for treasure enchantments, at most 64).
fn enchanted_book_offer(listing: &Listing, rng: &mut impl Rng) -> Offer {
    let candidates: Vec<u8> = (0..=u8::MAX)
        .map_while(enchant::def)
        .enumerate()
        .filter(|(_, def)| !def.curse && !matches!(def.name, "soul_speed" | "swift_sneak"))
        .map(|(i, _)| i as u8)
        .collect();
    let id = candidates.choose(rng).copied().unwrap_or(enchant::ids::SHARPNESS);
    let def = enchant::def(id).expect("candidate ids are valid");
    let level = rng.gen_range(1..=i32::from(def.max_level));
    let mut cost = 2 + rng.gen_range(0..5 + level * 10) + 3 * level;
    if def.treasure {
        cost *= 2;
    }
    let mut result = ItemStack::new(enchant::ITEM_ENCHANTED_BOOK, 1);
    result.set_enchant(id, level as u8);
    Offer::new(
        ItemStack::new(ti::EMERALD, cost.min(64) as u8),
        ItemStack::new(ti::INK_SAC, 1),
        result,
        listing.max,
        listing.xp,
        listing.mult,
    )
}

fn offer_from(listing: &Listing, rng: &mut impl Rng) -> Offer {
    if listing.book {
        return enchanted_book_offer(listing, rng);
    }
    Offer::new(
        ItemStack::new(listing.a.0, listing.a.1),
        listing.b.map_or(ItemStack::EMPTY, |(item, count)| ItemStack::new(item, count)),
        ItemStack::new(listing.out.0, listing.out.1),
        listing.max,
        listing.xp,
        listing.mult,
    )
}

// ---------------------------------------------------------------------------
// Villager data
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct VillagerData {
    pub kind: u8,
    pub profession: u8,
    /// 1..=5
    pub level: u8,
    pub xp: i32,
    pub offers: Vec<Offer>,
    /// `world age / RESTOCK_INTERVAL` of the last restock (`-1` = never).
    pub restock_slot: i64,
}

const DATA_VERSION: u8 = 1;

impl VillagerData {
    /// A level 1 villager with a random trading profession and its trades.
    pub fn random(rng: &mut impl Rng) -> Self {
        let profession = profession::TRADING[rng.gen_range(0..profession::TRADING.len())];
        Self::with_profession(profession, rng)
    }

    pub fn with_profession(profession: u8, rng: &mut impl Rng) -> Self {
        let mut data = Self {
            kind: villager_type::PLAINS,
            profession,
            level: 1,
            xp: 0,
            offers: Vec::new(),
            restock_slot: -1,
        };
        data.add_trades(1, rng);
        data
    }

    /// Adds two random trades of the profession's pool for `level`.
    fn add_trades(&mut self, level: u8, rng: &mut impl Rng) {
        let mut listings: Vec<&Listing> = pool(self.profession, level).iter().collect();
        listings.shuffle(rng);
        for listing in listings.into_iter().take(2) {
            let offer = offer_from(listing, rng);
            self.offers.push(offer);
        }
    }

    /// Experience at which the villager reaches the next level.
    pub fn xp_to_next_level(&self) -> i32 {
        NEXT_LEVEL_XP.get(usize::from(self.level)).copied().unwrap_or(0)
    }

    /// Adds trade experience, leveling up (and gaining trades) as needed.
    /// Returns whether the level changed.
    pub fn add_xp(&mut self, amount: i32, rng: &mut impl Rng) -> bool {
        self.xp = self.xp.saturating_add(amount.max(0));
        let mut changed = false;
        while self.level < MAX_LEVEL && self.xp >= self.xp_to_next_level() {
            self.level += 1;
            self.add_trades(self.level, rng);
            changed = true;
        }
        changed
    }

    /// Restocks once per 12000 ticks of world age (twice per day). Returns
    /// whether the villager restocked.
    pub fn maybe_restock(&mut self, world_age: i64) -> bool {
        let slot = world_age.div_euclid(RESTOCK_INTERVAL);
        if slot == self.restock_slot {
            return false;
        }
        self.restock_slot = slot;
        for offer in &mut self.offers {
            // Vanilla `updateDemand` then `resetUses`.
            offer.demand = (offer.demand + offer.uses - (offer.max_uses - offer.uses)).max(0);
            offer.uses = 0;
        }
        true
    }

    /// Counts a completed trade: uses, villager experience. Returns
    /// `(xp orb value for the player, level changed)`.
    pub fn complete_trade(&mut self, index: usize, rng: &mut impl Rng) -> Option<(i32, bool)> {
        let offer = self.offers.get_mut(index)?;
        offer.uses = (offer.uses + 1).min(offer.max_uses);
        let xp = offer.xp;
        let leveled = self.add_xp(xp, rng);
        Some((3 + rng.gen_range(0..4), leveled))
    }

    // -- persistence --------------------------------------------------------

    pub fn encode(&self) -> Vec<u8> {
        let mut w = PacketWriter::new();
        w.put_u8(DATA_VERSION);
        w.put_u8(self.kind);
        w.put_u8(self.profession);
        w.put_u8(self.level);
        w.put_varint(self.xp);
        w.put_i64(self.restock_slot);
        w.put_varint(self.offers.len() as i32);
        for offer in &self.offers {
            for stack in [&offer.cost_a, &offer.cost_b, &offer.result] {
                w.put_varint(enchant::stored_id(stack));
                w.put_u8(stack.count);
                enchant::write_meta_tail(&mut w, stack);
            }
            w.put_varint(offer.uses);
            w.put_varint(offer.max_uses);
            w.put_varint(offer.xp);
            w.put_varint(offer.special_price);
            w.put_f32(offer.price_multiplier);
            w.put_varint(offer.demand);
        }
        w.into_inner()
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let mut r = PacketReader::new(bytes);
        if r.read_u8().ok()? != DATA_VERSION {
            return None;
        }
        let kind = r.read_u8().ok()?;
        let profession = r.read_u8().ok()?;
        let level = r.read_u8().ok()?.clamp(1, MAX_LEVEL);
        let xp = r.read_varint().ok()?.max(0);
        let restock_slot = r.read_i64().ok()?;
        let count = r.read_varint().ok()?;
        if !(0..=64).contains(&count) {
            return None;
        }
        let mut offers = Vec::with_capacity(count as usize);
        for _ in 0..count {
            let mut stacks = [ItemStack::EMPTY; 3];
            for stack in &mut stacks {
                let (item_id, has_meta) = enchant::split_stored_id(r.read_varint().ok()?)?;
                let amount = r.read_u8().ok()?;
                if amount > 64 {
                    return None;
                }
                *stack = ItemStack::new(item_id, amount);
                if has_meta {
                    let meta = enchant::read_meta_tail(&mut r).ok()?;
                    if !stack.is_empty() {
                        stack.meta = meta;
                    }
                }
            }
            let uses = r.read_varint().ok()?.max(0);
            let max_uses = r.read_varint().ok()?.max(1);
            let xp = r.read_varint().ok()?.max(0);
            let special_price = r.read_varint().ok()?;
            let price_multiplier = r.read_f32().ok()?;
            let demand = r.read_varint().ok()?.max(0);
            if stacks[0].is_empty() || stacks[2].is_empty() || !price_multiplier.is_finite() {
                return None;
            }
            offers.push(Offer {
                cost_a: stacks[0],
                cost_b: stacks[1],
                result: stacks[2],
                uses,
                max_uses,
                xp,
                special_price,
                price_multiplier,
                demand,
            });
        }
        r.finish().ok()?;
        Some(Self { kind, profession, level, xp, offers, restock_slot })
    }
}

// ---------------------------------------------------------------------------
// Packets
// ---------------------------------------------------------------------------

/// The `villager_data` metadata entry (index 18).
pub fn put_villager_data_metadata(w: &mut PacketWriter, data: &VillagerData) {
    w.put_u8(META_VILLAGER_DATA);
    w.put_varint(SERIALIZER_VILLAGER_DATA);
    w.put_varint(i32::from(data.kind));
    w.put_varint(i32::from(data.profession));
    w.put_varint(i32::from(data.level));
}

/// Set Entity Metadata carrying only `villager_data`.
pub fn encode_villager_data_metadata(entity_id: i32, data: &VillagerData) -> Vec<u8> {
    let mut w = PacketWriter::new();
    w.put_varint(entity_id);
    put_villager_data_metadata(&mut w, data);
    w.put_u8(0xff);
    w.into_inner()
}

fn put_trade_item(w: &mut PacketWriter, stack: &ItemStack) {
    w.put_varint(stack.item_id as i32);
    w.put_varint(i32::from(stack.count));
    w.put_varint(0); // exact component matcher: no components
}

/// Clientbound Merchant Offers (`trade_list`).
pub fn encode_merchant_offers(window_id: i32, offers: &[Offer], level: u8, xp: i32) -> Vec<u8> {
    let mut w = PacketWriter::new();
    w.put_varint(window_id);
    w.put_varint(offers.len() as i32);
    for offer in offers {
        put_trade_item(&mut w, &offer.cost_a);
        play_slot::put_slot_data(&mut w, &enchant::to_slot(&offer.result));
        if offer.cost_b.is_empty() {
            w.put_bool(false);
        } else {
            w.put_bool(true);
            put_trade_item(&mut w, &offer.cost_b);
        }
        w.put_bool(offer.is_out_of_stock());
        w.put_i32(offer.uses);
        w.put_i32(offer.max_uses);
        w.put_i32(offer.xp);
        w.put_i32(offer.special_price);
        w.put_f32(offer.price_multiplier);
        w.put_i32(offer.demand);
    }
    w.put_varint(i32::from(level));
    w.put_varint(xp);
    w.put_bool(true); // regular villager (shows the level bar)
    w.put_bool(true); // can restock
    w.into_inner()
}

/// Serverbound Select Trade: the offer index.
pub fn decode_select_trade(payload: &[u8]) -> Result<i32, CodecError> {
    let mut reader = PacketReader::new(payload);
    let slot = reader.read_varint()?;
    reader.finish()?;
    Ok(slot)
}

// ---------------------------------------------------------------------------
// Menu state
// ---------------------------------------------------------------------------

/// Trade state of an open merchant window (`container::Special::merchant`).
#[derive(Clone, Debug, Default)]
pub struct MerchantMenu {
    pub entity_id: i32,
    pub offers: Vec<Offer>,
    /// Offer selected in the trade list (`-1` none).
    pub hint: i32,
    /// Offer currently shown in the result slot.
    pub active: Option<usize>,
    /// The active offer matches the inputs in swapped order.
    swapped: bool,
    /// Offers traded since the last `take_done`.
    done: Vec<usize>,
}

impl MerchantMenu {
    pub fn new(entity_id: i32, offers: Vec<Offer>) -> Self {
        Self { entity_id, offers, hint: -1, active: None, swapped: false, done: Vec::new() }
    }

    /// Result stack for the inputs (vanilla `MerchantContainer.updateSellItem`).
    pub fn update(&mut self, a: &ItemStack, b: &ItemStack) -> ItemStack {
        self.active = None;
        self.swapped = false;
        if a.is_empty() && b.is_empty() {
            return ItemStack::EMPTY;
        }
        if let Some(i) = find_offer(&self.offers, a, b, self.hint) {
            self.active = Some(i);
        } else if let Some(i) = find_offer(&self.offers, b, a, self.hint) {
            self.active = Some(i);
            self.swapped = true;
        }
        self.active.map_or(ItemStack::EMPTY, |i| self.offers[i].result)
    }

    /// The result was taken: consumes the price from `top[0..2]` and counts
    /// the use.
    pub fn complete(&mut self, top: &mut [ItemStack]) {
        let Some(i) = self.active else { return };
        let (first, rest) = top.split_at_mut(1);
        let (a, b) = (&mut first[0], &mut rest[0]);
        let taken = if self.swapped { self.offers[i].take(b, a) } else { self.offers[i].take(a, b) };
        if taken {
            self.offers[i].uses += 1;
            self.done.push(i);
        }
    }

    /// Trades completed since the last call.
    pub fn take_done(&mut self) -> Vec<usize> {
        std::mem::take(&mut self.done)
    }

    /// Cost stacks of an offer, for the auto-fill of Select Trade.
    pub fn costs(&self, index: usize) -> Option<(ItemStack, ItemStack)> {
        self.offers.get(index).map(|o| (o.cost_a_now(), o.cost_b))
    }
}

// ---------------------------------------------------------------------------
// Session glue
// ---------------------------------------------------------------------------

/// Result of counting trades on a villager entity.
pub struct TradeOutcome {
    pub orbs_xp: i32,
    pub level_changed: bool,
    pub dimension: Dimension,
    pub pos: [f64; 3],
}

/// Applies completed trades (`offer indices`) to the villager entity: uses,
/// experience, level ups; spawns the player xp orbs and syncs the metadata.
pub fn apply_trades(entities: &EntityManager, entity_id: i32, done: &[usize]) -> Option<TradeOutcome> {
    let mut rng = rand::thread_rng();
    let (orbs_xp, level_changed, dimension, pos) = entities.villager_edit(entity_id, |data, dimension, pos| {
        let mut orbs = 0;
        let mut leveled = false;
        for &index in done {
            if let Some((orb, level_up)) = data.complete_trade(index, &mut rng) {
                orbs += orb;
                leveled |= level_up;
            }
        }
        (orbs, leveled, dimension, pos)
    })?;
    if level_changed {
        entities.send_villager_data(entity_id);
    }
    if orbs_xp > 0 {
        entities.spawn_xp_orbs_in(dimension, [pos[0], pos[1] + 0.5, pos[2]], orbs_xp);
    }
    Some(TradeOutcome { orbs_xp, level_changed, dimension, pos })
}

/// Right click on a villager: restocks it when due and opens its trades.
/// Returns whether a trading screen was opened.
pub async fn open_for_player(
    containers: &mut Session,
    transport: &mut ServerTransport,
    entities: &EntityManager,
    player: &mut PlayerState,
    entity_id: i32,
    world_age: i64,
) -> Result<bool, ConnectionError> {
    entities.villager_edit(entity_id, |data, _, _| data.maybe_restock(world_age));
    let Some((data, dimension, pos)) = entities.villager_snapshot(entity_id) else {
        return Ok(false);
    };
    let reach = (pos[0] - player.x).powi(2) + (pos[1] - player.y).powi(2) + (pos[2] - player.z).powi(2);
    if dimension != player.dimension || reach > INTERACT_REACH_SQ || data.offers.is_empty() {
        return Ok(false);
    }
    containers.open_merchant(transport, player, entity_id, &data).await?;
    Ok(true)
}

/// After a container click: applies trades completed in the merchant window
/// to the villager (uses, xp, level, xp orbs) and refreshes the client.
pub async fn sync_trades(
    containers: &mut Session,
    transport: &mut ServerTransport,
    entities: &EntityManager,
) -> Result<(), ConnectionError> {
    let done = containers.menu.special.merchant.take_done();
    if done.is_empty() {
        return Ok(());
    }
    let entity_id = containers.menu.special.merchant.entity_id;
    if apply_trades(entities, entity_id, &done).is_some() {
        if let Some((data, _, _)) = entities.villager_snapshot(entity_id) {
            containers.send_merchant_offers(transport, &data).await?;
        }
    }
    Ok(())
}

impl Session {
    /// Opens the trading screen of villager `entity_id`.
    pub async fn open_merchant(
        &mut self,
        transport: &mut ServerTransport,
        player: &mut PlayerState,
        entity_id: i32,
        data: &VillagerData,
    ) -> Result<(), ConnectionError> {
        self.open(&mut player.inventory, Kind::Merchant, None);
        self.menu.special.merchant = MerchantMenu::new(entity_id, data.offers.clone());
        transport
            .write_frame(
                mc_protocol::play::SERVER_OPEN_SCREEN_ID,
                &mc_protocol::play::encode_open_screen(self.menu.window_id, MENU_MERCHANT, "Villager"),
            )
            .await?;
        self.send_content(transport, &player.inventory).await?;
        self.send_merchant_offers(transport, data).await
    }

    /// Sends the (updated) offers of the open merchant window.
    pub async fn send_merchant_offers(
        &mut self,
        transport: &mut ServerTransport,
        data: &VillagerData,
    ) -> Result<(), ConnectionError> {
        if self.menu.kind != Kind::Merchant {
            return Ok(());
        }
        self.menu.special.merchant.offers = data.offers.clone();
        transport
            .write_frame(
                SERVER_MERCHANT_OFFERS_ID,
                &encode_merchant_offers(self.menu.window_id, &self.menu.special.merchant.offers, data.level, data.xp),
            )
            .await?;
        Ok(())
    }

    /// Select Trade: remembers the choice and moves the payment from the
    /// inventory into the two input slots.
    pub async fn handle_select_trade(
        &mut self,
        transport: &mut ServerTransport,
        player: &mut PlayerState,
        payload: &[u8],
    ) -> Result<(), ConnectionError> {
        let index = decode_select_trade(payload)?;
        if self.menu.kind != Kind::Merchant {
            return Ok(());
        }
        let len = self.menu.special.merchant.offers.len();
        if index < 0 || index as usize >= len {
            return Ok(());
        }
        self.menu.special.merchant.hint = index;
        self.menu.merchant_select(&mut player.inventory, index as usize);
        self.menu.refresh_output(&mut player.inventory);
        self.send_content(transport, &player.inventory).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::{SeedableRng, rngs::StdRng};

    fn stack(item: u32, count: u8) -> ItemStack {
        ItemStack::new(item, count)
    }

    fn wheat_offer() -> Offer {
        Offer::new(stack(ti::WHEAT, 20), ItemStack::EMPTY, stack(ti::EMERALD, 1), 16, 2, 0.05)
    }

    fn book_offer() -> Offer {
        let mut result = ItemStack::new(enchant::ITEM_ENCHANTED_BOOK, 1);
        result.set_enchant(enchant::ids::SHARPNESS, 2);
        Offer::new(stack(ti::EMERALD, 10), stack(ti::INK_SAC, 1), result, 12, 1, 0.2)
    }

    #[test]
    fn merchant_offers_packet_bytes() {
        let packet = encode_merchant_offers(3, &[wheat_offer()], 2, 15);
        let mut expected = PacketWriter::new();
        expected.put_varint(3); // window
        expected.put_varint(1); // one trade
        expected.put_varint(ti::WHEAT as i32);
        expected.put_varint(20);
        expected.put_varint(0); // no component predicates
        expected.put_varint(1); // output count
        expected.put_varint(ti::EMERALD as i32);
        expected.put_varint(0);
        expected.put_varint(0);
        expected.put_bool(false); // no second input
        expected.put_bool(false); // not disabled
        expected.put_i32(0);
        expected.put_i32(16);
        expected.put_i32(2);
        expected.put_i32(0); // special price
        expected.put_f32(0.05);
        expected.put_i32(0); // demand
        expected.put_varint(2);
        expected.put_varint(15);
        expected.put_bool(true);
        expected.put_bool(true);
        assert_eq!(packet, expected.into_inner());
    }

    #[test]
    fn second_input_and_out_of_stock_are_encoded() {
        let mut offer = book_offer();
        offer.uses = 12;
        let packet = encode_merchant_offers(1, &[offer.clone()], 1, 0);
        // window, count, first input (3 bytes: id 899 takes 2 bytes)
        let mut w = PacketWriter::new();
        w.put_varint(1);
        w.put_varint(1);
        w.put_varint(ti::EMERALD as i32);
        w.put_varint(10);
        w.put_varint(0);
        play_slot::put_slot_data(&mut w, &enchant::to_slot(&offer.result));
        w.put_bool(true);
        w.put_varint(ti::INK_SAC as i32);
        w.put_varint(1);
        w.put_varint(0);
        w.put_bool(true); // out of stock
        w.put_i32(12);
        w.put_i32(12);
        w.put_i32(1);
        w.put_i32(0);
        w.put_f32(0.2);
        w.put_i32(0);
        w.put_varint(1);
        w.put_varint(0);
        w.put_bool(true);
        w.put_bool(true);
        assert_eq!(packet, w.into_inner());
    }

    #[test]
    fn villager_data_metadata_bytes() {
        let mut rng = StdRng::seed_from_u64(1);
        let data = VillagerData::with_profession(profession::LIBRARIAN, &mut rng);
        assert_eq!(
            encode_villager_data_metadata(300, &data),
            vec![0xac, 0x02, 18, 18, 2, 9, 1, 0xff]
        );
        let mut spawn = PacketWriter::new();
        put_villager_data_metadata(&mut spawn, &data);
        assert_eq!(spawn.into_inner(), vec![18, 18, 2, 9, 1]);
    }

    #[test]
    fn select_trade_decodes() {
        assert_eq!(decode_select_trade(&[2]).unwrap(), 2);
        assert!(decode_select_trade(&[2, 0]).is_err());
        assert!(decode_select_trade(&[]).is_err());
    }

    #[test]
    fn cost_follows_demand_and_special_price() {
        let mut offer = wheat_offer();
        assert_eq!(offer.cost_a_now().count, 20);
        offer.demand = 10;
        // 20 + floor(20 * 10 * 0.05) = 30
        assert_eq!(offer.cost_a_now().count, 30);
        offer.special_price = -35;
        assert_eq!(offer.cost_a_now().count, 1);
        offer.special_price = 1000;
        assert_eq!(offer.cost_a_now().count, 64);
    }

    #[test]
    fn menu_computes_result_and_consumes_price() {
        let mut menu = MerchantMenu::new(7, vec![wheat_offer(), book_offer()]);
        // not enough wheat
        assert!(menu.update(&stack(ti::WHEAT, 19), &ItemStack::EMPTY).is_empty());
        let result = menu.update(&stack(ti::WHEAT, 45), &ItemStack::EMPTY);
        assert_eq!(result, stack(ti::EMERALD, 1));
        let mut top = [stack(ti::WHEAT, 45), ItemStack::EMPTY, result];
        menu.complete(&mut top);
        assert_eq!(top[0].count, 25);
        assert_eq!(menu.offers[0].uses, 1);
        assert_eq!(menu.take_done(), vec![0]);
        assert!(menu.take_done().is_empty());
        // a second trade is still possible, then the wheat is not enough
        menu.update(&top[0], &top[1]);
        menu.complete(&mut top);
        assert_eq!(top[0].count, 5);
        assert!(menu.update(&top[0], &top[1]).is_empty());
    }

    #[test]
    fn menu_matches_swapped_inputs_and_two_input_offers() {
        let mut menu = MerchantMenu::new(1, vec![book_offer()]);
        let result = menu.update(&stack(ti::INK_SAC, 1), &stack(ti::EMERALD, 12));
        assert_eq!(result.item_id, enchant::ITEM_ENCHANTED_BOOK);
        let mut top = [stack(ti::INK_SAC, 1), stack(ti::EMERALD, 12), result];
        menu.complete(&mut top);
        assert!(top[0].is_empty());
        assert_eq!(top[1].count, 2);
        // missing book
        assert!(menu.update(&ItemStack::EMPTY, &stack(ti::EMERALD, 12)).is_empty());
        // plain emeralds do not pay a two-input offer
        assert!(menu.update(&stack(ti::EMERALD, 12), &ItemStack::EMPTY).is_empty());
    }

    #[test]
    fn trades_stop_at_max_uses_and_hint_picks_among_matches() {
        let mut a = wheat_offer();
        a.max_uses = 1;
        let b = Offer::new(stack(ti::WHEAT, 10), ItemStack::EMPTY, stack(ti::BREAD, 1), 5, 1, 0.05);
        let mut menu = MerchantMenu::new(1, vec![a, b]);
        // hint 1 selects the cheaper offer although offer 0 matches first
        menu.hint = 1;
        assert_eq!(menu.update(&stack(ti::WHEAT, 30), &ItemStack::EMPTY).item_id, ti::BREAD);
        menu.hint = -1;
        assert_eq!(menu.update(&stack(ti::WHEAT, 30), &ItemStack::EMPTY).item_id, ti::EMERALD);
        let mut top = [stack(ti::WHEAT, 30), ItemStack::EMPTY, stack(ti::EMERALD, 1)];
        menu.complete(&mut top);
        assert!(menu.offers[0].is_out_of_stock());
        // offer 0 is sold out, so the next match is offer 1
        assert_eq!(menu.update(&top[0], &top[1]).item_id, ti::BREAD);
    }

    #[test]
    fn villager_levels_up_gains_trades_and_restocks() {
        let mut rng = StdRng::seed_from_u64(7);
        let mut data = VillagerData::with_profession(profession::FARMER, &mut rng);
        assert_eq!(data.level, 1);
        assert_eq!(data.offers.len(), 2);
        let (orbs, leveled) = data.complete_trade(0, &mut rng).unwrap();
        assert!((3..=6).contains(&orbs));
        assert_eq!(data.offers[0].uses, 1);
        assert!(!leveled || data.xp >= 10);
        assert!(data.add_xp(10, &mut rng));
        assert_eq!(data.level, 2);
        assert_eq!(data.offers.len(), 4);
        assert!(data.complete_trade(9, &mut rng).is_none());
        // Advancing through the remaining levels must unlock their offers.
        assert!(data.add_xp(300, &mut rng));
        assert_eq!(data.level, 5);
        assert_eq!(data.offers.len(), 10);

        data.offers[0].uses = data.offers[0].max_uses;
        assert!(data.maybe_restock(5));
        assert_eq!(data.offers[0].uses, 0);
        assert!(data.offers[0].demand > 0, "fully used trade gains demand");
        assert!(!data.maybe_restock(11_999), "same half day");
        assert!(data.maybe_restock(12_000));
        assert!(data.maybe_restock(24_000));
    }

    #[test]
    fn every_profession_has_level_one_and_two_trades() {
        let mut rng = StdRng::seed_from_u64(3);
        for &p in &profession::TRADING {
            let mut data = VillagerData::with_profession(p, &mut rng);
            assert!(!data.offers.is_empty(), "profession {p}");
            data.add_xp(10, &mut rng);
            assert!(data.offers.len() >= 3, "profession {p} level 2 trades");
            assert!(data.offers.iter().all(|o| !o.cost_a.is_empty() && !o.result.is_empty()));
        }
    }

    #[test]
    fn every_profession_unlocks_offers_through_master() {
        let mut rng = StdRng::seed_from_u64(31);
        for &p in &profession::TRADING {
            let mut data = VillagerData::with_profession(p, &mut rng);
            data.add_xp(1000, &mut rng);
            assert_eq!(data.level, MAX_LEVEL, "profession {p}");
            assert_eq!(data.offers.len(), 10, "profession {p} should have two offers per level");
            assert!(data.offers.iter().all(|offer| {
                !offer.cost_a.is_empty()
                    && !offer.result.is_empty()
                    && crate::commands::items::ITEM_NAMES.get(offer.cost_a.item_id as usize).is_some()
                    && (offer.cost_b.is_empty()
                        || crate::commands::items::ITEM_NAMES.get(offer.cost_b.item_id as usize).is_some())
                    && crate::commands::items::ITEM_NAMES.get(offer.result.item_id as usize).is_some()
            }), "profession {p} contains an invalid item id");
        }
    }

    #[test]
    fn librarian_book_offers_are_valid() {
        let mut rng = StdRng::seed_from_u64(11);
        for _ in 0..200 {
            let offer = enchanted_book_offer(&book_listing(), &mut rng);
            assert_eq!(offer.result.item_id, enchant::ITEM_ENCHANTED_BOOK);
            let list = offer.result.enchantments();
            assert_eq!(list.len(), 1);
            let def = enchant::def(list[0].0).unwrap();
            assert!(!def.curse);
            assert!((1..=def.max_level).contains(&list[0].1));
            assert!((5..=64).contains(&offer.cost_a.count) || def.treasure, "{}", offer.cost_a.count);
            assert_eq!(offer.cost_b, stack(ti::INK_SAC, 1));
        }
    }

    fn book_listing() -> Listing {
        book(1)
    }

    #[test]
    fn villager_data_round_trips_and_rejects_garbage() {
        let mut rng = StdRng::seed_from_u64(5);
        let mut data = VillagerData::with_profession(profession::LIBRARIAN, &mut rng);
        data.add_xp(12, &mut rng);
        data.offers[0].uses = 3;
        data.offers[0].demand = 4;
        data.restock_slot = 2;
        let bytes = data.encode();
        assert_eq!(VillagerData::decode(&bytes), Some(data));
        assert!(VillagerData::decode(&bytes[..bytes.len() - 1]).is_none());
        assert!(VillagerData::decode(&[9, 0, 0]).is_none());
        let mut trailing = bytes;
        trailing.push(1);
        assert!(VillagerData::decode(&trailing).is_none());
    }
}
