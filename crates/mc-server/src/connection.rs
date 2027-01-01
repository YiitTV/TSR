use std::{collections::HashSet, net::IpAddr, sync::Arc};

use mc_protocol::{
    MAX_STRING_CHARS,
    codec::{CodecError, Frame, PacketReader, PacketWriter},
    configuration,
    registries,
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
    sync::watch,
    task::JoinSet,
    time::{Instant, MissedTickBehavior, interval, timeout},
};
use tracing::{debug, info, warn};

use crate::{
    Config,
    admin::{AdminStore, LoginCheck},
    authentication::{AuthenticationError, LoginService, offline_uuid, valid_username},
    chat, commands, container,
    game_state::{GameMode, GameState, GameSync},
    inventory::ItemStack,
    players::{self, JoinInfo, PlayerCommand, PlayerRegistry},
    spawn_protection::SpawnProtection,
    survival, terrain,
    text::Text,
    world::{Dimension, PlayerState, World, WorldError, valid_position},
};

const STATUS_REQUEST_ID: i32 = 0;
const STATUS_RESPONSE_ID: i32 = 0;
const PING_REQUEST_ID: i32 = 1;
const PONG_RESPONSE_ID: i32 = 1;
const CLIENT_RECIPE_BOOK_CHANGE_SETTINGS_ID: i32 = 0x2d;
const SERVER_RECIPE_BOOK_SETTINGS_ID: i32 = 0x4a;

type ServerTransport = Transport<TcpStream>;

struct ActiveDig {
    x: i32,
    y: i32,
    z: i32,
    started: Instant,
    minimum_duration: std::time::Duration,
}

#[allow(clippy::too_many_arguments)]
pub async fn handle(
    stream: TcpStream,
    config: Arc<Config>,
    login: Arc<LoginService>,
    world: Arc<World>,
    players: Arc<PlayerRegistry>,
    entities: Arc<crate::entities::EntityManager>,
    game: Arc<GameState>,
    admin: Arc<AdminStore>,
    shutdown: watch::Sender<bool>,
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
                    &admin,
                    peer_ip,
                    handshake.protocol_version,
                ),
            )
            .await
            .map_err(|_| ConnectionError::Timeout)??;
            let Some(profile) = profile else {
                return Ok(());
            };
            let (client_view_distance, skin_parts) =
                timeout(config.login_timeout(), handle_configuration(&mut transport))
                    .await
                    .map_err(|_| ConnectionError::Timeout)??;
            handle_play(
                &mut transport,
                config,
                &profile,
                client_view_distance,
                skin_parts,
                world,
                players,
                entities,
                game,
                admin,
                shutdown,
                peer_ip,
            )
            .await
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
    admin: &AdminStore,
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

    match admin.check_login(profile.uuid, &profile.username, peer_ip) {
        LoginCheck::Allowed => {}
        LoginCheck::BannedPlayer { reason } => {
            send_login_disconnect_json(
                transport,
                json!({
                    "translate": "multiplayer.disconnect.banned.reason",
                    "with": [{ "text": reason }]
                }),
            )
            .await?;
            return Ok(None);
        }
        LoginCheck::BannedIp { reason } => {
            send_login_disconnect_json(
                transport,
                json!({
                    "translate": "multiplayer.disconnect.banned_ip.reason",
                    "with": [{ "text": reason }]
                }),
            )
            .await?;
            return Ok(None);
        }
        LoginCheck::NotWhitelisted => {
            send_login_disconnect_json(
                transport,
                json!({ "translate": "multiplayer.disconnect.not_whitelisted" }),
            )
            .await?;
            return Ok(None);
        }
    }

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

