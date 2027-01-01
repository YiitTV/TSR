//! Connection glue for vehicles and hanging entities: block-placement of
//! entity items, right-click interaction, boat placing, Move Vehicle / Paddle
//! Boat packets and rail reshaping after a rail is placed.
//!
//! Packet ids (verified against `protocol.json`, 1.21.11): serverbound Move
//! Vehicle `0x21`, Paddle Boat `0x22`, Player Input `0x2a`; clientbound
//! Vehicle Move `0x37`, Set Passengers `0x69`, Set Equipment `0x64`.

use std::sync::Arc;

use mc_protocol::{play, transport::Transport};
use tokio::net::TcpStream;

use crate::{
    combat::{InteractKind, UseEntity},
    connection::ConnectionError,
    container,
    entities::{EntityManager, InteractCtx, PlaceOutcome, PlaceRequest, VehicleMove},
    inventory::{self, ItemStack},
    players::{Packet, PlayerRegistry},
    rails, vehicles,
    world::{PlayerState, World},
};

type ServerTransport = Transport<TcpStream>;

const REACH_SQ: f64 = 36.0;

fn held_creates_entity(item: u32) -> bool {
    vehicles::CartKind::from_item(item).is_some()
        || matches!(
            item,
            vehicles::ITEM_FRAME_ITEM
                | vehicles::GLOW_ITEM_FRAME_ITEM
                | vehicles::PAINTING_ITEM
                | vehicles::ARMOR_STAND_ITEM
                | vehicles::END_CRYSTAL_ITEM
        )
}

/// Block-place packet with a minecart / frame / painting / stand / crystal in
/// hand. Returns true when the packet was consumed (acknowledged).
pub async fn try_place_entity_item(
    transport: &mut ServerTransport,
    entities: &EntityManager,
    state: &mut PlayerState,
    place: &play::BlockPlace,
) -> Result<bool, ConnectionError> {
    let held = state.inventory.selected_slot();
    if place.hand != 0 || place.world_border_hit || !held_creates_entity(held.item_id) {
        return Ok(false);
    }
    let reach = (f64::from(place.x) + 0.5 - state.x).powi(2)
        + (f64::from(place.y) + 0.5 - state.y).powi(2)
        + (f64::from(place.z) + 0.5 - state.z).powi(2);
    let outcome = if reach <= REACH_SQ {
        entities.place_item_on_block(&PlaceRequest {
            dim: state.dimension,
            item: held,
            clicked: [place.x, place.y, place.z],
            face: place.direction.clamp(0, 5) as u8,
            player_pos: [state.x, state.y, state.z],
            yaw: state.yaw,
            creative: state.game_mode == 1,
        })
    } else {
        PlaceOutcome::Rejected
    };
    transport
        .write_frame(play::SERVER_ACKNOWLEDGE_DIGGING_ID, &play::encode_sequence(place.sequence))
        .await?;
    if outcome == PlaceOutcome::Placed && state.game_mode != 1 {
        state.inventory.selected_slot_mut().shrink(1);
        let slot = state.inventory.selected_index();
        container::send_player_slot(transport, &state.inventory, slot).await?;
    }
    Ok(true)
}

/// Use Item with a boat in hand. Returns true when a boat was placed.
pub async fn try_use_boat(
    transport: &mut ServerTransport,
    entities: &EntityManager,
    state: &mut PlayerState,
    yaw: f32,
    pitch: f32,
    sneaking: bool,
) -> Result<bool, ConnectionError> {
    let held = state.inventory.selected_slot();
    if vehicles::boat_from_item(held.item_id).is_none() {
        return Ok(false);
    }
    let eye_height = if sneaking { 1.27 } else { 1.62 };
    let eye = [state.x, state.y + eye_height, state.z];
    let look = crate::projectiles::look_direction(yaw, pitch);
    let outcome = entities.place_boat(state.dimension, eye, look, yaw, held);
    if outcome == PlaceOutcome::Placed && state.game_mode != 1 {
        state.inventory.selected_slot_mut().shrink(1);
        let slot = state.inventory.selected_index();
        container::send_player_slot(transport, &state.inventory, slot).await?;
    }
    Ok(outcome != PlaceOutcome::NotMine)
}

/// Interact / Interact At on a vehicle, hanging entity or armor stand.
/// Returns true when the interaction was handled.
#[allow(clippy::too_many_arguments)]
pub async fn handle_use_entity(
    transport: &mut ServerTransport,
    entities: &EntityManager,
    containers: &mut container::Session,
    state: &mut PlayerState,
    entity_id: i32,
    sneaking: bool,
    packet: &UseEntity,
) -> Result<bool, ConnectionError> {
    let (hand, hit) = match packet.kind {
        InteractKind::Interact { hand } => (hand, None),
        InteractKind::InteractAt { x, y, z, hand } => (hand, Some([x, y, z])),
        InteractKind::Attack => return Ok(false),
    };
    let Some(target) = entities.get(packet.target) else { return Ok(false) };
    if !matches!(target.kind, crate::entities::EntityKind::Extra(_))
        || target.dimension != state.dimension
        || state.game_mode == 3
        || state.health <= 0.0
    {
        return Ok(false);
    }
    let reach = (target.pos[0] - state.x).powi(2) + (target.pos[1] - state.y).powi(2) + (target.pos[2] - state.z).powi(2);
    if reach > REACH_SQ + 16.0 {
        return Ok(false);
    }
    let creative = state.game_mode == 1;
    let player_pos = [state.x, state.y, state.z];
    let result = {
        let mut ctx = InteractCtx {
            player_id: entity_id,
            inventory: &mut state.inventory,
            hand,
            creative,
            sneaking: sneaking || packet.sneaking,
            player_pos,
            hit,
        };
        entities.interact_extra(packet.target, &mut ctx)
    };
    if !result.handled {
        return Ok(false);
    }
    for slot in result.changed_slots {
        container::send_player_slot(transport, &state.inventory, slot).await?;
    }
    if let Some(open) = result.open {
        containers.open_vehicle_inventory(transport, state, open.hopper, open.pos).await?;
    }
    Ok(true)
}

