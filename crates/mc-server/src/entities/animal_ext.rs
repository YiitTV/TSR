//! Animal systems for the [`EntityManager`] (wave 9 B): ageing, love and
//! breeding, tempting, taming, leads, riding, sheep/chicken/cow products,
//! wolf combat and persistence of the animal state (`animals.bin`).
//! Pure rules and packet encoding live in `crate::animals`.

use std::collections::HashMap;

use rand::Rng;

use super::*;
use crate::{
    animals::{self, AnimalState, LeashAction, Nav},
    combat::{Attacker, Knockback},
    inventory::ItemStack,
};

/// Manager-level animal bookkeeping that is not part of a mob record.
#[derive(Default)]
pub(super) struct AnimalRuntime {
    /// Item id held in the main hand per player (for tempting).
    held: HashMap<i32, u32>,
    /// Rider player id -> mount entity id.
    riders: HashMap<i32, i32>,
    /// Parrots on a player's shoulders: `[left, right]` variants.
    shoulders: HashMap<i32, [Option<i32>; 2]>,
}

/// Who is interacting (right click on an animal).
pub struct AnimalInteractCtx<'a> {
    pub player: i32,
    pub uuid: Uuid,
    pub name: &'a str,
    pub pos: [f64; 3],
    pub dimension: Dimension,
    pub sneaking: bool,
    pub creative: bool,
    pub held: ItemStack,
}

/// What the connection must apply to the player after an interaction.
#[derive(Debug, Default, PartialEq)]
pub struct AnimalInteractOutcome {
    /// The right click was consumed by the animal (swing the arm, do nothing else).
    pub handled: bool,
    /// Items to remove from the held stack (ignored in creative mode).
    pub shrink: u8,
    /// Item replacing one consumed held item (milk bucket).
    pub replace: Option<ItemStack>,
    /// Durability damage to apply to the held tool.
    pub damage_tool: u32,
    /// Items handed back to the player (a lead taken off).
    pub give: Vec<ItemStack>,
}

impl AnimalInteractOutcome {
    fn handled() -> Self {
        Self { handled: true, ..Self::default() }
    }

    fn consume(count: u8) -> Self {
        Self { handled: true, shrink: count, ..Self::default() }
    }
}

enum Act {
    Drop(Dimension, [f64; 3], ItemStack),
    Xp(Dimension, [f64; 3], i32),
    Baby(Box<BabySpec>),
    Hurt(i32, f32),
    Block(Dimension, [i32; 3], u32),
    HurtPlayer(i32, f32, Attacker, Knockback),
    Sound(Dimension, [f64; 3], &'static str, f32),
}

struct BabySpec {
    dim: Dimension,
    kind: MobKind,
    pos: [f64; 3],
    state: AnimalState,
}

#[derive(Clone)]
struct View {
    id: i32,
    kind: MobKind,
    dim: Dimension,
    pos: [f64; 3],
    adult_ready: bool,
    in_love: bool,
    baby: bool,
}

fn vec_len(a: [f64; 3], b: [f64; 3]) -> f64 {
    animals::distance2(a, b).sqrt()
}

impl EntityManager {
    fn animal_lock(&self) -> MutexGuard<'_, AnimalRuntime> {
        self.animals.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// Records the item a player holds (used by tempting). Cheap; call on every change.
    pub fn note_held_item(&self, player: i32, item: u32) {
        let mut rt = self.animal_lock();
        if item == 0 {
            rt.held.remove(&player);
        } else {
            rt.held.insert(player, item);
        }
    }

    /// Mount a player currently rides, if any.
    pub fn rider_mount(&self, player: i32) -> Option<i32> {
        self.animal_lock().riders.get(&player).copied()
    }

    fn send_to_viewers_ext(&self, viewers: &HashSet<i32>, packet_id: i32, payload: &[u8]) {
        for viewer in viewers {
            self.players
                .send_to_entity(*viewer, Packet::new(packet_id, payload.to_vec()));
        }
    }

    fn event_viewers(&self, viewers: &HashSet<i32>, id: i32, status: i8) {
        self.send_to_viewers_ext(viewers, animals::SERVER_ENTITY_EVENT_ID, &animals::encode_entity_event(id, status));
    }

    // -----------------------------------------------------------------
    // Interaction
    // -----------------------------------------------------------------

