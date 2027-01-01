#![allow(dead_code)] // public API consumed by the upcoming commands module
//! Server-wide world state: time, weather, difficulty and game rules.
//!
//! One [`GameState`] is shared (via `Arc`) by every connection. A single tick
//! task ([`GameState::spawn_tick_task_until`]) advances it at 20 TPS. Connections
//! call [`GameState::subscribe`] to learn about explicit changes (set time,
//! weather toggles, difficulty, game rules) and use [`GameSync`] to turn
//! snapshots into the packets a client needs.

use std::{
    collections::BTreeMap,
    fmt, fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};

use mc_protocol::play;
use rand::Rng;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::{
    sync::watch,
    task::JoinHandle,
};
use tracing::warn;

use crate::config::GameConfig;

pub const TICKS_PER_DAY: i64 = 24_000;
const LEVEL_FILE: &str = "level.json";

// ---------------------------------------------------------------------------
// Difficulty / game mode / weather kind
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Difficulty {
    Peaceful,
    Easy,
    #[default]
    Normal,
    Hard,
}

impl Difficulty {
    pub fn id(self) -> u8 {
        match self {
            Self::Peaceful => 0,
            Self::Easy => 1,
            Self::Normal => 2,
            Self::Hard => 3,
        }
    }

    pub fn from_id(id: u8) -> Option<Self> {
        Some(match id {
            0 => Self::Peaceful,
            1 => Self::Easy,
            2 => Self::Normal,
            3 => Self::Hard,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Peaceful => "peaceful",
            Self::Easy => "easy",
            Self::Normal => "normal",
            Self::Hard => "hard",
        }
    }

    /// Accepts a name (`hard`, `h`) or id (`3`), case-insensitive.
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "peaceful" | "p" | "0" => Some(Self::Peaceful),
            "easy" | "e" | "1" => Some(Self::Easy),
            "normal" | "n" | "2" => Some(Self::Normal),
            "hard" | "h" | "3" => Some(Self::Hard),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GameMode {
    #[default]
    Survival,
    Creative,
    Adventure,
    Spectator,
}

impl GameMode {
    pub fn id(self) -> u8 {
        match self {
            Self::Survival => 0,
            Self::Creative => 1,
            Self::Adventure => 2,
            Self::Spectator => 3,
        }
    }

    pub fn from_id(id: u8) -> Option<Self> {
        Some(match id {
            0 => Self::Survival,
            1 => Self::Creative,
            2 => Self::Adventure,
            3 => Self::Spectator,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Survival => "survival",
            Self::Creative => "creative",
            Self::Adventure => "adventure",
            Self::Spectator => "spectator",
        }
    }

    /// Accepts a name (`creative`, `c`) or id (`1`), case-insensitive.
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "survival" | "s" | "0" => Some(Self::Survival),
            "creative" | "c" | "1" => Some(Self::Creative),
            "adventure" | "a" | "2" => Some(Self::Adventure),
            "spectator" | "sp" | "3" => Some(Self::Spectator),
            _ => None,
        }
    }

    /// Player Abilities flags for this game mode.
    pub fn ability_flags(self) -> i8 {
        match self {
            Self::Survival | Self::Adventure => 0,
            Self::Creative => {
                play::ABILITY_INVULNERABLE | play::ABILITY_ALLOW_FLYING | play::ABILITY_INSTABUILD
            }
            Self::Spectator => {
                play::ABILITY_INVULNERABLE | play::ABILITY_ALLOW_FLYING | play::ABILITY_FLYING
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WeatherKind {
    Clear,
    Rain,
    Thunder,
}

impl WeatherKind {
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "clear" | "sun" => Some(Self::Clear),
            "rain" => Some(Self::Rain),
            "thunder" | "storm" => Some(Self::Thunder),
            _ => None,
        }
    }
}

// ---------------------------------------------------------------------------
// Weather
// ---------------------------------------------------------------------------

/// Vanilla-style weather timers (all in ticks).
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Weather {
    pub clear_time: i32,
    pub rain_time: i32,
    pub thunder_time: i32,
    pub raining: bool,
    pub thundering: bool,
}

impl Weather {
    pub fn kind(&self) -> WeatherKind {
        if self.thundering {
            WeatherKind::Thunder
        } else if self.raining {
            WeatherKind::Rain
        } else {
            WeatherKind::Clear
        }
    }

    /// Advance one tick, mirroring vanilla's `ServerLevelData` weather logic.
    pub fn tick(&mut self, rng: &mut impl Rng) {
        if self.clear_time > 0 {
            self.clear_time -= 1;
            self.thunder_time = i32::from(!self.thundering);
            self.rain_time = i32::from(!self.raining);
            self.thundering = false;
            self.raining = false;
            return;
        }
        if self.thunder_time > 0 {
            self.thunder_time -= 1;
            if self.thunder_time == 0 {
                self.thundering = !self.thundering;
            }
        } else if self.thundering {
            self.thunder_time = rng.gen_range(3_600..=15_600);
        } else {
            self.thunder_time = rng.gen_range(12_000..=180_000);
        }
        if self.rain_time > 0 {
            self.rain_time -= 1;
            if self.rain_time == 0 {
                self.raining = !self.raining;
            }
        } else if self.raining {
            self.rain_time = rng.gen_range(12_000..=24_000);
        } else {
            self.rain_time = rng.gen_range(12_000..=180_000);
        }
    }

    pub fn set(&mut self, kind: WeatherKind, duration: i32) {
        let duration = duration.max(1);
        match kind {
            WeatherKind::Clear => {
                self.clear_time = duration;
                self.rain_time = 0;
                self.thunder_time = 0;
                self.raining = false;
                self.thundering = false;
            }
            WeatherKind::Rain => {
                self.clear_time = 0;
                self.rain_time = duration;
                self.thunder_time = duration;
                self.raining = true;
                self.thundering = false;
            }
            WeatherKind::Thunder => {
                self.clear_time = 0;
                self.rain_time = duration;
                self.thunder_time = duration;
                self.raining = true;
                self.thundering = true;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Game rules
// ---------------------------------------------------------------------------

pub const RULE_DAYLIGHT_CYCLE: &str = "doDaylightCycle";
pub const RULE_WEATHER_CYCLE: &str = "doWeatherCycle";
pub const RULE_KEEP_INVENTORY: &str = "keepInventory";
pub const RULE_NATURAL_REGENERATION: &str = "naturalRegeneration";
pub const RULE_FALL_DAMAGE: &str = "fallDamage";
pub const RULE_IMMEDIATE_RESPAWN: &str = "doImmediateRespawn";
pub const RULE_SHOW_DEATH_MESSAGES: &str = "showDeathMessages";
pub const RULE_SPAWN_RADIUS: &str = "spawnRadius";
pub const RULE_DO_MOB_SPAWNING: &str = "doMobSpawning";
pub const RULE_MOB_GRIEFING: &str = "mobGriefing";
pub const RULE_DO_FIRE_TICK: &str = "doFireTick";
pub const RULE_RANDOM_TICK_SPEED: &str = "randomTickSpeed";
pub const RULE_PLAYERS_SLEEPING_PERCENTAGE: &str = "playersSleepingPercentage";

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum GameRuleValue {
    Bool(bool),
    Int(i64),
}

impl fmt::Display for GameRuleValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bool(value) => write!(f, "{value}"),
            Self::Int(value) => write!(f, "{value}"),
        }
    }
}

const RULE_DEFAULTS: &[(&str, GameRuleValue)] = &[
    (RULE_DAYLIGHT_CYCLE, GameRuleValue::Bool(true)),
    (RULE_WEATHER_CYCLE, GameRuleValue::Bool(true)),
    (RULE_KEEP_INVENTORY, GameRuleValue::Bool(false)),
    (RULE_NATURAL_REGENERATION, GameRuleValue::Bool(true)),
    (RULE_FALL_DAMAGE, GameRuleValue::Bool(true)),
    (RULE_IMMEDIATE_RESPAWN, GameRuleValue::Bool(false)),
    (RULE_SHOW_DEATH_MESSAGES, GameRuleValue::Bool(true)),
    (RULE_SPAWN_RADIUS, GameRuleValue::Int(10)),
    (RULE_DO_MOB_SPAWNING, GameRuleValue::Bool(true)),
    (RULE_MOB_GRIEFING, GameRuleValue::Bool(true)),
    (RULE_DO_FIRE_TICK, GameRuleValue::Bool(true)),
    (RULE_RANDOM_TICK_SPEED, GameRuleValue::Int(3)),
    (RULE_PLAYERS_SLEEPING_PERCENTAGE, GameRuleValue::Int(100)),
];

#[derive(Clone, Debug, Eq, PartialEq, Error)]
pub enum GameRuleError {
    #[error("unknown game rule '{0}'")]
    Unknown(String),
    #[error("game rule '{rule}' expects a {expected} value, got '{got}'")]
    Type {
        rule: &'static str,
        expected: &'static str,
        got: String,
    },
    #[error("game rule '{0}' must not be negative")]
    Negative(&'static str),
}

/// Typed game rule storage. Names are the vanilla camelCase ones; lookups are
/// case-insensitive and ignore underscores and a `minecraft:` prefix, so
/// `do_daylight_cycle` and `minecraft:doDaylightCycle` also work.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct GameRules {
    values: BTreeMap<String, GameRuleValue>,
}

impl Default for GameRules {
    fn default() -> Self {
        Self {
            values: RULE_DEFAULTS
                .iter()
                .map(|(name, value)| ((*name).to_owned(), *value))
                .collect(),
        }
    }
}

impl GameRules {
    /// Names of all known rules.
    pub fn names() -> impl Iterator<Item = &'static str> {
        RULE_DEFAULTS.iter().map(|(name, _)| *name)
    }

    /// Resolve a user supplied name to the canonical rule name.
    pub fn canonical_name(name: &str) -> Option<&'static str> {
        let normalized = normalize_rule_name(name);
        RULE_DEFAULTS
            .iter()
            .map(|(rule, _)| *rule)
            .find(|rule| normalize_rule_name(rule) == normalized)
    }

    pub fn get(&self, name: &str) -> Option<GameRuleValue> {
        let name = Self::canonical_name(name)?;
        self.values.get(name).copied()
    }

    /// Parse `text` according to the rule's type and store it.
    pub fn set(&mut self, name: &str, text: &str) -> Result<GameRuleValue, GameRuleError> {
        let rule = Self::canonical_name(name).ok_or_else(|| GameRuleError::Unknown(name.into()))?;
        let default = default_for(rule);
        let value = match default {
            GameRuleValue::Bool(_) => match text.trim().to_ascii_lowercase().as_str() {
                "true" => GameRuleValue::Bool(true),
                "false" => GameRuleValue::Bool(false),
                _ => {
                    return Err(GameRuleError::Type {
                        rule,
                        expected: "boolean (true/false)",
                        got: text.to_owned(),
                    });
                }
            },
            GameRuleValue::Int(_) => {
                let parsed = text.trim().parse::<i64>().map_err(|_| GameRuleError::Type {
                    rule,
                    expected: "integer",
                    got: text.to_owned(),
                })?;
                if parsed < 0 {
                    return Err(GameRuleError::Negative(rule));
                }
                GameRuleValue::Int(parsed)
            }
        };
        self.values.insert(rule.to_owned(), value);
        Ok(value)
    }

    /// Store an already typed value, checking that the type matches the rule.
    pub fn set_value(
        &mut self,
        name: &str,
        value: GameRuleValue,
    ) -> Result<GameRuleValue, GameRuleError> {
        self.set(name, &value.to_string())
    }

    /// Merge values read from disk, silently skipping unknown or ill-typed ones.
    fn merge_loaded(&mut self, loaded: &GameRules) {
        for (name, value) in &loaded.values {
            if self.set_value(name, *value).is_err() {
                warn!(rule = name, "ignoring invalid stored game rule");
            }
        }
    }

    fn bool(&self, rule: &str) -> bool {
        matches!(self.get(rule), Some(GameRuleValue::Bool(true)))
    }

    pub fn daylight_cycle(&self) -> bool {
        self.bool(RULE_DAYLIGHT_CYCLE)
    }
    pub fn weather_cycle(&self) -> bool {
        self.bool(RULE_WEATHER_CYCLE)
    }
    pub fn keep_inventory(&self) -> bool {
        self.bool(RULE_KEEP_INVENTORY)
    }
    pub fn natural_regeneration(&self) -> bool {
        self.bool(RULE_NATURAL_REGENERATION)
    }
    pub fn fall_damage(&self) -> bool {
        self.bool(RULE_FALL_DAMAGE)
    }
    pub fn immediate_respawn(&self) -> bool {
        self.bool(RULE_IMMEDIATE_RESPAWN)
    }
    pub fn show_death_messages(&self) -> bool {
        self.bool(RULE_SHOW_DEATH_MESSAGES)
    }
    pub fn spawn_radius(&self) -> i64 {
        match self.get(RULE_SPAWN_RADIUS) {
            Some(GameRuleValue::Int(value)) => value,
            _ => 10,
        }
    }
    pub fn do_mob_spawning(&self) -> bool {
        self.bool(RULE_DO_MOB_SPAWNING)
    }
    pub fn mob_griefing(&self) -> bool {
        self.bool(RULE_MOB_GRIEFING)
    }
    pub fn do_fire_tick(&self) -> bool {
        self.bool(RULE_DO_FIRE_TICK)
    }
    pub fn players_sleeping_percentage(&self) -> i64 {
        match self.get(RULE_PLAYERS_SLEEPING_PERCENTAGE) {
            Some(GameRuleValue::Int(value)) => value,
            _ => 100,
        }
    }
}

fn default_for(rule: &str) -> GameRuleValue {
    RULE_DEFAULTS
        .iter()
        .find(|(name, _)| *name == rule)
        .map(|(_, value)| *value)
        .expect("canonical rule has a default")
}

fn normalize_rule_name(name: &str) -> String {
    let name = name.trim();
    let name = name.strip_prefix("minecraft:").unwrap_or(name);
    name.chars()
        .filter(|c| *c != '_')
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

// ---------------------------------------------------------------------------
// Level state
// ---------------------------------------------------------------------------

/// Everything that is persisted to `level.json` and cloned for snapshots.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LevelState {
    pub world_age: i64,
    /// Raw time of day; the visible clock is `time_of_day.rem_euclid(24000)`.
    pub time_of_day: i64,
    pub weather: Weather,
    pub difficulty: Difficulty,
    pub difficulty_locked: bool,
    pub rules: GameRules,
}

impl Default for LevelState {
    fn default() -> Self {
        Self {
            world_age: 0,
            time_of_day: 0,
            weather: Weather::default(),
            difficulty: Difficulty::default(),
            difficulty_locked: false,
            rules: GameRules::default(),
        }
    }
}

impl LevelState {
    /// Clock value within the current day, 0..24000.
    pub fn day_time(&self) -> i64 {
        self.time_of_day.rem_euclid(TICKS_PER_DAY)
    }

    /// Number of full days elapsed.
    pub fn day(&self) -> i64 {
        self.time_of_day.div_euclid(TICKS_PER_DAY)
    }

    /// Advance one tick.
    pub fn tick(&mut self, rng: &mut impl Rng) {
        self.world_age = self.world_age.wrapping_add(1);
        if self.rules.daylight_cycle() {
            self.time_of_day = self.time_of_day.wrapping_add(1);
        }
        if self.rules.weather_cycle() {
            self.weather.tick(rng);
        }
    }

    pub fn encode_update_time(&self) -> Vec<u8> {
        play::encode_update_time(
            self.world_age,
            self.time_of_day,
            self.rules.daylight_cycle(),
        )
    }
}

#[derive(Debug, Error)]
pub enum GameStateError {
    #[error("could not access level file: {0}")]
    Io(#[from] io::Error),
    #[error("could not parse level file: {0}")]
    Parse(#[from] serde_json::Error),
    #[error("{0}")]
    Rule(#[from] GameRuleError),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Error)]
#[error("difficulty is locked")]
pub struct DifficultyLocked;

// ---------------------------------------------------------------------------
// Shared state
// ---------------------------------------------------------------------------

pub struct GameState {
    pub(crate) clock_stats: crate::tick_stats::TickStats,
    pub(crate) entity_stats: crate::tick_stats::TickStats,
    pub(crate) block_stats: crate::tick_stats::TickStats,
    // Serialize writers without blocking ticks on disk I/O.
    save_lock: Mutex<()>,
    level: Mutex<LevelState>,
    revision: watch::Sender<u64>,
    path: Option<PathBuf>,
}

impl GameState {
    /// Create a state that is not persisted anywhere (tests, tools).
    pub fn in_memory(level: LevelState) -> Arc<Self> {
        Self::build(level, None)
    }

    fn build(level: LevelState, path: Option<PathBuf>) -> Arc<Self> {
        let (revision, _) = watch::channel(0);
        Arc::new(Self {
            clock_stats: Default::default(),
            entity_stats: Default::default(),
            block_stats: Default::default(),
            save_lock: Mutex::new(()),
            level: Mutex::new(level),
            revision,
            path,
        })
    }

    /// Load `<world>/level.json` (or create fresh state from `config`).
    ///
    /// The configured difficulty wins at every start unless the stored
    /// difficulty is locked. Configured game rules only seed a new level.
    pub fn load(world_path: &Path, config: &GameConfig) -> Result<Arc<Self>, GameStateError> {
        let path = world_path.join(LEVEL_FILE);
        let mut level = LevelState::default();
        let existed = path.exists();
        if existed {
            let stored: LevelState = serde_json::from_slice(&fs::read(&path)?)?;
            level = LevelState {
                rules: {
                    let mut rules = GameRules::default();
                    rules.merge_loaded(&stored.rules);
                    rules
                },
                ..stored
            };
        } else {
            for (name, value) in config.gamerule_strings() {
                level.rules.set(&name, &value)?;
            }
        }
        if !level.difficulty_locked || !existed {
            level.difficulty = config.difficulty;
        }
        Ok(Self::build(level, Some(path)))
    }

    fn lock(&self) -> MutexGuard<'_, LevelState> {
        self.level.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn notify(&self) {
        self.revision.send_modify(|revision| *revision += 1);
    }

    /// A receiver that fires whenever time was set, weather toggled/was set,
    /// difficulty changed or a game rule changed. Ordinary ticks do not fire it.
    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.revision.subscribe()
    }

    pub fn snapshot(&self) -> LevelState {
        self.lock().clone()
    }

    pub fn difficulty(&self) -> Difficulty {
        self.lock().difficulty
    }

    /// Advance one tick using the thread RNG.
    pub fn tick(&self) {
        self.tick_with(&mut rand::thread_rng());
    }

    pub fn tick_with(&self, rng: &mut impl Rng) {
        let changed = {
            let mut level = self.lock();
            let before = (level.weather.raining, level.weather.thundering);
            level.tick(rng);
            before != (level.weather.raining, level.weather.thundering)
        };
        if changed {
            self.notify();
        }
    }

    /// Set the absolute time of day (raw value, see [`LevelState::day_time`]).
    pub fn set_time(&self, ticks: i64) {
        self.lock().time_of_day = ticks;
        self.notify();
    }

    pub fn add_time(&self, delta: i64) {
        {
            let mut level = self.lock();
            level.time_of_day = level.time_of_day.wrapping_add(delta);
        }
        self.notify();
    }

    /// Set the weather. `duration_ticks == None` picks a random vanilla-like
    /// duration (clear 12000..180000, rain 12000..24000, thunder 3600..15600).
    pub fn set_weather(&self, kind: WeatherKind, duration_ticks: Option<u32>) {
        let duration = match duration_ticks {
            Some(ticks) => i32::try_from(ticks).unwrap_or(i32::MAX),
            None => {
                let mut rng = rand::thread_rng();
                match kind {
                    WeatherKind::Clear => rng.gen_range(12_000..=180_000),
                    WeatherKind::Rain => rng.gen_range(12_000..=24_000),
                    WeatherKind::Thunder => rng.gen_range(3_600..=15_600),
                }
            }
        };
        self.lock().weather.set(kind, duration);
        self.notify();
    }

    pub fn set_difficulty(&self, difficulty: Difficulty) -> Result<(), DifficultyLocked> {
        {
            let mut level = self.lock();
            if level.difficulty_locked {
                return Err(DifficultyLocked);
            }
            level.difficulty = difficulty;
        }
        self.notify();
        Ok(())
    }

    pub fn set_difficulty_locked(&self, locked: bool) {
        self.lock().difficulty_locked = locked;
        self.notify();
    }

    pub fn get_gamerule(&self, name: &str) -> Option<GameRuleValue> {
        self.lock().rules.get(name)
    }

    /// Parse and set a game rule by name, type-checked against the rule.
    pub fn set_gamerule(&self, name: &str, value: &str) -> Result<GameRuleValue, GameRuleError> {
        let result = self.lock().rules.set(name, value)?;
        self.notify();
        Ok(result)
    }

    /// Write `level.json` atomically. No-op for in-memory states.
    pub fn save(&self) -> io::Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let _guard = self.save_lock.lock().unwrap_or_else(|e| e.into_inner());
        let bytes = serde_json::to_vec_pretty(&self.snapshot()).map_err(io::Error::other)?;
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, bytes)?;
        fs::rename(&tmp, path)
    }

    /// The server-wide clock runs independently of disk writes.
    pub fn spawn_tick_task_until(self: &Arc<Self>, shutdown: watch::Receiver<bool>) -> JoinHandle<()> {
        let state = self.clone();
        crate::schedule::periodic(shutdown, Duration::from_millis(50), true, move || {
            let start = std::time::Instant::now();
            state.tick();
            state.clock_stats.record(start);
            std::future::ready(())
        })
    }
}

// ---------------------------------------------------------------------------
// Per-connection packet generation
// ---------------------------------------------------------------------------

/// `(packet id, payload)`.
pub type Packet = (i32, Vec<u8>);

/// Remembers what one client already knows and produces only the needed packets.
#[derive(Debug, Default)]
pub struct GameSync {
    known: Option<Known>,
}

#[derive(Debug)]
struct Known {
    difficulty: Difficulty,
    locked: bool,
    raining: bool,
    thundering: bool,
    immediate_respawn: bool,
}

impl GameSync {
    pub fn new() -> Self {
        Self::default()
    }

    /// Packets bringing the client up to date with `level`.
    ///
    /// The first call sends everything (difficulty, time, weather, immediate
    /// respawn). Later calls send difficulty / weather / respawn-rule packets
    /// only when they changed, and Update Time when `send_time` is set.
    pub fn packets(&mut self, level: &LevelState, send_time: bool) -> Vec<Packet> {
        let mut out = Vec::new();
        let first = self.known.is_none();
        let weather = &level.weather;
        let immediate = level.rules.immediate_respawn();

        if first
            || self
                .known
                .as_ref()
                .is_some_and(|k| k.difficulty != level.difficulty || k.locked != level.difficulty_locked)
        {
            out.push((
                play::SERVER_CHANGE_DIFFICULTY_ID,
                play::encode_change_difficulty(level.difficulty.id(), level.difficulty_locked),
            ));
        }
        if first || send_time {
            out.push((play::SERVER_UPDATE_TIME_ID, level.encode_update_time()));
        }
        let (was_raining, was_thundering) = self
            .known
            .as_ref()
            .map_or((false, false), |k| (k.raining, k.thundering));
        if weather.raining != was_raining {
            let event = if weather.raining {
                play::GAME_EVENT_START_RAINING
            } else {
                play::GAME_EVENT_STOP_RAINING
            };
            out.push((play::SERVER_GAME_EVENT_ID, play::encode_game_event(event, 0.0)));
        }
        if first || weather.raining != was_raining {
            out.push((
                play::SERVER_GAME_EVENT_ID,
                play::encode_game_event(
                    play::GAME_EVENT_RAIN_LEVEL,
                    if weather.raining { 1.0 } else { 0.0 },
                ),
            ));
        }
        if (first && weather.raining)
            || weather.thundering != was_thundering
            || weather.raining != was_raining
        {
            out.push((
                play::SERVER_GAME_EVENT_ID,
                play::encode_game_event(
                    play::GAME_EVENT_THUNDER_LEVEL,
                    if weather.thundering { 1.0 } else { 0.0 },
                ),
            ));
        }
        let was_immediate = self.known.as_ref().is_some_and(|k| k.immediate_respawn);
        if (first && immediate) || (!first && was_immediate != immediate) {
            out.push((
                play::SERVER_GAME_EVENT_ID,
                play::encode_game_event(
                    play::GAME_EVENT_IMMEDIATE_RESPAWN,
                    if immediate { 1.0 } else { 0.0 },
                ),
            ));
        }

        self.known = Some(Known {
            difficulty: level.difficulty,
            locked: level.difficulty_locked,
            raining: weather.raining,
            thundering: weather.thundering,
            immediate_respawn: immediate,
        });
        out
    }
}

#[cfg(test)]
mod tests {
    use rand::{SeedableRng, rngs::StdRng};

    use super::*;

    fn rng() -> StdRng {
        StdRng::seed_from_u64(7)
    }

    #[test]
    fn time_advances_one_per_tick_and_wraps_days() {
        let state = GameState::in_memory(LevelState::default());
        let mut rng = rng();
        for _ in 0..24_005 {
            state.tick_with(&mut rng);
        }
        let level = state.snapshot();
        assert_eq!(level.world_age, 24_005);
        assert_eq!(level.time_of_day, 24_005);
        assert_eq!(level.day_time(), 5);
        assert_eq!(level.day(), 1);
    }

    #[test]
    fn daylight_rule_freezes_time_but_not_age() {
        let state = GameState::in_memory(LevelState::default());
        state.set_gamerule("doDaylightCycle", "false").unwrap();
        state.set_time(6_000);
        let mut rng = rng();
        for _ in 0..100 {
            state.tick_with(&mut rng);
        }
        let level = state.snapshot();
        assert_eq!(level.time_of_day, 6_000);
        assert_eq!(level.world_age, 100);
        state.add_time(500);
        assert_eq!(state.snapshot().time_of_day, 6_500);
        let packet = level.encode_update_time();
        assert_eq!(packet.len(), 17);
        assert_eq!(packet[16], 0);
    }

    #[test]
    fn weather_cycles_between_clear_and_rain() {
        let mut weather = Weather::default();
        let mut rng = rng();
        let mut saw_rain = false;
        let mut saw_clear_after_rain = false;
        for _ in 0..2_000_000 {
            weather.tick(&mut rng);
            if weather.raining {
                saw_rain = true;
            } else if saw_rain {
                saw_clear_after_rain = true;
                break;
            }
        }
        assert!(saw_rain && saw_clear_after_rain);
    }

    #[test]
    fn set_weather_and_notify() {
        let state = GameState::in_memory(LevelState::default());
        let mut rx = state.subscribe();
        state.set_weather(WeatherKind::Thunder, Some(100));
        assert!(rx.has_changed().unwrap());
        let weather = state.snapshot().weather;
        assert_eq!(weather.kind(), WeatherKind::Thunder);
        assert_eq!(weather.rain_time, 100);
        rx.borrow_and_update();

        let mut rng = rng();
        for _ in 0..100 {
            state.tick_with(&mut rng);
        }
        // Rain and thunder timers expired, both toggled off and subscribers were told.
        assert_eq!(state.snapshot().weather.kind(), WeatherKind::Clear);
        assert!(rx.has_changed().unwrap());

        state.set_weather(WeatherKind::Clear, Some(50));
        for _ in 0..10 {
            state.tick_with(&mut rng);
        }
        assert_eq!(state.snapshot().weather.clear_time, 40);
    }

    #[test]
    fn gamerule_parsing_is_type_checked() {
        let mut rules = GameRules::default();
        assert_eq!(
            rules.set("keepInventory", "true"),
            Ok(GameRuleValue::Bool(true))
        );
        assert!(rules.keep_inventory());
        assert_eq!(
            rules.set("KEEP_INVENTORY", " false "),
            Ok(GameRuleValue::Bool(false))
        );
        assert_eq!(rules.set("minecraft:spawnRadius", "5"), Ok(GameRuleValue::Int(5)));
        assert_eq!(rules.spawn_radius(), 5);
        assert!(matches!(
            rules.set("keepInventory", "5"),
            Err(GameRuleError::Type { .. })
        ));
        assert!(matches!(
            rules.set("spawnRadius", "true"),
            Err(GameRuleError::Type { .. })
        ));
        assert_eq!(
            rules.set("spawnRadius", "-1"),
            Err(GameRuleError::Negative("spawnRadius"))
        );
        assert!(matches!(
            rules.set("nope", "1"),
            Err(GameRuleError::Unknown(_))
        ));
        assert_eq!(
            rules.set_value("fallDamage", GameRuleValue::Int(1)),
            Err(GameRuleError::Type {
                rule: "fallDamage",
                expected: "boolean (true/false)",
                got: "1".into()
            })
        );
        assert_eq!(rules.get("do_weather_cycle"), Some(GameRuleValue::Bool(true)));
        assert!(rules.do_mob_spawning());
        assert!(rules.mob_griefing());
        assert_eq!(rules.players_sleeping_percentage(), 100);
        assert_eq!(GameRules::names().count(), RULE_DEFAULTS.len());
    }

    #[test]
    fn difficulty_lock_blocks_changes() {
        let state = GameState::in_memory(LevelState::default());
        state.set_difficulty(Difficulty::Hard).unwrap();
        state.set_difficulty_locked(true);
        assert_eq!(state.set_difficulty(Difficulty::Easy), Err(DifficultyLocked));
        assert_eq!(state.difficulty(), Difficulty::Hard);
        assert_eq!(Difficulty::parse("H"), Some(Difficulty::Hard));
        assert_eq!(GameMode::parse("creative"), Some(GameMode::Creative));
    }

    #[test]
    fn concurrent_level_saves_share_one_temp_file_safely() {
        let dir = std::env::temp_dir().join(format!("rustmc-saves-{}", rand::random::<u64>()));
        fs::create_dir_all(&dir).unwrap();
        let config = GameConfig::default();
        let state = GameState::load(&dir, &config).unwrap();
        state.set_time(5678);
        let start = std::sync::Barrier::new(4);
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    start.wait();
                    state.save().unwrap();
                });
            }
        });
        assert_eq!(GameState::load(&dir, &config).unwrap().snapshot().time_of_day, 5678);
        assert!(!dir.join("level.json.tmp").exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn persists_and_reloads() {
        let dir = std::env::temp_dir().join(format!("rustmc-level-{}", rand::random::<u64>()));
        fs::create_dir_all(&dir).unwrap();
        let config = GameConfig::default();
        let state = GameState::load(&dir, &config).unwrap();
        state.set_time(12_345);
        state.set_gamerule("keepInventory", "true").unwrap();
        state.set_weather(WeatherKind::Rain, Some(777));
        state.save().unwrap();

        let reloaded = GameState::load(&dir, &config).unwrap().snapshot();
        assert_eq!(reloaded.time_of_day, 12_345);
        assert!(reloaded.rules.keep_inventory());
        assert_eq!(reloaded.weather.rain_time, 777);
        assert!(reloaded.weather.raining);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn sync_sends_everything_then_only_changes() {
        let mut level = LevelState::default();
        let mut sync = GameSync::new();
        let first = sync.packets(&level, false);
        let ids: Vec<i32> = first.iter().map(|p| p.0).collect();
        assert_eq!(
            ids,
            vec![
                play::SERVER_CHANGE_DIFFICULTY_ID,
                play::SERVER_UPDATE_TIME_ID,
                play::SERVER_GAME_EVENT_ID, // rain level 0
            ]
        );
        assert!(sync.packets(&level, false).is_empty());
        assert_eq!(sync.packets(&level, true).len(), 1);

        level.weather.set(WeatherKind::Thunder, 100);
        let packets = sync.packets(&level, false);
        // start raining, rain level, thunder level
        assert_eq!(packets.len(), 3);
        assert_eq!(packets[0].1, play::encode_game_event(play::GAME_EVENT_START_RAINING, 0.0));
        level.weather.set(WeatherKind::Clear, 100);
        let packets = sync.packets(&level, false);
        assert_eq!(packets[0].1, play::encode_game_event(play::GAME_EVENT_STOP_RAINING, 0.0));

        level.difficulty = Difficulty::Hard;
        let packets = sync.packets(&level, false);
        assert_eq!(packets.len(), 1);
        assert_eq!(packets[0].0, play::SERVER_CHANGE_DIFFICULTY_ID);
        assert_eq!(packets[0].1, vec![3, 0]);
    }

    #[test]
    fn game_mode_abilities() {
        assert_eq!(GameMode::Survival.ability_flags(), 0);
        assert_eq!(GameMode::Creative.ability_flags(), 0x0d);
        assert_eq!(GameMode::Spectator.ability_flags(), 0x07);
    }
}
