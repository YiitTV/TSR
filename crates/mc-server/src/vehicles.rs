//! Vehicles (boats, minecarts) and non-living decoration entities (item
//! frames, paintings, armor stands, leash knots): state, protocol ids,
//! metadata encoding and persistence. World/manager integration lives in
//! `entities/vehicle_ext.rs`, rail logic in `rails.rs`.
//!
//! Ids verified against `entities.json` / `items.json` (1.21.11):
//! boats `oak 89/90(chest) spruce 125/126 birch 12/13 jungle 74/75 acacia 0/1
//! dark_oak 33/34 mangrove 81/82 cherry 23/24 pale_oak 94/95 bamboo raft 9 /
//! chest raft 8`, minecart 85, chest 25, furnace 56, hopper 65, tnt 133,
//! item_frame 73, glow_item_frame 60, painting 93, armor_stand 5, leash_knot 76.
//!
//! Metadata indexes (entity metadata serializers byte=0 int=1 float=3
//! item_stack=7 boolean=8 rotations=9 painting_variant=30):
//! * boat: 8 hurt(int) 9 hurt dir(int) 10 damage(float) 11/12 paddle L/R(bool)
//! * minecart: 8/9/10 as above, 14 fuel(bool, furnace minecart)
//! * item frame: 8 item(slot) 9 rotation(int); Spawn Entity data = facing 3D value
//! * painting: 8 variant (holder id + 1); data = facing 3D value
//! * armor stand: 15 flags(byte) 16..=21 head/body/left arm/right arm/left leg/right leg poses

use mc_protocol::codec::{PacketReader, PacketWriter};
use uuid::Uuid;

use crate::inventory::ItemStack;

pub const SERIALIZER_BYTE: i32 = 0;
pub const SERIALIZER_INT: i32 = 1;
pub const SERIALIZER_FLOAT: i32 = 3;
pub const SERIALIZER_ITEM: i32 = 7;
pub const SERIALIZER_BOOL: i32 = 8;
pub const SERIALIZER_ROTATIONS: i32 = 9;
pub const SERIALIZER_PAINTING_VARIANT: i32 = 30;

/// Clientbound Set Passengers.
pub const SERVER_SET_PASSENGERS_ID: i32 = 0x69;
/// Clientbound Vehicle Move.
pub const SERVER_VEHICLE_MOVE_ID: i32 = 0x37;
/// Serverbound Move Vehicle (x, y, z f64, yaw, pitch f32, on_ground bool).
pub const CLIENT_VEHICLE_MOVE_ID: i32 = 0x21;
/// Serverbound Paddle Boat (left, right bools).
pub const CLIENT_STEER_BOAT_ID: i32 = 0x22;
/// Clientbound Set Equipment.
pub const SERVER_ENTITY_EQUIPMENT_ID: i32 = 0x64;

pub const LEASH_KNOT_TYPE: i32 = 76;
pub const END_CRYSTAL_ITEM: u32 = 1282;
pub const LEAD_ITEM: u32 = 1261;
pub const ITEM_FRAME_ITEM: u32 = 1224;
pub const GLOW_ITEM_FRAME_ITEM: u32 = 1225;
pub const PAINTING_ITEM: u32 = 985;
pub const ARMOR_STAND_ITEM: u32 = 1254;
pub const COAL_ITEM: u32 = 896;
pub const CHARCOAL_ITEM: u32 = 897;
pub const CHEST_ITEM: u32 = 331;
pub const FURNACE_ITEM: u32 = 334;
pub const HOPPER_ITEM: u32 = 727;
pub const TNT_ITEM: u32 = 746;
pub const RAIL_ITEMS: [u32; 4] = [833, 834, 835, 836];

// ---------------------------------------------------------------------------
// Boats
// ---------------------------------------------------------------------------

pub const WOOD_NAMES: [&str; 10] = [
    "oak", "spruce", "birch", "jungle", "acacia", "dark_oak", "mangrove", "cherry", "pale_oak", "bamboo",
];
/// `(boat, chest boat)` entity type ids per wood (bamboo = raft).
const BOAT_TYPES: [(i32, i32); 10] = [
    (89, 90),
    (125, 126),
    (12, 13),
    (74, 75),
    (0, 1),
    (33, 34),
    (81, 82),
    (23, 24),
    (94, 95),
    (9, 8),
];
/// `(boat, chest boat)` item ids per wood.
const BOAT_ITEMS: [(u32, u32); 10] = [
    (863, 864),
    (865, 866),
    (867, 868),
    (869, 870),
    (871, 872),
    (875, 876),
    (879, 880),
    (873, 874),
    (877, 878),
    (881, 882),
];
/// `[plain, chest]` entity type names per wood.
const BOAT_NAMES: [[&str; 2]; 10] = [
    ["oak_boat", "oak_chest_boat"],
    ["spruce_boat", "spruce_chest_boat"],
    ["birch_boat", "birch_chest_boat"],
    ["jungle_boat", "jungle_chest_boat"],
    ["acacia_boat", "acacia_chest_boat"],
    ["dark_oak_boat", "dark_oak_chest_boat"],
    ["mangrove_boat", "mangrove_chest_boat"],
    ["cherry_boat", "cherry_chest_boat"],
    ["pale_oak_boat", "pale_oak_chest_boat"],
    ["bamboo_raft", "bamboo_chest_raft"],
];
/// Entity named by `/summon` that needs no placement context (boats, minecarts, armor stands).
pub fn summon_extra(name: &str) -> Option<ExtraEntity> {
    let name = name.strip_prefix("minecraft:").unwrap_or(name);
    for (wood, names) in BOAT_NAMES.iter().enumerate() {
        for (chest, boat) in names.iter().enumerate() {
            if *boat == name {
                return Some(ExtraEntity::Boat(BoatState::new(wood as u8, chest == 1)));
            }
        }
    }
    if name == "armor_stand" {
        return Some(ExtraEntity::Stand(ArmorStandState::new()));
    }
    CartKind::ALL
        .into_iter()
        .find(|k| k.name() == name)
        .map(|k| ExtraEntity::Cart(CartState::new(k)))
}