    /// Handles a main-hand right click on `target`. Returns the effects the
    /// connection must apply to the player's inventory.
    pub fn animal_interact(&self, ctx: &AnimalInteractCtx<'_>, target: i32) -> AnimalInteractOutcome {
        let mut acts: Vec<Act> = Vec::new();
        let mut rng = rand::thread_rng();
        let outcome = (|| -> AnimalInteractOutcome {
            let mut inner = self.lock();
            let Some(entity) = inner.entities.get_mut(&target) else {
                return AnimalInteractOutcome::default();
            };
            if entity.dying_ticks.is_some() || entity.dimension != ctx.dimension {
                return AnimalInteractOutcome::default();
            }
            let reach2 = animals::distance2(entity.pos, ctx.pos);
            if reach2 > 36.0 {
                return AnimalInteractOutcome::default();
            }
            let EntityKind::Mob(mob) = &mut entity.kind else {
                return AnimalInteractOutcome::default();
            };
            let kind = mob.kind;
            let Some(a) = mob.animal.as_mut() else {
                return AnimalInteractOutcome::default();
            };
            let held = ctx.held;
            let item = if held.is_empty() { 0 } else { held.item_id };
            let is_owner = a.tamed && a.owner == Some(ctx.uuid);

            // --- Leads -------------------------------------------------
            if a.leash == Some(ctx.player) {
                a.leash = None;
                self.send_to_viewers_ext(&entity.viewers, animals::SERVER_SET_ENTITY_LINK_ID, &animals::encode_set_entity_link(target, 0));
                let mut out = AnimalInteractOutcome::handled();
                out.give.push(ItemStack::new(animals::ITEM_LEAD, 1));
                return out;
            }
            if item == animals::ITEM_LEAD && a.leash.is_none() && animals::can_leash(kind) && !a.is_ridden() {
                a.leash = Some(ctx.player);
                self.send_to_viewers_ext(
                    &entity.viewers,
                    animals::SERVER_SET_ENTITY_LINK_ID,
                    &animals::encode_set_entity_link(target, ctx.player),
                );
                return AnimalInteractOutcome::consume(1);
            }

            // --- Sheep: shears and dye ----------------------------------
            if kind == MobKind::Sheep {
                if item == animals::ITEM_SHEARS && !a.sheared && !a.is_baby() {
                    a.sheared = true;
                    let drop = animals::shear_drop(a.variant as u8, &mut rng);
                    acts.push(Act::Drop(entity.dimension, [entity.pos[0], entity.pos[1] + 1.0, entity.pos[2]], drop));
                    acts.push(Act::Sound(entity.dimension, entity.pos, "minecraft:entity.sheep.shear", 1.0));
                    let mut out = AnimalInteractOutcome::handled();
                    out.damage_tool = 1;
                    return out;
                }
                if let Some(color) = animals::dye_color(item) {
                    if !a.sheared && a.variant as u8 != color {
                        a.variant = i32::from(color);
                        mob.wool_color = color;
                        return AnimalInteractOutcome::consume(1);
                    }
                }
            }

            // --- Cow milking ----------------------------------------------
            if matches!(kind, MobKind::Cow) && item == animals::ITEM_BUCKET && !a.is_baby() {
                acts.push(Act::Sound(entity.dimension, entity.pos, "minecraft:entity.cow.milk", 1.0));
                return AnimalInteractOutcome {
                    handled: true,
                    shrink: 1,
                    replace: Some(ItemStack::new(animals::ITEM_MILK_BUCKET, 1)),
                    ..AnimalInteractOutcome::default()
                };
            }

            // --- Gear: saddle, armor, carpets, chests ----------------------
            if item == animals::ITEM_SADDLE
                && !a.saddled
                && !a.is_baby()
                && (matches!(kind, MobKind::Pig | MobKind::Strider | MobKind::Camel) || (animals::is_horse_like(kind) && a.tamed))
            {
                a.saddled = true;
                self.broadcast_gear(&entity.viewers, entity.id, kind, a);
                return AnimalInteractOutcome::consume(1);
            }
            if animals::HORSE_ARMOR_ITEMS.contains(&item)
                && matches!(kind, MobKind::Horse)
                && a.tamed
                && a.armor == 0
            {
                a.armor = item;
                self.broadcast_gear(&entity.viewers, entity.id, kind, a);
                return AnimalInteractOutcome::consume(1);
            }
            if item == animals::ITEM_WOLF_ARMOR && kind == MobKind::Wolf && is_owner && a.armor == 0 {
                a.armor = item;
                self.broadcast_gear(&entity.viewers, entity.id, kind, a);
                return AnimalInteractOutcome::consume(1);
            }
            if animals::carpet_color(item).is_some() && animals::is_llama(kind) && a.tamed && a.armor == 0 {
                a.armor = item;
                self.broadcast_gear(&entity.viewers, entity.id, kind, a);
                return AnimalInteractOutcome::consume(1);
            }
            if item == animals::ITEM_CHEST
                && matches!(kind, MobKind::Donkey | MobKind::Mule | MobKind::Llama | MobKind::TraderLlama)
                && a.tamed
                && !a.chest
            {
                a.chest = true;
                return AnimalInteractOutcome::consume(1);
            }

            // --- Taming ------------------------------------------------------
            match kind {
                MobKind::Wolf if !a.tamed && item == animals::ITEM_BONE => {
                    if animals::tame_succeeds(&mut rng) {
                        a.tamed = true;
                        a.owner = Some(ctx.uuid);
                        a.sitting = true;
                        a.anger = 0;
                        entity.health = animals::WOLF_HEALTH_TAMED;
                        self.event_viewers(&entity.viewers, entity.id, animals::EVENT_TAME_SUCCESS);
                        self.send_health(&entity.viewers, entity.id, entity.health);
                    } else {
                        self.event_viewers(&entity.viewers, entity.id, animals::EVENT_TAME_FAIL);
                    }
                    return AnimalInteractOutcome::consume(1);
                }
                MobKind::Cat if !a.tamed && matches!(item, animals::ITEM_COD | animals::ITEM_SALMON) => {
                    if animals::tame_succeeds(&mut rng) {
                        a.tamed = true;
                        a.owner = Some(ctx.uuid);
                        a.sitting = true;
                        self.event_viewers(&entity.viewers, entity.id, animals::EVENT_TAME_SUCCESS);
                    } else {
                        self.event_viewers(&entity.viewers, entity.id, animals::EVENT_TAME_FAIL);
                    }
                    return AnimalInteractOutcome::consume(1);
                }
                MobKind::Ocelot if !a.trusting && matches!(item, animals::ITEM_COD | animals::ITEM_SALMON) => {
                    if animals::tame_succeeds(&mut rng) {
                        a.trusting = true;
                        self.event_viewers(&entity.viewers, entity.id, animals::EVENT_TAME_SUCCESS);
                    } else {
                        self.event_viewers(&entity.viewers, entity.id, animals::EVENT_TAME_FAIL);
                    }
                    return AnimalInteractOutcome::consume(1);
                }
                MobKind::Parrot => {
                    if item == animals::ITEM_COOKIE {
                        entity.health = 0.0;
                        acts.push(Act::Hurt(target, 1000.0));
                        return AnimalInteractOutcome::consume(1);
                    }
                    if !a.tamed
                        && matches!(
                            item,
                            animals::ITEM_WHEAT_SEEDS
                                | animals::ITEM_MELON_SEEDS
                                | animals::ITEM_PUMPKIN_SEEDS
                                | animals::ITEM_BEETROOT_SEEDS
                                | animals::ITEM_TORCHFLOWER_SEEDS
                                | animals::ITEM_PITCHER_POD
                        )
                    {
                        if animals::tame_succeeds(&mut rng) {
                            a.tamed = true;
                            a.owner = Some(ctx.uuid);
                            self.event_viewers(&entity.viewers, entity.id, animals::EVENT_TAME_SUCCESS);
                        } else {
                            self.event_viewers(&entity.viewers, entity.id, animals::EVENT_TAME_FAIL);
                        }
                        return AnimalInteractOutcome::consume(1);
                    }
                }
                _ => {}
            }

            // --- Collar dye ---------------------------------------------------
            if let Some(color) = animals::dye_color(item) {
                if matches!(kind, MobKind::Wolf | MobKind::Cat) && is_owner && a.collar != color {
                    a.collar = color;
                    return AnimalInteractOutcome::consume(1);
                }
            }

            // --- Feeding ------------------------------------------------------
            if item != 0 && animals::is_breeding_food(kind, item) {
                let can_breed_kind = !matches!(kind, MobKind::Wolf | MobKind::Cat) || a.tamed;
                if a.is_baby() {
                    a.feed_baby();
                    self.event_viewers(&entity.viewers, entity.id, animals::EVENT_LOVE_HEARTS);
                    return AnimalInteractOutcome::consume(1);
                }
                let breedable = can_breed_kind
                    && !(animals::is_horse_like(kind) && kind != MobKind::Camel && !a.tamed)
                    && a.can_fall_in_love();
                if breedable {
                    a.love = animals::LOVE_TICKS;
                    self.event_viewers(&entity.viewers, entity.id, animals::EVENT_LOVE_HEARTS);
                    return AnimalInteractOutcome::consume(1);
                }
            }
            if item != 0 && animals::is_mount_feed(kind, item) {
                let grow = if a.is_baby() { a.feed_baby() > 0 } else { false };
                let heal = entity.health < mob.kind.max_health().max(animals::max_health(kind));
                a.temper = (a.temper + 3).min(100);
                if heal {
                    entity.health = (entity.health + 2.0).min(animals::max_health(kind));
                    self.send_health(&entity.viewers, entity.id, entity.health);
                }
                let _ = grow;
                self.event_viewers(&entity.viewers, entity.id, animals::EVENT_LOVE_HEARTS);
                return AnimalInteractOutcome::consume(1);
            }

            // --- Sitting (tamed owner) ------------------------------------------
            if is_owner && matches!(kind, MobKind::Wolf | MobKind::Cat | MobKind::Parrot) && !ctx.sneaking {
                if kind != MobKind::Parrot {
                    a.sitting = !a.sitting;
                }
                return AnimalInteractOutcome::handled();
            }
            if is_owner && kind == MobKind::Parrot && ctx.sneaking && item == 0 {
                // Land on the owner's shoulder: the entity is removed and the
                // player's shoulder metadata is set.
                let variant = a.variant;
                let mut rt = self.animal_lock();
                let slots = rt.shoulders.entry(ctx.player).or_insert([None, None]);
                if let Some(slot) = slots.iter().position(|s| s.is_none()) {
                    slots[slot] = Some(variant);
                    let payload = animals::encode_shoulder_metadata(ctx.player, slots[0], slots[1]);
                    drop(rt);
                    self.players
                        .broadcast(Packet::new(play::SERVER_ENTITY_METADATA_ID, payload), None);
                    let id = entity.id;
                    drop(inner);
                    self.remove(id);
                    return AnimalInteractOutcome::handled();
                }
            }

            // --- Riding ---------------------------------------------------------
            if animals::is_rideable(kind) && !a.is_baby() && a.rider.is_none() && !ctx.sneaking {
                let mut ok = true;
                let mut attempted = false;
                if matches!(kind, MobKind::Pig | MobKind::Strider | MobKind::Camel) && !a.saddled {
                    ok = false;
                }
                if animals::is_horse_like(kind) && kind != MobKind::Camel && !a.tamed && kind != MobKind::SkeletonHorse {
                    attempted = true;
                    if animals::horse_tame_attempt(&mut a.temper, &mut rng) {
                        a.tamed = true;
                        a.owner = Some(ctx.uuid);
                        self.event_viewers(&entity.viewers, entity.id, animals::EVENT_TAME_SUCCESS);
                    } else {
                        self.event_viewers(&entity.viewers, entity.id, animals::EVENT_TAME_FAIL);
                        ok = false;
                    }
                }
                if ok && self.animal_lock().riders.values().all(|m| *m != target) {
                    a.rider = Some(ctx.player);
                    let passengers = animals::encode_set_passengers(target, &[ctx.player]);
                    self.send_to_viewers_ext(&entity.viewers, animals::SERVER_SET_PASSENGERS_ID, &passengers);
                    // The rider may not be a viewer yet (e.g. just spawned): tell them directly.
                    if !entity.viewers.contains(&ctx.player) {
                        self.players.send_to_entity(ctx.player, Packet::new(animals::SERVER_SET_PASSENGERS_ID, passengers));
                    }
                    self.animal_lock().riders.insert(ctx.player, target);
                    return AnimalInteractOutcome::handled();
                }
                if attempted {
                    return AnimalInteractOutcome::handled();
                }
            }
            AnimalInteractOutcome::default()
        })();
        drop_acts(self, acts);
        outcome
    }

