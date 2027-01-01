use std::{
    collections::BTreeMap,
    fs,
    net::SocketAddr,
    path::{Path, PathBuf},
    time::Duration,
};

use serde::Deserialize;
use thiserror::Error;

use crate::game_state::{Difficulty, GameMode, GameRules};

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub network: NetworkConfig,
    pub status: StatusConfig,
    pub login: LoginConfig,
    pub play: PlayConfig,
    pub world: WorldConfig,
    pub game: GameConfig,
    pub chat: ChatConfig,
    pub admin: AdminConfig,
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
pub struct GameConfig {
    /// Game mode for players joining for the first time.
    pub default_game_mode: GameMode,
    /// Applied at every start unless the stored difficulty is locked.
    pub difficulty: Difficulty,
    pub hardcore: bool,
    /// Seed for a new world. Zero keeps the terrain used by older versions.
    pub seed: i64,
    /// Inclusive square radius around Overworld spawn. Zero or no operators disables it.
    pub spawn_protection: u32,
    /// Whether players can damage each other.
    pub pvp: bool,
    /// Initial game rules, applied only when a world has no level.json yet.
    pub gamerules: BTreeMap<String, toml::Value>,
}

impl Default for GameConfig {
    fn default() -> Self {
        Self {
            default_game_mode: GameMode::Survival,
            difficulty: Difficulty::Normal,
            hardcore: false,
            seed: 0,
            spawn_protection: 16,
            pvp: true,
            gamerules: BTreeMap::new(),
        }
    }
}

impl GameConfig {
    /// Configured game rules as `(name, text value)` pairs.
    pub fn gamerule_strings(&self) -> Vec<(String, String)> {
        self.gamerules
            .iter()
            .map(|(name, value)| {
                let text = match value {
                    toml::Value::String(text) => text.clone(),
                    other => other.to_string(),
                };
                (name.clone(), text)
            })
            .collect()
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ChatConfig {
    pub tab_header: String,
    pub tab_footer: String,
}

impl Default for ChatConfig {
    fn default() -> Self {
        Self {
            tab_header: "RustMC".to_owned(),
            tab_footer: "Minecraft 1.21.11".to_owned(),
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AdminConfig {
    pub whitelist: bool,
    pub op_permission_level: u8,
}

impl Default for AdminConfig {
    fn default() -> Self {
        Self {
            whitelist: false,
            op_permission_level: 4,
        }
    }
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
        if self.chat.tab_header.chars().count() > 32_000
            || self.chat.tab_footer.chars().count() > 32_000
        {
            return Err(ConfigError::Invalid(
                "chat tab_header and tab_footer must not exceed 32000 characters",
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
        let mut rules = GameRules::default();
        for (name, value) in self.game.gamerule_strings() {
            rules
                .set(&name, &value)
                .map_err(|error| ConfigError::InvalidRule(error.to_string()))?;
        }
        if self.admin.op_permission_level > 4 {
            return Err(ConfigError::Invalid(
                "admin.op_permission_level must be between 0 and 4",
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
    #[error("invalid game rule in [game.gamerules]: {0}")]
    InvalidRule(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_valid() {
        Config::default().validate().unwrap();
    }

    #[test]
    fn game_section_defaults_when_missing() {
        let config: Config = toml::from_str("[network]
max_connections = 5
").unwrap();
        assert_eq!(config.game.default_game_mode, GameMode::Survival);
        assert_eq!(config.game.difficulty, Difficulty::Normal);
        assert!(!config.game.hardcore);
        assert_eq!(config.game.seed, 0);
        assert_eq!(config.game.spawn_protection, 16);
        assert!(config.game.gamerules.is_empty());
        config.validate().unwrap();
    }

    #[test]
    fn game_section_parses_and_validates_rules() {
        let config: Config = toml::from_str(
            "[game]
default_game_mode = \"creative\"
difficulty = \"hard\"
hardcore = true
seed = -42
spawn_protection = 0
[game.gamerules]
keepInventory = true
spawnRadius = 3
",
        )
        .unwrap();
        assert_eq!(config.game.default_game_mode, GameMode::Creative);
        assert_eq!(config.game.difficulty, Difficulty::Hard);
        assert_eq!(config.game.seed, -42);
        config.validate().unwrap();

        let bad: Config =
            toml::from_str("[game.gamerules]
keepInventory = 3
").unwrap();
        assert!(matches!(bad.validate(), Err(ConfigError::InvalidRule(_))));
    }

    #[test]
    fn rejects_zero_connection_limit() {
        let mut config = Config::default();
        config.network.max_connections = 0;
        assert!(matches!(config.validate(), Err(ConfigError::Invalid(_))));
    }

    #[test]
    fn chat_section_parses_and_defaults() {
        let default_cfg: Config = toml::from_str("").unwrap();
        assert_eq!(default_cfg.chat.tab_header, "RustMC");
        assert_eq!(default_cfg.chat.tab_footer, "Minecraft 1.21.11");

        let custom: Config = toml::from_str(
            "[chat]\ntab_header = \"Welcome\"\ntab_footer = \"Have fun\"\n",
        )
        .unwrap();
        assert_eq!(custom.chat.tab_header, "Welcome");
        assert_eq!(custom.chat.tab_footer, "Have fun");
        custom.validate().unwrap();
    }

    #[test]
    fn admin_section_parses_and_validates() {
        let default_cfg: Config = toml::from_str("").unwrap();
        assert!(!default_cfg.admin.whitelist);
        assert_eq!(default_cfg.admin.op_permission_level, 4);

        let custom: Config =
            toml::from_str("[admin]\nwhitelist = true\nop_permission_level = 3\n").unwrap();
        assert!(custom.admin.whitelist);
        assert_eq!(custom.admin.op_permission_level, 3);
        custom.validate().unwrap();

        let bad: Config = toml::from_str("[admin]\nop_permission_level = 5\n").unwrap();
        assert!(matches!(bad.validate(), Err(ConfigError::Invalid(_))));
    }
}