pub const BOAT_HALF_WIDTH: f64 = 0.6875;
pub const BOAT_HEIGHT: f64 = 0.5625;
pub const CART_HALF_WIDTH: f64 = 0.49;
pub const CART_HEIGHT: f64 = 0.7;

/// Boat/raft wood index from an item id (`(wood, chest)`).
pub fn boat_from_item(item: u32) -> Option<(u8, bool)> {
    BOAT_ITEMS.iter().enumerate().find_map(|(i, &(plain, chest))| {
        if item == plain {
            Some((i as u8, false))
        } else if item == chest {
            Some((i as u8, true))
        } else {
            None
        }
    })
}

#[derive(Clone, Debug, PartialEq)]
pub struct BoatState {
    pub wood: u8,
    pub chest: bool,
    pub passengers: Vec<i32>,
    pub paddle: [bool; 2],
    pub damage: f32,
    pub hurt_ticks: u8,
    /// Last position accepted from the controlling client (anti-teleport sanity check).
    pub controlled: bool,
}

impl BoatState {
    pub fn new(wood: u8, chest: bool) -> Self {
        Self {
            wood: wood.min(9),
            chest,
            passengers: Vec::new(),
            paddle: [false; 2],
            damage: 0.0,
            hurt_ticks: 0,
            controlled: false,
        }
    }

    pub fn type_id(&self) -> i32 {
        let (plain, chest) = BOAT_TYPES[usize::from(self.wood.min(9))];
        if self.chest { chest } else { plain }
    }

    pub fn item_id(&self) -> u32 {
        let (plain, chest) = BOAT_ITEMS[usize::from(self.wood.min(9))];
        if self.chest { chest } else { plain }
    }

    pub fn seats(&self) -> usize {
        if self.chest { 1 } else { 2 }
    }

    pub fn name(&self) -> String {
        let wood = WOOD_NAMES[usize::from(self.wood.min(9))];
        match (wood, self.chest) {
            ("bamboo", false) => "bamboo_raft".into(),
            ("bamboo", true) => "bamboo_chest_raft".into(),
            (w, false) => format!("{w}_boat"),
            (w, true) => format!("{w}_chest_boat"),
        }
    }
}

// ---------------------------------------------------------------------------
// Minecarts
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CartKind {
    Rideable,
    Chest,
    Furnace,
    Tnt,
    Hopper,
}

impl CartKind {
    pub const ALL: [CartKind; 5] = [
        CartKind::Rideable,
        CartKind::Chest,
        CartKind::Furnace,
        CartKind::Tnt,
        CartKind::Hopper,
    ];

    pub fn type_id(self) -> i32 {
        match self {
            CartKind::Rideable => 85,
            CartKind::Chest => 25,
            CartKind::Furnace => 56,
            CartKind::Tnt => 133,
            CartKind::Hopper => 65,
        }
    }

    pub fn item_id(self) -> u32 {
        match self {
            CartKind::Rideable => 854,
            CartKind::Chest => 855,
            CartKind::Furnace => 856,
            CartKind::Tnt => 857,
            CartKind::Hopper => 858,
        }
    }

    pub fn from_item(item: u32) -> Option<CartKind> {
        Self::ALL.into_iter().find(|k| k.item_id() == item)
    }

