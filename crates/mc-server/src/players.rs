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
    collections::{BTreeMap, HashSet},
    net::IpAddr,
    sync::{
        Mutex, MutexGuard,
        atomic::{AtomicI32, Ordering},
    },
};

use mc_protocol::{login::ProfileProperty, play};
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

use crate::{
    game_state::GameMode,
    text::Text,
    world::{Dimension, WorldError},
};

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
pub type PlayerSaveWaiter = (String, oneshot::Receiver<Result<(), WorldError>>);

/// Displacement needed to clear the final cells of blocks moved by a piston.
/// Player/entity positions are bottom-center; touching a face is not overlap.
pub(crate) fn piston_displacement(
    pos: [f64; 3], half_width: f64, height: f64,
    destinations: &[(i32, i32, i32)], direction: (i32, i32, i32),
) -> Option<[f64; 3]> {
    let d = [direction.0, direction.1, direction.2];
    if d.iter().map(|v| v.abs()).sum::<i32>() != 1 { return None; }
    let axis = d.iter().position(|v| *v != 0)?;
    let lo = [pos[0] - half_width, pos[1], pos[2] - half_width];
    let hi = [pos[0] + half_width, pos[1] + height, pos[2] + half_width];
    let mut distance: f64 = 0.0;
    for &(x, y, z) in destinations {
        let cell = [x as f64, y as f64, z as f64];
        if !(0..3).all(|i| lo[i] < cell[i] + 1.0 - 1e-7 && hi[i] > cell[i] + 1e-7) { continue; }
        let needed = if d[axis] > 0 { cell[axis] + 1.0 - lo[axis] } else { hi[axis] - cell[axis] };
        distance = distance.max(needed);
    }
    if distance <= 0.0 { return None; }
    let mut delta = [0.0; 3];
    delta[axis] = distance.min(1.0) * f64::from(d[axis]);
    Some(delta)
}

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
    /// `/enchant`: add an enchantment to the held item.
    Enchant {
        id: u8,
        level: u8,
    },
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
    /// Set the player on fire for at least this many ticks (fire aspect, flame arrows, fireballs).
    Ignite { ticks: i32 },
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
    Save(oneshot::Sender<Result<(), WorldError>>),
}

#[derive(Debug, thiserror::Error)]
pub enum PlayersError {
    #[error("player {0} is already online")]
    AlreadyOnline(Uuid),
    #[error(transparent)]
    Codec(#[from] mc_protocol::codec::CodecError),
}

/// Default per-player view distance (in chunks) when none is specified explicitly.
pub const DEFAULT_VIEW_DISTANCE: u8 = 8;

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
    pub view_distance: u8,
}

impl PlayerSnapshot {
    pub fn chunk_pos(&self) -> (i32, i32) {
        (
            (self.x.floor() as i32).div_euclid(16),
            (self.z.floor() as i32).div_euclid(16),
        )
    }

    /// Returns whether this player's view distance square covers chunk `(chunk_x, chunk_z)`.
    pub fn covers_chunk(&self, chunk_x: i32, chunk_z: i32) -> bool {
        let (pcx, pcz) = self.chunk_pos();
        let radius = i32::from(self.view_distance);
        (chunk_x - pcx).abs() <= radius && (chunk_z - pcz).abs() <= radius
    }

    pub fn covers_block(&self, x: i32, z: i32) -> bool {
        self.covers_chunk(x.div_euclid(16), z.div_euclid(16))
    }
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
    /// Entity ids of other players currently spawned on this player's client.
    seeing: HashSet<i32>,
    sender: mpsc::UnboundedSender<Packet>,
    commands: mpsc::UnboundedSender<PlayerCommand>,
}

impl Entry {
    fn send(&self, id: i32, payload: Vec<u8>) {
        let _ = self.sender.send(Packet { id, payload });
    }
}

