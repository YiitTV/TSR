//! Vehicles and hanging entities for the [`EntityManager`]: boats, minecarts,
//! item frames, paintings, armor stands and leash knots (state lives in
//! `vehicles::ExtraEntity`). Child module of `entities` so it can use the
//! manager's private state.
//!
//! Exact: placement rules, riding packets (Set Passengers / Move Vehicle /
//! Paddle Boat), hit/break behaviour, rail physics (see `rails`), inventories
//! of chest vehicles keyed by entity UUID. Approximated: unridden boat
//! buoyancy (settles at the water surface), mobs never board vehicles on
//! their own, hopper minecarts only collect item entities.

use std::collections::HashMap;

use super::*;
use crate::{
    blocks,
    hopper::{BoxKind, SlotStore},
    inventory::{self, Inventory},
    rails,
    vehicles::{
        self, ArmorStandState, BoatState, CartKind, CartState, ExtraEntity, FACE_STEP, FrameState, PaintingState,
    },
};

fn riders() -> &'static std::sync::Mutex<HashSet<i32>> {
    static RIDERS: std::sync::OnceLock<std::sync::Mutex<HashSet<i32>>> = std::sync::OnceLock::new();
    RIDERS.get_or_init(|| std::sync::Mutex::new(HashSet::new()))
}

fn set_riding(id: i32, riding: bool) {
    let mut set = riders().lock().unwrap_or_else(|e| e.into_inner());
    if riding {
        set.insert(id);
    } else {
        set.remove(&id);
    }
}

const HANGING_CHECK_INTERVAL: u64 = 10;
const DROP_PICKUP_DELAY: u16 = 10;
/// Damage above which boats and minecarts break (vanilla `getDamage() > 40`).
const BREAK_DAMAGE: f32 = 40.0;

/// Packets sent after Spawn Entity for [`ExtraEntity`] values.
pub(super) fn spawn_extra_packets(entity: &Entity, extra: &ExtraEntity) -> Vec<Packet> {
    let mut packets = Vec::new();
    if let Some(meta) = extra.spawn_metadata(entity.id) {
        packets.push(Packet::new(play::SERVER_ENTITY_METADATA_ID, meta));
    }
    if let ExtraEntity::Stand(stand) = extra {
        let entries: Vec<(i8, ItemStack)> = stand
            .equipment
            .iter()
            .enumerate()
            .filter(|(_, stack)| !stack.is_empty())
            .map(|(slot, stack)| (slot as i8, *stack))
            .collect();
        if !entries.is_empty() {
            packets.push(Packet::new(
                vehicles::SERVER_ENTITY_EQUIPMENT_ID,
                vehicles::encode_equipment(entity.id, &entries),
            ));
        }
    }
    if !extra.passengers().is_empty() {
        packets.push(Packet::new(
            vehicles::SERVER_SET_PASSENGERS_ID,
            vehicles::encode_set_passengers(entity.id, extra.passengers()),
        ));
    }
    packets
}

/// Request to place an item that creates an entity.
#[derive(Clone, Copy, Debug)]
pub struct PlaceRequest {
    pub dim: Dimension,
    pub item: ItemStack,
    pub clicked: [i32; 3],
    pub face: u8,
    pub player_pos: [f64; 3],
    pub yaw: f32,
    pub creative: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlaceOutcome {
    /// The item does not create an entity.
    NotMine,
    /// It would, but placement is not possible here.
    Rejected,
    Placed,
}

/// Window to open for a vehicle inventory.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OpenInventory {
    pub hopper: bool,
    pub pos: (i32, i32, i32),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct InteractResult {
    pub handled: bool,
    /// Inventory window slots changed by the interaction.
    pub changed_slots: Vec<usize>,
    pub open: Option<OpenInventory>,
}

impl InteractResult {
    fn done() -> Self {
        Self { handled: true, ..Self::default() }
    }
}

/// Player-side inputs of an interaction.
pub struct InteractCtx<'a> {
    pub player_id: i32,
    pub inventory: &'a mut Inventory,
    pub hand: i32,
    pub creative: bool,
    pub sneaking: bool,
    pub player_pos: [f64; 3],
    /// Hit position relative to the entity (Interact At).
    pub hit: Option<[f32; 3]>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum VehicleMove {
    Accepted,
    /// Rejected: the client is told to go back to this position.
    Corrected([f64; 3], f32, f32),
    Ignored,
}

#[derive(Default)]
struct Deferred {
    drops: Vec<(Dimension, [f64; 3], ItemStack)>,
    /// `(entity id, drops its item)`.
    removals: Vec<(i32, bool)>,
    explosions: Vec<(Dimension, [f64; 3], f32)>,
    sounds: Vec<(Dimension, &'static str, [f64; 3], f32, f32)>,
}

fn wrap_degrees(mut d: f32) -> f32 {
    d %= 360.0;
    if d >= 180.0 {
        d -= 360.0;
    }
    if d < -180.0 {
        d += 360.0;
    }
    d
}

fn dist2_xz(a: [f64; 3], b: [f64; 3]) -> f64 {
    (a[0] - b[0]).powi(2) + (a[2] - b[2]).powi(2)
}

/// Axis-aligned box of a hanging entity (item frame / painting).
pub fn hanging_box(extra: &ExtraEntity, pos: [f64; 3]) -> Option<([f64; 3], [f64; 3])> {
    let (face, w, h) = match extra {
        ExtraEntity::Frame(f) => (f.face, 0.75, 0.75),
        ExtraEntity::Painting(p) => {
            let (pw, ph) = p.size();
            (p.face, f64::from(pw), f64::from(ph))
        }
        _ => return None,
    };
    let thick = 0.0625;
    let half = match face {
        0 | 1 => [w / 2.0, thick / 2.0, h / 2.0],
        2 | 3 => [w / 2.0, h / 2.0, thick / 2.0],
        _ => [thick / 2.0, h / 2.0, w / 2.0],
    };
    Some(([pos[0] - half[0], pos[1] - half[1], pos[2] - half[2]], [pos[0] + half[0], pos[1] + half[1], pos[2] + half[2]]))
}

/// `(feet position, half width, height)` used for the player reach check.
fn reach_box(extra: &ExtraEntity, pos: [f64; 3]) -> ([f64; 3], f64, f64) {
    match extra {
        ExtraEntity::Frame(_) | ExtraEntity::Knot(_) => ([pos[0], pos[1] - 0.375, pos[2]], 0.5, 0.75),
        ExtraEntity::Painting(p) => {
            let (w, h) = p.size();
            let (w, h) = (f64::from(w), f64::from(h));
            ([pos[0], pos[1] - h / 2.0, pos[2]], w.max(h) / 2.0, h)
        }
        other => (pos, other.half_width(), other.height()),
    }
}

fn boxes_overlap(a: ([f64; 3], [f64; 3]), b: ([f64; 3], [f64; 3])) -> bool {
    (0..3).all(|i| a.0[i] < b.1[i] - 1e-9 && a.1[i] > b.0[i] + 1e-9)
}

fn insert_into(slots: &mut [ItemStack], mut stack: ItemStack) -> ItemStack {
    for slot in slots.iter_mut() {
        if !slot.is_empty() && slot.same_item(stack) && slot.count < slot.max() {
            let room = slot.max() - slot.count;
            let moved = room.min(stack.count);
            slot.count += moved;
            stack.count -= moved;
            if stack.count == 0 {
                return ItemStack::EMPTY;
            }
        }
    }
    for slot in slots.iter_mut() {
        if slot.is_empty() {
            *slot = stack;
            return ItemStack::EMPTY;
        }
    }
    stack
}

impl EntityManager {
    fn block_at(&self, dim: Dimension, x: i32, y: i32, z: i32) -> u32 {
        self.world.block_state_sync_in(dim, x, y, z).unwrap_or(blocks::AIR)
    }

    fn solid_at(&self, dim: Dimension, x: i32, y: i32, z: i32) -> bool {
        blocks::is_solid(self.block_at(dim, x, y, z))
    }

    /// Spawns a vehicle / hanging entity / armor stand. Returns its id.
    pub fn spawn_extra(&self, dim: Dimension, extra: ExtraEntity, pos: [f64; 3], yaw: f32, pitch: f32) -> i32 {
        let id = self.players.allocate_entity_id();
        let kind = EntityKind::Extra(extra);
        let health = kind.max_health();
        let mut inner = self.lock();
        let tick = inner.tick;
        inner.entities.insert(
            id,
            Entity {
                id,
                uuid: Uuid::from_u128(rand::random::<u128>()),
                kind,
                dimension: dim,
                pos,
                vel: [0.0; 3],
                yaw,
                pitch,
                on_ground: false,
                health,
                dying_ticks: None,
                blocked_horizontally: false,
                viewers: HashSet::new(),
                sent_q: quantize(pos),
                sent_yaw: play::angle_byte(yaw),
                sent_pitch: play::angle_byte(pitch),
                last_sync: tick,
                spawned_tick: tick,
            },
        );
        id
    }

    /// Spawns an armor stand with the given flags (`vehicles::STAND_*`).
    pub fn spawn_armor_stand(&self, dim: Dimension, pos: [f64; 3], yaw: f32, flags: u8) -> i32 {
        let mut stand = ArmorStandState::new();
        stand.flags = flags & 0x1d;
        self.spawn_extra(dim, ExtraEntity::Stand(stand), pos, yaw, 0.0)
    }

    /// Spawns a boat of `wood` (0 oak .. 9 bamboo raft).
    pub fn spawn_boat(&self, dim: Dimension, pos: [f64; 3], yaw: f32, wood: u8, chest: bool) -> i32 {
        self.spawn_extra(dim, ExtraEntity::Boat(BoatState::new(wood, chest)), pos, yaw, 0.0)
    }

    pub fn spawn_minecart(&self, dim: Dimension, pos: [f64; 3], kind: CartKind) -> i32 {
        self.spawn_extra(dim, ExtraEntity::Cart(CartState::new(kind)), pos, 0.0, 0.0)
    }

    /// Entity id of the leash knot on the fence at `block`, if any.
    pub fn knot_at(&self, dim: Dimension, block: [i32; 3]) -> Option<i32> {
        self.lock()
            .entities
            .values()
            .find(|e| e.dimension == dim && matches!(&e.kind, EntityKind::Extra(ExtraEntity::Knot(b)) if *b == block))
            .map(|e| e.id)
    }