    pub fn name(self) -> &'static str {
        match self {
            CartKind::Rideable => "minecart",
            CartKind::Chest => "chest_minecart",
            CartKind::Furnace => "furnace_minecart",
            CartKind::Tnt => "tnt_minecart",
            CartKind::Hopper => "hopper_minecart",
        }
    }

    fn tag(self) -> u8 {
        self as u8
    }

    fn from_tag(tag: u8) -> Option<CartKind> {
        Self::ALL.get(usize::from(tag)).copied()
    }

    /// Whether a player can sit in it.
    pub fn rideable(self) -> bool {
        self == CartKind::Rideable
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct CartState {
    pub kind: CartKind,
    pub passengers: Vec<i32>,
    pub damage: f32,
    pub hurt_ticks: u8,
    /// Remaining furnace fuel in ticks.
    pub fuel: u16,
    /// Furnace minecart push direction (x, z).
    pub push: [f64; 2],
    /// TNT minecart fuse in ticks (`-1` = not lit).
    pub fuse: i32,
    pub hopper_cooldown: u8,
    /// Block of the activator rail that last affected the cart (avoid repeats).
    pub on_rail: bool,
    /// Rail block under the cart last tick (detector rail bookkeeping).
    pub last_rail: Option<[i32; 3]>,
    /// Heading flip bookkeeping of the legacy minecart behaviour.
    pub flipped: bool,
    /// Hopper minecart disabled by a powered activator rail.
    pub disabled: bool,
}

impl CartState {
    pub fn new(kind: CartKind) -> Self {
        Self {
            kind,
            passengers: Vec::new(),
            damage: 0.0,
            hurt_ticks: 0,
            fuel: 0,
            push: [0.0; 2],
            fuse: -1,
            hopper_cooldown: 0,
            on_rail: false,
            last_rail: None,
            flipped: false,
            disabled: false,
        }
    }
}

// ---------------------------------------------------------------------------
// Hanging entities
// ---------------------------------------------------------------------------

/// `Direction.get3DDataValue` order: down, up, north, south, west, east.
pub const FACE_STEP: [[i32; 3]; 6] = [[0, -1, 0], [0, 1, 0], [0, 0, -1], [0, 0, 1], [-1, 0, 0], [1, 0, 0]];

pub fn face_opposite(face: u8) -> u8 {
    face ^ 1
}

/// Yaw (degrees) and pitch vanilla assigns to a hanging entity facing `face`.
pub fn hanging_rotation(face: u8) -> (f32, f32) {
    match face {
        0 => (0.0, 90.0),
        1 => (0.0, -90.0),
        2 => (180.0, 0.0),
        3 => (0.0, 0.0),
        4 => (90.0, 0.0),
        _ => (270.0, 0.0),
    }
}

/// Entity position of a one-block hanging entity (item frame) in block `block`.
pub fn frame_position(block: [i32; 3], face: u8) -> [f64; 3] {
    let step = FACE_STEP[usize::from(face.min(5))];
    [
        f64::from(block[0]) + 0.5 - f64::from(step[0]) * 0.46875,
        f64::from(block[1]) + 0.5 - f64::from(step[1]) * 0.46875,
        f64::from(block[2]) + 0.5 - f64::from(step[2]) * 0.46875,
    ]
}

#[derive(Clone, Debug, PartialEq)]
pub struct FrameState {
    pub glow: bool,
    pub face: u8,
    pub block: [i32; 3],
    pub item: ItemStack,
    pub rotation: u8,
}

impl FrameState {
    pub fn new(glow: bool, face: u8, block: [i32; 3]) -> Self {
        Self { glow, face: face.min(5), block, item: ItemStack::EMPTY, rotation: 0 }
    }

    /// Redstone comparator output of the frame (0 empty, 1..=8 by rotation).
    pub fn comparator_output(&self) -> u8 {
        if self.item.is_empty() { 0 } else { self.rotation % 8 + 1 }
    }
}

/// `(name, width, height, placeable)` in registry order (`painting_variant`).
pub const PAINTINGS: [(&str, u8, u8, bool); 50] = [
    ("alban", 1, 1, true),
    ("aztec", 1, 1, true),
    ("aztec2", 1, 1, true),
    ("backyard", 3, 4, true),
    ("baroque", 2, 2, true),
    ("bomb", 1, 1, true),
    ("bouquet", 3, 3, true),
    ("burning_skull", 4, 4, true),
    ("bust", 2, 2, true),
    ("cavebird", 3, 3, true),
    ("changing", 4, 2, true),
    ("cotan", 3, 3, true),
    ("courbet", 2, 1, true),
    ("creebet", 2, 1, true),
    ("dennis", 3, 3, true),
    ("donkey_kong", 4, 3, true),
    ("earth", 2, 2, false),
    ("endboss", 3, 3, true),
    ("fern", 3, 3, true),
    ("fighters", 4, 2, true),
    ("finding", 4, 2, true),
    ("fire", 2, 2, false),
    ("graham", 1, 2, true),
    ("humble", 2, 2, true),
    ("kebab", 1, 1, true),
    ("lowmist", 4, 2, true),
    ("match", 2, 2, true),
    ("meditative", 1, 1, true),
    ("orb", 4, 4, true),
    ("owlemons", 3, 3, true),
    ("passage", 4, 2, true),
    ("pigscene", 4, 4, true),
    ("plant", 1, 1, true),
    ("pointer", 4, 4, true),
    ("pond", 3, 4, true),
    ("pool", 2, 1, true),
    ("prairie_ride", 1, 2, true),
    ("sea", 2, 1, true),
    ("skeleton", 4, 3, true),
    ("skull_and_roses", 2, 2, true),
    ("stage", 2, 2, true),
    ("sunflowers", 3, 3, true),
    ("sunset", 2, 1, true),
    ("tides", 3, 3, true),
    ("unpacked", 4, 4, true),
    ("void", 2, 2, true),
    ("wanderer", 1, 2, true),
    ("wasteland", 1, 1, true),
    ("water", 2, 2, false),
    ("wind", 2, 2, false),
];
pub const PAINTING_WITHER_FALLBACK: usize = 0;

/// Variants that can be placed (tag `painting_variant/placeable`).
pub fn placeable_variants() -> impl Iterator<Item = usize> {
    PAINTINGS.iter().enumerate().filter(|(_, p)| p.3).map(|(i, _)| i)
}

/// Direction counter-clockwise (seen from above) of a horizontal facing: the
/// painting's "left to right" axis.
pub fn counter_clockwise(face: u8) -> u8 {
    match face {
        2 => 4, // north -> west
        4 => 3, // west -> south
        3 => 5, // south -> east
        5 => 2, // east -> north
        other => other,
    }
}

/// Block cells covered by a painting of `variant` anchored at `block` facing
/// `face` (vanilla: width extends toward the counter-clockwise side... the
/// anchor is the lower-left-most cell as seen from the front).
pub fn painting_cells(block: [i32; 3], face: u8, width: u8, height: u8) -> Vec<[i32; 3]> {
    let ccw = FACE_STEP[usize::from(counter_clockwise(face))];
    let left = i32::from((width - 1) / 2);
    // Vanilla offsets the anchor so that even sizes extend one block further to the right.
    let mut cells = Vec::new();
    for w in 0..i32::from(width) {
        for h in 0..i32::from(height) {
            // vanilla HangingEntity.canSurvive: offsets k - (w-1)/2 along the counter-clockwise direction
            let along = w - left;
            cells.push([
                block[0] + ccw[0] * along,
                block[1] + h - i32::from((height - 1) / 2),
                block[2] + ccw[2] * along,
            ]);
        }
    }
    cells
}

/// Entity centre of a painting (vanilla `HangingEntity.calculateBoundingBox`).
pub fn painting_position(block: [i32; 3], face: u8, width: u8, height: u8) -> [f64; 3] {
    let step = FACE_STEP[usize::from(face.min(5))];
    let ccw = FACE_STEP[usize::from(counter_clockwise(face))];
    let off_w = if width % 2 == 0 { 0.5 } else { 0.0 };
    let off_h = if height % 2 == 0 { 0.5 } else { 0.0 };
    [
        f64::from(block[0]) + 0.5 - f64::from(step[0]) * 0.46875 + f64::from(ccw[0]) * off_w,
        f64::from(block[1]) + 0.5 + off_h,
        f64::from(block[2]) + 0.5 - f64::from(step[2]) * 0.46875 + f64::from(ccw[2]) * off_w,
    ]
}

/// Chooses among the largest placeable variants that `fits` (vanilla picks a
/// random variant of maximal area). `roll` selects among ties.
pub fn choose_painting(fits: impl Fn(usize, u8, u8) -> bool, roll: usize) -> Option<usize> {
    let fitting: Vec<usize> = placeable_variants().filter(|&i| fits(i, PAINTINGS[i].1, PAINTINGS[i].2)).collect();
    let best = fitting.iter().map(|&i| u32::from(PAINTINGS[i].1) * u32::from(PAINTINGS[i].2)).max()?;
    let top: Vec<usize> = fitting
        .into_iter()
        .filter(|&i| u32::from(PAINTINGS[i].1) * u32::from(PAINTINGS[i].2) == best)
        .collect();
    Some(top[roll % top.len()])
}

#[derive(Clone, Debug, PartialEq)]
pub struct PaintingState {
    pub face: u8,
    pub variant: u8,
    pub block: [i32; 3],
}

impl PaintingState {
    pub fn size(&self) -> (u8, u8) {
        let p = PAINTINGS[usize::from(self.variant).min(PAINTINGS.len() - 1)];
        (p.1, p.2)
    }
}

// ---------------------------------------------------------------------------
// Armor stand
// ---------------------------------------------------------------------------

pub const STAND_SMALL: u8 = 1;
pub const STAND_ARMS: u8 = 4;
pub const STAND_NO_BASE: u8 = 8;
pub const STAND_MARKER: u8 = 16;

/// Pose rotation index: head, body, left arm, right arm, left leg, right leg.
pub const DEFAULT_POSES: [[f32; 3]; 6] = [
    [0.0, 0.0, 0.0],
    [0.0, 0.0, 0.0],
    [-10.0, 0.0, -10.0],
    [-15.0, 0.0, 10.0],
    [-1.0, 0.0, -1.0],
    [1.0, 0.0, 1.0],
];

/// Equipment slot ids (wire order): main hand, off hand, feet, legs, chest, head.
pub const EQUIP_SLOTS: [i8; 6] = [0, 1, 2, 3, 4, 5];

#[derive(Clone, Debug, PartialEq)]
pub struct ArmorStandState {
    pub flags: u8,
    pub poses: [[f32; 3]; 6],
    /// Indexed by wire slot id: 0 main, 1 off, 2 feet, 3 legs, 4 chest, 5 head.
    pub equipment: [ItemStack; 6],
    /// Tick of the last punch (two punches within 5 ticks break it, vanilla).
    pub last_hit_tick: u64,
}

impl ArmorStandState {
    pub fn new() -> Self {
        Self { flags: 0, poses: DEFAULT_POSES, equipment: [ItemStack::EMPTY; 6], last_hit_tick: 0 }
    }

    pub fn small(&self) -> bool {
        self.flags & STAND_SMALL != 0
    }
}

impl Default for ArmorStandState {
    fn default() -> Self {
        Self::new()
    }
}

/// Wire equipment slot of an armor item: inventory armor slot 0 head..3 feet.
pub fn equipment_slot_for_armor(armor_slot: u8) -> i8 {
    match armor_slot {
        0 => 5,
        1 => 4,
        2 => 3,
        _ => 2,
    }
}

// ---------------------------------------------------------------------------
// The entity payload
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub enum ExtraEntity {
    Boat(BoatState),
    Cart(CartState),
    Frame(FrameState),
    Painting(PaintingState),
    Stand(ArmorStandState),
    /// Leash knot on the fence at `block`.
    Knot([i32; 3]),
}

impl ExtraEntity {
    pub fn type_id(&self) -> i32 {
        match self {
            ExtraEntity::Boat(b) => b.type_id(),
            ExtraEntity::Cart(c) => c.kind.type_id(),
            ExtraEntity::Frame(f) => {
                if f.glow {
                    60
                } else {
                    73
                }
            }
            ExtraEntity::Painting(_) => 93,
            ExtraEntity::Stand(_) => 5,
            ExtraEntity::Knot(_) => LEASH_KNOT_TYPE,
        }
    }

    pub fn type_name(&self) -> &'static str {
        match self {
            ExtraEntity::Boat(b) => BOAT_NAMES[usize::from(b.wood.min(9))][usize::from(b.chest)],
            ExtraEntity::Cart(c) => c.kind.name(),
            ExtraEntity::Frame(f) => {
                if f.glow {
                    "glow_item_frame"
                } else {
                    "item_frame"
                }
            }
            ExtraEntity::Painting(_) => "painting",
            ExtraEntity::Stand(_) => "armor_stand",
            ExtraEntity::Knot(_) => "leash_knot",
        }
    }

    /// Spawn Entity `objectData`.
    pub fn object_data(&self) -> i32 {
        match self {
            ExtraEntity::Frame(f) => i32::from(f.face),
            ExtraEntity::Painting(p) => i32::from(p.face),
            _ => 0,
        }
    }

    pub fn half_width(&self) -> f64 {
        match self {
            ExtraEntity::Boat(_) => BOAT_HALF_WIDTH,
            ExtraEntity::Cart(_) => CART_HALF_WIDTH,
            ExtraEntity::Frame(_) | ExtraEntity::Painting(_) => 0.5,
            ExtraEntity::Stand(s) => {
                if s.small() { 0.25 } else { 0.5 }
            }
            ExtraEntity::Knot(_) => 0.1875,
        }
    }

    pub fn height(&self) -> f64 {
        match self {
            ExtraEntity::Boat(_) => BOAT_HEIGHT,
            ExtraEntity::Cart(_) => CART_HEIGHT,
            ExtraEntity::Frame(_) | ExtraEntity::Painting(_) => 0.5,
            ExtraEntity::Stand(s) => {
                if s.small() { 0.9875 } else { 1.975 }
            }
            ExtraEntity::Knot(_) => 0.5,
        }
    }

    pub fn passengers(&self) -> &[i32] {
        match self {
            ExtraEntity::Boat(b) => &b.passengers,
            ExtraEntity::Cart(c) => &c.passengers,
            _ => &[],
        }
    }

    pub fn passengers_mut(&mut self) -> Option<&mut Vec<i32>> {
        match self {
            ExtraEntity::Boat(b) => Some(&mut b.passengers),
            ExtraEntity::Cart(c) => Some(&mut c.passengers),
            _ => None,
        }
    }

    pub fn is_vehicle(&self) -> bool {
        matches!(self, ExtraEntity::Boat(_) | ExtraEntity::Cart(_))
    }

    pub fn is_hanging(&self) -> bool {
        matches!(self, ExtraEntity::Frame(_) | ExtraEntity::Painting(_) | ExtraEntity::Knot(_))
    }

    /// Item dropped when the entity is destroyed.
    pub fn drop_item(&self) -> ItemStack {
        match self {
            ExtraEntity::Boat(b) => ItemStack::new(b.item_id(), 1),
            ExtraEntity::Cart(c) => ItemStack::new(c.kind.item_id(), 1),
            ExtraEntity::Frame(f) => {
                ItemStack::new(if f.glow { GLOW_ITEM_FRAME_ITEM } else { ITEM_FRAME_ITEM }, 1)
            }
            ExtraEntity::Painting(_) => ItemStack::new(PAINTING_ITEM, 1),
            ExtraEntity::Stand(_) => ItemStack::new(ARMOR_STAND_ITEM, 1),
            ExtraEntity::Knot(_) => ItemStack::EMPTY,
        }
    }

    // -- metadata -----------------------------------------------------------

    /// Full Set Entity Metadata payload for a freshly spawned entity.
    pub fn spawn_metadata(&self, id: i32) -> Option<Vec<u8>> {
        let mut m = Meta::new(id);
        match self {
            ExtraEntity::Boat(b) => {
                m.bool(11, b.paddle[0]);
                m.bool(12, b.paddle[1]);
            }
            ExtraEntity::Cart(c) => {
                if c.kind == CartKind::Furnace {
                    m.bool(14, c.fuel > 0);
                }
            }
            ExtraEntity::Frame(f) => {
                if !f.item.is_empty() {
                    m.item(8, f.item);
                }
                if f.rotation != 0 {
                    m.int(9, i32::from(f.rotation));
                }
            }
            ExtraEntity::Painting(p) => m.painting_variant(8, p.variant),
            ExtraEntity::Stand(s) => {
                if s.flags != 0 {
                    m.byte(15, s.flags as i8);
                }
                for (i, pose) in s.poses.iter().enumerate() {
                    if *pose != DEFAULT_POSES[i] {
                        m.rotations(16 + i as u8, *pose);
                    }
                }
            }
            ExtraEntity::Knot(_) => {}
        }
        m.finish()
    }

    /// Hurt-shake metadata (boats and minecarts).
    pub fn hurt_metadata(&self, id: i32, dir: i32) -> Option<Vec<u8>> {
        let (ticks, damage) = match self {
            ExtraEntity::Boat(b) => (i32::from(b.hurt_ticks), b.damage),
            ExtraEntity::Cart(c) => (i32::from(c.hurt_ticks), c.damage),
            _ => return None,
        };
        let mut m = Meta::new(id);
        m.int(8, ticks);
        m.int(9, dir);
        m.float(10, damage);
        m.finish()
    }

    // -- persistence --------------------------------------------------------

    pub fn encode(&self, w: &mut PacketWriter) {
        match self {
            ExtraEntity::Boat(b) => {
                w.put_u8(1);
                w.put_u8(b.wood);
                w.put_bool(b.chest);
            }
            ExtraEntity::Cart(c) => {
                w.put_u8(2);
                w.put_u8(c.kind.tag());
                w.put_varint(i32::from(c.fuel));
                w.put_f64(c.push[0]);
                w.put_f64(c.push[1]);
                w.put_varint(c.fuse);
            }
            ExtraEntity::Frame(f) => {
                w.put_u8(3);
                w.put_bool(f.glow);
                w.put_u8(f.face);
                put_block(w, f.block);
                w.put_u8(f.rotation);
                put_stack(w, f.item);
            }
            ExtraEntity::Painting(p) => {
                w.put_u8(4);
                w.put_u8(p.face);
                w.put_u8(p.variant);
                put_block(w, p.block);
            }
            ExtraEntity::Stand(s) => {
                w.put_u8(5);
                w.put_u8(s.flags);
                for pose in &s.poses {
                    for c in pose {
                        w.put_f32(*c);
                    }
                }
                for stack in &s.equipment {
                    put_stack(w, *stack);
                }
            }
            ExtraEntity::Knot(b) => {
                w.put_u8(6);
                put_block(w, *b);
            }
        }
    }

    pub fn decode(r: &mut PacketReader<'_>) -> Result<Option<ExtraEntity>, mc_protocol::codec::CodecError> {
        let tag = r.read_u8()?;
        Ok(match tag {
            1 => {
                let wood = r.read_u8()?;
                let chest = r.read_bool()?;
                Some(ExtraEntity::Boat(BoatState::new(wood, chest)))
            }
            2 => {
                let kind = CartKind::from_tag(r.read_u8()?);
                let fuel = r.read_varint()?;
                let push = [r.read_f64()?, r.read_f64()?];
                let fuse = r.read_varint()?;
                kind.map(|kind| {
                    let mut c = CartState::new(kind);
                    c.fuel = fuel.clamp(0, i32::from(u16::MAX)) as u16;
                    if push.iter().all(|v| v.is_finite()) {
                        c.push = push;
                    }
                    c.fuse = fuse;
                    ExtraEntity::Cart(c)
                })
            }
            3 => {
                let glow = r.read_bool()?;
                let face = r.read_u8()?.min(5);
                let block = read_block(r)?;
                let rotation = r.read_u8()? % 8;
                let item = read_stack(r)?;
                let mut f = FrameState::new(glow, face, block);
                f.rotation = rotation;
                f.item = item;
                Some(ExtraEntity::Frame(f))
            }
            4 => {
                let face = r.read_u8()?.min(5);
                let variant = r.read_u8()?;
                let block = read_block(r)?;
                (usize::from(variant) < PAINTINGS.len()).then_some(ExtraEntity::Painting(PaintingState {
                    face,
                    variant,
                    block,
                }))
            }
            5 => {
                let mut s = ArmorStandState::new();
                s.flags = r.read_u8()? & 0x1d;
                for pose in &mut s.poses {
                    for c in pose.iter_mut() {
                        *c = r.read_f32()?;
                        if !c.is_finite() {
                            *c = 0.0;
                        }
                    }
                }
                for stack in &mut s.equipment {
                    *stack = read_stack(r)?;
                }
                Some(ExtraEntity::Stand(s))
            }
            6 => Some(ExtraEntity::Knot(read_block(r)?)),
            _ => None,
        })
    }
}

