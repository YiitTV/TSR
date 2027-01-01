//! Item use and block interaction: doors, trapdoors, gates, levers, buttons,
//! eating, buckets and the serverbound abilities packet.
//!
//! Packet ids (protocol.json, play.toServer, 1.21.11):
//! * `0x27` abilities: `flags: i8` (bit 1 = flying)
//! * `0x40` use_item: `hand: varint, sequence: varint, yaw: f32, pitch: f32`
//! * `0x28` block_dig with status 5 = release use item (cancels eating)
//! Clientbound `0x22` entity_status with status 9 = item use finished.

use std::sync::Arc;

use mc_protocol::codec::{CodecError, PacketReader};

use crate::{
    blocks,
    inventory::ItemStack,
    players::PlayerRegistry,
    spawn_protection::SpawnProtection,
    world::{Dimension, PlayerState, World, WorldError},
};

pub const CLIENT_ABILITIES_ID: i32 = 0x27;
pub const CLIENT_USE_ITEM_ID: i32 = 0x40;
/// `block_dig` status for "release use item".
pub const DIG_STATUS_RELEASE_USE_ITEM: i32 = 5;
/// Entity Event status: item use finished (eating).
pub const ENTITY_STATUS_USE_FINISHED: i8 = 9;

pub const BUCKET: u32 = 1012;
pub const WATER_BUCKET: u32 = 1013;
pub const LAVA_BUCKET: u32 = 1014;
const BOWL: u32 = 892;

/// Decodes the serverbound abilities packet, returning whether the client is flying.
pub fn decode_abilities(payload: &[u8]) -> Result<bool, CodecError> {
    let mut reader = PacketReader::new(payload);
    let flags = reader.read_i8()?;
    reader.finish()?;
    Ok(flags & 0x02 != 0)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UseItem {
    pub hand: i32,
    pub sequence: i32,
    pub yaw: f32,
    pub pitch: f32,
}

impl UseItem {
    pub fn decode(payload: &[u8]) -> Result<Self, CodecError> {
        let mut reader = PacketReader::new(payload);
        let hand = reader.read_varint()?;
        let sequence = reader.read_varint()?;
        let yaw = reader.read_f32()?;
        let pitch = reader.read_f32()?;
        reader.finish()?;
        if !(0..=1).contains(&hand) || !yaw.is_finite() || !pitch.is_finite() {
            return Err(CodecError::InvalidValue("invalid use item packet"));
        }
        Ok(Self { hand, sequence, yaw, pitch })
    }
}

// ---------------------------------------------------------------- blocks

/// Result of right-clicking a block: block changes as `(dy, new_state)` relative
/// to the clicked block, and the delay after which a button releases.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UsePlan {
    pub changes: Vec<(i32, u32)>,
    pub release_after_ticks: Option<u32>,
}

/// Decides what right-clicking `state` does. `at(dy)` reads the block `dy` above the clicked one.
pub fn plan_use(state: u32, at: &dyn Fn(i32) -> u32) -> Option<UsePlan> {
    let block = blocks::by_state(state)?;
    let name = block.name;
    if name == "repeater" {
        let delay: u32 = block.prop_value(state, "delay")?.parse().ok()?;
        let next = (delay % 4 + 1).to_string();
        return Some(UsePlan { changes: vec![(0, block.with_prop(state, "delay", &next))], release_after_ticks: None });
    }
    if name == "comparator" {
        let subtract = block.prop_value(state, "mode")? == "subtract";
        let new = block.with_prop(state, "mode", if subtract { "compare" } else { "subtract" });
        return Some(UsePlan { changes: vec![(0, new)], release_after_ticks: None });
    }
    if name.starts_with("iron_") {
        return None; // needs redstone
    }
    if name == "lever" {
        let powered = block.prop_value(state, "powered")? == "true";
        let new = block.with_prop(state, "powered", if powered { "false" } else { "true" });
        return Some(UsePlan { changes: vec![(0, new)], release_after_ticks: None });
    }
    if name.ends_with("_button") {
        if block.prop_value(state, "powered")? == "true" {
            return None;
        }
        let ticks = if name.starts_with("stone") || name.starts_with("polished_blackstone") {
            20
        } else {
            30
        };
        return Some(UsePlan {
            changes: vec![(0, block.with_prop(state, "powered", "true"))],
            release_after_ticks: Some(ticks),
        });
    }
    let toggles_open = name.ends_with("_trapdoor") || name.ends_with("_fence_gate") || name.ends_with("_door");
    if toggles_open {
        let open = block.prop_value(state, "open")? == "true";
        let value = if open { "false" } else { "true" };
        let mut changes = vec![(0, block.with_prop(state, "open", value))];
        if name.ends_with("_door") {
            let dy = if block.prop_value(state, "half")? == "lower" { 1 } else { -1 };
            let other = at(dy);
            if blocks::by_state(other).is_some_and(|b| b.name == name) {
                changes.push((dy, block.with_prop(other, "open", value)));
            }
        }
        return Some(UsePlan { changes, release_after_ticks: None });
    }
    None
}

