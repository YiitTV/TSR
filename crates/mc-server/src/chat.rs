#![allow(dead_code)] // public API consumed by connection and upcoming commands modules

//! Unsigned chat broadcasting, private messaging, validation, spam limiting,
//! and formatted join/leave/death/tab-list helpers.
//!
//! Chat messages are broadcast as clientbound System Chat (`0x77`) with a
//! `chat.type.text` translation component (`<%s> %s`) rather than Disguised
//! Chat (`0x21`) because the configuration phase does not send
//! `minecraft:chat_type` registry entries.

use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

use mc_protocol::play;
use tracing::info;

use crate::{
    players::{Packet, PlayerRegistry},
    text::{Color, Text},
};

pub const DEFAULT_SPAM_MAX_MESSAGES: usize = 10;
pub const DEFAULT_SPAM_WINDOW: Duration = Duration::from_secs(5);

/// Returns whether a single character is allowed in player chat messages.
/// Matches vanilla's `StringUtil.isAllowedChatCharacter` (forbids `§`, ASCII
/// control chars `< 0x20`, DEL `0x7f`) and also rejects Unicode control chars.
pub fn is_allowed_chat_char(c: char) -> bool {
    c != '\u{00a7}' && c >= ' ' && c != '\u{007f}' && !c.is_control()
}

/// Returns `true` if `message` contains any illegal chat character.
pub fn has_illegal_characters(message: &str) -> bool {
    message.chars().any(|c| !is_allowed_chat_char(c))
}

/// Sliding-window per-connection chat rate limiter.
#[derive(Clone, Debug)]
pub struct SpamLimiter {
    max_messages: usize,
    window: Duration,
    timestamps: VecDeque<Instant>,
}

impl Default for SpamLimiter {
    fn default() -> Self {
        Self::new(DEFAULT_SPAM_MAX_MESSAGES, DEFAULT_SPAM_WINDOW)
    }
}

impl SpamLimiter {
    pub fn new(max_messages: usize, window: Duration) -> Self {
        Self {
            max_messages,
            window,
            timestamps: VecDeque::with_capacity(max_messages.saturating_add(1)),
        }
    }

    /// Records a message at `now`. Returns `true` if allowed, `false` if the
    /// rate limit was exceeded (strictly more than `max_messages` within
    /// `window`).
    pub fn check(&mut self, now: Instant) -> bool {
        while let Some(&oldest) = self.timestamps.front() {
            if now.saturating_duration_since(oldest) >= self.window {
                self.timestamps.pop_front();
            } else {
                break;
            }
        }
        if self.timestamps.len() >= self.max_messages {
            return false;
        }
        self.timestamps.push_back(now);
        true
    }

    pub fn check_now(&mut self) -> bool {
        self.check(Instant::now())
    }
}

/// Builds a System Chat (`0x77`) packet from a [`Text`] component.
pub fn system_chat_packet(component: &Text, action_bar: bool) -> Packet {
    Packet::new(
        play::SERVER_SYSTEM_CHAT_ID,
        play::encode_system_chat_nbt(&component.to_nbt(), action_bar),
    )
}

/// Builds a Play Disconnect (`0x20`) packet from a [`Text`] component.
pub fn disconnect_packet(reason: &Text) -> Packet {
    Packet::new(
        play::SERVER_DISCONNECT_ID,
        play::encode_disconnect_nbt(&reason.to_nbt()),
    )
}

/// Builds a Set Tab List Header And Footer (`0x78`) packet.
pub fn tab_list_packet(header: &str, footer: &str) -> Packet {
    Packet::new(
        play::SERVER_TAB_LIST_ID,
        play::encode_tab_list_header_footer(
            &Text::plain(header).to_nbt(),
            &Text::plain(footer).to_nbt(),
        ),
    )
}

/// Builds a Server Data (`0x54`) packet carrying the MOTD as a text component.
pub fn server_data_packet(motd: &str) -> Result<Packet, mc_protocol::codec::CodecError> {
    let payload = play::encode_server_data(&Text::plain(motd).to_nbt(), None)?;
    Ok(Packet::new(play::SERVER_SERVER_DATA_ID, payload))
}

/// Broadcasts a formatted [`Text`] component to every online player.
pub fn broadcast_component(players: &PlayerRegistry, component: &Text) {
    players.broadcast(system_chat_packet(component, false), None);
}

/// Sends a formatted [`Text`] component to a single player by entity id.
pub fn send_component(players: &PlayerRegistry, entity_id: i32, component: &Text) -> bool {
    players.send_to_entity(entity_id, system_chat_packet(component, false))
}

/// Logs and broadcasts a player chat message to everyone online as unsigned
/// System Chat using the vanilla `chat.type.text` translation (`<%s> %s`).
pub fn broadcast_chat(players: &PlayerRegistry, sender_name: &str, message: &str) {
    info!(sender = sender_name, "<{sender_name}> {message}");
    let component = Text::translate(
        "chat.type.text",
        vec![Text::plain(sender_name), Text::plain(message)],
    );
    broadcast_component(players, &component);
}

