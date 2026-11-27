use std::{collections::HashSet, net::IpAddr, sync::Arc};

use mc_protocol::{
    MAX_STRING_CHARS,
    codec::{CodecError, Frame, PacketReader, PacketWriter},
    configuration,
    handshake::{HANDSHAKE_PACKET_ID, Handshake, NextState},
    login::{
        ENCRYPTION_REQUEST_ID, ENCRYPTION_RESPONSE_ID, EncryptionResponse, GameProfile,
        LOGIN_ACKNOWLEDGED_ID, LOGIN_DISCONNECT_ID, LOGIN_START_ID, LOGIN_SUCCESS_ID, LoginStart,
        SET_COMPRESSION_ID,
    },
    play::{self, PlayLogin},
    transport::{Transport, TransportError},
    version::{GAME_VERSION, PROTOCOL_VERSION},
};
use serde_json::json;
use thiserror::Error;
use tokio::{
    net::TcpStream,
    time::{Instant, MissedTickBehavior, interval, timeout},
};
use tracing::{debug, info, warn};

use crate::{
    Config,
    authentication::{AuthenticationError, LoginService, offline_uuid, valid_username},
    survival, terrain,
    world::{PlayerState, World, WorldError, valid_position},
};

const STATUS_REQUEST_ID: i32 = 0;
const STATUS_RESPONSE_ID: i32 = 0;
const PING_REQUEST_ID: i32 = 1;
const PONG_RESPONSE_ID: i32 = 1;

type ServerTransport = Transport<TcpStream>;

struct ActiveDig {
    x: i32,
    y: i32,
    z: i32,
    started: Instant,
    minimum_duration: std::time::Duration,
}

pub async fn handle(
    stream: TcpStream,
    config: Arc<Config>,
    login: Arc<LoginService>,
    world: Arc<World>,
    peer_ip: IpAddr,
) -> Result<(), ConnectionError> {
    stream.set_nodelay(true)?;
    let mut transport = Transport::new(stream, config.network.max_packet_size);
    let handshake_frame = timeout(config.status_timeout(), read_required_frame(&mut transport))
        .await
        .map_err(|_| ConnectionError::Timeout)??;
    expect_packet(&handshake_frame, HANDSHAKE_PACKET_ID)?;
    let handshake = Handshake::decode(&handshake_frame.payload)?;
    debug!(
        protocol = handshake.protocol_version,
        address = handshake.server_address,
        port = handshake.server_port,
        state = ?handshake.next_state,
        "received handshake"
    );

    match handshake.next_state {
        NextState::Status => timeout(
            config.status_timeout(),
            handle_status(&mut transport, &config),
        )
        .await
        .map_err(|_| ConnectionError::Timeout)?,
        NextState::Login | NextState::Transfer => {
            let profile = timeout(
                config.login_timeout(),
                handle_login(
                    &mut transport,
                    &config,
                    &login,
                    peer_ip,
                    handshake.protocol_version,
                ),
            )
            .await
            .map_err(|_| ConnectionError::Timeout)??;
            let Some(profile) = profile else {
                return Ok(());
            };
            timeout(config.login_timeout(), handle_configuration(&mut transport))
                .await
                .map_err(|_| ConnectionError::Timeout)??;
            handle_play(&mut transport, &config, &profile, world).await
        }
    }
}

async fn handle_status(
    transport: &mut ServerTransport,
    config: &Config,
) -> Result<(), ConnectionError> {
    let status_request = read_required_frame(transport).await?;
    expect_packet(&status_request, STATUS_REQUEST_ID)?;
    if !status_request.payload.is_empty() {
        return Err(CodecError::TrailingBytes(status_request.payload.len()).into());
    }

    let response = json!({
        "version": {
            "name": GAME_VERSION,
            "protocol": PROTOCOL_VERSION
        },
        "players": {
            "max": config.status.max_players,
            "online": 0,
            "sample": []
        },
        "description": {
            "text": config.status.motd
        }
    });
    let response = serde_json::to_string(&response)?;
    let mut payload = PacketWriter::new();
    payload.put_string(&response, MAX_STRING_CHARS)?;
    transport
        .write_frame(STATUS_RESPONSE_ID, &payload.into_inner())
        .await?;

    let Some(ping) = transport.read_frame().await? else {
        return Ok(());
    };
    expect_packet(&ping, PING_REQUEST_ID)?;
    let mut reader = PacketReader::new(&ping.payload);
    let value = reader.read_i64()?;
    reader.finish()?;

    let mut payload = PacketWriter::new();
    payload.put_i64(value);
    transport
        .write_frame(PONG_RESPONSE_ID, &payload.into_inner())
        .await?;
    Ok(())
}

async fn handle_login(
    transport: &mut ServerTransport,
    config: &Config,
    login: &LoginService,
    peer_ip: IpAddr,
    protocol_version: i32,
) -> Result<Option<GameProfile>, ConnectionError> {
    if protocol_version != PROTOCOL_VERSION {
        send_login_disconnect(
            transport,
            format!("Unsupported protocol {protocol_version}; expected {PROTOCOL_VERSION}"),
        )
        .await?;
        return Ok(None);
    }

    if !login.allow_login_attempt(peer_ip).await {
        send_login_disconnect(transport, "Too many login attempts".to_owned()).await?;
        return Ok(None);
    }

    let login_start = read_required_frame(transport).await?;
    expect_packet(&login_start, LOGIN_START_ID)?;
    let login_start = LoginStart::decode(&login_start.payload)?;
    if !valid_username(&login_start.username) {
        send_login_disconnect(transport, "Invalid username".to_owned()).await?;
        return Ok(None);
    }

    let profile = if login.online_mode() {
        match authenticate_online(transport, login, peer_ip, &login_start.username).await? {
            Some(profile) => profile,
            None => return Ok(None),
        }
    } else {
        GameProfile {
            uuid: offline_uuid(&login_start.username),
            username: login_start.username,
            properties: Vec::new(),
        }
    };

    let mut compression = PacketWriter::new();
    compression.put_varint(config.login.compression_threshold as i32);
    transport
        .write_frame(SET_COMPRESSION_ID, &compression.into_inner())
        .await?;
    transport.enable_compression(config.login.compression_threshold);

    let payload = profile.encode_login_success()?;
    transport.write_frame(LOGIN_SUCCESS_ID, &payload).await?;
    let acknowledged = read_required_frame(transport).await?;
    expect_packet(&acknowledged, LOGIN_ACKNOWLEDGED_ID)?;
    if !acknowledged.payload.is_empty() {
        return Err(CodecError::TrailingBytes(acknowledged.payload.len()).into());
    }
    info!(
        username = profile.username,
        uuid = %profile.uuid,
        online_mode = login.online_mode(),
        "login acknowledged"
    );
    Ok(Some(profile))
}

async fn handle_configuration(transport: &mut ServerTransport) -> Result<(), ConnectionError> {
    let vanilla_pack = configuration::KnownPack::vanilla();
    let packs = configuration::encode_known_packs(std::slice::from_ref(&vanilla_pack))?;
    transport
        .write_frame(configuration::SERVER_SELECT_KNOWN_PACKS_ID, &packs)
        .await?;
    let mut finish_sent = false;
    loop {
        let frame = read_required_frame(transport).await?;
        match frame.id {
            configuration::CLIENT_SELECT_KNOWN_PACKS_ID if !finish_sent => {
                let selected = configuration::decode_known_packs(&frame.payload)?;
                if !selected.contains(&vanilla_pack) {
                    return Err(ConnectionError::MissingVanillaKnownPack);
                }
                transport
                    .write_frame(
                        configuration::SERVER_FEATURE_FLAGS_ID,
                        &configuration::encode_empty_list(),
                    )
                    .await?;
                transport
                    .write_frame(
                        configuration::SERVER_TAGS_ID,
                        &configuration::encode_empty_list(),
                    )
                    .await?;
                transport
                    .write_frame(configuration::SERVER_FINISH_CONFIGURATION_ID, &[])
                    .await?;
                finish_sent = true;
            }
            configuration::CLIENT_FINISH_CONFIGURATION_ID if finish_sent => {
                if !frame.payload.is_empty() {
                    return Err(CodecError::TrailingBytes(frame.payload.len()).into());
                }
                return Ok(());
            }
            configuration::CLIENT_KEEP_ALIVE_ID => {
                let mut reader = PacketReader::new(&frame.payload);
                reader.read_i64()?;
                reader.finish()?;
                transport
                    .write_frame(configuration::SERVER_KEEP_ALIVE_ID, &frame.payload)
                    .await?;
            }
            configuration::CLIENT_SETTINGS_ID
            | configuration::CLIENT_COOKIE_RESPONSE_ID
            | configuration::CLIENT_CUSTOM_PAYLOAD_ID
            | configuration::CLIENT_PONG_ID
            | configuration::CLIENT_RESOURCE_PACK_RESPONSE_ID => {
                debug!(packet_id = frame.id, "received configuration packet");
            }
            _ => {
                return Err(ConnectionError::UnexpectedConfigurationPacket(frame.id));
            }
        }
    }
}