    /// Returns the leash knot on `block`, creating it when missing.
    pub fn ensure_knot(&self, dim: Dimension, block: [i32; 3]) -> i32 {
        if let Some(id) = self.knot_at(dim, block) {
            return id;
        }
        let pos = [f64::from(block[0]) + 0.5, f64::from(block[1]) + 0.5, f64::from(block[2]) + 0.5];
        self.spawn_extra(dim, ExtraEntity::Knot(block), pos, 0.0, 0.0)
    }

    /// Whether `fence` can carry a leash knot (fences and walls).
    pub fn knot_supported(&self, dim: Dimension, fence: [i32; 3]) -> bool {
        blocks::by_state(self.block_at(dim, fence[0], fence[1], fence[2]))
            .is_some_and(|d| d.name.ends_with("_fence") || d.name.ends_with("_wall"))
    }

    /// Copy of the extra state of entity `id`.
    pub fn extra_of(&self, id: i32) -> Option<ExtraEntity> {
        match &self.lock().entities.get(&id)?.kind {
            EntityKind::Extra(x) => Some(x.clone()),
            _ => None,
        }
    }

    /// Edits the extra state of entity `id` and returns the closure result.
    pub fn with_extra<R>(&self, id: i32, f: impl FnOnce(&mut ExtraEntity) -> R) -> Option<R> {
        match &mut self.lock().entities.get_mut(&id)?.kind {
            EntityKind::Extra(x) => Some(f(x)),
            _ => None,
        }
    }

    /// Sets armor stand flags and syncs viewers.
    pub fn set_stand_flags(&self, id: i32, flags: u8) -> bool {
        let mut inner = self.lock();
        let Some(entity) = inner.entities.get_mut(&id) else { return false };
        let EntityKind::Extra(ExtraEntity::Stand(stand)) = &mut entity.kind else { return false };
        stand.flags = flags & 0x1d;
        let mut meta = vehicles::Meta::new(id);
        meta.byte(15, stand.flags as i8);
        if let Some(bytes) = meta.finish() {
            self.send_viewers(entity, play::SERVER_ENTITY_METADATA_ID, &bytes);
        }
        true
    }

    // ----------------------------------------------------------------------
    // Placement
    // ----------------------------------------------------------------------

    fn entity_boxes_free(&self, dim: Dimension, lo: [f64; 3], hi: [f64; 3], ignore_players: bool) -> bool {
        let area = (lo, hi);
        if !ignore_players {
            for p in self.players.list_in(dim) {
                if p.game_mode == 3 {
                    continue;
                }
                let b = ([p.x - 0.3, p.y, p.z - 0.3], [p.x + 0.3, p.y + 1.8, p.z + 0.3]);
                if boxes_overlap(area, b) {
                    return false;
                }
            }
        }
        let inner = self.lock();
        !inner.entities.values().any(|e| {
            if e.dimension != dim || e.dying_ticks.is_some() {
                return false;
            }
            if matches!(e.kind, EntityKind::Item { .. } | EntityKind::ExperienceOrb { .. } | EntityKind::Projectile(_)) {
                return false;
            }
            let hw = e.kind.half_width();
            boxes_overlap(
                area,
                ([e.pos[0] - hw, e.pos[1], e.pos[2] - hw], [e.pos[0] + hw, e.pos[1] + e.kind.height(), e.pos[2] + hw]),
            )
        })
    }

    fn hanging_overlaps(&self, dim: Dimension, probe: &ExtraEntity, pos: [f64; 3]) -> bool {
        let Some(mine) = hanging_box(probe, pos) else { return false };
        self.lock().entities.values().any(|e| {
            e.dimension == dim
                && matches!(&e.kind, EntityKind::Extra(x) if hanging_box(x, e.pos).is_some_and(|b| boxes_overlap(mine, b)))
        })
    }

    /// Whether a painting of `variant` anchored at `block` facing `face` fits.
    fn painting_fits(&self, dim: Dimension, block: [i32; 3], face: u8, variant: usize) -> bool {
        let (w, h) = (vehicles::PAINTINGS[variant].1, vehicles::PAINTINGS[variant].2);
        let behind = FACE_STEP[usize::from(vehicles::face_opposite(face))];
        for cell in vehicles::painting_cells(block, face, w, h) {
            if self.solid_at(dim, cell[0], cell[1], cell[2]) {
                return false;
            }
            let support = [cell[0] + behind[0], cell[1] + behind[1], cell[2] + behind[2]];
            let state = self.block_at(dim, support[0], support[1], support[2]);
            let diode = blocks::by_state(state).is_some_and(|d| matches!(d.name, "repeater" | "comparator"));
            if !blocks::is_solid(state) && !diode {
                return false;
            }
        }
        let probe = ExtraEntity::Painting(PaintingState { face, variant: variant as u8, block });
        let pos = vehicles::painting_position(block, face, w, h);
        !self.hanging_overlaps(dim, &probe, pos)
    }

    fn play_sound(&self, dim: Dimension, name: &str, pos: [f64; 3], volume: f32, pitch: f32) {
        sounds::play_at_in(&self.players, dim, name, sounds::SoundCategory::Blocks, pos, volume, pitch, None);
    }

    /// Places entity-creating items (minecarts, item frames, paintings, armor
    /// stands, end crystals) used on a block. The caller consumes the item.
    pub fn place_item_on_block(&self, req: &PlaceRequest) -> PlaceOutcome {
        let item = req.item.item_id;
        let dim = req.dim;
        let [cx, cy, cz] = req.clicked;
        let face = req.face.min(5);
        let step = FACE_STEP[usize::from(face)];
        let target = [cx + step[0], cy + step[1], cz + step[2]];
        let clicked_state = self.block_at(dim, cx, cy, cz);

        if let Some(kind) = CartKind::from_item(item) {
            let Some(info) = rails::info(clicked_state) else { return PlaceOutcome::Rejected };
            let lift = if info.shape.is_ascending() { 0.5 } else { 0.0 };
            let pos = [f64::from(cx) + 0.5, f64::from(cy) + 0.0625 + lift, f64::from(cz) + 0.5];
            self.spawn_minecart(dim, pos, kind);
            return PlaceOutcome::Placed;
        }
        if item == vehicles::ITEM_FRAME_ITEM || item == vehicles::GLOW_ITEM_FRAME_ITEM {
            let probe = ExtraEntity::Frame(FrameState::new(item == vehicles::GLOW_ITEM_FRAME_ITEM, face, target));
            let pos = vehicles::frame_position(target, face);
            let support_ok = blocks::is_solid(clicked_state)
                || blocks::by_state(clicked_state).is_some_and(|d| matches!(d.name, "repeater" | "comparator"));
            if !support_ok
                || self.solid_at(dim, target[0], target[1], target[2])
                || self.hanging_overlaps(dim, &probe, pos)
            {
                return PlaceOutcome::Rejected;
            }
            let (yaw, pitch) = vehicles::hanging_rotation(face);
            self.spawn_extra(dim, probe, pos, yaw, pitch);
            self.play_sound(dim, "minecraft:entity.item_frame.place", pos, 1.0, 1.0);
            return PlaceOutcome::Placed;
        }
        if item == vehicles::PAINTING_ITEM {
            if face < 2 {
                return PlaceOutcome::Rejected;
            }
            let roll = rand::random::<usize>();
            let Some(variant) =
                vehicles::choose_painting(|variant, _, _| self.painting_fits(dim, target, face, variant), roll)
            else {
                return PlaceOutcome::Rejected;
            };
            let (w, h) = (vehicles::PAINTINGS[variant].1, vehicles::PAINTINGS[variant].2);
            let pos = vehicles::painting_position(target, face, w, h);
            let (yaw, pitch) = vehicles::hanging_rotation(face);
            let painting = ExtraEntity::Painting(PaintingState { face, variant: variant as u8, block: target });
            self.spawn_extra(dim, painting, pos, yaw, pitch);
            self.play_sound(dim, "minecraft:entity.painting.place", pos, 1.0, 1.0);
            return PlaceOutcome::Placed;
        }
        if item == vehicles::ARMOR_STAND_ITEM {
            if face == 0 {
                return PlaceOutcome::Rejected;
            }
            let at = if blocks::is_replaceable(clicked_state) { [cx, cy, cz] } else { target };
            let (x, y, z) = (f64::from(at[0]) + 0.5, f64::from(at[1]), f64::from(at[2]) + 0.5);
            if self.solid_at(dim, at[0], at[1], at[2])
                || self.solid_at(dim, at[0], at[1] + 1, at[2])
                || !self.entity_boxes_free(dim, [x - 0.25, y, z - 0.25], [x + 0.25, y + 1.975, z + 0.25], false)
            {
                return PlaceOutcome::Rejected;
            }
            let yaw = ((wrap_degrees(req.yaw - 180.0) + 22.5) / 45.0).floor() * 45.0;
            self.spawn_extra(dim, ExtraEntity::Stand(ArmorStandState::new()), [x, y, z], yaw, 0.0);
            self.play_sound(dim, "minecraft:entity.armor_stand.place", [x, y, z], 0.75, 0.8);
            return PlaceOutcome::Placed;
        }
        if item == vehicles::END_CRYSTAL_ITEM {
            let on_base = blocks::by_state(clicked_state).is_some_and(|d| matches!(d.name, "obsidian" | "bedrock"));
            let above = self.block_at(dim, cx, cy + 1, cz);
            if !on_base || above != blocks::AIR {
                return PlaceOutcome::Rejected;
            }
            let (x, y, z) = (f64::from(cx), f64::from(cy) + 1.0, f64::from(cz));
            if !self.entity_boxes_free(dim, [x, y, z], [x + 1.0, y + 2.0, z + 1.0], false) {
                return PlaceOutcome::Rejected;
            }
            let crystal = EntityKind::End(crate::end_dragon::EndEntity::Crystal(crate::end_dragon::CrystalState {
                pillar: None,
            }));
            self.spawn_in(dim, crystal, [x + 0.5, y, z + 0.5], [0.0; 3]);
            return PlaceOutcome::Placed;
        }
        PlaceOutcome::NotMine
    }