async fn handle_configuration(
    transport: &mut ServerTransport,
) -> Result<(Option<u8>, u8), ConnectionError> {
    let vanilla_pack = configuration::KnownPack::vanilla();
    let packs = configuration::encode_known_packs(std::slice::from_ref(&vanilla_pack))?;
    transport
        .write_frame(
            configuration::SERVER_FEATURE_FLAGS_ID,
            &registries::encode_vanilla_feature_flags()?,
        )
        .await?;
    transport
        .write_frame(configuration::SERVER_SELECT_KNOWN_PACKS_ID, &packs)
        .await?;
    let mut finish_sent = false;
    let mut client_view_distance = None;
    let mut skin_parts = crate::players::DEFAULT_SKIN_PARTS;
    loop {
        let frame = read_required_frame(transport).await?;
        match frame.id {
            configuration::CLIENT_SELECT_KNOWN_PACKS_ID if !finish_sent => {
                let selected = configuration::decode_known_packs(&frame.payload)?;
                if !selected.contains(&vanilla_pack) {
                    return Err(ConnectionError::MissingVanillaKnownPack);
                }
                // The client knows the vanilla pack, so registry entries are sent
                // by name only and their contents come from the client's own data.
                for (registry, entries) in registries::SYNCED_REGISTRIES {
                    transport
                        .write_frame(
                            registries::SERVER_REGISTRY_DATA_ID,
                            &registries::encode_registry_data(registry, entries)?,
                        )
                        .await?;
                }
                transport
                    .write_frame(configuration::SERVER_TAGS_ID, registries::VANILLA_TAGS)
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
                return Ok((client_view_distance, skin_parts));
            }
            configuration::CLIENT_KEEP_ALIVE_ID => {
                let mut reader = PacketReader::new(&frame.payload);
                reader.read_i64()?;
                reader.finish()?;
                transport
                    .write_frame(configuration::SERVER_KEEP_ALIVE_ID, &frame.payload)
                    .await?;
            }
            configuration::CLIENT_SETTINGS_ID => {
                if let Ok(settings) = play::ClientSettings::decode(&frame.payload) {
                    skin_parts = settings.skin_parts;
                    if settings.view_distance >= 2 {
                        client_view_distance = Some(settings.view_distance as u8);
                    }
                }
            }
            configuration::CLIENT_COOKIE_RESPONSE_ID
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

#[allow(clippy::too_many_arguments)]
async fn handle_play(
    transport: &mut ServerTransport,
    config: Arc<Config>,
    profile: &GameProfile,
    client_view_distance: Option<u8>,
    skin_parts: u8,
    world: Arc<World>,
    players: Arc<PlayerRegistry>,
    entities: Arc<crate::entities::EntityManager>,
    game: Arc<GameState>,
    admin: Arc<AdminStore>,
    shutdown: watch::Sender<bool>,
    peer_ip: IpAddr,
) -> Result<(), ConnectionError> {
    let entity_id = players.allocate_entity_id();
    crate::players::set_skin_parts(entity_id, skin_parts);
    let mut view_distance = client_view_distance
        .map_or(config.play.view_distance, |d| d.clamp(2, config.play.view_distance));
    let (mut state, has_saved_state) = world.load_player_with_status(profile.uuid).await?;
    let spawn = world.spawn_state();
    if state.health <= 0.0 {
        let game_mode = state.game_mode;
        let recipe_book_settings = state.recipe_book_settings;
        let statistics = state.statistics;
        state = spawn.clone();
        state.game_mode = game_mode;
        state.recipe_book_settings = recipe_book_settings;
        state.statistics = statistics;
    }
    // Players with no saved progress get the configured default game mode.
    if !has_saved_state {
        state.game_mode = config.game.default_game_mode.id();
    }
    let game_rx_initial = game.snapshot();
    let mut login = PlayLogin {
        entity_id,
        hardcore: config.game.hardcore,
        enable_respawn_screen: !game_rx_initial.rules.immediate_respawn(),
        max_players: config.status.max_players,
        view_distance,
        simulation_distance: config.play.simulation_distance,
        dimension: state.dimension.type_id(),
        dimension_name: state.dimension.name().to_owned(),
        sea_level: state.dimension.sea_level(),
        game_mode: state.game_mode as i8,
        flat: false,
        ..PlayLogin::default()
    };
    transport
        .write_frame(play::SERVER_LOGIN_ID, &login.encode()?)
        .await?;
    transport
        .write_frame(
            play::SERVER_SPAWN_POSITION_ID,
            &play::encode_spawn_position(
                spawn.x.floor() as i32,
                spawn.y.floor() as i32,
                spawn.z.floor() as i32,
                spawn.yaw,
                spawn.pitch,
            ),
        )
        .await?;
    transport
        .write_frame(
            play::SERVER_ABILITIES_ID,
            &play::encode_abilities_flags(
                GameMode::from_id(state.game_mode).unwrap_or_default().ability_flags(),
            ),
        )
        .await?;
    let mut game_sync = GameSync::new();
    for (id, payload) in game_sync.packets(&game_rx_initial, true) {
        transport.write_frame(id, &payload).await?;
    }
    transport
        .write_frame(
            play::SERVER_UPDATE_HEALTH_ID,
            &play::encode_health(state.health, state.food, state.saturation),
        )
        .await?;
    container::send_inventory(transport, &state.inventory).await?;
    transport
        .write_frame(SERVER_RECIPE_BOOK_SETTINGS_ID, &encode_recipe_book_settings(&state.recipe_book_settings))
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
    transport
        .write_frame(
            play::SERVER_GAME_EVENT_ID,
            &play::encode_game_event(play::GAME_EVENT_LEVEL_CHUNKS_LOAD_START, 0.0),
        )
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
        state.dimension,
        view_distance,
        &mut loaded_chunks,
    )
    .await?;
    let server_data = chat::server_data_packet(&config.status.motd)?;
    transport
        .write_frame(server_data.id, &server_data.payload)
        .await?;
    let tab_list = chat::tab_list_packet(&config.chat.tab_header, &config.chat.tab_footer);
    transport
        .write_frame(tab_list.id, &tab_list.payload)
        .await?;
    let self_info = play::encode_player_info_add(
        profile.uuid,
        &profile.username,
        &profile.properties,
        i32::from(state.game_mode),
        0,
    )?;
    transport
        .write_frame(play::SERVER_PLAYER_INFO_ID, &self_info)
        .await?;
    let mut permission_level = admin.permission_level(profile.uuid, &profile.username);
    transport
        .write_frame(
            play::SERVER_ENTITY_STATUS_ID,
            &play::encode_entity_status(
                entity_id,
                play::op_level_entity_status(permission_level),
            ),
        )
        .await?;
    let commands_pkt = commands::commands_packet(permission_level)?;
    transport
        .write_frame(commands_pkt.id, &commands_pkt.payload)
        .await?;
    transport
        .write_frame(
            play::SERVER_SET_EXPERIENCE_ID,
            &play::encode_set_experience(state.xp_progress, state.xp_level, state.xp_total),
        )
        .await?;
    transport
        .write_frame(
            play::SERVER_UPDATE_VIEW_DISTANCE_ID,
            &play::encode_update_view_distance(view_distance),
        )
        .await?;
    transport
        .write_frame(
            play::SERVER_SIMULATION_DISTANCE_ID,
            &play::encode_simulation_distance(config.play.simulation_distance),
        )
        .await?;
    info!(username = profile.username, uuid = %profile.uuid, "entered play state");

    let keep_alive_interval =
        std::time::Duration::from_secs(config.play.keep_alive_interval_seconds);
    let mut timer = interval(keep_alive_interval);
    timer.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut survival_timer = tokio::time::interval_at(
        Instant::now() + std::time::Duration::from_millis(50),
        std::time::Duration::from_millis(50),
    );
    let mut game_rx = game.subscribe();
    let mut game_time_timer = tokio::time::interval_at(
        Instant::now() + std::time::Duration::from_secs(1),
        std::time::Duration::from_secs(1),
    );
    game_time_timer.set_missed_tick_behavior(MissedTickBehavior::Delay);
    survival_timer.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut next_keep_alive = 1_i64;
    let mut pending_keep_alive: Option<(i64, Instant)> = None;
    let mut pending_teleport = Some(1_i32);
    let mut next_teleport = 2_i32;
    let mut fall_distance = 0.0_f64;
    let mut sprinting = false;
    let mut sneaking = false;
    let mut hurt_timer = crate::combat::Invulnerability::default();
    let mut last_attack_tick = crate::combat::now_tick();
    let mut containers = container::Session::new(container::ChestStore::shared(
        &world.dim_root(state.dimension),
    ));
    crate::furnace::FurnaceStore::shared(&world.dim_root(Dimension::Overworld))
        .ensure_ticker_in(Dimension::Overworld, world.clone(), players.clone());
    crate::furnace::FurnaceStore::shared(&world.dim_root(Dimension::Nether))
        .ensure_ticker_in(Dimension::Nether, world.clone(), players.clone());
    crate::furnace::FurnaceStore::shared(&world.dim_root(Dimension::End))
        .ensure_ticker_in(Dimension::End, world.clone(), players.clone());
    for dim in [Dimension::Overworld, Dimension::Nether, Dimension::End] {
        crate::brewing::BrewingStore::shared(&world.dim_root(dim)).ensure_ticker_in(
            dim,
            world.clone(),
            players.clone(),
        );
    }
    let mut editing_sign = None;
    let spawn_protection = |dimension| {
        SpawnProtection::for_player(
            &world,
            dimension,
            config.game.spawn_protection,
            &admin,
            profile.uuid,
        )
    };
    let mut portal_tracker = crate::portals::PortalTracker::default();
    let mut active_dig = None;
    let mut interaction = crate::interact::Interaction::default();
    let mut sent_pose = (false, false);
    let mut last_held_item: u32 = u32::MAX;
    let mut sleeping_bed: Option<(i32, i32, i32)> = None;
    let mut sleep_ticks: u16 = 0;
    let mut active_effects = crate::effects::ActiveEffects::default();
    let mut fire = crate::fire::FireTicks::default();
    let mut vitals = crate::vitals::PlayerVitals::default();
    let mut spam_limiter = chat::SpamLimiter::default();
    let (mut outbound, mut control_rx) = players.join_with_view_distance_in(
        JoinInfo {
            entity_id,
            uuid: profile.uuid,
            username: profile.username.clone(),
            properties: profile.properties.clone(),
            game_mode: state.game_mode,
            x: state.x,
            y: state.y,
            z: state.z,
            yaw: state.yaw,
            pitch: state.pitch,
        },
        state.dimension,
        view_distance,
        Some(peer_ip),
    )?;
    // Own skin layers: the client renders its own model from this metadata too.
    players.send_to_entity(
        entity_id,
        crate::players::Packet::new(
            play::SERVER_ENTITY_METADATA_ID,
            crate::players::skin_parts_metadata(entity_id),
        ),
    );
    entities.sync_viewer(entity_id);
    let mut shutdown_rx = shutdown.subscribe();
    let cmd_ctx = commands::CommandContext {
        config: config.clone(),
        world: world.clone(),
        players: players.clone(),
        entities: entities.clone(),
        game: game.clone(),
        admin: admin.clone(),
        shutdown,
    };
    chat::broadcast_join(&players, &profile.username);
    let result = async {
        // A command can need this connection to process a control message before it finishes.
        let mut command_task = JoinSet::new();
        if *shutdown_rx.borrow() {
            let kick = chat::disconnect_packet(&Text::translate(
                "multiplayer.disconnect.server_shutdown",
                vec![],
            ));
            let _ = transport.write_frame(kick.id, &kick.payload).await;
            return Ok(());
        }
        loop {
            // Closing or replacing a menu may leave overflow even without a click.
            throw_container_drops(&entities, &state, &mut containers);
            tokio::select! {
                changed = shutdown_rx.changed() => {
                    if changed.is_ok() && *shutdown_rx.borrow() {
                        let kick = chat::disconnect_packet(&Text::translate(
                            "multiplayer.disconnect.server_shutdown",
                            vec![],
                        ));
                        let _ = transport.write_frame(kick.id, &kick.payload).await;
                        return Ok(());
                    }
                }
                packet = outbound.recv() => {
                    let Some(packet) = packet else {
                        return Ok(());
                    };
                    transport.write_frame(packet.id, &packet.payload).await?;
                }
                result = command_task.join_next(), if !command_task.is_empty() => {
                    if let Some(Err(error)) = result {
                        warn!(username = profile.username, %error, "command task failed");
                    }
                }
                cmd = control_rx.recv() => {
                    let Some(cmd) = cmd else {
                        return Ok(());
                    };
                    match cmd {
                        PlayerCommand::SetGameMode(mode) => {
                            for (id, payload) in survival::set_game_mode(&mut state, mode) {
                                transport.write_frame(id, &payload).await?;
                            }
                            players.update_game_mode(entity_id, mode.id());
                        }
                        PlayerCommand::Teleport { x, y, z, yaw, pitch } => {
                            let previous_center = (
                                (state.x.floor() as i32).div_euclid(16),
                                (state.z.floor() as i32).div_euclid(16),
                            );
                            state.x = x;
                            state.y = y;
                            state.z = z;
                            if let Some(yaw) = yaw {
                                state.yaw = yaw;
                            }
                            if let Some(pitch) = pitch {
                                state.pitch = pitch;
                            }
                            fall_distance = 0.0;
                            let position = play::PlayerPosition {
                                teleport_id: next_teleport,
                                x: state.x,
                                y: state.y,
                                z: state.z,
                                yaw: state.yaw,
                                pitch: state.pitch,
                            };
                            transport
                                .write_frame(play::SERVER_POSITION_ID, &position.encode())
                                .await?;
                            pending_teleport = Some(next_teleport);
                            next_teleport = next_teleport.wrapping_add(1).max(1);
                            players.teleport(entity_id, state.x, state.y, state.z, state.yaw, state.pitch);
                            let new_center = (
                                (state.x.floor() as i32).div_euclid(16),
                                (state.z.floor() as i32).div_euclid(16),
                            );
                            if new_center != previous_center {
                                update_chunks(
                                    transport,
                                    new_center,
                                    &world,
                                    state.dimension,
                                    view_distance,
                                    &mut loaded_chunks,
                                )
                                .await?;
                            }
                        }
                        PlayerCommand::Give { item_id, count } => {
                            let mut remaining = count;
                            let mut changed = Vec::new();
                            while remaining > 0 {
                                let batch = remaining.min(255) as u8;
                                let (added, slots) = state.inventory.add(item_id, batch);
                                changed.extend(slots);
                                if added == 0 {
                                    break;
                                }
                                remaining -= u32::from(added);
                            }
                            changed.sort_unstable();
                            changed.dedup();
                            for slot in changed {
                                sync_inventory_slot(transport, &state, slot).await?;
                            }
                        }
                        PlayerCommand::Enchant { id, level } => {
                            let index = state.inventory.selected_index();
                            let message = match crate::enchant::apply_command(&mut state.inventory.slots[index], id, level) {
                                Ok(()) => {
                                    sync_inventory_slot(transport, &state, index).await?;
                                    None
                                }
                                Err(message) => Some(message),
                            };
                            if let Some(message) = message {
                                transport
                                    .write_frame(
                                        play::SERVER_SYSTEM_CHAT_ID,
                                        &play::encode_system_chat(message, false),
                                    )
                                    .await?;
                            }
                        }
                        PlayerCommand::ClearInventory => {
                            let mut cleared = Vec::new();
                            for (slot, stack) in state.inventory.slots.iter_mut().enumerate() {
                                if !stack.is_empty() {
                                    *stack = ItemStack::EMPTY;
                                    cleared.push(slot);
                                }
                            }
                            containers.reset();
                            for slot in cleared {
                                sync_inventory_slot(transport, &state, slot).await?;
                            }
                        }
                        PlayerCommand::Kill => {
                            if state.health > 0.0 {
                                if let Some(head) = sleeping_bed.take() {
                                    sleep_ticks = 0;
                                    crate::beds::set_bed_occupied(&world, &players, head, false);
                                    players.set_sleeping(entity_id, None);
                                }
                                state.health = 0.0;
                                state.statistics.record_death();
                                transport
                                    .write_frame(
                                        play::SERVER_UPDATE_HEALTH_ID,
                                        &play::encode_health(state.health, state.food, state.saturation),
                                    )
                                    .await?;
                                let sound = crate::sounds::player_death_packet_and_broadcast(
                                    &players,
                                    [state.x, state.y, state.z],
                                    entity_id,
                                );
                                transport.write_frame(sound.id, &sound.payload).await?;
                                handle_death_xp(
                                    transport,
                                    &entities,
                                    &mut state,
                                    game.snapshot().rules.keep_inventory(),
                                )
                                .await?;
                                let death_nbt = chat::death_component(
                                    &profile.username,
                                    "death.attack.genericKill",
                                )
                                .to_nbt();
                                transport
                                    .write_frame(
                                        play::SERVER_DEATH_COMBAT_EVENT_ID,
                                        &play::encode_death_nbt(login.entity_id, &death_nbt),
                                    )
                                    .await?;
                                if game.snapshot().rules.show_death_messages() {
                                    let chat_payload = play::encode_system_chat_nbt(&death_nbt, false);
                                    transport
                                        .write_frame(play::SERVER_SYSTEM_CHAT_ID, &chat_payload)
                                        .await?;
                                    players.broadcast(
                                        players::Packet::new(play::SERVER_SYSTEM_CHAT_ID, chat_payload),
                                        Some(entity_id),
                                    );
                                }
                                active_dig = None;
                            }
                        }
                        PlayerCommand::Damage { amount, source, attacker, knockback } => {
                            let now = crate::combat::now_tick();
                            if state.health > 0.0 && matches!(state.game_mode, 0 | 2) {
                                if let Some(extra) = hurt_timer.try_hurt(now, amount) {
                                    if let Some(head) = sleeping_bed.take() {
                                        sleep_ticks = 0;
                                        crate::beds::set_bed_occupied(&world, &players, head, false);
                                        players.set_sleeping(entity_id, None);
                                    }
                                    let (armor, toughness) = crate::combat::worn_armor(&state.inventory);
                                    let dealt = if source == crate::combat::DamageSource::EnderPearl
                                        || source == crate::combat::DamageSource::OnFire
                                    {
                                        extra
                                    } else {
                                        crate::combat::reduce_damage(extra, armor, toughness)
                                    };
                                    let class = match source {
                                        crate::combat::DamageSource::Explosion => crate::enchant::DamageClass::Explosion,
                                        crate::combat::DamageSource::Arrow | crate::combat::DamageSource::Thrown => {
                                            crate::enchant::DamageClass::Projectile
                                        }
                                        crate::combat::DamageSource::EnderPearl => crate::enchant::DamageClass::Fall,
                                        crate::combat::DamageSource::InFire
                                        | crate::combat::DamageSource::OnFire
                                        | crate::combat::DamageSource::Lava
                                        | crate::combat::DamageSource::Campfire => crate::enchant::DamageClass::Fire,
                                        _ => crate::enchant::DamageClass::Generic,
                                    };
                                    let dealt = crate::enchant::protect(dealt, &state.inventory, class);
                                    let dealt = active_effects.reduce_damage(dealt);
                                    let dealt = vitals.absorption.absorb(dealt);
                                    if matches!(
                                        source,
                                        crate::combat::DamageSource::PlayerAttack
                                            | crate::combat::DamageSource::MobAttack
                                            | crate::combat::DamageSource::Arrow
                                            | crate::combat::DamageSource::Thrown
                                            | crate::combat::DamageSource::Explosion
                                    ) {
                                        let (worn, broke) = crate::enchant::wear_armor(
                                            &mut state.inventory,
                                            extra,
                                            &mut rand::thread_rng(),
                                        );
                                        for slot in worn {
                                            sync_inventory_slot(transport, &state, slot).await?;
                                        }
                                        if broke {
                                            crate::sounds::play_at_in(
                                                &players,
                                                state.dimension,
                                                "minecraft:entity.item.break",
                                                crate::sounds::SoundCategory::Players,
                                                [state.x, state.y + 1.0, state.z],
                                                0.8,
                                                0.8 + rand::random::<f32>() * 0.4,
                                                None,
                                            );
                                        }
                                    }
                                    state.health = (state.health - dealt).max(0.0);
                                    let mut absorb_out = crate::vitals::VitalsOutput::default();
                                    vitals.sync_absorption(entity_id, &mut absorb_out);
                                    for pkt in absorb_out.packets {
                                        transport.write_frame(pkt.id, &pkt.payload).await?;
                                    }
                                    survival::add_exhaustion(&mut state, crate::combat::HURT_EXHAUSTION);
                                    players.broadcast_near(
                                        state.dimension,
                                        state.x,
                                        state.z,
                                        players::Packet::new(
                                            crate::combat::SERVER_DAMAGE_EVENT_ID,
                                            crate::combat::encode_damage_event(
                                                entity_id,
                                                source,
                                                attacker.as_ref().map(|a| a.id),
                                            ),
                                        ),
                                        None,
                                    );
                                    if !knockback.is_empty() {
                                        let vel = crate::combat::apply_knockbacks([0.0; 3], &knockback, state.on_ground);
                                        transport
                                            .write_frame(
                                                crate::entities::SERVER_ENTITY_VELOCITY_ID,
                                                &crate::entities::encode_velocity(entity_id, vel),
                                            )
                                            .await?;
                                    }
                                    transport
                                        .write_frame(
                                            play::SERVER_UPDATE_HEALTH_ID,
                                            &play::encode_health(state.health, state.food, state.saturation),
                                        )
                                        .await?;
                                    if state.health <= 0.0 {
                                        state.statistics.record_death();
                                        let sound = crate::sounds::player_death_packet_and_broadcast(
                                    &players,
                                    [state.x, state.y, state.z],
                                    entity_id,
                                );
                                transport.write_frame(sound.id, &sound.payload).await?;
                                        handle_death_xp(
                                            transport,
                                            &entities,
                                            &mut state,
                                            game.snapshot().rules.keep_inventory(),
                                        )
                                        .await?;
                                        let death_text = match (&attacker, source) {
                                            (Some(attacker), crate::combat::DamageSource::Arrow) => Text::translate(
                                                "death.attack.arrow",
                                                vec![Text::plain(profile.username.clone()), Text::plain(attacker.name.clone())],
                                            ),
                                            (Some(attacker), crate::combat::DamageSource::Thrown) => Text::translate(
                                                "death.attack.thrown",
                                                vec![Text::plain(profile.username.clone()), Text::plain(attacker.name.clone())],
                                            ),
                                            (_, crate::combat::DamageSource::EnderPearl) => {
                                                chat::death_component(&profile.username, "death.fell.accident.generic")
                                            }
                                            (Some(attacker), crate::combat::DamageSource::PlayerAttack) => Text::translate(
                                                "death.attack.player",
                                                vec![Text::plain(profile.username.clone()), Text::plain(attacker.name.clone())],
                                            ),
                                            (Some(attacker), crate::combat::DamageSource::MobAttack) => Text::translate(
                                                "death.attack.mob",
                                                vec![Text::plain(profile.username.clone()), Text::plain(attacker.name.clone())],
                                            ),
                                            (Some(attacker), crate::combat::DamageSource::Explosion) => Text::translate(
                                                "death.attack.explosion.player",
                                                vec![Text::plain(profile.username.clone()), Text::plain(attacker.name.clone())],
                                            ),
                                            (None, crate::combat::DamageSource::Explosion) => {
                                                chat::death_component(&profile.username, "death.attack.explosion")
                                            }
                                            (_, crate::combat::DamageSource::BadRespawnPoint) => Text::translate(
                                                "death.attack.badRespawnPoint.message",
                                                vec![
                                                    Text::plain(profile.username.clone()),
                                                    Text::plain("[Intentional Game Design]"),
                                                ],
                                            ),
                                            (_, crate::combat::DamageSource::InFire | crate::combat::DamageSource::Campfire) => {
                                                chat::death_component(&profile.username, "death.attack.inFire")
                                            }
                                            (_, crate::combat::DamageSource::OnFire) => {
                                                chat::death_component(&profile.username, "death.attack.onFire")
                                            }
                                            (_, crate::combat::DamageSource::Lava) => {
                                                chat::death_component(&profile.username, "death.attack.lava")
                                            }
                                            _ => chat::death_component(&profile.username, "death.attack.generic"),
                                        };
                                        let death_nbt = death_text.to_nbt();
                                        transport
                                            .write_frame(
                                                play::SERVER_DEATH_COMBAT_EVENT_ID,
                                                &play::encode_death_nbt(login.entity_id, &death_nbt),
                                            )
                                            .await?;
                                        if game.snapshot().rules.show_death_messages() {
                                            let chat_payload = play::encode_system_chat_nbt(&death_nbt, false);
                                            transport
                                                .write_frame(play::SERVER_SYSTEM_CHAT_ID, &chat_payload)
                                                .await?;
                                            players.broadcast(
                                                players::Packet::new(play::SERVER_SYSTEM_CHAT_ID, chat_payload),
                                                Some(entity_id),
                                            );
                                        }
                                        active_dig = None;
                                    } else {
                                        crate::sounds::play_player_hurt(&players, [state.x, state.y, state.z]);
                                    }
                                }
                            }
                        }
                        PlayerCommand::Ignite { ticks } => {
                            if state.health > 0.0 {
                                fire.ignite(ticks);
                            }
                        }
                        PlayerCommand::Experience(action) => {
                            let leveled = crate::experience::apply_action(&mut state, action);
                            transport
                                .write_frame(
                                    play::SERVER_SET_EXPERIENCE_ID,
                                    &play::encode_set_experience(
                                        state.xp_progress,
                                        state.xp_level,
                                        state.xp_total,
                                    ),
                                )
                                .await?;
                            if leveled {
                                crate::sounds::play_level_up(&players, [state.x, state.y, state.z]);
                            }
                        }
                        PlayerCommand::Effect(effect_cmd) => {
                            match effect_cmd {
                                crate::effects::EffectCommand::Clear(opt) => {
                                    let pkts = match opt {
                                        Some(eff) => active_effects.remove(entity_id, eff).1,
                                        None => active_effects.clear(entity_id).1,
                                    };
                                    for pkt in pkts {
                                        transport.write_frame(pkt.id, &pkt.payload).await?;
                                    }
                                }
                                crate::effects::EffectCommand::Give {
                                    effect: crate::effects::EffectType::InstantHealth,
                                    amplifier,
                                    duration_ticks,
                                    ..
                                } => {
                                    if state.health > 0.0 {
                                        let heal = crate::effects::scaled_instant(
                                            crate::effects::instant_health_amount(amplifier),
                                            crate::effects::instant_intensity(duration_ticks),
                                        );
                                        state.health = (state.health + heal).min(20.0);
                                        transport
                                            .write_frame(
                                                play::SERVER_UPDATE_HEALTH_ID,
                                                &play::encode_health(state.health, state.food, state.saturation),
                                            )
                                            .await?;
                                    }
                                }
                                crate::effects::EffectCommand::Give {
                                    effect: crate::effects::EffectType::InstantDamage,
                                    amplifier,
                                    duration_ticks,
                                    ..
                                } => {
                                    if state.health > 0.0 && matches!(state.game_mode, 0 | 2) {
                                        let raw_dmg = crate::effects::scaled_instant(
                                            crate::effects::instant_damage_amount(amplifier),
                                            crate::effects::instant_intensity(duration_ticks),
                                        );
                                        let dealt = active_effects.reduce_damage(raw_dmg);
                                        state.health = (state.health - dealt).max(0.0);
                                        players.broadcast_near(
                                            state.dimension,
                                            state.x,
                                            state.z,
                                            players::Packet::new(
                                                crate::combat::SERVER_DAMAGE_EVENT_ID,
                                                crate::combat::encode_damage_event(
                                                    entity_id,
                                                    crate::combat::DamageSource::Generic,
                                                    None,
                                                ),
                                            ),
                                            None,
                                        );
                                        transport
                                            .write_frame(
                                                play::SERVER_UPDATE_HEALTH_ID,
                                                &play::encode_health(state.health, state.food, state.saturation),
                                            )
                                            .await?;
                                        if state.health <= 0.0 {
                                            state.statistics.record_death();
                                            if let Some(head) = sleeping_bed.take() {
                                                sleep_ticks = 0;
                                                crate::beds::set_bed_occupied(&world, &players, head, false);
                                                players.set_sleeping(entity_id, None);
                                            }
                                            let sound = crate::sounds::player_death_packet_and_broadcast(
                                                &players,
                                                [state.x, state.y, state.z],
                                                entity_id,
                                            );
                                            transport.write_frame(sound.id, &sound.payload).await?;
                                            handle_death_xp(
                                                transport,
                                                &entities,
                                                &mut state,
                                                game.snapshot().rules.keep_inventory(),
                                            )
                                            .await?;
                                            let death_nbt = chat::death_component(
                                                &profile.username,
                                                "death.attack.magic",
                                            )
                                            .to_nbt();
                                            transport
                                                .write_frame(
                                                    play::SERVER_DEATH_COMBAT_EVENT_ID,
                                                    &play::encode_death_nbt(login.entity_id, &death_nbt),
                                                )
                                                .await?;
                                            if game.snapshot().rules.show_death_messages() {
                                                let chat_payload = play::encode_system_chat_nbt(&death_nbt, false);
                                                transport
                                                    .write_frame(play::SERVER_SYSTEM_CHAT_ID, &chat_payload)
                                                    .await?;
                                                players.broadcast(
                                                    players::Packet::new(play::SERVER_SYSTEM_CHAT_ID, chat_payload),
                                                    Some(entity_id),
                                                );
                                            }
                                            active_dig = None;
                                        } else {
                                            crate::sounds::play_player_hurt(&players, [state.x, state.y, state.z]);
                                        }
                                    }
                                }
                                crate::effects::EffectCommand::Give {
                                    effect,
                                    duration_ticks,
                                    amplifier,
                                    hide_particles,
                                } => {
                                    let active = crate::effects::ActiveEffect::new(
                                        effect,
                                        duration_ticks,
                                        amplifier,
                                        hide_particles,
                                    );
                                    for pkt in active_effects.apply(entity_id, active) {
                                        transport.write_frame(pkt.id, &pkt.payload).await?;
                                    }
                                }
                            }
                        }
                        PlayerCommand::SetSpawnPoint { pos, angle } => {
                            state.respawn_pos = Some(pos);
                            state.respawn_forced = true;
                            state.respawn_angle = angle;
                        }
                        PlayerCommand::WakeUp => {
                            if let Some(head) = sleeping_bed.take() {
                                sleep_ticks = 0;
                                crate::beds::set_bed_occupied(&world, &players, head, false);
                                players.set_sleeping(entity_id, None);
                                if let Some(pos) = crate::beds::find_respawn_position(&world, head) {
                                    state.x = pos[0];
                                    state.y = pos[1];
                                    state.z = pos[2];
                                    fall_distance = 0.0;
                                    let position = play::PlayerPosition {
                                        teleport_id: next_teleport,
                                        x: state.x,
                                        y: state.y,
                                        z: state.z,
                                        yaw: state.yaw,
                                        pitch: state.pitch,
                                    };
                                    transport
                                        .write_frame(play::SERVER_POSITION_ID, &position.encode())
                                        .await?;
                                    pending_teleport = Some(next_teleport);
                                    next_teleport = next_teleport.wrapping_add(1).max(1);
                                    players.teleport(
                                        entity_id, state.x, state.y, state.z, state.yaw, state.pitch,
                                    );
                                }
                            }
                        }
                        PlayerCommand::Kick(reason) => {
                            let kick = chat::disconnect_packet(&reason);
                            let _ = transport.write_frame(kick.id, &kick.payload).await;
                            return Ok(());
                        }
                        PlayerCommand::UpdatePermissionLevel(level) => {
                            permission_level = level.min(4);
                            transport
                                .write_frame(
                                    play::SERVER_ENTITY_STATUS_ID,
                                    &play::encode_entity_status(
                                        entity_id,
                                        play::op_level_entity_status(permission_level),
                                    ),
                                )
                                .await?;
                            let commands_pkt = commands::commands_packet(permission_level)?;
                            transport
                                .write_frame(commands_pkt.id, &commands_pkt.payload)
                                .await?;
                        }
                        PlayerCommand::Save(reply) => {
                            let result = world.save_player(profile.uuid, state.clone()).await;
                            if let Err(error) = &result {
                                warn!(username = profile.username, %error, "could not save player state");
                            }
                            let _ = reply.send(result);
                        }
                    }
                }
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
                    flush_chest_events(&mut containers, &players, &world, state.dimension);
                    if entities.is_riding(entity_id) {
                        // Riders follow their vehicle (chunks, nearby entities).
                        if state.health <= 0.0 {
                            entities.release_passenger(entity_id);
                        } else if let Some((seat, _)) = entities.seat_of(entity_id) {
                            let previous_center = (
                                (state.x.floor() as i32).div_euclid(16),
                                (state.z.floor() as i32).div_euclid(16),
                            );
                            state.x = seat[0];
                            state.y = seat[1];
                            state.z = seat[2];
                            fall_distance = 0.0;
                            let new_center = (
                                (state.x.floor() as i32).div_euclid(16),
                                (state.z.floor() as i32).div_euclid(16),
                            );
                            players.update_transform(entity_id, state.x, state.y, state.z, state.yaw, state.pitch, false);
                            if new_center != previous_center {
                                update_chunks(
                                    transport,
                                    new_center,
                                    &world,
                                    state.dimension,
                                    view_distance,
                                    &mut loaded_chunks,
                                )
                                .await?;
                            }
                        }
                    }
                    containers.furnace_sync(transport).await?;
                    if let Some(slot) = interaction.tick(&mut state) {
                        transport
                            .write_frame(
                                play::SERVER_ENTITY_STATUS_ID,
                                &play::encode_entity_status(entity_id, crate::interact::ENTITY_STATUS_USE_FINISHED),
                            )
                            .await?;
                        transport
                            .write_frame(
                                play::SERVER_UPDATE_HEALTH_ID,
                                &play::encode_health(state.health, state.food, state.saturation),
                            )
                            .await?;
                        sync_inventory_slot(transport, &state, slot).await?;
                        if let Some(item) = interaction.take_eaten() {
                            for command in crate::vitals::food_effects(item, rand::random::<f32>()) {
                                players.send_command(entity_id, players::PlayerCommand::Effect(command));
                            }
                        }
                        if let Some(potion) = interaction.take_drunk() {
                            for command in crate::brewing::drink_commands(potion) {
                                players.send_command(entity_id, players::PlayerCommand::Effect(command));
                            }
                        } else {
                            crate::sounds::play_eat_burp(&players, [state.x, state.y + 1.5, state.z]);
                        }
                    }
                    if state.health > 0.0 && state.game_mode != 3 {
                        let position = [state.x, state.y, state.z];
                        for slot in entities.pickup_in(state.dimension, entity_id, position, &mut state.inventory) {
                            sync_inventory_slot(transport, &state, slot).await?;
                        }
                        let gained_xp = entities.pickup_xp_in(state.dimension, entity_id, position);
                        let gained_xp = if gained_xp > 0 {
                            let (left, repaired) = crate::enchant::mending_repair(
                                &mut state.inventory,
                                gained_xp,
                                &mut rand::thread_rng(),
                            );
                            for slot in repaired {
                                sync_inventory_slot(transport, &state, slot).await?;
                            }
                            left
                        } else {
                            0
                        };
                        if gained_xp > 0 {
                            let leveled = crate::experience::add_points(&mut state, gained_xp);
                            transport
                                .write_frame(
                                    play::SERVER_SET_EXPERIENCE_ID,
                                    &play::encode_set_experience(
                                        state.xp_progress,
                                        state.xp_level,
                                        state.xp_total,
                                    ),
                                )
                                .await?;
                            crate::sounds::play_at_in(
                                &players,
                                state.dimension,
                                "minecraft:entity.experience_orb.pickup",
                                crate::sounds::SoundCategory::Players,
                                position,
                                0.1,
                                rand::Rng::gen_range(&mut rand::thread_rng(), 0.55..=1.25),
                                None,
                            );
                            if leveled {
                                crate::sounds::play_at_in(
                                    &players,
                                    state.dimension,
                                    "minecraft:entity.player.levelup",
                                    crate::sounds::SoundCategory::Players,
                                    position,
                                    0.75,
                                    1.0,
                                    None,
                                );
                            }
                        }
                    }
                    if state.health > 0.0 && pending_teleport.is_none() {
                        let inside = crate::portals::player_in_portal(
                            &world,
                            state.dimension,
                            state.x,
                            state.y,
                            state.z,
                        );
                        if let Some(entry_axis) = portal_tracker.tick(inside, state.game_mode) {
                            if let Some(head) = sleeping_bed.take() {
                                sleep_ticks = 0;
                                crate::beds::set_bed_occupied(&world, &players, head, false);
                                players.set_sleeping(entity_id, None);
                            }
                            containers.close(&mut state.inventory);
                            throw_container_drops(&entities, &state, &mut containers);
                            flush_chest_events(&mut containers, &players, &world, state.dimension);
                            handle_dimension_transfer(
                                transport,
                                &world,
                                &players,
                                &game,
                                &mut login,
                                &mut state,
                                &mut containers,
                                entity_id,
                                entry_axis,
                                view_distance,
                                &mut loaded_chunks,
                                next_teleport,
                            )
                            .await?;
                            pending_teleport = Some(next_teleport);
                            next_teleport = next_teleport.wrapping_add(1).max(1);
                            fall_distance = 0.0;
                            active_dig = None;
                            game_sync = GameSync::new();
                        }
                    }
                    if state.health > 0.0
                        && pending_teleport.is_none()
                        && state.dimension == Dimension::End
                        && vitals.credits.should_start(true, entities.end_fight().killed)
                        && crate::end_portal::player_in_end_portal(
                            &world,
                            state.dimension,
                            state.x,
                            state.y,
                            state.z,
                        )
                    {
                        // First trip through the exit portal after the dragon died: show the
                        // credits and wait for the client's perform-respawn command.
                        let payload = vitals.credits.start();
                        transport.write_frame(play::SERVER_GAME_EVENT_ID, &payload).await?;
                    }
                    if state.health > 0.0
                        && pending_teleport.is_none()
                        && !vitals.credits.awaiting()
                        && matches!(state.dimension, Dimension::Overworld | Dimension::End)
                        && crate::end_portal::player_in_end_portal(
                            &world,
                            state.dimension,
                            state.x,
                            state.y,
                            state.z,
                        )
                    {
                        if let Some(head) = sleeping_bed.take() {
                            sleep_ticks = 0;
                            crate::beds::set_bed_occupied(&world, &players, head, false);
                            players.set_sleeping(entity_id, None);
                        }
                        containers.close(&mut state.inventory);
                        throw_container_drops(&entities, &state, &mut containers);
                        flush_chest_events(&mut containers, &players, &world, state.dimension);
                        let (dest_dim, dest_pos, created) = if state.dimension == Dimension::End {
                            (Dimension::Overworld, overworld_return_pos(&world, &state), Vec::new())
                        } else {
                            let w = world.clone();
                            let created = tokio::task::spawn_blocking(move || {
                                crate::end_portal::ensure_arrival_platform(&w)
                            })
                            .await
                            .map_err(WorldError::from)?;
                            (Dimension::End, crate::end::ARRIVAL_POS, created)
                        };
                        state.yaw = if dest_dim == Dimension::End { 90.0 } else { state.yaw };
                        finish_dimension_change(
                            transport,
                            &world,
                            &players,
                            &game,
                            &mut login,
                            &mut state,
                            &mut containers,
                            entity_id,
                            dest_dim,
                            dest_pos,
                            &created,
                            view_distance,
                            &mut loaded_chunks,
                            next_teleport,
                        )
                        .await?;
                        portal_tracker.reset();
                        pending_teleport = Some(next_teleport);
                        next_teleport = next_teleport.wrapping_add(1).max(1);
                        fall_distance = 0.0;
                        active_dig = None;
                        game_sync = GameSync::new();
                    }
                    if let Some(head) = sleeping_bed {
                        let level_now = game.snapshot();
                        let still_valid = state.health > 0.0
                            && crate::beds::can_sleep_now(&level_now)
                            && world
                                .block_state_in(state.dimension, head.0, head.1, head.2)
                                .await
                                .is_ok_and(crate::beds::is_bed_state);
                        if !still_valid {
                            sleeping_bed = None;
                            sleep_ticks = 0;
                            crate::beds::set_bed_occupied(&world, &players, head, false);
                            players.set_sleeping(entity_id, None);
                        } else {
                            sleep_ticks = sleep_ticks.saturating_add(1);
                            if sleep_ticks >= crate::beds::SLEEP_SKIP_TICKS {
                                crate::beds::try_skip_night(&players, &game);
                            }
                        }
                    }
                    let alive_now = state.health > 0.0;
                    let eff_tick = active_effects.tick(entity_id, &mut state.health, alive_now);
                    for pkt in eff_tick.packets {
                        transport.write_frame(pkt.id, &pkt.payload).await?;
                    }
                    if eff_tick.health_changed {
                        transport
                            .write_frame(
                                play::SERVER_UPDATE_HEALTH_ID,
                                &play::encode_health(state.health, state.food, state.saturation),
                            )
                            .await?;
                    }
                    players.set_invisible(
                        entity_id,
                        active_effects.has(crate::effects::EffectType::Invisibility),
                    );
                    let mut death_key = "death.attack.starve";
                    let mut vitals_out = crate::vitals::VitalsOutput::default();
                    if state.health > 0.0 {
                        survival::add_exhaustion(&mut state, crate::vitals::hunger_exhaustion(&active_effects));
                        if state.food <= 6 {
                            sprinting = false;
                        }
                        let eye_in_water = crate::vitals::point_in_water(
                            &world,
                            state.dimension,
                            state.x,
                            state.y + 1.62,
                            state.z,
                        );
                        let respiration = state.inventory.slots[crate::inventory::ARMOR]
                            .first()
                            .map_or(0, |helmet| helmet.enchant_level(crate::enchant::ids::RESPIRATION));
                        vitals_out =
                            vitals.tick(entity_id, state.game_mode, eye_in_water, respiration, &active_effects);
                        for pkt in std::mem::take(&mut vitals_out.packets) {
                            transport.write_frame(pkt.id, &pkt.payload).await?;
                        }
                    }
                    crate::fire::tick_player(
                        &mut fire,
                        &world,
                        &players,
                        entity_id,
                        state.dimension,
                        [state.x, state.y, state.z],
                        state.game_mode,
                        state.health > 0.0,
                        active_effects.has_fire_resistance(),
                        &game.snapshot(),
                    );
                    let health_before_tick = state.health;
                    let mut update = survival::tick(&mut state, survival::SurvivalRules::from(&game.snapshot()));
                    if vitals_out.drown && state.health > 0.0 && matches!(state.game_mode, 0 | 2) {
                        let dealt = vitals.absorption.absorb(crate::vitals::DROWN_DAMAGE);
                        state.health = (state.health - dealt).max(0.0);
                        update.sync_health = true;
                        if state.health <= 0.0 {
                            update.died = true;
                            death_key = crate::vitals::DROWN_DEATH_KEY;
                        }
                        players.broadcast_near(
                            state.dimension,
                            state.x,
                            state.z,
                            players::Packet::new(
                                crate::combat::SERVER_DAMAGE_EVENT_ID,
                                crate::vitals::encode_drown_damage_event(entity_id),
                            ),
                            None,
                        );
                        let mut absorb_out = crate::vitals::VitalsOutput::default();
                        vitals.sync_absorption(entity_id, &mut absorb_out);
                        for pkt in absorb_out.packets {
                            transport.write_frame(pkt.id, &pkt.payload).await?;
                        }
                    }
                    if update.sync_health {
                        transport.write_frame(
                            play::SERVER_UPDATE_HEALTH_ID,
                            &play::encode_health(state.health, state.food, state.saturation),
                        ).await?;
                        if state.health < health_before_tick && state.health > 0.0 {
                            crate::sounds::play_player_hurt(&players, [state.x, state.y, state.z]);
                            if let Some(head) = sleeping_bed.take() {
                                sleep_ticks = 0;
                                crate::beds::set_bed_occupied(&world, &players, head, false);
                                players.set_sleeping(entity_id, None);
                            }
                        }
                    }
                    if update.died {
                        state.statistics.record_death();
                        if let Some(head) = sleeping_bed.take() {
                            sleep_ticks = 0;
                            crate::beds::set_bed_occupied(&world, &players, head, false);
                            players.set_sleeping(entity_id, None);
                        }
                        let sound = crate::sounds::player_death_packet_and_broadcast(
                            &players,
                            [state.x, state.y, state.z],
                            entity_id,
                        );
                        transport.write_frame(sound.id, &sound.payload).await?;
                        handle_death_xp(
                            transport,
                            &entities,
                            &mut state,
                            game.snapshot().rules.keep_inventory(),
                        )
                        .await?;
                        let death_nbt =
                            chat::death_component(&profile.username, death_key)
                                .to_nbt();
                        transport.write_frame(
                            play::SERVER_DEATH_COMBAT_EVENT_ID,
                            &play::encode_death_nbt(login.entity_id, &death_nbt),
                        ).await?;
                        if game.snapshot().rules.show_death_messages() {
                            let chat_payload = play::encode_system_chat_nbt(&death_nbt, false);
                            transport
                                .write_frame(play::SERVER_SYSTEM_CHAT_ID, &chat_payload)
                                .await?;
                            players.broadcast(
                                players::Packet::new(play::SERVER_SYSTEM_CHAT_ID, chat_payload),
                                Some(entity_id),
                            );
                        }
                        active_dig = None;
                    }
                }
                _ = game_time_timer.tick() => {
                    for (id, payload) in game_sync.packets(&game.snapshot(), true) {
                        transport.write_frame(id, &payload).await?;
                    }
                }
                changed = game_rx.changed() => {
                    if changed.is_ok() {
                        for (id, payload) in game_sync.packets(&game.snapshot(), true) {
                            transport.write_frame(id, &payload).await?;
                        }
                    }
                }
                frame = transport.read_frame(), if command_task.is_empty() => {
                    let Some(frame) = frame? else {
                        return Ok(());
                    };
                    if frame.id == play::CLIENT_KEEP_ALIVE_ID {
                        let mut reader = PacketReader::new(&frame.payload);
                        let value = reader.read_i64()?;
                        reader.finish()?;
                        let Some((expected, sent_at)) = pending_keep_alive else {
                            return Err(ConnectionError::InvalidKeepAlive(value));
                        };
                        if expected != value {
                            return Err(ConnectionError::InvalidKeepAlive(value));
                        }
                        pending_keep_alive = None;
                        let rtt_ms = sent_at.elapsed().as_millis().min(i32::MAX as u128) as i32;
                        players.update_latency(entity_id, rtt_ms);
                    } else if frame.id == play::CLIENT_SETTINGS_ID {
                        if let Ok(settings) = play::ClientSettings::decode(&frame.payload) {
                            crate::players::set_skin_parts(entity_id, settings.skin_parts);
                            let skin = crate::players::skin_parts_metadata(entity_id);
                            transport.write_frame(play::SERVER_ENTITY_METADATA_ID, &skin).await?;
                            players.broadcast(
                                crate::players::Packet::new(play::SERVER_ENTITY_METADATA_ID, skin),
                                Some(entity_id),
                            );
                            let requested = settings.view_distance.max(2) as u8;
                            let new_vd = requested.clamp(2, config.play.view_distance);
                            if new_vd != view_distance {
                                view_distance = new_vd;
                                login.view_distance = view_distance;
                                transport
                                    .write_frame(
                                        play::SERVER_UPDATE_VIEW_DISTANCE_ID,
                                        &play::encode_update_view_distance(view_distance),
                                    )
                                    .await?;
                                players.set_view_distance(entity_id, view_distance);
                                entities.sync_viewer(entity_id);
                                let center = (
                                    (state.x.floor() as i32).div_euclid(16),
                                    (state.z.floor() as i32).div_euclid(16),
                                );
                                update_chunks(
                                    transport,
                                    center,
                                    &world,
                                    state.dimension,
                                    view_distance,
                                    &mut loaded_chunks,
                                )
                                .await?;
                            }
                        }
                    } else if frame.id == play::CLIENT_CHAT_COMMAND_ID
                        || frame.id == play::CLIENT_CHAT_COMMAND_SIGNED_ID
                    {
                        let command_text = if frame.id == play::CLIENT_CHAT_COMMAND_ID {
                            play::decode_chat_command(&frame.payload)?
                        } else {
                            play::ChatCommandSigned::decode(&frame.payload)?.command
                        };
                        if chat::has_illegal_characters(&command_text) {
                            warn!(
                                username = profile.username,
                                "disconnecting player for illegal characters in command"
                            );
                            let kick = chat::disconnect_packet(&chat::illegal_characters_reason());
                            transport.write_frame(kick.id, &kick.payload).await?;
                            return Ok(());
                        }
                        if !spam_limiter.check_now() {
                            warn!(
                                username = profile.username,
                                "disconnecting player for command spam"
                            );
                            let kick = chat::disconnect_packet(&chat::spam_reason());
                            transport.write_frame(kick.id, &kick.payload).await?;
                            return Ok(());
                        }
                        let sender = commands::CommandSender::Player {
                            entity_id,
                            uuid: profile.uuid,
                            username: profile.username.clone(),
                            permission_level,
                        };
                        let cmd_ctx = cmd_ctx.clone();
                        command_task.spawn(async move {
                            commands::execute(&cmd_ctx, &sender, &command_text).await;
                        });
                    } else if frame.id == play::CLIENT_TAB_COMPLETE_ID {
                        let req = play::CommandSuggestionsRequest::decode(&frame.payload)?;
                        let sender = commands::CommandSender::Player {
                            entity_id,
                            uuid: profile.uuid,
                            username: profile.username.clone(),
                            permission_level,
                        };
                        let (start, length, matches) =
                            commands::suggest(&cmd_ctx, &sender, &req.text);
                        let payload = play::encode_command_suggestions(
                            req.transaction_id,
                            start,
                            length,
                            &matches,
                        )?;
                        transport
                            .write_frame(play::SERVER_TAB_COMPLETE_ID, &payload)
                            .await?;
                    } else if frame.id == play::CLIENT_CHAT_MESSAGE_ID {
                        let chat_msg = play::ChatMessage::decode(&frame.payload)?;
                        if chat::has_illegal_characters(&chat_msg.message) {
                            warn!(
                                username = profile.username,
                                "disconnecting player for illegal characters in chat"
                            );
                            let kick = chat::disconnect_packet(&chat::illegal_characters_reason());
                            transport.write_frame(kick.id, &kick.payload).await?;
                            return Ok(());
                        }
                        if !spam_limiter.check_now() {
                            warn!(
                                username = profile.username,
                                "disconnecting player for chat spam"
                            );
                            let kick = chat::disconnect_packet(&chat::spam_reason());
                            transport.write_frame(kick.id, &kick.payload).await?;
                            return Ok(());
                        }
                        if !chat_msg.message.is_empty() {
                            chat::broadcast_chat(&players, &profile.username, &chat_msg.message);
                        }
                    } else if frame.id == play::CLIENT_CHAT_SESSION_UPDATE_ID {
                        let session = play::ChatSessionUpdate::decode(&frame.payload)?;
                        debug!(
                            username = profile.username,
                            session_id = %session.session_id,
                            "accepted chat session update"
                        );
                    } else if frame.id == play::CLIENT_MESSAGE_ACKNOWLEDGEMENT_ID {
                        let count = play::decode_message_acknowledgement(&frame.payload)?;
                        debug!(
                            username = profile.username,
                            count,
                            "accepted chat message acknowledgement"
                        );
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
                        if action == 1 {
                            let stats = &state.statistics;
                            transport.write_frame(
                                play::SERVER_STATISTICS_ID,
                                &play::encode_statistics(stats.jumps, stats.deaths),
                            ).await?;
                        } else if vitals.credits.on_client_command(action) {
                            // Credits finished: the portal check on the next tick sends the player home.
                        } else if action == 0 && state.health <= 0.0 && pending_teleport.is_none() {
                            let died_dim = state.dimension;
                            if !game.snapshot().rules.keep_inventory() {
                                entities.scatter_inventory_in(died_dim, state.x, state.y, state.z, &mut state.inventory);
                            }
                            handle_respawn(
                                transport,
                                &world,
                                &mut login,
                                &mut state,
                                view_distance,
                                &mut loaded_chunks,
                                next_teleport,
                                game.snapshot().rules.keep_inventory(),
                            ).await?;
                            containers.set_dimension_root(&world.dim_root(state.dimension));
                            portal_tracker.reset();
                            for pkt in active_effects.clear(entity_id).1 {
                                transport.write_frame(pkt.id, &pkt.payload).await?;
                            }
                            vitals.reset();
                            players.set_dimension(entity_id, state.dimension, state.x, state.y, state.z, state.yaw, state.pitch);
                            pending_teleport = Some(next_teleport);
                            next_teleport = next_teleport.wrapping_add(1).max(1);
                            fall_distance = 0.0;
                            sprinting = false;
                            sneaking = false;
                            active_dig = None;
                            containers.reset();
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
                            0 => {
                                if let Some(head) = sleeping_bed.take() {
                                    sleep_ticks = 0;
                                    crate::beds::set_bed_occupied(&world, &players, head, false);
                                    players.set_sleeping(entity_id, None);
                                }
                            }
                            1 => sprinting = !sneaking && state.food > 6,
                            2 => sprinting = false,
                            3 | 4 | 5 | 6 => {}
                            _ => unreachable!("validated entity action"),
                        }
                    } else if frame.id == play::CLIENT_PLAYER_INPUT_ID {
                        let flags = play::decode_player_input(&frame.payload)?;
                        let was_sneaking = sneaking;
                        sneaking = flags & 0x20 != 0;
                        if sneaking && entities.is_riding(entity_id) {
                            entities.dismount_player(entity_id);
                        }
                        if sneaking && !was_sneaking {
                            // Shift dismounts animals and shakes shoulder parrots off.
                            entities.dismount(entity_id);
                            entities.release_shoulder_parrots(
                                entity_id,
                                profile.uuid,
                                state.dimension,
                                [state.x, state.y, state.z],
                            );
                        }
                        // Like vanilla, the sprint key bit does not decide the sprint state:
                        // the client keeps sprinting after Ctrl is released and reports
                        // start/stop through Player Command (entity action 1/2).
                        if sneaking {
                            sprinting = false;
                        }
                    } else if frame.id == play::CLIENT_BLOCK_DIG_ID {
                        if pending_teleport.is_some() {
                            return Err(ConnectionError::ActionBeforeTeleport);
                        }
                        let dig = play::BlockDig::decode(&frame.payload)?;
                        if dig.status == crate::interact::DIG_STATUS_RELEASE_USE_ITEM {
                            let bow_before = state.inventory.selected_slot();
                            let tipped_potion = crate::projectiles::find_arrow_slot(&state.inventory)
                                .map(|slot| state.inventory.slots[slot])
                                .filter(|stack| stack.item_id == crate::brewing::TIPPED_ARROW)
                                .and_then(|stack| stack.potion());
                            if let Some(release) = interaction.release_use(&mut state) {
                                let infinity = crate::enchant::has_infinity(&bow_before);
                                let origin = crate::projectiles::player_launch_origin(state.x, state.y, state.z);
                                let vel = crate::projectiles::bow_launch_velocity(state.yaw, state.pitch, release.power);
                                let mut arrow = crate::projectiles::ProjectileState::arrow(
                                    entity_id,
                                    profile.username.clone(),
                                    true,
                                    release.critical,
                                    state.game_mode != 1 && !infinity,
                                    crate::projectiles::ARROW_BASE_DAMAGE + crate::enchant::power_bonus(&bow_before),
                                );
                                arrow.punch = bow_before.enchant_level(crate::enchant::ids::PUNCH);
                                arrow.flame = bow_before.enchant_level(crate::enchant::ids::FLAME) > 0;
                                arrow.potion = tipped_potion.unwrap_or(0);
                                entities.spawn_projectile_in(state.dimension, arrow, origin, vel);
                                if state.game_mode != 1 {
                                    let index = state.inventory.selected_index();
                                    let broke = crate::enchant::damage_item(
                                        &mut state.inventory.slots[index],
                                        1,
                                        &mut rand::thread_rng(),
                                    );
                                    sync_inventory_slot(transport, &state, index).await?;
                                    if broke {
                                        crate::sounds::play_at_in(
                                            &players,
                                            state.dimension,
                                            "minecraft:entity.item.break",
                                            crate::sounds::SoundCategory::Players,
                                            origin,
                                            0.8,
                                            0.8 + rand::random::<f32>() * 0.4,
                                            None,
                                        );
                                    }
                                }
                                let r: f32 = rand::Rng::gen_range(&mut rand::thread_rng(), 0.0..1.0);
                                let pitch = 1.0 / (r * 0.4 + 1.2) + release.power * 0.5;
                                crate::sounds::play_at_in(
                                    &players,
                                    state.dimension,
                                    "minecraft:entity.arrow.shoot",
                                    crate::sounds::SoundCategory::Players,
                                    origin,
                                    1.0,
                                    pitch,
                                    None,
                                );
                                if let Some(slot) = release.consumed_slot {
                                    sync_inventory_slot(transport, &state, slot).await?;
                                }
                            }
                            continue;
                        }
                        if matches!(dig.status, 3 | 4) {
                            drop_held_item(&entities, &mut state, dig.status == 3);
                        } else {
                            let pos = (dig.x, dig.y, dig.z);
                            if matches!(dig.status, 0 | 1 | 2)
                                && spawn_protection(state.dimension).contains(pos)
                            {
                                active_dig = None;
                                resync_block_action(
                                    transport, &world, state.dimension, dig.sequence, &[pos],
                                ).await?;
                                continue;
                            }
                            let removed_state = if matches!(dig.status, 0 | 2) {
                                world.block_state_in(state.dimension, dig.x, dig.y, dig.z).await.unwrap_or(0)
                            } else {
                                0
                            };
                            let held_before = state.inventory.selected_slot();
                            handle_block_dig(
                                transport,
                                &world,
                                &entities,
                                &mut state,
                                &mut active_dig,
                                dig,
                                active_effects.dig_speed_multiplier(),
                            )
                            .await?;
                            if held_before.is_damageable() && state.inventory.selected_slot().is_empty() {
                                crate::sounds::play_at_in(
                                    &players,
                                    state.dimension,
                                    "minecraft:entity.item.break",
                                    crate::sounds::SoundCategory::Players,
                                    [state.x, state.y + 1.0, state.z],
                                    0.8,
                                    0.8 + rand::random::<f32>() * 0.4,
                                    None,
                                );
                            }
                            let broke_block = removed_state != terrain::AIR
                                && world
                                    .block_state_in(state.dimension, dig.x, dig.y, dig.z)
                                    .await
                                    .is_ok_and(|now| now == terrain::AIR);
                            if broke_block {
                                if let Some(block) = crate::blocks::by_state(removed_state) {
                                    crate::sounds::play_at_in(
                                        &players,
                                        state.dimension,
                                        crate::sounds::material_group(block.name).break_sound(),
                                        crate::sounds::SoundCategory::Blocks,
                                        [f64::from(dig.x) + 0.5, f64::from(dig.y) + 0.5, f64::from(dig.z) + 0.5],
                                        1.0,
                                        0.8,
                                        Some(entity_id),
                                    );
                                }
                                let broken_portals = crate::portals::cleanup_broken_portals(
                                    &world,
                                    state.dimension,
                                    dig.x,
                                    dig.y,
                                    dig.z,
                                    removed_state,
                                );
                                if !broken_portals.is_empty() {
                                    players.broadcast_block_changes_in(state.dimension, &broken_portals, None);
                                }
                                if dig.status == 2 && state.game_mode != 1 {
                                    let held = held_before.item_id;
                                    if let Some(block) = crate::blocks::by_state(removed_state) {
                                        if crate::blocks::can_harvest(block, held)
                                            && !crate::enchant::silk_touch(&held_before)
                                        {
                                            let xp = crate::experience::roll_ore_xp(
                                                block.name,
                                                &mut rand::thread_rng(),
                                            );
                                            if xp > 0 {
                                                entities.spawn_xp_orbs_in(
                                                    state.dimension,
                                                    [
                                                        f64::from(dig.x) + 0.5,
                                                        f64::from(dig.y) + 0.5,
                                                        f64::from(dig.z) + 0.5,
                                                    ],
                                                    xp,
                                                );
                                            }
                                        }
                                    }
                                }
                                if crate::brewing::is_brewing_state(removed_state) {
                                    crate::brewing::drop_contents_in(
                                        &crate::brewing::BrewingStore::shared(&world.dim_root(state.dimension)),
                                        &entities,
                                        state.dimension,
                                        (dig.x, dig.y, dig.z),
                                    );
                                }
                                if crate::hopper::is_hopper(removed_state)
                                    || crate::hopper::is_dispenser_like(removed_state)
                                {
                                    crate::hopper::drop_contents_in(
                                        &world.dim_root(state.dimension),
                                        &entities,
                                        state.dimension,
                                        (dig.x, dig.y, dig.z),
                                        removed_state,
                                    );
                                }
                                if crate::furnace::kind_of_state(removed_state).is_some() {
                                    let dim_furnaces = crate::furnace::FurnaceStore::shared(
                                        &world.dim_root(state.dimension),
                                    );
                                    crate::furnace::drop_contents_in(
                                        &dim_furnaces,
                                        &entities,
                                        state.dimension,
                                        (dig.x, dig.y, dig.z),
                                    );
                                }
                            }
                            broadcast_block(&players, &world, state.dimension, entity_id, dig.x, dig.y, dig.z).await;
                        }
                    } else if frame.id == play::CLIENT_BLOCK_PLACE_ID {
                        if pending_teleport.is_some() {
                            return Err(ConnectionError::ActionBeforeTeleport);
                        }
                        let place = play::BlockPlace::decode(&frame.payload)?;
                        let protection = spawn_protection(state.dimension);
                        let clicked_pos = (place.x, place.y, place.z);
                        if protection.contains(clicked_pos) {
                            resync_block_action(
                                transport,
                                &world,
                                state.dimension,
                                place.sequence,
                                &[clicked_pos, place_target(&place)],
                            ).await?;
                            continue;
                        }
                        if place.hand == 0 && (!sneaking || state.inventory.selected_slot().is_empty()) {
                            let clicked = world.block_state_in(state.dimension, place.x, place.y, place.z).await?;
                            if crate::signs::is_sign_state(clicked) {
                                let pos = (place.x, place.y, place.z);
                                transport
                                    .write_frame(
                                        play::SERVER_ACKNOWLEDGE_DIGGING_ID,
                                        &play::encode_sequence(place.sequence),
                                    )
                                    .await?;
                                let reach = (f64::from(pos.0) + 0.5 - state.x).powi(2)
                                    + (f64::from(pos.1) + 0.5 - state.y).powi(2)
                                    + (f64::from(pos.2) + 0.5 - state.z).powi(2);
                                if reach <= crate::signs::EDIT_REACH_SQ {
                                    let front = crate::signs::facing_front(clicked, pos, state.x, state.z);
                                    editing_sign = Some((state.dimension, pos));
                                    transport
                                        .write_frame(
                                            crate::signs::SERVER_OPEN_SIGN_EDITOR_ID,
                                            &crate::signs::encode_open_sign_editor(pos, front),
                                        )
                                        .await?;
                                }
                                continue;
                            }
                        }
                        if containers
                            .try_open_block(transport, &world, &mut state, sneaking, &place)
                            .await?
                        {
                            continue;
                        }
                        if !sneaking && place.hand == 0 {
                            if protection.is_active()
                                && crate::beds::bed_parts_in(
                                    &world, state.dimension, place.x, place.y, place.z,
                                ).is_some_and(|parts| {
                                    protection.contains(parts.head) || protection.contains(parts.foot)
                                })
                            {
                                resync_block_action(
                                    transport, &world, state.dimension, place.sequence, &[clicked_pos],
                                ).await?;
                                continue;
                            }
                            let (changed, release) = crate::interact::use_block_in(
                                &world,
                                state.dimension,
                                place.x,
                                place.y,
                                place.z,
                            )
                            .await?;
                            if !changed.is_empty() {
                                transport
                                    .write_frame(
                                        play::SERVER_ACKNOWLEDGE_DIGGING_ID,
                                        &play::encode_sequence(place.sequence),
                                    )
                                    .await?;
                                let (sx, sy, sz, sstate) = changed[0];
                                if state.dimension == Dimension::Overworld {
                                    crate::sounds::play_block_interact(&players, sstate, sx, sy, sz);
                                }
                                for (x, y, z, block_state) in changed {
                                    transport
                                        .write_frame(
                                            play::SERVER_BLOCK_CHANGE_ID,
                                            &play::encode_block_change(x, y, z, block_state),
                                        )
                                        .await?;
                                    players.broadcast_block_change_in(
                                        state.dimension,
                                        x,
                                        y,
                                        z,
                                        block_state,
                                        Some(entity_id),
                                    );
                                    if let Some(ticks) = release {
                                        crate::interact::schedule_button_release_in(
                                            world.clone(),
                                            players.clone(),
                                            state.dimension,
                                            x,
                                            y,
                                            z,
                                            ticks,
                                        );
                                    }
                                }
                                continue;
                            }
                            match crate::beds::try_use_bed_in(
                                &world,
                                state.dimension,
                                &players,
                                &entities,
                                &game,
                                state.respawn_pos,
                                place.x,
                                place.y,
                                place.z,
                            ) {
                                crate::beds::SleepAttempt::Exploded { .. } => {
                                    transport
                                        .write_frame(
                                            play::SERVER_ACKNOWLEDGE_DIGGING_ID,
                                            &play::encode_sequence(place.sequence),
                                        )
                                        .await?;
                                    continue;
                                }
                                crate::beds::SleepAttempt::Started {
                                    head,
                                    respawn_updated,
                                } => {
                                    transport
                                        .write_frame(
                                            play::SERVER_ACKNOWLEDGE_DIGGING_ID,
                                            &play::encode_sequence(place.sequence),
                                        )
                                        .await?;
                                    if respawn_updated {
                                        state.respawn_pos = Some(head);
                                        state.respawn_forced = false;
                                        state.respawn_angle = 0.0;
                                        let pkt = crate::beds::chat_translate(crate::beds::MSG_SET_SPAWN);
                                        transport.write_frame(pkt.id, &pkt.payload).await?;
                                    }
                                    sleeping_bed = Some(head);
                                    sleep_ticks = 0;
                                    crate::beds::set_bed_occupied(&world, &players, head, true);
                                    players.set_sleeping(entity_id, Some(head));
                                    continue;
                                }
                                crate::beds::SleepAttempt::Blocked {
                                    reason_key,
                                    head,
                                    respawn_updated,
                                } => {
                                    transport
                                        .write_frame(
                                            play::SERVER_ACKNOWLEDGE_DIGGING_ID,
                                            &play::encode_sequence(place.sequence),
                                        )
                                        .await?;
                                    if respawn_updated {
                                        state.respawn_pos = Some(head);
                                        state.respawn_forced = false;
                                        state.respawn_angle = 0.0;
                                        let pkt = crate::beds::chat_translate(crate::beds::MSG_SET_SPAWN);
                                        transport.write_frame(pkt.id, &pkt.payload).await?;
                                    }
                                    let pkt = crate::beds::action_bar_translate(reason_key);
                                    transport.write_frame(pkt.id, &pkt.payload).await?;
                                    continue;
                                }
                                crate::beds::SleepAttempt::NotABed => {}
                            }
                        }
                        // Minecarts, item frames, paintings, armor stands, end crystals.
                        if crate::vehicle_net::try_place_entity_item(transport, &entities, &mut state, &place).await? {
                            continue;
                        }
                        // Eye of ender on an end portal frame.
                        if place.hand == 0
                            && !place.world_border_hit
                            && state.inventory.selected_slot().item_id == crate::end_portal::ITEM_ENDER_EYE
                            && (f64::from(place.x) + 0.5 - state.x).powi(2)
                                + (f64::from(place.y) + 0.5 - state.y).powi(2)
                                + (f64::from(place.z) + 0.5 - state.z).powi(2)
                                <= 36.0
                        {
                            if let Some(insert) = crate::end_portal::try_insert_eye(
                                &world,
                                state.dimension,
                                place.x,
                                place.y,
                                place.z,
                                protection,
                            ) {
                                transport
                                    .write_frame(
                                        play::SERVER_ACKNOWLEDGE_DIGGING_ID,
                                        &play::encode_sequence(place.sequence),
                                    )
                                    .await?;
                                for &(bx, by, bz, bstate) in &insert.changes {
                                    transport
                                        .write_frame(
                                            play::SERVER_BLOCK_CHANGE_ID,
                                            &play::encode_block_change(bx, by, bz, bstate),
                                        )
                                        .await?;
                                }
                                players.broadcast_block_changes_in(state.dimension, &insert.changes, Some(entity_id));
                                let pos = [f64::from(place.x) + 0.5, f64::from(place.y) + 0.5, f64::from(place.z) + 0.5];
                                crate::sounds::play_at_in(
                                    &players,
                                    state.dimension,
                                    "minecraft:block.end_portal_frame.fill",
                                    crate::sounds::SoundCategory::Blocks,
                                    pos,
                                    1.0,
                                    1.0,
                                    None,
                                );
                                if insert.portal_created {
                                    crate::sounds::play_at_in(
                                        &players,
                                        state.dimension,
                                        "minecraft:block.end_portal.spawn",
                                        crate::sounds::SoundCategory::Blocks,
                                        pos,
                                        1.0,
                                        1.0,
                                        None,
                                    );
                                }
                                if state.game_mode != 1 {
                                    state.inventory.selected_slot_mut().shrink(1);
                                    sync_inventory_slot(transport, &state, state.inventory.selected_index()).await?;
                                }
                                continue;
                            }
                        }
                        // Flint and steel / fire charge: light Nether portal or place fire.
                        let held_id = state.inventory.selected_slot().item_id;
                        if place.hand == 0
                            && matches!(
                                held_id,
                                crate::portals::ITEM_FLINT_AND_STEEL | crate::portals::ITEM_FIRE_CHARGE
                            )
                            && !place.world_border_hit
                        {
                            let reach = (f64::from(place.x) + 0.5 - state.x).powi(2)
                                + (f64::from(place.y) + 0.5 - state.y).powi(2)
                                + (f64::from(place.z) + 0.5 - state.z).powi(2);
                            if reach <= 36.0 {
                                if crate::redstone::ignite_tnt(&world, state.dimension, (place.x, place.y, place.z)) {
                                    transport
                                        .write_frame(
                                            play::SERVER_ACKNOWLEDGE_DIGGING_ID,
                                            &play::encode_sequence(place.sequence),
                                        )
                                        .await?;
                                    continue;
                                }
                                let clicked = world
                                    .block_state_in(state.dimension, place.x, place.y, place.z)
                                    .await?;
                                let target = if place.inside_block || crate::blocks::is_replaceable(clicked) {
                                    (place.x, place.y, place.z)
                                } else {
                                    place_target(&place)
                                };
                                if protection.contains(target) {
                                    resync_block_action(
                                        transport, &world, state.dimension, place.sequence, &[target],
                                    ).await?;
                                    continue;
                                }
                                let (lit_portal, changes) =
                                    crate::portals::use_igniter(&world, state.dimension, target, protection)?;
                                transport
                                    .write_frame(
                                        play::SERVER_ACKNOWLEDGE_DIGGING_ID,
                                        &play::encode_sequence(place.sequence),
                                    )
                                    .await?;
                                if !changes.is_empty() {
                                    for &(bx, by, bz, bstate) in &changes {
                                        transport
                                            .write_frame(
                                                play::SERVER_BLOCK_CHANGE_ID,
                                                &play::encode_block_change(bx, by, bz, bstate),
                                            )
                                            .await?;
                                    }
                                    players.broadcast_block_changes_in(
                                        state.dimension,
                                        &changes,
                                        Some(entity_id),
                                    );
                                    let pos = [
                                        f64::from(target.0) + 0.5,
                                        f64::from(target.1) + 0.5,
                                        f64::from(target.2) + 0.5,
                                    ];
                                    crate::sounds::play_at_in(
                                        &players,
                                        state.dimension,
                                        "minecraft:item.flintandsteel.use",
                                        crate::sounds::SoundCategory::Blocks,
                                        pos,
                                        1.0,
                                        1.0,
                                        None,
                                    );
                                    if lit_portal {
                                        crate::sounds::play_at_in(
                                            &players,
                                            state.dimension,
                                            "minecraft:block.portal.trigger",
                                            crate::sounds::SoundCategory::Blocks,
                                            pos,
                                            1.0,
                                            1.0,
                                            None,
                                        );
                                    }
                                    if held_id == crate::portals::ITEM_FIRE_CHARGE && state.game_mode != 1 {
                                        state.inventory.selected_slot_mut().shrink(1);
                                        sync_inventory_slot(
                                            transport,
                                            &state,
                                            state.inventory.selected_index(),
                                        )
                                        .await?;
                                    }
                                }
                                continue;
                            }
                        }
                        // Bone meal, hoes, shovels, axes, honeycomb and the composter.
                        if place.hand == 0 && !place.world_border_hit {
                            let reach = (f64::from(place.x) + 0.5 - state.x).powi(2)
                                + (f64::from(place.y) + 0.5 - state.y).powi(2)
                                + (f64::from(place.z) + 0.5 - state.z).powi(2);
                            if reach <= 36.0 {
                                let face = crate::farming::DIRS6[(place.direction as usize).min(5)];
                                let mut held = *state.inventory.selected_slot_mut();
                                if let Some(used) = crate::bonemeal::use_item_on_block(
                                    &world,
                                    &players,
                                    &entities,
                                    &game,
                                    state.dimension,
                                    (place.x, place.y, place.z),
                                    face,
                                    &mut held,
                                    state.game_mode,
                                    sneaking,
                                    Some(entity_id),
                                    protection,
                                ) {
                                    transport
                                        .write_frame(
                                            play::SERVER_ACKNOWLEDGE_DIGGING_ID,
                                            &play::encode_sequence(place.sequence),
                                        )
                                        .await?;
                                    for &(bx, by, bz, bstate) in &used.changes {
                                        transport
                                            .write_frame(
                                                play::SERVER_BLOCK_CHANGE_ID,
                                                &play::encode_block_change(bx, by, bz, bstate),
                                            )
                                            .await?;
                                    }
                                    if used.used {
                                        *state.inventory.selected_slot_mut() = held;
                                        sync_inventory_slot(transport, &state, state.inventory.selected_index()).await?;
                                    }
                                    continue;
                                }
                            }
                        }
                        let (changed, placed_sound) =
                            handle_block_place(transport, &world, &mut state, place, protection).await?;
                        if let Some((px, py, pz, pstate)) = placed_sound {
                            if let Some(block) = crate::blocks::by_state(pstate) {
                                crate::sounds::play_at_in(
                                    &players,
                                    state.dimension,
                                    crate::sounds::material_group(block.name).place_sound(),
                                    crate::sounds::SoundCategory::Blocks,
                                    [f64::from(px) + 0.5, f64::from(py) + 0.5, f64::from(pz) + 0.5],
                                    1.0,
                                    0.8,
                                    Some(entity_id),
                                );
                            }
                        }
                        for (x, y, z) in changed {
                            broadcast_block(&players, &world, state.dimension, entity_id, x, y, z).await;
                        }
                        if let Some((px, py, pz, pstate)) = placed_sound {
                            crate::vehicle_net::reshape_placed_rail(&world, &players, state.dimension, (px, py, pz), pstate);
                        }
                        if let Some((px, py, pz, pstate)) = placed_sound {
                            if crate::signs::is_sign_state(pstate) {
                                // A freshly placed sign opens its editor on the front.
                                world.signs.remove(state.dimension, (px, py, pz));
                                editing_sign = Some((state.dimension, (px, py, pz)));
                                transport
                                    .write_frame(
                                        crate::signs::SERVER_OPEN_SIGN_EDITOR_ID,
                                        &crate::signs::encode_open_sign_editor((px, py, pz), true),
                                    )
                                    .await?;
                            }
                        }
                    } else if frame.id == CLIENT_RECIPE_BOOK_CHANGE_SETTINGS_ID {
                        let (book, settings) = decode_recipe_book_change_settings(&frame.payload)?;
                        state.recipe_book_settings[book] = settings;
                    } else if frame.id == play::CLIENT_HELD_ITEM_SLOT_ID {
                        let mut reader = PacketReader::new(&frame.payload);
                        let slot = reader.read_i16()?;
                        reader.finish()?;
                        if !(0..=8).contains(&slot) {
                            return Err(CodecError::InvalidValue("invalid hotbar slot").into());
                        }
                        if state.inventory.selected != slot as u8 {
                            last_attack_tick = crate::combat::now_tick();
                            interaction.cancel_use();
                        }
                        state.inventory.selected = slot as u8;
                    } else if frame.id == play::CLIENT_CHANGE_GAMEMODE_ID {
                        let mut reader = PacketReader::new(&frame.payload);
                        let mode = reader.read_varint()?;
                        reader.finish()?;
                        let mode = u8::try_from(mode)
                            .ok()
                            .and_then(GameMode::from_id)
                            .ok_or(CodecError::InvalidValue("invalid game mode"))?;
                        if permission_level >= 2 {
                            for (id, payload) in survival::set_game_mode(&mut state, mode) {
                                transport.write_frame(id, &payload).await?;
                            }
                            players.update_game_mode(entity_id, mode.id());
                            info!(username = %profile.username, mode = mode.id(), "game mode changed via F3+F4");
                        }
                    } else if frame.id == play::CLIENT_CONTAINER_CLICK_ID {
                        containers.handle_click(transport, &mut state, &frame.payload).await?;
                        throw_container_drops(&entities, &state, &mut containers);
                        let furnace_xp = containers.take_earned_xp();
                        if furnace_xp > 0 {
                            entities.spawn_xp_orbs_in(state.dimension, [state.x, state.y + 0.5, state.z], furnace_xp);
                        }
                        crate::trading::sync_trades(&mut containers, transport, &entities).await?;
                    } else if frame.id == crate::trading::CLIENT_SELECT_TRADE_ID {
                        containers.handle_select_trade(transport, &mut state, &frame.payload).await?;
                    } else if frame.id == crate::signs::CLIENT_UPDATE_SIGN_ID {
                        let update = crate::signs::UpdateSign::decode(&frame.payload)?;
                        if editing_sign.take() == Some((state.dimension, update.pos))
                            && !spawn_protection(state.dimension).contains(update.pos)
                        {
                            let (x, y, z) = update.pos;
                            let near = (f64::from(x) + 0.5 - state.x).powi(2)
                                + (f64::from(y) + 0.5 - state.y).powi(2)
                                + (f64::from(z) + 0.5 - state.z).powi(2)
                                <= crate::signs::EDIT_REACH_SQ;
                            let sign_state = world.block_state_in(state.dimension, x, y, z).await?;
                            if near && crate::signs::is_sign_state(sign_state) {
                                let text = world.signs.update_side(state.dimension, update.pos, update.front, update.lines);
                                players.broadcast_sign_text(
                                    state.dimension,
                                    x,
                                    y,
                                    z,
                                    sign_state,
                                    &crate::signs::sign_nbt(&text),
                                );
                            }
                        }
                    } else if frame.id == play::CLIENT_CONTAINER_CLOSE_ID {
                        containers.handle_close(transport, &mut state, &frame.payload).await?;
                    } else if frame.id == play::CLIENT_ENCHANT_ITEM_ID {
                        containers.handle_enchant_button(transport, &mut state, &frame.payload).await?;
                    } else if frame.id == play::CLIENT_NAME_ITEM_ID {
                        containers.handle_name_item(transport, &mut state, &frame.payload).await?;
                    } else if frame.id == play::CLIENT_SET_CREATIVE_SLOT_ID {
                        containers.handle_creative(transport, &mut state, &frame.payload).await?;
                        throw_container_drops(&entities, &state, &mut containers);
                    } else if frame.id == play::CLIENT_CHUNK_BATCH_RECEIVED_ID {
                        let mut reader = PacketReader::new(&frame.payload);
                        let chunks_per_tick = reader.read_f32()?;
                        reader.finish()?;
                        if !chunks_per_tick.is_finite() || chunks_per_tick < 0.0 {
                            return Err(CodecError::InvalidValue("invalid chunk batch rate").into());
                        }
                    } else if frame.id == crate::animals::CLIENT_MOVE_VEHICLE_ID
                        && entities.rider_mount(entity_id).is_some()
                    {
                        // The rider's client simulates its mount and reports where it went.
                        let (pos, yaw, pitch, on_ground) = crate::animals::decode_move_vehicle(&frame.payload)?;
                        let previous_center = (
                            (state.x.floor() as i32).div_euclid(16),
                            (state.z.floor() as i32).div_euclid(16),
                        );
                        if let Some(accepted) = entities.mount_move(entity_id, pos, yaw, pitch, on_ground) {
                            state.x = accepted[0];
                            state.y = accepted[1];
                            state.z = accepted[2];
                            players.update_transform(
                                entity_id, state.x, state.y, state.z, state.yaw, state.pitch, on_ground,
                            );
                            let new_center = (
                                (state.x.floor() as i32).div_euclid(16),
                                (state.z.floor() as i32).div_euclid(16),
                            );
                            if new_center != previous_center {
                                update_chunks(
                                    transport,
                                    new_center,
                                    &world,
                                    state.dimension,
                                    view_distance,
                                    &mut loaded_chunks,
                                )
                                .await?;
                            }
                        }
                    } else if matches!(
                        frame.id,
                        play::CLIENT_POSITION_ID | play::CLIENT_POSITION_LOOK_ID | play::CLIENT_LOOK_ID | play::CLIENT_FLYING_ID
                    ) && entities.rider_mount(entity_id).is_some()
                    {
                        // Riding: the client sends a placeholder position (y = -999); only look matters.
                        if let Some(movement) = play::PlayerMovement::decode(frame.id, &frame.payload)? {
                            if let (Some(yaw), Some(pitch)) = (movement.yaw, movement.pitch) {
                                if yaw.is_finite() && pitch.is_finite() {
                                    state.yaw = yaw;
                                    state.pitch = pitch;
                                }
                            }
                        }
                    } else if let Some(movement) = play::PlayerMovement::decode(frame.id, &frame.payload)? {
                        if pending_teleport.is_some() {
                            return Err(ConnectionError::MovementBeforeTeleport);
                        }
                        let previous_center = (
                            (state.x.floor() as i32).div_euclid(16),
                            (state.z.floor() as i32).div_euclid(16),
                        );
                        let health_before_move = state.health;
                        let fall_before_move = fall_distance;
                        let mut update = apply_movement(
                            &world,
                            &mut state,
                            movement,
                            &mut fall_distance,
                            sprinting,
                            &active_effects,
                        )
                        .await?;
                        if state.on_ground
                            && fall_before_move > 0.5
                            && state.game_mode != 3
                            && !spawn_protection(state.dimension).contains((
                                state.x.floor() as i32, 0, state.z.floor() as i32,
                            ))
                        {
                            crate::bonemeal::trample_farmland(
                                &world,
                                &players,
                                &entities,
                                state.dimension,
                                [state.x, state.y, state.z],
                                fall_before_move,
                            );
                        }
                        if !game.snapshot().rules.fall_damage() && (update.health_changed || update.died) {
                            state.health = health_before_move;
                            update.health_changed = false;
                            update.died = false;
                        }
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
                            if state.health > 0.0 {
                                crate::sounds::play_player_hurt(&players, [state.x, state.y, state.z]);
                            }
                        }
                        if update.died {
                            state.statistics.record_death();
                            if let Some(head) = sleeping_bed.take() {
                                sleep_ticks = 0;
                                crate::beds::set_bed_occupied(&world, &players, head, false);
                                players.set_sleeping(entity_id, None);
                            }
                            let sound = crate::sounds::player_death_packet_and_broadcast(
                            &players,
                            [state.x, state.y, state.z],
                            entity_id,
                        );
                        transport.write_frame(sound.id, &sound.payload).await?;
                            handle_death_xp(
                                transport,
                                &entities,
                                &mut state,
                                game.snapshot().rules.keep_inventory(),
                            )
                            .await?;
                            let death_nbt = chat::death_component(
                                &profile.username,
                                "death.fell.accident.generic",
                            )
                            .to_nbt();
                            transport.write_frame(
                                play::SERVER_DEATH_COMBAT_EVENT_ID,
                                &play::encode_death_nbt(login.entity_id, &death_nbt),
                            ).await?;
                            if game.snapshot().rules.show_death_messages() {
                                let chat_payload = play::encode_system_chat_nbt(&death_nbt, false);
                                transport
                                    .write_frame(play::SERVER_SYSTEM_CHAT_ID, &chat_payload)
                                    .await?;
                                players.broadcast(
                                    players::Packet::new(play::SERVER_SYSTEM_CHAT_ID, chat_payload),
                                    Some(entity_id),
                                );
                            }
                            active_dig = None;
                        }
                        let new_center = (
                            (state.x.floor() as i32).div_euclid(16),
                            (state.z.floor() as i32).div_euclid(16),
                        );
                        players.update_transform(
                            entity_id, state.x, state.y, state.z, state.yaw, state.pitch, movement.on_ground,
                        );
                        if new_center != previous_center {
                            update_chunks(
                                transport,
                                new_center,
                                &world,
                                state.dimension,
                                view_distance,
                                &mut loaded_chunks,
                            )
                            .await?;
                        }
                    } else if frame.id == crate::interact::CLIENT_ABILITIES_ID {
                        let flying = crate::interact::decode_abilities(&frame.payload)?;
                        interaction.flying = flying && matches!(state.game_mode, 1 | 3);
                    } else if frame.id == crate::interact::CLIENT_USE_ITEM_ID {
                        let use_item = crate::interact::UseItem::decode(&frame.payload)?;
                        if pending_teleport.is_some() {
                            return Err(ConnectionError::ActionBeforeTeleport);
                        }
                        transport
                            .write_frame(
                                play::SERVER_ACKNOWLEDGE_DIGGING_ID,
                                &play::encode_sequence(use_item.sequence),
                            )
                            .await?;
                        if use_item.hand == 0 {
                            // Carrot / warped fungus on a stick boosts the mount.
                            if let Some(cost) = entities.try_boost(entity_id, state.inventory.selected_slot().item_id) {
                                if state.game_mode != 1 {
                                    let index = state.inventory.selected_index();
                                    let slot = state.inventory.selected_slot_mut();
                                    if crate::enchant::damage_item(slot, cost, &mut rand::thread_rng()) {
                                        *slot = ItemStack::EMPTY;
                                    }
                                    sync_inventory_slot(transport, &state, index).await?;
                                }
                            }
                        }
                        if use_item.hand == 0
                            && crate::vehicle_net::try_use_boat(
                                transport,
                                &entities,
                                &mut state,
                                use_item.yaw,
                                use_item.pitch,
                                sneaking,
                            )
                            .await?
                        {
                            continue;
                        }
                        if use_item.hand == 0
                            && !interaction.start_eating(&state)
                            && !interaction.start_bow(&state)
                        {
                            let protection = spawn_protection(state.dimension);
                            if state.inventory.selected_slot().item_id == crate::end_portal::ITEM_ENDER_EYE
                                && state.dimension == Dimension::Overworld
                            {
                                if let Some(target) = world.with_generation_seed(|| {
                                    crate::stronghold::eye_target(state.x, state.z)
                                }) {
                                    let origin = [state.x, state.y + 1.62 - 0.1, state.z];
                                    let survive = rand::Rng::gen_range(&mut rand::thread_rng(), 0..5) > 0;
                                    entities.spawn_eye_of_ender(state.dimension, origin, target, survive);
                                    crate::sounds::play_at_in(
                                        &players,
                                        state.dimension,
                                        "minecraft:entity.ender_eye.launch",
                                        crate::sounds::SoundCategory::Neutral,
                                        origin,
                                        1.0,
                                        1.0,
                                        None,
                                    );
                                    if state.game_mode != 1 {
                                        state.inventory.selected_slot_mut().shrink(1);
                                        sync_inventory_slot(transport, &state, state.inventory.selected_index()).await?;
                                    }
                                }
                                continue;
                            }
                            let held_potion = state.inventory.selected_slot().potion();
                            if let Some((kind, changed_slot)) = crate::projectiles::consume_thrown_item(
                                &mut state.inventory,
                                state.game_mode == 1,
                            ) {
                                let origin = crate::projectiles::player_launch_origin(state.x, state.y, state.z);
                                let is_potion = matches!(
                                    kind,
                                    crate::projectiles::ProjectileKind::SplashPotion
                                        | crate::projectiles::ProjectileKind::LingeringPotion
                                );
                                let vel = if is_potion {
                                    crate::projectiles::potion_launch_velocity(use_item.yaw, use_item.pitch)
                                } else {
                                    crate::projectiles::thrown_launch_velocity(use_item.yaw, use_item.pitch)
                                };
                                let mut projectile = crate::projectiles::ProjectileState::thrown(
                                    kind,
                                    entity_id,
                                    profile.username.clone(),
                                    true,
                                );
                                projectile.potion = held_potion.unwrap_or(0);
                                entities.spawn_projectile_in(state.dimension, projectile, origin, vel);
                                if let Some(slot) = changed_slot {
                                    sync_inventory_slot(transport, &state, slot).await?;
                                }
                            } else if let Some(changed) = crate::interact::use_glass_bottle_in(
                                &world,
                                state.dimension,
                                &mut state,
                                use_item.yaw,
                                use_item.pitch,
                                protection,
                            )
                            .await?
                            {
                                for slot in changed {
                                    sync_inventory_slot(transport, &state, slot).await?;
                                }
                            } else if let Some(outcome) = crate::interact::use_bucket_in(
                                &world,
                                state.dimension,
                                &mut state,
                                use_item.yaw,
                                use_item.pitch,
                                protection,
                            )
                            .await?
                            {
                                if let Some((x, y, z, new_state)) = outcome.changed {
                                    transport
                                        .write_frame(
                                            play::SERVER_BLOCK_CHANGE_ID,
                                            &play::encode_block_change(x, y, z, new_state),
                                        )
                                        .await?;
                                    players.broadcast_block_change_in(
                                        state.dimension,
                                        x,
                                        y,
                                        z,
                                        new_state,
                                        Some(entity_id),
                                    );
                                } else if let Some((x, y, z)) = outcome.denied_at {
                                    if let Ok(block_state) = world.block_state_in(state.dimension, x, y, z).await {
                                        transport
                                            .write_frame(
                                                play::SERVER_BLOCK_CHANGE_ID,
                                                &play::encode_block_change(x, y, z, block_state),
                                            )
                                            .await?;
                                    }
                                } else if let Some((x, y, z)) = outcome.evaporated_at {
                                    crate::sounds::play_at_in(
                                        &players,
                                        state.dimension,
                                        "minecraft:block.fire.extinguish",
                                        crate::sounds::SoundCategory::Blocks,
                                        [f64::from(x) + 0.5, f64::from(y) + 0.5, f64::from(z) + 0.5],
                                        0.5,
                                        2.6,
                                        None,
                                    );
                                }
                                sync_inventory_slot(transport, &state, outcome.slot).await?;
                            }
                        }
                    } else if frame.id == crate::combat::CLIENT_USE_ENTITY_ID {
                        let use_entity = crate::combat::UseEntity::decode(&frame.payload)?;
                        if crate::vehicle_net::handle_use_entity(
                            transport,
                            &entities,
                            &mut containers,
                            &mut state,
                            entity_id,
                            sneaking,
                            &use_entity,
                        )
                        .await?
                        {
                            continue;
                        }
                        if let crate::combat::InteractKind::Interact { hand: 0 } = use_entity.kind {
                            let world_age = game.snapshot().world_age;
                            crate::trading::open_for_player(
                                &mut containers,
                                transport,
                                &entities,
                                &mut state,
                                use_entity.target,
                                world_age,
                            )
                            .await?;
                        }
                        if let crate::combat::InteractKind::Interact { hand: 0 } = use_entity.kind {
                            let outcome = entities.animal_interact(
                                &crate::entities::AnimalInteractCtx {
                                    player: entity_id,
                                    uuid: profile.uuid,
                                    name: &profile.username,
                                    pos: [state.x, state.y, state.z],
                                    dimension: state.dimension,
                                    sneaking,
                                    creative: state.game_mode == 1,
                                    held: state.inventory.selected_slot(),
                                },
                                use_entity.target,
                            );
                            if outcome.handled {
                                players.swing(entity_id, 0);
                                for slot in crate::entities::apply_interact_outcome(&entities, &mut state, outcome) {
                                    sync_inventory_slot(transport, &state, slot).await?;
                                }
                            }
                        }
                        if matches!(use_entity.kind, crate::combat::InteractKind::Attack) {
                            let weapon_before = state.inventory.selected_slot();
                            crate::combat::handle_attack(
                                &players,
                                &entities,
                                config.game.pvp,
                                crate::combat::AttackerState {
                                    entity_id,
                                    name: &profile.username,
                                    state: &mut state,
                                    sprinting: &mut sprinting,
                                    fall_distance,
                                    last_attack_tick: &mut last_attack_tick,
                                    damage_bonus: active_effects.melee_damage_bonus(),
                                },
                                use_entity.target,
                                crate::combat::now_tick(),
                            );
                            if state.inventory.selected_slot() != weapon_before {
                                let index = state.inventory.selected_index();
                                sync_inventory_slot(transport, &state, index).await?;
                            }
                        }
                    } else if frame.id == crate::vehicles::CLIENT_VEHICLE_MOVE_ID {
                        crate::vehicle_net::handle_move_vehicle(transport, &entities, entity_id, &frame.payload).await?;
                    } else if frame.id == crate::vehicles::CLIENT_STEER_BOAT_ID {
                        crate::vehicle_net::handle_steer_boat(&entities, entity_id, &frame.payload)?;
                    } else if frame.id == play::CLIENT_ARM_ANIMATION_ID {
                        let hand = play::decode_arm_animation(&frame.payload)?;
                        players.swing(entity_id, hand);
                    } else {
                        debug!(packet_id = frame.id, "play packet waiting for gameplay implementation");
                    }
                    if sent_pose != (sneaking, sprinting) {
                        sent_pose = (sneaking, sprinting);
                        players.set_pose(entity_id, sneaking, sprinting);
                    }
                    // Animals are tempted by the held item (see `animals`).
                    let held_now = state.inventory.selected_slot().item_id;
                    if held_now != last_held_item {
                        last_held_item = held_now;
                        entities.note_held_item(entity_id, held_now);
                    }
                }
            }
        }
    }
    .await;
    if let Some(head) = sleeping_bed.take() {
        crate::beds::set_bed_occupied(&world, &players, head, false);
    }
    entities.release_passenger(entity_id);
    if players.leave(entity_id) {
        chat::broadcast_leave(&players, &profile.username);
    }
    containers.close(&mut state.inventory);
    throw_container_drops(&entities, &state, &mut containers);
    flush_chest_events(&mut containers, &players, &world, state.dimension);
    let save_result = world.save_player(profile.uuid, state).await;
    match result {
        Ok(()) => save_result.map_err(ConnectionError::from),
        Err(error) if is_peer_disconnect(&error) => save_result.map_err(ConnectionError::from),
        Err(error) => {
            save_result?;
            Err(error)
        }
    }
}