fn put_block(w: &mut PacketWriter, b: [i32; 3]) {
    for c in b {
        w.put_i32(c);
    }
}

fn read_block(r: &mut PacketReader<'_>) -> Result<[i32; 3], mc_protocol::codec::CodecError> {
    Ok([r.read_i32()?, r.read_i32()?, r.read_i32()?])
}

fn put_stack(w: &mut PacketWriter, stack: ItemStack) {
    if stack.is_empty() {
        w.put_varint(0);
        return;
    }
    w.put_varint(crate::enchant::stored_id(&stack));
    w.put_u8(stack.count);
    crate::enchant::write_meta_tail(w, &stack);
}

fn read_stack(r: &mut PacketReader<'_>) -> Result<ItemStack, mc_protocol::codec::CodecError> {
    let raw = r.read_varint()?;
    if raw == 0 {
        return Ok(ItemStack::EMPTY);
    }
    let count = r.read_u8()?;
    let (item_id, has_meta) = crate::enchant::split_stored_id(raw).unwrap_or((0, false));
    let meta = if has_meta { crate::enchant::read_meta_tail(r)? } else { Default::default() };
    if item_id == 0 || count == 0 || count > 64 {
        return Ok(ItemStack::EMPTY);
    }
    let mut stack = ItemStack::new(item_id, count);
    stack.meta = meta;
    Ok(stack)
}