    fn send_health(&self, viewers: &HashSet<i32>, id: i32, health: f32) {
        let meta = mobs::encode_health_metadata(id, health);
        self.send_to_viewers_ext(viewers, play::SERVER_ENTITY_METADATA_ID, &meta);
    }

    fn broadcast_gear(&self, viewers: &HashSet<i32>, id: i32, kind: MobKind, a: &AnimalState) {
        if let Some(payload) = animals::encode_gear(id, kind, a) {
            self.send_to_viewers_ext(viewers, animals::SERVER_SET_EQUIPMENT_ID, &payload);
        }
    }

    /// Attaches a lead from `mob` to `holder` (a player or knot entity id).
    pub fn leash_to(&self, mob: i32, holder: i32) -> bool {
        let mut inner = self.lock();
        let Some(entity) = inner.entities.get_mut(&mob) else { return false };
        let EntityKind::Mob(m) = &mut entity.kind else { return false };
        let Some(a) = m.animal.as_mut() else { return false };
        if a.leash.is_some() || !animals::can_leash(m.kind) {
            return false;
        }
        a.leash = Some(holder);
        self.send_to_viewers_ext(&entity.viewers, animals::SERVER_SET_ENTITY_LINK_ID, &animals::encode_set_entity_link(mob, holder));
        true
    }

    /// Entity id of the lead holder of `mob`.
    pub fn leash_holder(&self, mob: i32) -> Option<i32> {
        match &self.lock().entities.get(&mob)?.kind {
            EntityKind::Mob(m) => m.animal.as_ref()?.leash,
            _ => None,
        }
    }

    // -----------------------------------------------------------------
    // Riding
    // -----------------------------------------------------------------

    /// Applies a Move Vehicle packet from the rider of a mount. Returns the
    /// accepted position so the connection can move the player along.
    pub fn mount_move(&self, player: i32, pos: [f64; 3], yaw: f32, pitch: f32, on_ground: bool) -> Option<[f64; 3]> {
        let mount = self.rider_mount(player)?;
        if !pos.iter().all(|c| c.is_finite()) || !yaw.is_finite() || !pitch.is_finite() {
            return None;
        }
        let mut inner = self.lock();
        let entity = inner.entities.get_mut(&mount)?;
        // Plausibility: a mount cannot move more than 10 blocks per packet.
        if animals::distance2(entity.pos, pos) > 100.0 {
            return Some(entity.pos);
        }
        entity.pos = pos;
        entity.yaw = yaw;
        entity.pitch = pitch.clamp(-90.0, 90.0);
        entity.vel = [0.0; 3];
        entity.on_ground = on_ground;
        Some(pos)
    }

    /// Dismounts `player`; returns the mount position. Tells viewers.
    pub fn dismount(&self, player: i32) -> Option<[f64; 3]> {
        let mount = self.animal_lock().riders.remove(&player)?;
        let mut inner = self.lock();
        let entity = inner.entities.get_mut(&mount)?;
        if let EntityKind::Mob(m) = &mut entity.kind {
            if let Some(a) = m.animal.as_mut() {
                a.rider = None;
            }
        }
        let payload = animals::encode_set_passengers(mount, &[]);
        self.send_to_viewers_ext(&entity.viewers, animals::SERVER_SET_PASSENGERS_ID, &payload);
        self.players
            .send_to_entity(player, Packet::new(animals::SERVER_SET_PASSENGERS_ID, payload));
        Some(entity.pos)
    }

    /// Carrot / warped fungus on a stick used while riding a pig / strider.
    /// Returns the durability to take off the stick when the boost started.
    pub fn try_boost(&self, player: i32, held: u32) -> Option<u32> {
        let mount = self.rider_mount(player)?;
        let mut inner = self.lock();
        let entity = inner.entities.get_mut(&mount)?;
        let EntityKind::Mob(m) = &mut entity.kind else { return None };
        let a = m.animal.as_mut()?;
        let (stick, cost) = match m.kind {
            MobKind::Pig => (animals::ITEM_CARROT_ON_A_STICK, 7),
            MobKind::Strider => (animals::ITEM_WARPED_FUNGUS_ON_A_STICK, 1),
            _ => return None,
        };
        if held != stick || !a.saddled || a.boost_ticks > 0 {
            return None;
        }
        let total = rand::thread_rng().gen_range(140..=980);
        a.boost_ticks = total;
        a.boost_total = total;
        Some(cost)
    }

    // -----------------------------------------------------------------
    // Spawning helpers
    // -----------------------------------------------------------------

    /// Applies biome variants / natural sheep colours to a freshly spawned mob.
    pub(super) fn init_animal_spawn(mob: &mut MobState, dim: Dimension, pos: [f64; 3]) {
        let Some(a) = mob.animal.as_mut() else { return };
        let mut rng = rand::thread_rng();
        if dim == Dimension::Overworld {
            let biome = crate::terrain::biome_at(pos[0].floor() as i32, pos[2].floor() as i32);
            animals::apply_biome_variant(mob.kind, a, biome.name(), &mut rng);
        }
        if mob.kind == MobKind::Sheep {
            let color = animals::random_sheep_color(&mut rng);
            a.variant = i32::from(color);
            mob.wool_color = color;
        }
    }

    /// Gives an animal a custom state right after spawning (babies, tests).
    pub fn set_animal_state(&self, id: i32, edit: impl FnOnce(MobKind, &mut AnimalState)) -> bool {
        let mut inner = self.lock();
        let Some(entity) = inner.entities.get_mut(&id) else { return false };
        let EntityKind::Mob(m) = &mut entity.kind else { return false };
        let kind = m.kind;
        let Some(a) = m.animal.as_mut() else { return false };
        edit(kind, a);
        if kind == MobKind::Sheep {
            m.wool_color = a.variant as u8;
        }
        true
    }

    /// Copy of the animal state of `id`.
    pub fn animal_state(&self, id: i32) -> Option<AnimalState> {
        match &self.lock().entities.get(&id)?.kind {
            EntityKind::Mob(m) => m.animal.as_deref().cloned(),
            _ => None,
        }
    }

    // -----------------------------------------------------------------
    // Tick
    // -----------------------------------------------------------------

