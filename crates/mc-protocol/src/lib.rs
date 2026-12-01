pub mod block_entities;
pub mod bossbar;
pub mod chunk;
pub mod codec;
pub mod configuration;
pub mod handshake;
pub mod login;
pub mod registries;
pub mod slot;
pub mod play;
pub mod transport;
pub mod version;

pub const DEFAULT_MAX_PACKET_SIZE: usize = 2 * 1024 * 1024;
pub const MAX_STRING_CHARS: usize = 32_767;