async fn handle_play(
    transport: &mut ServerTransport,
    config: &Config,
    profile: &GameProfile,
    world: Arc<World>,
) -> Result<(), ConnectionError> {
    let mut state = world.load_player(profile.uuid).await?;
    if state.health <= 0.0 {
        state = world.spawn_state();
    }
    let login = PlayLogin {
        max_players: config.status.max_players,
        view_distance: config.play.view_distance,
        simulation_distance: config.play.simulation_distance,
        game_mode: state.game_mode as i8,
        flat: true,
        ..PlayLogin::default()
    };
    transport
        .write_frame(play::SERVER_LOGIN_ID, &login.encode()?)
        .await?;
    transport
        .write_frame(
            play::SERVER_SPAWN_POSITION_ID,
            &play::encode_spawn_position(
                state.x.floor() as i32,
                state.y.floor() as i32,
                state.z.floor() as i32,
                state.yaw,
                state.pitch,
            ),
        )
        .await?;
    transport
        .write_frame(play::SERVER_ABILITIES_ID, &play::encode_abilities())
        .await?;
    transport
        .write_frame(
            play::SERVER_UPDATE_HEALTH_ID,
            &play::encode_health(state.health, state.food, state.saturation),
        )
        .await?;
    for (index, slot) in state.inventory.hotbar.iter().enumerate() {
        transport
            .write_frame(
                play::SERVER_SET_PLAYER_INVENTORY_ID,
                &play::encode_player_inventory_slot(index as i32, slot.item_id, slot.count),
            )
            .await?;
    }
    transport
        .write_frame(
            play::SERVER_HELD_ITEM_SLOT_ID,
            &play::encode_held_item_slot(state.inventory.selected),
        )
        .await?;
    let position = play::PlayerPosition {
        teleport_id: 1,
        x: state.x,
        y: state.y,
        z: state.z,
        yaw: state.yaw,
        pitch: state.pitch,
    };
    transport
        .write_frame(play::SERVER_POSITION_ID, &position.encode())
        .await?;
    let center = (
        (state.x.floor() as i32).div_euclid(16),
        (state.z.floor() as i32).div_euclid(16),
    );
    let mut loaded_chunks = HashSet::new();
    update_chunks(
        transport,
        center,
        &world,
        config.play.view_distance,
        &mut loaded_chunks,
    )
    .await?;
    info!(username = profile.username, uuid = %profile.uuid, "entered play state");

    let keep_alive_interval =
        std::time::Duration::from_secs(config.play.keep_alive_interval_seconds);
    let mut timer = interval(keep_alive_interval);
    timer.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut survival_timer = interval(std::time::Duration::from_millis(50));
    survival_timer.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut next_keep_alive = 1_i64;
    let mut pending_keep_alive: Option<(i64, Instant)> = None;
    let mut pending_teleport = Some(1_i32);
    let mut next_teleport = 2_i32;
    let mut fall_distance = 0.0_f64;
    let mut sprinting = false;
    let mut sneaking = false;
    let mut active_dig = None;
    let result = async {
        loop {
            tokio::select! {
                _ = timer.tick() => {
                    if let Some((_, sent_at)) = pending_keep_alive {
                        if sent_at.elapsed() >= keep_alive_interval * 3 {
                            return Err(ConnectionError::KeepAliveTimeout);
                        }
                        continue;
                    }
                    let mut payload = PacketWriter::new();
                    payload.put_i64(next_keep_alive);
                    transport.write_frame(play::SERVER_KEEP_ALIVE_ID, &payload.into_inner()).await?;
                    pending_keep_alive = Some((next_keep_alive, Instant::now()));
                    next_keep_alive = next_keep_alive.wrapping_add(1);
                }
                _ = survival_timer.tick() => {
                    let update = survival::tick(&mut state);
                    if update.sync_health {
                        transport.write_frame(
                            play::SERVER_UPDATE_HEALTH_ID,
                            &play::encode_health(state.health, state.food, state.saturation),
                        ).await?;
                    }
                    if update.died {
                        transport.write_frame(
                            play::SERVER_DEATH_COMBAT_EVENT_ID,
                            &play::encode_death(
                                login.entity_id,
                                &profile.username,
                                "death.attack.starve",
                            ),
                        ).await?;
                        active_dig = None;
                    }
                }
                frame = transport.read_frame() => {
                    let Some(frame) = frame? else {
                        return Ok(());
                    };
                    if frame.id == play::CLIENT_KEEP_ALIVE_ID {
                        let mut reader = PacketReader::new(&frame.payload);
                        let value = reader.read_i64()?;
                        reader.finish()?;
                        if pending_keep_alive.map(|(id, _)| id) != Some(value) {
                            return Err(ConnectionError::InvalidKeepAlive(value));
                        }
                        pending_keep_alive = None;
                    } else if frame.id == play::CLIENT_TELEPORT_CONFIRM_ID {
                        let mut reader = PacketReader::new(&frame.payload);
                        let value = reader.read_varint()?;
                        reader.finish()?;
                        if pending_teleport != Some(value) {
                            return Err(ConnectionError::InvalidTeleport(value));
                        }
                        pending_teleport = None;
                    } else if frame.id == play::CLIENT_CLIENT_COMMAND_ID {
                        let mut reader = PacketReader::new(&frame.payload);
                        let action = reader.read_varint()?;
                        reader.finish()?;
                        if action == 0 && state.health <= 0.0 && pending_teleport.is_none() {
                            handle_respawn(
                                transport,
                                &world,
                                &login,
                                &mut state,
                                config.play.view_distance,
                                &mut loaded_chunks,
                                next_teleport,
                            ).await?;
                            pending_teleport = Some(next_teleport);
                            next_teleport = next_teleport.wrapping_add(1).max(1);
                            fall_distance = 0.0;
                            sprinting = false;
                            sneaking = false;
                            active_dig = None;
                        } else if !(0..=1).contains(&action) {
                            return Err(CodecError::InvalidValue("invalid client command").into());
                        }
                    } else if state.health <= 0.0 {
                        debug!(packet_id = frame.id, "ignored packet while player is dead");
                    } else if frame.id == play::CLIENT_ENTITY_ACTION_ID {
                        let action = play::EntityAction::decode(&frame.payload)?;
                        if action.entity_id != login.entity_id {
                            return Err(CodecError::InvalidValue("entity action targets another entity").into());
                        }
                        match action.action {
                            1 => sprinting = !sneaking && state.food > 6,
                            2 => sprinting = false,
                            0 | 3 | 4 | 5 | 6 => {}
                            _ => unreachable!("validated entity action"),
                        }
                    } else if frame.id == play::CLIENT_PLAYER_INPUT_ID {
                        let flags = play::decode_player_input(&frame.payload)?;
                        sneaking = flags & 0x20 != 0;
                        sprinting = !sneaking && flags & 0x40 != 0 && state.food > 6;
                    } else if frame.id == play::CLIENT_BLOCK_DIG_ID {
                        if pending_teleport.is_some() {
                            return Err(ConnectionError::ActionBeforeTeleport);
                        }
                        let dig = play::BlockDig::decode(&frame.payload)?;
                        handle_block_dig(transport, &world, &mut state, &mut active_dig, dig).await?;
                    } else if frame.id == play::CLIENT_BLOCK_PLACE_ID {
                        if pending_teleport.is_some() {
                            return Err(ConnectionError::ActionBeforeTeleport);
                        }
                        let place = play::BlockPlace::decode(&frame.payload)?;
                        handle_block_place(transport, &world, &mut state, place).await?;
                    } else if frame.id == play::CLIENT_HELD_ITEM_SLOT_ID {
                        let mut reader = PacketReader::new(&frame.payload);
                        let slot = reader.read_i16()?;
                        reader.finish()?;
                        if !(0..=8).contains(&slot) {
                            return Err(CodecError::InvalidValue("invalid hotbar slot").into());
                        }
                        state.inventory.selected = slot as u8;
                    } else if frame.id == play::CLIENT_CHUNK_BATCH_RECEIVED_ID {
                        let mut reader = PacketReader::new(&frame.payload);
                        let chunks_per_tick = reader.read_f32()?;
                        reader.finish()?;
                        if !chunks_per_tick.is_finite() || chunks_per_tick < 0.0 {
                            return Err(CodecError::InvalidValue("invalid chunk batch rate").into());
                        }
                    } else if let Some(movement) = play::PlayerMovement::decode(frame.id, &frame.payload)? {
                        if pending_teleport.is_some() {
                            return Err(ConnectionError::MovementBeforeTeleport);
                        }
                        let previous_center = (
                            (state.x.floor() as i32).div_euclid(16),
                            (state.z.floor() as i32).div_euclid(16),
                        );
                        let update = apply_movement(&world, &mut state, movement, &mut fall_distance, sprinting).await?;
                        if update.corrected {
                            let position = play::PlayerPosition {
                                teleport_id: next_teleport,
                                x: state.x,
                                y: state.y,
                                z: state.z,
                                yaw: state.yaw,
                                pitch: state.pitch,
                            };
                            transport.write_frame(play::SERVER_POSITION_ID, &position.encode()).await?;
                            pending_teleport = Some(next_teleport);
                            next_teleport = next_teleport.wrapping_add(1).max(1);
                        }
                        if update.health_changed {
                            transport.write_frame(
                                play::SERVER_UPDATE_HEALTH_ID,
                                &play::encode_health(state.health, state.food, state.saturation),
                            ).await?;
                        }
                        if update.died {
                            transport.write_frame(
                                play::SERVER_DEATH_COMBAT_EVENT_ID,
                                &play::encode_death(
                                    login.entity_id,
                                    &profile.username,
                                    "death.fell.accident.generic",
                                ),
                            ).await?;
                            active_dig = None;
                        }
                        let new_center = (
                            (state.x.floor() as i32).div_euclid(16),
                            (state.z.floor() as i32).div_euclid(16),
                        );
                        if new_center != previous_center {
                            update_chunks(
                                transport,
                                new_center,
                                &world,
                                config.play.view_distance,
                                &mut loaded_chunks,
                            )
                            .await?;
                        }
                    } else {
                        debug!(packet_id = frame.id, "play packet waiting for gameplay implementation");
                    }
                }
            }
        }
    }
    .await;
    let save_result = world.save_player(profile.uuid, state).await;
    match result {
        Ok(()) => save_result.map_err(ConnectionError::from),
        Err(error) => {
            save_result?;
            Err(error)
        }
    }
}

