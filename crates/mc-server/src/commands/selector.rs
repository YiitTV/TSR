//! Vanilla entity selector parser and resolver (`@p`, `@a`, `@r`, `@s`, `@e`).
//!
//! Supported selector arguments:
//! * `type=[!][minecraft:]<entity_type>`
//! * `name=[!]<name|"quoted name">`
//! * `distance=<exact|min..max|..max|min..>`
//! * `limit=<positive integer>`
//! * `sort=nearest|furthest|random|arbitrary`
//! * `gamemode=[!]<survival|creative|adventure|spectator>`
//! * `x=<num>`, `y=<num>`, `z=<num>`

use rand::seq::SliceRandom;

use crate::{
    commands::{CommandContext, CommandSender},
    entities::EntitySnapshot,
    game_state::GameMode,
    players::PlayerSnapshot,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SelectorVar {
    NearestPlayer,
    AllPlayers,
    RandomPlayer,
    SelfEntity,
    AllEntities,
}

impl SelectorVar {
    pub fn from_char(c: char) -> Option<Self> {
        match c {
            'p' => Some(Self::NearestPlayer),
            'a' => Some(Self::AllPlayers),
            'r' => Some(Self::RandomPlayer),
            's' => Some(Self::SelfEntity),
            'e' => Some(Self::AllEntities),
            _ => None,
        }
    }

    pub fn default_limit(self) -> Option<usize> {
        match self {
            Self::NearestPlayer | Self::RandomPlayer | Self::SelfEntity => Some(1),
            Self::AllPlayers | Self::AllEntities => None,
        }
    }

    pub fn default_sort(self) -> SortOrder {
        match self {
            Self::NearestPlayer => SortOrder::Nearest,
            Self::RandomPlayer => SortOrder::Random,
            Self::AllPlayers | Self::SelfEntity | Self::AllEntities => SortOrder::Arbitrary,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SortOrder {
    Nearest,
    Furthest,
    Random,
    Arbitrary,
}

impl SortOrder {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "nearest" => Some(Self::Nearest),
            "furthest" => Some(Self::Furthest),
            "random" => Some(Self::Random),
            "arbitrary" => Some(Self::Arbitrary),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FloatRange {
    pub min: Option<f64>,
    pub max: Option<f64>,
}

impl FloatRange {
    pub fn parse_non_negative(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err("Expected distance range".into());
        }
        let (min, max) = if let Some((lo, hi)) = trimmed.split_once("..") {
            let min = if lo.is_empty() {
                None
            } else {
                let v: f64 = lo
                    .parse()
                    .map_err(|_| format!("Invalid number '{lo}' in distance range"))?;
                if !v.is_finite() {
                    return Err(format!("Invalid number '{lo}' in distance range"));
                }
                if v < 0.0 {
                    return Err("Distance cannot be negative".into());
                }
                Some(v)
            };
            let max = if hi.is_empty() {
                None
            } else {
                let v: f64 = hi
                    .parse()
                    .map_err(|_| format!("Invalid number '{hi}' in distance range"))?;
                if !v.is_finite() {
                    return Err(format!("Invalid number '{hi}' in distance range"));
                }
                if v < 0.0 {
                    return Err("Distance cannot be negative".into());
                }
                Some(v)
            };
            if min.is_none() && max.is_none() {
                return Err("Empty distance range '..'".into());
            }
            if let (Some(a), Some(b)) = (min, max) {
                if a > b {
                    return Err("Min cannot be bigger than max".into());
                }
            }
            (min, max)
        } else {
            let v: f64 = trimmed
                .parse()
                .map_err(|_| format!("Invalid distance '{trimmed}'"))?;
            if !v.is_finite() {
                return Err(format!("Invalid distance '{trimmed}'"));
            }
            if v < 0.0 {
                return Err("Distance cannot be negative".into());
            }
            (Some(v), Some(v))
        };
        Ok(Self { min, max })
    }

    pub fn contains(self, value: f64) -> bool {
        if let Some(min) = self.min {
            if value < min - 1e-9 {
                return false;
            }
        }
        if let Some(max) = self.max {
            if value > max + 1e-9 {
                return false;
            }
        }
        true
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StringFilter {
    pub value: String,
    pub negated: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GameModeFilter {
    pub mode: GameMode,
    pub negated: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Selector {
    pub var: SelectorVar,
    pub types: Vec<StringFilter>,
    pub names: Vec<StringFilter>,
    pub distance: Option<FloatRange>,
    pub limit: Option<usize>,
    pub sort: Option<SortOrder>,
    pub gamemodes: Vec<GameModeFilter>,
    pub x: Option<f64>,
    pub y: Option<f64>,
    pub z: Option<f64>,
}

impl Selector {
    pub fn effective_limit(&self) -> Option<usize> {
        self.limit.or_else(|| self.var.default_limit())
    }

    pub fn effective_sort(&self) -> SortOrder {
        self.sort.unwrap_or_else(|| self.var.default_sort())
    }

    pub fn is_single(&self) -> bool {
        self.effective_limit() == Some(1)
    }

    /// True if this selector can only ever match players.
    pub fn players_only(&self) -> bool {
        match self.var {
            SelectorVar::NearestPlayer | SelectorVar::AllPlayers | SelectorVar::SelfEntity => true,
            SelectorVar::RandomPlayer => {
                !self.types.iter().any(|t| !t.negated && t.value != "player")
            }
            SelectorVar::AllEntities => {
                self.types.iter().any(|t| !t.negated && t.value == "player")
            }
        }
    }

    /// Parses a selector string starting with `@`.
    pub fn parse(raw: &str) -> Result<Self, String> {
        let Some(after_at) = raw.strip_prefix('@') else {
            return Err(format!("Expected selector starting with '@', got '{raw}'"));
        };
        let mut chars = after_at.chars();
        let Some(var_char) = chars.next() else {
            return Err("Missing selector type after '@'".into());
        };
        let Some(var) = SelectorVar::from_char(var_char) else {
            return Err(format!("Unknown selector type '@{var_char}'"));
        };

        let mut sel = Self {
            var,
            types: Vec::new(),
            names: Vec::new(),
            distance: None,
            limit: None,
            sort: None,
            gamemodes: Vec::new(),
            x: None,
            y: None,
            z: None,
        };

        let rest = chars.as_str();
        if rest.is_empty() {
            return Ok(sel);
        }
        let Some(inner) = rest.strip_prefix('[') else {
            return Err(format!("Unexpected trailing data in selector '{raw}'"));
        };
        let Some(inner) = inner.strip_suffix(']') else {
            return Err(format!("Expected ']' to close selector options in '{raw}'"));
        };

        let pairs = split_selector_args(inner)?;
        for (key, raw_val) in pairs {
            match key.as_str() {
                "type" => {
                    let (negated, val) = strip_negation(&raw_val);
                    let normalized = normalize_entity_type(val);
                    if normalized.is_empty() {
                        return Err("Empty value for selector argument 'type'".into());
                    }
                    if !negated && sel.types.iter().any(|t| !t.negated) {
                        return Err("Duplicate positive 'type' selector argument".into());
                    }
                    sel.types.push(StringFilter {
                        value: normalized,
                        negated,
                    });
                }
                "name" => {
                    let (negated, val) = strip_negation(&raw_val);
                    let unquoted = unquote_value(val)?;
                    sel.names.push(StringFilter {
                        value: unquoted,
                        negated,
                    });
                }
                "distance" => {
                    if sel.distance.is_some() {
                        return Err("Duplicate 'distance' selector argument".into());
                    }
                    sel.distance = Some(FloatRange::parse_non_negative(&raw_val)?);
                }
                "limit" => {
                    if sel.limit.is_some() {
                        return Err("Duplicate 'limit' selector argument".into());
                    }
                    let parsed: i32 = raw_val
                        .trim()
                        .parse()
                        .map_err(|_| format!("Invalid integer '{raw_val}' for 'limit'"))?;
                    if parsed < 1 {
                        return Err("Limit cannot be smaller than 1".into());
                    }
                    sel.limit = Some(parsed as usize);
                }
                "sort" => {
                    if sel.sort.is_some() {
                        return Err("Duplicate 'sort' selector argument".into());
                    }
                    let Some(order) = SortOrder::parse(&raw_val) else {
                        return Err(format!("Invalid or unknown sort type '{raw_val}'"));
                    };
                    sel.sort = Some(order);
                }
                "gamemode" => {
                    let (negated, val) = strip_negation(&raw_val);
                    let Some(mode) = GameMode::parse(val) else {
                        return Err(format!("Invalid or unknown game mode '{val}'"));
                    };
                    if !negated && sel.gamemodes.iter().any(|g| !g.negated) {
                        return Err("Duplicate positive 'gamemode' selector argument".into());
                    }
                    sel.gamemodes.push(GameModeFilter { mode, negated });
                }
                "x" => sel.x = Some(parse_finite_f64(&raw_val, "x")?),
                "y" => sel.y = Some(parse_finite_f64(&raw_val, "y")?),
                "z" => sel.z = Some(parse_finite_f64(&raw_val, "z")?),
                other => return Err(format!("Unknown selector option '{other}'")),
            }
        }
        Ok(sel)
    }
}

/// Parsed target argument: either an explicit player name or an `@` selector.
#[derive(Clone, Debug, PartialEq)]
pub enum TargetArg {
    Name(String),
    Selector(Selector),
}

impl TargetArg {
    pub fn parse(raw: &str) -> Result<Self, String> {
        if raw.starts_with('@') {
            Ok(Self::Selector(Selector::parse(raw)?))
        } else {
            Ok(Self::Name(raw.to_owned()))
        }
    }

    pub fn is_single(&self) -> bool {
        match self {
            Self::Name(_) => true,
            Self::Selector(sel) => sel.is_single(),
        }
    }

    pub fn players_only(&self) -> bool {
        match self {
            Self::Name(_) => true,
            Self::Selector(sel) => sel.players_only(),
        }
    }
}

/// One resolved target entity (either an online player or a world entity).
#[derive(Clone, Debug)]
pub enum ResolvedTarget {
    Player(PlayerSnapshot),
    Entity(EntitySnapshot),
}

impl ResolvedTarget {
    pub fn entity_id(&self) -> i32 {
        match self {
            Self::Player(p) => p.entity_id,
            Self::Entity(e) => e.id,
        }
    }

    pub fn pos(&self) -> [f64; 3] {
        match self {
            Self::Player(p) => [p.x, p.y, p.z],
            Self::Entity(e) => e.pos,
        }
    }

    pub fn rot(&self) -> (f32, f32) {
        match self {
            Self::Player(p) => (p.yaw, p.pitch),
            Self::Entity(_) => (0.0, 0.0),
        }
    }

    pub fn name(&self) -> String {
        match self {
            Self::Player(p) => p.username.clone(),
            Self::Entity(e) => e.kind.display_name().to_owned(),
        }
    }

    pub fn type_name(&self) -> &'static str {
        match self {
            Self::Player(_) => "player",
            Self::Entity(e) => e.kind.type_name(),
        }
    }

    pub fn as_player(&self) -> Option<&PlayerSnapshot> {
        match self {
            Self::Player(p) => Some(p),
            Self::Entity(_) => None,
        }
    }
}

/// Resolves a target argument into one or more entities (players and/or world entities).
pub fn resolve_entities(
    ctx: &CommandContext,
    sender: &CommandSender,
    raw: &str,
) -> Result<Vec<ResolvedTarget>, String> {
    let target = TargetArg::parse(raw)?;
    resolve_parsed_entities(ctx, sender, &target)
}

/// Resolves a target argument that must select at most one entity (player or mob/item).
pub fn resolve_entity(
    ctx: &CommandContext,
    sender: &CommandSender,
    raw: &str,
) -> Result<ResolvedTarget, String> {
    let target = TargetArg::parse(raw)?;
    if !target.is_single() {
        return Err("Only one entity is allowed, but the provided selector allows more than one".into());
    }
    let mut results = resolve_parsed_entities(ctx, sender, &target)?;
    if results.is_empty() {
        return Err("No entity was found".into());
    }
    Ok(results.remove(0))
}

/// Resolves a target argument into one or more online players.
/// Rejects selectors that include non-player entities (such as `@e` without `type=player`).
pub fn resolve_players(
    ctx: &CommandContext,
    sender: &CommandSender,
    arg: Option<&str>,
) -> Result<Vec<PlayerSnapshot>, String> {
    let raw = match arg {
        None => {
            let Some(entity_id) = sender.entity_id() else {
                return Err(
                    "You must specify which player you wish to perform this action on".into(),
                );
            };
            let snap = ctx
                .players
                .find_by_entity(entity_id)
                .ok_or_else(|| "No player was found".to_owned())?;
            return Ok(vec![snap]);
        }
        Some(s) => s,
    };
    let target = TargetArg::parse(raw)?;
    if !target.players_only() {
        return Err(
            "Only players may be affected by this command, but the provided selector includes entities"
                .into(),
        );
    }
    let entities = resolve_parsed_entities(ctx, sender, &target).map_err(|_| "No player was found".to_owned())?;
    let players: Vec<PlayerSnapshot> = entities
        .into_iter()
        .filter_map(|t| match t {
            ResolvedTarget::Player(p) => Some(p),
            ResolvedTarget::Entity(_) => None,
        })
        .collect();
    if players.is_empty() {
        return Err("No player was found".into());
    }
    Ok(players)
}

/// Resolves a single online player (defaults to `@s` when `arg` is `None`).
pub fn resolve_player(
    ctx: &CommandContext,
    sender: &CommandSender,
    arg: Option<&str>,
) -> Result<PlayerSnapshot, String> {
    if let Some(raw) = arg {
        let target = TargetArg::parse(raw)?;
        if !target.players_only() {
            return Err(
                "Only players may be affected by this command, but the provided selector includes entities"
                    .into(),
            );
        }
        if !target.is_single() {
            return Err(
                "Only one player is allowed, but the provided selector allows more than one".into(),
            );
        }
    }
    let mut players = resolve_players(ctx, sender, arg)?;
    Ok(players.remove(0))
}

fn resolve_parsed_entities(
    ctx: &CommandContext,
    sender: &CommandSender,
    target: &TargetArg,
) -> Result<Vec<ResolvedTarget>, String> {
    match target {
        TargetArg::Name(name) => {
            let snap = ctx
                .players
                .find_by_name(name)
                .ok_or_else(|| "No entity was found".to_owned())?;
            Ok(vec![ResolvedTarget::Player(snap)])
        }
        TargetArg::Selector(sel) => {
            let results = evaluate_selector(ctx, sender, sel);
            if results.is_empty() {
                Err("No entity was found".into())
            } else {
                Ok(results)
            }
        }
    }
}

pub fn sender_origin(ctx: &CommandContext, sender: &CommandSender) -> [f64; 3] {
    if let Some(p) = sender
        .entity_id()
        .and_then(|id| ctx.players.find_by_entity(id))
    {
        [p.x, p.y, p.z]
    } else {
        let spawn = ctx.world.spawn_state();
        [spawn.x, spawn.y, spawn.z]
    }
}

pub fn evaluate_selector(
    ctx: &CommandContext,
    sender: &CommandSender,
    sel: &Selector,
) -> Vec<ResolvedTarget> {
    let base = sender_origin(ctx, sender);
    let origin = [
        sel.x.unwrap_or(base[0]),
        sel.y.unwrap_or(base[1]),
        sel.z.unwrap_or(base[2]),
    ];

    let mut candidates: Vec<ResolvedTarget> = match sel.var {
        SelectorVar::SelfEntity => sender
            .entity_id()
            .and_then(|id| ctx.players.find_by_entity(id))
            .map(ResolvedTarget::Player)
            .into_iter()
            .collect(),
        SelectorVar::NearestPlayer | SelectorVar::AllPlayers => ctx
            .players
            .list()
            .into_iter()
            .map(ResolvedTarget::Player)
            .collect(),
        SelectorVar::RandomPlayer => {
            let includes_non_player = sel.types.iter().any(|t| !t.negated && t.value != "player");
            if includes_non_player {
                ctx.entities
                    .list()
                    .into_iter()
                    .map(ResolvedTarget::Entity)
                    .collect()
            } else {
                ctx.players
                    .list()
                    .into_iter()
                    .map(ResolvedTarget::Player)
                    .collect()
            }
        }
        SelectorVar::AllEntities => {
            let mut all: Vec<ResolvedTarget> = ctx
                .players
                .list()
                .into_iter()
                .map(ResolvedTarget::Player)
                .collect();
            all.extend(
                ctx.entities
                    .list()
                    .into_iter()
                    .map(ResolvedTarget::Entity),
            );
            all
        }
    };

    candidates.retain(|target| matches_filters(target, sel, origin));

    match sel.effective_sort() {
        SortOrder::Nearest => {
            candidates.sort_by(|a, b| {
                dist_sq(a.pos(), origin)
                    .total_cmp(&dist_sq(b.pos(), origin))
                    .then_with(|| a.entity_id().cmp(&b.entity_id()))
            });
        }
        SortOrder::Furthest => {
            candidates.sort_by(|a, b| {
                dist_sq(b.pos(), origin)
                    .total_cmp(&dist_sq(a.pos(), origin))
                    .then_with(|| a.entity_id().cmp(&b.entity_id()))
            });
        }
        SortOrder::Random => {
            let mut rng = rand::thread_rng();
            candidates.shuffle(&mut rng);
        }
        SortOrder::Arbitrary => {}
    }

    if let Some(limit) = sel.effective_limit() {
        candidates.truncate(limit);
    }
    candidates
}

fn matches_filters(target: &ResolvedTarget, sel: &Selector, origin: [f64; 3]) -> bool {
    // type=
    let entity_type = target.type_name();
    for tf in &sel.types {
        let eq = entity_type == tf.value;
        if tf.negated {
            if eq {
                return false;
            }
        } else if !eq {
            return false;
        }
    }

    // name=
    if !sel.names.is_empty() {
        let target_name = target.name();
        for nf in &sel.names {
            let eq = target_name.eq_ignore_ascii_case(&nf.value);
            if nf.negated {
                if eq {
                    return false;
                }
            } else if !eq {
                return false;
            }
        }
    }

    // gamemode=
    if !sel.gamemodes.is_empty() {
        let Some(player) = target.as_player() else {
            return false;
        };
        let Some(mode) = GameMode::from_id(player.game_mode) else {
            return false;
        };
        for gf in &sel.gamemodes {
            let eq = mode == gf.mode;
            if gf.negated {
                if eq {
                    return false;
                }
            } else if !eq {
                return false;
            }
        }
    }

    // distance=
    if let Some(range) = sel.distance {
        let dist = dist_sq(target.pos(), origin).sqrt();
        if !range.contains(dist) {
            return false;
        }
    }

    true
}

fn dist_sq(a: [f64; 3], b: [f64; 3]) -> f64 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    dx * dx + dy * dy + dz * dz
}

fn strip_negation(raw: &str) -> (bool, &str) {
    let trimmed = raw.trim();
    match trimmed.strip_prefix('!') {
        Some(rest) => (true, rest.trim()),
        None => (false, trimmed),
    }
}

fn normalize_entity_type(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    lower
        .strip_prefix("minecraft:")
        .unwrap_or(&lower)
        .to_owned()
}

fn parse_finite_f64(raw: &str, name: &str) -> Result<f64, String> {
    let v: f64 = raw
        .trim()
        .parse()
        .map_err(|_| format!("Invalid number '{raw}' for '{name}'"))?;
    if !v.is_finite() {
        return Err(format!("Invalid number '{raw}' for '{name}'"));
    }
    Ok(v)
}

fn unquote_value(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix('"') {
        let mut out = String::new();
        let mut chars = rest.chars();
        let mut closed = false;
        while let Some(c) = chars.next() {
            match c {
                '"' => {
                    closed = true;
                    break;
                }
                '\\' => {
                    let Some(next) = chars.next() else {
                        return Err("Unclosed quoted string in selector".into());
                    };
                    out.push(next);
                }
                other => out.push(other),
            }
        }
        if !closed || !chars.as_str().trim().is_empty() {
            return Err(format!("Invalid quoted value '{trimmed}' in selector"));
        }
        Ok(out)
    } else {
        Ok(trimmed.to_owned())
    }
}

fn split_selector_args(inner: &str) -> Result<Vec<(String, String)>, String> {
    let trimmed = inner.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let mut parts = Vec::new();
    let mut start = 0;
    let mut in_quotes = false;
    let mut escaped = false;
    for (idx, ch) in trimmed.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if in_quotes {
            match ch {
                '\\' => escaped = true,
                '"' => in_quotes = false,
                _ => {}
            }
        } else {
            match ch {
                '"' => in_quotes = true,
                ',' => {
                    parts.push(&trimmed[start..idx]);
                    start = idx + 1;
                }
                _ => {}
            }
        }
    }
    if in_quotes {
        return Err("Unclosed quoted string in selector".into());
    }
    parts.push(&trimmed[start..]);

    let mut pairs = Vec::with_capacity(parts.len());
    for part in parts {
        let p = part.trim();
        if p.is_empty() {
            continue;
        }
        let Some((key, val)) = p.split_once('=') else {
            return Err(format!("Expected '=' for selector option '{p}'"));
        };
        let key = key.trim().to_ascii_lowercase();
        if key.is_empty() {
            return Err("Empty selector option key".into());
        }
        pairs.push((key, val.trim().to_owned()));
    }
    Ok(pairs)
}

/// All known selector option names (for tab completion).
pub const SELECTOR_OPTIONS: &[&str] = &[
    "type=",
    "name=",
    "distance=",
    "limit=",
    "sort=",
    "gamemode=",
    "x=",
    "y=",
    "z=",
];

/// All known entity type names in the server (for `@e[type=...]` tab completion).
pub const ENTITY_TYPES: &[&str] = &[
    "player",
    "item",
    "falling_block",
    "arrow",
    "snowball",
    "egg",
    "ender_pearl",
    "experience_orb",
    "chicken",
    "cow",
    "creeper",
    "pig",
    "sheep",
    "skeleton",
    "spider",
    "zombie",
];