/// Applies a right-click on the block at `(x, y, z)` in the Overworld.
#[allow(dead_code)]
pub async fn use_block(
    world: &Arc<World>,
    x: i32,
    y: i32,
    z: i32,
) -> Result<(Vec<(i32, i32, i32, u32)>, Option<u32>), WorldError> {
    use_block_in(world, Dimension::Overworld, x, y, z).await
}

/// Applies a right-click on the block at `(x, y, z)` in `dim`.
pub async fn use_block_in(
    world: &Arc<World>,
    dim: Dimension,
    x: i32,
    y: i32,
    z: i32,
) -> Result<(Vec<(i32, i32, i32, u32)>, Option<u32>), WorldError> {
    let state = world.block_state_in(dim, x, y, z).await?;
    let (above, below) = if blocks::by_state(state).is_some_and(|b| b.name.ends_with("_door")) {
        (
            world.block_state_in(dim, x, y + 1, z).await?,
            world.block_state_in(dim, x, y - 1, z).await?,
        )
    } else {
        (0, 0)
    };
    let at = |dy: i32| if dy > 0 { above } else { below };
    let Some(plan) = plan_use(state, &at) else {
        return Ok((Vec::new(), None));
    };
    let mut changed = Vec::new();
    for (dy, new_state) in plan.changes {
        world.set_block_in(dim, x, y + dy, z, new_state).await?;
        changed.push((x, y + dy, z, new_state));
    }
    Ok((changed, plan.release_after_ticks))
}

/// Releases a pressed button after `ticks` game ticks and tells players in `dim`.
#[allow(clippy::too_many_arguments)]
pub fn schedule_button_release_in(
    world: Arc<World>,
    players: Arc<PlayerRegistry>,
    dim: Dimension,
    x: i32,
    y: i32,
    z: i32,
    ticks: u32,
) {
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(u64::from(ticks) * 50)).await;
        let Ok(state) = world.block_state_in(dim, x, y, z).await else { return };
        let Some(block) = blocks::by_state(state) else { return };
        if !block.name.ends_with("_button") || block.prop_value(state, "powered") != Some("true") {
            return;
        }
        let released = block.with_prop(state, "powered", "false");
        if world.set_block_in(dim, x, y, z, released).await.is_ok() {
            players.broadcast_block_change_in(dim, x, y, z, released, None);
            let sound = if block.name.starts_with("stone") || block.name.starts_with("polished_blackstone") {
                "minecraft:block.stone_button.click_off"
            } else {
                "minecraft:block.wooden_button.click_off"
            };
            crate::sounds::play_at_in(
                &players,
                dim,
                sound,
                crate::sounds::SoundCategory::Blocks,
                [f64::from(x) + 0.5, f64::from(y) + 0.5, f64::from(z) + 0.5],
                0.3,
                0.5,
                None,
            );
        }
    });
}

/// Releases a pressed button after `ticks` game ticks in the Overworld.
#[allow(dead_code)]
pub fn schedule_button_release(
    world: Arc<World>,
    players: Arc<PlayerRegistry>,
    x: i32,
    y: i32,
    z: i32,
    ticks: u32,
) {
    schedule_button_release_in(world, players, Dimension::Overworld, x, y, z, ticks);
}

// ---------------------------------------------------------------- food

#[derive(Clone, Copy, Debug)]
pub struct Food {
    pub item: u32,
    pub nutrition: i32,
    pub saturation: f32,
    pub always_edible: bool,
    pub eat_ticks: u32,
    /// Item left behind after eating (bowl for soups).
    pub remainder: u32,
}

const fn food(item: u32, nutrition: i32, saturation: f32) -> Food {
    Food { item, nutrition, saturation, always_edible: false, eat_ticks: 32, remainder: 0 }
}