async fn handle_respawn(
    transport: &mut ServerTransport,
    world: &Arc<World>,
    login: &PlayLogin,
    state: &mut PlayerState,
    view_distance: u8,
    loaded_chunks: &mut HashSet<(i32, i32)>,
    teleport_id: i32,
) -> Result<(), ConnectionError> {
    *state = world.spawn_state();
    transport
        .write_frame(play::SERVER_RESPAWN_ID, &login.encode_respawn(0)?)
        .await?;
    transport
        .write_frame(
            play::SERVER_SPAWN_POSITION_ID,
            &play::encode_spawn_position(
                state.x.floor() as i32,
                state.y.floor() as i32,
                state.z.floor() as i32,
                state.yaw,
                state.pitch,
            ),
        )
        .await?;
    transport
        .write_frame(play::SERVER_ABILITIES_ID, &play::encode_abilities())
        .await?;
    transport
        .write_frame(
            play::SERVER_UPDATE_HEALTH_ID,
            &play::encode_health(state.health, state.food, state.saturation),
        )
        .await?;
    for (index, slot) in state.inventory.hotbar.iter().enumerate() {
        transport
            .write_frame(
                play::SERVER_SET_PLAYER_INVENTORY_ID,
                &play::encode_player_inventory_slot(index as i32, slot.item_id, slot.count),
            )
            .await?;
    }
    transport
        .write_frame(
            play::SERVER_HELD_ITEM_SLOT_ID,
            &play::encode_held_item_slot(state.inventory.selected),
        )
        .await?;
    let position = play::PlayerPosition {
        teleport_id,
        x: state.x,
        y: state.y,
        z: state.z,
        yaw: state.yaw,
        pitch: state.pitch,
    };
    transport
        .write_frame(play::SERVER_POSITION_ID, &position.encode())
        .await?;
    loaded_chunks.clear();
    let center = (
        (state.x.floor() as i32).div_euclid(16),
        (state.z.floor() as i32).div_euclid(16),
    );
    update_chunks(transport, center, world, view_distance, loaded_chunks).await
}

async fn handle_block_dig(
    transport: &mut ServerTransport,
    world: &Arc<World>,
    player: &mut PlayerState,
    active: &mut Option<ActiveDig>,
    dig: play::BlockDig,
) -> Result<(), ConnectionError> {
    let distance_squared = (f64::from(dig.x) + 0.5 - player.x).powi(2)
        + (f64::from(dig.y) + 0.5 - player.y).powi(2)
        + (f64::from(dig.z) + 0.5 - player.z).powi(2);
    if distance_squared > 36.0 {
        return Err(CodecError::InvalidValue("block is outside interaction range").into());
    }
    let mut state = world.block_state(dig.x, dig.y, dig.z).await?;
    let mut changed_slots = Vec::new();
    match dig.status {
        0 => {
            let minimum_duration = match state {
                terrain::GRASS => std::time::Duration::from_millis(900),
                terrain::DIRT => std::time::Duration::from_millis(750),
                terrain::STONE => std::time::Duration::from_millis(7500),
                _ => std::time::Duration::ZERO,
            };
            *active = (state != terrain::AIR).then_some(ActiveDig {
                x: dig.x,
                y: dig.y,
                z: dig.z,
                started: Instant::now(),
                minimum_duration,
            });
        }
        1 => *active = None,
        2 => {
            let allowed = active.as_ref().is_some_and(|active| {
                (active.x, active.y, active.z) == (dig.x, dig.y, dig.z)
                    && active.started.elapsed() + std::time::Duration::from_millis(50)
                        >= active.minimum_duration
            });
            if allowed {
                let drop = match state {
                    terrain::GRASS | terrain::DIRT => Some(28),
                    terrain::STONE => Some(35),
                    _ => None,
                };
                world.set_block(dig.x, dig.y, dig.z, terrain::AIR).await?;
                survival::add_exhaustion(player, 0.005);
                state = terrain::AIR;
                if let Some(item) = drop {
                    let (_, changed) = player.inventory.add(item, 1);
                    changed_slots = changed;
                }
            }
            *active = None;
        }
        _ => return Err(CodecError::InvalidValue("invalid digging status").into()),
    }
    transport
        .write_frame(
            play::SERVER_ACKNOWLEDGE_DIGGING_ID,
            &play::encode_sequence(dig.sequence),
        )
        .await?;
    transport
        .write_frame(
            play::SERVER_BLOCK_CHANGE_ID,
            &play::encode_block_change(dig.x, dig.y, dig.z, state),
        )
        .await?;
    for slot in changed_slots {
        sync_inventory_slot(transport, player, slot).await?;
    }
    Ok(())
}