    /// Places a boat / raft where the player looks (within 5 blocks, water included).
    pub fn place_boat(&self, dim: Dimension, eye: [f64; 3], look: [f64; 3], yaw: f32, item: ItemStack) -> PlaceOutcome {
        let Some((wood, chest)) = vehicles::boat_from_item(item.item_id) else { return PlaceOutcome::NotMine };
        let mut hit = None;
        let mut t = 0.0;
        while t <= 5.0 {
            let p = [eye[0] + look[0] * t, eye[1] + look[1] * t, eye[2] + look[2] * t];
            let state = self.block_at(dim, p[0].floor() as i32, p[1].floor() as i32, p[2].floor() as i32);
            if blocks::is_solid(state) || crate::block_ticks::fluid_of(state).is_some() {
                hit = Some(p);
                break;
            }
            t += 0.05;
        }
        let Some(pos) = hit else { return PlaceOutcome::Rejected };
        let hw = vehicles::BOAT_HALF_WIDTH;
        let solid = |x: i32, y: i32, z: i32| self.solid_at(dim, x, y, z);
        if box_collides(pos, hw, vehicles::BOAT_HEIGHT, &solid) {
            return PlaceOutcome::Rejected;
        }
        self.spawn_boat(dim, pos, yaw, wood, chest);
        PlaceOutcome::Placed
    }

    // ----------------------------------------------------------------------
    // Riding
    // ----------------------------------------------------------------------

    fn send_passengers(&self, entity: &Entity, extra_viewer: Option<i32>) {
        let EntityKind::Extra(extra) = &entity.kind else { return };
        let payload = vehicles::encode_set_passengers(entity.id, extra.passengers());
        let mut targets: HashSet<i32> = entity.viewers.clone();
        if let Some(v) = extra_viewer {
            targets.insert(v);
        }
        for viewer in targets {
            self.players
                .send_to_entity(viewer, Packet::new(vehicles::SERVER_SET_PASSENGERS_ID, payload.clone()));
        }
    }

    /// Cheap check used every tick by connections.
    pub fn is_riding(&self, passenger: i32) -> bool {
        riders().lock().unwrap_or_else(|e| e.into_inner()).contains(&passenger)
    }

    /// Entity id of the vehicle `passenger` rides.
    pub fn vehicle_of(&self, passenger: i32) -> Option<i32> {
        self.lock()
            .entities
            .values()
            .find(|e| matches!(&e.kind, EntityKind::Extra(x) if x.passengers().contains(&passenger)))
            .map(|e| e.id)
    }

    /// Position and yaw of the seat of `passenger` (the vehicle position).
    pub fn seat_of(&self, passenger: i32) -> Option<([f64; 3], f32)> {
        self.lock()
            .entities
            .values()
            .find(|e| matches!(&e.kind, EntityKind::Extra(x) if x.passengers().contains(&passenger)))
            .map(|e| (e.pos, e.yaw))
    }

    /// Seats `passenger` in `vehicle` (replacing a previous ride).
    pub fn mount(&self, vehicle: i32, passenger: i32) -> bool {
        let mut inner = self.lock();
        let capacity = match inner.entities.get(&vehicle).map(|e| &e.kind) {
            Some(EntityKind::Extra(ExtraEntity::Boat(b))) => b.seats(),
            Some(EntityKind::Extra(ExtraEntity::Cart(c))) if c.kind.rideable() => 1,
            _ => return false,
        };
        let already = matches!(inner.entities.get(&vehicle).map(|e| &e.kind),
            Some(EntityKind::Extra(x)) if x.passengers().contains(&passenger));
        if already {
            return true;
        }
        let current = inner.entities.get(&vehicle).map_or(0, |e| match &e.kind {
            EntityKind::Extra(x) => x.passengers().len(),
            _ => 0,
        });
        if current >= capacity {
            return false;
        }
        // Leave a previous vehicle first.
        let others: Vec<i32> = inner
            .entities
            .values()
            .filter(|e| matches!(&e.kind, EntityKind::Extra(x) if x.passengers().contains(&passenger)))
            .map(|e| e.id)
            .collect();
        for id in others {
            if let Some(e) = inner.entities.get_mut(&id) {
                if let EntityKind::Extra(x) = &mut e.kind {
                    if let Some(p) = x.passengers_mut() {
                        p.retain(|q| *q != passenger);
                    }
                }
                self.send_passengers(e, Some(passenger));
            }
        }
        let Some(e) = inner.entities.get_mut(&vehicle) else { return false };
        if let EntityKind::Extra(x) = &mut e.kind {
            if let Some(p) = x.passengers_mut() {
                p.push(passenger);
            }
            if let ExtraEntity::Boat(b) = x {
                b.controlled = b.passengers.first() == Some(&passenger);
            }
        }
        self.send_passengers(e, Some(passenger));
        set_riding(passenger, true);
        true
    }

    /// Removes `passenger` from its vehicle without moving the passenger.
    pub fn release_passenger(&self, passenger: i32) -> Option<[f64; 3]> {
        let mut inner = self.lock();
        let id = inner
            .entities
            .values()
            .find(|e| matches!(&e.kind, EntityKind::Extra(x) if x.passengers().contains(&passenger)))
            .map(|e| e.id)?;
        let e = inner.entities.get_mut(&id)?;
        if let EntityKind::Extra(x) = &mut e.kind {
            if let Some(p) = x.passengers_mut() {
                p.retain(|q| *q != passenger);
            }
            if let ExtraEntity::Boat(b) = x {
                b.controlled = !b.passengers.is_empty();
            }
        }
        self.send_passengers(e, Some(passenger));
        set_riding(passenger, false);
        Some(e.pos)
    }

    /// First position around a vehicle where a player can stand.
    fn dismount_position(&self, dim: Dimension, center: [f64; 3], yaw: f32) -> [f64; 3] {
        let rad = f64::from(yaw).to_radians();
        let (fx, fz) = (-rad.sin(), rad.cos());
        let (rx, rz) = (-fz, fx);
        let offsets = [(rx, rz), (-rx, -rz), (fx, fz), (-fx, -fz)];
        for dist in [1.2, 1.7] {
            for (ox, oz) in offsets {
                let (x, z) = (center[0] + ox * dist, center[2] + oz * dist);
                let bx = x.floor() as i32;
                let bz = z.floor() as i32;
                for dy in [0, 1, -1] {
                    let by = center[1].floor() as i32 + dy;
                    let floor = self.block_at(dim, bx, by - 1, bz);
                    if blocks::is_solid(floor)
                        && !self.solid_at(dim, bx, by, bz)
                        && !self.solid_at(dim, bx, by + 1, bz)
                    {
                        return [x, f64::from(by), z];
                    }
                }
            }
        }
        [center[0], center[1] + 1.0, center[2]]
    }

    /// Dismounts a player (Shift) and teleports it next to the vehicle.
    pub fn dismount_player(&self, player: i32) -> bool {
        let Some(snapshot) = self.players.find_by_entity(player) else { return false };
        let Some((pos, yaw)) = self.seat_of(player) else { return false };
        let spot = self.dismount_position(snapshot.dimension, pos, yaw);
        if self.release_passenger(player).is_none() {
            return false;
        }
        self.players.send_command(
            player,
            PlayerCommand::Teleport { x: spot[0], y: spot[1], z: spot[2], yaw: None, pitch: None },
        );
        true
    }

    /// Serverbound Move Vehicle from the controlling passenger of a boat.
    pub fn move_vehicle(&self, player: i32, pos: [f64; 3], yaw: f32, pitch: f32, on_ground: bool) -> VehicleMove {
        let mut inner = self.lock();
        let Some(e) = inner.entities.values_mut().find(|e| {
            matches!(&e.kind, EntityKind::Extra(ExtraEntity::Boat(b)) if b.passengers.first() == Some(&player))
        }) else {
            return VehicleMove::Ignored;
        };
        if !pos.iter().all(|c| c.is_finite()) || !yaw.is_finite() || !pitch.is_finite() {
            return VehicleMove::Ignored;
        }
        let moved2 = (pos[0] - e.pos[0]).powi(2) + (pos[1] - e.pos[1]).powi(2) + (pos[2] - e.pos[2]).powi(2);
        if moved2 > 100.0 || !crate::world::valid_position(pos[0], pos[1], pos[2]) {
            return VehicleMove::Corrected(e.pos, e.yaw, e.pitch);
        }
        e.vel = [pos[0] - e.pos[0], pos[1] - e.pos[1], pos[2] - e.pos[2]];
        e.pos = pos;
        e.yaw = yaw;
        e.pitch = 0.0;
        e.on_ground = on_ground;
        VehicleMove::Accepted
    }

    /// Serverbound Paddle Boat.
    pub fn steer_boat(&self, player: i32, paddles: [bool; 2]) {
        let mut inner = self.lock();
        let Some(e) = inner.entities.values_mut().find(|e| {
            matches!(&e.kind, EntityKind::Extra(ExtraEntity::Boat(b)) if b.passengers.first() == Some(&player))
        }) else {
            return;
        };
        let id = e.id;
        let EntityKind::Extra(ExtraEntity::Boat(boat)) = &mut e.kind else { return };
        if boat.paddle == paddles {
            return;
        }
        boat.paddle = paddles;
        let mut meta = vehicles::Meta::new(id);
        meta.bool(11, paddles[0]);
        meta.bool(12, paddles[1]);
        if let Some(bytes) = meta.finish() {
            self.send_viewers(e, play::SERVER_ENTITY_METADATA_ID, &bytes);
        }
    }

    // ----------------------------------------------------------------------
    // Interaction
    // ----------------------------------------------------------------------

    fn broadcast_meta(&self, entity: &Entity) {
        if let EntityKind::Extra(extra) = &entity.kind {
            if let Some(bytes) = extra.spawn_metadata(entity.id) {
                self.send_viewers(entity, play::SERVER_ENTITY_METADATA_ID, &bytes);
            }
        }
    }

    fn held_slot(ctx: &InteractCtx) -> usize {
        if ctx.hand == 1 { inventory::OFFHAND } else { ctx.inventory.selected_index() }
    }