    /// One tick of every animal: ageing, products, goals, breeding, leads, metadata.
    pub(super) fn tick_animals(&self) {
        let players = self.players.list();
        let online: std::collections::HashSet<i32> = players.iter().map(|p| p.entity_id).collect();
        let held = self.animal_lock().held.clone();
        let mut acts: Vec<Act> = Vec::new();
        let mut dismounts: Vec<(i32, i32)> = Vec::new();
        let mut rng = rand::thread_rng();
        {
            let mut inner = self.lock();
            let tick = inner.tick;

            // Pass 1: age, products and a snapshot for the goal pass.
            let mut views: Vec<View> = Vec::new();
            let mut hostile_targets: Vec<(i32, Dimension, [f64; 3])> = Vec::new();
            let mut all_pos: HashMap<i32, (Dimension, [f64; 3])> = HashMap::new();
            for entity in inner.entities.values_mut() {
                if entity.dying_ticks.is_some() {
                    continue;
                }
                all_pos.insert(entity.id, (entity.dimension, entity.pos));
                let EntityKind::Mob(mob) = &mut entity.kind else { continue };
                if mob.kind.is_hostile() && !matches!(mob.kind, MobKind::Creeper | MobKind::Ghast) {
                    hostile_targets.push((entity.id, entity.dimension, entity.pos));
                }
                let kind = mob.kind;
                let Some(a) = mob.animal.as_mut() else { continue };
                let flipped = a.tick_age();
                if flipped {
                    a.nav = Nav::default();
                }
                a.attack_cooldown = a.attack_cooldown.saturating_sub(1);
                if a.anger > 0 {
                    a.anger -= 1;
                }
                if a.boost_ticks > 0 {
                    a.boost_ticks -= 1;
                    if a.boost_ticks == 0 {
                        a.boost_total = 0;
                    }
                }
                if kind == MobKind::Chicken && !a.is_baby() {
                    a.egg_timer -= 1;
                    if a.egg_timer <= 0 {
                        a.egg_timer = animals::next_egg_delay(&mut rng);
                        acts.push(Act::Sound(entity.dimension, entity.pos, "minecraft:entity.chicken.egg", 1.0));
                        acts.push(Act::Drop(
                            entity.dimension,
                            entity.pos,
                            ItemStack::new(animals::ITEM_EGG, 1),
                        ));
                    }
                }
                if kind == MobKind::Sheep {
                    // Eat grass goal: regrows wool, speeds up babies.
                    let odds = if a.is_baby() { 50 } else { 1000 };
                    if (a.sheared || a.is_baby()) && rng.gen_range(0..odds) == 0 {
                        let (bx, by, bz) = (
                            entity.pos[0].floor() as i32,
                            entity.pos[1].floor() as i32,
                            entity.pos[2].floor() as i32,
                        );
                        let at_feet = self.world.block_state_sync_in(entity.dimension, bx, by, bz).ok();
                        let below = self.world.block_state_sync_in(entity.dimension, bx, by - 1, bz).ok();
                        let ate = if at_feet == Some(crate::blocks::SHORT_GRASS) {
                            acts.push(Act::Block(entity.dimension, [bx, by, bz], crate::blocks::AIR));
                            true
                        } else if below == Some(crate::blocks::GRASS_BLOCK) {
                            acts.push(Act::Block(entity.dimension, [bx, by - 1, bz], crate::blocks::DIRT));
                            true
                        } else {
                            false
                        };
                        if ate {
                            a.sheared = false;
                            if a.is_baby() {
                                a.age = (a.age + 60).min(0);
                            }
                            self.event_viewers(&entity.viewers, entity.id, 10);
                        }
                    }
                }
                if a.is_in_love() && a.love % 20 == 0 {
                    self.event_viewers(&entity.viewers, entity.id, animals::EVENT_LOVE_HEARTS);
                }
                // Tamed pets and leashed animals never despawn.
                mob.persistent |= a.tamed || a.leash.is_some();
                views.push(View {
                    id: entity.id,
                    kind,
                    dim: entity.dimension,
                    pos: entity.pos,
                    adult_ready: a.can_mate(),
                    in_love: a.is_in_love(),
                    baby: a.is_baby(),
                });
            }

            // Pass 2: navigation goals, leads, pets, wolves.
            let mut breed_pairs: Vec<(i32, i32)> = Vec::new();
            let ids: Vec<i32> = views.iter().map(|v| v.id).collect();
            for id in ids {
                let Some(entity) = inner.entities.get_mut(&id) else { continue };
                let (dim, pos) = (entity.dimension, entity.pos);
                let (eid, viewers_empty) = (entity.id, entity.viewers.is_empty());
                let EntityKind::Mob(mob) = &mut entity.kind else { continue };
                let kind = mob.kind;
                let Some(a) = mob.animal.as_mut() else { continue };
                let mut nav = Nav::default();

                // Mount alive check is done below; ridden animals do not navigate.
                if a.is_ridden() {
                    a.nav = nav;
                    continue;
                }

                let dim_players = players.iter().filter(|p| p.dimension == dim);

                // Leash.
                let mut leash_break = false;
                if let Some(holder) = a.leash {
                    let holder_pos = players
                        .iter()
                        .find(|p| p.entity_id == holder && p.dimension == dim)
                        .map(|p| [p.x, p.y, p.z])
                        .or_else(|| all_pos.get(&holder).filter(|(d, _)| *d == dim).map(|(_, p)| *p));
                    match holder_pos {
                        None => leash_break = true,
                        Some(hp) => match animals::leash_action(vec_len(pos, hp)) {
                            LeashAction::Break => leash_break = true,
                            LeashAction::Pull => {
                                nav = Nav { target: Some(hp), speed: 1.5, stop_dist: 3.0 };
                            }
                            LeashAction::Hold => {}
                        },
                    }
                }
                if leash_break {
                    a.leash = None;
                    self.send_to_viewers_ext(
                        &entity.viewers,
                        animals::SERVER_SET_ENTITY_LINK_ID,
                        &animals::encode_set_entity_link(eid, 0),
                    );
                    acts.push(Act::Drop(dim, pos, ItemStack::new(animals::ITEM_LEAD, 1)));
                    let _ = viewers_empty;
                }

                // Tamed pets follow and teleport; sitting pets stay.
                let mut pet_goal = false;
                if a.tamed && !a.sitting && matches!(kind, MobKind::Wolf | MobKind::Cat | MobKind::Parrot) && nav.target.is_none() {
                    if let Some(owner) = a.owner.and_then(|o| dim_players.clone().find(|p| p.uuid == o)) {
                        let op = [owner.x, owner.y, owner.z];
                        let d = vec_len(pos, op);
                        if d >= animals::TELEPORT_DISTANCE {
                            entity.pos = [op[0] + 1.0, op[1], op[2] + 1.0];
                            entity.vel = [0.0; 3];
                            let payload = encode_sync_position_rotated(entity.id, entity.pos, entity.vel, entity.yaw, entity.pitch, true);
                            self.send_to_viewers_ext(&entity.viewers, play::SERVER_SYNC_ENTITY_POSITION_ID, &payload);
                            entity.sent_q = quantize(entity.pos);
                            pet_goal = true;
                        } else if d > animals::FOLLOW_START {
                            nav = Nav { target: Some(op), speed: 1.2, stop_dist: if kind == MobKind::Cat { 5.0 } else { 2.0 } };
                            pet_goal = true;
                        }
                    }
                }
                let _ = pet_goal;

                // Wolves: wild ones bite whoever hurt them, tamed ones defend.
                if kind == MobKind::Wolf && nav.target.is_none() && !(a.tamed && a.sitting) {
                    if a.anger > 0 && !a.tamed {
                        let victim = dim_players
                            .clone()
                            .filter(|p| matches!(p.game_mode, 0 | 2))
                            .map(|p| (animals::distance2(pos, [p.x, p.y, p.z]), p))
                            .filter(|(d2, _)| *d2 < 256.0)
                            .min_by(|x, y| x.0.total_cmp(&y.0));
                        if let Some((d2, p)) = victim {
                            nav = Nav { target: Some([p.x, p.y, p.z]), speed: 1.4, stop_dist: 1.0 };
                            if d2 < 4.0 && a.attack_cooldown == 0 {
                                a.attack_cooldown = 20;
                                acts.push(Act::HurtPlayer(
                                    p.entity_id,
                                    animals::WOLF_BITE_DAMAGE,
                                    Attacker { id: eid, name: "Wolf".to_owned(), pos },
                                    Knockback { strength: 0.4, dx: pos[0] - p.x, dz: pos[2] - p.z },
                                ));
                            }
                        }
                    } else if a.tamed {
                        let owner_pos = a
                            .owner
                            .and_then(|o| dim_players.clone().find(|p| p.uuid == o))
                            .map(|p| [p.x, p.y, p.z]);
                        let foe = hostile_targets
                            .iter()
                            .filter(|(_, d, p)| {
                                *d == dim
                                    && animals::distance2(*p, pos) < 64.0
                                    && owner_pos.is_none_or(|o| animals::distance2(*p, o) < 256.0)
                            })
                            .min_by(|x, y| animals::distance2(x.2, pos).total_cmp(&animals::distance2(y.2, pos)));
                        if let Some((fid, _, fp)) = foe {
                            nav = Nav { target: Some(*fp), speed: 1.4, stop_dist: 1.0 };
                            if animals::distance2(*fp, pos) < 4.0 && a.attack_cooldown == 0 {
                                a.attack_cooldown = 20;
                                acts.push(Act::Hurt(*fid, animals::WOLF_BITE_DAMAGE));
                            }
                        }
                    }
                }

                // Love: walk to the nearest willing partner.
                if nav.target.is_none() && a.can_mate() {
                    let me = views.iter().find(|v| v.id == eid).cloned();
                    if let Some(me) = me {
                        let partner = views
                            .iter()
                            .filter(|v| {
                                v.id != eid
                                    && v.dim == dim
                                    && v.adult_ready
                                    && v.in_love
                                    && animals::offspring_kind(me.kind, v.kind).is_some()
                                    && animals::distance2(v.pos, pos) < 64.0
                            })
                            .min_by(|x, y| animals::distance2(x.pos, pos).total_cmp(&animals::distance2(y.pos, pos)));
                        if let Some(p) = partner {
                            nav = Nav { target: Some(p.pos), speed: 1.0, stop_dist: 1.2 };
                            let (hx, hz) = (p.pos[0] - pos[0], p.pos[2] - pos[2]);
                            if hx * hx + hz * hz < 9.0 {
                                a.breed_progress = a.breed_progress.saturating_add(1);
                                if a.breed_progress >= animals::BREED_DELAY && eid < p.id {
                                    breed_pairs.push((eid, p.id));
                                }
                            }
                        }
                    }
                }

                // Babies follow an adult of their kind.
                if nav.target.is_none() && a.is_baby() {
                    let parent = views
                        .iter()
                        .filter(|v| v.id != eid && v.dim == dim && !v.baby && v.kind == kind)
                        .filter(|v| animals::distance2(v.pos, pos) < 64.0)
                        .min_by(|x, y| animals::distance2(x.pos, pos).total_cmp(&animals::distance2(y.pos, pos)));
                    if let Some(p) = parent {
                        nav = Nav { target: Some(p.pos), speed: 1.1, stop_dist: 3.0 };
                    }
                }

                // Tempting: follow a player holding the right item.
                if nav.target.is_none() {
                    let lure = dim_players
                        .filter(|p| p.game_mode != 3)
                        .filter(|p| held.get(&p.entity_id).is_some_and(|i| animals::is_tempt_item(kind, *i)))
                        .map(|p| (animals::distance2(pos, [p.x, p.y, p.z]), p))
                        .filter(|(d2, _)| *d2 < animals::TEMPT_RANGE * animals::TEMPT_RANGE)
                        .min_by(|x, y| x.0.total_cmp(&y.0));
                    if let Some((_, p)) = lure {
                        nav = Nav { target: Some([p.x, p.y, p.z]), speed: 1.2, stop_dist: 2.5 };
                    }
                }
                a.nav = nav;
                let _ = tick;
            }

            // Pass 3: mating.
            for (x, y) in breed_pairs {
                let (Some(ex), Some(ey)) = (inner.entities.get(&x), inner.entities.get(&y)) else { continue };
                let (EntityKind::Mob(mx), EntityKind::Mob(my)) = (&ex.kind, &ey.kind) else { continue };
                let (Some(ax), Some(ay)) = (mx.animal.as_deref(), my.animal.as_deref()) else { continue };
                if !(ax.can_mate() && ay.can_mate()) {
                    continue;
                }
                let Some(child) = animals::offspring_kind(mx.kind, my.kind) else { continue };
                let mid = [
                    (ex.pos[0] + ey.pos[0]) / 2.0,
                    (ex.pos[1] + ey.pos[1]) / 2.0,
                    (ex.pos[2] + ey.pos[2]) / 2.0,
                ];
                let state = child_state(child, mx.kind, ax, my.kind, ay, &mut rng);
                acts.push(Act::Baby(Box::new(BabySpec { dim: ex.dimension, kind: child, pos: mid, state })));
                acts.push(Act::Xp(ex.dimension, mid, rng.gen_range(1..=7)));
                for id in [x, y] {
                    if let Some(e) = inner.entities.get_mut(&id) {
                        self.event_viewers(&e.viewers, e.id, animals::EVENT_LOVE_HEARTS);
                        if let EntityKind::Mob(m) = &mut e.kind {
                            if let Some(a) = m.animal.as_mut() {
                                a.after_breeding();
                            }
                        }
                    }
                }
            }

            // Pass 4: riders whose mount died or who left.
            let riders: Vec<(i32, i32)> = self.animal_lock().riders.iter().map(|(p, m)| (*p, *m)).collect();
            for (player, mount) in riders {
                let gone = !online.contains(&player)
                    || inner.entities.get(&mount).is_none_or(|e| e.dying_ticks.is_some());
                if gone {
                    dismounts.push((player, mount));
                }
            }

            // Pass 5: metadata diff.
            for entity in inner.entities.values_mut() {
                let EntityKind::Mob(mob) = &mut entity.kind else { continue };
                let kind = mob.kind;
                let Some(a) = mob.animal.as_mut() else { continue };
                let entries = animals::metadata_entries(kind, a);
                if entries != a.last_meta {
                    if !entity.viewers.is_empty() && !a.last_meta.is_empty() {
                        let payload = animals::metadata_packet(entity.id, &entries);
                        for viewer in &entity.viewers {
                            self.players
                                .send_to_entity(*viewer, Packet::new(play::SERVER_ENTITY_METADATA_ID, payload.clone()));
                        }
                    }
                    a.last_meta = entries;
                }
            }
        }

        for (player, mount) in dismounts {
            self.animal_lock().riders.remove(&player);
            let payload = animals::encode_set_passengers(mount, &[]);
            if self.set_animal_state(mount, |_, a| a.rider = None) {
                for viewer in self.viewers_of(mount) {
                    self.players
                        .send_to_entity(viewer, Packet::new(animals::SERVER_SET_PASSENGERS_ID, payload.clone()));
                }
            }
        }
        drop_acts(self, acts);
    }

