#![allow(dead_code)] // public API consumed by later modules (chat, commands)

//! Shared registry of online players and the broadcast machinery that lets
//! connections see each other.
//!
//! Every connected player owns an unbounded channel of already-encoded
//! packets (`Packet { id, payload }`). Connections drain their channel in the
//! play loop and write the frames to their transport. Other modules (chat,
//! commands, ...) use [`PlayerRegistry::broadcast`], [`PlayerRegistry::send_to_uuid`],
//! [`PlayerRegistry::send_to_name`], [`PlayerRegistry::list`] and
//! [`PlayerRegistry::broadcast_system_message`].

use std::{
    collections::BTreeMap,
    net::IpAddr,
    sync::{
        Mutex, MutexGuard,
        atomic::{AtomicI32, Ordering},
    },
};

use mc_protocol::{login::ProfileProperty, play};
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

use crate::{game_state::GameMode, text::Text, world::Dimension};

/// An encoded play-state clientbound packet: id plus payload.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Packet {
    pub id: i32,
    pub payload: Vec<u8>,
}

impl Packet {
    pub fn new(id: i32, payload: Vec<u8>) -> Self {
        Self { id, payload }
    }
}

pub type PacketReceiver = mpsc::UnboundedReceiver<Packet>;
pub type CommandReceiver = mpsc::UnboundedReceiver<PlayerCommand>;

/// Per-player control action handled inside the target player's connection task.
#[derive(Debug)]
pub enum PlayerCommand {
    SetGameMode(GameMode),
    Teleport {
        x: f64,
        y: f64,
        z: f64,
        yaw: Option<f32>,
        pitch: Option<f32>,
    },
    Give {
        item_id: u32,
        count: u32,
    },
    ClearInventory,
    Kill,
    Kick(Text),
    UpdatePermissionLevel(u8),
    /// Melee/other damage dealt by someone else (see `combat.rs`).
    Damage {
        amount: f32,
        source: crate::combat::DamageSource,
        attacker: Option<crate::combat::Attacker>,
        knockback: Vec<crate::combat::Knockback>,
    },
    /// Modify experience via `/xp` or `/experience`.
    Experience(crate::experience::XpAction),
    /// Apply or clear status effects via `/effect`.
    Effect(crate::effects::EffectCommand),
    /// Set a forced personal respawn point via `/spawnpoint`.
    SetSpawnPoint {
        pos: (i32, i32, i32),
        angle: f32,
    },
    /// Wake up from a bed (e.g. after night skip).
    WakeUp,
    Save(Option<oneshot::Sender<()>>),
}

#[derive(Debug, thiserror::Error)]
pub enum PlayersError {
    #[error("player {0} is already online")]
    AlreadyOnline(Uuid),
    #[error(transparent)]
    Codec(#[from] mc_protocol::codec::CodecError),
}

/// Public, copyable view of an online player.
#[derive(Clone, Debug, PartialEq)]
pub struct PlayerSnapshot {
    pub entity_id: i32,
    pub uuid: Uuid,
    pub username: String,
    pub game_mode: u8,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub yaw: f32,
    pub pitch: f32,
    pub on_ground: bool,
    pub sneaking: bool,
    pub sprinting: bool,
    pub sleeping: Option<(i32, i32, i32)>,
    pub dimension: Dimension,
}

/// Everything needed to register a player.
#[derive(Clone, Debug)]
pub struct JoinInfo {
    pub entity_id: i32,
    pub uuid: Uuid,
    pub username: String,
    pub properties: Vec<ProfileProperty>,
    pub game_mode: u8,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub yaw: f32,
    pub pitch: f32,
}

struct Entry {
    snapshot: PlayerSnapshot,
    properties: Vec<ProfileProperty>,
    latency_ms: i32,
    ip: Option<IpAddr>,
    /// Position as the other clients currently believe it to be.
    sent: (f64, f64, f64),
    sender: mpsc::UnboundedSender<Packet>,
    commands: mpsc::UnboundedSender<PlayerCommand>,
}

impl Entry {
    fn send(&self, id: i32, payload: Vec<u8>) {
        let _ = self.sender.send(Packet { id, payload });
    }
}

#[derive(Default)]
struct Inner {
    players: BTreeMap<i32, Entry>,
}

impl Inner {
    fn broadcast(&self, packet: &Packet, except: Option<i32>) {
        for (id, entry) in &self.players {
            if Some(*id) != except {
                let _ = entry.sender.send(packet.clone());
            }
        }
    }

    fn broadcast_raw(&self, id: i32, payload: Vec<u8>, except: Option<i32>) {
        self.broadcast(&Packet { id, payload }, except);
    }

    fn broadcast_in(&self, dim: Dimension, packet: &Packet, except: Option<i32>) {
        for (id, entry) in &self.players {
            if entry.snapshot.dimension == dim && Some(*id) != except {
                let _ = entry.sender.send(packet.clone());
            }
        }
    }