/// Stable virtual chest-store key for a vehicle inventory (`y = i32::MIN`
/// never collides with a real block).
pub fn virtual_chest_pos(uuid: Uuid) -> (i32, i32, i32) {
    let b = uuid.as_bytes();
    (
        i32::from_be_bytes([b[0], b[1], b[2], b[3]]),
        i32::MIN,
        i32::from_be_bytes([b[4], b[5], b[6], b[7]]),
    )
}

// ---------------------------------------------------------------------------
// Metadata writer
// ---------------------------------------------------------------------------

pub struct Meta {
    writer: PacketWriter,
    entries: usize,
}

impl Meta {
    pub fn new(id: i32) -> Self {
        let mut writer = PacketWriter::new();
        writer.put_varint(id);
        Self { writer, entries: 0 }
    }

    fn head(&mut self, index: u8, serializer: i32) {
        self.writer.put_u8(index);
        self.writer.put_varint(serializer);
        self.entries += 1;
    }

    pub fn byte(&mut self, index: u8, v: i8) {
        self.head(index, SERIALIZER_BYTE);
        self.writer.put_i8(v);
    }

    pub fn int(&mut self, index: u8, v: i32) {
        self.head(index, SERIALIZER_INT);
        self.writer.put_varint(v);
    }

    pub fn float(&mut self, index: u8, v: f32) {
        self.head(index, SERIALIZER_FLOAT);
        self.writer.put_f32(v);
    }