    // -----------------------------------------------------------------
    // Persistence
    // -----------------------------------------------------------------

    fn animal_store_path(&self) -> std::path::PathBuf {
        self.world.root().join("animals.bin")
    }

    /// Writes the animal state of every live animal next to `entities.bin`.
    pub(super) fn save_animals(&self, records: &[(Uuid, Vec<u8>)]) -> std::io::Result<()> {
        let bytes = animals::encode_store(records);
        let path = self.animal_store_path();
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, bytes)?;
        std::fs::rename(&tmp, &path)
    }

    /// Restores animal state of persisted mobs (matched by uuid).
    pub(super) fn load_animals(&self) -> std::io::Result<()> {
        let bytes = match std::fs::read(self.animal_store_path()) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        let states: HashMap<Uuid, AnimalState> = animals::decode_store(&bytes)
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid animals.bin"))?
            .into_iter().collect();
        let mut inner = self.lock();
        for entity in inner.entities.values_mut() {
            if let EntityKind::Mob(m) = &mut entity.kind {
                if let (Some(slot), Some(saved)) = (m.animal.as_mut(), states.get(&entity.uuid)) {
                    **slot = saved.clone();
                    if m.kind == MobKind::Sheep {
                        // `entities.bin` keeps the wool colour; it wins over the sidecar.
                        slot.variant = i32::from(m.wool_color);
                    }
                }
            }
        }
        Ok(())
    }
}

/// Child state from two parents (variant inheritance, tamed pets keep owners).
fn child_state(
    child: MobKind,
    ka: MobKind,
    a: &AnimalState,
    _kb: MobKind,
    b: &AnimalState,
    rng: &mut impl Rng,
) -> AnimalState {
    let mut s = AnimalState::new(child, rng);
    s.age = animals::BABY_AGE;
    let pick = |rng: &mut dyn rand::RngCore| if rng.gen_bool(0.5) { a.variant } else { b.variant };
    match child {
        MobKind::Cow | MobKind::Pig | MobKind::Chicken | MobKind::Wolf | MobKind::Cat | MobKind::Rabbit | MobKind::Fox => {
            s.variant = pick(rng);
        }
        MobKind::Sheep => {
            s.variant = i32::from(animals::mix_wool_color(a.variant as u8, b.variant as u8, rng));
        }
        MobKind::Horse => s.variant = animals::child_horse_variant(a.variant, b.variant, rng),
        MobKind::Llama | MobKind::TraderLlama => {
            s.variant = pick(rng);
            s.strength = ((a.strength + b.strength) / 2).clamp(1, 5);
        }
        _ => {}
    }
    if matches!(child, MobKind::Wolf | MobKind::Cat) && ka == child && (a.tamed || b.tamed) {
        s.tamed = true;
        s.owner = if a.tamed { a.owner } else { b.owner };
        s.sitting = false;
    }
    s
}

