use std::{
    fs,
    net::SocketAddr,
    path::{Path, PathBuf},
    time::Duration,
};

use serde::Deserialize;
use thiserror::Error;

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub network: NetworkConfig,
    pub status: StatusConfig,
    pub login: LoginConfig,
    pub play: PlayConfig,
    pub world: WorldConfig,
    pub logging: LoggingConfig,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NetworkConfig {
    pub bind: SocketAddr,
    pub max_connections: usize,
    pub max_packet_size: usize,
    pub status_timeout_seconds: u64,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StatusConfig {
    pub motd: String,
    pub max_players: u32,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LoginConfig {
    pub online_mode: bool,
    pub compression_threshold: usize,
    pub prevent_proxy_connections: bool,
    pub max_attempts_per_minute: u32,
    pub login_timeout_seconds: u64,
    pub authentication_timeout_seconds: u64,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct PlayConfig {
    pub view_distance: u8,
    pub simulation_distance: u8,
    pub keep_alive_interval_seconds: u64,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WorldConfig {
    pub path: PathBuf,
    pub spawn_x: f64,
    pub spawn_y: f64,
    pub spawn_z: f64,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LoggingConfig {
    pub level: String,
}

impl Default for NetworkConfig {
    fn default() -> Self {
        Self {
            bind: "127.0.0.1:25565"
                .parse()
                .expect("valid default bind address"),
            max_connections: 1024,
            max_packet_size: mc_protocol::DEFAULT_MAX_PACKET_SIZE,
            status_timeout_seconds: 10,
        }
    }
}

impl Default for StatusConfig {
    fn default() -> Self {
        Self {
            motd: "RustMC - Minecraft 1.21.11".to_owned(),
            max_players: 100,
        }
    }
}

impl Default for LoginConfig {
    fn default() -> Self {
        Self {
            online_mode: true,
            compression_threshold: 256,
            prevent_proxy_connections: false,
            max_attempts_per_minute: 12,
            login_timeout_seconds: 30,
            authentication_timeout_seconds: 10,
        }
    }
}

impl Default for PlayConfig {
    fn default() -> Self {
        Self {
            view_distance: 8,
            simulation_distance: 8,
            keep_alive_interval_seconds: 10,
        }
    }
}

impl Default for WorldConfig {
    fn default() -> Self {
        Self {
            path: PathBuf::from("world"),
            spawn_x: 0.5,
            spawn_y: 65.0,
            spawn_z: 0.5,
        }
    }
}

impl Default for LoggingConfig {
    fn default() -> Self {
        Self {
            level: "info".to_owned(),
        }
    }
}

impl Config {
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let source = fs::read_to_string(path)?;
        let config: Self = toml::from_str(&source)?;
        config.validate()?;
        Ok(config)
    }

    pub fn login_timeout(&self) -> Duration {
        Duration::from_secs(self.login.login_timeout_seconds)
    }

    pub fn status_timeout(&self) -> Duration {
        Duration::from_secs(self.network.status_timeout_seconds)
    }

    fn validate(&self) -> Result<(), ConfigError> {
        if self.network.max_connections == 0 {
            return Err(ConfigError::Invalid(
                "network.max_connections must be greater than zero",
            ));
        }
        if !(1024..=64 * 1024 * 1024).contains(&self.network.max_packet_size) {
            return Err(ConfigError::Invalid(
                "network.max_packet_size must be between 1024 and 67108864",
            ));
        }
        if self.network.status_timeout_seconds == 0 {
            return Err(ConfigError::Invalid(
                "network.status_timeout_seconds must be greater than zero",
            ));
        }
        if self.status.max_players > i32::MAX as u32 {
            return Err(ConfigError::Invalid(
                "status.max_players exceeds the protocol limit",
            ));
        }
        if self.status.motd.chars().count() > 32_000 {
            return Err(ConfigError::Invalid(
                "status.motd must not exceed 32000 characters",
            ));
        }
        if self.login.compression_threshold > self.network.max_packet_size {
            return Err(ConfigError::Invalid(
                "login.compression_threshold must not exceed network.max_packet_size",
            ));
        }
        if self.login.login_timeout_seconds == 0
            || self.login.authentication_timeout_seconds == 0
            || self.login.max_attempts_per_minute == 0
        {
            return Err(ConfigError::Invalid(
                "login timeouts and rate limit must be greater than zero",
            ));
        }
        if !(2..=32).contains(&self.play.view_distance)
            || !(2..=32).contains(&self.play.simulation_distance)
            || self.play.keep_alive_interval_seconds == 0
        {
            return Err(ConfigError::Invalid(
                "play distances must be between 2 and 32 and keep-alive interval must be positive",
            ));
        }
        if !self.world.spawn_x.is_finite()
            || !self.world.spawn_y.is_finite()
            || !self.world.spawn_z.is_finite()
            || self.world.spawn_x.abs() > 30_000_000.0
            || self.world.spawn_z.abs() > 30_000_000.0
            || !(-64.0..=320.0).contains(&self.world.spawn_y)
        {
            return Err(ConfigError::Invalid(
                "world spawn is outside the supported bounds",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("could not read configuration: {0}")]
    Io(#[from] std::io::Error),
    #[error("could not parse configuration: {0}")]
    Parse(#[from] toml::de::Error),
    #[error("invalid configuration: {0}")]
    Invalid(&'static str),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_valid() {
        Config::default().validate().unwrap();
    }

    #[test]
    fn rejects_zero_connection_limit() {
        let mut config = Config::default();
        config.network.max_connections = 0;
        assert!(matches!(config.validate(), Err(ConfigError::Invalid(_))));
    }
}