async fn handle_block_place(
    transport: &mut ServerTransport,
    world: &Arc<World>,
    player: &mut PlayerState,
    place: play::BlockPlace,
) -> Result<(), ConnectionError> {
    let (target_x, target_y, target_z) = if place.inside_block {
        (place.x, place.y, place.z)
    } else {
        match place.direction {
            0 => (place.x, place.y - 1, place.z),
            1 => (place.x, place.y + 1, place.z),
            2 => (place.x, place.y, place.z - 1),
            3 => (place.x, place.y, place.z + 1),
            4 => (place.x - 1, place.y, place.z),
            5 => (place.x + 1, place.y, place.z),
            _ => unreachable!("validated block direction"),
        }
    };
    let reach = (f64::from(place.x) + 0.5 - player.x).powi(2)
        + (f64::from(place.y) + 0.5 - player.y).powi(2)
        + (f64::from(place.z) + 0.5 - player.z).powi(2);
    let target_reach = (f64::from(target_x) + 0.5 - player.x).powi(2)
        + (f64::from(target_y) + 0.5 - player.y).powi(2)
        + (f64::from(target_z) + 0.5 - player.z).powi(2);
    let stack = player.inventory.selected_slot();
    let block_state = match stack.item_id {
        28 => Some(terrain::DIRT),
        35 => Some(14),
        _ => None,
    };
    let mut current = world.block_state(target_x, target_y, target_z).await?;
    let intersects_player =
        block_intersects_player((target_x, target_y, target_z), player.x, player.y, player.z);
    let allowed = place.hand == 0
        && !place.world_border_hit
        && reach <= 36.0
        && target_reach <= 36.0
        && stack.count > 0
        && block_state.is_some()
        && current == terrain::AIR
        && !intersects_player;
    if allowed {
        let new_state = block_state.expect("checked placement block");
        world
            .set_block(target_x, target_y, target_z, new_state)
            .await?;
        let selected = player.inventory.selected_slot_mut();
        selected.count -= 1;
        if selected.count == 0 {
            selected.item_id = 0;
        }
        current = new_state;
    }
    transport
        .write_frame(
            play::SERVER_ACKNOWLEDGE_DIGGING_ID,
            &play::encode_sequence(place.sequence),
        )
        .await?;
    transport
        .write_frame(
            play::SERVER_BLOCK_CHANGE_ID,
            &play::encode_block_change(target_x, target_y, target_z, current),
        )
        .await?;
    if allowed {
        sync_inventory_slot(transport, player, usize::from(player.inventory.selected)).await?;
    }
    Ok(())
}

fn block_intersects_player(block: (i32, i32, i32), x: f64, y: f64, z: f64) -> bool {
    f64::from(block.0) < x + 0.3
        && f64::from(block.0 + 1) > x - 0.3
        && f64::from(block.1) < y + 1.8
        && f64::from(block.1 + 1) > y
        && f64::from(block.2) < z + 0.3
        && f64::from(block.2 + 1) > z - 0.3
}

async fn sync_inventory_slot(
    transport: &mut ServerTransport,
    player: &PlayerState,
    slot: usize,
) -> Result<(), ConnectionError> {
    let stack = player.inventory.hotbar[slot];
    transport
        .write_frame(
            play::SERVER_SET_PLAYER_INVENTORY_ID,
            &play::encode_player_inventory_slot(slot as i32, stack.item_id, stack.count),
        )
        .await?;
    Ok(())
}

async fn update_chunks(
    transport: &mut ServerTransport,
    center: (i32, i32),
    world: &Arc<World>,
    view_distance: u8,
    loaded: &mut HashSet<(i32, i32)>,
) -> Result<(), ConnectionError> {
    let mut view = PacketWriter::new();
    view.put_varint(center.0);
    view.put_varint(center.1);
    transport
        .write_frame(play::SERVER_UPDATE_VIEW_POSITION_ID, &view.into_inner())
        .await?;

    let area: HashSet<_> = terrain::chunk_area(center.0, center.1, view_distance)
        .into_iter()
        .collect();
    let removals: Vec<_> = loaded.difference(&area).copied().collect();
    for (x, z) in removals {
        let mut payload = PacketWriter::new();
        payload.put_i32(x);
        payload.put_i32(z);
        transport
            .write_frame(play::SERVER_UNLOAD_CHUNK_ID, &payload.into_inner())
            .await?;
    }
    let additions: Vec<_> = terrain::chunk_area(center.0, center.1, view_distance)
        .into_iter()
        .filter(|chunk| !loaded.contains(chunk))
        .collect();
    if !additions.is_empty() {
        transport
            .write_frame(play::SERVER_CHUNK_BATCH_START_ID, &[])
            .await?;
        for (x, z) in &additions {
            let packet = world.chunk_packet(*x, *z).await?;
            transport
                .write_frame(play::SERVER_CHUNK_ID, &packet)
                .await?;
        }
        let mut finished = PacketWriter::new();
        finished.put_varint(additions.len() as i32);
        transport
            .write_frame(play::SERVER_CHUNK_BATCH_FINISHED_ID, &finished.into_inner())
            .await?;
    }
    *loaded = area;
    Ok(())
}

#[derive(Clone, Copy, Debug, Default)]
struct MovementUpdate {
    corrected: bool,
    health_changed: bool,
    died: bool,
}

async fn apply_movement(
    world: &Arc<World>,
    state: &mut PlayerState,
    movement: play::PlayerMovement,
    fall_distance: &mut f64,
) -> Result<MovementUpdate, ConnectionError> {
    let x = movement.x.unwrap_or(state.x);
    let y = movement.y.unwrap_or(state.y);
    let z = movement.z.unwrap_or(state.z);
    let yaw = movement.yaw.unwrap_or(state.yaw);
    let pitch = movement.pitch.unwrap_or(state.pitch);
    if !valid_position(x, y, z) || !yaw.is_finite() || !pitch.is_finite() {
        return Err(ConnectionError::InvalidMovement);
    }
    let distance_squared = (x - state.x).powi(2) + (y - state.y).powi(2) + (z - state.z).powi(2);
    if distance_squared > 1024.0 || world.player_collides(x, y, z).await? {
        state.yaw = yaw;
        state.pitch = pitch;
        return Ok(MovementUpdate {
            corrected: true,
            health_changed: false,
            died: false,
        });
    }

    let supported = world.is_supported(x, y, z).await?;
    let on_ground = movement.on_ground && supported;
    let mut health_changed = false;
    let mut died = false;
    if y < state.y {
        *fall_distance += state.y - y;
    }
    if on_ground {
        if state.game_mode == 0 && *fall_distance > 3.0 && state.health > 0.0 {
            let previous_health = state.health;
            state.health = (state.health - fall_damage(*fall_distance)).max(0.0);
            health_changed = state.health != previous_health;
            died = state.health == 0.0;
        }
        *fall_distance = 0.0;
    }
    state.x = x;
    state.y = y;
    state.z = z;
    state.yaw = yaw;
    state.pitch = pitch;
    state.on_ground = on_ground;
    Ok(MovementUpdate {
        corrected: false,
        health_changed,
        died,
    })
}

fn fall_damage(distance: f64) -> f32 {
    if distance > 3.0 {
        (distance.floor() - 3.0) as f32
    } else {
        0.0
    }
}