fn send_player_spawn_to(sender: &mpsc::UnboundedSender<Packet>, subject: &PlayerSnapshot) {
    let _ = sender.send(Packet::new(
        play::SERVER_SPAWN_ENTITY_ID,
        play::encode_spawn_player(
            subject.entity_id,
            subject.uuid,
            subject.x,
            subject.y,
            subject.z,
            subject.yaw,
            subject.pitch,
        ),
    ));
    let _ = sender.send(Packet::new(
        play::SERVER_ENTITY_HEAD_ROTATION_ID,
        play::encode_head_rotation(subject.entity_id, subject.yaw),
    ));
    let _ = sender.send(Packet::new(
        play::SERVER_ENTITY_METADATA_ID,
        skin_parts_metadata(subject.entity_id),
    ));
    if subject.sleeping.is_some() {
        let _ = sender.send(Packet::new(
            play::SERVER_ENTITY_METADATA_ID,
            sleeping_payload(
                subject.entity_id,
                subject.sleeping,
                subject.sneaking,
                subject.sprinting,
            ),
        ));
    } else if subject.sneaking
        || subject.sprinting
        || crate::vitals::player_extra_flags(subject.entity_id) != 0
    {
        let _ = sender.send(Packet::new(
            play::SERVER_ENTITY_METADATA_ID,
            pose_payload(subject.entity_id, subject.sneaking, subject.sprinting),
        ));
    }
}

/// Vanilla default: every skin layer shown (cape, jacket, sleeves, pants, hat).
pub const DEFAULT_SKIN_PARTS: u8 = 0x7f;
/// `Player` metadata index 16 (`player_mode_customisation`, byte serializer).
pub const META_PLAYER_SKIN_PARTS: u8 = 16;

fn skin_parts_map() -> &'static std::sync::Mutex<std::collections::HashMap<i32, u8>> {
    static MAP: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<i32, u8>>> =
        std::sync::OnceLock::new();
    MAP.get_or_init(Default::default)
}

/// Remembers the displayed skin layers a player's client reported.
pub fn set_skin_parts(entity_id: i32, parts: u8) {
    skin_parts_map().lock().unwrap().insert(entity_id, parts);
}

/// Set Entity Metadata payload carrying a player's displayed skin layers.
pub fn skin_parts_metadata(entity_id: i32) -> Vec<u8> {
    let parts = skin_parts_map()
        .lock()
        .unwrap()
        .get(&entity_id)
        .copied()
        .unwrap_or(DEFAULT_SKIN_PARTS);
    let mut writer = mc_protocol::codec::PacketWriter::new();
    writer.put_varint(entity_id);
    writer.put_u8(META_PLAYER_SKIN_PARTS);
    writer.put_varint(0); // byte serializer
    writer.put_u8(parts);
    writer.put_u8(0xff);
    writer.into_inner()
}

fn sleeping_payload(
    entity_id: i32,
    sleeping: Option<(i32, i32, i32)>,
    sneaking: bool,
    sprinting: bool,
) -> Vec<u8> {
    let mut payload = play::encode_entity_sleeping_metadata(entity_id, sleeping, sneaking, sprinting);
    crate::vitals::patch_flags(&mut payload, crate::vitals::player_extra_flags(entity_id));
    payload
}