    fn broadcast_raw_in(&self, dim: Dimension, id: i32, payload: Vec<u8>, except: Option<i32>) {
        self.broadcast_in(dim, &Packet { id, payload }, except);
    }
}

pub struct PlayerRegistry {
    next_entity_id: AtomicI32,
    inner: Mutex<Inner>,
}

impl Default for PlayerRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl PlayerRegistry {
    pub fn new() -> Self {
        Self {
            next_entity_id: AtomicI32::new(1),
            inner: Mutex::new(Inner::default()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// Allocates a unique entity id (never negative, never 0).
    pub fn allocate_entity_id(&self) -> i32 {
        self.next_entity_id
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| {
                Some(if id == i32::MAX { 1 } else { id + 1 })
            })
            .expect("closure always returns Some")
    }

    /// Registers a player. Queues the info + spawn of every online player on
    /// the new player's channel and announces the new player to everyone else.
    pub fn join(&self, info: JoinInfo) -> Result<PacketReceiver, PlayersError> {
        self.join_in(info, Dimension::Overworld)
    }

    pub fn join_in(&self, info: JoinInfo, dimension: Dimension) -> Result<PacketReceiver, PlayersError> {
        let (packets, _commands) = self.join_with_commands_in(info, dimension, None)?;
        Ok(packets)
    }

    /// Registers a player and returns both the outbound packet channel and the
    /// per-player control command channel.
    pub fn join_with_commands(
        &self,
        info: JoinInfo,
        ip: Option<IpAddr>,
    ) -> Result<(PacketReceiver, CommandReceiver), PlayersError> {
        self.join_with_commands_in(info, Dimension::Overworld, ip)
    }

    pub fn join_with_commands_in(
        &self,
        info: JoinInfo,
        dimension: Dimension,
        ip: Option<IpAddr>,
    ) -> Result<(PacketReceiver, CommandReceiver), PlayersError> {
        let mut inner = self.lock();
        if inner
            .players
            .values()
            .any(|entry| entry.snapshot.uuid == info.uuid)
        {
            return Err(PlayersError::AlreadyOnline(info.uuid));
        }
        let (sender, receiver) = mpsc::unbounded_channel();
        let (commands, command_rx) = mpsc::unbounded_channel();
        let snapshot = PlayerSnapshot {
            entity_id: info.entity_id,
            uuid: info.uuid,
            username: info.username.clone(),
            game_mode: info.game_mode,
            x: info.x,
            y: info.y,
            z: info.z,
            yaw: info.yaw,
            pitch: info.pitch,
            on_ground: true,
            sneaking: false,
            sprinting: false,
            sleeping: None,
            dimension,
        };
        let add = play::encode_player_info_add(
            info.uuid,
            &info.username,
            &info.properties,
            i32::from(info.game_mode),
            0,
        )?;
        let spawn = play::encode_spawn_player(
            info.entity_id,
            info.uuid,
            info.x,
            info.y,
            info.z,
            info.yaw,
            info.pitch,
        );
        for entry in inner.players.values() {
            let other = &entry.snapshot;
            let other_add = play::encode_player_info_add(
                other.uuid,
                &other.username,
                &entry.properties,
                i32::from(other.game_mode),
                entry.latency_ms,
            )?;
            let _ = sender.send(Packet::new(play::SERVER_PLAYER_INFO_ID, other_add));
            entry.send(play::SERVER_PLAYER_INFO_ID, add.clone());
            if other.dimension != dimension {
                continue;
            }
            let _ = sender.send(Packet::new(
                play::SERVER_SPAWN_ENTITY_ID,
                play::encode_spawn_player(
                    other.entity_id,
                    other.uuid,
                    other.x,
                    other.y,
                    other.z,
                    other.yaw,
                    other.pitch,
                ),
            ));
            let _ = sender.send(Packet::new(
                play::SERVER_ENTITY_HEAD_ROTATION_ID,
                play::encode_head_rotation(other.entity_id, other.yaw),
            ));
            if other.sleeping.is_some() {
                let _ = sender.send(Packet::new(
                    play::SERVER_ENTITY_METADATA_ID,
                    play::encode_entity_sleeping_metadata(
                        other.entity_id,
                        other.sleeping,
                        other.sneaking,
                        other.sprinting,
                    ),
                ));
            } else if other.sneaking || other.sprinting {
                let _ = sender.send(Packet::new(
                    play::SERVER_ENTITY_METADATA_ID,
                    play::encode_entity_pose_metadata(
                        other.entity_id,
                        other.sneaking,
                        other.sprinting,
                    ),
                ));
            }
            entry.send(play::SERVER_SPAWN_ENTITY_ID, spawn.clone());
            entry.send(
                play::SERVER_ENTITY_HEAD_ROTATION_ID,
                play::encode_head_rotation(info.entity_id, info.yaw),
            );
        }
        inner.players.insert(
            info.entity_id,
            Entry {
                sent: (info.x, info.y, info.z),
                snapshot,
                properties: info.properties,
                latency_ms: 0,
                ip,
                sender,
                commands,
            },
        );
        Ok((receiver, command_rx))
    }

    /// Moves a player to another dimension, despawning them for players in the
    /// old dimension and exchanging entity spawns with players in the new dimension.
    #[allow(clippy::too_many_arguments)]
    pub fn set_dimension(
        &self,
        entity_id: i32,
        new_dim: Dimension,
        x: f64,
        y: f64,
        z: f64,
        yaw: f32,
        pitch: f32,
    ) {
        let mut inner = self.lock();
        let (old_dim, uuid, sneaking, sprinting, self_sender) = {
            let Some(entry) = inner.players.get_mut(&entity_id) else {
                return;
            };
            let old = entry.snapshot.dimension;
            entry.snapshot.dimension = new_dim;
            entry.snapshot.x = x;
            entry.snapshot.y = y;
            entry.snapshot.z = z;
            entry.snapshot.yaw = yaw;
            entry.snapshot.pitch = pitch;
            entry.snapshot.sleeping = None;
            entry.sent = (x, y, z);
            (
                old,
                entry.snapshot.uuid,
                entry.snapshot.sneaking,
                entry.snapshot.sprinting,
                entry.sender.clone(),
            )
        };
        if old_dim != new_dim {
            inner.broadcast_raw_in(
                old_dim,
                play::SERVER_ENTITY_DESTROY_ID,
                play::encode_remove_entities(&[entity_id]),
                Some(entity_id),
            );
        }
        let spawn = play::encode_spawn_player(entity_id, uuid, x, y, z, yaw, pitch);
        let head = play::encode_head_rotation(entity_id, yaw);
        let pose = (sneaking || sprinting)
            .then(|| play::encode_entity_pose_metadata(entity_id, sneaking, sprinting));
        for (&other_id, entry) in &inner.players {
            if other_id == entity_id || entry.snapshot.dimension != new_dim {
                continue;
            }
            let other = &entry.snapshot;
            if old_dim != new_dim {
                entry.send(play::SERVER_SPAWN_ENTITY_ID, spawn.clone());
                entry.send(play::SERVER_ENTITY_HEAD_ROTATION_ID, head.clone());
                if let Some(ref p) = pose {
                    entry.send(play::SERVER_ENTITY_METADATA_ID, p.clone());
                }
            } else {
                entry.send(
                    play::SERVER_SYNC_ENTITY_POSITION_ID,
                    play::encode_entity_sync_position(entity_id, x, y, z, yaw, pitch, true),
                );
                entry.send(play::SERVER_ENTITY_HEAD_ROTATION_ID, head.clone());
            }
            // The switching client cleared all entities on Respawn, so always send spawns in new_dim.
            let _ = self_sender.send(Packet::new(
                play::SERVER_SPAWN_ENTITY_ID,
                play::encode_spawn_player(
                    other.entity_id,
                    other.uuid,
                    other.x,
                    other.y,
                    other.z,
                    other.yaw,
                    other.pitch,
                ),
            ));
            let _ = self_sender.send(Packet::new(
                play::SERVER_ENTITY_HEAD_ROTATION_ID,
                play::encode_head_rotation(other.entity_id, other.yaw),
            ));
            if other.sleeping.is_some() {
                let _ = self_sender.send(Packet::new(
                    play::SERVER_ENTITY_METADATA_ID,
                    play::encode_entity_sleeping_metadata(
                        other.entity_id,
                        other.sleeping,
                        other.sneaking,
                        other.sprinting,
                    ),
                ));
            } else if other.sneaking || other.sprinting {
                let _ = self_sender.send(Packet::new(
                    play::SERVER_ENTITY_METADATA_ID,
                    play::encode_entity_pose_metadata(
                        other.entity_id,
                        other.sneaking,
                        other.sprinting,
                    ),
                ));
            }
        }
    }

    /// Unregisters a player and tells everyone else to forget them.
    /// Returns false if the entity was not registered.
    pub fn leave(&self, entity_id: i32) -> bool {
        let mut inner = self.lock();
        let Some(entry) = inner.players.remove(&entity_id) else {
            return false;
        };
        inner.broadcast_raw_in(
            entry.snapshot.dimension,
            play::SERVER_ENTITY_DESTROY_ID,
            play::encode_remove_entities(&[entity_id]),
            None,
        );
        inner.broadcast_raw(
            play::SERVER_PLAYER_REMOVE_ID,
            play::encode_player_info_remove(&[entry.snapshot.uuid]),
            None,
        );
        true
    }

    /// Records a new transform and sends the matching relative move / look /
    /// teleport packets to everyone else.
    pub fn update_transform(
        &self,
        entity_id: i32,
        x: f64,
        y: f64,
        z: f64,
        yaw: f32,
        pitch: f32,
        on_ground: bool,
    ) {
        let mut inner = self.lock();
        let Some(entry) = inner.players.get_mut(&entity_id) else {
            return;
        };
        let snap = &mut entry.snapshot;
        let moved = (snap.x, snap.y, snap.z) != (x, y, z);
        let turned = (snap.yaw, snap.pitch) != (yaw, pitch);
        let ground_changed = snap.on_ground != on_ground;
        snap.x = x;
        snap.y = y;
        snap.z = z;
        snap.yaw = yaw;
        snap.pitch = pitch;
        snap.on_ground = on_ground;

        let mut packets: Vec<Packet> = Vec::new();
        if moved {
            let delta = |new: f64, old: f64| ((new - old) * 4096.0).round();
            let (dx, dy, dz) = (
                delta(x, entry.sent.0),
                delta(y, entry.sent.1),
                delta(z, entry.sent.2),
            );
            let limit = f64::from(i16::MAX);
            if dx.abs() > limit || dy.abs() > limit || dz.abs() > limit {
                entry.sent = (x, y, z);
                packets.push(Packet::new(
                    play::SERVER_SYNC_ENTITY_POSITION_ID,
                    play::encode_entity_sync_position(entity_id, x, y, z, yaw, pitch, on_ground),
                ));
            } else if dx != 0.0 || dy != 0.0 || dz != 0.0 {
                entry.sent.0 += dx / 4096.0;
                entry.sent.1 += dy / 4096.0;
                entry.sent.2 += dz / 4096.0;
                let (dx, dy, dz) = (dx as i16, dy as i16, dz as i16);
                packets.push(if turned {
                    Packet::new(
                        play::SERVER_ENTITY_MOVE_LOOK_ID,
                        play::encode_entity_position_rotation(
                            entity_id, dx, dy, dz, yaw, pitch, on_ground,
                        ),
                    )
                } else {
                    Packet::new(
                        play::SERVER_REL_ENTITY_MOVE_ID,
                        play::encode_entity_position(entity_id, dx, dy, dz, on_ground),
                    )
                });
            } else if turned || ground_changed {
                packets.push(Packet::new(
                    play::SERVER_ENTITY_LOOK_ID,
                    play::encode_entity_rotation(entity_id, yaw, pitch, on_ground),
                ));
            }
        } else if turned || ground_changed {
            packets.push(Packet::new(
                play::SERVER_ENTITY_LOOK_ID,
                play::encode_entity_rotation(entity_id, yaw, pitch, on_ground),
            ));
        }
        let dim = snap.dimension;
        if turned {
            packets.push(Packet::new(
                play::SERVER_ENTITY_HEAD_ROTATION_ID,
                play::encode_head_rotation(entity_id, yaw),
            ));
        }
        for packet in &packets {
            inner.broadcast_in(dim, packet, Some(entity_id));
        }
    }

    /// Moves a player to an absolute position for everyone else in the same dimension.
    pub fn teleport(&self, entity_id: i32, x: f64, y: f64, z: f64, yaw: f32, pitch: f32) {
        let mut inner = self.lock();
        let Some(entry) = inner.players.get_mut(&entity_id) else {
            return;
        };
        let snap = &mut entry.snapshot;
        snap.x = x;
        snap.y = y;
        snap.z = z;
        snap.yaw = yaw;
        snap.pitch = pitch;
        entry.sent = (x, y, z);
        let on_ground = snap.on_ground;
        let dim = snap.dimension;
        inner.broadcast_raw_in(
            dim,
            play::SERVER_SYNC_ENTITY_POSITION_ID,
            play::encode_entity_sync_position(entity_id, x, y, z, yaw, pitch, on_ground),
            Some(entity_id),
        );
        inner.broadcast_raw_in(
            dim,
            play::SERVER_ENTITY_HEAD_ROTATION_ID,
            play::encode_head_rotation(entity_id, yaw),
            Some(entity_id),
        );
    }

    /// Updates sneak/sprint state; broadcasts metadata only when it changed.
    pub fn set_pose(&self, entity_id: i32, sneaking: bool, sprinting: bool) {
        let mut inner = self.lock();
        let Some(entry) = inner.players.get_mut(&entity_id) else {
            return;
        };
        if entry.snapshot.sneaking == sneaking && entry.snapshot.sprinting == sprinting {
            return;
        }
        entry.snapshot.sneaking = sneaking;
        entry.snapshot.sprinting = sprinting;
        if entry.snapshot.sleeping.is_some() {
            return;
        }
        let dim = entry.snapshot.dimension;
        inner.broadcast_raw_in(
            dim,
            play::SERVER_ENTITY_METADATA_ID,
            play::encode_entity_pose_metadata(entity_id, sneaking, sprinting),
            Some(entity_id),
        );
    }

    /// Updates a player's sleeping bed head position and broadcasts sleeping
    /// pose + `sleeping_pos` metadata to all players in the same dimension.
    pub fn set_sleeping(&self, entity_id: i32, sleeping: Option<(i32, i32, i32)>) {
        let mut inner = self.lock();
        let Some(entry) = inner.players.get_mut(&entity_id) else {
            return;
        };
        if entry.snapshot.sleeping == sleeping {
            return;
        }
        entry.snapshot.sleeping = sleeping;
        let dim = entry.snapshot.dimension;
        let payload = play::encode_entity_sleeping_metadata(
            entity_id,
            sleeping,
            entry.snapshot.sneaking,
            entry.snapshot.sprinting,
        );
        inner.broadcast_raw_in(dim, play::SERVER_ENTITY_METADATA_ID, payload, None);
    }

    /// Broadcasts an arm swing (`hand` 0 = main, 1 = off hand) to everyone else in the same dimension.
    pub fn swing(&self, entity_id: i32, hand: i32) {
        let inner = self.lock();
        let Some(entry) = inner.players.get(&entity_id) else {
            return;
        };
        let dim = entry.snapshot.dimension;
        let animation = if hand == 0 { 0 } else { 3 };
        inner.broadcast_raw_in(
            dim,
            play::SERVER_ANIMATION_ID,
            play::encode_entity_animation(entity_id, animation),
            Some(entity_id),
        );
    }

    /// Broadcasts a Block Update packet to players in the Overworld.
    pub fn broadcast_block_change(&self, x: i32, y: i32, z: i32, state: u32, except: Option<i32>) {
        self.broadcast_block_change_in(Dimension::Overworld, x, y, z, state, except);
    }

    /// Broadcasts a Block Update packet to players in `dim`.
    pub fn broadcast_block_change_in(
        &self,
        dim: Dimension,
        x: i32,
        y: i32,
        z: i32,
        state: u32,
        except: Option<i32>,
    ) {
        self.broadcast_in_dimension(
            dim,
            Packet::new(
                play::SERVER_BLOCK_CHANGE_ID,
                play::encode_block_change(x, y, z, state),
            ),
            except,
        );
    }

    /// Broadcasts a batch of block changes to players in the Overworld.
    pub fn broadcast_block_changes(&self, changes: &[(i32, i32, i32, u32)], except: Option<i32>) {
        self.broadcast_block_changes_in(Dimension::Overworld, changes, except);
    }

    /// Broadcasts a batch of block changes to players in `dim`, grouping
    /// multiple edits within the same 16x16x16 section into a single
    /// `multi_block_change` (`0x52`) packet.
    pub fn broadcast_block_changes_in(
        &self,
        dim: Dimension,
        changes: &[(i32, i32, i32, u32)],
        except: Option<i32>,
    ) {
        if changes.is_empty() {
            return;
        }
        let mut dedup: BTreeMap<(i32, i32, i32), u32> = BTreeMap::new();
        for &(x, y, z, state) in changes {
            dedup.insert((x, y, z), state);
        }
        let mut by_section: BTreeMap<(i32, i32, i32), Vec<(i32, i32, i32, u32)>> = BTreeMap::new();
        for ((x, y, z), state) in dedup {
            let section = (x.div_euclid(16), y.div_euclid(16), z.div_euclid(16));
            by_section.entry(section).or_default().push((x, y, z, state));
        }
        for ((sx, sy, sz), entries) in by_section {
            if entries.len() == 1 {
                let (x, y, z, state) = entries[0];
                self.broadcast_block_change_in(dim, x, y, z, state, except);
            } else {
                let local: Vec<(u8, u8, u8, u32)> = entries
                    .into_iter()
                    .map(|(x, y, z, state)| {
                        (
                            x.rem_euclid(16) as u8,
                            y.rem_euclid(16) as u8,
                            z.rem_euclid(16) as u8,
                            state,
                        )
                    })
                    .collect();
                self.broadcast_in_dimension(
                    dim,
                    Packet::new(
                        play::SERVER_MULTI_BLOCK_CHANGE_ID,
                        play::encode_multi_block_change(sx, sy, sz, &local),
                    ),
                    except,
                );
            }
        }
    }

    /// Updates a player's measured ping and broadcasts a Player Info Update
    /// (latency action) to everyone online when the value changes.
    pub fn update_latency(&self, entity_id: i32, latency_ms: i32) {
        let mut inner = self.lock();
        let Some(entry) = inner.players.get_mut(&entity_id) else {
            return;
        };
        if entry.latency_ms == latency_ms {
            return;
        }
        entry.latency_ms = latency_ms;
        let uuid = entry.snapshot.uuid;
        inner.broadcast_raw(
            play::SERVER_PLAYER_INFO_ID,
            play::encode_player_info_latency(uuid, latency_ms),
            None,
        );
    }

    /// Sends a packet to every online player except `except` (an entity id).
    pub fn broadcast(&self, packet: Packet, except: Option<i32>) {
        self.lock().broadcast(&packet, except);
    }

    /// Sends a packet to every online player in `dim` except `except`.
    pub fn broadcast_in_dimension(&self, dim: Dimension, packet: Packet, except: Option<i32>) {
        self.lock().broadcast_in(dim, &packet, except);
    }

    /// Snapshot of online players in `dim`, ordered by entity id.
    pub fn list_in(&self, dim: Dimension) -> Vec<PlayerSnapshot> {
        self.lock()
            .players
            .values()
            .filter(|entry| entry.snapshot.dimension == dim)
            .map(|entry| entry.snapshot.clone())
            .collect()
    }

    /// Sends a packet to one player by uuid. Returns whether they are online.
    pub fn send_to_uuid(&self, uuid: Uuid, packet: Packet) -> bool {
        let inner = self.lock();
        match inner
            .players
            .values()
            .find(|entry| entry.snapshot.uuid == uuid)
        {
            Some(entry) => entry.sender.send(packet).is_ok(),
            None => false,
        }
    }

    /// Sends a packet to one player by username (case-insensitive).
    pub fn send_to_name(&self, name: &str, packet: Packet) -> bool {
        let inner = self.lock();
        match inner
            .players
            .values()
            .find(|entry| entry.snapshot.username.eq_ignore_ascii_case(name))
        {
            Some(entry) => entry.sender.send(packet).is_ok(),
            None => false,
        }
    }

    /// Sends a packet to one player by entity id.
    pub fn send_to_entity(&self, entity_id: i32, packet: Packet) -> bool {
        match self.lock().players.get(&entity_id) {
            Some(entry) => entry.sender.send(packet).is_ok(),
            None => false,
        }
    }

    /// Snapshot of every online player, ordered by entity id.
    pub fn list(&self) -> Vec<PlayerSnapshot> {
        self.lock()
            .players
            .values()
            .map(|entry| entry.snapshot.clone())
            .collect()
    }

    pub fn find_by_name(&self, name: &str) -> Option<PlayerSnapshot> {
        self.lock()
            .players
            .values()
            .find(|entry| entry.snapshot.username.eq_ignore_ascii_case(name))
            .map(|entry| entry.snapshot.clone())
    }

    pub fn find_by_uuid(&self, uuid: Uuid) -> Option<PlayerSnapshot> {
        self.lock()
            .players
            .values()
            .find(|entry| entry.snapshot.uuid == uuid)
            .map(|entry| entry.snapshot.clone())
    }

    pub fn find_by_entity(&self, entity_id: i32) -> Option<PlayerSnapshot> {
        self.lock()
            .players
            .get(&entity_id)
            .map(|entry| entry.snapshot.clone())
    }

    pub fn ip_of(&self, entity_id: i32) -> Option<IpAddr> {
        self.lock()
            .players
            .get(&entity_id)
            .and_then(|entry| entry.ip)
    }

    pub fn find_by_ip(&self, ip: IpAddr) -> Vec<PlayerSnapshot> {
        self.lock()
            .players
            .values()
            .filter(|entry| entry.ip == Some(ip))
            .map(|entry| entry.snapshot.clone())
            .collect()
    }

    /// Updates a player's stored game mode and broadcasts a Player Info Update
    /// (game mode action) to everyone online.
    pub fn update_game_mode(&self, entity_id: i32, game_mode: u8) {
        let mut inner = self.lock();
        let Some(entry) = inner.players.get_mut(&entity_id) else {
            return;
        };
        if entry.snapshot.game_mode == game_mode {
            return;
        }
        entry.snapshot.game_mode = game_mode;
        let uuid = entry.snapshot.uuid;
        inner.broadcast_raw(
            play::SERVER_PLAYER_INFO_ID,
            play::encode_player_info_game_mode(uuid, i32::from(game_mode)),
            None,
        );
    }

    /// Sends a per-player control command to one player by entity id.
    pub fn send_command(&self, entity_id: i32, command: PlayerCommand) -> bool {
        match self.lock().players.get(&entity_id) {
            Some(entry) => entry.commands.send(command).is_ok(),
            None => false,
        }
    }

    /// Sends a per-player control command to one player by username (case-insensitive).
    pub fn send_command_by_name(&self, name: &str, command: PlayerCommand) -> bool {
        let inner = self.lock();
        match inner
            .players
            .values()
            .find(|entry| entry.snapshot.username.eq_ignore_ascii_case(name))
        {
            Some(entry) => entry.commands.send(command).is_ok(),
            None => false,
        }
    }

    /// Triggers an immediate save on every online player and returns receivers
    /// that resolve once each connection finishes saving.
    pub fn request_save_all(&self) -> Vec<oneshot::Receiver<()>> {
        let inner = self.lock();
        let mut waiters = Vec::with_capacity(inner.players.len());
        for entry in inner.players.values() {
            let (tx, rx) = oneshot::channel();
            if entry.commands.send(PlayerCommand::Save(Some(tx))).is_ok() {
                waiters.push(rx);
            }
        }
        waiters
    }

    pub fn len(&self) -> usize {
        self.lock().players.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Shows a plain-text system chat message to every online player.
    pub fn broadcast_system_message(&self, text: &str) {
        self.broadcast(system_message_packet(text, false), None);
    }

    /// Shows a plain-text system chat message to one player by entity id.
    pub fn send_system_message(&self, entity_id: i32, text: &str) -> bool {
        self.send_to_entity(entity_id, system_message_packet(text, false))
    }
}

pub fn system_message_packet(text: &str, action_bar: bool) -> Packet {
    Packet::new(
        play::SERVER_SYSTEM_CHAT_ID,
        play::encode_system_chat(text, action_bar),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn join(registry: &PlayerRegistry, name: &str, uuid: u128) -> (i32, PacketReceiver) {
        let entity_id = registry.allocate_entity_id();
        let receiver = registry
            .join(JoinInfo {
                entity_id,
                uuid: Uuid::from_u128(uuid),
                username: name.to_owned(),
                properties: Vec::new(),
                game_mode: 0,
                x: 0.0,
                y: 64.0,
                z: 0.0,
                yaw: 0.0,
                pitch: 0.0,
            })
            .unwrap();
        (entity_id, receiver)
    }

    fn drain(receiver: &mut PacketReceiver) -> Vec<Packet> {
        let mut packets = Vec::new();
        while let Ok(packet) = receiver.try_recv() {
            packets.push(packet);
        }
        packets
    }

    #[test]
    fn entity_ids_are_unique() {
        let registry = PlayerRegistry::new();
        let a = registry.allocate_entity_id();
        let b = registry.allocate_entity_id();
        assert_ne!(a, b);
        assert!(a > 0 && b > 0);
    }

    #[test]
    fn join_exchanges_info_and_spawn() {
        let registry = PlayerRegistry::new();
        let (a, mut rx_a) = join(&registry, "Alice", 1);
        assert!(drain(&mut rx_a).is_empty());
        let (b, mut rx_b) = join(&registry, "Bob", 2);

        let to_alice = drain(&mut rx_a);
        assert_eq!(to_alice[0].id, play::SERVER_PLAYER_INFO_ID);
        assert_eq!(to_alice[1].id, play::SERVER_SPAWN_ENTITY_ID);
        assert_eq!(to_alice[1].payload[0] as i32, b);
        let to_bob = drain(&mut rx_b);
        assert_eq!(to_bob[0].id, play::SERVER_PLAYER_INFO_ID);
        assert_eq!(to_bob[1].id, play::SERVER_SPAWN_ENTITY_ID);
        assert_eq!(to_bob[1].payload[0] as i32, a);
        assert_eq!(registry.len(), 2);
    }

    #[test]
    fn duplicate_uuid_is_rejected() {
        let registry = PlayerRegistry::new();
        let _first = join(&registry, "Alice", 1);
        let result = registry.join(JoinInfo {
            entity_id: registry.allocate_entity_id(),
            uuid: Uuid::from_u128(1),
            username: "Alice".into(),
            properties: Vec::new(),
            game_mode: 0,
            x: 0.0,
            y: 0.0,
            z: 0.0,
            yaw: 0.0,
            pitch: 0.0,
        });
        assert!(matches!(result, Err(PlayersError::AlreadyOnline(_))));
    }

    #[test]
    fn movement_goes_to_others_only() {
        let registry = PlayerRegistry::new();
        let (a, mut rx_a) = join(&registry, "Alice", 1);
        let (_b, mut rx_b) = join(&registry, "Bob", 2);
        drain(&mut rx_a);
        drain(&mut rx_b);

        registry.update_transform(a, 1.0, 64.0, 0.0, 0.0, 0.0, true);
        assert!(drain(&mut rx_a).is_empty());
        let packets = drain(&mut rx_b);
        assert_eq!(packets.len(), 1);
        assert_eq!(packets[0].id, play::SERVER_REL_ENTITY_MOVE_ID);
        assert_eq!(
            packets[0].payload,
            play::encode_entity_position(a, 4096, 0, 0, true)
        );

        registry.update_transform(a, 1.0, 64.0, 0.0, 90.0, 0.0, true);
        let packets = drain(&mut rx_b);
        assert_eq!(packets[0].id, play::SERVER_ENTITY_LOOK_ID);
        assert_eq!(packets[1].id, play::SERVER_ENTITY_HEAD_ROTATION_ID);

        registry.update_transform(a, 100.0, 64.0, 0.0, 90.0, 0.0, true);
        let packets = drain(&mut rx_b);
        assert_eq!(packets[0].id, play::SERVER_SYNC_ENTITY_POSITION_ID);
    }

    #[test]
    fn leave_notifies_remaining_players() {
        let registry = PlayerRegistry::new();
        let (a, _rx_a) = join(&registry, "Alice", 1);
        let (_b, mut rx_b) = join(&registry, "Bob", 2);
        drain(&mut rx_b);
        assert!(registry.leave(a));
        assert!(!registry.leave(a));
        let packets = drain(&mut rx_b);
        assert_eq!(packets[0].id, play::SERVER_ENTITY_DESTROY_ID);
        assert_eq!(packets[1].id, play::SERVER_PLAYER_REMOVE_ID);
        assert_eq!(registry.list().len(), 1);
    }

    #[test]
    fn send_to_and_broadcast() {
        let registry = PlayerRegistry::new();
        let (a, mut rx_a) = join(&registry, "Alice", 1);
        let (_b, mut rx_b) = join(&registry, "Bob", 2);
        drain(&mut rx_a);
        drain(&mut rx_b);

        assert!(registry.send_to_name("bob", Packet::new(1, vec![9])));
        assert!(!registry.send_to_name("nobody", Packet::new(1, vec![9])));
        assert!(registry.send_to_uuid(Uuid::from_u128(1), Packet::new(2, vec![8])));
        assert_eq!(drain(&mut rx_b), vec![Packet::new(1, vec![9])]);
        assert_eq!(drain(&mut rx_a), vec![Packet::new(2, vec![8])]);

        registry.broadcast(Packet::new(3, vec![]), Some(a));
        assert!(drain(&mut rx_a).is_empty());
        assert_eq!(drain(&mut rx_b).len(), 1);

        registry.broadcast_system_message("hello");
        assert_eq!(drain(&mut rx_a)[0].id, play::SERVER_SYSTEM_CHAT_ID);
        assert_eq!(
            drain(&mut rx_b)[0].payload,
            play::encode_system_chat("hello", false)
        );
    }

    #[test]
    fn pose_is_broadcast_on_change_only() {
        let registry = PlayerRegistry::new();
        let (a, _rx_a) = join(&registry, "Alice", 1);
        let (_b, mut rx_b) = join(&registry, "Bob", 2);
        drain(&mut rx_b);
        registry.set_pose(a, true, false);
        registry.set_pose(a, true, false);
        assert_eq!(drain(&mut rx_b).len(), 1);
        // Late joiners see the current pose.
        let (_c, mut rx_c) = join(&registry, "Carol", 3);
        assert!(
            drain(&mut rx_c)
                .iter()
                .any(|packet| packet.id == play::SERVER_ENTITY_METADATA_ID)
        );
    }

    #[test]
    fn latency_update_broadcasts_player_info_and_persists_for_new_joiners() {
        let registry = PlayerRegistry::new();
        let (a, mut rx_a) = join(&registry, "Alice", 1);
        let (_b, mut rx_b) = join(&registry, "Bob", 2);
        drain(&mut rx_a);
        drain(&mut rx_b);

        registry.update_latency(a, 37);
        registry.update_latency(a, 37); // unchanged: no duplicate packet
        let to_a = drain(&mut rx_a);
        let to_b = drain(&mut rx_b);
        assert_eq!(to_a.len(), 1);
        assert_eq!(to_a, to_b);
        assert_eq!(to_a[0].id, play::SERVER_PLAYER_INFO_ID);
        assert_eq!(
            to_a[0].payload,
            play::encode_player_info_latency(Uuid::from_u128(1), 37)
        );

        let (_c, mut rx_c) = join(&registry, "Carol", 3);
        let to_c = drain(&mut rx_c);
        let alice_info = to_c
            .iter()
            .find(|p| {
                p.id == play::SERVER_PLAYER_INFO_ID
                    && p.payload.windows(16).any(|w| w == Uuid::from_u128(1).as_bytes())
            })
            .expect("Carol receives Alice's player info");
        assert_eq!(*alice_info.payload.last().unwrap(), 37);
    }

    #[test]
    fn broadcast_block_changes_batches_per_section_and_deduplicates() {
        let registry = PlayerRegistry::new();
        let (_a, mut rx_a) = join(&registry, "Alice", 1);
        drain(&mut rx_a);

        // Two distinct edits in section (0, 4, 0) (with a duplicate position overwritten)
        // plus one edit in section (1, 4, 0).
        registry.broadcast_block_changes(
            &[
                (1, 65, 2, 87),
                (1, 65, 2, 88),
                (2, 65, 2, 89),
                (20, 65, 2, 14),
            ],
            None,
        );
        let packets = drain(&mut rx_a);
        assert_eq!(packets.len(), 2);
        assert_eq!(packets[0].id, play::SERVER_MULTI_BLOCK_CHANGE_ID);
        assert_eq!(
            packets[0].payload,
            play::encode_multi_block_change(0, 4, 0, &[(1, 1, 2, 88), (2, 1, 2, 89)])
        );
        assert_eq!(packets[1].id, play::SERVER_BLOCK_CHANGE_ID);
        assert_eq!(packets[1].payload, play::encode_block_change(20, 65, 2, 14));
    }

    #[test]
    fn dimension_isolation_hides_players_movement_and_block_changes_across_dimensions() {
        let registry = PlayerRegistry::new();
        let (alice, mut rx_alice) = join(&registry, "Alice", 1);
        drain(&mut rx_alice);

        let bob = registry.allocate_entity_id();
        let mut rx_bob = registry
            .join_in(
                JoinInfo {
                    entity_id: bob,
                    uuid: Uuid::from_u128(2),
                    username: "Bob".to_owned(),
                    properties: Vec::new(),
                    game_mode: 0,
                    x: 0.0,
                    y: 64.0,
                    z: 0.0,
                    yaw: 0.0,
                    pitch: 0.0,
                },
                Dimension::Nether,
            )
            .unwrap();

        // Tab info is shared globally, but spawn packets are NOT sent across dimensions.
        let to_alice = drain(&mut rx_alice);
        assert!(to_alice.iter().any(|p| p.id == play::SERVER_PLAYER_INFO_ID));
        assert!(!to_alice.iter().any(|p| p.id == play::SERVER_SPAWN_ENTITY_ID));
        let to_bob = drain(&mut rx_bob);
        assert!(to_bob.iter().any(|p| p.id == play::SERVER_PLAYER_INFO_ID));
        assert!(!to_bob.iter().any(|p| p.id == play::SERVER_SPAWN_ENTITY_ID));

        // Movement and block updates in Overworld never reach Bob in Nether, and vice versa.
        registry.update_transform(alice, 2.0, 64.0, 0.0, 0.0, 0.0, true);
        registry.broadcast_block_change_in(Dimension::Overworld, 1, 65, 1, 14, None);
        assert!(drain(&mut rx_bob).is_empty());
        assert_eq!(drain(&mut rx_alice).len(), 1); // Alice receives Overworld block change

        registry.update_transform(bob, 2.0, 64.0, 0.0, 0.0, 0.0, true);
        registry.broadcast_block_change_in(Dimension::Nether, 1, 65, 1, 6796, None);
        assert!(drain(&mut rx_alice).is_empty());
        assert_eq!(drain(&mut rx_bob).len(), 1); // Bob receives Nether block change

        // When Alice switches to Nether, Alice and Bob spawn for each other.
        registry.set_dimension(alice, Dimension::Nether, 0.0, 64.0, 0.0, 0.0, 0.0);
        let to_bob = drain(&mut rx_bob);
        assert!(to_bob.iter().any(|p| p.id == play::SERVER_SPAWN_ENTITY_ID));
        let to_alice = drain(&mut rx_alice);
        assert!(to_alice.iter().any(|p| p.id == play::SERVER_SPAWN_ENTITY_ID));

        // Moving Alice back to Overworld destroys Alice's entity for Bob.
        registry.set_dimension(alice, Dimension::Overworld, 0.0, 64.0, 0.0, 0.0, 0.0);
        let to_bob = drain(&mut rx_bob);
        assert!(to_bob.iter().any(|p| p.id == play::SERVER_ENTITY_DESTROY_ID));
    }
}