    pub fn bool(&mut self, index: u8, v: bool) {
        self.head(index, SERIALIZER_BOOL);
        self.writer.put_bool(v);
    }

    pub fn item(&mut self, index: u8, stack: ItemStack) {
        self.head(index, SERIALIZER_ITEM);
        mc_protocol::slot::put_slot_data(&mut self.writer, &crate::enchant::to_slot(&stack));
    }

    pub fn rotations(&mut self, index: u8, r: [f32; 3]) {
        self.head(index, SERIALIZER_ROTATIONS);
        for c in r {
            self.writer.put_f32(c);
        }
    }

    /// Registry holder: `registry id + 1` (0 would introduce an inline definition).
    pub fn painting_variant(&mut self, index: u8, variant: u8) {
        self.head(index, SERIALIZER_PAINTING_VARIANT);
        self.writer.put_varint(i32::from(variant) + 1);
    }

    /// `None` when no entry was written.
    pub fn finish(mut self) -> Option<Vec<u8>> {
        if self.entries == 0 {
            return None;
        }
        self.writer.put_u8(0xff);
        Some(self.writer.into_inner())
    }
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

/// Clientbound Vehicle Move payload.
pub fn encode_vehicle_move(pos: [f64; 3], yaw: f32, pitch: f32) -> Vec<u8> {
    let mut w = PacketWriter::new();
    for c in pos {
        w.put_f64(c);
    }
    w.put_f32(yaw);
    w.put_f32(pitch);
    w.into_inner()
}

/// Set Equipment payload for an armor stand (every non-empty slot plus
/// empty ones listed in `clear`).
pub fn encode_equipment(id: i32, entries: &[(i8, ItemStack)]) -> Vec<u8> {
    let mut w = PacketWriter::new();
    w.put_varint(id);
    for (i, (slot, stack)) in entries.iter().enumerate() {
        let more = i + 1 < entries.len();
        w.put_i8(if more { *slot | -128 } else { *slot });
        mc_protocol::slot::put_slot_data(&mut w, &crate::enchant::to_slot(stack));
    }
    w.into_inner()
}

/// Decoded Move Vehicle (serverbound).
pub fn decode_vehicle_move(payload: &[u8]) -> Result<([f64; 3], f32, f32, bool), mc_protocol::codec::CodecError> {
    let mut r = PacketReader::new(payload);
    let pos = [r.read_f64()?, r.read_f64()?, r.read_f64()?];
    let yaw = r.read_f32()?;
    let pitch = r.read_f32()?;
    let on_ground = r.read_bool()?;
    r.finish()?;
    Ok((pos, yaw, pitch, on_ground))
}

/// Decoded Paddle Boat (serverbound).
pub fn decode_steer_boat(payload: &[u8]) -> Result<[bool; 2], mc_protocol::codec::CodecError> {
    let mut r = PacketReader::new(payload);
    let left = r.read_bool()?;
    let right = r.read_bool()?;
    r.finish()?;
    Ok([left, right])
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paintings_follow_registry_order() {
        let source = include_str!("../../mc-protocol/src/registries.rs");
        let start = source.find("\"minecraft:painting_variant\"").expect("registry");
        let mut at = start;
        for (name, ..) in PAINTINGS {
            let needle = format!("\"minecraft:{name}\"");
            let found = source[at..].find(&needle).unwrap_or_else(|| panic!("{name} out of order"));
            at += found + needle.len();
        }
    }

    #[test]
    fn boat_ids_and_items() {
        let oak = BoatState::new(0, false);
        assert_eq!((oak.type_id(), oak.item_id()), (89, 863));
        let bamboo_chest = BoatState::new(9, true);
        assert_eq!((bamboo_chest.type_id(), bamboo_chest.item_id()), (8, 882));
        assert_eq!(bamboo_chest.name(), "bamboo_chest_raft");
        assert_eq!(boat_from_item(875), Some((5, false)));
        assert_eq!(boat_from_item(876), Some((5, true)));
        assert_eq!(boat_from_item(1), None);
    }

    #[test]
    fn summon_names_map_to_entities() {
        assert!(matches!(summon_extra("minecraft:oak_chest_boat"), Some(ExtraEntity::Boat(b)) if b.chest && b.wood == 0));
        assert!(matches!(summon_extra("bamboo_raft"), Some(ExtraEntity::Boat(b)) if !b.chest && b.wood == 9));
        assert!(matches!(summon_extra("hopper_minecart"), Some(ExtraEntity::Cart(c)) if c.kind == CartKind::Hopper));
        assert!(matches!(summon_extra("armor_stand"), Some(ExtraEntity::Stand(_))));
        assert!(summon_extra("cow").is_none());
    }

    #[test]
    fn hurt_metadata_bytes() {
        let mut cart = CartState::new(CartKind::Rideable);
        cart.hurt_ticks = 10;
        cart.damage = 10.0;
        let bytes = ExtraEntity::Cart(cart).hurt_metadata(7, -1).unwrap();
        // id, (8,int,10) (9,int,-1) (10,float,10.0), end
        assert_eq!(&bytes[..4], &[7, 8, 1, 10]);
        assert_eq!(bytes[bytes.len() - 1], 0xff);
        assert_eq!(&bytes[bytes.len() - 5..bytes.len() - 1], &10.0_f32.to_be_bytes());
    }

    #[test]
    fn set_passengers_bytes() {
        assert_eq!(encode_set_passengers(5, &[7, 300]), vec![5, 2, 7, 0xac, 0x02]);
        assert_eq!(encode_set_passengers(5, &[]), vec![5, 0]);
    }

    #[test]
    fn frame_metadata_bytes() {
        let mut f = FrameState::new(false, 2, [0, 64, 0]);
        assert!(ExtraEntity::Frame(f.clone()).spawn_metadata(9).is_none());
        f.rotation = 3;
        let bytes = ExtraEntity::Frame(f.clone()).spawn_metadata(9).unwrap();
        // id, index 9, serializer 1 (int), value 3, terminator
        assert_eq!(bytes, vec![9, 9, 1, 3, 0xff]);
        f.item = ItemStack::new(1, 1);
        let bytes = ExtraEntity::Frame(f).spawn_metadata(9).unwrap();
        assert_eq!(&bytes[..3], &[9, 8, 7]);
        assert_eq!(&bytes[bytes.len() - 4..], &[9, 1, 3, 0xff]);
    }

    #[test]
    fn painting_metadata_and_data() {
        let p = ExtraEntity::Painting(PaintingState { face: 3, variant: 4, block: [0, 0, 0] });
        assert_eq!(p.object_data(), 3);
        assert_eq!(p.spawn_metadata(1).unwrap(), vec![1, 8, 30, 5, 0xff]);
        assert_eq!(p.type_id(), 93);
    }

    #[test]
    fn armor_stand_metadata() {
        let mut s = ArmorStandState::new();
        assert!(ExtraEntity::Stand(s.clone()).spawn_metadata(2).is_none());
        s.flags = STAND_ARMS | STAND_NO_BASE;
        s.poses[0] = [10.0, 0.0, 0.0];
        let bytes = ExtraEntity::Stand(s).spawn_metadata(2).unwrap();
        assert_eq!(&bytes[..4], &[2, 15, 0, 12]);
        assert_eq!(&bytes[4..7], &[16, 9, 0x41]);
        assert_eq!(*bytes.last().unwrap(), 0xff);
    }

    #[test]
    fn painting_variant_fitting() {
        // Only a 2x1 space: largest placeable variants of area 2 (courbet/creebet/pool/sea/sunset/graham...)
        let pick = choose_painting(|_, w, h| w <= 2 && h <= 1, 0).unwrap();
        assert_eq!(u32::from(PAINTINGS[pick].1) * u32::from(PAINTINGS[pick].2), 2);
        assert!(PAINTINGS[pick].3);
        // 1x1 only
        let pick = choose_painting(|_, w, h| w == 1 && h == 1, 0).unwrap();
        assert_eq!((PAINTINGS[pick].1, PAINTINGS[pick].2), (1, 1));
        // nothing fits
        assert!(choose_painting(|_, _, _| false, 0).is_none());
        // non placeable never chosen
        for roll in 0..20 {
            let pick = choose_painting(|_, w, h| w == 2 && h == 2, roll).unwrap();
            assert!(PAINTINGS[pick].3);
        }
    }

    #[test]
    fn painting_geometry() {
        // 1x1 facing south at block (0,0,0): centre in block, near north (wall) side.
        let pos = painting_position([0, 64, 0], 3, 1, 1);
        assert_eq!(pos, [0.5, 64.5, 0.5 - 0.46875]);
        let cells = painting_cells([0, 64, 0], 3, 2, 2);
        assert_eq!(cells.len(), 4);
        assert!(cells.contains(&[0, 64, 0]));
    }

    #[test]
    fn persistence_round_trip() {
        let mut stand = ArmorStandState::new();
        stand.flags = STAND_ARMS;
        stand.equipment[5] = ItemStack::new(1, 1);
        stand.poses[3] = [1.0, 2.0, 3.0];
        let mut frame = FrameState::new(true, 4, [1, 2, 3]);
        frame.item = ItemStack::new(5, 1);
        frame.rotation = 6;
        let mut cart = CartState::new(CartKind::Furnace);
        cart.fuel = 300;
        cart.push = [1.0, 0.0];
        let all = vec![
            ExtraEntity::Boat(BoatState::new(7, true)),
            ExtraEntity::Cart(cart),
            ExtraEntity::Frame(frame),
            ExtraEntity::Painting(PaintingState { face: 5, variant: 12, block: [4, 5, 6] }),
            ExtraEntity::Stand(stand),
            ExtraEntity::Knot([9, 8, 7]),
        ];
        for entity in all {
            let mut w = PacketWriter::new();
            entity.encode(&mut w);
            let bytes = w.into_inner();
            let mut r = PacketReader::new(&bytes);
            let decoded = ExtraEntity::decode(&mut r).unwrap().unwrap();
            r.finish().unwrap();
            assert_eq!(decoded, entity);
        }
    }

    #[test]
    fn virtual_chest_positions_are_unreachable_and_stable() {
        let id = Uuid::from_u128(0x0102030405060708_090a0b0c0d0e0f10);
        let a = virtual_chest_pos(id);
        assert_eq!(a.1, i32::MIN);
        assert_eq!(a, virtual_chest_pos(id));
    }
}