fn is_peer_disconnect(error: &ConnectionError) -> bool {
    let kind = match error {
        ConnectionError::Io(err)
        | ConnectionError::Transport(TransportError::Io(err))
        | ConnectionError::Transport(TransportError::Codec(CodecError::Io(err)))
        | ConnectionError::Codec(CodecError::Io(err)) => err.kind(),
        _ => return false,
    };
    matches!(
        kind,
        std::io::ErrorKind::ConnectionReset
            | std::io::ErrorKind::ConnectionAborted
            | std::io::ErrorKind::BrokenPipe
    )
}

fn encode_recipe_book_settings(settings: &[u8; 4]) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    for setting in settings {
        writer.put_bool(setting & 1 != 0);
        writer.put_bool(setting & 2 != 0);
    }
    writer.into_inner()
}

fn decode_recipe_book_change_settings(payload: &[u8]) -> Result<(usize, u8), CodecError> {
    let mut reader = PacketReader::new(payload);
    let book = reader.read_varint()?;
    if !(0..4).contains(&book) {
        return Err(CodecError::InvalidValue("invalid recipe book type"));
    }
    let open = reader.read_bool()?;
    let filter = reader.read_bool()?;
    reader.finish()?;
    Ok((book as usize, u8::from(open) | (u8::from(filter) << 1)))
}