fn drop_acts(manager: &EntityManager, acts: Vec<Act>) {
    for act in acts {
        match act {
            Act::Drop(dim, pos, stack) => {
                let vel = [(rand::random::<f64>() - 0.5) * 0.1, 0.2, (rand::random::<f64>() - 0.5) * 0.1];
                manager.spawn_item_in(dim, stack, pos, vel, 10);
            }
            Act::Xp(dim, pos, xp) => {
                manager.spawn_xp_orbs_in(dim, pos, xp);
            }
            Act::Baby(spec) => {
                let BabySpec { dim, kind, pos, state } = *spec;
                let id = manager.spawn_mob_in(dim, kind, pos, false);
                manager.set_animal_state(id, |_, a| *a = state);
            }
            Act::Hurt(id, amount) => {
                manager.damage(id, amount);
            }
            Act::Block(dim, [x, y, z], state) => {
                if manager.world.set_block_sync_in(dim, x, y, z, state).is_ok() {
                    manager.players.broadcast_block_changes_in(dim, &[(x, y, z, state)], None);
                }
            }
            Act::HurtPlayer(player, amount, attacker, knockback) => {
                manager.players.send_command(
                    player,
                    PlayerCommand::Damage {
                        amount,
                        source: DamageSource::MobAttack,
                        attacker: Some(attacker),
                        knockback: vec![knockback],
                    },
                );
            }
            Act::Sound(dim, pos, sound, volume) => {
                let pitch = rand::Rng::gen_range(&mut rand::thread_rng(), 0.9..=1.1);
                sounds::play_at_in(&manager.players, dim, sound, sounds::SoundCategory::Neutral, pos, volume, pitch, None);
            }
        }
    }
}

/// Applies the inventory side of an animal interaction to `player`.
/// Returns the inventory slots that changed (for slot sync packets).
pub fn apply_interact_outcome(
    entities: &EntityManager,
    player: &mut crate::world::PlayerState,
    out: AnimalInteractOutcome,
) -> Vec<usize> {
    let mut changed = Vec::new();
    let creative = player.game_mode == 1;
    let selected = player.inventory.selected_index();
    if out.shrink > 0 && !creative {
        let slot = player.inventory.selected_slot_mut();
        slot.shrink(out.shrink);
        changed.push(selected);
    }
    if out.damage_tool > 0 && !creative {
        let slot = player.inventory.selected_slot_mut();
        if crate::enchant::damage_item(slot, out.damage_tool, &mut rand::thread_rng()) {
            *slot = ItemStack::EMPTY;
        }
        changed.push(selected);
    }
    let mut extra: Vec<ItemStack> = out.give;
    if let Some(item) = out.replace {
        extra.push(item);
    }
    for stack in extra {
        let (rest, slots) = player.inventory.insert(stack);
        changed.extend(slots);
        if !rest.is_empty() {
            entities.throw_item_in(
                player.dimension,
                player.x,
                player.y,
                player.z,
                player.yaw,
                player.pitch,
                rest,
            );
        }
    }
    changed.sort_unstable();
    changed.dedup();
    changed
}