/// Vanilla 1.21.11 food values (item ids from minecraft-data items.json).
pub static FOODS: &[Food] = &[
    food(893, 4, 2.4),   // apple
    food(1229, 5, 6.0),  // baked_potato
    food(1287, 1, 1.2),  // beetroot
    Food { remainder: BOWL, ..food(1289, 6, 7.2) }, // beetroot_soup
    food(953, 5, 6.0),   // bread
    food(1227, 3, 3.6),  // carrot
    Food { always_edible: true, ..food(1283, 4, 2.4) }, // chorus_fruit
    food(1113, 6, 7.2),  // cooked_chicken
    food(1061, 5, 6.0),  // cooked_cod
    food(1265, 6, 9.6),  // cooked_mutton
    food(984, 8, 12.8),  // cooked_porkchop
    food(1250, 5, 6.0),  // cooked_rabbit
    food(1062, 6, 9.6),  // cooked_salmon
    food(1111, 8, 12.8), // cooked_beef
    food(1102, 2, 0.4),  // cookie
    Food { eat_ticks: 16, ..food(1107, 1, 0.6) }, // dried_kelp
    Food { always_edible: true, ..food(987, 4, 9.6) }, // enchanted_golden_apple
    Food { always_edible: true, ..food(986, 4, 9.6) }, // golden_apple
    food(1232, 6, 14.4), // golden_carrot
    food(1374, 2, 0.4),  // glow_berries
    food(1106, 2, 1.2),  // melon_slice
    Food { remainder: BOWL, ..food(947, 6, 7.2) }, // mushroom_stew
    food(1230, 2, 1.2),  // poisonous_potato
    food(1228, 1, 0.6),  // potato
    food(1060, 1, 0.2),  // pufferfish
    food(1241, 8, 4.8),  // pumpkin_pie
    Food { remainder: BOWL, ..food(1251, 10, 12.0) }, // rabbit_stew
    food(1110, 3, 1.8),  // beef
    food(1112, 2, 1.2),  // chicken
    food(1057, 2, 0.4),  // cod
    food(1264, 2, 1.2),  // mutton
    food(983, 3, 1.8),   // porkchop
    food(1249, 3, 1.8),  // rabbit
    food(1058, 2, 0.4),  // salmon
    food(1114, 4, 0.8),  // rotten_flesh
    food(1122, 2, 3.2),  // spider_eye
    food(1373, 2, 0.4),  // sweet_berries
    food(1059, 1, 0.2),  // tropical_fish
    Food { always_edible: true, remainder: BUCKET, ..food(1018, 0, 0.0) }, // milk_bucket
    Food { eat_ticks: 40, remainder: crate::brewing::GLASS_BOTTLE, ..food(1381, 6, 1.2) }, // honey_bottle
];

pub fn food_for(item: u32) -> Option<&'static Food> {
    FOODS.iter().find(|f| f.item == item)
}

/// Applies the nutrition of a finished meal.
pub fn apply_food(state: &mut PlayerState, food: &Food) {
    state.food = (state.food + food.nutrition).min(20);
    state.saturation = (state.saturation + food.saturation).min(state.food as f32);
}

#[derive(Clone, Copy, Debug)]
enum ActiveUse {
    Eating {
        slot: usize,
        item: u32,
        ticks_left: u32,
    },
    Bow {
        slot: usize,
        ticks: u32,
    },
    /// Drinking a potion (32 ticks, see `brewing`).
    Drinking {
        slot: usize,
        ticks_left: u32,
    },
}

/// Result of releasing a charged bow.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BowRelease {
    pub power: f32,
    pub critical: bool,
    /// Inventory slot whose arrow stack shrank in survival/adventure (`None` in creative).
    pub consumed_slot: Option<usize>,
}

/// Per-connection item use state.
#[derive(Debug, Default)]
pub struct Interaction {
    active: Option<ActiveUse>,
    pub flying: bool,
    /// Potion id of a potion that was just finished (taken by the connection
    /// to apply its effects).
    drunk: Option<u8>,
    /// Item id of a meal that was just finished (taken by the connection to
    /// apply golden apple / milk / honey effects).
    eaten: Option<u32>,
}

impl Interaction {
    #[allow(dead_code)]
    pub fn is_eating(&self) -> bool {
        matches!(self.active, Some(ActiveUse::Eating { .. }))
    }

    #[allow(dead_code)]
    pub fn is_drawing_bow(&self) -> bool {
        matches!(self.active, Some(ActiveUse::Bow { .. }))
    }

    #[allow(dead_code)]
    pub fn cancel_eating(&mut self) {
        self.active = None;
    }

    pub fn cancel_use(&mut self) {
        self.active = None;
    }

    /// The potion drunk since the last call, if any.
    pub fn take_eaten(&mut self) -> Option<u32> {
        self.eaten.take()
    }

    pub fn take_drunk(&mut self) -> Option<u8> {
        self.drunk.take()
    }