/// Position of the block a placement packet affects.
fn place_target(place: &play::BlockPlace) -> (i32, i32, i32) {
    if place.inside_block {
        return (place.x, place.y, place.z);
    }
    match place.direction {
        0 => (place.x, place.y - 1, place.z),
        1 => (place.x, place.y + 1, place.z),
        2 => (place.x, place.y, place.z - 1),
        3 => (place.x, place.y, place.z + 1),
        4 => (place.x - 1, place.y, place.z),
        _ => (place.x + 1, place.y, place.z),
    }
}

async fn resync_block_action(
    transport: &mut ServerTransport,
    world: &Arc<World>,
    dimension: Dimension,
    sequence: i32,
    positions: &[(i32, i32, i32)],
) -> Result<(), ConnectionError> {
    transport
        .write_frame(
            play::SERVER_ACKNOWLEDGE_DIGGING_ID,
            &play::encode_sequence(sequence),
        )
        .await?;
    for (index, &(x, y, z)) in positions.iter().enumerate() {
        if positions[..index].contains(&(x, y, z)) {
            continue;
        }
        if let Ok(state) = world.block_state_in(dimension, x, y, z).await {
            transport
                .write_frame(
                    play::SERVER_BLOCK_CHANGE_ID,
                    &play::encode_block_change(x, y, z, state),
                )
                .await?;
        }
    }
    Ok(())
}