    /// Right click on a vehicle / hanging entity / armor stand.
    pub fn interact_extra(&self, id: i32, ctx: &mut InteractCtx) -> InteractResult {
        let mut inner = self.lock();
        let Some(entity) = inner.entities.get_mut(&id) else { return InteractResult::default() };
        let slot = Self::held_slot(ctx);
        let held = ctx.inventory.slots[slot];
        let (eid, dim, epos) = (entity.id, entity.dimension, entity.pos);
        let EntityKind::Extra(extra) = &mut entity.kind else { return InteractResult::default() };
        let at = ctx.hit.is_some();
        match extra {
            ExtraEntity::Stand(stand) => {
                let Some(hit) = ctx.hit else { return InteractResult::default() };
                if stand.flags & vehicles::STAND_MARKER != 0 {
                    return InteractResult::default();
                }
                let Some(changed) = stand_interact(stand, ctx.inventory, slot, ctx.creative, hit) else {
                    return InteractResult { handled: true, ..InteractResult::default() };
                };
                let entries: Vec<(i8, ItemStack)> = changed.iter().map(|s| (*s as i8, stand.equipment[*s])).collect();
                let payload = vehicles::encode_equipment(eid, &entries);
                self.send_viewers(entity, vehicles::SERVER_ENTITY_EQUIPMENT_ID, &payload);
                let sound = if held.is_empty() { "minecraft:entity.armor_stand.hit" } else { "minecraft:item.armor.equip_generic" };
                drop(inner);
                self.play_sound(dim, sound, epos, 1.0, 1.0);
                InteractResult { handled: true, changed_slots: vec![slot], open: None }
            }
            _ if at => InteractResult::default(),
            ExtraEntity::Frame(frame) => {
                if frame.item.is_empty() {
                    if held.is_empty() {
                        return InteractResult::done();
                    }
                    frame.item = held.with_count(1);
                    frame.rotation = 0;
                    if !ctx.creative {
                        ctx.inventory.slots[slot].shrink(1);
                    }
                    self.broadcast_meta(entity);
                    drop(inner);
                    self.play_sound(dim, "minecraft:entity.item_frame.add_item", epos, 1.0, 1.0);
                    InteractResult { handled: true, changed_slots: vec![slot], open: None }
                } else {
                    frame.rotation = (frame.rotation + 1) % 8;
                    let mut meta = vehicles::Meta::new(eid);
                    meta.int(9, i32::from(frame.rotation));
                    if let Some(bytes) = meta.finish() {
                        self.send_viewers(entity, play::SERVER_ENTITY_METADATA_ID, &bytes);
                    }
                    drop(inner);
                    self.play_sound(dim, "minecraft:entity.item_frame.rotate_item", epos, 1.0, 1.0);
                    InteractResult::done()
                }
            }
            ExtraEntity::Painting(_) | ExtraEntity::Knot(_) => InteractResult::default(),
            ExtraEntity::Boat(boat) => {
                if boat.chest && ctx.sneaking {
                    let pos = vehicles::virtual_chest_pos(entity.uuid);
                    return InteractResult { handled: true, changed_slots: Vec::new(), open: Some(OpenInventory { hopper: false, pos }) };
                }
                if ctx.sneaking {
                    return InteractResult::default();
                }
                drop(inner);
                if self.mount(id, ctx.player_id) {
                    InteractResult::done()
                } else {
                    InteractResult::default()
                }
            }
            ExtraEntity::Cart(cart) => match cart.kind {
                CartKind::Rideable => {
                    if ctx.sneaking || !cart.passengers.is_empty() {
                        return InteractResult::default();
                    }
                    drop(inner);
                    if self.mount(id, ctx.player_id) {
                        InteractResult::done()
                    } else {
                        InteractResult::default()
                    }
                }
                CartKind::Chest | CartKind::Hopper => {
                    let pos = vehicles::virtual_chest_pos(entity.uuid);
                    InteractResult {
                        handled: true,
                        changed_slots: Vec::new(),
                        open: Some(OpenInventory { hopper: cart.kind == CartKind::Hopper, pos }),
                    }
                }
                CartKind::Furnace => {
                    let mut changed = Vec::new();
                    if matches!(held.item_id, vehicles::COAL_ITEM | vehicles::CHARCOAL_ITEM)
                        && u32::from(cart.fuel) + 3600 <= 32000
                    {
                        cart.fuel += 3600;
                        if !ctx.creative {
                            ctx.inventory.slots[slot].shrink(1);
                        }
                        changed.push(slot);
                    }
                    if cart.fuel > 0 {
                        cart.push = [epos[0] - ctx.player_pos[0], epos[2] - ctx.player_pos[2]];
                        self.broadcast_meta(entity);
                    }
                    InteractResult { handled: true, changed_slots: changed, open: None }
                }
                CartKind::Tnt => {
                    let igniter = held.item_id == crate::portals::ITEM_FLINT_AND_STEEL
                        || held.item_id == crate::portals::ITEM_FIRE_CHARGE;
                    if !igniter {
                        return InteractResult::default();
                    }
                    if cart.fuse < 0 {
                        cart.fuse = 80;
                    }
                    if !ctx.creative {
                        if held.item_id == crate::portals::ITEM_FIRE_CHARGE {
                            ctx.inventory.slots[slot].shrink(1);
                        } else {
                            crate::enchant::damage_item(&mut ctx.inventory.slots[slot], 1, &mut rand::thread_rng());
                        }
                    }
                    drop(inner);
                    self.play_sound(dim, "minecraft:entity.tnt.primed", epos, 1.0, 1.0);
                    InteractResult { handled: true, changed_slots: vec![slot], open: None }
                }
            },
        }
    }

    // ----------------------------------------------------------------------
    // Attacks and destruction
    // ----------------------------------------------------------------------

    /// Items an extra entity gives back when destroyed (contents included).
    fn collect_drops(&self, entity: &Entity, with_item: bool) -> Vec<ItemStack> {
        let EntityKind::Extra(extra) = &entity.kind else { return Vec::new() };
        let mut drops = Vec::new();
        let dim_root = self.world.dim_root(entity.dimension);
        match extra {
            ExtraEntity::Frame(f) => {
                if !f.item.is_empty() {
                    drops.push(f.item);
                }
            }
            ExtraEntity::Stand(s) => drops.extend(s.equipment.iter().filter(|st| !st.is_empty()).copied()),
            ExtraEntity::Boat(b) if b.chest => {
                let store = crate::container::ChestStore::shared(&dim_root);
                let pos = vehicles::virtual_chest_pos(entity.uuid);
                drops.extend(store.get(pos).iter().filter(|st| !st.is_empty()).copied());
                store.set(pos, [ItemStack::EMPTY; crate::container::CHEST_SIZE]);
            }
            ExtraEntity::Cart(c) => match c.kind {
                CartKind::Chest => {
                    let store = crate::container::ChestStore::shared(&dim_root);
                    let pos = vehicles::virtual_chest_pos(entity.uuid);
                    drops.extend(store.get(pos).iter().filter(|st| !st.is_empty()).copied());
                    store.set(pos, [ItemStack::EMPTY; crate::container::CHEST_SIZE]);
                }
                CartKind::Hopper => {
                    drops.extend(SlotStore::shared(&dim_root, BoxKind::Hopper).remove(vehicles::virtual_chest_pos(entity.uuid)));
                }
                _ => {}
            },
            _ => {}
        }
        if with_item {
            let item = extra.drop_item();
            if !item.is_empty() {
                drops.push(item);
            }
        }
        drops
    }

    /// Removes an extra entity, releasing passengers; returns what it drops.
    fn destroy_locked(&self, inner: &mut Inner, id: i32, drop_item: bool) -> Vec<(Dimension, [f64; 3], ItemStack)> {
        let Some(entity) = inner.entities.get(&id) else { return Vec::new() };
        let drops: Vec<ItemStack> = self.collect_drops(entity, drop_item);
        let (dim, pos) = (entity.dimension, entity.pos);
        let riders: Vec<i32> = match &entity.kind {
            EntityKind::Extra(x) => x.passengers().to_vec(),
            _ => Vec::new(),
        };
        for rider in &riders {
            set_riding(*rider, false);
        }
        if !riders.is_empty() {
            let payload = vehicles::encode_set_passengers(id, &[]);
            for viewer in entity.viewers.iter().chain(riders.iter()) {
                self.players
                    .send_to_entity(*viewer, Packet::new(vehicles::SERVER_SET_PASSENGERS_ID, payload.clone()));
            }
        }
        self.remove_locked(inner, id);
        drops.into_iter().map(|stack| (dim, pos, stack)).collect()
    }

    fn spawn_drops(&self, drops: Vec<(Dimension, [f64; 3], ItemStack)>) {
        for (dim, pos, stack) in drops {
            self.spawn_item_in(dim, stack, [pos[0], pos[1] + 0.2, pos[2]], [0.0, 0.1, 0.0], DROP_PICKUP_DELAY);
        }
    }

    /// Removes an extra entity and drops its items (commands, tests).
    pub fn break_extra(&self, id: i32, drop_item: bool) -> bool {
        let drops = {
            let mut inner = self.lock();
            if !matches!(inner.entities.get(&id).map(|e| &e.kind), Some(EntityKind::Extra(_))) {
                return false;
            }
            self.destroy_locked(&mut inner, id, drop_item)
        };
        self.spawn_drops(drops);
        true
    }