    /// Starts eating the held item when it is food the player can eat now.
    pub fn start_eating(&mut self, state: &PlayerState) -> bool {
        if self.active.is_some() || state.health <= 0.0 {
            return false;
        }
        let stack = state.inventory.selected_slot();
        if stack.item_id == crate::brewing::POTION && !stack.is_empty() {
            self.active = Some(ActiveUse::Drinking {
                slot: state.inventory.selected_index(),
                ticks_left: 32,
            });
            return true;
        }
        let Some(food) = food_for(stack.item_id).filter(|_| !stack.is_empty()) else {
            return false;
        };
        let hungry = state.food < 20 || state.game_mode == 1;
        if !(hungry || food.always_edible) {
            return false;
        }
        self.active = Some(ActiveUse::Eating {
            slot: state.inventory.selected_index(),
            item: stack.item_id,
            ticks_left: food.eat_ticks,
        });
        true
    }

    /// Starts drawing a bow when the player holds one and has arrows (or is in creative).
    pub fn start_bow(&mut self, state: &PlayerState) -> bool {
        if self.active.is_some() || state.health <= 0.0 {
            return false;
        }
        let stack = state.inventory.selected_slot();
        if stack.is_empty() || stack.item_id != crate::projectiles::ITEM_BOW {
            return false;
        }
        let creative = state.game_mode == 1;
        if !creative && crate::projectiles::find_arrow_slot(&state.inventory).is_none() {
            return false;
        }
        self.active = Some(ActiveUse::Bow {
            slot: state.inventory.selected_index(),
            ticks: 0,
        });
        true
    }

    /// Handles `block_dig` status 5 (release use item): cancels eating, or
    /// releases a charged bow if drawn past the minimum power threshold.
    pub fn release_use(&mut self, state: &mut PlayerState) -> Option<BowRelease> {
        let active = self.active.take()?;
        let ActiveUse::Bow { slot, ticks } = active else {
            return None;
        };
        let stack = state.inventory.slots[slot];
        if state.inventory.selected_index() != slot
            || stack.is_empty()
            || stack.item_id != crate::projectiles::ITEM_BOW
            || state.health <= 0.0
        {
            return None;
        }
        let power = crate::projectiles::bow_power(ticks);
        if power < crate::projectiles::BOW_MIN_POWER {
            return None;
        }
        let creative = state.game_mode == 1 || crate::enchant::has_infinity(&stack);
        let consumed_slot = crate::projectiles::consume_arrow(&mut state.inventory, creative).ok()?;
        Some(BowRelease {
            power,
            critical: power >= 1.0,
            consumed_slot,
        })
    }

    /// Advances active item use by one game tick. Returns the inventory slot
    /// that changed when a meal was completed (food applied, one item consumed).
    pub fn tick(&mut self, state: &mut PlayerState) -> Option<usize> {
        match self.active.as_mut()? {
            ActiveUse::Eating { slot, item, ticks_left } => {
                let slot = *slot;
                let item = *item;
                let stack = state.inventory.slots[slot];
                if state.inventory.selected_index() != slot
                    || stack.item_id != item
                    || stack.is_empty()
                    || state.health <= 0.0
                {
                    self.active = None;
                    return None;
                }
                *ticks_left = ticks_left.saturating_sub(1);
                if *ticks_left > 0 {
                    return None;
                }
                self.active = None;
                let food = food_for(stack.item_id)?;
                apply_food(state, food);
                self.eaten = Some(food.item);
                if state.game_mode != 1 {
                    let slot_stack = &mut state.inventory.slots[slot];
                    slot_stack.shrink(1);
                    if food.remainder != 0 {
                        if slot_stack.is_empty() {
                            *slot_stack = ItemStack::new(food.remainder, 1);
                        } else {
                            state.inventory.add(food.remainder, 1);
                        }
                    }
                }
                Some(slot)
            }
            ActiveUse::Drinking { slot, ticks_left } => {
                let slot = *slot;
                let stack = state.inventory.slots[slot];
                if state.inventory.selected_index() != slot
                    || stack.item_id != crate::brewing::POTION
                    || stack.is_empty()
                    || state.health <= 0.0
                {
                    self.active = None;
                    return None;
                }
                *ticks_left = ticks_left.saturating_sub(1);
                if *ticks_left > 0 {
                    return None;
                }
                self.active = None;
                self.drunk = stack.potion();
                if state.game_mode != 1 {
                    let slot_stack = &mut state.inventory.slots[slot];
                    slot_stack.shrink(1);
                    if slot_stack.is_empty() {
                        *slot_stack = ItemStack::new(crate::brewing::GLASS_BOTTLE, 1);
                    } else {
                        state.inventory.add(crate::brewing::GLASS_BOTTLE, 1);
                    }
                }
                Some(slot)
            }
            ActiveUse::Bow { slot, ticks } => {
                let slot = *slot;
                let stack = state.inventory.slots[slot];
                if state.inventory.selected_index() != slot
                    || stack.item_id != crate::projectiles::ITEM_BOW
                    || stack.is_empty()
                    || state.health <= 0.0
                {
                    self.active = None;
                    return None;
                }
                *ticks = ticks.saturating_add(1);
                None
            }
        }
    }
}