/// Sends a private message (`/msg`) from `from` to `to` (case-insensitive).
/// Returns `true` if the recipient is online and received the message.
pub fn send_private(players: &PlayerRegistry, from: &str, to: &str, message: &str) -> bool {
    let Some(target) = players.find_by_name(to) else {
        return false;
    };
    let incoming = Text::translate(
        "commands.message.display.incoming",
        vec![Text::plain(from), Text::plain(message)],
    )
    .color(Color::Gray)
    .italic(true);
    if !send_component(players, target.entity_id, &incoming) {
        return false;
    }
    let outgoing = Text::translate(
        "commands.message.display.outgoing",
        vec![Text::plain(&target.username), Text::plain(message)],
    )
    .color(Color::Gray)
    .italic(true);
    let _ = players.send_to_name(from, system_chat_packet(&outgoing, false));
    info!(from, to = %target.username, "[{from} -> {}] {message}", target.username);
    true
}

/// Broadcasts the yellow vanilla join message (`multiplayer.player.joined`).
pub fn broadcast_join(players: &PlayerRegistry, username: &str) {
    let component = Text::translate("multiplayer.player.joined", vec![Text::plain(username)])
        .color(Color::Yellow);
    broadcast_component(players, &component);
}

/// Broadcasts the yellow vanilla leave message (`multiplayer.player.left`).
pub fn broadcast_leave(players: &PlayerRegistry, username: &str) {
    let component = Text::translate("multiplayer.player.left", vec![Text::plain(username)])
        .color(Color::Yellow);
    broadcast_component(players, &component);
}

/// Builds a translatable death message component.
pub fn death_component(username: &str, translation_key: &str) -> Text {
    Text::translate(translation_key, vec![Text::plain(username)])
}

/// Disconnect reason for illegal chat characters.
pub fn illegal_characters_reason() -> Text {
    Text::translate("multiplayer.disconnect.illegal_characters", vec![])
}

/// Disconnect reason for chat spam.
pub fn spam_reason() -> Text {
    Text::translate("disconnect.spam", vec![])
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::*;
    use crate::players::{JoinInfo, PacketReceiver};

    fn join(registry: &PlayerRegistry, name: &str, uuid: u128) -> (i32, PacketReceiver) {
        let entity_id = registry.allocate_entity_id();
        let rx = registry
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
        (entity_id, rx)
    }

    fn drain(rx: &mut PacketReceiver) -> Vec<Packet> {
        let mut out = Vec::new();
        while let Ok(packet) = rx.try_recv() {
            out.push(packet);
        }
        out
    }

    #[test]
    fn detects_illegal_chat_characters() {
        assert!(!has_illegal_characters(
            "Hello, world! 123 :) Merhaba dünya"
        ));
        assert!(has_illegal_characters("bad §c color code"));
        assert!(has_illegal_characters("null\0byte"));
        assert!(has_illegal_characters("new\nline"));
        assert!(has_illegal_characters("carriage\rreturn"));
        assert!(has_illegal_characters("tab\tchar"));
        assert!(has_illegal_characters("del\u{007f}char"));
        assert!(has_illegal_characters("c1\u{0085}control"));
    }

    #[test]
    fn spam_limiter_allows_up_to_limit_and_recovers_after_window() {
        let mut limiter = SpamLimiter::new(10, Duration::from_secs(5));
        let start = Instant::now();
        for i in 0..10 {
            assert!(limiter.check(start + Duration::from_millis(i * 100)));
        }
        // 11th message within 5 seconds is rejected.
        assert!(!limiter.check(start + Duration::from_secs(4)));
        // Once the first message expires at +5s, one slot opens up.
        assert!(limiter.check(start + Duration::from_secs(5)));
        // Another message immediately hits the limit again.
        assert!(!limiter.check(start + Duration::from_secs(5)));
    }

    #[test]
    fn broadcasts_chat_and_private_messages() {
        let registry = PlayerRegistry::new();
        let (_a, mut rx_a) = join(&registry, "Alice", 1);
        let (_b, mut rx_b) = join(&registry, "Bob", 2);
        drain(&mut rx_a);
        drain(&mut rx_b);

        broadcast_chat(&registry, "Alice", "hello!");
        let a_pkts = drain(&mut rx_a);
        let b_pkts = drain(&mut rx_b);
        assert_eq!(a_pkts.len(), 1);
        assert_eq!(a_pkts, b_pkts);
        assert_eq!(a_pkts[0].id, play::SERVER_SYSTEM_CHAT_ID);
        assert!(
            a_pkts[0]
                .payload
                .windows(b"chat.type.text".len())
                .any(|w| w == b"chat.type.text")
        );

        assert!(!send_private(&registry, "Alice", "Nobody", "hi"));
        assert!(send_private(&registry, "Alice", "bob", "secret"));
        let a_pm = drain(&mut rx_a);
        let b_pm = drain(&mut rx_b);
        assert_eq!(a_pm.len(), 1);
        assert_eq!(b_pm.len(), 1);
        assert!(
            a_pm[0]
                .payload
                .windows(b"commands.message.display.outgoing".len())
                .any(|w| w == b"commands.message.display.outgoing")
        );
        assert!(
            b_pm[0]
                .payload
                .windows(b"commands.message.display.incoming".len())
                .any(|w| w == b"commands.message.display.incoming")
        );
    }
}