    /// A player hit an extra entity. `None` when `id` is not one.
    pub fn attack_extra(
        &self,
        id: i32,
        dim: Dimension,
        eye: [f64; 3],
        creative: bool,
        amount: f32,
        attacker: i32,
        now: u64,
    ) -> Option<bool> {
        let _ = attacker;
        let mut sounds_out: Option<(&'static str, [f64; 3])> = None;
        let mut drops = Vec::new();
        {
            let mut inner = self.lock();
            let entity = inner.entities.get_mut(&id)?;
            if !matches!(entity.kind, EntityKind::Extra(_)) {
                return None;
            }
            if entity.dimension != dim {
                return Some(false);
            }
            let (feet, hw, h) = match &entity.kind {
                EntityKind::Extra(x) => reach_box(x, entity.pos),
                _ => return None,
            };
            if !crate::combat::within_reach_box(eye, feet, hw, h, creative) {
                return Some(false);
            }
            let eid = entity.id;
            let epos = entity.pos;
            let mut destroy: Option<bool> = None; // Some(drop_item)
            let mut mark_hurt = false;
            match &mut entity.kind {
                EntityKind::Extra(ExtraEntity::Frame(frame)) => {
                    if !frame.item.is_empty() && !creative {
                        drops.push(frame.item);
                        frame.item = ItemStack::EMPTY;
                        frame.rotation = 0;
                        let mut meta = vehicles::Meta::new(eid);
                        meta.item(8, ItemStack::EMPTY);
                        meta.int(9, 0);
                        if let Some(bytes) = meta.finish() {
                            self.send_viewers(entity, play::SERVER_ENTITY_METADATA_ID, &bytes);
                        }
                        sounds_out = Some(("minecraft:entity.item_frame.remove_item", epos));
                    } else {
                        destroy = Some(!creative);
                        sounds_out = Some(("minecraft:entity.item_frame.break", epos));
                    }
                }
                EntityKind::Extra(ExtraEntity::Painting(_)) => {
                    destroy = Some(!creative);
                    sounds_out = Some(("minecraft:entity.painting.break", epos));
                }
                EntityKind::Extra(ExtraEntity::Knot(_)) => return Some(true),
                EntityKind::Extra(ExtraEntity::Stand(stand)) => {
                    if creative {
                        destroy = Some(false);
                        sounds_out = Some(("minecraft:entity.armor_stand.break", epos));
                    } else if now.saturating_sub(stand.last_hit_tick) > 5 {
                        stand.last_hit_tick = now;
                        let status = play::encode_entity_status(eid, 32);
                        self.send_viewers(entity, play::SERVER_ENTITY_STATUS_ID, &status);
                        sounds_out = Some(("minecraft:entity.armor_stand.hit", epos));
                    } else {
                        destroy = Some(true);
                        sounds_out = Some(("minecraft:entity.armor_stand.break", epos));
                    }
                }
                EntityKind::Extra(ExtraEntity::Boat(boat)) => {
                    boat.damage += amount.max(1.0) * 10.0;
                    boat.hurt_ticks = 10;
                    mark_hurt = true;
                    if creative || boat.damage > BREAK_DAMAGE {
                        destroy = Some(!creative);
                    }
                }
                EntityKind::Extra(ExtraEntity::Cart(cart)) => {
                    cart.damage += amount.max(1.0) * 10.0;
                    cart.hurt_ticks = 10;
                    mark_hurt = true;
                    if creative || cart.damage > BREAK_DAMAGE {
                        let fast = entity.vel[0] * entity.vel[0] + entity.vel[2] * entity.vel[2] >= 0.01;
                        if cart.kind == CartKind::Tnt && fast && !creative {
                            if cart.fuse < 0 {
                                cart.fuse = rand::random::<i32>().rem_euclid(20) + rand::random::<i32>().rem_euclid(20);
                            }
                        } else {
                            destroy = Some(!creative);
                        }
                    }
                }
                _ => return None,
            }
            if mark_hurt {
                if let EntityKind::Extra(extra) = &entity.kind {
                    if let Some(bytes) = extra.hurt_metadata(eid, 1) {
                        self.send_viewers(entity, play::SERVER_ENTITY_METADATA_ID, &bytes);
                    }
                }
            }
            if let Some(drop_item) = destroy {
                drops.extend(self.destroy_locked(&mut inner, id, drop_item).into_iter().map(|(_, _, s)| s));
            }
            let drop_at = epos;
            drop(inner);
            if let Some((name, at)) = sounds_out {
                self.play_sound(dim, name, at, 1.0, 1.0);
            }
            for stack in drops {
                self.spawn_item_in(dim, stack, [drop_at[0], drop_at[1] + 0.2, drop_at[2]], [0.0, 0.1, 0.0], DROP_PICKUP_DELAY);
            }
        }
        Some(true)
    }

    // ----------------------------------------------------------------------
    // Ticking
    // ----------------------------------------------------------------------

    /// Per-tick simulation of boats, minecarts, hanging entities and armor stands.
    pub(super) fn tick_vehicles(&self) {
        let ids: Vec<i32> = {
            let inner = self.lock();
            inner
                .entities
                .values()
                .filter(|e| matches!(e.kind, EntityKind::Extra(_)))
                .map(|e| e.id)
                .collect()
        };
        if ids.is_empty() {
            return;
        }
        let players = self.players.list();
        let mut deferred = Deferred::default();
        let hopper_work: Vec<(i32, Dimension, [f64; 3], uuid::Uuid)>;
        {
            let mut inner = self.lock();
            let now = inner.tick + 1;
            let mut hoppers = Vec::new();
            for id in &ids {
                let Some(entity) = inner.entities.get_mut(id) else { continue };
                let dim = entity.dimension;
                let EntityKind::Extra(extra) = &mut entity.kind else { continue };
                match extra {
                    ExtraEntity::Boat(boat) => {
                        if boat.hurt_ticks > 0 {
                            boat.hurt_ticks -= 1;
                        }
                        if boat.damage > 0.0 {
                            boat.damage = (boat.damage - 1.0).max(0.0);
                        }
                        if !boat.controlled || boat.passengers.is_empty() {
                            boat.controlled = false;
                            self.float_boat(dim, &mut entity.pos, &mut entity.vel, &mut entity.on_ground);
                        }
                    }
                    ExtraEntity::Cart(_) => {
                        self.tick_cart_entity(entity, now, &mut deferred, &mut hoppers);
                    }
                    ExtraEntity::Frame(_) | ExtraEntity::Painting(_) | ExtraEntity::Knot(_) => {
                        if (now + entity.id as u64) % HANGING_CHECK_INTERVAL == 0 && !self.hanging_survives(entity) {
                            deferred.removals.push((entity.id, true));
                        }
                    }
                    ExtraEntity::Stand(stand) => {
                        if stand.flags & vehicles::STAND_MARKER == 0 {
                            self.drop_stand(dim, &mut entity.pos, &mut entity.vel, &mut entity.on_ground);
                        }
                    }
                }
            }
            // Cart pushes: players and other carts.
            self.push_carts(&mut inner, &players);
            hopper_work = hoppers;
            for (id, with_item) in std::mem::take(&mut deferred.removals) {
                let sound = inner.entities.get(&id).map(|e| (e.dimension, e.pos, e.kind.clone()));
                let drops = self.destroy_locked(&mut inner, id, with_item);
                if let Some((dim, pos, EntityKind::Extra(x))) = sound {
                    let name = match x {
                        ExtraEntity::Frame(_) => Some("minecraft:entity.item_frame.break"),
                        ExtraEntity::Painting(_) => Some("minecraft:entity.painting.break"),
                        _ => None,
                    };
                    if let Some(name) = name {
                        deferred.sounds.push((dim, name, pos, 1.0, 1.0));
                    }
                }
                deferred.drops.extend(drops);
            }
            // Hopper minecarts: collect item entities inside their box.
            for (id, dim, pos, uuid) in &hopper_work {
                let lo = [pos[0] - 0.74, pos[1] - 0.0, pos[2] - 0.74];
                let hi = [pos[0] + 0.74, pos[1] + 0.7, pos[2] + 0.74];
                let items: Vec<(i32, ItemStack)> = inner
                    .entities
                    .values()
                    .filter(|e| e.dimension == *dim && e.dying_ticks.is_none())
                    .filter_map(|e| match &e.kind {
                        EntityKind::Item { stack, pickup_delay, .. }
                            if *pickup_delay == 0
                                && boxes_overlap((lo, hi), ([e.pos[0] - 0.125, e.pos[1], e.pos[2] - 0.125], [e.pos[0] + 0.125, e.pos[1] + 0.25, e.pos[2] + 0.125])) =>
                        {
                            Some((e.id, *stack))
                        }
                        _ => None,
                    })
                    .collect();
                let store = SlotStore::shared(&self.world.dim_root(*dim), BoxKind::Hopper);
                let vpos = vehicles::virtual_chest_pos(*uuid);
                for (item_id, stack) in items {
                    let rest = store.edit(vpos, |slots| insert_into(slots, stack));
                    if rest.count == stack.count {
                        continue;
                    }
                    if rest.is_empty() {
                        self.remove_locked(&mut inner, item_id);
                    } else if let Some(e) = inner.entities.get_mut(&item_id) {
                        if let EntityKind::Item { stack, .. } = &mut e.kind {
                            *stack = rest;
                        }
                    }
                }
                let _ = id;
            }
        }
        let (mob_griefing_rule, difficulty) = {
            let level = self.game.snapshot();
            (level.rules.mob_griefing(), level.difficulty)
        };
        let _ = mob_griefing_rule;
        for (dim, name, pos, volume, pitch) in deferred.sounds {
            self.play_sound(dim, name, pos, volume, pitch);
        }
        for (dim, pos, radius) in deferred.explosions {
            mobs::explode_in_dimension(
                dim,
                pos,
                radius,
                &self.world,
                &self.players,
                difficulty,
                true,
                DamageSource::Explosion,
                None,
            );
        }
        self.spawn_drops(deferred.drops);
    }

    fn hanging_survives(&self, entity: &Entity) -> bool {
        let dim = entity.dimension;
        let EntityKind::Extra(extra) = &entity.kind else { return true };
        match extra {
            ExtraEntity::Frame(f) => {
                let behind = FACE_STEP[usize::from(vehicles::face_opposite(f.face))];
                let b = [f.block[0] + behind[0], f.block[1] + behind[1], f.block[2] + behind[2]];
                let state = self.block_at(dim, b[0], b[1], b[2]);
                blocks::is_solid(state) || blocks::by_state(state).is_some_and(|d| matches!(d.name, "repeater" | "comparator"))
            }
            ExtraEntity::Painting(p) => {
                let (w, h) = p.size();
                let behind = FACE_STEP[usize::from(vehicles::face_opposite(p.face))];
                vehicles::painting_cells(p.block, p.face, w, h).into_iter().all(|c| {
                    let state = self.block_at(dim, c[0] + behind[0], c[1] + behind[1], c[2] + behind[2]);
                    blocks::is_solid(state)
                        || blocks::by_state(state).is_some_and(|d| matches!(d.name, "repeater" | "comparator"))
                })
            }
            ExtraEntity::Knot(b) => {
                blocks::by_state(self.block_at(dim, b[0], b[1], b[2]))
                    .is_some_and(|d| d.name.ends_with("_fence") || d.name.ends_with("_wall"))
            }
            _ => true,
        }
    }

    fn drop_stand(&self, dim: Dimension, pos: &mut [f64; 3], vel: &mut [f64; 3], on_ground: &mut bool) {
        let below = self.solid_at(dim, pos[0].floor() as i32, (pos[1] - 0.001).floor() as i32, pos[2].floor() as i32);
        if below && vel[1] == 0.0 {
            *on_ground = true;
            return;
        }
        let solid = |x: i32, y: i32, z: i32| self.solid_at(dim, x, y, z);
        vel[1] = (vel[1] - GRAVITY) * 0.98;
        if move_axis_box(pos, 1, vel[1], 0.25, 1.975, &solid) {
            vel[1] = 0.0;
            *on_ground = true;
        } else {
            *on_ground = false;
        }
    }

    /// Unridden boat: float on water, fall otherwise.
    fn float_boat(&self, dim: Dimension, pos: &mut [f64; 3], vel: &mut [f64; 3], on_ground: &mut bool) {
        let (bx, bz) = (pos[0].floor() as i32, pos[2].floor() as i32);
        let water = |y: i32| blocks::is_water_state(self.block_at(dim, bx, y, bz));
        let probe = (pos[1] + 0.3).floor() as i32;
        let in_water = water(probe) || water(probe - 1) && pos[1] - f64::from(probe) < 0.7;
        if in_water {
            let mut top = if water(probe) { probe } else { probe - 1 };
            while water(top + 1) {
                top += 1;
            }
            let target = f64::from(top) + 0.9 - 0.4;
            let accel = ((target - pos[1]) * 0.15).clamp(-0.1, 0.1);
            vel[1] = vel[1] * 0.6 + accel;
            *on_ground = false;
        } else {
            let solid = |x: i32, y: i32, z: i32| self.solid_at(dim, x, y, z);
            vel[1] = (vel[1] - GRAVITY) * 0.98;
            if move_axis_box(pos, 1, vel[1], vehicles::BOAT_HALF_WIDTH, vehicles::BOAT_HEIGHT, &solid) {
                vel[1] = 0.0;
                *on_ground = true;
            }
            vel[0] *= 0.5;
            vel[2] *= 0.5;
            return;
        }
        pos[1] += vel[1];
        vel[0] *= 0.9;
        vel[2] *= 0.9;
        if vel[0].abs() > 1e-4 || vel[2].abs() > 1e-4 {
            let solid = |x: i32, y: i32, z: i32| self.solid_at(dim, x, y, z);
            move_axis_box(pos, 0, vel[0], vehicles::BOAT_HALF_WIDTH, vehicles::BOAT_HEIGHT, &solid);
            move_axis_box(pos, 2, vel[2], vehicles::BOAT_HALF_WIDTH, vehicles::BOAT_HEIGHT, &solid);
        } else {
            vel[0] = 0.0;
            vel[2] = 0.0;
        }
    }

    fn tick_cart_entity(
        &self,
        entity: &mut Entity,
        now: u64,
        deferred: &mut Deferred,
        hoppers: &mut Vec<(i32, Dimension, [f64; 3], uuid::Uuid)>,
    ) {
        let dim = entity.dimension;
        let EntityKind::Extra(ExtraEntity::Cart(cart)) = &mut entity.kind else { return };
        if cart.hurt_ticks > 0 {
            cart.hurt_ticks -= 1;
        }
        if cart.damage > 0.0 {
            cart.damage = (cart.damage - 1.0).max(0.0);
        }
        let furnace = cart.kind == CartKind::Furnace;
        if furnace {
            if cart.fuel > 0 {
                cart.fuel -= 1;
                if cart.fuel == 0 {
                    cart.push = [0.0; 2];
                    let mut meta = vehicles::Meta::new(entity.id);
                    meta.bool(14, false);
                    if let Some(bytes) = meta.finish() {
                        for viewer in &entity.viewers {
                            self.players.send_to_entity(*viewer, Packet::new(play::SERVER_ENTITY_METADATA_ID, bytes.clone()));
                        }
                    }
                }
            } else {
                cart.push = [0.0; 2];
            }
        }
        let block = |x: i32, y: i32, z: i32| self.block_at(dim, x, y, z);
        let solid = |x: i32, y: i32, z: i32| blocks::is_solid(self.block_at(dim, x, y, z));
        let conductor = |x: i32, y: i32, z: i32| crate::redstone::is_conductor(self.block_at(dim, x, y, z));
        let in_water = blocks::is_water_state(self.block_at(
            dim,
            entity.pos[0].floor() as i32,
            entity.pos[1].floor() as i32,
            entity.pos[2].floor() as i32,
        ));
        let env = rails::CartEnv {
            block: &block,
            solid: &solid,
            conductor: &conductor,
            in_water,
            occupied: !cart.passengers.is_empty(),
        };
        let mut body = rails::CartBody::new(entity.pos);
        body.vel = entity.vel;
        body.yaw = entity.yaw;
        body.flipped = cart.flipped;
        body.on_ground = entity.on_ground;
        body.push = cart.push;
        body.furnace = furnace && cart.fuel > 0;
        let tick = rails::tick_cart(&mut body, &env);
        entity.pos = body.pos;
        entity.vel = body.vel;
        entity.yaw = body.yaw;
        entity.pitch = 0.0;
        entity.on_ground = body.on_ground;
        cart.flipped = body.flipped;
        cart.push = body.push;
        cart.on_rail = tick.on_rail.is_some();
        cart.last_rail = tick.on_rail.map(|p| [p.0, p.1, p.2]);
        if let Some((_, powered)) = tick.activator {
            match cart.kind {
                CartKind::Rideable => {
                    if powered {
                        if !cart.passengers.is_empty() {
                            let payload = vehicles::encode_set_passengers(entity.id, &[]);
                            for viewer in entity.viewers.iter().chain(cart.passengers.iter()) {
                                self.players
                                    .send_to_entity(*viewer, Packet::new(vehicles::SERVER_SET_PASSENGERS_ID, payload.clone()));
                            }
                            for rider in cart.passengers.drain(..) {
                                set_riding(rider, false);
                            }
                        }
                        if cart.hurt_ticks == 0 {
                            cart.hurt_ticks = 10;
                            cart.damage = 50.0;
                            let extra = ExtraEntity::Cart(cart.clone());
                            if let Some(bytes) = extra.hurt_metadata(entity.id, 1) {
                                for viewer in &entity.viewers {
                                    self.players
                                        .send_to_entity(*viewer, Packet::new(play::SERVER_ENTITY_METADATA_ID, bytes.clone()));
                                }
                            }
                        }
                    }
                }
                CartKind::Tnt => {
                    if powered && cart.fuse < 0 {
                        cart.fuse = 80;
                        deferred.sounds.push((dim, "minecraft:entity.tnt.primed", entity.pos, 1.0, 1.0));
                    }
                }
                CartKind::Hopper => cart.disabled = powered,
                _ => {}
            }
        }
        if cart.kind == CartKind::Tnt {
            let speed2 = entity.vel[0] * entity.vel[0] + entity.vel[2] * entity.vel[2];
            let mut explode = false;
            if cart.fuse > 0 {
                cart.fuse -= 1;
            } else if cart.fuse == 0 {
                explode = true;
            }
            if body.hit_wall && speed2 >= 0.01 {
                explode = true;
            }
            if explode {
                let strength = 4.0 + rand::random::<f64>() * 1.5 * speed2.sqrt().min(5.0);
                deferred.explosions.push((dim, entity.pos, strength as f32));
                deferred.removals.push((entity.id, false));
                return;
            }
        }
        if cart.kind == CartKind::Hopper && !cart.disabled && (now + entity.id as u64) % 4 == 0 {
            hoppers.push((entity.id, dim, entity.pos, entity.uuid));
        }
    }

    /// Players and carts pushing carts.
    fn push_carts(&self, inner: &mut Inner, players: &[crate::players::PlayerSnapshot]) {
        let carts: Vec<(i32, Dimension, [f64; 3], f32, bool, Vec<i32>)> = inner
            .entities
            .values()
            .filter_map(|e| match &e.kind {
                EntityKind::Extra(ExtraEntity::Cart(c)) => {
                    Some((e.id, e.dimension, e.pos, e.yaw, c.kind == CartKind::Furnace, c.passengers.clone()))
                }
                _ => None,
            })
            .collect();
        if carts.is_empty() {
            return;
        }
        let mut dv: HashMap<i32, [f64; 2]> = HashMap::new();
        let mut scale: HashMap<i32, f64> = HashMap::new();
        for &(id, dim, pos, _, _, ref riders) in &carts {
            for p in players {
                if p.dimension != dim || p.game_mode == 3 || riders.contains(&p.entity_id) {
                    continue;
                }
                let overlap_xz = (p.x - pos[0]).abs() < 0.49 + 0.3 + 0.2 && (p.z - pos[2]).abs() < 0.49 + 0.3 + 0.2;
                let overlap_y = p.y < pos[1] + 0.7 && p.y + 1.8 > pos[1];
                if !(overlap_xz && overlap_y) {
                    continue;
                }
                let (mut dx, mut dz) = (p.x - pos[0], p.z - pos[2]);
                let mut d = dx.abs().max(dz.abs());
                if d < 0.01 {
                    continue;
                }
                d = d.sqrt();
                dx /= d;
                dz /= d;
                let e = (1.0 / d).min(1.0);
                let (dx, dz) = (dx * e * 0.05, dz * e * 0.05);
                let v = dv.entry(id).or_default();
                v[0] -= dx;
                v[1] -= dz;
            }
        }
        for i in 0..carts.len() {
            for j in (i + 1)..carts.len() {
                let (a, b) = (&carts[i], &carts[j]);
                if a.1 != b.1 || dist2_xz(a.2, b.2) > 1.0 || (a.2[1] - b.2[1]).abs() > 0.7 {
                    continue;
                }
                let Some([px, pz]) = rails::cart_push(a.2, b.2) else { continue };
                let (ox, oz) = (b.2[0] - a.2[0], b.2[2] - a.2[2]);
                let len = (ox * ox + oz * oz).sqrt();
                let rad = f64::from(a.3).to_radians();
                let facing = (rad.cos(), rad.sin());
                let dot = ((ox / len) * facing.0 + (oz / len) * facing.1).abs();
                if dot < 0.8 {
                    continue;
                }
                let (va, vb) = (inner.entities[&a.0].vel, inner.entities[&b.0].vel);
                let mx = (va[0] + vb[0]) / 2.0;
                let mz = (va[2] + vb[2]) / 2.0;
                let (fa, fb) = (a.4, b.4);
                let sa = dv.entry(a.0).or_default();
                if fb && !fa {
                    sa[0] += vb[0] - px;
                    sa[1] += vb[2] - pz;
                    scale.insert(a.0, 0.2);
                    scale.insert(b.0, 0.95);
                } else if fa && !fb {
                    let sb = dv.entry(b.0).or_default();
                    sb[0] += va[0] + px;
                    sb[1] += va[2] + pz;
                    scale.insert(b.0, 0.2);
                    scale.insert(a.0, 0.95);
                } else {
                    sa[0] += mx - px;
                    sa[1] += mz - pz;
                    let sb = dv.entry(b.0).or_default();
                    sb[0] += mx + px;
                    sb[1] += mz + pz;
                    scale.insert(a.0, 0.2);
                    scale.insert(b.0, 0.2);
                }
            }
        }
        for (id, factor) in scale {
            if let Some(e) = inner.entities.get_mut(&id) {
                e.vel[0] *= factor;
                e.vel[2] *= factor;
            }
        }
        for (id, v) in dv {
            if let Some(e) = inner.entities.get_mut(&id) {
                e.vel[0] += v[0];
                e.vel[2] += v[1];
            }
        }
    }

    /// Minecarts overlapping a rail block (detector rails read this).
    pub fn cart_overlaps(&self, dim: Dimension, lo: [f64; 3], hi: [f64; 3]) -> bool {
        self.lock().entities.values().any(|e| {
            e.dimension == dim
                && matches!(e.kind, EntityKind::Extra(ExtraEntity::Cart(_)))
                && boxes_overlap(
                    (lo, hi),
                    ([e.pos[0] - 0.49, e.pos[1], e.pos[2] - 0.49], [e.pos[0] + 0.49, e.pos[1] + 0.7, e.pos[2] + 0.49]),
                )
        })
    }
}

/// Armor stand right click (`ArmorStand.interactAt`). Returns the changed
/// equipment slots, or `None` when nothing happened.
fn stand_interact(
    stand: &mut ArmorStandState,
    inv: &mut Inventory,
    slot_index: usize,
    creative: bool,
    hit: [f32; 3],
) -> Option<Vec<usize>> {
    let held = inv.slots[slot_index];
    if held.is_empty() {
        let clicked = clicked_slot(stand, hit);
        if stand.equipment[clicked].is_empty() {
            return None;
        }
        return swap_item(stand, inv, slot_index, clicked, creative).then(|| vec![clicked]);
    }
    let target = match inventory::armor_slot(held.item_id) {
        Some(a) => vehicles::equipment_slot_for_armor(a) as usize,
        None => 0,
    };
    if target <= 1 && stand.flags & vehicles::STAND_ARMS == 0 {
        return None;
    }
    swap_item(stand, inv, slot_index, target, creative).then(|| vec![target])
}

/// `ArmorStand.getClickedSlot` (wire slot ids: 0 main, 1 off, 2 feet, 3 legs, 4 chest, 5 head).
fn clicked_slot(stand: &ArmorStandState, hit: [f32; 3]) -> usize {
    let small = stand.small();
    let y = f64::from(hit[1]) * if small { 2.0 } else { 1.0 };
    let has = |s: usize| !stand.equipment[s].is_empty();
    let (feet_len, chest_lo, chest_len, legs_len) = if small { (0.8, 1.2, 1.0, 1.0) } else { (0.45, 0.9, 0.7, 0.8) };
    if (0.1..0.1 + feet_len).contains(&y) && has(2) {
        2
    } else if (chest_lo..chest_lo + chest_len).contains(&y) && has(4) {
        4
    } else if (0.4..0.4 + legs_len).contains(&y) && has(3) {
        3
    } else if y >= 1.6 && has(5) {
        5
    } else if !has(0) && has(1) {
        1
    } else {
        0
    }
}

/// `ArmorStand.swapItem`.
fn swap_item(stand: &mut ArmorStandState, inv: &mut Inventory, slot_index: usize, slot: usize, creative: bool) -> bool {
    let held = inv.slots[slot_index];
    let current = stand.equipment[slot];
    if creative && current.is_empty() && !held.is_empty() {
        stand.equipment[slot] = held.with_count(1);
        return true;
    }
    if !held.is_empty() && held.count > 1 {
        if !current.is_empty() {
            return false;
        }
        stand.equipment[slot] = held.with_count(1);
        inv.slots[slot_index].shrink(1);
        return true;
    }
    stand.equipment[slot] = held;
    inv.slots[slot_index] = current;
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{config::WorldConfig, players::PlayerRegistry};

    pub(super) struct H {
        pub world: Arc<World>,
        pub players: Arc<PlayerRegistry>,
        pub entities: Arc<EntityManager>,
    }

    impl H {
        pub fn new() -> Self {
            let world = Arc::new(
                World::open(WorldConfig {
                    path: std::env::temp_dir().join(format!("rustmc-vehicles-{}", rand::random::<u64>())),
                    ..WorldConfig::default()
                })
                .unwrap(),
            );
            let players = Arc::new(PlayerRegistry::new());
            let entities = EntityManager::new(players.clone(), world.clone());
            for x in -8..=24 {
                for z in -8..=8 {
                    world.set_block_sync(x, 100, z, blocks::STONE).unwrap();
                    for y in 101..=106 {
                        world.set_block_sync(x, y, z, blocks::AIR).unwrap();
                    }
                }
            }
            Self { world, players, entities }
        }

        pub fn put(&self, x: i32, y: i32, z: i32, state: u32) {
            self.world.set_block_sync(x, y, z, state).unwrap();
        }

        pub fn extras(&self) -> Vec<EntitySnapshot> {
            self.entities.list().into_iter().filter(|e| matches!(e.kind, EntityKind::Extra(_))).collect()
        }
    }

    impl Drop for H {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(self.world.root());
        }
    }