// ---------------------------------------------------------------- buckets

/// Right-click with a glass bottle: filling it from a water source gives a
/// water bottle (`minecraft:potion` with `minecraft:water`). Returns the
/// inventory slots that changed.
pub async fn use_glass_bottle_in(
    world: &Arc<World>,
    dim: Dimension,
    player: &mut PlayerState,
    yaw: f32,
    pitch: f32,
    protection: SpawnProtection,
) -> Result<Option<Vec<usize>>, WorldError> {
    let held = player.inventory.selected_slot();
    if held.is_empty() || held.item_id != crate::brewing::GLASS_BOTTLE {
        return Ok(None);
    }
    let Some((hit, _)) = raycast(world, dim, player, yaw, pitch, true).await? else {
        return Ok(None);
    };
    if world.block_state_in(dim, hit.0, hit.1, hit.2).await? != blocks::WATER {
        return Ok(None);
    }
    let slot = player.inventory.selected_index();
    if protection.contains(hit) {
        return Ok(Some(vec![slot]));
    }
    let water = crate::brewing::potion_stack(crate::brewing::POTION, crate::brewing::id::WATER);
    if player.game_mode == 1 {
        return Ok(Some(player.inventory.insert(water).1));
    }
    let slot_stack = &mut player.inventory.slots[slot];
    slot_stack.shrink(1);
    if slot_stack.is_empty() {
        *slot_stack = water;
        return Ok(Some(vec![slot]));
    }
    let (_, mut changed) = player.inventory.insert(water);
    changed.push(slot);
    Ok(Some(changed))
}

/// Blocks hit by the player's look ray, from the eye. Returns `(hit, previous)` cells.
async fn raycast(
    world: &Arc<World>,
    dim: Dimension,
    state: &PlayerState,
    yaw: f32,
    pitch: f32,
    through_fluid: bool,
) -> Result<Option<((i32, i32, i32), (i32, i32, i32))>, WorldError> {
    let (yr, pr) = (f64::from(yaw).to_radians(), f64::from(pitch).to_radians());
    let dir = (-yr.sin() * pr.cos(), -pr.sin(), yr.cos() * pr.cos());
    let eye = (state.x, state.y + 1.62, state.z);
    let mut previous = (eye.0.floor() as i32, eye.1.floor() as i32, eye.2.floor() as i32);
    let mut distance = 0.0;
    while distance <= 5.0 {
        distance += 0.05;
        let cell = (
            (eye.0 + dir.0 * distance).floor() as i32,
            (eye.1 + dir.1 * distance).floor() as i32,
            (eye.2 + dir.2 * distance).floor() as i32,
        );
        if cell == previous {
            continue;
        }
        if !(dim.min_y()..dim.max_y()).contains(&cell.1) {
            previous = cell;
            continue;
        }
        let s = world.block_state_in(dim, cell.0, cell.1, cell.2).await?;
        let passable = s == blocks::AIR
            || (blocks::is_replaceable(s) && !(through_fluid && is_source(s)));
        if !passable {
            return Ok(Some((cell, previous)));
        }
        previous = cell;
    }
    Ok(None)
}

fn is_source(state: u32) -> bool {
    state == blocks::WATER || state == blocks::LAVA
}

/// Outcome of right-clicking with a bucket.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BucketOutcome {
    pub changed: Option<(i32, i32, i32, u32)>,
    pub slot: usize,
    /// Set when a water bucket evaporated in the Nether.
    pub evaporated_at: Option<(i32, i32, i32)>,
    pub denied_at: Option<(i32, i32, i32)>,
}

/// Right-click with a bucket in the Overworld.
#[allow(dead_code)]
pub async fn use_bucket(
    world: &Arc<World>,
    player: &mut PlayerState,
    yaw: f32,
    pitch: f32,
) -> Result<Option<((i32, i32, i32, u32), usize)>, WorldError> {
    let Some(outcome) =
        use_bucket_in(world, Dimension::Overworld, player, yaw, pitch, SpawnProtection::default()).await?
    else {
        return Ok(None);
    };
    Ok(outcome.changed.map(|c| (c, outcome.slot)))
}

