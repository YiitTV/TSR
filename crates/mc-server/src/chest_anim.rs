//! Chest lid animation: Block Action (`0x07`, action 1, param = viewer count)
//! sent to everyone in view when chest windows open and close.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use mc_protocol::block_entities::{SERVER_BLOCK_ACTION_ID, encode_block_action};

use crate::players::PlayerRegistry;
use crate::world::Dimension;

type Key = (Dimension, i32, i32, i32);

fn viewers() -> &'static Mutex<HashMap<Key, u8>> {
    static VIEWERS: OnceLock<Mutex<HashMap<Key, u8>>> = OnceLock::new();
    VIEWERS.get_or_init(Default::default)
}

/// Adjusts the viewer count of the chest at `pos` and returns the new count.
fn adjust(dim: Dimension, pos: (i32, i32, i32), opened: bool) -> u8 {
    let mut map = viewers().lock().unwrap_or_else(|e| e.into_inner());
    let key = (dim, pos.0, pos.1, pos.2);
    let count = map.entry(key).or_insert(0);
    *count = if opened { count.saturating_add(1) } else { count.saturating_sub(1) };
    let result = *count;
    if result == 0 {
        map.remove(&key);
    }
    result
}

/// Packet payload for a chest viewer-count change.
pub fn action_payload(pos: (i32, i32, i32), count: u8, block_id: i32) -> Vec<u8> {
    encode_block_action(pos.0, pos.1, pos.2, 1, count, block_id)
}

/// Applies queued open/close events (`(pos, opened)`) and broadcasts the new lid state.
pub fn flush(players: &PlayerRegistry, dim: Dimension, events: Vec<((i32, i32, i32), bool)>, state_of: impl Fn((i32, i32, i32)) -> u32) {
    for (pos, opened) in events {
        let count = adjust(dim, pos, opened);
        let Some(block_id) = crate::blocks::registry_id(state_of(pos)) else {
            continue;
        };
        players.broadcast_in_chunk(
            dim,
            pos.0.div_euclid(16),
            pos.2.div_euclid(16),
            crate::players::Packet::new(SERVER_BLOCK_ACTION_ID, action_payload(pos, count, block_id)),
            None,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewer_counts_track_opens_and_closes() {
        let pos = (900_001, 64, 5);
        assert_eq!(adjust(Dimension::Overworld, pos, true), 1);
        assert_eq!(adjust(Dimension::Overworld, pos, true), 2);
        assert_eq!(adjust(Dimension::Overworld, pos, false), 1);
        assert_eq!(adjust(Dimension::Overworld, pos, false), 0);
        assert_eq!(adjust(Dimension::Overworld, pos, false), 0);
    }

    #[test]
    fn action_payload_layout() {
        let payload = action_payload((1, 2, 3), 1, crate::blocks::registry_id(3787).unwrap());
        assert_eq!(payload.len(), 8 + 1 + 1 + 2);
        assert_eq!(&payload[8..10], &[1, 1]);
        assert_eq!(crate::blocks::registry_id(3787), Some(200));
    }
}