async fn authenticate_online(
    transport: &mut ServerTransport,
    login: &LoginService,
    peer_ip: IpAddr,
    username: &str,
) -> Result<Option<GameProfile>, ConnectionError> {
    let public_key = login
        .public_key_der()
        .ok_or(ConnectionError::MissingEncryptionKey)?;
    let verify_token = login.generate_verify_token();
    let mut request = PacketWriter::new();
    request.put_string("", 20)?;
    request.put_byte_array(public_key)?;
    request.put_byte_array(&verify_token)?;
    request.put_bool(true);
    transport
        .write_frame(ENCRYPTION_REQUEST_ID, &request.into_inner())
        .await?;

    let response = read_required_frame(transport).await?;
    expect_packet(&response, ENCRYPTION_RESPONSE_ID)?;
    let response = EncryptionResponse::decode(&response.payload)?;
    let shared_secret = match login.decrypt_shared_secret(&response, &verify_token) {
        Ok(secret) => secret,
        Err(error) => {
            debug!(%error, "encryption handshake failed");
            send_login_disconnect(transport, "Encryption validation failed".to_owned()).await?;
            return Ok(None);
        }
    };
    transport.enable_encryption(shared_secret)?;

    match login.authenticate(username, &shared_secret, peer_ip).await {
        Ok(profile) => Ok(Some(profile)),
        Err(AuthenticationError::Denied) => {
            send_login_disconnect(transport, "Failed to verify username".to_owned()).await?;
            Ok(None)
        }
        Err(error) => {
            warn!(%error, "Mojang authentication failed");
            send_login_disconnect(transport, "Authentication service unavailable".to_owned())
                .await?;
            Ok(None)
        }
    }
}

async fn send_login_disconnect(
    transport: &mut ServerTransport,
    reason: String,
) -> Result<(), ConnectionError> {
    let reason = serde_json::to_string(&json!({ "text": reason }))?;
    let mut payload = PacketWriter::new();
    payload.put_string(&reason, MAX_STRING_CHARS)?;
    transport
        .write_frame(LOGIN_DISCONNECT_ID, &payload.into_inner())
        .await?;
    Ok(())
}

async fn read_required_frame(transport: &mut ServerTransport) -> Result<Frame, ConnectionError> {
    transport
        .read_frame()
        .await?
        .ok_or(ConnectionError::UnexpectedEof)
}

fn expect_packet(frame: &Frame, expected: i32) -> Result<(), ConnectionError> {
    if frame.id == expected {
        Ok(())
    } else {
        Err(ConnectionError::UnexpectedPacket {
            expected,
            actual: frame.id,
        })
    }
}