/// Pose metadata (flags + pose) including the extra flag bits (invisible).
fn pose_payload(entity_id: i32, sneaking: bool, sprinting: bool) -> Vec<u8> {
    let mut payload = play::encode_entity_pose_metadata(entity_id, sneaking, sprinting);
    crate::vitals::patch_flags(&mut payload, crate::vitals::player_extra_flags(entity_id));
    payload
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

    fn broadcast_in_chunk(
        &self,
        dim: Dimension,
        chunk_x: i32,
        chunk_z: i32,
        packet: &Packet,
        except: Option<i32>,
    ) {
        for (id, entry) in &self.players {
            if entry.snapshot.dimension == dim
                && Some(*id) != except
                && entry.snapshot.covers_chunk(chunk_x, chunk_z)
            {
                let _ = entry.sender.send(packet.clone());
            }
        }
    }

    fn broadcast_to_viewers(&self, subject_id: i32, packet: &Packet, include_self: bool) {
        for (&id, entry) in &self.players {
            if (include_self && id == subject_id) || entry.seeing.contains(&subject_id) {
                let _ = entry.sender.send(packet.clone());
            }
        }
    }

    fn broadcast_raw_to_viewers(
        &self,
        subject_id: i32,
        id: i32,
        payload: Vec<u8>,
        include_self: bool,
    ) {
        self.broadcast_to_viewers(subject_id, &Packet { id, payload }, include_self);
    }

    /// Reconciles mutual player visibility between `entity_id` and every other online player.
    /// If `movement_packets` is non-empty, sends them to viewers who already saw `entity_id`
    /// and continue to see `entity_id`.
    fn sync_visibility_for(&mut self, entity_id: i32, movement_packets: &[Packet]) {
        let Some(subject_snap) = self.players.get(&entity_id).map(|e| e.snapshot.clone()) else {
            return;
        };
        let (scx, scz) = subject_snap.chunk_pos();
        let destroy_subject = play::encode_remove_entities(&[entity_id]);
        let other_ids: Vec<i32> = self
            .players
            .keys()
            .copied()
            .filter(|&id| id != entity_id)
            .collect();

        let mut to_spawn_for_self: Vec<PlayerSnapshot> = Vec::new();
        let mut to_destroy_for_self: Vec<i32> = Vec::new();

        for other_id in other_ids {
            let other_snap = self.players[&other_id].snapshot.clone();
            let (ocx, ocz) = other_snap.chunk_pos();
            let same_dim = other_snap.dimension == subject_snap.dimension;
            let other_should_see = same_dim && other_snap.covers_chunk(scx, scz);
            let self_should_see = same_dim && subject_snap.covers_chunk(ocx, ocz);

            let other = self.players.get_mut(&other_id).expect("other exists");
            let other_was_seeing = other.seeing.contains(&entity_id);
            if other_should_see {
                if other_was_seeing {
                    for pkt in movement_packets {
                        let _ = other.sender.send(pkt.clone());
                    }
                } else {
                    other.seeing.insert(entity_id);
                    send_player_spawn_to(&other.sender, &subject_snap);
                }
            } else if other_was_seeing {
                other.seeing.remove(&entity_id);
                other.send(play::SERVER_ENTITY_DESTROY_ID, destroy_subject.clone());
            }

            let subject = self.players.get_mut(&entity_id).expect("subject exists");
            let self_was_seeing = subject.seeing.contains(&other_id);
            if self_should_see && !self_was_seeing {
                subject.seeing.insert(other_id);
                to_spawn_for_self.push(other_snap);
            } else if !self_should_see && self_was_seeing {
                subject.seeing.remove(&other_id);
                to_destroy_for_self.push(other_id);
            }
        }

        if let Some(subject) = self.players.get(&entity_id) {
            if !to_destroy_for_self.is_empty() {
                subject.send(
                    play::SERVER_ENTITY_DESTROY_ID,
                    play::encode_remove_entities(&to_destroy_for_self),
                );
            }
            for other_snap in &to_spawn_for_self {
                send_player_spawn_to(&subject.sender, other_snap);
            }
        }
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

    /// Allocates `count` consecutive entity ids and returns the first one
    /// (multi-part entities like the ender dragon need `id + 1 ..= id + 8`).
    pub fn allocate_entity_id_block(&self, count: i32) -> i32 {
        loop {
            let first = self.next_entity_id.load(Ordering::Relaxed);
            let (start, next) = if first > i32::MAX - count - 1 { (1, 1 + count) } else { (first, first + count) };
            if self
                .next_entity_id
                .compare_exchange(first, next, Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
            {
                return start;
            }
        }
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
        self.join_with_view_distance_in(info, dimension, DEFAULT_VIEW_DISTANCE, ip)
    }

    pub fn join_with_view_distance_in(
        &self,
        info: JoinInfo,
        dimension: Dimension,
        view_distance: u8,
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
        let view_distance = view_distance.clamp(2, 32);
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
            view_distance,
        };
        let add = play::encode_player_info_add(
            info.uuid,
            &info.username,
            &info.properties,
            i32::from(info.game_mode),
            0,
        )?;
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
        }
        inner.players.insert(
            info.entity_id,
            Entry {
                sent: (info.x, info.y, info.z),
                snapshot,
                properties: info.properties,
                latency_ms: 0,
                ip,
                seeing: HashSet::new(),
                sender,
                commands,
            },
        );
        inner.sync_visibility_for(info.entity_id, &[]);
        Ok((receiver, command_rx))
    }

    /// Updates a player's effective view distance (in chunks) and reconciles
    /// player entity visibility accordingly.
    pub fn set_view_distance(&self, entity_id: i32, view_distance: u8) {
        let mut inner = self.lock();
        let view_distance = view_distance.clamp(2, 32);
        let Some(entry) = inner.players.get_mut(&entity_id) else {
            return;
        };
        if entry.snapshot.view_distance == view_distance {
            return;
        }
        entry.snapshot.view_distance = view_distance;
        inner.sync_visibility_for(entity_id, &[]);
    }

    /// Moves a player to another dimension, despawning them for players in the
    /// old dimension and exchanging entity spawns with players in range in the new dimension.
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
        let old_dim = {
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
            // The switching/respawning client cleared all entities on Respawn.
            entry.seeing.clear();
            old
        };
        if old_dim != new_dim {
            let destroy = play::encode_remove_entities(&[entity_id]);
            for (&other_id, entry) in inner.players.iter_mut() {
                if other_id != entity_id && entry.seeing.remove(&entity_id) {
                    entry.send(play::SERVER_ENTITY_DESTROY_ID, destroy.clone());
                }
            }
            inner.sync_visibility_for(entity_id, &[]);
        } else {
            let packets = vec![
                Packet::new(
                    play::SERVER_SYNC_ENTITY_POSITION_ID,
                    play::encode_entity_sync_position(entity_id, x, y, z, yaw, pitch, true),
                ),
                Packet::new(
                    play::SERVER_ENTITY_HEAD_ROTATION_ID,
                    play::encode_head_rotation(entity_id, yaw),
                ),
            ];
            inner.sync_visibility_for(entity_id, &packets);
        }
    }

    /// Unregisters a player and tells viewers to forget them.
    /// Returns false if the entity was not registered.
    pub fn leave(&self, entity_id: i32) -> bool {
        let mut inner = self.lock();
        let Some(entry) = inner.players.remove(&entity_id) else {
            return false;
        };
        let destroy = play::encode_remove_entities(&[entity_id]);
        for other in inner.players.values_mut() {
            if other.seeing.remove(&entity_id) {
                other.send(play::SERVER_ENTITY_DESTROY_ID, destroy.clone());
            }
        }
        inner.broadcast_raw(
            play::SERVER_PLAYER_REMOVE_ID,
            play::encode_player_info_remove(&[entry.snapshot.uuid]),
            None,
        );
        true
    }

    /// Records a new transform and sends the matching relative move / look /
    /// teleport packets to players whose view distance covers this player.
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
        if turned {
            packets.push(Packet::new(
                play::SERVER_ENTITY_HEAD_ROTATION_ID,
                play::encode_head_rotation(entity_id, yaw),
            ));
        }
        inner.sync_visibility_for(entity_id, &packets);
    }

    /// Moves a player to an absolute position for viewers in range in the same dimension.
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
        let packets = vec![
            Packet::new(
                play::SERVER_SYNC_ENTITY_POSITION_ID,
                play::encode_entity_sync_position(entity_id, x, y, z, yaw, pitch, on_ground),
            ),
            Packet::new(
                play::SERVER_ENTITY_HEAD_ROTATION_ID,
                play::encode_head_rotation(entity_id, yaw),
            ),
        ];
        inner.sync_visibility_for(entity_id, &packets);
    }

    /// Updates sneak/sprint state; broadcasts metadata only when it changed to viewers in range.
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
        inner.broadcast_raw_to_viewers(
            entity_id,
            play::SERVER_ENTITY_METADATA_ID,
            pose_payload(entity_id, sneaking, sprinting),
            false,
        );
    }

    /// Makes a player (in)visible (flag `0x20`) and broadcasts the flags to
    /// viewers and the player. Returns whether the state changed.
    pub fn set_invisible(&self, entity_id: i32, invisible: bool) -> bool {
        if !crate::vitals::set_player_invisible(entity_id, invisible) {
            return false;
        }
        let mut inner = self.lock();
        let Some(entry) = inner.players.get(&entity_id) else {
            return true;
        };
        let snap = &entry.snapshot;
        let payload = if snap.sleeping.is_some() {
            sleeping_payload(entity_id, snap.sleeping, snap.sneaking, snap.sprinting)
        } else {
            pose_payload(entity_id, snap.sneaking, snap.sprinting)
        };
        inner.broadcast_raw_to_viewers(entity_id, play::SERVER_ENTITY_METADATA_ID, payload, true);
        true
    }

    /// Updates a player's sleeping bed head position and broadcasts sleeping
    /// pose + `sleeping_pos` metadata to self and viewers in range.
    pub fn set_sleeping(&self, entity_id: i32, sleeping: Option<(i32, i32, i32)>) {
        let mut inner = self.lock();
        let Some(entry) = inner.players.get_mut(&entity_id) else {
            return;
        };
        if entry.snapshot.sleeping == sleeping {
            return;
        }
        entry.snapshot.sleeping = sleeping;
        let payload = sleeping_payload(
            entity_id,
            sleeping,
            entry.snapshot.sneaking,
            entry.snapshot.sprinting,
        );
        inner.broadcast_raw_to_viewers(entity_id, play::SERVER_ENTITY_METADATA_ID, payload, true);
    }

    /// Broadcasts an arm swing (`hand` 0 = main, 1 = off hand) to viewers in range.
    pub fn swing(&self, entity_id: i32, hand: i32) {
        let inner = self.lock();
        if !inner.players.contains_key(&entity_id) {
            return;
        }
        let animation = if hand == 0 { 0 } else { 3 };
        inner.broadcast_raw_to_viewers(
            entity_id,
            play::SERVER_ANIMATION_ID,
            play::encode_entity_animation(entity_id, animation),
            false,
        );
    }

    /// Broadcasts a Block Update packet to players in the Overworld whose view distance covers `(x, z)`.
    pub fn broadcast_block_change(&self, x: i32, y: i32, z: i32, state: u32, except: Option<i32>) {
        self.broadcast_block_change_in(Dimension::Overworld, x, y, z, state, except);
    }

    /// Broadcasts a Block Update packet to players in `dim` whose view distance covers `(x, z)`.
    pub fn broadcast_block_change_in(
        &self,
        dim: Dimension,
        x: i32,
        y: i32,
        z: i32,
        state: u32,
        except: Option<i32>,
    ) {
        self.broadcast_in_chunk(
            dim,
            x.div_euclid(16),
            z.div_euclid(16),
            Packet::new(
                play::SERVER_BLOCK_CHANGE_ID,
                play::encode_block_change(x, y, z, state),
            ),
            except,
        );
        self.broadcast_block_entity_data(dim, x, y, z, state);
    }

    /// Sends Block Entity Data for a freshly changed block that has a block
    /// entity (chest, bed, sign, spawner...) so clients render it without a
    /// chunk reload. Goes to everyone in view, including the acting player.
    fn broadcast_block_entity_data(&self, dim: Dimension, x: i32, y: i32, z: i32, state: u32) {
        let Some(type_id) = mc_protocol::block_entities::block_entity_type(state) else {
            return;
        };
        if !mc_protocol::block_entities::needs_update_packet(type_id) {
            return;
        }
        let entity = if matches!(dim, Dimension::Nether) { "minecraft:blaze" } else { "minecraft:zombie" };
        let nbt = mc_protocol::block_entities::default_nbt(type_id, entity);
        self.broadcast_in_chunk(
            dim,
            x.div_euclid(16),
            z.div_euclid(16),
            Packet::new(
                mc_protocol::block_entities::SERVER_BLOCK_ENTITY_DATA_ID,
                mc_protocol::block_entities::encode_block_entity_data(x, y, z, type_id, &nbt),
            ),
            None,
        );
    }

    /// Sends a sign's text (Block Entity Data with `nbt`) to everyone in view
    /// of its chunk, including the editing player.
    pub fn broadcast_sign_text(&self, dim: Dimension, x: i32, y: i32, z: i32, state: u32, nbt: &[u8]) {
        let Some(type_id) = mc_protocol::block_entities::block_entity_type(state) else {
            return;
        };
        self.broadcast_in_chunk(
            dim,
            x.div_euclid(16),
            z.div_euclid(16),
            Packet::new(
                mc_protocol::block_entities::SERVER_BLOCK_ENTITY_DATA_ID,
                mc_protocol::block_entities::encode_block_entity_data(x, y, z, type_id, nbt),
            ),
            None,
        );
    }

    /// Broadcasts a batch of block changes to players in the Overworld whose view distance covers each section.
    pub fn broadcast_block_changes(&self, changes: &[(i32, i32, i32, u32)], except: Option<i32>) {
        self.broadcast_block_changes_in(Dimension::Overworld, changes, except);
    }

    /// Broadcasts a batch of block changes to players in `dim` whose view distance
    /// covers each section, grouping multiple edits within the same 16x16x16 section
    /// into a single `multi_block_change` (`0x52`) packet.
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
                let with_entities: Vec<(i32, i32, i32, u32)> = entries
                    .iter()
                    .copied()
                    .filter(|e| {
                        mc_protocol::block_entities::block_entity_type(e.3)
                            .is_some_and(mc_protocol::block_entities::needs_update_packet)
                    })
                    .collect();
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
                self.broadcast_in_chunk(
                    dim,
                    sx,
                    sz,
                    Packet::new(
                        play::SERVER_MULTI_BLOCK_CHANGE_ID,
                        play::encode_multi_block_change(sx, sy, sz, &local),
                    ),
                    except,
                );
                for (x, y, z, state) in with_entities {
                    self.broadcast_block_entity_data(dim, x, y, z, state);
                }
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

    /// Sends a packet to every online player in `dim` whose view distance covers
    /// chunk `(chunk_x, chunk_z)`, excluding `except`.
    pub fn broadcast_in_chunk(
        &self,
        dim: Dimension,
        chunk_x: i32,
        chunk_z: i32,
        packet: Packet,
        except: Option<i32>,
    ) {
        self.lock()
            .broadcast_in_chunk(dim, chunk_x, chunk_z, &packet, except);
    }

    /// Sends a packet to every online player in `dim` whose view distance covers
    /// the chunk containing world position `(x, z)`, excluding `except`.
    pub fn broadcast_near(
        &self,
        dim: Dimension,
        x: f64,
        z: f64,
        packet: Packet,
        except: Option<i32>,
    ) {
        self.broadcast_in_chunk(
            dim,
            (x.floor() as i32).div_euclid(16),
            (z.floor() as i32).div_euclid(16),
            packet,
            except,
        );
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

    /// Requests an immediate save for each online player and retains a receiver
    /// even if that player's connection has already closed its command channel.
    pub fn request_save_all(&self) -> Vec<PlayerSaveWaiter> {
        let inner = self.lock();
        let mut waiters = Vec::with_capacity(inner.players.len());
        for entry in inner.players.values() {
            let (tx, rx) = oneshot::channel();
            let _ = entry.commands.send(PlayerCommand::Save(tx));
            waiters.push((entry.snapshot.username.clone(), rx));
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
    #[test]
    fn piston_displacement_uses_overlap_and_direction() {
        use super::piston_displacement;
        let cells = [(1, 5, 0)];
        let east = piston_displacement([1.5, 5.0, 0.5], 0.3, 1.8, &cells, (1, 0, 0)).unwrap();
        assert!((east[0] - 0.8).abs() < 1e-9);
        let west = piston_displacement([1.5, 5.0, 0.5], 0.3, 1.8, &cells, (-1, 0, 0)).unwrap();
        assert!((west[0] + 0.8).abs() < 1e-9);
        assert!(piston_displacement([2.3, 5.0, 0.5], 0.3, 1.8, &cells, (1, 0, 0)).is_none());
        assert!(piston_displacement([1.5, 6.0, 0.5], 0.3, 1.8, &cells, (0, 1, 0)).is_none());
        assert!(piston_displacement([1.5, 5.0, 0.5], 0.3, 1.8, &cells, (1, 1, 0)).is_none());
    }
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
    fn placing_a_block_entity_block_sends_block_entity_data_after_the_block_update() {
        let registry = PlayerRegistry::new();
        let (_a, mut rx_a) = join(&registry, "Alice", 1);
        drain(&mut rx_a);
        registry.broadcast_block_change(1, 65, 2, 3787, None); // chest
        let packets = drain(&mut rx_a);
        assert_eq!(packets.len(), 2);
        assert_eq!(packets[0].id, play::SERVER_BLOCK_CHANGE_ID);
        assert_eq!(packets[1].id, mc_protocol::block_entities::SERVER_BLOCK_ENTITY_DATA_ID);
        assert_eq!(
            packets[1].payload,
            mc_protocol::block_entities::encode_block_entity_data(1, 65, 2, 1, &[10, 0])
        );
        // A plain block and a furnace (no rendered state) get no extra packet.
        registry.broadcast_block_change(1, 65, 2, 1, None);
        registry.broadcast_block_change(1, 65, 2, 5127, None);
        assert_eq!(drain(&mut rx_a).len(), 2);
        // Batched changes also follow with the block entity packet.
        registry.broadcast_block_changes(&[(1, 65, 2, 3787), (2, 65, 2, 1)], None);
        let packets = drain(&mut rx_a);
        assert_eq!(packets.len(), 2);
        assert_eq!(packets[0].id, play::SERVER_MULTI_BLOCK_CHANGE_ID);
        assert_eq!(packets[1].id, mc_protocol::block_entities::SERVER_BLOCK_ENTITY_DATA_ID);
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

    #[test]
    fn view_distance_filters_block_changes_player_visibility_and_broadcast_near() {
        let registry = PlayerRegistry::new();
        let join_at = |name: &str, uuid: u128, x: f64, vd: u8| {
            let id = registry.allocate_entity_id();
            let (rx, _cmd) = registry
                .join_with_view_distance_in(
                    JoinInfo {
                        entity_id: id,
                        uuid: Uuid::from_u128(uuid),
                        username: name.into(),
                        properties: Vec::new(),
                        game_mode: 0,
                        x,
                        y: 65.0,
                        z: 8.0,
                        yaw: 0.0,
                        pitch: 0.0,
                    },
                    Dimension::Overworld,
                    vd,
                    None,
                )
                .unwrap();
            (id, rx)
        };

        let (alice, mut rx_alice) = join_at("Alice", 1, 8.0, 2); // chunk (0, 0), covers -2..=2
        let (_bob, mut rx_bob) = join_at("Bob", 2, 24.0, 2); // chunk (1, 0), covers -1..=3
        // Alice and Bob spawn for each other on join.
        assert!(drain(&mut rx_alice).iter().any(|p| p.id == play::SERVER_SPAWN_ENTITY_ID));
        assert!(drain(&mut rx_bob).iter().any(|p| p.id == play::SERVER_SPAWN_ENTITY_ID));

        let (carol, mut rx_carol) = join_at("Carol", 3, 168.0, 2); // chunk (10, 0), out of range
        let to_alice = drain(&mut rx_alice);
        let to_carol = drain(&mut rx_carol);
        drain(&mut rx_bob);
        // Tab list info is still global, but spawn entity is filtered by view distance.
        assert!(to_alice.iter().any(|p| p.id == play::SERVER_PLAYER_INFO_ID));
        assert!(!to_alice.iter().any(|p| p.id == play::SERVER_SPAWN_ENTITY_ID));
        assert!(to_carol.iter().any(|p| p.id == play::SERVER_PLAYER_INFO_ID));
        assert!(!to_carol.iter().any(|p| p.id == play::SERVER_SPAWN_ENTITY_ID));

        // Block changes in chunk (1, 0) reach Alice and Bob, NOT Carol.
        registry.broadcast_block_change_in(Dimension::Overworld, 20, 65, 8, 14, None);
        registry.broadcast_block_changes_in(
            Dimension::Overworld,
            &[(20, 66, 8, 14), (21, 66, 8, 14)],
            None,
        );
        assert_eq!(drain(&mut rx_alice).len(), 2);
        assert_eq!(drain(&mut rx_bob).len(), 2);
        assert!(drain(&mut rx_carol).is_empty());

        // Block changes in chunk (10, 0) reach ONLY Carol.
        registry.broadcast_block_change_in(Dimension::Overworld, 165, 65, 8, 14, None);
        assert!(drain(&mut rx_alice).is_empty());
        assert!(drain(&mut rx_bob).is_empty());
        assert_eq!(drain(&mut rx_carol).len(), 1);

        // Player movement, swing, pose, and broadcast_near only reach viewers in range.
        registry.update_transform(alice, 9.0, 65.0, 8.0, 10.0, 0.0, true);
        registry.swing(alice, 0);
        registry.set_pose(alice, true, false);
        registry.broadcast_near(Dimension::Overworld, 9.0, 8.0, Packet::new(99, vec![1]), None);
        assert!(!drain(&mut rx_bob).is_empty());
        assert!(drain(&mut rx_carol).is_empty());
        drain(&mut rx_alice);

        // When Carol moves into chunk (2, 0), Alice and Carol spawn for each other.
        registry.update_transform(carol, 36.0, 65.0, 8.0, 0.0, 0.0, true);
        assert!(drain(&mut rx_alice).iter().any(|p| p.id == play::SERVER_SPAWN_ENTITY_ID));
        assert!(drain(&mut rx_carol).iter().any(|p| p.id == play::SERVER_SPAWN_ENTITY_ID));
        drain(&mut rx_bob);

        // When Carol moves back out to chunk (5, 0), Alice and Carol destroy each other.
        registry.update_transform(carol, 84.0, 65.0, 8.0, 0.0, 0.0, true);
        assert!(drain(&mut rx_alice).iter().any(|p| p.id == play::SERVER_ENTITY_DESTROY_ID));
        assert!(drain(&mut rx_carol).iter().any(|p| p.id == play::SERVER_ENTITY_DESTROY_ID));

        // Expanding Alice's view distance from 2 to 6 brings Carol back into Alice's view.
        registry.set_view_distance(alice, 6);
        assert!(drain(&mut rx_alice).iter().any(|p| p.id == play::SERVER_SPAWN_ENTITY_ID));
        // Block change in chunk (5, 0) now reaches Alice too.
        registry.broadcast_block_change_in(Dimension::Overworld, 84, 65, 8, 14, None);
        assert_eq!(drain(&mut rx_alice).len(), 1);
    }
}