    const IRON_BOOTS: u32 = 969;

    fn req(item: u32, clicked: [i32; 3], face: u8) -> PlaceRequest {
        PlaceRequest {
            dim: Dimension::Overworld,
            item: ItemStack::new(item, 1),
            clicked,
            face,
            player_pos: [0.5, 101.0, 4.5],
            yaw: 0.0,
            creative: false,
        }
    }

    #[test]
    fn item_frame_placement_metadata_and_interaction() {
        let h = H::new();
        h.put(2, 101, 0, blocks::STONE);
        // Frame on the north face of the stone block (clicked block (2,101,0), face north -> frame at z=-1).
        let out = h.entities.place_item_on_block(&req(vehicles::ITEM_FRAME_ITEM, [2, 101, 0], 2));
        assert_eq!(out, PlaceOutcome::Placed);
        let frames = h.extras();
        assert_eq!(frames.len(), 1);
        let EntityKind::Extra(ExtraEntity::Frame(f)) = &frames[0].kind else { panic!() };
        assert_eq!((f.face, f.block), (2, [2, 101, -1]));
        assert!((frames[0].pos[2] - (-1.0 + 0.5 + 0.46875)).abs() < 1e-9);
        // A second frame in the same spot is refused (overlap).
        assert_eq!(h.entities.place_item_on_block(&req(vehicles::ITEM_FRAME_ITEM, [2, 101, 0], 2)), PlaceOutcome::Rejected);
        // Insert an item, then rotate.
        let mut inv = Inventory::default();
        inv.slots[inventory::HOTBAR.start] = ItemStack::new(inventory::items::OAK_PLANKS, 5);
        let mut ctx = InteractCtx {
            player_id: 1,
            inventory: &mut inv,
            hand: 0,
            creative: false,
            sneaking: false,
            player_pos: [0.0; 3],
            hit: None,
        };
        let r = h.entities.interact_extra(frames[0].id, &mut ctx);
        assert!(r.handled);
        assert_eq!(ctx.inventory.slots[inventory::HOTBAR.start].count, 4);
        let EntityKind::Extra(ExtraEntity::Frame(f)) = h.entities.get(frames[0].id).unwrap().kind else { panic!() };
        assert_eq!(f.item.item_id, inventory::items::OAK_PLANKS);
        let mut ctx = InteractCtx {
            player_id: 1,
            inventory: &mut inv,
            hand: 0,
            creative: false,
            sneaking: false,
            player_pos: [0.0; 3],
            hit: None,
        };
        h.entities.interact_extra(frames[0].id, &mut ctx);
        let EntityKind::Extra(ExtraEntity::Frame(f)) = h.entities.get(frames[0].id).unwrap().kind else { panic!() };
        assert_eq!(f.rotation, 1);
        // Punch: the first hit drops the item, the second breaks the frame.
        let eye = [2.5, 102.0, 2.0];
        assert_eq!(h.entities.attack_extra(frames[0].id, Dimension::Overworld, eye, false, 1.0, 1, 100), Some(true));
        let EntityKind::Extra(ExtraEntity::Frame(f)) = h.entities.get(frames[0].id).unwrap().kind else { panic!() };
        assert!(f.item.is_empty());
        assert_eq!(h.entities.attack_extra(frames[0].id, Dimension::Overworld, eye, false, 1.0, 1, 101), Some(true));
        assert!(h.entities.get(frames[0].id).is_none());
        let dropped: Vec<u32> = h
            .entities
            .list()
            .iter()
            .filter_map(|e| match &e.kind {
                EntityKind::Item { stack, .. } => Some(stack.item_id),
                _ => None,
            })
            .collect();
        assert!(dropped.contains(&inventory::items::OAK_PLANKS));
        assert!(dropped.contains(&vehicles::ITEM_FRAME_ITEM));
    }