impl EntityManager {
    /// Releases shoulder parrots of `player` back into the world (crouching).
    pub fn release_shoulder_parrots(&self, player: i32, owner: Uuid, dim: Dimension, pos: [f64; 3]) -> bool {
        let variants = {
            let mut rt = self.animal_lock();
            match rt.shoulders.remove(&player) {
                Some(slots) => slots,
                None => return false,
            }
        };
        let payload = animals::encode_shoulder_metadata(player, None, None);
        self.players
            .broadcast(Packet::new(play::SERVER_ENTITY_METADATA_ID, payload), None);
        for variant in variants.into_iter().flatten() {
            let id = self.spawn_mob_in(dim, MobKind::Parrot, [pos[0], pos[1] + 1.0, pos[2]], true);
            self.set_animal_state(id, |_, a| {
                a.variant = variant;
                a.tamed = true;
                a.owner = Some(owner);
            });
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{config::WorldConfig, players::JoinInfo};

    fn setup() -> (Arc<EntityManager>, Arc<PlayerRegistry>, std::path::PathBuf) {
        let path = std::env::temp_dir().join(format!("rustmc-animals-{}", rand::random::<u64>()));
        let world = Arc::new(
            World::open(WorldConfig { path: path.clone(), ..WorldConfig::default() }).unwrap(),
        );
        let players = Arc::new(PlayerRegistry::new());
        (EntityManager::new(players.clone(), world), players, path)
    }

    fn join(
        players: &PlayerRegistry,
        uuid: u128,
        pos: [f64; 3],
    ) -> (i32, tokio::sync::mpsc::UnboundedReceiver<Packet>) {
        let id = players.allocate_entity_id();
        let rx = players
            .join(JoinInfo {
                entity_id: id,
                uuid: Uuid::from_u128(uuid),
                username: "Rider".into(),
                properties: Vec::new(),
                game_mode: 0,
                x: pos[0],
                y: pos[1],
                z: pos[2],
                yaw: 0.0,
                pitch: 0.0,
            })
            .unwrap();
        (id, rx)
    }

    fn drain(rx: &mut tokio::sync::mpsc::UnboundedReceiver<Packet>) -> Vec<Packet> {
        let mut out = Vec::new();
        while let Ok(p) = rx.try_recv() {
            out.push(p);
        }
        out
    }

    fn ctx(player: i32, held: ItemStack) -> AnimalInteractCtx<'static> {
        AnimalInteractCtx {
            player,
            uuid: Uuid::from_u128(77),
            name: "Rider",
            pos: [0.5, 65.0, 0.5],
            dimension: Dimension::Overworld,
            sneaking: false,
            creative: false,
            held,
        }
    }

    #[test]
    fn two_loving_cows_breed_a_baby_and_xp() {
        let (entities, _players, _) = setup();
        let a = entities.spawn_mob(MobKind::Cow, [0.5, 65.0, 0.5], true);
        let b = entities.spawn_mob(MobKind::Cow, [1.5, 65.0, 0.5], true);
        for id in [a, b] {
            entities.set_animal_state(id, |_, s| s.love = animals::LOVE_TICKS);
        }
        for _ in 0..90 {
            entities.tick();
        }
        let list = entities.list();
        let cows: Vec<_> = list
            .iter()
            .filter(|e| matches!(&e.kind, EntityKind::Mob(m) if m.kind == MobKind::Cow))
            .collect();
        assert_eq!(cows.len(), 3, "two parents + one calf");
        let babies = [a, b]
            .iter()
            .map(|id| entities.animal_state(*id).unwrap())
            .collect::<Vec<_>>();
        for parent in &babies {
            assert!(parent.age > 0 && parent.age <= animals::BREED_COOLDOWN, "cooldown {}", parent.age);
            assert_eq!(parent.love, 0);
        }
        let calf = cows
            .iter()
            .find(|e| e.id != a && e.id != b)
            .map(|e| entities.animal_state(e.id).unwrap())
            .unwrap();
        assert!(calf.is_baby());
        assert!(list.iter().any(|e| matches!(e.kind, EntityKind::ExperienceOrb { .. })));
    }

    #[test]
    fn baby_becomes_adult_and_viewers_get_the_new_metadata() {
        let (entities, players, _) = setup();
        let (_pid, mut rx) = join(&players, 1, [0.5, 65.0, 0.5]);
        let cow = entities.spawn_mob(MobKind::Cow, [2.5, 65.0, 0.5], true);
        entities.set_animal_state(cow, |_, s| s.age = -3);
        entities.tick();
        drain(&mut rx);
        for _ in 0..4 {
            entities.tick();
        }
        assert_eq!(entities.animal_state(cow).unwrap().age, 0);
        let metas: Vec<Packet> = drain(&mut rx)
            .into_iter()
            .filter(|p| p.id == play::SERVER_ENTITY_METADATA_ID)
            .collect();
        assert!(
            metas.iter().any(|p| p.payload.windows(3).any(|w| w == [16, 8, 0])),
            "adult flag broadcast"
        );
    }

    #[test]
    fn feeding_wheat_starts_love_and_shrinks_item() {
        let (entities, players, _) = setup();
        let (pid, _rx) = join(&players, 1, [0.5, 65.0, 0.5]);
        let cow = entities.spawn_mob(MobKind::Cow, [1.5, 65.0, 0.5], true);
        let out = entities.animal_interact(&ctx(pid, ItemStack::new(animals::ITEM_WHEAT, 5)), cow);
        assert!(out.handled);
        assert_eq!(out.shrink, 1);
        assert_eq!(entities.animal_state(cow).unwrap().love, animals::LOVE_TICKS);
        // wrong food is ignored
        let out = entities.animal_interact(&ctx(pid, ItemStack::new(animals::ITEM_CARROT, 5)), cow);
        assert!(!out.handled);
        // a calf only grows
        let calf = entities.spawn_mob(MobKind::Cow, [1.5, 65.0, 1.5], true);
        entities.set_animal_state(calf, |_, s| s.age = animals::BABY_AGE);
        let out = entities.animal_interact(&ctx(pid, ItemStack::new(animals::ITEM_WHEAT, 5)), calf);
        assert!(out.handled);
        let state = entities.animal_state(calf).unwrap();
        assert_eq!(state.love, 0);
        assert_eq!(state.age, animals::BABY_AGE + 2400);
    }

    #[test]
    fn wolf_taming_sitting_and_collar() {
        let (entities, players, _) = setup();
        let (pid, _rx) = join(&players, 1, [0.5, 65.0, 0.5]);
        let wolf = entities.spawn_mob(MobKind::Wolf, [1.5, 65.0, 0.5], true);
        assert!(!entities.animal_state(wolf).unwrap().tamed);
        let mut tries = 0;
        while !entities.animal_state(wolf).unwrap().tamed {
            let out = entities.animal_interact(&ctx(pid, ItemStack::new(animals::ITEM_BONE, 64)), wolf);
            assert!(out.handled && out.shrink == 1);
            tries += 1;
            assert!(tries < 100);
        }
        let s = entities.animal_state(wolf).unwrap();
        assert_eq!(s.owner, Some(Uuid::from_u128(77)));
        assert!(s.sitting);
        assert_eq!(entities.get(wolf).unwrap().health, animals::WOLF_HEALTH_TAMED);
        // empty hand toggles sitting
        entities.animal_interact(&ctx(pid, ItemStack::EMPTY), wolf);
        assert!(!entities.animal_state(wolf).unwrap().sitting);
        // red dye is colour 14 -> blue dye (11) changes the collar
        let out = entities.animal_interact(&ctx(pid, ItemStack::new(animals::ITEM_DYE_FIRST + 11, 3)), wolf);
        assert_eq!(out.shrink, 1);
        assert_eq!(entities.animal_state(wolf).unwrap().collar, 11);
        // only the owner can command it
        let mut other = ctx(pid, ItemStack::EMPTY);
        other.uuid = Uuid::from_u128(99);
        assert!(!entities.animal_interact(&other, wolf).handled);
    }

    #[test]
    fn sheep_shearing_dyeing_and_cow_milking() {
        let (entities, players, _) = setup();
        let (pid, _rx) = join(&players, 1, [0.5, 65.0, 0.5]);
        let sheep = entities.spawn_mob(MobKind::Sheep, [1.5, 65.0, 0.5], true);
        entities.set_animal_state(sheep, |_, s| s.variant = 0);
        let dye = entities.animal_interact(&ctx(pid, ItemStack::new(animals::ITEM_DYE_FIRST + 14, 2)), sheep);
        assert_eq!(dye.shrink, 1);
        assert_eq!(entities.animal_state(sheep).unwrap().variant, 14);
        let shear = entities.animal_interact(&ctx(pid, ItemStack::new(animals::ITEM_SHEARS, 1)), sheep);
        assert!(shear.handled);
        assert_eq!(shear.damage_tool, 1);
        assert!(entities.animal_state(sheep).unwrap().sheared);
        let wool: Vec<_> = entities
            .list()
            .into_iter()
            .filter_map(|e| match e.kind {
                EntityKind::Item { stack, .. } => Some(stack),
                _ => None,
            })
            .collect();
        assert_eq!(wool.len(), 1);
        assert_eq!(wool[0].item_id, animals::ITEM_WHITE_WOOL + 14);
        // already sheared
        assert!(!entities.animal_interact(&ctx(pid, ItemStack::new(animals::ITEM_SHEARS, 1)), sheep).handled);
        // sheared sheep cannot be dyed
        assert!(!entities.animal_interact(&ctx(pid, ItemStack::new(animals::ITEM_DYE_FIRST + 1, 1)), sheep).handled);

        let cow = entities.spawn_mob(MobKind::Cow, [1.5, 65.0, 1.5], true);
        let milk = entities.animal_interact(&ctx(pid, ItemStack::new(animals::ITEM_BUCKET, 1)), cow);
        assert_eq!(milk.replace, Some(ItemStack::new(animals::ITEM_MILK_BUCKET, 1)));
        assert_eq!(milk.shrink, 1);
        entities.set_animal_state(cow, |_, s| s.age = animals::BABY_AGE);
        assert!(!entities.animal_interact(&ctx(pid, ItemStack::new(animals::ITEM_BUCKET, 1)), cow).handled);
    }

    #[test]
    fn lead_attaches_with_set_entity_link_and_snaps_beyond_ten_blocks() {
        let (entities, players, _) = setup();
        let (pid, mut rx) = join(&players, 1, [0.5, 65.0, 0.5]);
        let cow = entities.spawn_mob(MobKind::Cow, [2.5, 65.0, 0.5], true);
        entities.tick();
        drain(&mut rx);
        let out = entities.animal_interact(&ctx(pid, ItemStack::new(animals::ITEM_LEAD, 3)), cow);
        assert_eq!(out.shrink, 1);
        assert_eq!(entities.leash_holder(cow), Some(pid));
        let link = drain(&mut rx)
            .into_iter()
            .find(|p| p.id == animals::SERVER_SET_ENTITY_LINK_ID)
            .expect("Set Entity Link sent");
        assert_eq!(link.payload, animals::encode_set_entity_link(cow, pid));
        // 8 blocks away: pulled but not broken
        players.update_transform(pid, 8.5, 65.0, 0.5, 0.0, 0.0, true);
        entities.tick();
        assert_eq!(entities.leash_holder(cow), Some(pid));
        // 11+ blocks: snaps, lead drops as an item
        players.update_transform(pid, 40.5, 65.0, 0.5, 0.0, 0.0, true);
        entities.tick();
        assert_eq!(entities.leash_holder(cow), None);
        let unlink = drain(&mut rx)
            .into_iter()
            .any(|p| p.id == animals::SERVER_SET_ENTITY_LINK_ID && p.payload == animals::encode_set_entity_link(cow, 0));
        assert!(unlink || entities.viewers_of(cow).is_empty());
        let lead = entities
            .list()
            .into_iter()
            .any(|e| matches!(e.kind, EntityKind::Item { stack, .. } if stack.item_id == animals::ITEM_LEAD));
        assert!(lead, "lead item dropped");
    }

    #[test]
    fn saddled_pig_is_ridden_with_set_passengers_and_move_vehicle() {
        let (entities, players, _) = setup();
        let (pid, mut rx) = join(&players, 1, [0.5, 65.0, 0.5]);
        let pig = entities.spawn_mob(MobKind::Pig, [1.5, 65.0, 0.5], true);
        entities.tick();
        drain(&mut rx);
        // not rideable without a saddle
        assert!(!entities.animal_interact(&ctx(pid, ItemStack::EMPTY), pig).handled);
        assert!(entities.rider_mount(pid).is_none());
        let saddle = entities.animal_interact(&ctx(pid, ItemStack::new(animals::ITEM_SADDLE, 1)), pig);
        assert_eq!(saddle.shrink, 1);
        let gear = drain(&mut rx);
        assert!(gear.iter().any(|p| p.id == animals::SERVER_SET_EQUIPMENT_ID));
        let out = entities.animal_interact(&ctx(pid, ItemStack::EMPTY), pig);
        assert!(out.handled);
        assert_eq!(entities.rider_mount(pid), Some(pig));
        let passengers = drain(&mut rx)
            .into_iter()
            .find(|p| p.id == animals::SERVER_SET_PASSENGERS_ID)
            .expect("Set Passengers");
        assert_eq!(passengers.payload, animals::encode_set_passengers(pig, &[pid]));
        // the rider's client reports the pig's new position
        let pos = entities.mount_move(pid, [4.5, 65.0, 2.5], 90.0, 0.0, true).unwrap();
        assert_eq!(pos, [4.5, 65.0, 2.5]);
        entities.tick();
        assert_eq!(entities.get(pig).unwrap().pos[0], 4.5, "ridden mob is not moved by its own AI");
        // implausible jumps are clamped
        assert_eq!(entities.mount_move(pid, [500.0, 65.0, 2.5], 0.0, 0.0, true).unwrap()[0], 4.5);
        // shift dismounts
        assert_eq!(entities.dismount(pid), Some([4.5, 65.0, 2.5]));
        assert!(entities.rider_mount(pid).is_none());
        let empty = drain(&mut rx)
            .into_iter()
            .any(|p| p.id == animals::SERVER_SET_PASSENGERS_ID && p.payload == animals::encode_set_passengers(pig, &[]));
        assert!(empty);
    }

    #[test]
    fn carrot_on_a_stick_boosts_a_ridden_pig() {
        let (entities, players, _) = setup();
        let (pid, _rx) = join(&players, 1, [0.5, 65.0, 0.5]);
        let pig = entities.spawn_mob(MobKind::Pig, [1.5, 65.0, 0.5], true);
        entities.set_animal_state(pig, |_, s| s.saddled = true);
        entities.animal_interact(&ctx(pid, ItemStack::EMPTY), pig);
        assert_eq!(entities.try_boost(pid, animals::ITEM_WARPED_FUNGUS_ON_A_STICK), None);
        assert_eq!(entities.try_boost(pid, animals::ITEM_CARROT_ON_A_STICK), Some(7));
        let s = entities.animal_state(pig).unwrap();
        assert!((140..=980).contains(&s.boost_total));
        assert_eq!(entities.try_boost(pid, animals::ITEM_CARROT_ON_A_STICK), None, "already boosting");
    }

    #[test]
    fn horses_tame_by_riding_and_accept_armor_and_chests() {
        let (entities, players, _) = setup();
        let (pid, _rx) = join(&players, 1, [0.5, 65.0, 0.5]);
        let horse = entities.spawn_mob(MobKind::Horse, [1.5, 65.0, 0.5], true);
        let mut tries = 0;
        while entities.rider_mount(pid).is_none() {
            entities.animal_interact(&ctx(pid, ItemStack::EMPTY), horse);
            tries += 1;
            assert!(tries < 40);
        }
        assert!(entities.animal_state(horse).unwrap().tamed);
        entities.dismount(pid);
        let out = entities.animal_interact(&ctx(pid, ItemStack::new(animals::HORSE_ARMOR_ITEMS[3], 1)), horse);
        assert_eq!(out.shrink, 1);
        assert_eq!(entities.animal_state(horse).unwrap().armor, animals::HORSE_ARMOR_ITEMS[3]);
        let donkey = entities.spawn_mob(MobKind::Donkey, [2.5, 65.0, 0.5], true);
        entities.set_animal_state(donkey, |_, s| s.tamed = true);
        let out = entities.animal_interact(&ctx(pid, ItemStack::new(animals::ITEM_CHEST, 1)), donkey);
        assert_eq!(out.shrink, 1);
        assert!(entities.animal_state(donkey).unwrap().chest);
        // llamas cannot be ridden
        let llama = entities.spawn_mob(MobKind::Llama, [3.5, 65.0, 0.5], true);
        entities.animal_interact(&ctx(pid, ItemStack::EMPTY), llama);
        assert!(entities.rider_mount(pid).is_none());
    }

    #[test]
    fn animals_follow_players_holding_their_food() {
        let (entities, players, _) = setup();
        let (pid, _rx) = join(&players, 1, [0.5, 65.0, 0.5]);
        let cow = entities.spawn_mob(MobKind::Cow, [6.5, 65.0, 0.5], true);
        entities.tick();
        assert!(entities.animal_state(cow).unwrap().nav.target.is_none());
        entities.note_held_item(pid, animals::ITEM_WHEAT);
        entities.tick();
        let nav = entities.animal_state(cow).unwrap().nav;
        assert_eq!(nav.target.map(|t| t[0]), Some(0.5));
        let before = entities.get(cow).unwrap().pos[0];
        for _ in 0..10 {
            entities.tick();
        }
        assert!(entities.get(cow).unwrap().pos[0] < before, "cow walks towards the wheat holder");
        entities.note_held_item(pid, 0);
        entities.tick();
        assert!(entities.animal_state(cow).unwrap().nav.target.is_none());
    }

    #[test]
    fn tamed_wolf_teleports_to_a_distant_owner_and_chickens_lay_eggs() {
        let (entities, players, _) = setup();
        let (pid, _rx) = join(&players, 1, [0.5, 65.0, 0.5]);
        let wolf = entities.spawn_mob(MobKind::Wolf, [30.5, 65.0, 0.5], true);
        entities.set_animal_state(wolf, |_, s| {
            s.tamed = true;
            s.owner = Some(Uuid::from_u128(1));
            s.sitting = false;
        });
        entities.tick();
        let pos = entities.get(wolf).unwrap().pos;
        assert!((pos[0] - 1.5).abs() < 1.0, "teleported next to the owner: {pos:?}");
        let _ = pid;
        let hen = entities.spawn_mob(MobKind::Chicken, [3.5, 65.0, 3.5], true);
        entities.set_animal_state(hen, |_, s| s.egg_timer = 2);
        for _ in 0..3 {
            entities.tick();
        }
        assert!(entities.list().into_iter().any(
            |e| matches!(e.kind, EntityKind::Item { stack, .. } if stack.item_id == animals::ITEM_EGG)
        ));
        assert!(entities.animal_state(hen).unwrap().egg_timer >= 6000);
    }

    #[test]
    fn failed_animal_save_keeps_previous_entity_snapshot() {
        let (entities, _, path) = setup();
        entities.save().unwrap();
        let previous = std::fs::read(path.join("entities.bin")).unwrap();
        entities.spawn_mob(MobKind::Wolf, [1.5, 65.0, 0.5], true);
        std::fs::create_dir(path.join("animals.tmp")).unwrap();
        assert!(entities.save().is_err());
        assert_eq!(std::fs::read(path.join("entities.bin")).unwrap(), previous);
    }

    #[test]
    fn animal_state_persists_across_save_and_reload() {
        let (entities, players, path) = setup();
        let wolf = entities.spawn_mob(MobKind::Wolf, [1.5, 65.0, 0.5], true);
        entities.set_animal_state(wolf, |_, s| {
            s.tamed = true;
            s.owner = Some(Uuid::from_u128(5));
            s.collar = 3;
            s.age = -1234;
        });
        let sheep = entities.spawn_mob(MobKind::Sheep, [3.5, 65.0, 0.5], true);
        entities.set_animal_state(sheep, |_, s| {
            s.variant = 11;
            s.sheared = true;
        });
        entities.save().unwrap();
        let world = Arc::new(World::open(WorldConfig { path, ..WorldConfig::default() }).unwrap());
        let reloaded = EntityManager::new(players, world);
        let list = reloaded.list();
        let find = |kind: MobKind| {
            list.iter()
                .find(|e| matches!(&e.kind, EntityKind::Mob(m) if m.kind == kind))
                .map(|e| reloaded.animal_state(e.id).unwrap())
                .unwrap()
        };
        let w = find(MobKind::Wolf);
        assert!(w.tamed);
        assert_eq!(w.owner, Some(Uuid::from_u128(5)));
        assert_eq!((w.collar, w.age), (3, -1234));
        let s = find(MobKind::Sheep);
        assert_eq!((s.variant, s.sheared), (11, true));
    }

    #[test]
    fn spawn_packets_carry_baby_variant_gear_and_leash() {
        let (entities, players, _) = setup();
        let cow = entities.spawn_mob(MobKind::Cow, [3.5, 65.0, 0.5], true);
        entities.set_animal_state(cow, |_, s| {
            s.age = animals::BABY_AGE;
            s.variant = animals::VARIANT_COLD;
        });
        let (_pid, mut rx) = join(&players, 1, [0.5, 65.0, 0.5]);
        entities.tick();
        let meta = drain(&mut rx)
            .into_iter()
            .find(|p| p.id == play::SERVER_ENTITY_METADATA_ID && p.payload.windows(3).any(|w| w == [16, 8, 1]))
            .expect("spawn metadata with baby flag");
        assert!(meta.payload.windows(3).any(|w| w == [17, 22, 0]), "cold cow variant (serializer 22)");
    }
}