/// Right-click with a bucket in `dim`: picks up or places a fluid source.
/// Water buckets evaporate in the Nether without placing water.
pub async fn use_bucket_in(
    world: &Arc<World>,
    dim: Dimension,
    player: &mut PlayerState,
    yaw: f32,
    pitch: f32,
    protection: SpawnProtection,
) -> Result<Option<BucketOutcome>, WorldError> {
    let slot = player.inventory.selected_index();
    let held = player.inventory.selected_slot();
    if held.is_empty() {
        return Ok(None);
    }
    let creative = player.game_mode == 1;
    let denied_at = |pos| BucketOutcome {
        changed: None,
        slot,
        evaporated_at: None,
        denied_at: Some(pos),
    };
    match held.item_id {
        BUCKET => {
            let Some((hit, _)) = raycast(world, dim, player, yaw, pitch, true).await? else {
                return Ok(None);
            };
            let target = world.block_state_in(dim, hit.0, hit.1, hit.2).await?;
            let filled = match target {
                blocks::WATER => WATER_BUCKET,
                blocks::LAVA => LAVA_BUCKET,
                _ => return Ok(None),
            };
            if protection.contains(hit) {
                return Ok(Some(denied_at(hit)));
            }
            world.set_block_in(dim, hit.0, hit.1, hit.2, blocks::AIR).await?;
            if !creative {
                player.inventory.slots[slot] = ItemStack::new(filled, 1);
            }
            Ok(Some(BucketOutcome {
                changed: Some((hit.0, hit.1, hit.2, blocks::AIR)),
                slot,
                evaporated_at: None,
                denied_at: None,
            }))
        }
        WATER_BUCKET | LAVA_BUCKET => {
            let Some((hit, previous)) = raycast(world, dim, player, yaw, pitch, false).await? else {
                return Ok(None);
            };
            // Place into a replaceable block that was hit, otherwise next to the hit face.
            let hit_state = world.block_state_in(dim, hit.0, hit.1, hit.2).await?;
            let target = if blocks::is_replaceable(hit_state) { hit } else { previous };
            if !(dim.min_y()..dim.max_y()).contains(&target.1) {
                return Ok(None);
            }
            if protection.contains(hit) || protection.contains(target) {
                return Ok(Some(denied_at(target)));
            }
            let current = world.block_state_in(dim, target.0, target.1, target.2).await?;
            if !blocks::is_replaceable(current) {
                return Ok(None);
            }
            // Nether rule: water evaporates immediately without placing water.
            if held.item_id == WATER_BUCKET && dim.is_nether() {
                if !creative {
                    player.inventory.slots[slot] = ItemStack::new(BUCKET, 1);
                }
                return Ok(Some(BucketOutcome {
                    changed: None,
                    slot,
                    evaporated_at: Some(target),
                    denied_at: None,
                }));
            }
            let fluid = if held.item_id == WATER_BUCKET { blocks::WATER } else { blocks::LAVA };
            world.set_block_in(dim, target.0, target.1, target.2, fluid).await?;
            if current == fluid {
                // Ensure flow ticks are still scheduled when placing onto an identical source.
                world.notify_block_change_in(dim, target.0, target.1, target.2, current, fluid);
            }
            if !creative {
                player.inventory.slots[slot] = ItemStack::new(BUCKET, 1);
            }
            Ok(Some(BucketOutcome {
                changed: Some((target.0, target.1, target.2, fluid)),
                slot,
                evaporated_at: None,
                denied_at: None,
            }))
        }
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{config::WorldConfig, world::PlayerState};

    fn player() -> (PlayerState, std::path::PathBuf, Arc<World>) {
        let path = std::env::temp_dir().join(format!("rustmc-interact-{}", rand::random::<u64>()));
        let world = World::open(WorldConfig { path: path.clone(), ..WorldConfig::default() }).unwrap();
        (world.spawn_state(), path, Arc::new(world))
    }

    #[test]
    fn decodes_use_item_and_abilities() {
        let mut payload = vec![0, 7];
        payload.extend_from_slice(&90.0_f32.to_be_bytes());
        payload.extend_from_slice(&(-10.0_f32).to_be_bytes());
        let use_item = UseItem::decode(&payload).unwrap();
        assert_eq!((use_item.hand, use_item.sequence, use_item.yaw), (0, 7, 90.0));
        assert!(decode_abilities(&[0x02]).unwrap());
        assert!(!decode_abilities(&[0x00]).unwrap());
    }

    #[test]
    fn door_toggle_changes_both_halves() {
        let door = blocks::by_name("oak_door").unwrap();
        let lower = door.state_with(&[("half", "lower"), ("facing", "south")]);
        let upper = door.with_prop(lower, "half", "upper");
        let plan = plan_use(lower, &|dy| if dy > 0 { upper } else { 0 }).unwrap();
        assert_eq!(plan.changes.len(), 2);
        assert_eq!(plan.changes[0].0, 0);
        assert_eq!(door.prop_value(plan.changes[0].1, "open"), Some("true"));
        assert_eq!(plan.changes[1].0, 1);
        assert_eq!(door.prop_value(plan.changes[1].1, "half"), Some("upper"));
        assert_eq!(door.prop_value(plan.changes[1].1, "open"), Some("true"));
        // Clicking the upper half toggles the lower one too.
        let plan = plan_use(upper, &|dy| if dy < 0 { lower } else { 0 }).unwrap();
        assert_eq!(plan.changes[1].0, -1);
        // Iron doors cannot be opened by hand.
        let iron = blocks::by_name("iron_door").unwrap();
        assert!(plan_use(iron.default_state, &|_| 0).is_none());
    }

    #[test]
    fn levers_buttons_and_trapdoors() {
        let lever = blocks::by_name("lever").unwrap();
        let plan = plan_use(lever.default_state, &|_| 0).unwrap();
        assert_eq!(lever.prop_value(plan.changes[0].1, "powered"), Some("true"));
        let button = blocks::by_name("stone_button").unwrap();
        let plan = plan_use(button.default_state, &|_| 0).unwrap();
        assert_eq!(plan.release_after_ticks, Some(20));
        assert_eq!(plan_use(blocks::by_name("oak_button").unwrap().default_state, &|_| 0).unwrap().release_after_ticks, Some(30));
        assert!(plan_use(plan.changes[0].1, &|_| 0).is_none());
        let gate = blocks::by_name("oak_fence_gate").unwrap();
        assert!(plan_use(gate.default_state, &|_| 0).is_some());
        let trapdoor = blocks::by_name("oak_trapdoor").unwrap();
        assert!(plan_use(trapdoor.default_state, &|_| 0).is_some());
        assert!(plan_use(blocks::STONE, &|_| 0).is_none());
    }

    #[tokio::test]
    async fn use_block_toggles_a_placed_door_in_the_world() {
        let (_, path, world) = player();
        let door = blocks::by_name("oak_door").unwrap();
        let lower = door.state_with(&[("half", "lower")]);
        let upper = door.with_prop(lower, "half", "upper");
        world.set_block(3, 150, 3, lower).await.unwrap();
        world.set_block(3, 151, 3, upper).await.unwrap();
        let (changed, release) = use_block(&world, 3, 150, 3).await.unwrap();
        assert_eq!(changed.len(), 2);
        assert_eq!(release, None);
        for (x, y, z, state) in changed {
            assert_eq!(world.block_state(x, y, z).await.unwrap(), state);
            assert_eq!(door.prop_value(state, "open"), Some("true"));
        }
        let _ = std::fs::remove_dir_all(path);
    }

    #[test]
    fn eating_restores_food_and_consumes_the_item() {
        let (mut state, path, _world) = player();
        let _ = std::fs::remove_dir_all(path);
        state.food = 10;
        state.saturation = 0.0;
        state.game_mode = 0;
        let bread = 953;
        *state.inventory.selected_slot_mut() = ItemStack::new(bread, 2);
        let mut interaction = Interaction::default();
        assert!(interaction.start_eating(&state));
        for _ in 0..31 {
            assert_eq!(interaction.tick(&mut state), None);
        }
        let slot = interaction.tick(&mut state).expect("meal finished on tick 32");
        assert_eq!(slot, state.inventory.selected_index());
        assert_eq!(state.food, 15);
        assert!((state.saturation - 6.0).abs() < 1e-6);
        assert_eq!(state.inventory.selected_slot(), ItemStack::new(bread, 1));
        assert!(!interaction.is_eating());
    }

    #[test]
    fn eating_needs_hunger_unless_always_edible_and_cancels_on_switch() {
        let (mut state, path, _world) = player();
        let _ = std::fs::remove_dir_all(path);
        state.game_mode = 0;
        *state.inventory.selected_slot_mut() = ItemStack::new(953, 1);
        let mut interaction = Interaction::default();
        assert!(!interaction.start_eating(&state)); // full
        *state.inventory.selected_slot_mut() = ItemStack::new(986, 1);
        assert!(interaction.start_eating(&state)); // golden apple
        state.inventory.selected = (state.inventory.selected + 1) % 9;
        assert_eq!(interaction.tick(&mut state), None);
        assert!(!interaction.is_eating());
    }

    #[tokio::test]
    async fn buckets_pick_up_and_place_sources() {
        let (mut state, path, world) = player();
        state.game_mode = 0;
        state.x = 0.5;
        state.z = 0.5;
        state.y = 200.0;
        // Water source straight below the feet; look down.
        world.set_block(0, 198, 0, blocks::WATER).await.unwrap();
        *state.inventory.selected_slot_mut() = ItemStack::new(BUCKET, 1);
        let ((x, y, z, new), slot) = use_bucket(&world, &mut state, 0.0, 90.0).await.unwrap().unwrap();
        assert_eq!((x, y, z, new), (0, 198, 0, blocks::AIR));
        assert_eq!(state.inventory.slots[slot], ItemStack::new(WATER_BUCKET, 1));
        world.set_block(0, 198, 0, blocks::STONE).await.unwrap();
        let ((x, y, z, new), _) = use_bucket(&world, &mut state, 0.0, 90.0).await.unwrap().unwrap();
        assert_eq!((x, y, z, new), (0, 199, 0, blocks::WATER));
        assert_eq!(state.inventory.selected_slot(), ItemStack::new(BUCKET, 1));
        let _ = std::fs::remove_dir_all(path);
    }

    #[tokio::test]
    async fn water_bucket_evaporates_in_nether() {
        let (mut state, path, world) = player();
        state.game_mode = 0;
        state.dimension = Dimension::Nether;
        state.x = 0.5;
        state.y = 152.0;
        state.z = 0.5;
        world
            .set_block_in(Dimension::Nether, 0, 150, 0, blocks::NETHERRACK)
            .await
            .unwrap();
        world
            .set_block_in(Dimension::Nether, 0, 151, 0, blocks::AIR)
            .await
            .unwrap();
        *state.inventory.selected_slot_mut() = ItemStack::new(WATER_BUCKET, 1);
        let outcome = use_bucket_in(
            &world, Dimension::Nether, &mut state, 0.0, 90.0, SpawnProtection::default(),
        )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(outcome.changed, None);
        assert_eq!(outcome.evaporated_at, Some((0, 151, 0)));
        assert_eq!(
            world.block_state_in(Dimension::Nether, 0, 151, 0).await.unwrap(),
            blocks::AIR
        );
        assert_eq!(state.inventory.selected_slot(), ItemStack::new(BUCKET, 1));
        let _ = std::fs::remove_dir_all(path);
    }

    #[test]
    fn bow_charging_release_and_arrow_consumption() {
        let (mut state, path, _world) = player();
        let _ = std::fs::remove_dir_all(path);
        state.game_mode = 0;
        *state.inventory.selected_slot_mut() = ItemStack::new(crate::projectiles::ITEM_BOW, 1);

        let mut interaction = Interaction::default();
        // Without arrows in survival, bow cannot start charging.
        assert!(!interaction.start_bow(&state));

        // Add 2 arrows to main inventory.
        state.inventory.slots[10] = ItemStack::new(crate::projectiles::ITEM_ARROW, 2);
        assert!(interaction.start_bow(&state));
        assert!(interaction.is_drawing_bow());

        // Release after 1 tick (< 0.1 power): cancels without firing or consuming arrow.
        interaction.tick(&mut state);
        assert!(interaction.release_use(&mut state).is_none());
        assert_eq!(state.inventory.slots[10].count, 2);

        // Full charge (20 ticks): power = 1.0, critical = true, consumes 1 arrow.
        assert!(interaction.start_bow(&state));
        for _ in 0..20 {
            assert_eq!(interaction.tick(&mut state), None);
        }
        let release = interaction.release_use(&mut state).expect("full bow shot");
        assert_eq!(release.power, 1.0);
        assert!(release.critical);
        assert_eq!(release.consumed_slot, Some(10));
        assert_eq!(state.inventory.slots[10].count, 1);

        // Creative mode shoots without arrows and without consuming anything.
        state.game_mode = 1;
        state.inventory.slots[10] = ItemStack::EMPTY;
        assert!(interaction.start_bow(&state));
        for _ in 0..10 {
            interaction.tick(&mut state);
        }
        let creative_shot = interaction.release_use(&mut state).expect("creative shot");
        assert!(creative_shot.power > 0.4 && creative_shot.power < 0.5);
        assert!(!creative_shot.critical);
        assert_eq!(creative_shot.consumed_slot, None);
    }
}