#[derive(Debug, Error)]
pub enum ConnectionError {
    #[error(transparent)]
    Codec(#[from] CodecError),
    #[error(transparent)]
    Transport(#[from] TransportError),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("could not serialize packet: {0}")]
    Json(#[from] serde_json::Error),
    #[error("connection closed before a required packet arrived")]
    UnexpectedEof,
    #[error("expected packet {expected}, received {actual}")]
    UnexpectedPacket { expected: i32, actual: i32 },
    #[error("connection timed out")]
    Timeout,
    #[error("online mode has no encryption key")]
    MissingEncryptionKey,
    #[error("client does not know the vanilla 1.21.11 core pack")]
    MissingVanillaKnownPack,
    #[error("unexpected configuration packet {0}")]
    UnexpectedConfigurationPacket(i32),
    #[error("keep-alive response timed out")]
    KeepAliveTimeout,
    #[error("unexpected keep-alive response {0}")]
    InvalidKeepAlive(i64),
    #[error(transparent)]
    World(#[from] WorldError),
    #[error("unexpected teleport confirmation {0}")]
    InvalidTeleport(i32),
    #[error("movement arrived before the initial teleport was confirmed")]
    MovementBeforeTeleport,
    #[error("block action arrived before the initial teleport was confirmed")]
    ActionBeforeTeleport,
    #[error("movement contains an invalid position or rotation")]
    InvalidMovement,
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;

    use rand::rngs::OsRng;
    use rsa::{Pkcs1v15Encrypt, RsaPublicKey, pkcs8::DecodePublicKey};
    use serde_json::Value;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
        task::JoinHandle,
    };
    use uuid::Uuid;

    use crate::authentication::server_id_hash;

    use super::*;

    #[test]
    fn block_placement_cannot_intersect_the_player() {
        assert!(block_intersects_player((0, 65, 0), 0.5, 65.0, 0.5));
        assert!(!block_intersects_player((1, 65, 0), 0.5, 65.0, 0.5));
        assert!(!block_intersects_player((0, 67, 0), 0.5, 65.0, 0.5));
    }

    #[test]
    fn calculates_fall_damage_only_after_three_blocks() {
        assert_eq!(fall_damage(3.99), 0.0);
        assert_eq!(fall_damage(4.0), 1.0);
        assert_eq!(fall_damage(23.0), 20.0);
    }

    #[tokio::test]
    async fn movement_rejects_collisions_and_applies_landing_damage() {
        let config = crate::config::WorldConfig {
            path: std::env::temp_dir().join(format!("rustmc-movement-{}", rand::random::<u64>())),
            ..crate::config::WorldConfig::default()
        };
        let world = Arc::new(World::open(config).unwrap());
        let mut state = world.load_player(Uuid::from_bytes([3; 16])).await.unwrap();
        let mut distance = 0.0;
        let collision = play::PlayerMovement {
            x: Some(0.5),
            y: Some(64.0),
            z: Some(0.5),
            on_ground: true,
            ..play::PlayerMovement::default()
        };
        let update = apply_movement(&world, &mut state, collision, &mut distance)
            .await
            .unwrap();
        assert!(update.corrected);
        assert_eq!(state.y, 65.0);

        state.y = 69.0;
        state.on_ground = false;
        let landing = play::PlayerMovement {
            x: Some(0.5),
            y: Some(65.0),
            z: Some(0.5),
            on_ground: true,
            ..play::PlayerMovement::default()
        };
        let update = apply_movement(&world, &mut state, landing, &mut distance)
            .await
            .unwrap();
        assert!(!update.corrected);
        assert!(update.health_changed);
        assert_eq!(state.health, 19.0);
        assert!(state.on_ground);
        assert_eq!(distance, 0.0);
        std::fs::remove_dir_all(world.root()).unwrap();
    }

    #[tokio::test]
    async fn serves_status_and_pong_over_tcp() {
        let (address, server, world) = spawn_server().await;
        let stream = TcpStream::connect(address).await.unwrap();
        let mut client = Transport::new(stream, 64 * 1024);
        send_handshake(&mut client, address, 1).await;
        client.write_frame(STATUS_REQUEST_ID, &[]).await.unwrap();

        let response = client.read_frame().await.unwrap().unwrap();
        assert_eq!(response.id, STATUS_RESPONSE_ID);
        let mut reader = PacketReader::new(&response.payload);
        let status: Value =
            serde_json::from_str(&reader.read_string(MAX_STRING_CHARS).unwrap()).unwrap();
        reader.finish().unwrap();
        assert_eq!(status["version"]["name"], GAME_VERSION);
        assert_eq!(status["version"]["protocol"], PROTOCOL_VERSION);
        assert_eq!(status["players"]["online"], 0);

        let ping_value = 0x1020_3040_5060_7080_u64 as i64;
        let mut ping = PacketWriter::new();
        ping.put_i64(ping_value);
        client
            .write_frame(PING_REQUEST_ID, &ping.into_inner())
            .await
            .unwrap();

        let pong = client.read_frame().await.unwrap().unwrap();
        assert_eq!(pong.id, PONG_RESPONSE_ID);
        let mut reader = PacketReader::new(&pong.payload);
        assert_eq!(reader.read_i64().unwrap(), ping_value);
        reader.finish().unwrap();
        server.await.unwrap().unwrap();
        std::fs::remove_dir_all(world.root()).unwrap();
    }

    #[tokio::test]
    async fn completes_compressed_offline_login() {
        let (address, server, world) = spawn_server().await;
        let stream = TcpStream::connect(address).await.unwrap();
        let mut client = Transport::new(stream, 64 * 1024);
        send_handshake(&mut client, address, 2).await;

        let username = "Test_Player";
        let mut start = PacketWriter::new();
        start.put_string(username, 16).unwrap();
        start.put_uuid(Uuid::from_bytes([9; 16]));
        client
            .write_frame(LOGIN_START_ID, &start.into_inner())
            .await
            .unwrap();

        let compression = client.read_frame().await.unwrap().unwrap();
        assert_eq!(compression.id, SET_COMPRESSION_ID);
        let mut reader = PacketReader::new(&compression.payload);
        let threshold = reader.read_varint().unwrap();
        reader.finish().unwrap();
        assert_eq!(threshold, 8);
        client.enable_compression(threshold as usize);

        let success = client.read_frame().await.unwrap().unwrap();
        assert_eq!(success.id, LOGIN_SUCCESS_ID);
        let mut reader = PacketReader::new(&success.payload);
        assert_eq!(reader.read_uuid().unwrap(), offline_uuid(username));
        assert_eq!(reader.read_string(16).unwrap(), username);
        assert_eq!(reader.read_varint().unwrap(), 0);
        reader.finish().unwrap();

        client
            .write_frame(LOGIN_ACKNOWLEDGED_ID, &[])
            .await
            .unwrap();
        complete_configuration_and_play(&mut client).await;
        let mut movement = PacketWriter::new();
        movement.put_f64(20.5);
        movement.put_f64(65.0);
        movement.put_f64(-8.25);
        movement.put_u8(1);
        client
            .write_frame(play::CLIENT_POSITION_ID, &movement.into_inner())
            .await
            .unwrap();
        let view = client.read_frame().await.unwrap().unwrap();
        assert_eq!(view.id, play::SERVER_UPDATE_VIEW_POSITION_ID);
        for _ in 0..9 {
            let unload = client.read_frame().await.unwrap().unwrap();
            assert_eq!(unload.id, play::SERVER_UNLOAD_CHUNK_ID);
        }
        let start = client.read_frame().await.unwrap().unwrap();
        assert_eq!(start.id, play::SERVER_CHUNK_BATCH_START_ID);
        for _ in 0..9 {
            let chunk = client.read_frame().await.unwrap().unwrap();
            assert_eq!(chunk.id, play::SERVER_CHUNK_ID);
        }
        let finished = client.read_frame().await.unwrap().unwrap();
        assert_eq!(finished.id, play::SERVER_CHUNK_BATCH_FINISHED_ID);

        let mut start_dig = PacketWriter::new();
        start_dig.put_varint(0);
        start_dig.put_position(20, 64, -9);
        start_dig.put_i8(0);
        start_dig.put_varint(7);
        client
            .write_frame(play::CLIENT_BLOCK_DIG_ID, &start_dig.into_inner())
            .await
            .unwrap();
        let acknowledged = client.read_frame().await.unwrap().unwrap();
        assert_eq!(acknowledged.id, play::SERVER_ACKNOWLEDGE_DIGGING_ID);
        let block = client.read_frame().await.unwrap().unwrap();
        assert_eq!(block.id, play::SERVER_BLOCK_CHANGE_ID);
        tokio::time::sleep(std::time::Duration::from_millis(950)).await;
        let mut finish_dig = PacketWriter::new();
        finish_dig.put_varint(2);
        finish_dig.put_position(20, 64, -9);
        finish_dig.put_i8(0);
        finish_dig.put_varint(8);
        client
            .write_frame(play::CLIENT_BLOCK_DIG_ID, &finish_dig.into_inner())
            .await
            .unwrap();
        let acknowledged = client.read_frame().await.unwrap().unwrap();
        assert_eq!(acknowledged.id, play::SERVER_ACKNOWLEDGE_DIGGING_ID);
        let block = client.read_frame().await.unwrap().unwrap();
        assert_eq!(block.id, play::SERVER_BLOCK_CHANGE_ID);
        let mut reader = PacketReader::new(&block.payload);
        assert_eq!(reader.read_position().unwrap(), (20, 64, -9));
        assert_eq!(reader.read_varint().unwrap(), 0);
        reader.finish().unwrap();
        let inventory = client.read_frame().await.unwrap().unwrap();
        assert_eq!(inventory.id, play::SERVER_SET_PLAYER_INVENTORY_ID);
        let mut reader = PacketReader::new(&inventory.payload);
        assert_eq!(reader.read_varint().unwrap(), 0);
        assert_eq!(reader.read_varint().unwrap(), 1);
        assert_eq!(reader.read_varint().unwrap(), 28);
        assert_eq!(reader.read_varint().unwrap(), 0);
        assert_eq!(reader.read_varint().unwrap(), 0);
        reader.finish().unwrap();

        let mut place = PacketWriter::new();
        place.put_varint(0);
        place.put_position(21, 64, -9);
        place.put_varint(1);
        place.put_f32(0.5);
        place.put_f32(0.5);
        place.put_f32(0.5);
        place.put_bool(false);
        place.put_bool(false);
        place.put_varint(9);
        client
            .write_frame(play::CLIENT_BLOCK_PLACE_ID, &place.into_inner())
            .await
            .unwrap();
        let acknowledged = client.read_frame().await.unwrap().unwrap();
        assert_eq!(acknowledged.id, play::SERVER_ACKNOWLEDGE_DIGGING_ID);
        let block = client.read_frame().await.unwrap().unwrap();
        assert_eq!(block.id, play::SERVER_BLOCK_CHANGE_ID);
        let mut reader = PacketReader::new(&block.payload);
        assert_eq!(reader.read_position().unwrap(), (21, 65, -9));
        assert_eq!(reader.read_varint().unwrap(), 10);
        reader.finish().unwrap();
        let inventory = client.read_frame().await.unwrap().unwrap();
        assert_eq!(inventory.id, play::SERVER_SET_PLAYER_INVENTORY_ID);
        let mut reader = PacketReader::new(&inventory.payload);
        assert_eq!(reader.read_varint().unwrap(), 0);
        assert_eq!(reader.read_varint().unwrap(), 0);
        reader.finish().unwrap();
        drop(client);
        server.await.unwrap().unwrap();
        let saved = world.load_player(offline_uuid(username)).await.unwrap();
        assert_eq!(saved.x, 20.5);
        assert_eq!(saved.z, -8.25);
        assert_eq!(saved.food, 20);
        assert_eq!(world.block_state(20, 64, -9).await.unwrap(), 0);
        assert_eq!(world.block_state(21, 65, -9).await.unwrap(), 10);
        assert!(saved.inventory.selected_slot().is_empty());
        std::fs::remove_dir_all(world.root()).unwrap();
    }

    #[tokio::test]
    async fn falls_to_death_and_respawns_with_a_fresh_state() {
        let (address, server, world) = spawn_server().await;
        let stream = TcpStream::connect(address).await.unwrap();
        let mut client = Transport::new(stream, 64 * 1024);
        send_handshake(&mut client, address, 2).await;
        let username = "Falling_Player";
        let mut start = PacketWriter::new();
        start.put_string(username, 16).unwrap();
        start.put_uuid(Uuid::from_bytes([11; 16]));
        client
            .write_frame(LOGIN_START_ID, &start.into_inner())
            .await
            .unwrap();
        let compression = client.read_frame().await.unwrap().unwrap();
        let mut reader = PacketReader::new(&compression.payload);
        let threshold = reader.read_varint().unwrap();
        reader.finish().unwrap();
        client.enable_compression(threshold as usize);
        assert_eq!(
            client.read_frame().await.unwrap().unwrap().id,
            LOGIN_SUCCESS_ID
        );
        client
            .write_frame(LOGIN_ACKNOWLEDGED_ID, &[])
            .await
            .unwrap();
        complete_configuration_and_play(&mut client).await;

        for (y, on_ground) in [(88.0, false), (65.0, true)] {
            let mut movement = PacketWriter::new();
            movement.put_f64(0.5);
            movement.put_f64(y);
            movement.put_f64(0.5);
            movement.put_u8(u8::from(on_ground));
            client
                .write_frame(play::CLIENT_POSITION_ID, &movement.into_inner())
                .await
                .unwrap();
        }
        let health = client.read_frame().await.unwrap().unwrap();
        assert_eq!(health.id, play::SERVER_UPDATE_HEALTH_ID);
        let mut reader = PacketReader::new(&health.payload);
        assert_eq!(reader.read_f32().unwrap(), 0.0);
        let death = client.read_frame().await.unwrap().unwrap();
        assert_eq!(death.id, play::SERVER_DEATH_COMBAT_EVENT_ID);
        let mut reader = PacketReader::new(&death.payload);
        assert_eq!(reader.read_varint().unwrap(), 1);
        assert_eq!(reader.read_u8().unwrap(), 10);

        let mut command = PacketWriter::new();
        command.put_varint(0);
        client
            .write_frame(play::CLIENT_CLIENT_COMMAND_ID, &command.into_inner())
            .await
            .unwrap();
        for expected in [
            play::SERVER_RESPAWN_ID,
            play::SERVER_SPAWN_POSITION_ID,
            play::SERVER_ABILITIES_ID,
            play::SERVER_UPDATE_HEALTH_ID,
        ] {
            let frame = client.read_frame().await.unwrap().unwrap();
            assert_eq!(frame.id, expected);
            if expected == play::SERVER_UPDATE_HEALTH_ID {
                let mut reader = PacketReader::new(&frame.payload);
                assert_eq!(reader.read_f32().unwrap(), 20.0);
                assert_eq!(reader.read_varint().unwrap(), 20);
                assert_eq!(reader.read_f32().unwrap(), 5.0);
                reader.finish().unwrap();
            }
        }
        for _ in 0..9 {
            assert_eq!(
                client.read_frame().await.unwrap().unwrap().id,
                play::SERVER_SET_PLAYER_INVENTORY_ID
            );
        }
        assert_eq!(
            client.read_frame().await.unwrap().unwrap().id,
            play::SERVER_HELD_ITEM_SLOT_ID
        );
        let position = client.read_frame().await.unwrap().unwrap();
        assert_eq!(position.id, play::SERVER_POSITION_ID);
        let mut reader = PacketReader::new(&position.payload);
        let teleport_id = reader.read_varint().unwrap();
        let mut confirmation = PacketWriter::new();
        confirmation.put_varint(teleport_id);
        client
            .write_frame(play::CLIENT_TELEPORT_CONFIRM_ID, &confirmation.into_inner())
            .await
            .unwrap();
        assert_eq!(
            client.read_frame().await.unwrap().unwrap().id,
            play::SERVER_UPDATE_VIEW_POSITION_ID
        );
        assert_eq!(
            client.read_frame().await.unwrap().unwrap().id,
            play::SERVER_CHUNK_BATCH_START_ID
        );
        for _ in 0..25 {
            assert_eq!(
                client.read_frame().await.unwrap().unwrap().id,
                play::SERVER_CHUNK_ID
            );
        }
        assert_eq!(
            client.read_frame().await.unwrap().unwrap().id,
            play::SERVER_CHUNK_BATCH_FINISHED_ID
        );
        drop(client);
        server.await.unwrap().unwrap();
        let saved = world.load_player(offline_uuid(username)).await.unwrap();
        assert_eq!(saved.health, 20.0);
        assert_eq!(saved.y, 65.0);
        assert!(saved.inventory.selected_slot().is_empty());
        std::fs::remove_dir_all(world.root()).unwrap();
    }

    #[tokio::test]
    async fn starvation_tick_produces_health_and_death_packets() {
        let (address, server, world) = spawn_server().await;
        let username = "Hungry_Player";
        let uuid = offline_uuid(username);
        let mut state = world.spawn_state();
        state.food = 0;
        state.saturation = 0.0;
        state.health = 1.0;
        state.food_tick_timer = 79;
        world.save_player(uuid, state).await.unwrap();
        let mut client = connect_offline(address, username).await;
        complete_configuration_and_play(&mut client).await;

        let health = client.read_frame().await.unwrap().unwrap();
        assert_eq!(health.id, play::SERVER_UPDATE_HEALTH_ID);
        let mut reader = PacketReader::new(&health.payload);
        assert_eq!(reader.read_f32().unwrap(), 0.0);
        assert_eq!(reader.read_varint().unwrap(), 0);
        assert_eq!(reader.read_f32().unwrap(), 0.0);
        reader.finish().unwrap();
        let death = client.read_frame().await.unwrap().unwrap();
        assert_eq!(death.id, play::SERVER_DEATH_COMBAT_EVENT_ID);
        assert!(
            death
                .payload
                .windows(b"death.attack.starve".len())
                .any(|window| window == b"death.attack.starve")
        );
        drop(client);
        server.await.unwrap().unwrap();
        assert_eq!(world.load_player(uuid).await.unwrap().health, 0.0);
        std::fs::remove_dir_all(world.root()).unwrap();
    }

    #[tokio::test]
    async fn completes_encrypted_online_login() {
        let profile_uuid = Uuid::parse_str("069a79f4-44e9-4726-a5be-fca90e38aaf5").unwrap();
        let (session_url, session_server) = spawn_session_server(profile_uuid).await;
        let config = Config {
            login: crate::config::LoginConfig {
                compression_threshold: 8,
                ..crate::config::LoginConfig::default()
            },
            ..Config::default()
        };
        let login =
            LoginService::new_with_session_server(config.login.clone(), session_url).unwrap();
        let (address, server, world) = spawn_server_with_login(config, login).await;
        let stream = TcpStream::connect(address).await.unwrap();
        let mut client = Transport::new(stream, 64 * 1024);
        send_handshake(&mut client, address, 2).await;

        let username = "Test_Player";
        let mut start = PacketWriter::new();
        start.put_string(username, 16).unwrap();
        start.put_uuid(Uuid::from_bytes([9; 16]));
        client
            .write_frame(LOGIN_START_ID, &start.into_inner())
            .await
            .unwrap();

        let request = client.read_frame().await.unwrap().unwrap();
        assert_eq!(request.id, ENCRYPTION_REQUEST_ID);
        let mut reader = PacketReader::new(&request.payload);
        assert_eq!(reader.read_string(20).unwrap(), "");
        let public_key_der = reader.read_byte_array(1024).unwrap();
        let verify_token = reader.read_byte_array(64).unwrap();
        assert!(reader.read_bool().unwrap());
        reader.finish().unwrap();

        let shared_secret = [42; 16];
        let expected_server_id = server_id_hash("", &shared_secret, &public_key_der);
        let public_key = RsaPublicKey::from_public_key_der(&public_key_der).unwrap();
        let encrypted_secret = public_key
            .encrypt(&mut OsRng, Pkcs1v15Encrypt, &shared_secret)
            .unwrap();
        let encrypted_token = public_key
            .encrypt(&mut OsRng, Pkcs1v15Encrypt, &verify_token)
            .unwrap();
        let mut response = PacketWriter::new();
        response.put_byte_array(&encrypted_secret).unwrap();
        response.put_byte_array(&encrypted_token).unwrap();
        client
            .write_frame(ENCRYPTION_RESPONSE_ID, &response.into_inner())
            .await
            .unwrap();
        client.enable_encryption(shared_secret).unwrap();

        let compression = match client.read_frame().await.unwrap() {
            Some(frame) => frame,
            None => {
                let result = server.await.unwrap();
                panic!("server closed login connection: {result:?}");
            }
        };
        assert_eq!(compression.id, SET_COMPRESSION_ID);
        let mut reader = PacketReader::new(&compression.payload);
        let threshold = reader.read_varint().unwrap();
        reader.finish().unwrap();
        assert_eq!(threshold, 8);
        client.enable_compression(threshold as usize);

        let success = client.read_frame().await.unwrap().unwrap();
        assert_eq!(success.id, LOGIN_SUCCESS_ID);
        let mut reader = PacketReader::new(&success.payload);
        assert_eq!(reader.read_uuid().unwrap(), profile_uuid);
        assert_eq!(reader.read_string(16).unwrap(), username);
        assert_eq!(reader.read_varint().unwrap(), 0);
        reader.finish().unwrap();

        client
            .write_frame(LOGIN_ACKNOWLEDGED_ID, &[])
            .await
            .unwrap();
        complete_configuration_and_play(&mut client).await;
        drop(client);
        server.await.unwrap().unwrap();
        let request_line = session_server.await.unwrap();
        assert!(request_line.contains("username=Test_Player"));
        assert!(request_line.contains(&format!("serverId={expected_server_id}")));
        std::fs::remove_dir_all(world.root()).unwrap();
    }

    async fn connect_offline(address: SocketAddr, username: &str) -> ServerTransport {
        let stream = TcpStream::connect(address).await.unwrap();
        let mut client = Transport::new(stream, 64 * 1024);
        send_handshake(&mut client, address, 2).await;
        let mut start = PacketWriter::new();
        start.put_string(username, 16).unwrap();
        start.put_uuid(offline_uuid(username));
        client
            .write_frame(LOGIN_START_ID, &start.into_inner())
            .await
            .unwrap();
        let compression = client.read_frame().await.unwrap().unwrap();
        assert_eq!(compression.id, SET_COMPRESSION_ID);
        let mut reader = PacketReader::new(&compression.payload);
        let threshold = reader.read_varint().unwrap();
        reader.finish().unwrap();
        client.enable_compression(threshold as usize);
        assert_eq!(
            client.read_frame().await.unwrap().unwrap().id,
            LOGIN_SUCCESS_ID
        );
        client
            .write_frame(LOGIN_ACKNOWLEDGED_ID, &[])
            .await
            .unwrap();
        client
    }

    async fn complete_configuration_and_play(client: &mut ServerTransport) {
        let select = client.read_frame().await.unwrap().unwrap();
        assert_eq!(select.id, configuration::SERVER_SELECT_KNOWN_PACKS_ID);
        let packs = configuration::decode_known_packs(&select.payload).unwrap();
        assert_eq!(packs, vec![configuration::KnownPack::vanilla()]);
        client
            .write_frame(
                configuration::CLIENT_SELECT_KNOWN_PACKS_ID,
                &configuration::encode_known_packs(&packs).unwrap(),
            )
            .await
            .unwrap();

        for expected in [
            configuration::SERVER_FEATURE_FLAGS_ID,
            configuration::SERVER_TAGS_ID,
            configuration::SERVER_FINISH_CONFIGURATION_ID,
        ] {
            let frame = client.read_frame().await.unwrap().unwrap();
            assert_eq!(frame.id, expected);
        }
        client
            .write_frame(configuration::CLIENT_FINISH_CONFIGURATION_ID, &[])
            .await
            .unwrap();

        let login = client.read_frame().await.unwrap().unwrap();
        assert_eq!(login.id, play::SERVER_LOGIN_ID);
        let mut reader = PacketReader::new(&login.payload);
        assert_eq!(reader.read_i32().unwrap(), 1);
        assert!(!reader.read_bool().unwrap());

        for expected in [
            play::SERVER_SPAWN_POSITION_ID,
            play::SERVER_ABILITIES_ID,
            play::SERVER_UPDATE_HEALTH_ID,
        ] {
            let frame = client.read_frame().await.unwrap().unwrap();
            assert_eq!(frame.id, expected);
        }
        for slot in 0..9 {
            let frame = client.read_frame().await.unwrap().unwrap();
            assert_eq!(frame.id, play::SERVER_SET_PLAYER_INVENTORY_ID);
            let mut reader = PacketReader::new(&frame.payload);
            assert_eq!(reader.read_varint().unwrap(), slot);
            assert_eq!(reader.read_varint().unwrap(), 0);
            reader.finish().unwrap();
        }
        let held = client.read_frame().await.unwrap().unwrap();
        assert_eq!(held.id, play::SERVER_HELD_ITEM_SLOT_ID);
        for expected in [
            play::SERVER_POSITION_ID,
            play::SERVER_UPDATE_VIEW_POSITION_ID,
        ] {
            let frame = client.read_frame().await.unwrap().unwrap();
            assert_eq!(frame.id, expected);
            if expected == play::SERVER_POSITION_ID {
                let mut reader = PacketReader::new(&frame.payload);
                let teleport_id = reader.read_varint().unwrap();
                let mut confirmation = PacketWriter::new();
                confirmation.put_varint(teleport_id);
                client
                    .write_frame(play::CLIENT_TELEPORT_CONFIRM_ID, &confirmation.into_inner())
                    .await
                    .unwrap();
            }
        }
        let batch_start = client.read_frame().await.unwrap().unwrap();
        assert_eq!(batch_start.id, play::SERVER_CHUNK_BATCH_START_ID);
        let mut chunks = HashSet::new();
        loop {
            let frame = client.read_frame().await.unwrap().unwrap();
            if frame.id == play::SERVER_CHUNK_ID {
                let mut reader = PacketReader::new(&frame.payload);
                let x = reader.read_i32().unwrap();
                let z = reader.read_i32().unwrap();
                assert!(chunks.insert((x, z)));
            } else if frame.id == play::SERVER_CHUNK_BATCH_FINISHED_ID {
                let mut reader = PacketReader::new(&frame.payload);
                assert_eq!(reader.read_varint().unwrap() as usize, chunks.len());
                reader.finish().unwrap();
                break;
            } else {
                panic!("unexpected packet in chunk batch: {}", frame.id);
            }
        }
        assert_eq!(chunks.len(), 25);
        let mut batch_received = PacketWriter::new();
        batch_received.put_f32(64.0);
        client
            .write_frame(
                play::CLIENT_CHUNK_BATCH_RECEIVED_ID,
                &batch_received.into_inner(),
            )
            .await
            .unwrap();

        let keep_alive = client.read_frame().await.unwrap().unwrap();
        assert_eq!(keep_alive.id, play::SERVER_KEEP_ALIVE_ID);
        let mut reader = PacketReader::new(&keep_alive.payload);
        let value = reader.read_i64().unwrap();
        reader.finish().unwrap();
        let mut response = PacketWriter::new();
        response.put_i64(value);
        client
            .write_frame(play::CLIENT_KEEP_ALIVE_ID, &response.into_inner())
            .await
            .unwrap();
    }

    async fn spawn_session_server(profile_uuid: Uuid) -> (String, JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut buffer = [0; 1024];
            while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                let count = stream.read(&mut buffer).await.unwrap();
                assert_ne!(count, 0);
                request.extend_from_slice(&buffer[..count]);
                assert!(request.len() <= 16 * 1024);
            }
            let request = String::from_utf8(request).unwrap();
            let request_line = request.lines().next().unwrap().to_owned();
            let body = json!({
                "id": profile_uuid,
                "name": "Test_Player",
                "properties": []
            })
            .to_string();
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            stream.write_all(response.as_bytes()).await.unwrap();
            request_line
        });
        (url, task)
    }