/// Serverbound Move Vehicle (boat controlled by the player).
pub async fn handle_move_vehicle(
    transport: &mut ServerTransport,
    entities: &EntityManager,
    entity_id: i32,
    payload: &[u8],
) -> Result<(), ConnectionError> {
    let (pos, yaw, pitch, on_ground) = vehicles::decode_vehicle_move(payload)?;
    if let VehicleMove::Corrected(to, yaw, pitch) = entities.move_vehicle(entity_id, pos, yaw, pitch, on_ground) {
        transport
            .write_frame(vehicles::SERVER_VEHICLE_MOVE_ID, &vehicles::encode_vehicle_move(to, yaw, pitch))
            .await?;
    }
    Ok(())
}

/// Serverbound Paddle Boat.
pub fn handle_steer_boat(entities: &EntityManager, entity_id: i32, payload: &[u8]) -> Result<(), ConnectionError> {
    let paddles = vehicles::decode_steer_boat(payload)?;
    entities.steer_boat(entity_id, paddles);
    Ok(())
}

/// After a rail block was placed: reshapes it and its neighbours like vanilla
/// and broadcasts the result. Returns the changed blocks.
pub fn reshape_placed_rail(
    world: &Arc<World>,
    players: &PlayerRegistry,
    dim: crate::world::Dimension,
    pos: (i32, i32, i32),
    state: u32,
) -> Vec<(i32, i32, i32, u32)> {
    if !rails::is_rail(state) {
        return Vec::new();
    }
    let get = |p: rails::Pos| world.block_state_sync_in(dim, p.0, p.1, p.2).unwrap_or(crate::blocks::AIR);
    let mut changed = Vec::new();
    for (p, new_state) in rails::place_rail(&get, pos, false) {
        if world.set_block_sync_in(dim, p.0, p.1, p.2, new_state).is_ok() {
            changed.push((p.0, p.1, p.2, new_state));
        }
    }
    if !changed.is_empty() {
        players.broadcast_block_changes_in(dim, &changed, None);
    }
    changed
}

/// Clientbound Set Passengers helper for tests and other modules.
pub fn passengers_packet(vehicle: i32, passengers: &[i32]) -> Packet {
    Packet::new(vehicles::SERVER_SET_PASSENGERS_ID, vehicles::encode_set_passengers(vehicle, passengers))
}

/// Items that can never be stacked back by mistake (keeps `inventory` used).
pub fn is_boat_item(stack: ItemStack) -> bool {
    inventory::max_stack(stack.item_id) == 1 && vehicles::boat_from_item(stack.item_id).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placing_a_rail_next_to_rails_reshapes_both() {
        use crate::{config::WorldConfig, world::Dimension};
        let world = Arc::new(
            World::open(WorldConfig {
                path: std::env::temp_dir().join(format!("rustmc-railnet-{}", rand::random::<u64>())),
                ..WorldConfig::default()
            })
            .unwrap(),
        );
        let players = PlayerRegistry::new();
        for x in -2..=4 {
            world.set_block_sync(x, 100, 0, crate::blocks::STONE).unwrap();
        }
        let rail = |shape| rails::state_of(rails::RailKind::Plain, shape, false);
        world.set_block_sync(0, 101, 0, rail(rails::Shape::NorthSouth)).unwrap();
        world.set_block_sync(1, 101, 0, rail(rails::Shape::NorthSouth)).unwrap();
        let state = world.block_state_sync(1, 101, 0).unwrap();
        let changed = reshape_placed_rail(&world, &players, Dimension::Overworld, (1, 101, 0), state);
        assert_eq!(changed.len(), 2);
        let shape = |x| rails::info(world.block_state_sync(x, 101, 0).unwrap()).unwrap().shape;
        assert_eq!((shape(0), shape(1)), (rails::Shape::EastWest, rails::Shape::EastWest));
        let _ = std::fs::remove_dir_all(world.root());
    }

    #[test]
    fn serverbound_vehicle_packets_decode() {
        let mut w = mc_protocol::codec::PacketWriter::new();
        for c in [1.5_f64, 64.0, -3.25] {
            w.put_f64(c);
        }
        w.put_f32(90.0);
        w.put_f32(5.0);
        w.put_bool(true);
        let (pos, yaw, pitch, ground) = vehicles::decode_vehicle_move(&w.into_inner()).unwrap();
        assert_eq!((pos, yaw, pitch, ground), ([1.5, 64.0, -3.25], 90.0, 5.0, true));
        assert_eq!(vehicles::decode_steer_boat(&[1, 0]).unwrap(), [true, false]);
        assert!(vehicles::decode_steer_boat(&[1]).is_err());
        let out = vehicles::encode_vehicle_move([1.0, 2.0, 3.0], 10.0, 20.0);
        assert_eq!(out.len(), 3 * 8 + 2 * 4);
        let p = passengers_packet(300, &[1, 2]);
        assert_eq!((p.id, p.payload), (0x69, vec![0xac, 0x02, 2, 1, 2]));
        assert!(is_boat_item(ItemStack::new(863, 1)));
    }
}