/// Tells every other player in `dim` the current state of a block after an edit.
async fn broadcast_block(
    players: &PlayerRegistry,
    world: &Arc<World>,
    dim: Dimension,
    entity_id: i32,
    x: i32,
    y: i32,
    z: i32,
) {
    if let Ok(state) = world.block_state_in(dim, x, y, z).await {
        if !crate::signs::is_sign_state(state) {
            world.signs.remove(dim, (x, y, z));
        }
        players.broadcast_block_change_in(dim, x, y, z, state, Some(entity_id));
    }
}

async fn handle_death_xp(
    transport: &mut ServerTransport,
    entities: &crate::entities::EntityManager,
    state: &mut PlayerState,
    keep_inventory: bool,
) -> Result<(), ConnectionError> {
    if keep_inventory {
        return Ok(());
    }
    let had_xp = state.xp_level > 0 || state.xp_total > 0 || state.xp_progress > 0.0;
    let drop = crate::experience::death_drop_xp(state.xp_level);
    if drop > 0 {
        entities.spawn_xp_orbs_in(state.dimension, [state.x, state.y + 0.5, state.z], drop);
    }
    crate::experience::reset(state);
    if had_xp {
        transport
            .write_frame(
                play::SERVER_SET_EXPERIENCE_ID,
                &play::encode_set_experience(0.0, 0, 0),
            )
            .await?;
    }
    Ok(())
}

/// Transfers an alive player through a Nether portal to the opposite dimension.
#[allow(clippy::too_many_arguments)]
async fn handle_dimension_transfer(
    transport: &mut ServerTransport,
    world: &Arc<World>,
    players: &PlayerRegistry,
    game: &GameState,
    login: &mut PlayLogin,
    state: &mut PlayerState,
    containers: &mut container::Session,
    entity_id: i32,
    entry_axis: crate::portals::PortalAxis,
    view_distance: u8,
    loaded_chunks: &mut HashSet<(i32, i32)>,
    teleport_id: i32,
) -> Result<(), ConnectionError> {
    let from_dim = state.dimension;
    let (px, py, pz) = (state.x, state.y, state.z);
    let world_clone = world.clone();
    let dest = tokio::task::spawn_blocking(move || {
        crate::portals::resolve_or_create_destination(&world_clone, from_dim, px, py, pz, entry_axis)
    })
    .await
    .map_err(WorldError::from)??;
    finish_dimension_change(
        transport,
        world,
        players,
        game,
        login,
        state,
        containers,
        entity_id,
        dest.dimension,
        dest.pos,
        &dest.created_blocks,
        view_distance,
        loaded_chunks,
        teleport_id,
    )
    .await
}

/// Moves a player to `dest_dim` at `dest_pos`: Respawn packet, state resync,
/// teleport and chunk reload. Shared by Nether portals and the End portals.
#[allow(clippy::too_many_arguments)]
async fn finish_dimension_change(
    transport: &mut ServerTransport,
    world: &Arc<World>,
    players: &PlayerRegistry,
    game: &GameState,
    login: &mut PlayLogin,
    state: &mut PlayerState,
    containers: &mut container::Session,
    entity_id: i32,
    dest_dim: Dimension,
    dest_pos: [f64; 3],
    created_blocks: &[(i32, i32, i32, u32)],
    view_distance: u8,
    loaded_chunks: &mut HashSet<(i32, i32)>,
    teleport_id: i32,
) -> Result<(), ConnectionError> {
    if !created_blocks.is_empty() {
        players.broadcast_block_changes_in(dest_dim, created_blocks, None);
    }

    state.dimension = dest_dim;
    state.x = dest_pos[0];
    state.y = dest_pos[1];
    state.z = dest_pos[2];
    containers.set_dimension_root(&world.dim_root(dest_dim));

    login.dimension = dest_dim.type_id();
    login.dimension_name = dest_dim.name().to_owned();
    login.sea_level = dest_dim.sea_level();
    login.game_mode = state.game_mode as i8;

    transport
        .write_frame(
            play::SERVER_RESPAWN_ID,
            &login.encode_respawn(play::RESPAWN_KEEP_ALL)?,
        )
        .await?;
    let level = game.snapshot();
    transport
        .write_frame(
            play::SERVER_CHANGE_DIFFICULTY_ID,
            &play::encode_change_difficulty(level.difficulty.id(), level.difficulty_locked),
        )
        .await?;
    transport
        .write_frame(
            play::SERVER_ABILITIES_ID,
            &play::encode_abilities_flags(
                GameMode::from_id(state.game_mode).unwrap_or_default().ability_flags(),
            ),
        )
        .await?;
    transport
        .write_frame(
            play::SERVER_UPDATE_HEALTH_ID,
            &play::encode_health(state.health, state.food, state.saturation),
        )
        .await?;
    transport
        .write_frame(
            play::SERVER_SET_EXPERIENCE_ID,
            &play::encode_set_experience(state.xp_progress, state.xp_level, state.xp_total),
        )
        .await?;
    container::send_inventory(transport, &state.inventory).await?;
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
    transport
        .write_frame(
            play::SERVER_GAME_EVENT_ID,
            &play::encode_game_event(play::GAME_EVENT_LEVEL_CHUNKS_LOAD_START, 0.0),
        )
        .await?;
    loaded_chunks.clear();
    let center = (
        (state.x.floor() as i32).div_euclid(16),
        (state.z.floor() as i32).div_euclid(16),
    );
    update_chunks(transport, center, world, state.dimension, view_distance, loaded_chunks).await?;
    players.set_dimension(
        entity_id,
        state.dimension,
        state.x,
        state.y,
        state.z,
        state.yaw,
        state.pitch,
    );
    let sound_payload = play::encode_sound_effect(
        "minecraft:block.portal.travel",
        crate::sounds::SoundCategory::Blocks.id(),
        state.x,
        state.y,
        state.z,
        0.25,
        1.0,
        rand::random::<i64>(),
    );
    transport
        .write_frame(play::SERVER_SOUND_EFFECT_ID, &sound_payload)
        .await?;
    Ok(())
}

/// Where a player leaving the End arrives: their valid bed, else the world spawn.
fn overworld_return_pos(world: &Arc<World>, state: &PlayerState) -> [f64; 3] {
    if let Some(head) = state.respawn_pos {
        if state.respawn_forced {
            return [f64::from(head.0) + 0.5, f64::from(head.1), f64::from(head.2) + 0.5];
        }
        if let Some(pos) = crate::beds::find_respawn_position(world, head) {
            return pos;
        }
    }
    let spawn = world.spawn_state();
    [spawn.x, spawn.y, spawn.z]
}

#[allow(clippy::too_many_arguments)]
async fn handle_respawn(
    transport: &mut ServerTransport,
    world: &Arc<World>,
    login: &mut PlayLogin,
    state: &mut PlayerState,
    view_distance: u8,
    loaded_chunks: &mut HashSet<(i32, i32)>,
    teleport_id: i32,
    keep_inventory: bool,
) -> Result<(), ConnectionError> {
    let previous = state.clone();
    let spawn = world.spawn_state();
    *state = spawn.clone();
    state.dimension = Dimension::Overworld;
    state.game_mode = previous.game_mode;
    state.recipe_book_settings = previous.recipe_book_settings;
    state.statistics = previous.statistics;
    let mut missing_bed = false;
    if let Some(head) = previous.respawn_pos {
        if previous.respawn_forced {
            state.x = f64::from(head.0) + 0.5;
            state.y = f64::from(head.1);
            state.z = f64::from(head.2) + 0.5;
            state.yaw = previous.respawn_angle;
            state.respawn_pos = Some(head);
            state.respawn_forced = true;
            state.respawn_angle = previous.respawn_angle;
        } else if let Some(pos) = crate::beds::find_respawn_position(world, head) {
            state.x = pos[0];
            state.y = pos[1];
            state.z = pos[2];
            state.respawn_pos = Some(head);
        } else {
            missing_bed = true;
        }
    }
    if keep_inventory {
        state.inventory = previous.inventory;
        state.xp_level = previous.xp_level;
        state.xp_progress = previous.xp_progress;
        state.xp_total = previous.xp_total;
    }
    login.dimension = state.dimension.type_id();
    login.dimension_name = state.dimension.name().to_owned();
    login.sea_level = state.dimension.sea_level();
    login.game_mode = state.game_mode as i8;
    transport
        .write_frame(play::SERVER_RESPAWN_ID, &login.encode_respawn(0)?)
        .await?;
    // A respawn without kept metadata resets the player's skin layers on the client.
    transport
        .write_frame(
            play::SERVER_ENTITY_METADATA_ID,
            &crate::players::skin_parts_metadata(login.entity_id),
        )
        .await?;
    transport
        .write_frame(
            play::SERVER_SPAWN_POSITION_ID,
            &play::encode_spawn_position(
                spawn.x.floor() as i32,
                spawn.y.floor() as i32,
                spawn.z.floor() as i32,
                spawn.yaw,
                spawn.pitch,
            ),
        )
        .await?;
    transport
        .write_frame(
            play::SERVER_ABILITIES_ID,
            &play::encode_abilities_flags(
                GameMode::from_id(state.game_mode).unwrap_or_default().ability_flags(),
            ),
        )
        .await?;
    transport
        .write_frame(
            play::SERVER_UPDATE_HEALTH_ID,
            &play::encode_health(state.health, state.food, state.saturation),
        )
        .await?;
    transport
        .write_frame(
            play::SERVER_SET_EXPERIENCE_ID,
            &play::encode_set_experience(state.xp_progress, state.xp_level, state.xp_total),
        )
        .await?;
    container::send_inventory(transport, &state.inventory).await?;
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
    transport
        .write_frame(
            play::SERVER_GAME_EVENT_ID,
            &play::encode_game_event(play::GAME_EVENT_LEVEL_CHUNKS_LOAD_START, 0.0),
        )
        .await?;
    loaded_chunks.clear();
    let center = (
        (state.x.floor() as i32).div_euclid(16),
        (state.z.floor() as i32).div_euclid(16),
    );
    update_chunks(transport, center, world, state.dimension, view_distance, loaded_chunks).await?;
    if missing_bed {
        let pkt = crate::beds::chat_translate(crate::beds::MSG_SPAWN_NOT_VALID);
        transport.write_frame(pkt.id, &pkt.payload).await?;
    }
    Ok(())
}

fn drop_held_item(entities: &crate::entities::EntityManager, player: &mut PlayerState, all: bool) {
    let slot = player.inventory.selected_slot_mut();
    if slot.is_empty() {
        return;
    }
    let amount = if all { slot.count } else { 1 };
    let thrown = slot.with_count(amount);
    slot.shrink(amount);
    entities.throw_item_in(
        player.dimension,
        player.x,
        player.y,
        player.z,
        player.yaw,
        player.pitch,
        thrown,
    );
}

fn throw_container_drops(
    entities: &crate::entities::EntityManager,
    player: &PlayerState,
    containers: &mut container::Session,
) {
    for stack in std::mem::take(&mut containers.menu.dropped) {
        entities.throw_item_in(
            player.dimension,
            player.x,
            player.y,
            player.z,
            player.yaw,
            player.pitch,
            stack,
        );
    }
}