    async fn send_handshake(client: &mut ServerTransport, address: SocketAddr, next_state: i32) {
        let mut handshake = PacketWriter::new();
        handshake.put_varint(PROTOCOL_VERSION);
        handshake.put_string("localhost", 255).unwrap();
        handshake.put_u16(address.port());
        handshake.put_varint(next_state);
        client
            .write_frame(HANDSHAKE_PACKET_ID, &handshake.into_inner())
            .await
            .unwrap();
    }

    async fn spawn_server() -> (
        SocketAddr,
        JoinHandle<Result<(), ConnectionError>>,
        Arc<World>,
    ) {
        let config = Config {
            login: crate::config::LoginConfig {
                online_mode: false,
                compression_threshold: 8,
                ..crate::config::LoginConfig::default()
            },
            ..Config::default()
        };
        let login = LoginService::new(config.login.clone()).unwrap();
        spawn_server_with_login(config, login).await
    }

    async fn spawn_server_with_login(
        mut config: Config,
        login: LoginService,
    ) -> (
        SocketAddr,
        JoinHandle<Result<(), ConnectionError>>,
        Arc<World>,
    ) {
        config.world.path =
            std::env::temp_dir().join(format!("rustmc-connection-{}", rand::random::<u64>()));
        config.play.view_distance = 2;
        let world = Arc::new(World::open(config.world.clone()).unwrap());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let login = Arc::new(login);
        let config = Arc::new(config);
        let task_world = world.clone();
        let server = tokio::spawn(async move {
            let (stream, peer) = listener.accept().await.unwrap();
            handle(stream, config, login, task_world, peer.ip()).await
        });
        (address, server, world)
    }
}