    #[test]
    fn painting_picks_the_largest_fitting_variant_and_needs_a_wall() {
        let h = H::new();
        // A 1-block-high wall: only 1x1 paintings fit.
        h.put(5, 101, 0, blocks::STONE);
        let out = h.entities.place_item_on_block(&req(vehicles::PAINTING_ITEM, [5, 101, 0], 2));
        assert_eq!(out, PlaceOutcome::Placed);
        let p = &h.extras()[0];
        let EntityKind::Extra(ExtraEntity::Painting(painting)) = &p.kind else { panic!() };
        assert_eq!(painting.size(), (1, 1));
        // A 4x4 wall allows 4x4 paintings (burning_skull, orb, pigscene, pointer, unpacked).
        for x in 8..=11 {
            for y in 101..=104 {
                h.put(x, y, 2, blocks::STONE);
            }
        }
        let out = h.entities.place_item_on_block(&req(vehicles::PAINTING_ITEM, [10, 102, 2], 2));
        assert_eq!(out, PlaceOutcome::Placed);
        let big = h
            .extras()
            .into_iter()
            .filter_map(|e| match e.kind {
                EntityKind::Extra(ExtraEntity::Painting(p)) => Some(p),
                _ => None,
            })
            .max_by_key(|p| u32::from(p.size().0) * u32::from(p.size().1))
            .unwrap();
        assert_eq!(big.size(), (4, 4));
        // Floors and ceilings are refused.
        assert_eq!(h.entities.place_item_on_block(&req(vehicles::PAINTING_ITEM, [12, 100, 0], 1)), PlaceOutcome::Rejected);
    }