async fn handle_block_dig(
    transport: &mut ServerTransport,
    world: &Arc<World>,
    entities: &crate::entities::EntityManager,
    player: &mut PlayerState,
    active: &mut Option<ActiveDig>,
    dig: play::BlockDig,
    dig_speed_multiplier: f32,
) -> Result<(), ConnectionError> {
    let dim = player.dimension;
    let distance_squared = (f64::from(dig.x) + 0.5 - player.x).powi(2)
        + (f64::from(dig.y) + 0.5 - player.y).powi(2)
        + (f64::from(dig.z) + 0.5 - player.z).powi(2);
    if distance_squared > 36.0 {
        return Err(CodecError::InvalidValue("block is outside interaction range").into());
    }
    let mut state = world.block_state_in(dim, dig.x, dig.y, dig.z).await?;
    let mut changed_slots: Vec<usize> = Vec::new();
    match dig.status {
        0 => {
            // Registered blocks use the vanilla dig formula for the held item
            // (with 20% slack for client/server rounding); unbreakable blocks
            // (bedrock, fluids) can never be finished.
            let held = player.inventory.selected_slot().item_id;
            let dig_time = crate::blocks::by_state(state)
                .map_or(Some(std::time::Duration::ZERO), |block| {
                    crate::blocks::dig_duration(block, held)
                });
            let efficiency = crate::blocks::by_state(state)
                .map_or(1.0, |block| crate::enchant::efficiency_factor(block, &player.inventory.selected_slot()));
            let speed_scale = dig_speed_multiplier.max(1.0) * efficiency;
            let minimum_duration = dig_time
                .map_or(std::time::Duration::MAX, |time| time.mul_f32(0.8 / speed_scale));
            let creative = player.game_mode == 1 && dig_time.is_some();
            if creative && state != terrain::AIR {
                drop_chest_contents(&world, &entities, dim, (dig.x, dig.y, dig.z), state);
                world.set_block_in(dim, dig.x, dig.y, dig.z, terrain::AIR).await?;
                state = terrain::AIR;
            }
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
                let held_stack = player.inventory.selected_slot();
                let block_def = crate::blocks::by_state(state);
                let drop = block_def
                    .and_then(|block| crate::enchant::block_drop(block, &held_stack, &mut rand::thread_rng()));
                drop_chest_contents(&world, &entities, dim, (dig.x, dig.y, dig.z), state);
                world.set_block_in(dim, dig.x, dig.y, dig.z, terrain::AIR).await?;
                survival::add_exhaustion(player, 0.005);
                state = terrain::AIR;
                if let Some(block) = block_def.filter(|_| player.game_mode != 1) {
                    let wear = crate::enchant::mining_wear(block, &held_stack);
                    if wear > 0 {
                        let index = player.inventory.selected_index();
                        crate::enchant::damage_item(&mut player.inventory.slots[index], wear, &mut rand::thread_rng());
                        changed_slots.push(index);
                    }
                }
                if let Some((item, count)) = drop.filter(|_| player.game_mode != 1) {
                    entities.drop_block_item_in(dim, dig.x, dig.y, dig.z, ItemStack::new(item, count));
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

/// Places the held block item; returns every position whose block may have changed
/// plus the placed `(x, y, z, state)` when placement succeeded (for sounds).
async fn handle_block_place(
    transport: &mut ServerTransport,
    world: &Arc<World>,
    player: &mut PlayerState,
    place: play::BlockPlace,
    protection: SpawnProtection,
) -> Result<(Vec<(i32, i32, i32)>, Option<(i32, i32, i32, u32)>), ConnectionError> {
    let dim = player.dimension;
    let clicked_state = world.block_state_in(dim, place.x, place.y, place.z).await?;
    // Clicking a replaceable block (grass, water, snow) places into it directly.
    let (target_x, target_y, target_z) = if place.inside_block || crate::blocks::is_replaceable(clicked_state)
    {
        (place.x, place.y, place.z)
    } else {
        place_target(&place)
    };
    let reach = (f64::from(place.x) + 0.5 - player.x).powi(2)
        + (f64::from(place.y) + 0.5 - player.y).powi(2)
        + (f64::from(place.z) + 0.5 - player.z).powi(2);
    let target_reach = (f64::from(target_x) + 0.5 - player.x).powi(2)
        + (f64::from(target_y) + 0.5 - player.y).powi(2)
        + (f64::from(target_z) + 0.5 - player.z).powi(2);
    let stack = player.inventory.selected_slot();
    let item_block = crate::blocks::by_item(stack.item_id);
    let ctx = crate::placement::PlaceCtx {
        face: place.direction as u8,
        cursor: (place.cursor_x, place.cursor_y, place.cursor_z),
        yaw: player.yaw,
        pitch: player.pitch,
    };
    // A half slab clicked on its open face becomes a double slab.
    let merged = item_block
        .and_then(|block| crate::placement::merge_slab(clicked_state, block, ctx.face))
        .filter(|_| !place.inside_block);
    let placed = match (merged, item_block) {
        (Some(state), _) => Some(crate::placement::Placed { state, extra: None }),
        (None, Some(block)) => crate::placement::place(block, &ctx),
        _ => None,
    };
    let (target_x, target_y, target_z) = if merged.is_some() {
        (place.x, place.y, place.z)
    } else {
        (target_x, target_y, target_z)
    };
    let block_state = placed.map(|placed| placed.state);
    // Torches need a solid block to be attached to.
    let is_torch = block_state.is_some_and(|state| {
        crate::blocks::by_state(state).is_some_and(|block| block.name.ends_with("torch"))
    });
    let supported = !is_torch
        || (!place.inside_block && crate::blocks::is_solid(clicked_state));
    let mut current = world.block_state_in(dim, target_x, target_y, target_z).await?;
    let extra = match placed.and_then(|placed| placed.extra) {
        Some(((dx, dy, dz), state)) => {
            let position = (target_x + dx, target_y + dy, target_z + dz);
            let in_bounds = (dim.min_y()..dim.max_y()).contains(&position.1);
            let free = in_bounds
                && crate::blocks::is_replaceable(
                    world
                        .block_state_in(dim, position.0, position.1, position.2)
                        .await?,
                );
            Some((position, state, free))
        }
        None => None,
    };
    let target = (target_x, target_y, target_z);
    if protection.contains(target) || extra.is_some_and(|(pos, _, _)| protection.contains(pos)) {
        let mut affected = vec![target];
        if let Some((pos, _, _)) = extra {
            affected.push(pos);
        }
        resync_block_action(transport, world, dim, place.sequence, &affected).await?;
        return Ok((Vec::new(), None));
    }
    let intersects_player =
        block_intersects_player((target_x, target_y, target_z), player.x, player.y, player.z);
    let replaceable_target = merged.is_some() || crate::blocks::is_replaceable(current);
    let allowed = place.hand == 0
        && !place.world_border_hit
        && reach <= 36.0
        && target_reach <= 36.0
        && stack.count > 0
        && block_state.is_some()
        && supported
        && replaceable_target
        && extra.is_none_or(|(_, _, free)| free)
        && !(block_state.is_some_and(crate::blocks::is_solid) && intersects_player);
    let mut changed = vec![(target_x, target_y, target_z)];
    let mut extra_state = None;
    if allowed {
        let new_state = block_state.expect("checked placement block");
        world
            .set_block_in(dim, target_x, target_y, target_z, new_state)
            .await?;
        if let Some((position, state, _)) = extra {
            world
                .set_block_in(dim, position.0, position.1, position.2, state)
                .await?;
            changed.push(position);
            extra_state = Some((position, state));
        }
        if player.game_mode != 1 {
            player.inventory.selected_slot_mut().shrink(1);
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
    if let Some((position, state)) = extra_state {
        transport
            .write_frame(
                play::SERVER_BLOCK_CHANGE_ID,
                &play::encode_block_change(position.0, position.1, position.2, state),
            )
            .await?;
    }
    if allowed {
        sync_inventory_slot(transport, player, player.inventory.selected_index()).await?;
    }
    let placed_sound = allowed.then_some((target_x, target_y, target_z, current));
    Ok((changed, placed_sound))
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
    container::send_player_slot(transport, &player.inventory, slot).await
}

async fn update_chunks(
    transport: &mut ServerTransport,
    center: (i32, i32),
    world: &Arc<World>,
    dim: Dimension,
    view_distance: u8,
    loaded: &mut HashSet<(i32, i32)>,
) -> Result<(), ConnectionError> {
    let mut view = PacketWriter::new();
    view.put_varint(center.0);
    view.put_varint(center.1);
    transport
        .write_frame(play::SERVER_UPDATE_VIEW_POSITION_ID, &view.into_inner())
        .await?;

    let ordered = terrain::chunk_area(center.0, center.1, view_distance);
    let area: HashSet<_> = ordered.iter().copied().collect();
    let removals: Vec<_> = loaded.difference(&area).copied().collect();
    for (x, z) in removals {
        transport
            .write_frame(play::SERVER_UNLOAD_CHUNK_ID, &play::encode_unload_chunk(x, z))
            .await?;
    }
    let additions: Vec<_> = ordered
        .into_iter()
        .filter(|chunk| !loaded.contains(chunk))
        .collect();
    if !additions.is_empty() {
        transport
            .write_frame(play::SERVER_CHUNK_BATCH_START_ID, &[])
            .await?;
        let mut stream = crate::chunkgen::ChunkStream::start(world, dim, additions);
        let mut sent = 0;
        while let Some((_, _, packet)) = stream.next().await {
            transport.write_frame(play::SERVER_CHUNK_ID, &packet?).await?;
            sent += 1;
        }
        let mut finished = PacketWriter::new();
        finished.put_varint(sent as i32);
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
    sprinting: bool,
    effects: &crate::effects::ActiveEffects,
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
    if distance_squared > 1024.0 || world.player_collides_in(state.dimension, x, y, z).await? {
        state.yaw = yaw;
        state.pitch = pitch;
        return Ok(MovementUpdate {
            corrected: true,
            health_changed: false,
            died: false,
        });
    }

    let supported = world.is_supported_in(state.dimension, x, y, z).await?;
    let on_ground = movement.on_ground && supported;
    if state.on_ground
        && !on_ground
        && y - state.y >= 0.2
        && y - state.y <= 0.7
        && matches!(state.game_mode, 0 | 2)
    {
        state.statistics.record_jump();
        survival::add_exhaustion(state, 0.05);
    }
    let mut health_changed = false;
    let mut died = false;
    if y < state.y {
        *fall_distance += state.y - y;
    }
    if crate::vitals::fall_reset_at(world, state.dimension, x, y, z) {
        // Water, ladders, vines, cobwebs and scaffolding cancel the fall.
        *fall_distance = 0.0;
    }
    if on_ground {
        let effective_fall = (*fall_distance - effects.fall_distance_reduction()).max(0.0);
        if state.game_mode == 0 && effective_fall > 3.0 && state.health > 0.0 {
            let previous_health = state.health;
            let raw_damage = crate::enchant::protect(
                fall_damage(effective_fall),
                &state.inventory,
                crate::enchant::DamageClass::Fall,
            );
            let reduced = effects.reduce_damage(raw_damage);
            state.health = (state.health - reduced).max(0.0);
            health_changed = state.health != previous_health;
            died = state.health == 0.0;
        }
        *fall_distance = 0.0;
    }
    if sprinting && state.game_mode == 0 {
        let horizontal = ((x - state.x).powi(2) + (z - state.z).powi(2)).sqrt();
        survival::add_exhaustion(state, 0.1 * horizontal as f32);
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
    send_login_disconnect_json(transport, json!({ "text": reason })).await
}

async fn send_login_disconnect_json(
    transport: &mut ServerTransport,
    reason: serde_json::Value,
) -> Result<(), ConnectionError> {
    let reason = serde_json::to_string(&reason)?;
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
    #[error(transparent)]
    Players(#[from] players::PlayersError),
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
        task::{JoinHandle, JoinSet},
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

    #[test]
    fn recipe_book_settings_round_trip_and_validate_book_id() {
        let settings = [0b01, 0b10, 0b11, 0];
        let payload = encode_recipe_book_settings(&settings);
        let mut reader = PacketReader::new(&payload);
        for expected in settings {
            assert_eq!(reader.read_bool().unwrap(), expected & 1 != 0);
            assert_eq!(reader.read_bool().unwrap(), expected & 2 != 0);
        }
        reader.finish().unwrap();

        let mut writer = PacketWriter::new();
        writer.put_varint(2);
        writer.put_bool(true);
        writer.put_bool(true);
        assert_eq!(decode_recipe_book_change_settings(&writer.into_inner()).unwrap(), (2, 3));
        let mut invalid = PacketWriter::new();
        invalid.put_varint(4);
        invalid.put_bool(false);
        invalid.put_bool(false);
        assert!(decode_recipe_book_change_settings(&invalid.into_inner()).is_err());
    }

    #[test]
    fn peer_disconnect_classifies_only_socket_close_errors() {
        let reset = ConnectionError::Transport(TransportError::Codec(CodecError::Io(
            std::io::Error::from(std::io::ErrorKind::ConnectionReset),
        )));
        let pipe = ConnectionError::Transport(TransportError::Io(std::io::Error::from(
            std::io::ErrorKind::BrokenPipe,
        )));
        let aborted = ConnectionError::Io(std::io::Error::from(
            std::io::ErrorKind::ConnectionAborted,
        ));
        let other = ConnectionError::Transport(TransportError::Codec(CodecError::Io(
            std::io::Error::from(std::io::ErrorKind::InvalidData),
        )));
        assert!(is_peer_disconnect(&reset));
        assert!(is_peer_disconnect(&pipe));
        assert!(is_peer_disconnect(&aborted));
        assert!(!is_peer_disconnect(&other));
        assert!(!is_peer_disconnect(&ConnectionError::InvalidMovement));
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
        // The generated terrain is not flat: derive the standing height from the column.
        let (bx, bz) = (state.x.floor() as i32, state.z.floor() as i32);
        let (px, pz) = (state.x, state.z);
        let start_y = state.y;
        let h = crate::terrain::column(bx, bz).height;
        for y in h + 1..h + 4 {
            world.set_block_sync(bx, y, bz, 0).unwrap();
        }
        let collision = play::PlayerMovement {
            x: Some(px),
            y: Some(f64::from(h)),
            z: Some(pz),
            on_ground: true,
            ..play::PlayerMovement::default()
        };
        let update = apply_movement(
            &world,
            &mut state,
            collision,
            &mut distance,
            false,
            &crate::effects::ActiveEffects::default(),
        )
            .await
            .unwrap();
        assert!(update.corrected);
        assert_eq!(state.y, start_y);

        // Start on the cleared column without simulating a fall from the spawn height.
        state.y = f64::from(h + 1);
        state.on_ground = world.is_supported_in(state.dimension, px, state.y, pz).await.unwrap();
        assert!(state.on_ground);
        assert_eq!(state.statistics.jumps, 0);
        let jump = play::PlayerMovement {
            x: Some(px),
            y: Some(f64::from(h + 1) + 0.42),
            z: Some(pz),
            on_ground: false,
            ..play::PlayerMovement::default()
        };
        assert!(!apply_movement(
            &world,
            &mut state,
            jump,
            &mut distance,
            false,
            &crate::effects::ActiveEffects::default(),
        )
        .await
        .unwrap()
        .corrected);
        assert_eq!(state.statistics.jumps, 1);
        let airborne = play::PlayerMovement {
            y: Some(f64::from(h + 1) + 0.7),
            on_ground: false,
            ..jump
        };
        apply_movement(
            &world,
            &mut state,
            airborne,
            &mut distance,
            false,
            &crate::effects::ActiveEffects::default(),
        )
        .await
        .unwrap();
        assert_eq!(state.statistics.jumps, 1, "airborne movement is not another jump");

        state.y = f64::from(h + 5);
        state.on_ground = false;
        let landing = play::PlayerMovement {
            x: Some(px),
            y: Some(f64::from(h + 1)),
            z: Some(pz),
            on_ground: true,
            ..play::PlayerMovement::default()
        };
        let update = apply_movement(
            &world,
            &mut state,
            landing,
            &mut distance,
            false,
            &crate::effects::ActiveEffects::default(),
        )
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
    async fn landing_in_water_or_on_a_ladder_does_not_hurt_and_ladders_are_not_walls() {
        let config = crate::config::WorldConfig {
            path: std::env::temp_dir().join(format!("rustmc-waterfall-{}", rand::random::<u64>())),
            ..crate::config::WorldConfig::default()
        };
        let world = Arc::new(World::open(config).unwrap());
        let mut state = world.load_player(Uuid::from_bytes([4; 16])).await.unwrap();
        let effects = crate::effects::ActiveEffects::default();
        // A pond: the surface block (y 64) and the cell above it are water.
        for y in 64..=66 {
            world
                .set_block_sync_in(Dimension::Overworld, 0, y, 0, crate::blocks::WATER)
                .unwrap();
        }
        state.y = 80.0;
        state.x = 0.5;
        state.z = 0.5;
        let mut distance = 15.0;
        let splash = play::PlayerMovement {
            x: Some(0.5),
            y: Some(65.0),
            z: Some(0.5),
            on_ground: true,
            ..play::PlayerMovement::default()
        };
        let update = apply_movement(&world, &mut state, splash, &mut distance, false, &effects)
            .await
            .unwrap();
        assert!(!update.corrected);
        assert!(!update.health_changed, "landing in water must not hurt");
        assert_eq!(state.health, 20.0);
        assert_eq!(distance, 0.0);

        // Walking into a ladder cell is not a collision.
        let ladder = crate::blocks::by_name("ladder").unwrap().default_state;
        world
            .set_block_sync_in(Dimension::Overworld, 5, 66, 5, ladder)
            .unwrap();
        let mut dry = world.load_player(Uuid::from_bytes([5; 16])).await.unwrap();
        dry.x = 5.5;
        dry.y = 66.0;
        dry.z = 4.5;
        let climb = play::PlayerMovement {
            x: Some(5.5),
            y: Some(66.0),
            z: Some(5.4),
            on_ground: false,
            ..play::PlayerMovement::default()
        };
        let mut fall = 9.0;
        let update = apply_movement(&world, &mut dry, climb, &mut fall, false, &effects)
            .await
            .unwrap();
        assert!(!update.corrected, "ladders must not reject movement");
        assert_eq!(fall, 0.0, "ladders cancel the fall");
        std::fs::remove_dir_all(world.root()).unwrap();
    }

    #[tokio::test]
    async fn serves_status_and_pong_over_tcp() {
        let (address, server, world) = spawn_server().await;
        let stream = TcpStream::connect(address).await.unwrap();
        let mut client = Transport::new(stream, 4 * 1024 * 1024);
        send_handshake(&mut client, address, 1).await;
        client.write_frame(STATUS_REQUEST_ID, &[]).await.unwrap();

        let response = read_game_frame(&mut client).await;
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

        let pong = read_game_frame(&mut client).await;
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
        // The terrain is not flat: dig the (20, -9) column's surface and build on (21, -9)'s.
        let sp = world.spawn_state();
        // Pick a dry column one chunk east / one chunk north of the spawn chunk and level it to
        // the spawn height with a dirt pillar / cut (no fall damage on arrival).
        let (sbx, sbz) = (sp.x.floor() as i32, sp.z.floor() as i32);
        let (scx, scz) = (sbx.div_euclid(16), sbz.div_euclid(16));
        let (bx, bz) = (16..32)
            .flat_map(|dx| (-16..0).map(move |dz| (sbx + dx, sbz + dz)))
            .find(|&(x, z)| {
                x.div_euclid(16) == scx + 1
                    && z.div_euclid(16) == scz - 1
            })
            .expect("a dry column next to the spawn");
        let (tx, tz) = (f64::from(bx) + 0.5, f64::from(bz) + 0.75);
        let h = sp.y.floor() as i32 - 1;
        let h2 = h;
        for x in [bx, bx + 1] {
            let natural = crate::terrain::column(x, bz).height;
            for y in natural.min(h) + 1..=natural.max(h) + 4 {
                let state = if y <= h { crate::blocks::DIRT } else { 0 };
                world.set_block_sync(x, y, bz, state).unwrap();
            }
        }
        world.set_block_sync(bx, h, bz, crate::blocks::DIRT).unwrap();
        for dy in 1..4 {
            world.set_block_sync(bx, h + dy, bz, 0).unwrap();
            world.set_block_sync(bx + 1, h2 + dy, bz, 0).unwrap();
        }
        let stream = TcpStream::connect(address).await.unwrap();
        let mut client = Transport::new(stream, 4 * 1024 * 1024);
        send_handshake(&mut client, address, 2).await;

        let username = "Test_Player";
        let mut start = PacketWriter::new();
        start.put_string(username, 16).unwrap();
        start.put_uuid(Uuid::from_bytes([9; 16]));
        client
            .write_frame(LOGIN_START_ID, &start.into_inner())
            .await
            .unwrap();

        let compression = read_game_frame(&mut client).await;
        assert_eq!(compression.id, SET_COMPRESSION_ID);
        let mut reader = PacketReader::new(&compression.payload);
        let threshold = reader.read_varint().unwrap();
        reader.finish().unwrap();
        assert_eq!(threshold, 8);
        client.enable_compression(threshold as usize);

        let success = read_game_frame(&mut client).await;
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
        movement.put_f64(tx);
        movement.put_f64(f64::from(h + 1));
        movement.put_f64(tz);
        movement.put_u8(1);
        client
            .write_frame(play::CLIENT_POSITION_ID, &movement.into_inner())
            .await
            .unwrap();
        let view = read_game_frame(&mut client).await;
        assert_eq!(view.id, play::SERVER_UPDATE_VIEW_POSITION_ID);
        for _ in 0..9 {
            let unload = read_game_frame(&mut client).await;
            assert_eq!(unload.id, play::SERVER_UNLOAD_CHUNK_ID);
        }
        let start = read_game_frame(&mut client).await;
        assert_eq!(start.id, play::SERVER_CHUNK_BATCH_START_ID);
        for _ in 0..9 {
            let chunk = read_game_frame(&mut client).await;
            assert_eq!(chunk.id, play::SERVER_CHUNK_ID);
        }
        let finished = read_game_frame(&mut client).await;
        assert_eq!(finished.id, play::SERVER_CHUNK_BATCH_FINISHED_ID);

        let mut start_dig = PacketWriter::new();
        start_dig.put_varint(0);
        start_dig.put_position(bx, h, bz);
        start_dig.put_i8(0);
        start_dig.put_varint(7);
        client
            .write_frame(play::CLIENT_BLOCK_DIG_ID, &start_dig.into_inner())
            .await
            .unwrap();
        let acknowledged = read_game_frame(&mut client).await;
        assert_eq!(acknowledged.id, play::SERVER_ACKNOWLEDGE_DIGGING_ID);
        let block = read_game_frame(&mut client).await;
        assert_eq!(block.id, play::SERVER_BLOCK_CHANGE_ID);
        tokio::time::sleep(std::time::Duration::from_millis(950)).await;
        let mut finish_dig = PacketWriter::new();
        finish_dig.put_varint(2);
        finish_dig.put_position(bx, h, bz);
        finish_dig.put_i8(0);
        finish_dig.put_varint(8);
        client
            .write_frame(play::CLIENT_BLOCK_DIG_ID, &finish_dig.into_inner())
            .await
            .unwrap();
        let acknowledged = read_game_frame(&mut client).await;
        assert_eq!(acknowledged.id, play::SERVER_ACKNOWLEDGE_DIGGING_ID);
        let block = read_game_frame(&mut client).await;
        assert_eq!(block.id, play::SERVER_BLOCK_CHANGE_ID);
        let mut reader = PacketReader::new(&block.payload);
        assert_eq!(reader.read_position().unwrap(), (bx, h, bz));
        assert_eq!(reader.read_varint().unwrap(), 0);
        reader.finish().unwrap();
        // The drop is an item entity; once its pickup delay is over the
        // player (standing next to the block) collects it.
        // Step into the hole so the item (resting at y=64) is in pickup range.
        let mut step = PacketWriter::new();
        step.put_f64(tx);
        step.put_f64(f64::from(h));
        step.put_f64(f64::from(bz) + 0.5);
        step.put_u8(1);
        client
            .write_frame(play::CLIENT_POSITION_ID, &step.into_inner())
            .await
            .unwrap();
        let mut saw_spawn = false;
        let mut saw_metadata = false;
        let mut saw_take = false;
        let mut inventory = None;
        let mut saw_destroy = false;
        while inventory.is_none() || !saw_take || !saw_destroy {
            let frame = read_game_frame(&mut client).await;
            match frame.id {
                play::SERVER_SPAWN_ENTITY_ID => saw_spawn = true,
                play::SERVER_ENTITY_METADATA_ID => saw_metadata = true,
                crate::entities::SERVER_TAKE_ITEM_ENTITY_ID => saw_take = true,
                play::SERVER_ENTITY_DESTROY_ID => saw_destroy = true,
                play::SERVER_SET_PLAYER_INVENTORY_ID => inventory = Some(frame),
                _ => {} // keep-alive, time updates, ...

            }
        }
        let inventory = inventory.unwrap();
        assert!(saw_spawn && saw_metadata);
        let mut reader = PacketReader::new(&inventory.payload);
        assert_eq!(reader.read_varint().unwrap(), 0);
        assert_eq!(reader.read_varint().unwrap(), 1);
        assert_eq!(reader.read_varint().unwrap(), 28);

        assert_eq!(reader.read_varint().unwrap(), 0);
        assert_eq!(reader.read_varint().unwrap(), 0);
        reader.finish().unwrap();

        let mut place = PacketWriter::new();
        place.put_varint(0);
        place.put_position(bx + 1, h2, bz);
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
        let acknowledged = read_game_frame(&mut client).await;
        assert_eq!(acknowledged.id, play::SERVER_ACKNOWLEDGE_DIGGING_ID);
        let block = read_game_frame(&mut client).await;
        assert_eq!(block.id, play::SERVER_BLOCK_CHANGE_ID);
        let mut reader = PacketReader::new(&block.payload);
        assert_eq!(reader.read_position().unwrap(), (bx + 1, h2 + 1, bz));
        assert_eq!(reader.read_varint().unwrap(), 10);
        reader.finish().unwrap();
        let inventory = read_game_frame(&mut client).await;
        assert_eq!(inventory.id, play::SERVER_SET_PLAYER_INVENTORY_ID);
        let mut reader = PacketReader::new(&inventory.payload);
        assert_eq!(reader.read_varint().unwrap(), 0);
        assert_eq!(reader.read_varint().unwrap(), 0);
        reader.finish().unwrap();
        drop(client);
        server.await.unwrap().unwrap();
        let saved = world.load_player(offline_uuid(username)).await.unwrap();
        assert_eq!(saved.x, tx);
        assert_eq!(saved.z, f64::from(bz) + 0.5);
        assert_eq!(saved.food, 20);
        assert_eq!(world.block_state(bx, h, bz).await.unwrap(), 0);
        assert_eq!(world.block_state(bx + 1, h2 + 1, bz).await.unwrap(), 10);
        assert!(saved.inventory.selected_slot().is_empty());
        std::fs::remove_dir_all(world.root()).unwrap();
    }

    #[tokio::test]
    async fn drop_key_removes_from_the_held_slot_and_throws_an_entity() {
        let world = Arc::new(
            World::open(crate::config::WorldConfig {
                path: std::env::temp_dir().join(format!("rustmc-drop-{}", rand::random::<u64>())),
                ..Default::default()
            })
            .unwrap(),
        );
        let players = Arc::new(PlayerRegistry::new());
        let entities = crate::entities::EntityManager::new(players, world.clone());
        let mut state = world.spawn_state();
        state.inventory.slots[36] = ItemStack::new(28, 5);
        drop_held_item(&entities, &mut state, false);
        assert_eq!(state.inventory.slots[36], ItemStack::new(28, 4));
        drop_held_item(&entities, &mut state, true);
        assert!(state.inventory.slots[36].is_empty());
        drop_held_item(&entities, &mut state, true); // empty hand: nothing
        assert_eq!(entities.len(), 2);
        std::fs::remove_dir_all(world.root()).unwrap();
    }

    #[tokio::test]
    async fn falls_to_death_and_respawns_with_a_fresh_state() {
        let (address, server, world) = spawn_server().await;
        let sp = world.spawn_state();
        let (bx, bz) = (sp.x.floor() as i32, sp.z.floor() as i32);
        let h = crate::terrain::column(bx, bz).height;
        for dy in 1..40 {
            world.set_block_sync(bx, h + dy, bz, 0).unwrap();
        }
        let stream = TcpStream::connect(address).await.unwrap();
        let mut client = Transport::new(stream, 4 * 1024 * 1024);
        send_handshake(&mut client, address, 2).await;
        let username = "Falling_Player";
        let mut start = PacketWriter::new();
        start.put_string(username, 16).unwrap();
        start.put_uuid(Uuid::from_bytes([11; 16]));
        client
            .write_frame(LOGIN_START_ID, &start.into_inner())
            .await
            .unwrap();
        let compression = read_game_frame(&mut client).await;
        let mut reader = PacketReader::new(&compression.payload);
        let threshold = reader.read_varint().unwrap();
        reader.finish().unwrap();
        client.enable_compression(threshold as usize);
        assert_eq!(
            read_game_frame(&mut client).await.id,
            LOGIN_SUCCESS_ID
        );
        client
            .write_frame(LOGIN_ACKNOWLEDGED_ID, &[])
            .await
            .unwrap();
        complete_configuration_and_play(&mut client).await;

        for (y, on_ground) in [(f64::from(h + 24), false), (f64::from(h + 1), true)] {
            let mut movement = PacketWriter::new();
            movement.put_f64(sp.x);
            movement.put_f64(y);
            movement.put_f64(sp.z);
            movement.put_u8(u8::from(on_ground));
            client
                .write_frame(play::CLIENT_POSITION_ID, &movement.into_inner())
                .await
                .unwrap();
        }
        let health = read_game_frame(&mut client).await;
        assert_eq!(health.id, play::SERVER_UPDATE_HEALTH_ID);
        let mut reader = PacketReader::new(&health.payload);
        assert_eq!(reader.read_f32().unwrap(), 0.0);
        let death = read_game_frame(&mut client).await;
        assert_eq!(death.id, play::SERVER_DEATH_COMBAT_EVENT_ID);
        let mut reader = PacketReader::new(&death.payload);
        assert_eq!(reader.read_varint().unwrap(), 1);
        assert_eq!(reader.read_u8().unwrap(), 10);
        let death_chat = read_game_frame(&mut client).await;
        assert_eq!(death_chat.id, play::SERVER_SYSTEM_CHAT_ID);
        assert!(
            death_chat
                .payload
                .windows(b"death.fell.accident.generic".len())
                .any(|w| w == b"death.fell.accident.generic")
        );

        client.write_frame(play::CLIENT_CLIENT_COMMAND_ID, &[1]).await.unwrap();
        let stats = read_game_frame(&mut client).await;
        assert_eq!(stats.id, play::SERVER_STATISTICS_ID);
        assert_eq!(&stats.payload[..], &[2, 8, 23, 0, 8, 32, 1]);

        let mut command = PacketWriter::new();
        command.put_varint(0);
        client
            .write_frame(play::CLIENT_CLIENT_COMMAND_ID, &command.into_inner())
            .await
            .unwrap();
        for expected in [
            play::SERVER_RESPAWN_ID,
            play::SERVER_ENTITY_METADATA_ID,
            play::SERVER_SPAWN_POSITION_ID,
            play::SERVER_ABILITIES_ID,
            play::SERVER_UPDATE_HEALTH_ID,
        ] {
            let frame = read_game_frame(&mut client).await;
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
                read_game_frame(&mut client).await.id,
                play::SERVER_SET_PLAYER_INVENTORY_ID
            );
        }
        assert_eq!(
            read_game_frame(&mut client).await.id,
            play::SERVER_HELD_ITEM_SLOT_ID
        );
        let position = read_game_frame(&mut client).await;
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
            read_game_frame(&mut client).await.id,
            play::SERVER_GAME_EVENT_ID
        );
        assert_eq!(
            read_game_frame(&mut client).await.id,
            play::SERVER_UPDATE_VIEW_POSITION_ID
        );
        assert_eq!(
            read_game_frame(&mut client).await.id,
            play::SERVER_CHUNK_BATCH_START_ID
        );
        for _ in 0..25 {
            assert_eq!(
                read_game_frame(&mut client).await.id,
                play::SERVER_CHUNK_ID
            );
        }
        assert_eq!(
            read_game_frame(&mut client).await.id,
            play::SERVER_CHUNK_BATCH_FINISHED_ID
        );
        drop(client);
        server.await.unwrap().unwrap();
        let saved = world.load_player(offline_uuid(username)).await.unwrap();
        assert_eq!(saved.health, 20.0);
        assert_eq!(saved.statistics.deaths, 1);
        assert_eq!(saved.statistics.jumps, 0);
        assert_eq!(saved.y, sp.y);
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

        let health = read_game_frame(&mut client).await;
        assert_eq!(health.id, play::SERVER_UPDATE_HEALTH_ID);
        let mut reader = PacketReader::new(&health.payload);
        assert_eq!(reader.read_f32().unwrap(), 0.0);
        assert_eq!(reader.read_varint().unwrap(), 0);
        assert_eq!(reader.read_f32().unwrap(), 0.0);
        reader.finish().unwrap();
        let death = read_game_frame(&mut client).await;
        assert_eq!(death.id, play::SERVER_DEATH_COMBAT_EVENT_ID);
        assert!(
            death
                .payload
                .windows(b"death.attack.starve".len())
                .any(|window| window == b"death.attack.starve")
        );
        let death_chat = read_game_frame(&mut client).await;
        assert_eq!(death_chat.id, play::SERVER_SYSTEM_CHAT_ID);
        assert!(
            death_chat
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
        let mut client = Transport::new(stream, 4 * 1024 * 1024);
        send_handshake(&mut client, address, 2).await;

        let username = "Test_Player";
        let mut start = PacketWriter::new();
        start.put_string(username, 16).unwrap();
        start.put_uuid(Uuid::from_bytes([9; 16]));
        client
            .write_frame(LOGIN_START_ID, &start.into_inner())
            .await
            .unwrap();

        let request = read_game_frame(&mut client).await;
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

        let success = read_game_frame(&mut client).await;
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
        let mut client = Transport::new(stream, 4 * 1024 * 1024);
        send_handshake(&mut client, address, 2).await;
        let mut start = PacketWriter::new();
        start.put_string(username, 16).unwrap();
        start.put_uuid(offline_uuid(username));
        client
            .write_frame(LOGIN_START_ID, &start.into_inner())
            .await
            .unwrap();
        let compression = read_game_frame(&mut client).await;
        assert_eq!(compression.id, SET_COMPRESSION_ID);
        let mut reader = PacketReader::new(&compression.payload);
        let threshold = reader.read_varint().unwrap();
        reader.finish().unwrap();
        client.enable_compression(threshold as usize);
        assert_eq!(
            read_game_frame(&mut client).await.id,
            LOGIN_SUCCESS_ID
        );
        client
            .write_frame(LOGIN_ACKNOWLEDGED_ID, &[])
            .await
            .unwrap();
        client
    }

    async fn complete_configuration_and_play(client: &mut ServerTransport) {
        let flags = client.read_frame().await.unwrap().unwrap();
        assert_eq!(flags.id, configuration::SERVER_FEATURE_FLAGS_ID);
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

        for (registry, _) in registries::SYNCED_REGISTRIES {
            let frame = client.read_frame().await.unwrap().unwrap();
            assert_eq!(frame.id, registries::SERVER_REGISTRY_DATA_ID);
            let mut reader = PacketReader::new(&frame.payload);
            assert_eq!(reader.read_string(MAX_STRING_CHARS).unwrap(), *registry);
        }
        for expected in [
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
        assert!(reader.read_i32().unwrap() >= 1);
        assert!(!reader.read_bool().unwrap());

        for expected in [
            play::SERVER_SPAWN_POSITION_ID,
            play::SERVER_ABILITIES_ID,
            play::SERVER_CHANGE_DIFFICULTY_ID,
            play::SERVER_UPDATE_TIME_ID,
            play::SERVER_GAME_EVENT_ID,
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
        let book = client.read_frame().await.unwrap().unwrap();
        assert_eq!(book.id, SERVER_RECIPE_BOOK_SETTINGS_ID);
        assert_eq!(&book.payload[..], &[0; 8]);
        for expected in [
            play::SERVER_POSITION_ID,
            play::SERVER_GAME_EVENT_ID,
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

        // Join broadcasts (server data, tab list, entity status, commands, system chat, player info, time sync) may arrive before keep-alive.
        let mut saw_server_data = false;
        let mut saw_tab_list = false;
        let mut saw_entity_status = false;
        let mut saw_commands = false;
        let keep_alive = loop {
            let frame = client.read_frame().await.unwrap().unwrap();
            match frame.id {
                play::SERVER_KEEP_ALIVE_ID => break frame,
                play::SERVER_SERVER_DATA_ID => saw_server_data = true,
                play::SERVER_TAB_LIST_ID => saw_tab_list = true,
                play::SERVER_ENTITY_STATUS_ID => saw_entity_status = true,
                play::SERVER_DECLARE_COMMANDS_ID => saw_commands = true,
                play::SERVER_SYSTEM_CHAT_ID
                | play::SERVER_PLAYER_INFO_ID
                | play::SERVER_UPDATE_TIME_ID
                | play::SERVER_SET_EXPERIENCE_ID
                | play::SERVER_UPDATE_VIEW_DISTANCE_ID
                | play::SERVER_SIMULATION_DISTANCE_ID
                | play::SERVER_UPDATE_LIGHT_ID
                | play::SERVER_SOUND_EFFECT_ID
                | 0x01 | 0x51 | 0x61 // Spawn Entity, head rotation, metadata (players already online)
                | play::SERVER_GAME_EVENT_ID => continue,
                other => panic!("unexpected packet before keep-alive: {other}"),
            }
        };
        assert!(saw_server_data, "server data packet was not sent on join");
        assert!(saw_tab_list, "tab list header/footer packet was not sent on join");
        assert!(saw_entity_status, "entity status op-level packet was not sent on join");
        assert!(saw_commands, "declare commands packet was not sent on join");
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

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn serves_four_concurrent_offline_clients() {
        four_client_run(false, false).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[ignore = "timing benchmark: run separately from CPU-intensive world generation tests"]
    async fn four_client_sustained_tps() {
        four_client_run(true, false).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[ignore = "timing benchmark with natural spawning enabled"]
    async fn four_client_natural_spawns_tps() {
        four_client_run(true, true).await;
    }

    async fn four_client_run(measure: bool, natural_spawns: bool) {
        use std::time::Duration;

        const USERNAMES: [&str; 4] = ["Load_One", "Load_Two", "Load_Three", "Load_Four"];

        let mut config = Config {
            login: crate::config::LoginConfig {
                online_mode: false,
                compression_threshold: 8,
                ..Default::default()
            },
            ..Config::default()
        };
        config.world.path =
            std::env::temp_dir().join(format!("rustmc-load-{}", rand::random::<u64>()));
        config.play.view_distance = 2;
        config.play.keep_alive_interval_seconds = 1;
        let world = Arc::new(World::open(config.world.clone()).unwrap());
        let players = Arc::new(PlayerRegistry::new());
        let game = GameState::in_memory(crate::game_state::LevelState::default());
        if !natural_spawns {
            game.set_gamerule(crate::game_state::RULE_DO_MOB_SPAWNING, "false").unwrap();
        }
        let entities =
            crate::entities::EntityManager::with_game(players.clone(), world.clone(), game.clone());
        let block_ticks = crate::block_ticks::BlockTickManager::with_simulation_distance(
            world.clone(),
            players.clone(),
            entities.clone(),
            config.play.simulation_distance,
        );
        block_ticks.redstone().set_game(game.clone());
        block_ticks.set_game(game.clone());

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let login = Arc::new(LoginService::new(config.login.clone()).unwrap());
        let admin = AdminStore::in_memory(config.admin.whitelist, config.admin.op_permission_level);
        let config = Arc::new(config);
        let (disconnect, _) = watch::channel(false);
        let (tick_shutdown, _) = watch::channel(false);
        let tick_tasks = [
            game.spawn_tick_task_until(tick_shutdown.subscribe()),
            entities.spawn_tick_task_until(tick_shutdown.subscribe()),
            block_ticks.spawn_tick_task_until(tick_shutdown.subscribe()),
        ];

        let start = Instant::now();
        let server = async {
            let mut connections = JoinSet::new();
            for _ in USERNAMES {
                let (stream, peer) = listener.accept().await.unwrap();
                connections.spawn(handle(
                    stream,
                    config.clone(),
                    login.clone(),
                    world.clone(),
                    players.clone(),
                    entities.clone(),
                    game.clone(),
                    admin.clone(),
                    disconnect.clone(),
                    peer.ip(),
                ));
            }
            while let Some(result) = connections.join_next().await {
                result.unwrap().expect("load client connection failed");
            }
        };
        let clients = async {
            let (ready, mut ready_rx) = tokio::sync::mpsc::channel(USERNAMES.len());
            let mut tasks = JoinSet::new();
            for username in USERNAMES {
                tasks.spawn(run_load_client(address, username, start, ready.clone()));
            }
            drop(ready);

            let mut joined = Duration::ZERO;
            for _ in USERNAMES {
                let elapsed = ready_rx
                    .recv()
                    .await
                    .expect("load client did not reach play");
                joined = joined.max(elapsed);
            }
            assert_eq!(players.len(), USERNAMES.len());
            for username in USERNAMES {
                assert!(players.find_by_uuid(offline_uuid(username)).is_some());
            }

            let played = start.elapsed();
            if measure {
                eprintln!("Join | Clock: {} | Entities: {} | Blocks: {}",
                    game.clock_stats.summary(), game.entity_stats.summary(), game.block_stats.summary());
                let begin = std::time::Instant::now();
                tokio::time::sleep(Duration::from_secs(20)).await;
                let end = std::time::Instant::now();
                let seconds = end.duration_since(begin).as_secs_f64();
                assert_eq!(players.len(), USERNAMES.len());
                for (name, stats) in [
                    ("Clock", &game.clock_stats),
                    ("Entities", &game.entity_stats),
                    ("Blocks", &game.block_stats),
                ] {
                    let count = stats.completions(begin, end);
                    eprintln!("{name}: {count} ticks in {seconds:.3}s = {:.2} TPS", count as f64 / seconds);
                }
            }
            disconnect.send(true).unwrap();
            while let Some(result) = tasks.join_next().await {
                result.unwrap();
            }
            (joined, played)
        };

        let budget = if measure { 50 } else { 30 };
        let result = timeout(Duration::from_secs(budget), async {
            tokio::join!(server, clients)
        })
        .await;
        let elapsed = start.elapsed();
        tick_shutdown.send(true).unwrap();
        timeout(Duration::from_secs(5), async {
            for task in tick_tasks {
                task.await.unwrap();
            }
        })
        .await
        .expect("tick tasks did not stop after the load test");

        std::fs::remove_dir_all(world.root()).unwrap();
        let ((), (joined, played)) = result.expect("four-client load test timed out");
        assert!(players.is_empty());
        eprintln!(
            "{} clients joined in {joined:.2?}, finished keep-alives in {played:.2?}, total {elapsed:.2?}",
            USERNAMES.len(),
        );
        eprintln!(
            "Last 60s | Clock: {} | Entities: {} | Blocks: {}",
            game.clock_stats.summary(),
            game.entity_stats.summary(),
            game.block_stats.summary(),
        );
    }

    async fn run_load_client(
        address: SocketAddr,
        username: &str,
        start: Instant,
        ready: tokio::sync::mpsc::Sender<std::time::Duration>,
    ) {
        let mut client = connect_offline(address, username).await;
        complete_configuration_and_play(&mut client).await;
        let joined = start.elapsed();
        let mut ready = Some(ready);
        loop {
            let frame = read_game_frame(&mut client).await;
            match frame.id {
                play::SERVER_KEEP_ALIVE_ID => {
                    let mut reader = PacketReader::new(&frame.payload);
                    let value = reader.read_i64().unwrap();
                    reader.finish().unwrap();
                    client
                        .write_frame(play::CLIENT_KEEP_ALIVE_ID, &frame.payload)
                        .await
                        .unwrap();
                    if let Some(ready) = ready.take() {
                        assert_eq!(value, 2, "second keep-alive for {username}");
                        ready.send(joined).await.unwrap();
                    }
                }
                play::SERVER_DISCONNECT_ID => {
                    let reason = b"multiplayer.disconnect.server_shutdown";
                    assert!(frame.payload.windows(reason.len()).any(|w| w == reason));
                    // Windows may reset the socket after a valid disconnect
                    // if the last keep-alive reply is still in flight.
                    match client.read_frame().await {
                        Ok(None) => {}
                        Err(e) => assert!(is_peer_disconnect(&e.into())),
                        Ok(Some(frame)) => panic!("unexpected frame after disconnect: {}", frame.id),
                    }
                    return;
                }
                _ => {}
            }
        }
    }

    #[tokio::test]
    async fn handles_chat_session_ack_broadcast_and_illegal_character_kick() {
        let (address, server, world) = spawn_server().await;
        let mut client = connect_offline(address, "Chatter").await;
        complete_configuration_and_play(&mut client).await;

        // Player Session (0x09) and Message Acknowledgement (0x05) are accepted without disconnect.
        let mut session = PacketWriter::new();
        session.put_uuid(Uuid::from_u128(42));
        session.put_i64(1_800_000_000_000);
        session.put_byte_array(&[1, 2, 3]).unwrap();
        session.put_byte_array(&[4, 5]).unwrap();
        client
            .write_frame(play::CLIENT_CHAT_SESSION_UPDATE_ID, &session.into_inner())
            .await
            .unwrap();

        let mut ack = PacketWriter::new();
        ack.put_varint(2);
        client
            .write_frame(play::CLIENT_MESSAGE_ACKNOWLEDGEMENT_ID, &ack.into_inner())
            .await
            .unwrap();

        // Valid chat message is broadcast back as System Chat (0x77) using chat.type.text.
        let mut msg = PacketWriter::new();
        msg.put_string("hello chat", play::MAX_CHAT_MESSAGE_CHARS)
            .unwrap();
        msg.put_i64(1_700_000_000_000);
        msg.put_i64(123);
        msg.put_bool(false);
        msg.put_varint(0);
        msg.put_bytes(&[0, 0, 0]);
        msg.put_u8(0);
        client
            .write_frame(play::CLIENT_CHAT_MESSAGE_ID, &msg.into_inner())
            .await
            .unwrap();

        let broadcast = loop {
            let frame = read_game_frame(&mut client).await;
            if frame.id == play::SERVER_SYSTEM_CHAT_ID
                && frame
                    .payload
                    .windows(b"hello chat".len())
                    .any(|w| w == b"hello chat")
            {
                break frame;
            }
        };
        assert!(
            broadcast
                .payload
                .windows(b"chat.type.text".len())
                .any(|w| w == b"chat.type.text")
        );

        // Illegal character triggers a Play Disconnect (0x20) with the vanilla key.
        let mut illegal = PacketWriter::new();
        illegal
            .put_string("bad §c text", play::MAX_CHAT_MESSAGE_CHARS)
            .unwrap();
        illegal.put_i64(1_700_000_000_001);
        illegal.put_i64(456);
        illegal.put_bool(false);
        illegal.put_varint(0);
        illegal.put_bytes(&[0, 0, 0]);
        illegal.put_u8(0);
        client
            .write_frame(play::CLIENT_CHAT_MESSAGE_ID, &illegal.into_inner())
            .await
            .unwrap();

        let disconnect = read_game_frame(&mut client).await;
        assert_eq!(disconnect.id, play::SERVER_DISCONNECT_ID);
        assert!(
            disconnect
                .payload
                .windows(b"multiplayer.disconnect.illegal_characters".len())
                .any(|w| w == b"multiplayer.disconnect.illegal_characters")
        );
        server.await.unwrap().unwrap();
        std::fs::remove_dir_all(world.root()).unwrap();
    }

    /// Reads the next frame, skipping periodic time sync and latency updates that can arrive at any point.
    async fn read_game_frame(client: &mut ServerTransport) -> Frame {
        loop {
            let frame = client.read_frame().await.unwrap().unwrap();
            if !matches!(
                frame.id,
                play::SERVER_UPDATE_TIME_ID
                    | play::SERVER_PLAYER_INFO_ID
                    | play::SERVER_SET_EXPERIENCE_ID
                    | play::SERVER_UPDATE_LIGHT_ID
                    | play::SERVER_SOUND_EFFECT_ID
            ) {
                return frame;
            }
        }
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
        config: Config,
        login: LoginService,
    ) -> (
        SocketAddr,
        JoinHandle<Result<(), ConnectionError>>,
        Arc<World>,
    ) {
        let admin = AdminStore::in_memory(config.admin.whitelist, config.admin.op_permission_level);
        spawn_server_with_admin(config, login, admin).await
    }

    async fn spawn_server_with_admin(
        mut config: Config,
        login: LoginService,
        admin: Arc<AdminStore>,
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
        let (shutdown, _shutdown_rx) = watch::channel(false);
        let server = tokio::spawn(async move {
            let (stream, peer) = listener.accept().await.unwrap();
            let players = Arc::new(PlayerRegistry::new());
            let players_for_light = players.clone();
            task_world.set_light_update_hook(Arc::new(move |dim, cx, cz, payload| {
                players_for_light.broadcast_in_chunk(
                    dim,
                    cx,
                    cz,
                    players::Packet::new(play::SERVER_UPDATE_LIGHT_ID, payload),
                    None,
                );
            }));
            let entities = crate::entities::EntityManager::new(players.clone(), task_world.clone());
            let _tick = entities.spawn_tick_task_until(shutdown.subscribe());
            handle(
                stream,
                config,
                login,
                task_world,
                players,
                entities,
                // Hard so starvation can kill, as the starvation test expects.
                crate::game_state::GameState::in_memory(crate::game_state::LevelState {
                    difficulty: crate::game_state::Difficulty::Hard,
                    ..Default::default()
                }),
                admin,
                shutdown,
                peer.ip(),
            )
            .await
        });
        (address, server, world)
    }

    #[tokio::test]
    async fn spawn_protection_reconciles_denied_dig_and_allows_operator_bypass() {
        let config = Config {
            login: crate::config::LoginConfig {
                online_mode: false,
                compression_threshold: 8,
                ..crate::config::LoginConfig::default()
            },
            game: crate::config::GameConfig {
                default_game_mode: GameMode::Creative,
                spawn_protection: 16,
                ..crate::config::GameConfig::default()
            },
            ..Config::default()
        };
        let login = LoginService::new(config.login.clone()).unwrap();
        let username = "SpawnVisitor";
        let admin = AdminStore::in_memory(false, 4);
        admin.add_op(Uuid::from_u128(55), "OtherOperator", None).unwrap();
        let (address, server, world) =
            spawn_server_with_admin(config, login, admin.clone()).await;
        let spawn = world.spawn_state();
        let (x, y, z) = (spawn.x.floor() as i32 + 2, spawn.y.floor() as i32, spawn.z.floor() as i32);
        world.set_block(x, y, z, crate::blocks::STONE).await.unwrap();

        let mut client = connect_offline(address, username).await;
        complete_configuration_and_play(&mut client).await;
        for (sequence, expected) in [(1, crate::blocks::STONE), (2, terrain::AIR)] {
            if sequence == 2 {
                admin.add_op(offline_uuid(username), username, Some(0)).unwrap();
            }
            let mut dig = PacketWriter::new();
            dig.put_varint(0);
            dig.put_position(x, y, z);
            dig.put_i8(0);
            dig.put_varint(sequence);
            client.write_frame(play::CLIENT_BLOCK_DIG_ID, &dig.into_inner()).await.unwrap();

            let mut acknowledged = false;
            loop {
                let frame = read_game_frame(&mut client).await;
                let mut payload = PacketReader::new(&frame.payload);
                if frame.id == play::SERVER_ACKNOWLEDGE_DIGGING_ID {
                    assert_eq!(payload.read_varint().unwrap(), sequence);
                    acknowledged = true;
                } else if frame.id == play::SERVER_BLOCK_CHANGE_ID
                    && payload.read_position().unwrap() == (x, y, z)
                {
                    assert!(acknowledged);
                    assert_eq!(payload.read_varint().unwrap() as u32, expected);
                    break;
                }
            }
            assert_eq!(world.block_state(x, y, z).await.unwrap(), expected);
        }

        drop(client);
        server.await.unwrap().unwrap();
        std::fs::remove_dir_all(world.root()).unwrap();
    }

    #[tokio::test]
    async fn save_all_from_player_confirms_own_save_and_reports_write_errors() {
        async fn save_all_feedback(client: &mut ServerTransport) -> Frame {
            let mut command = PacketWriter::new();
            command.put_string("save-all", 256).unwrap();
            client
                .write_frame(play::CLIENT_CHAT_COMMAND_ID, &command.into_inner())
                .await
                .unwrap();
            timeout(std::time::Duration::from_secs(2), async {
                loop {
                    let frame = read_game_frame(client).await;
                    if frame.id == play::SERVER_SYSTEM_CHAT_ID
                        && [b"Saved the game".as_slice(), b"Could not save players"]
                            .iter()
                            .any(|message| {
                                frame.payload.windows(message.len()).any(|w| w == *message)
                            })
                    {
                        return frame;
                    }
                }
            })
            .await
            .expect("save-all should complete without waiting on its own connection")
        }

        let config = Config {
            login: crate::config::LoginConfig {
                online_mode: false,
                compression_threshold: 8,
                ..crate::config::LoginConfig::default()
            },
            ..Config::default()
        };
        let username = "SaveOperator";
        let uuid = offline_uuid(username);
        let admin = AdminStore::in_memory(false, 4);
        admin.add_op(uuid, username, Some(4)).unwrap();
        let login = LoginService::new(config.login.clone()).unwrap();
        let (address, server, world) = spawn_server_with_admin(config, login, admin).await;
        let mut client = connect_offline(address, username).await;
        complete_configuration_and_play(&mut client).await;

        let player_data = world.root().join("players").join(format!("{uuid}.rmp"));
        assert!(!player_data.exists());
        let success = save_all_feedback(&mut client).await;
        assert!(
            success
                .payload
                .windows(b"Saved the game".len())
                .any(|part| part == b"Saved the game")
        );
        assert!(player_data.is_file());

        // A directory at the record path makes the online player's write fail.
        std::fs::rename(&player_data, player_data.with_extension("backup")).unwrap();
        std::fs::create_dir(&player_data).unwrap();
        let failure = save_all_feedback(&mut client).await;
        let expected = b"Could not save players: SaveOperator (world I/O error:";
        assert!(
            failure
                .payload
                .windows(expected.len())
                .any(|part| part == expected)
        );
        std::fs::remove_dir(&player_data).unwrap();

        drop(client);
        server.await.unwrap().unwrap();
        std::fs::remove_dir_all(world.root()).unwrap();
    }

    #[tokio::test]
    async fn rejects_banned_and_unwhitelisted_players_at_login() {
        // 1. Banned player
        let config = Config {
            login: crate::config::LoginConfig {
                online_mode: false,
                compression_threshold: 8,
                ..crate::config::LoginConfig::default()
            },
            ..Config::default()
        };
        let admin = AdminStore::in_memory(false, 4);
        admin
            .ban_player(offline_uuid("BadGuy"), "BadGuy", "Server", Some("No griefing"))
            .unwrap();
        let login = LoginService::new(config.login.clone()).unwrap();
        let (address, server, world) = spawn_server_with_admin(config.clone(), login, admin).await;
        let stream = TcpStream::connect(address).await.unwrap();
        let mut client = Transport::new(stream, 4 * 1024 * 1024);
        send_handshake(&mut client, address, 2).await;
        let mut start = PacketWriter::new();
        start.put_string("BadGuy", 16).unwrap();
        start.put_uuid(offline_uuid("BadGuy"));
        client
            .write_frame(LOGIN_START_ID, &start.into_inner())
            .await
            .unwrap();
        let disconnect = client.read_frame().await.unwrap().unwrap();
        assert_eq!(disconnect.id, LOGIN_DISCONNECT_ID);
        let mut reader = PacketReader::new(&disconnect.payload);
        let reason_json = reader.read_string(MAX_STRING_CHARS).unwrap();
        assert!(reason_json.contains("multiplayer.disconnect.banned.reason"));
        assert!(reason_json.contains("No griefing"));
        server.await.unwrap().unwrap();
        std::fs::remove_dir_all(world.root()).unwrap();

        // 2. Whitelist enabled and player not listed
        let admin_wl = AdminStore::in_memory(true, 4);
        let login = LoginService::new(config.login.clone()).unwrap();
        let (address, server, world) = spawn_server_with_admin(config, login, admin_wl).await;
        let stream = TcpStream::connect(address).await.unwrap();
        let mut client = Transport::new(stream, 4 * 1024 * 1024);
        send_handshake(&mut client, address, 2).await;
        let mut start = PacketWriter::new();
        start.put_string("Stranger", 16).unwrap();
        start.put_uuid(offline_uuid("Stranger"));
        client
            .write_frame(LOGIN_START_ID, &start.into_inner())
            .await
            .unwrap();
        let disconnect = client.read_frame().await.unwrap().unwrap();
        assert_eq!(disconnect.id, LOGIN_DISCONNECT_ID);
        let mut reader = PacketReader::new(&disconnect.payload);
        let reason_json = reader.read_string(MAX_STRING_CHARS).unwrap();
        assert!(reason_json.contains("multiplayer.disconnect.not_whitelisted"));
        server.await.unwrap().unwrap();
        std::fs::remove_dir_all(world.root()).unwrap();
    }

    #[tokio::test]
    async fn executes_chat_commands_and_tab_complete_over_tcp() {
        let config = Config {
            login: crate::config::LoginConfig {
                online_mode: false,
                compression_threshold: 8,
                ..crate::config::LoginConfig::default()
            },
            ..Config::default()
        };
        let admin = AdminStore::in_memory(false, 4);
        admin
            .add_op(offline_uuid("AdminPlayer"), "AdminPlayer", Some(4))
            .unwrap();
        let login = LoginService::new(config.login.clone()).unwrap();
        let (address, server, world) = spawn_server_with_admin(config, login, admin).await;
        let mut client = connect_offline(address, "AdminPlayer").await;
        complete_configuration_and_play(&mut client).await;

        // Tab complete player name
        let mut req = PacketWriter::new();
        req.put_varint(9);
        req.put_string("/tp Adm", 256).unwrap();
        client
            .write_frame(play::CLIENT_TAB_COMPLETE_ID, &req.into_inner())
            .await
            .unwrap();
        let tab = read_game_frame(&mut client).await;
        assert_eq!(tab.id, play::SERVER_TAB_COMPLETE_ID);
        let mut r = PacketReader::new(&tab.payload);
        assert_eq!(r.read_varint().unwrap(), 9);
        assert_eq!(r.read_varint().unwrap(), 4);
        assert_eq!(r.read_varint().unwrap(), 3);
        assert_eq!(r.read_varint().unwrap(), 1);
        assert_eq!(r.read_string(32).unwrap(), "AdminPlayer");

        // Unsigned chat command: /gamemode creative
        let mut gm = PacketWriter::new();
        gm.put_string("gamemode creative", 256).unwrap();
        client
            .write_frame(play::CLIENT_CHAT_COMMAND_ID, &gm.into_inner())
            .await
            .unwrap();
        let mut saw_game_event = false;
        let mut saw_abilities = false;
        for _ in 0..8 {
            let frame = read_game_frame(&mut client).await;
            if frame.id == play::SERVER_GAME_EVENT_ID {
                saw_game_event = true;
            } else if frame.id == play::SERVER_ABILITIES_ID {
                saw_abilities = true;
            }
            if saw_game_event && saw_abilities {
                break;
            }
        }
        assert!(saw_game_event && saw_abilities);

        // Signed chat command: /say hello from signed
        let mut signed = PacketWriter::new();
        signed.put_string("say hello from signed", 256).unwrap();
        signed.put_i64(1_700_000_000_000);
        signed.put_i64(42);
        signed.put_varint(0);
        signed.put_varint(0);
        signed.put_bytes(&[0, 0, 0]);
        signed.put_i8(0);
        client
            .write_frame(play::CLIENT_CHAT_COMMAND_SIGNED_ID, &signed.into_inner())
            .await
            .unwrap();
        let announcement = loop {
            let frame = read_game_frame(&mut client).await;
            if frame.id == play::SERVER_SYSTEM_CHAT_ID
                && frame
                    .payload
                    .windows(b"hello from signed".len())
                    .any(|w| w == b"hello from signed")
            {
                break frame;
            }
        };
        assert!(
            announcement
                .payload
                .windows(b"chat.type.announcement".len())
                .any(|w| w == b"chat.type.announcement")
        );

        drop(client);
        server.await.unwrap().unwrap();
        std::fs::remove_dir_all(world.root()).unwrap();
    }
    #[tokio::test]
    async fn player_attack_damages_the_victim_and_sends_feedback() {
        let mut config = Config {
            login: crate::config::LoginConfig {
                online_mode: false,
                compression_threshold: 8,
                ..crate::config::LoginConfig::default()
            },
            ..Config::default()
        };
        config.world.path =
            std::env::temp_dir().join(format!("rustmc-combat-{}", rand::random::<u64>()));
        config.play.view_distance = 2;
        let world = Arc::new(World::open(config.world.clone()).unwrap());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let login = Arc::new(LoginService::new(config.login.clone()).unwrap());
        let admin = AdminStore::in_memory(config.admin.whitelist, config.admin.op_permission_level);
        let config = Arc::new(config);
        let players = Arc::new(PlayerRegistry::new());
        let entities = crate::entities::EntityManager::new(players.clone(), world.clone());
        let game = crate::game_state::GameState::in_memory(crate::game_state::LevelState::default());
        let (shutdown, _rx) = watch::channel(false);
        let server = {
            let (config, login, world, players, entities, game, admin, shutdown) = (
                config, login, world.clone(), players, entities, game, admin, shutdown,
            );
            tokio::spawn(async move {
                let mut tasks = Vec::new();
                for _ in 0..2 {
                    let (stream, peer) = listener.accept().await.unwrap();
                    tasks.push(tokio::spawn(handle(
                        stream,
                        config.clone(),
                        login.clone(),
                        world.clone(),
                        players.clone(),
                        entities.clone(),
                        game.clone(),
                        admin.clone(),
                        shutdown.clone(),
                        peer.ip(),
                    )));
                }
                for task in tasks {
                    let _ = task.await.unwrap(); // clients drop abruptly
                }
            })
        };

        let mut attacker = connect_offline(address, "Attacker").await;
        complete_configuration_and_play(&mut attacker).await;
        let mut victim = connect_offline(address, "Victim").await;
        complete_configuration_and_play(&mut victim).await;

        // Attacker is entity 1, victim entity 2 (sequential ids).
        let mut attack = PacketWriter::new();
        attack.put_varint(2);
        attack.put_varint(1);
        attack.put_bool(false);
        attacker
            .write_frame(crate::combat::CLIENT_USE_ENTITY_ID, &attack.into_inner())
            .await
            .unwrap();

        let mut saw_damage = false;
        let mut health = 20.0_f32;
        let mut saw_velocity = false;
        while !(saw_damage && saw_velocity && health < 20.0) {
            let frame = read_game_frame(&mut victim).await;
            match frame.id {
                crate::combat::SERVER_DAMAGE_EVENT_ID => {
                    let mut reader = PacketReader::new(&frame.payload);
                    assert_eq!(reader.read_varint().unwrap(), 2);
                    assert_eq!(reader.read_varint().unwrap(), crate::combat::DAMAGE_TYPE_PLAYER_ATTACK);
                    assert_eq!(reader.read_varint().unwrap(), 2); // cause = attacker id + 1
                    saw_damage = true;
                }
                play::SERVER_UPDATE_HEALTH_ID => {
                    health = PacketReader::new(&frame.payload).read_f32().unwrap();
                }
                crate::entities::SERVER_ENTITY_VELOCITY_ID => saw_velocity = true,
                _ => {}
            }
        }
        assert!(health < 20.0 && health > 18.0);

        drop(attacker);
        drop(victim);
        server.await.unwrap();
        std::fs::remove_dir_all(world.root()).unwrap();
    }

    #[tokio::test]
    async fn sends_view_and_simulation_distance_unloads_on_shrink_and_emits_update_light() {
        let mut config = Config {
            login: crate::config::LoginConfig {
                online_mode: false,
                compression_threshold: 8,
                ..crate::config::LoginConfig::default()
            },
            ..Config::default()
        };
        config.world.path =
            std::env::temp_dir().join(format!("rustmc-viewlight-{}", rand::random::<u64>()));
        config.play.view_distance = 3;
        config.play.simulation_distance = 5;
        let world = Arc::new(World::open(config.world.clone()).unwrap());
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let login = Arc::new(LoginService::new(config.login.clone()).unwrap());
        let admin = AdminStore::in_memory(config.admin.whitelist, config.admin.op_permission_level);
        let config = Arc::new(config);
        let task_world = world.clone();
        let (shutdown, _shutdown_rx) = watch::channel(false);
        let server = tokio::spawn(async move {
            let (stream, peer) = listener.accept().await.unwrap();
            let players = Arc::new(PlayerRegistry::new());
            let players_for_light = players.clone();
            task_world.set_light_update_hook(Arc::new(move |dim, cx, cz, payload| {
                players_for_light.broadcast_in_chunk(
                    dim,
                    cx,
                    cz,
                    players::Packet::new(play::SERVER_UPDATE_LIGHT_ID, payload),
                    None,
                );
            }));
            let entities = crate::entities::EntityManager::new(players.clone(), task_world.clone());
            handle(
                stream,
                config,
                login,
                task_world,
                players,
                entities,
                crate::game_state::GameState::in_memory(crate::game_state::LevelState::default()),
                admin,
                shutdown,
                peer.ip(),
            )
            .await
        });

        let mut client = connect_offline(address, "ViewTester").await;
        // Finish configuration.
        let _flags = client.read_frame().await.unwrap().unwrap();
        let select = client.read_frame().await.unwrap().unwrap();
        let packs = configuration::decode_known_packs(&select.payload).unwrap();
        client
            .write_frame(
                configuration::CLIENT_SELECT_KNOWN_PACKS_ID,
                &configuration::encode_known_packs(&packs).unwrap(),
            )
            .await
            .unwrap();
        for _ in registries::SYNCED_REGISTRIES {
            client.read_frame().await.unwrap().unwrap();
        }
        client.read_frame().await.unwrap().unwrap(); // tags
        client.read_frame().await.unwrap().unwrap(); // finish config
        client
            .write_frame(configuration::CLIENT_FINISH_CONFIGURATION_ID, &[])
            .await
            .unwrap();

        // Drain initial login until keep-alive and verify view_distance=3 & simulation_distance=5 packets arrive.
        let mut saw_view_dist = None;
        let mut saw_sim_dist = None;
        let mut initial_chunks = 0_usize;
        loop {
            let frame = client.read_frame().await.unwrap().unwrap();
            match frame.id {
                play::SERVER_POSITION_ID => {
                    let tid = PacketReader::new(&frame.payload).read_varint().unwrap();
                    let mut c = PacketWriter::new();
                    c.put_varint(tid);
                    client
                        .write_frame(play::CLIENT_TELEPORT_CONFIRM_ID, &c.into_inner())
                        .await
                        .unwrap();
                }
                play::SERVER_CHUNK_ID => initial_chunks += 1,
                play::SERVER_UPDATE_VIEW_DISTANCE_ID => {
                    saw_view_dist = Some(PacketReader::new(&frame.payload).read_varint().unwrap());
                }
                play::SERVER_SIMULATION_DISTANCE_ID => {
                    saw_sim_dist = Some(PacketReader::new(&frame.payload).read_varint().unwrap());
                }
                play::SERVER_KEEP_ALIVE_ID => {
                    client
                        .write_frame(play::CLIENT_KEEP_ALIVE_ID, &frame.payload)
                        .await
                        .unwrap();
                    break;
                }
                _ => {}
            }
        }
        assert_eq!(initial_chunks, 49); // (2*3+1)^2
        assert_eq!(saw_view_dist, Some(3));
        assert_eq!(saw_sim_dist, Some(5));

        // Send Client Settings lowering view distance from 3 to 2 -> expect 49 - 25 = 24 unloads
        // with chunkZ written before chunkX.
        let mut settings = PacketWriter::new();
        settings.put_string("en_us", 16).unwrap();
        settings.put_i8(2);
        settings.put_varint(0);
        settings.put_bool(true);
        settings.put_u8(0x7f);
        settings.put_varint(1);
        settings.put_bool(false);
        settings.put_bool(true);
        settings.put_varint(0);
        client
            .write_frame(play::CLIENT_SETTINGS_ID, &settings.into_inner())
            .await
            .unwrap();

        // The spawn point is wherever the generated terrain has dry land: centre on its chunk.
        let spawn = world.spawn_state();
        let (scx, scz) = ((spawn.x.floor() as i32).div_euclid(16), (spawn.z.floor() as i32).div_euclid(16));
        let mut new_vd = None;
        let mut unloaded = HashSet::new();
        while unloaded.len() < 24 {
            let frame = client.read_frame().await.unwrap().unwrap();
            match frame.id {
                play::SERVER_UPDATE_VIEW_DISTANCE_ID => {
                    new_vd = Some(PacketReader::new(&frame.payload).read_varint().unwrap());
                }
                play::SERVER_UNLOAD_CHUNK_ID => {
                    let mut r = PacketReader::new(&frame.payload);
                    let cz = r.read_i32().unwrap();
                    let cx = r.read_i32().unwrap();
                    r.finish().unwrap();
                    assert!(
                        (cx - scx).abs() == 3 || (cz - scz).abs() == 3,
                        "only outer ring unloaded: ({cx},{cz})"
                    );
                    assert!(unloaded.insert((cx, cz)));
                }
                _ => {}
            }
        }
        assert_eq!(new_vd, Some(2));
        assert_eq!(unloaded.len(), 24);

        // Place a torch on the chunk (0, 0) / (1, 0) border and verify Update Light arrives for both chunks.
        let (tx, tz) = (scx * 16 + 15, scz * 16 + 8);
        let ty = crate::terrain::column(tx, tz).height + 2;
        world.set_block(tx, ty, tz, crate::blocks::TORCH).await.unwrap();
        let mut lit_chunks = HashSet::new();
        while !lit_chunks.contains(&(scx, scz)) || !lit_chunks.contains(&(scx + 1, scz)) {
            let frame = client.read_frame().await.unwrap().unwrap();
            if frame.id == play::SERVER_UPDATE_LIGHT_ID {
                let mut r = PacketReader::new(&frame.payload);
                let cx = r.read_varint().unwrap();
                let cz = r.read_varint().unwrap();
                lit_chunks.insert((cx, cz));
            }
        }
        assert!(lit_chunks.contains(&(scx, scz)));
        assert!(lit_chunks.contains(&(scx + 1, scz)));

        drop(client);
        server.await.unwrap().unwrap();
        std::fs::remove_dir_all(world.root()).unwrap();
    }
}

/// Breaking a chest drops everything it held as item entities and empties its store entry.
fn drop_chest_contents(
    world: &World,
    entities: &crate::entities::EntityManager,
    dim: Dimension,
    pos: (i32, i32, i32),
    state: u32,
) {
    if !container::is_chest(state) {
        return;
    }
    let store = container::ChestStore::shared(&world.dim_root(dim));
    let items = store.get(pos);
    if items.iter().all(|stack| stack.is_empty()) {
        return;
    }
    for stack in items.iter().filter(|stack| !stack.is_empty()) {
        entities.drop_block_item_in(dim, pos.0, pos.1, pos.2, *stack);
    }
    store.set(pos, [ItemStack::EMPTY; container::CHEST_SIZE]);
}

/// Broadcasts queued chest lid open/close events as Block Action packets.
fn flush_chest_events(
    containers: &mut container::Session,
    players: &PlayerRegistry,
    world: &World,
    dim: Dimension,
) {
    let events = containers.take_chest_events();
    if events.is_empty() {
        return;
    }
    crate::chest_anim::flush(players, dim, events, |(x, y, z)| {
        world.block_state_sync_in(dim, x, y, z).unwrap_or(0)
    });
}