    #[test]
    fn armor_stand_placement_equip_swap_and_break() {
        let h = H::new();
        let out = h.entities.place_item_on_block(&req(vehicles::ARMOR_STAND_ITEM, [3, 100, 3], 1));
        assert_eq!(out, PlaceOutcome::Placed);
        let stand = h.extras().remove(0);
        assert_eq!(stand.pos, [3.5, 101.0, 3.5]);
        // Boots go to the feet slot.
        let boots = ItemStack::new(IRON_BOOTS, 1);
        let mut inv = Inventory::default();
        inv.slots[inventory::HOTBAR.start] = boots;
        let mut ctx = InteractCtx {
            player_id: 1,
            inventory: &mut inv,
            hand: 0,
            creative: false,
            sneaking: false,
            player_pos: [0.0; 3],
            hit: Some([0.0, 0.3, 0.0]),
        };
        let r = h.entities.interact_extra(stand.id, &mut ctx);
        assert!(r.handled);
        let EntityKind::Extra(ExtraEntity::Stand(s)) = h.entities.get(stand.id).unwrap().kind else { panic!() };
        assert_eq!(s.equipment[2].item_id, IRON_BOOTS);
        assert!(inv.slots[inventory::HOTBAR.start].is_empty());
        // Empty hand on the feet takes them back.
        let mut ctx = InteractCtx {
            player_id: 1,
            inventory: &mut inv,
            hand: 0,
            creative: false,
            sneaking: false,
            player_pos: [0.0; 3],
            hit: Some([0.0, 0.3, 0.0]),
        };
        h.entities.interact_extra(stand.id, &mut ctx);
        assert_eq!(inv.slots[inventory::HOTBAR.start].item_id, IRON_BOOTS);
        // Two quick punches break it and drop the stand.
        let eye = [3.5, 102.0, 3.5];
        assert_eq!(h.entities.attack_extra(stand.id, Dimension::Overworld, eye, false, 1.0, 1, 100), Some(true));
        assert!(h.entities.get(stand.id).is_some());
        assert_eq!(h.entities.attack_extra(stand.id, Dimension::Overworld, eye, false, 1.0, 1, 103), Some(true));
        assert!(h.entities.get(stand.id).is_none());
        assert!(h
            .entities
            .list()
            .iter()
            .any(|e| matches!(&e.kind, EntityKind::Item { stack, .. } if stack.item_id == vehicles::ARMOR_STAND_ITEM)));
    }

    #[test]
    fn boat_riding_passengers_and_breaking() {
        let h = H::new();
        let id = h.entities.spawn_boat(Dimension::Overworld, [2.5, 101.0, 2.5], 0.0, 0, false);
        assert!(h.entities.mount(id, 10));
        assert!(h.entities.mount(id, 11));
        assert!(!h.entities.mount(id, 12), "two seats only");
        assert_eq!(h.entities.vehicle_of(10), Some(id));
        let chest = h.entities.spawn_boat(Dimension::Overworld, [6.5, 101.0, 2.5], 0.0, 9, true);
        assert!(h.entities.mount(chest, 20));
        assert!(!h.entities.mount(chest, 21), "chest boats seat one");
        // Move Vehicle by the controlling passenger.
        assert_eq!(h.entities.move_vehicle(10, [3.0, 101.0, 2.5], 90.0, 0.0, true), VehicleMove::Accepted);
        assert!((h.entities.get(id).unwrap().pos[0] - 3.0).abs() < 1e-9);
        // A teleport-sized jump is corrected.
        assert!(matches!(
            h.entities.move_vehicle(10, [60.0, 101.0, 2.5], 0.0, 0.0, true),
            VehicleMove::Corrected(..)
        ));
        // Non-controlling passengers are ignored.
        assert_eq!(h.entities.move_vehicle(11, [3.0, 101.0, 2.5], 0.0, 0.0, true), VehicleMove::Ignored);
        // Paddles are stored.
        h.entities.steer_boat(10, [true, false]);
        let EntityKind::Extra(ExtraEntity::Boat(b)) = h.entities.get(id).unwrap().kind else { panic!() };
        assert_eq!(b.paddle, [true, false]);
        // Hits accumulate damage; the fifth breaks it and drops the boat item.
        let eye = [3.0, 102.0, 2.5];
        for i in 0..5 {
            h.entities.attack_extra(id, Dimension::Overworld, eye, false, 1.0, 1, 200 + i);
        }
        assert!(h.entities.get(id).is_none());
        assert!(h
            .entities
            .list()
            .iter()
            .any(|e| matches!(&e.kind, EntityKind::Item { stack, .. } if stack.item_id == 863)));
    }

    #[test]
    fn minecart_placement_on_rails_and_motion_on_powered_rail() {
        let h = H::new();
        for x in 0..=20 {
            let (kind, powered) = if x >= 4 && x <= 12 { (rails::RailKind::Powered, true) } else { (rails::RailKind::Plain, false) };
            h.put(x, 101, 0, rails::state_of(kind, rails::Shape::EastWest, powered));
        }
        assert_eq!(h.entities.place_item_on_block(&req(854, [0, 100, 0], 1)), PlaceOutcome::Rejected, "needs a rail");
        assert_eq!(h.entities.place_item_on_block(&req(854, [2, 101, 0], 1)), PlaceOutcome::Placed);
        let cart = h.extras().remove(0);
        assert!((cart.pos[1] - 101.0625).abs() < 1e-9);
        h.entities.set_velocity(cart.id, [0.4, 0.0, 0.0]);
        for _ in 0..10 {
            h.entities.tick_vehicles();
        }
        let moved = h.entities.get(cart.id).unwrap();
        assert!(moved.pos[0] > 5.0, "it travelled: {:?}", moved.pos);
        assert!(moved.vel[0] > 0.25, "powered rail boosted it: {:?}", moved.vel);
        // Detection by detector rails.
        assert!(h.entities.cart_overlaps(
            Dimension::Overworld,
            [moved.pos[0] - 0.1, 101.0, 0.3],
            [moved.pos[0] + 0.1, 101.7, 0.7]
        ));
    }

    #[test]
    fn tnt_minecart_explodes_after_the_fuse_and_chest_cart_drops_contents() {
        let h = H::new();
        h.put(5, 101, 0, rails::state_of(rails::RailKind::Plain, rails::Shape::EastWest, false));
        let tnt = h.entities.spawn_minecart(Dimension::Overworld, [5.5, 101.0625, 0.5], CartKind::Tnt);
        h.entities.with_extra(tnt, |x| {
            if let ExtraEntity::Cart(c) = x {
                c.fuse = 3;
            }
        });
        for _ in 0..6 {
            h.entities.tick_vehicles();
        }
        assert!(h.entities.get(tnt).is_none(), "exploded and removed");
        // Chest cart: contents come out when destroyed.
        let chest = h.entities.spawn_minecart(Dimension::Overworld, [8.5, 101.0625, 0.5], CartKind::Chest);
        let uuid = h.entities.get(chest).unwrap().uuid;
        let store = crate::container::ChestStore::shared(&h.world.dim_root(Dimension::Overworld));
        let mut items = [ItemStack::EMPTY; crate::container::CHEST_SIZE];
        items[3] = ItemStack::new(28, 7);
        store.set(vehicles::virtual_chest_pos(uuid), items);
        assert!(h.entities.break_extra(chest, true));
        let list = h.entities.list();
        assert!(list.iter().any(|e| matches!(&e.kind, EntityKind::Item { stack, .. } if stack.item_id == 28 && stack.count == 7)));
        assert!(list.iter().any(|e| matches!(&e.kind, EntityKind::Item { stack, .. } if stack.item_id == 855)));
    }

    #[test]
    fn hanging_entities_break_when_unsupported_and_persist() {
        let h = H::new();
        h.put(2, 101, 0, blocks::STONE);
        h.entities.place_item_on_block(&req(vehicles::ITEM_FRAME_ITEM, [2, 101, 0], 2));
        assert_eq!(h.extras().len(), 1);
        h.entities.save().unwrap();
        // Remove the wall: the frame pops off within a few checks.
        h.put(2, 101, 0, blocks::AIR);
        for _ in 0..12 {
            h.entities.tick();
        }
        assert!(h.extras().is_empty());
        // Reload from disk: the frame returns (it was saved with the wall present).
        let again = EntityManager::new(h.players.clone(), h.world.clone());
        assert_eq!(again.list().iter().filter(|e| matches!(e.kind, EntityKind::Extra(ExtraEntity::Frame(_)))).count(), 1);
    }

    #[test]
    fn leash_knots_are_unique_per_fence() {
        let h = H::new();
        let fence = blocks::by_name("oak_fence").unwrap().default_state;
        h.put(4, 101, 4, fence);
        assert!(h.entities.knot_supported(Dimension::Overworld, [4, 101, 4]));
        assert!(h.entities.knot_at(Dimension::Overworld, [4, 101, 4]).is_none());
        let a = h.entities.ensure_knot(Dimension::Overworld, [4, 101, 4]);
        let b = h.entities.ensure_knot(Dimension::Overworld, [4, 101, 4]);
        assert_eq!(a, b);
        assert_eq!(h.entities.knot_at(Dimension::Overworld, [4, 101, 4]), Some(a));
        assert!(!h.entities.knot_supported(Dimension::Overworld, [5, 101, 4]));
    }

    #[test]
    fn end_crystal_needs_obsidian_and_free_space() {
        let h = H::new();
        h.put(6, 101, 6, blocks::by_name("obsidian").unwrap().default_state);
        assert_eq!(h.entities.place_item_on_block(&req(vehicles::END_CRYSTAL_ITEM, [3, 100, 3], 1)), PlaceOutcome::Rejected);
        assert_eq!(h.entities.place_item_on_block(&req(vehicles::END_CRYSTAL_ITEM, [6, 101, 6], 1)), PlaceOutcome::Placed);
        assert!(h.entities.list().iter().any(|e| matches!(e.kind, EntityKind::End(crate::end_dragon::EndEntity::Crystal(_)))));
        assert_eq!(h.entities.place_item_on_block(&req(vehicles::END_CRYSTAL_ITEM, [6, 101, 6], 1)), PlaceOutcome::Rejected);
    }
}
