//! Command parsing, permission filtering, Brigadier command tree generation,
//! tab completion, and command dispatch.

mod admin;
mod basic;
mod enchant_cmd;
mod extra;
mod gameplay;
pub mod items;
pub mod parser;
pub mod selector;
pub mod tree;

use std::sync::Arc;

use tokio::sync::watch;
use tracing::{info, warn};
use uuid::Uuid;

use crate::{
    Config,
    admin::AdminStore,
    chat,
    entities::EntityManager,
    game_state::GameState,
    players::PlayerRegistry,
    text::{Color, Text},
    world::World,
};

pub use tree::{commands_packet, suggest};

/// Shared server handles needed to execute commands.
#[derive(Clone)]
pub struct CommandContext {
    pub config: Arc<Config>,
    pub world: Arc<World>,
    pub players: Arc<PlayerRegistry>,
    pub entities: Arc<EntityManager>,
    pub game: Arc<GameState>,
    pub admin: Arc<AdminStore>,
    pub shutdown: watch::Sender<bool>,
}

/// Who invoked a command.
#[derive(Clone, Debug)]
pub enum CommandSender {
    Player {
        entity_id: i32,
        #[allow(dead_code)]
        uuid: Uuid,
        username: String,
        permission_level: u8,
    },
    Console,
}

impl CommandSender {
    pub fn name(&self) -> &str {
        match self {
            Self::Player { username, .. } => username,
            Self::Console => "Server",
        }
    }

    pub fn permission_level(&self) -> u8 {
        match self {
            Self::Player {
                permission_level, ..
            } => *permission_level,
            Self::Console => 4,
        }
    }

    pub fn entity_id(&self) -> Option<i32> {
        match self {
            Self::Player { entity_id, .. } => Some(*entity_id),
            Self::Console => None,
        }
    }
}

/// One feedback line produced by a command, both as a rich Minecraft [`Text`]
/// component and as plain text for server console logging.
#[derive(Clone, Debug)]
pub struct Feedback {
    pub component: Text,
    pub plain: String,
    pub is_error: bool,
}

impl Feedback {
    pub fn ok(message: impl Into<String>) -> Self {
        let plain = message.into();
        Self {
            component: Text::plain(&plain),
            plain,
            is_error: false,
        }
    }

    pub fn styled(component: Text, plain: impl Into<String>) -> Self {
        Self {
            component,
            plain: plain.into(),
            is_error: false,
        }
    }

    pub fn error(message: impl Into<String>) -> Self {
        let plain = message.into();
        Self {
            component: Text::plain(&plain).color(Color::Red),
            plain,
            is_error: true,
        }
    }
}

pub type CommandOutput = Result<Vec<Feedback>, String>;

pub struct CommandSpec {
    pub name: &'static str,
    pub aliases: &'static [&'static str],
    pub min_level: u8,
    pub usage: &'static str,
    pub summary: &'static str,
}

pub const COMMAND_SPECS: &[CommandSpec] = &[
    // Level 0 (everyone)
    CommandSpec {
        name: "help",
        aliases: &[],
        min_level: 0,
        usage: "help [command]",
        summary: "Show available commands",
    },
    CommandSpec {
        name: "list",
        aliases: &[],
        min_level: 0,
        usage: "list",
        summary: "List online players",
    },
    CommandSpec {
        name: "msg",
        aliases: &["tell", "w"],
        min_level: 0,
        usage: "msg <player> <message>",
        summary: "Send a private message",
    },
    CommandSpec {
        name: "me",
        aliases: &[],
        min_level: 0,
        usage: "me <action>",
        summary: "Broadcast an emote action",
    },
    CommandSpec {
        name: "kill",
        aliases: &[],
        min_level: 0,
        usage: "kill [player]",
        summary: "Kill yourself (or another player if op)",
    },
    // Level 2 (gamemaster)
    CommandSpec {
        name: "tps",
        aliases: &[],
        min_level: 2,
        usage: "tps",
        summary: "Show tick rates and 95th percentile timings over the last minute",
    },
    CommandSpec {
        name: "seed",
        aliases: &[],
        min_level: 2,
        usage: "seed",
        summary: "Display the world seed",
    },
    CommandSpec {
        name: "gamemode",
        aliases: &[],
        min_level: 2,
        usage: "gamemode <mode> [player]",
        summary: "Set a player's game mode",
    },
    CommandSpec {
        name: "tp",
        aliases: &["teleport"],
        min_level: 2,
        usage: "tp <player|x y z> [destination|x y z]",
        summary: "Teleport a player",
    },
    CommandSpec {
        name: "give",
        aliases: &[],
        min_level: 2,
        usage: "give <player> <item> [count]",
        summary: "Give items to a player",
    },
    CommandSpec {
        name: "enchant",
        aliases: &[],
        min_level: 2,
        usage: "enchant <targets> <enchantment> [level]",
        summary: "Enchant the held item of players",
    },
    CommandSpec {
        name: "time",
        aliases: &[],
        min_level: 2,
        usage: "time <set|add|query> <value>",
        summary: "Change or query the world time",
    },
    CommandSpec {
        name: "weather",
        aliases: &[],
        min_level: 2,
        usage: "weather <clear|rain|thunder> [duration]",
        summary: "Set the weather",
    },
    CommandSpec {
        name: "difficulty",
        aliases: &[],
        min_level: 2,
        usage: "difficulty [peaceful|easy|normal|hard]",
        summary: "Query or set the difficulty",
    },
    CommandSpec {
        name: "gamerule",
        aliases: &[],
        min_level: 2,
        usage: "gamerule <rule> [value]",
        summary: "Query or change a game rule",
    },
    CommandSpec {
        name: "say",
        aliases: &[],
        min_level: 2,
        usage: "say <message>",
        summary: "Broadcast a server announcement",
    },
    CommandSpec {
        name: "clear",
        aliases: &[],
        min_level: 2,
        usage: "clear [player]",
        summary: "Clear a player's inventory",
    },
    CommandSpec {
        name: "summon",
        aliases: &[],
        min_level: 2,
        usage: "summon <entity> [x y z]",
        summary: "Summon an entity",
    },
    CommandSpec {
        name: "experience",
        aliases: &["xp"],
        min_level: 2,
        usage: "experience <add|set> <targets> <amount> [points|levels]",
        summary: "Add or set a player's experience",
    },
    CommandSpec {
        name: "setblock",
        aliases: &[],
        min_level: 2,
        usage: "setblock <x> <y> <z> <block> [replace|destroy|keep]",
        summary: "Set a block at a position",
    },
    CommandSpec {
        name: "fill",
        aliases: &[],
        min_level: 2,
        usage: "fill <from> <to> <block> [replace|destroy|keep|hollow|outline]",
        summary: "Fill a region with a block",
    },
    CommandSpec {
        name: "clone",
        aliases: &[],
        min_level: 2,
        usage: "clone <begin> <end> <destination> [replace|masked] [normal|force]",
        summary: "Copy block states in a region",
    },
    CommandSpec {
        name: "locate",
        aliases: &[],
        min_level: 2,
        usage: "locate structure <structure>",
        summary: "Search nearby Overworld structure starts",
    },
    CommandSpec {
        name: "execute",
        aliases: &[],
        min_level: 2,
        usage: "execute <if|unless> block <pos> <block> run <command>",
        summary: "Run a command conditionally on a block state",
    },
    CommandSpec {
        name: "data",
        aliases: &[],
        min_level: 2,
        usage: "data get block <pos>",
        summary: "Read sign text at a block position",
    },
    CommandSpec {
        name: "effect",
        aliases: &[],
        min_level: 2,
        usage: "effect <give|clear> <targets> <effect> [seconds] [amplifier] [hideParticles]",
        summary: "Give or clear status effects",
    },
    CommandSpec {
        name: "spawnpoint",
        aliases: &[],
        min_level: 2,
        usage: "spawnpoint [targets] [x y z] [angle]",
        summary: "Set a player's respawn point",
    },
    CommandSpec {
        name: "setworldspawn",
        aliases: &[],
        min_level: 2,
        usage: "setworldspawn [x y z] [angle]",
        summary: "Set the world spawn point",
    },
    CommandSpec {
        name: "tellraw",
        aliases: &[],
        min_level: 2,
        usage: "tellraw <targets> <message>",
        summary: "Send a JSON text message to players",
    },
    CommandSpec {
        name: "title",
        aliases: &[],
        min_level: 2,
        usage: "title <targets> <clear|reset|title|subtitle|actionbar|times> [...]",
        summary: "Display screen titles to players",
    },
    // Level 3 (admin)
    CommandSpec {
        name: "kick",
        aliases: &[],
        min_level: 3,
        usage: "kick <player> [reason]",
        summary: "Kick a player from the server",
    },
    CommandSpec {
        name: "ban",
        aliases: &[],
        min_level: 3,
        usage: "ban <player> [reason]",
        summary: "Ban a player by name",
    },
    CommandSpec {
        name: "ban-ip",
        aliases: &[],
        min_level: 3,
        usage: "ban-ip <ip|player> [reason]",
        summary: "Ban an IP address",
    },
    CommandSpec {
        name: "pardon",
        aliases: &[],
        min_level: 3,
        usage: "pardon <player>",
        summary: "Unban a player",
    },
    CommandSpec {
        name: "pardon-ip",
        aliases: &[],
        min_level: 3,
        usage: "pardon-ip <ip>",
        summary: "Unban an IP address",
    },
    CommandSpec {
        name: "banlist",
        aliases: &[],
        min_level: 3,
        usage: "banlist [players|ips]",
        summary: "Display the ban list",
    },
    CommandSpec {
        name: "whitelist",
        aliases: &[],
        min_level: 3,
        usage: "whitelist <on|off|add|remove|list|reload>",
        summary: "Manage the server whitelist",
    },
    CommandSpec {
        name: "op",
        aliases: &[],
        min_level: 3,
        usage: "op <player>",
        summary: "Grant operator status",
    },
    CommandSpec {
        name: "deop",
        aliases: &[],
        min_level: 3,
        usage: "deop <player>",
        summary: "Revoke operator status",
    },
    // Level 4 (owner)
    CommandSpec {
        name: "save-all",
        aliases: &[],
        min_level: 4,
        usage: "save-all",
        summary: "Save the world and online players to disk",
    },
    CommandSpec {
        name: "stop",
        aliases: &[],
        min_level: 4,
        usage: "stop",
        summary: "Stop the server cleanly",
    },
];

/// Returns all command names (including aliases) visible to `permission_level`.
pub fn visible_command_names(permission_level: u8) -> Vec<&'static str> {
    let mut names = Vec::new();
    for spec in COMMAND_SPECS {
        if permission_level >= spec.min_level {
            names.push(spec.name);
            names.extend_from_slice(spec.aliases);
        }
    }
    names
}

/// Parses and executes a command line (with or without a leading `/`), returning
/// feedback messages. Does not automatically deliver feedback; use [`execute`]
/// to both dispatch and send feedback to the player or console.
pub async fn dispatch(
    ctx: &CommandContext,
    sender: &CommandSender,
    raw_input: &str,
) -> Vec<Feedback> {
    let trimmed = raw_input.trim();
    let stripped = trimmed.strip_prefix('/').unwrap_or(trimmed).trim();
    if stripped.is_empty() {
        return Vec::new();
    }
    let tokens = match parser::tokenize(stripped) {
        Ok(tokens) => tokens,
        Err(error) => return vec![Feedback::error(error.to_string())],
    };
    if tokens.is_empty() {
        return Vec::new();
    }
    let cmd_name = tokens[0].value.to_ascii_lowercase();
    let Some(spec) = COMMAND_SPECS
        .iter()
        .find(|s| s.name == cmd_name || s.aliases.contains(&cmd_name.as_str()))
    else {
        return vec![Feedback::error(format!(
            "Unknown or incomplete command, see below for error: '{cmd_name}'"
        ))];
    };
    if sender.permission_level() < spec.min_level {
        return vec![Feedback::error(
            "You do not have permission to use this command",
        )];
    }

    if spec.name == "execute" {
        if tokens.len() < 9 || tokens[2].value != "block" || tokens[7].value != "run" {
            return vec![Feedback::error("Usage: /execute <if|unless> block <pos> <block> run <command>")];
        }
        if !matches!(tokens[1].value.as_str(), "if" | "unless") {
            return vec![Feedback::error("Expected if or unless")];
        }
        let passed = match extra::execute_block_condition(ctx, sender, &tokens[3..7]) {
            Ok(value) => value,
            Err(error) => return vec![Feedback::error(error)],
        };
        if passed != (tokens[1].value == "if") {
            return vec![Feedback::error("Conditional check failed")];
        }
        if tokens[8].value.trim_start_matches('/').eq_ignore_ascii_case("execute") {
            return vec![Feedback::error("Nested execute is not supported")];
        }
        return Box::pin(dispatch(ctx, sender, &stripped[tokens[8].start..])).await;
    }

    let args = &tokens[1..];
    let result: CommandOutput = match spec.name {
        "help" => basic::cmd_help(sender, args),
        "list" => basic::cmd_list(ctx),
        "tps" => Ok(vec![Feedback::ok(format!(
            "Last 60s | Clock: {} | Entities: {} | Blocks: {}",
            ctx.game.clock_stats.summary(),
            ctx.game.entity_stats.summary(),
            ctx.game.block_stats.summary(),
        ))]),
        "msg" => basic::cmd_msg(ctx, sender, stripped, &tokens),
        "me" => basic::cmd_me(ctx, sender, stripped, &tokens),
        "kill" => basic::cmd_kill(ctx, sender, args),
        "seed" => gameplay::cmd_seed(ctx),
        "gamemode" => gameplay::cmd_gamemode(ctx, sender, args),
        "tp" => gameplay::cmd_tp(ctx, sender, args),
        "give" => gameplay::cmd_give(ctx, sender, args),
        "enchant" => enchant_cmd::cmd_enchant(ctx, sender, args),
        "time" => gameplay::cmd_time(ctx, args),
        "weather" => gameplay::cmd_weather(ctx, args),
        "difficulty" => gameplay::cmd_difficulty(ctx, args),
        "gamerule" => gameplay::cmd_gamerule(ctx, args),
        "say" => gameplay::cmd_say(ctx, sender, stripped, &tokens),
        "clear" => gameplay::cmd_clear(ctx, sender, args),
        "summon" => gameplay::cmd_summon(ctx, sender, args),
        "experience" => gameplay::cmd_experience(ctx, sender, args),
        "setblock" => extra::cmd_setblock(ctx, sender, args),
        "fill" => extra::cmd_fill(ctx, sender, args).await,
        "clone" => extra::cmd_clone(ctx, sender, args),
        "locate" => extra::cmd_locate(ctx, sender, args).await,
        "data" => extra::cmd_data(ctx, sender, args),
        "effect" => extra::cmd_effect(ctx, sender, args),
        "spawnpoint" => extra::cmd_spawnpoint(ctx, sender, args),
        "setworldspawn" => extra::cmd_setworldspawn(ctx, sender, args),
        "tellraw" => extra::cmd_tellraw(ctx, sender, stripped, &tokens),
        "title" => extra::cmd_title(ctx, sender, stripped, &tokens),
        "kick" => admin::cmd_kick(ctx, sender, stripped, &tokens),
        "ban" => admin::cmd_ban(ctx, sender, stripped, &tokens),
        "ban-ip" => admin::cmd_ban_ip(ctx, sender, stripped, &tokens),
        "pardon" => admin::cmd_pardon(ctx, args),
        "pardon-ip" => admin::cmd_pardon_ip(ctx, args),
        "banlist" => admin::cmd_banlist(ctx, args),
        "whitelist" => admin::cmd_whitelist(ctx, args),
        "op" => admin::cmd_op(ctx, args),
        "deop" => admin::cmd_deop(ctx, args),
        "save-all" => admin::cmd_save_all(ctx).await,
        "stop" => admin::cmd_stop(ctx),
        _ => Err(format!("Unknown command: '{cmd_name}'")),
    };

    match result {
        Ok(messages) => messages,
        Err(error) => vec![Feedback::error(error)],
    }
}

/// Dispatches a command and delivers feedback to the invoking player (via
/// System Chat) or logs it to the server console via `tracing`.
pub async fn execute(ctx: &CommandContext, sender: &CommandSender, raw_input: &str) {
    let trimmed = raw_input.trim();
    if trimmed.is_empty() {
        return;
    }
    if let CommandSender::Player { username, .. } = sender {
        info!(player = username, "issued server command: /{trimmed}");
    }
    let feedback = dispatch(ctx, sender, trimmed).await;
    match sender {
        CommandSender::Player { entity_id, .. } => {
            for line in feedback {
                chat::send_component(&ctx.players, *entity_id, &line.component);
            }
        }
        CommandSender::Console => {
            for line in feedback {
                if line.is_error {
                    warn!("{}", line.plain);
                } else {
                    info!("{}", line.plain);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::net::IpAddr;

    use mc_protocol::play::{CommandNodeKind, encode_commands};

    use super::{tree::build_command_tree, *};
    use crate::{
        game_state::{Difficulty, GameMode, LevelState, WeatherKind},
        players::{CommandReceiver, JoinInfo, PacketReceiver, PlayerCommand},
    };

    fn test_ctx() -> (CommandContext, watch::Receiver<bool>) {
        let (shutdown, shutdown_rx) = watch::channel(false);
        let players = Arc::new(PlayerRegistry::new());
        let game = GameState::in_memory(LevelState::default());
        let world = Arc::new(
            crate::world::World::open(crate::config::WorldConfig {
                path: std::env::temp_dir().join(format!("rustmc-cmd-{}", rand::random::<u64>())),
                ..crate::config::WorldConfig::default()
            })
            .unwrap(),
        );
        let entities = EntityManager::with_game(players.clone(), world.clone(), game.clone());
        let ctx = CommandContext {
            config: Arc::new(Config::default()),
            world,
            players,
            entities,
            game,
            admin: AdminStore::in_memory(false, 4),
            shutdown,
        };
        (ctx, shutdown_rx)
    }

    #[tokio::test]
    async fn bounded_admin_commands_enforce_permissions_and_preserve_data() {
        let (ctx, _) = test_ctx();
        let visitor = CommandSender::Player { entity_id: 999, uuid: Uuid::from_u128(999), username: "Visitor".into(), permission_level: 0 };
        for command in ["clone 0 200 0 0 200 0 2 200 0", "locate structure village_plains", "data get block 0 200 0", "execute if block 0 200 0 stone run list"] {
            assert!(dispatch(&ctx, &visitor, command).await[0].is_error);
        }
        let console = CommandSender::Console;
        assert!(!dispatch(&ctx, &console, "setblock 0 200 0 stone").await[0].is_error);
        assert!(!dispatch(&ctx, &console, "clone 0 200 0 0 200 0 2 200 0").await[0].is_error);
        assert_eq!(ctx.world.block_state_sync(0, 200, 0).unwrap(), ctx.world.block_state_sync(2, 200, 0).unwrap());
        assert!(dispatch(&ctx, &console, "clone 0 200 0 2 200 0 1 200 0").await[0].is_error);
        assert!(!dispatch(&ctx, &console, "execute if block 2 200 0 stone run list").await[0].is_error);
        assert!(dispatch(&ctx, &console, "execute unless block 2 200 0 stone run list").await[0].is_error);
        assert!(dispatch(&ctx, &console, "execute if block 2 200 0 stone run execute if block 2 200 0 stone run list").await[0].is_error);
        assert!(dispatch(&ctx, &console, "data get block 2 200 0").await[0].is_error);
        assert!(dispatch(&ctx, &console, "locate structure definitely_unknown").await[0].is_error);
        assert!(!visible_command_names(0).contains(&"clone"));
        assert!(visible_command_names(2).contains(&"clone"));
    }

    fn join_player(
        ctx: &CommandContext,
        name: &str,
        id_seed: u128,
        ip: &str,
    ) -> (i32, Uuid, PacketReceiver, CommandReceiver) {
        let entity_id = ctx.players.allocate_entity_id();
        let uuid = Uuid::from_u128(id_seed);
        let (pkt_rx, cmd_rx) = ctx
            .players
            .join_with_commands(
                JoinInfo {
                    entity_id,
                    uuid,
                    username: name.to_owned(),
                    properties: Vec::new(),
                    game_mode: 0,
                    x: 10.0,
                    y: 65.0,
                    z: -20.0,
                    yaw: 45.0,
                    pitch: 0.0,
                },
                Some(ip.parse::<IpAddr>().unwrap()),
            )
            .unwrap();
        (entity_id, uuid, pkt_rx, cmd_rx)
    }

    #[tokio::test]
    async fn save_all_reports_closed_and_unresponsive_player_connections() {
        let (ctx, _shutdown_rx) = test_ctx();
        let (_, _, _closed_packets, closed) = join_player(&ctx, "Gone", 1, "127.0.0.1");
        let (_, _, _pending_packets, pending) = join_player(&ctx, "Busy", 2, "127.0.0.1");
        drop(closed);

        let feedback = dispatch(&ctx, &CommandSender::Console, "save-all").await;
        drop(pending);
        assert_eq!(feedback.len(), 1);
        assert!(feedback[0].is_error);
        assert_eq!(
            feedback[0].plain,
            "Could not save players: Gone (connection closed before confirming the save), Busy (save timed out)"
        );
        std::fs::remove_dir_all(ctx.world.root()).unwrap();
    }

    #[test]
    fn parser_handles_quoted_strings_relative_coords_and_errors() {
        let tokens = parser::tokenize(r#"kick "Steve" "Stop \"griefing\" \\ now""#).unwrap();
        assert_eq!(tokens.len(), 3);
        assert_eq!(tokens[0].value, "kick");
        assert_eq!(tokens[1].value, "Steve");
        assert_eq!(tokens[2].value, r#"Stop "griefing" \ now"#);

        assert_eq!(
            parser::tokenize(r#"say "unclosed"#),
            Err(parser::ParseError::UnclosedQuote)
        );
        assert_eq!(
            parser::tokenize(r#"say "bad\xescape""#),
            Err(parser::ParseError::InvalidEscape('x'))
        );
        assert_eq!(
            parser::tokenize(r#"say "a"b"#),
            Err(parser::ParseError::ExpectedWhitespace)
        );

        assert_eq!(parser::parse_coord("~", Some(10.0)).unwrap(), 10.0);
        assert_eq!(parser::parse_coord("~5.5", Some(10.0)).unwrap(), 15.5);
        assert_eq!(parser::parse_coord("~-2.5", Some(10.0)).unwrap(), 7.5);
        assert_eq!(parser::parse_coord("42.25", None).unwrap(), 42.25);
        assert_eq!(
            parser::parse_coord("~1", None),
            Err(parser::ParseError::RelativeRequiresPosition)
        );
        assert!(matches!(
            parser::parse_coord("~abc", Some(0.0)),
            Err(parser::ParseError::InvalidCoordinate(_))
        ));

        assert_eq!(parser::parse_time_ticks("1000").unwrap(), 1000);
        assert_eq!(parser::parse_time_ticks("2d").unwrap(), 48_000);
        assert_eq!(parser::parse_time_ticks("10s").unwrap(), 200);
        assert_eq!(parser::parse_weather_duration_ticks("60").unwrap(), 1200);
        assert_eq!(parser::parse_weather_duration_ticks("100t").unwrap(), 100);
    }

    #[test]
    fn command_tree_filters_by_permission_level_and_encodes() {
        let root_literals = |level: u8| -> Vec<String> {
            let nodes = build_command_tree(level);
            // Verify the tree encodes cleanly into the protocol packet.
            let encoded = encode_commands(&nodes, 0).unwrap();
            assert!(!encoded.is_empty());
            nodes[0]
                .children
                .iter()
                .map(|&idx| match &nodes[idx as usize].kind {
                    CommandNodeKind::Literal { name } => name.clone(),
                    other => panic!("expected literal under root, got {other:?}"),
                })
                .collect()
        };

        let lvl0 = root_literals(0);
        assert!(lvl0.contains(&"help".to_owned()));
        assert!(lvl0.contains(&"msg".to_owned()));
        assert!(lvl0.contains(&"tell".to_owned()));
        assert!(lvl0.contains(&"w".to_owned()));
        assert!(lvl0.contains(&"kill".to_owned()));
        assert!(!lvl0.contains(&"seed".to_owned()));
        assert!(!lvl0.contains(&"gamemode".to_owned()));
        assert!(!lvl0.contains(&"kick".to_owned()));
        assert!(!lvl0.contains(&"stop".to_owned()));

        let lvl2 = root_literals(2);
        assert!(lvl2.contains(&"seed".to_owned()));
        assert!(lvl2.contains(&"gamemode".to_owned()));
        assert!(lvl2.contains(&"tp".to_owned()));
        assert!(lvl2.contains(&"teleport".to_owned()));
        assert!(lvl2.contains(&"give".to_owned()));
        assert!(!lvl2.contains(&"kick".to_owned()));
        assert!(!lvl2.contains(&"stop".to_owned()));

        let lvl3 = root_literals(3);
        assert!(lvl3.contains(&"kick".to_owned()));
        assert!(lvl3.contains(&"ban".to_owned()));
        assert!(lvl3.contains(&"whitelist".to_owned()));
        assert!(lvl3.contains(&"op".to_owned()));
        assert!(!lvl3.contains(&"stop".to_owned()));

        let lvl4 = root_literals(4);
        assert!(lvl4.contains(&"save-all".to_owned()));
        assert!(lvl4.contains(&"stop".to_owned()));
    }

    #[tokio::test]
    async fn permission_filtering_and_gameplay_commands() {
        let (ctx, mut shutdown_rx) = test_ctx();
        let (alice_id, alice_uuid, _alice_pkt, mut alice_cmd) =
            join_player(&ctx, "Alice", 1, "127.0.0.1");
        let (bob_id, bob_uuid, _bob_pkt, mut bob_cmd) = join_player(&ctx, "Bob", 2, "10.0.0.2");

        let player_lvl0 = CommandSender::Player {
            entity_id: alice_id,
            uuid: alice_uuid,
            username: "Alice".into(),
            permission_level: 0,
        };
        let player_lvl2 = CommandSender::Player {
            entity_id: alice_id,
            uuid: alice_uuid,
            username: "Alice".into(),
            permission_level: 2,
        };
        let _ = bob_id;
        let _ = bob_uuid;

        // Level 0 cannot run /gamemode, /seed, /stop, or /kill Bob.
        for denied in ["gamemode creative", "seed", "tps", "stop", "kill Bob"] {
            let out = dispatch(&ctx, &player_lvl0, denied).await;
            assert!(
                out.len() == 1 && out[0].is_error,
                "expected error for '{denied}'"
            );
        }

        let out = dispatch(&ctx, &player_lvl2, "tps").await;
        assert!(!out[0].is_error && out[0].plain.contains("Entities"));

        // Level 0 CAN kill self.
        let out = dispatch(&ctx, &player_lvl0, "kill").await;
        assert!(!out[0].is_error);
        assert!(matches!(alice_cmd.try_recv().unwrap(), PlayerCommand::Kill));

        // Level 2 can change Bob's gamemode, teleport with ~ relative coords, and give items.
        let out = dispatch(&ctx, &player_lvl2, "gamemode creative Bob").await;
        assert!(!out[0].is_error);
        assert!(matches!(
            bob_cmd.try_recv().unwrap(),
            PlayerCommand::SetGameMode(GameMode::Creative)
        ));

        let out = dispatch(&ctx, &player_lvl2, "tp Bob ~5 ~-1 ~10").await;
        assert!(!out[0].is_error);
        match bob_cmd.try_recv().unwrap() {
            PlayerCommand::Teleport { x, y, z, .. } => {
                assert_eq!((x, y, z), (15.0, 64.0, -10.0));
            }
            other => panic!("expected teleport, got {other:?}"),
        }

        let out = dispatch(&ctx, &player_lvl2, "give Bob minecraft:stone 32").await;
        assert!(!out[0].is_error);
        assert!(matches!(
            bob_cmd.try_recv().unwrap(),
            PlayerCommand::Give {
                item_id: 1,
                count: 32
            }
        ));

        // Time, weather, difficulty, gamerule.
        assert!(!dispatch(&ctx, &player_lvl2, "time set noon").await[0].is_error);
        assert_eq!(ctx.game.snapshot().day_time(), 6000);
        assert!(!dispatch(&ctx, &player_lvl2, "weather thunder 30").await[0].is_error);
        assert_eq!(ctx.game.snapshot().weather.kind(), WeatherKind::Thunder);
        assert!(!dispatch(&ctx, &player_lvl2, "difficulty hard").await[0].is_error);
        assert_eq!(ctx.game.difficulty(), Difficulty::Hard);
        assert!(!dispatch(&ctx, &player_lvl2, "gamerule keepInventory true").await[0].is_error);
        assert!(ctx.game.snapshot().rules.keep_inventory());

        // Console (level 4) can ban-ip by player name and stop the server.
        let out = dispatch(&ctx, &CommandSender::Console, "ban-ip Bob spam").await;
        assert!(!out[0].is_error);
        assert!(matches!(
            bob_cmd.try_recv().unwrap(),
            PlayerCommand::Kick(_)
        ));

        let out = dispatch(&ctx, &CommandSender::Console, "stop").await;
        assert!(!out[0].is_error);
        assert!(*shutdown_rx.borrow_and_update());
    }

    #[test]
    fn tab_complete_suggests_players_and_respects_permissions() {
        let (ctx, _) = test_ctx();
        let (alice_id, alice_uuid, _, _) = join_player(&ctx, "Alice", 1, "127.0.0.1");
        let _ = join_player(&ctx, "Alex", 2, "127.0.0.1");
        let _ = join_player(&ctx, "Bob", 3, "127.0.0.1");

        let sender0 = CommandSender::Player {
            entity_id: alice_id,
            uuid: alice_uuid,
            username: "Alice".into(),
            permission_level: 0,
        };
        let (start, len, matches) = suggest(&ctx, &sender0, "/msg Al");
        assert_eq!((start, len), (5, 2));
        let names: Vec<&str> = matches.iter().map(|m| m.text.as_str()).collect();
        assert_eq!(names, vec!["Alex", "Alice"]);

        // Non-op gets no suggestions for /gamemode.
        let (_, _, gm_matches) = suggest(&ctx, &sender0, "/gamemode ");
        assert!(gm_matches.is_empty());

        // Console (op 4) gets gamemodes and gamerules.
        let (_, _, gm_matches) = suggest(&ctx, &CommandSender::Console, "/gamemode c");
        assert_eq!(gm_matches.len(), 1);
        assert_eq!(gm_matches[0].text, "creative");

        let (_, _, mob_matches) = suggest(&ctx, &CommandSender::Console, "/summon c");
        let mob_names: Vec<&str> = mob_matches.iter().map(|m| m.text.as_str()).collect();
        for expected in ["chicken", "cow", "creeper"] {
            assert!(mob_names.contains(&expected), "{mob_names:?}");
        }
        assert!(mob_names.iter().all(|n| n.starts_with('c')));
    }

    #[tokio::test]
    async fn summon_command_parses_entities_coords_and_permissions() {
        let (ctx, _) = test_ctx();
        let (alice_id, alice_uuid, _, _) = join_player(&ctx, "Alice", 1, "127.0.0.1");
        let player_lvl0 = CommandSender::Player {
            entity_id: alice_id,
            uuid: alice_uuid,
            username: "Alice".into(),
            permission_level: 0,
        };
        let player_lvl2 = CommandSender::Player {
            entity_id: alice_id,
            uuid: alice_uuid,
            username: "Alice".into(),
            permission_level: 2,
        };

        // Level 0 denied; tree hides summon at level 0 and exposes it at level 2.
        assert!(dispatch(&ctx, &player_lvl0, "summon cow").await[0].is_error);
        let tree0 = build_command_tree(0);
        let tree2 = build_command_tree(2);
        let has_summon = |nodes: &[mc_protocol::play::CommandNode]| {
            nodes[0].children.iter().any(|&idx| {
                matches!(&nodes[idx as usize].kind, CommandNodeKind::Literal { name } if name == "summon")
            })
        };
        assert!(!has_summon(&tree0));
        assert!(has_summon(&tree2));

        // Default position = player position (10, 65, -20).
        let out = dispatch(&ctx, &player_lvl2, "summon minecraft:cow").await;
        assert!(!out[0].is_error, "{}", out[0].plain);
        assert_eq!(ctx.entities.len(), 1);
        let nearby = ctx.entities.nearby([10.0, 65.0, -20.0], 0.1);
        assert_eq!(nearby.len(), 1);

        // Relative coordinates (~2 ~1 ~-3 -> 12, 66, -23).
        let out = dispatch(&ctx, &player_lvl2, "summon sheep ~2 ~1 ~-3").await;
        assert!(!out[0].is_error, "{}", out[0].plain);
        assert_eq!(ctx.entities.nearby([12.0, 66.0, -23.0], 0.1).len(), 1);

        // Console requires explicit coordinates.
        assert!(dispatch(&ctx, &CommandSender::Console, "summon zombie").await[0].is_error);
        let out = dispatch(&ctx, &CommandSender::Console, "summon zombie 5 65 5").await;
        assert!(!out[0].is_error, "{}", out[0].plain);
        assert_eq!(ctx.entities.nearby([5.0, 65.0, 5.0], 0.1).len(), 1);

        // Invalid entity name or wrong arg count fails cleanly.
        assert!(dispatch(&ctx, &player_lvl2, "summon dragon").await[0].is_error);
        assert!(dispatch(&ctx, &player_lvl2, "summon cow 1 2").await[0].is_error);
    }

    #[tokio::test]
    async fn xp_and_experience_commands_validate_and_dispatch() {
        let (ctx, _) = test_ctx();
        let (alice_id, alice_uuid, _pkt, mut alice_cmd) =
            join_player(&ctx, "Alice", 1, "127.0.0.1");
        let lvl0 = CommandSender::Player {
            entity_id: alice_id,
            uuid: alice_uuid,
            username: "Alice".into(),
            permission_level: 0,
        };
        let lvl2 = CommandSender::Player {
            entity_id: alice_id,
            uuid: alice_uuid,
            username: "Alice".into(),
            permission_level: 2,
        };

        assert!(dispatch(&ctx, &lvl0, "xp add Alice 10").await[0].is_error);
        assert!(!dispatch(&ctx, &lvl2, "xp add Alice 50").await[0].is_error);
        assert!(matches!(
            alice_cmd.try_recv().unwrap(),
            PlayerCommand::Experience(crate::experience::XpAction::AddPoints(50))
        ));
        assert!(!dispatch(&ctx, &lvl2, "experience set Alice 10 levels").await[0].is_error);
        assert!(matches!(
            alice_cmd.try_recv().unwrap(),
            PlayerCommand::Experience(crate::experience::XpAction::SetLevels(10))
        ));
        assert!(dispatch(&ctx, &lvl2, "xp set Alice -5 points").await[0].is_error);
    }

    fn join_player_at(
        ctx: &CommandContext,
        name: &str,
        id_seed: u128,
        game_mode: u8,
        pos: [f64; 3],
    ) -> (i32, Uuid, PacketReceiver, CommandReceiver) {
        let entity_id = ctx.players.allocate_entity_id();
        let uuid = Uuid::from_u128(id_seed);
        let (pkt_rx, cmd_rx) = ctx
            .players
            .join_with_commands(
                JoinInfo {
                    entity_id,
                    uuid,
                    username: name.to_owned(),
                    properties: Vec::new(),
                    game_mode,
                    x: pos[0],
                    y: pos[1],
                    z: pos[2],
                    yaw: 0.0,
                    pitch: 0.0,
                },
                None,
            )
            .unwrap();
        (entity_id, uuid, pkt_rx, cmd_rx)
    }

    #[tokio::test]
    async fn selector_parsing_and_resolution_sort_limit_distance_and_filters() {
        let (ctx, _) = test_ctx();
        let (alice_id, alice_uuid, _ap, _ac) =
            join_player_at(&ctx, "Alice", 1, 0, [0.0, 65.0, 0.0]);
        let (_bob_id, _, _bp, _bc) = join_player_at(&ctx, "Bob", 2, 1, [4.0, 65.0, 0.0]);
        let (_carol_id, _, _cp, _cc) = join_player_at(&ctx, "Carol", 3, 0, [8.0, 65.0, 0.0]);
        let cow_near = ctx.entities.spawn_mob(crate::mobs::MobKind::Cow, [2.0, 65.0, 0.0], true);
        let cow_far = ctx.entities.spawn_mob(crate::mobs::MobKind::Cow, [12.0, 65.0, 0.0], true);
        let item_id = ctx
            .entities
            .spawn_item(crate::inventory::ItemStack::new(1, 1), [5.0, 65.0, 0.0], [0.0; 3], 0)
            .unwrap();

        let sender = CommandSender::Player {
            entity_id: alice_id,
            uuid: alice_uuid,
            username: "Alice".into(),
            permission_level: 2,
        };

        // Distance range parser validation
        assert!(selector::Selector::parse("@e[distance=-1..5]").is_err());
        assert!(selector::Selector::parse("@e[distance=10..3]").is_err());
        assert!(selector::Selector::parse("@e[limit=0]").is_err());
        assert!(selector::Selector::parse("@e[sort=invalid]").is_err());
        assert!(selector::Selector::parse("@z").is_err());

        // @s matches self; console @s returns empty.
        let s = selector::resolve_entities(&ctx, &sender, "@s").unwrap();
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].entity_id(), alice_id);
        assert!(selector::resolve_entities(&ctx, &CommandSender::Console, "@s").is_err());

        // @p picks nearest player (Alice at distance 0); with x=9 picks Carol.
        let p = selector::resolve_players(&ctx, &sender, Some("@p")).unwrap();
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].username, "Alice");
        let p_near_9 = selector::resolve_players(&ctx, &sender, Some("@p[x=9,y=65,z=0]")).unwrap();
        assert_eq!(p_near_9[0].username, "Carol");

        // @a with sort=furthest and limit=2 -> Carol (8), Bob (4).
        let furthest = selector::resolve_players(
            &ctx,
            &sender,
            Some("@a[sort=furthest,limit=2]"),
        )
        .unwrap();
        let names: Vec<&str> = furthest.iter().map(|p| p.username.as_str()).collect();
        assert_eq!(names, vec!["Carol", "Bob"]);

        // gamemode filter (positive and negated).
        let creative = selector::resolve_players(&ctx, &sender, Some("@a[gamemode=creative]")).unwrap();
        assert_eq!(creative.len(), 1);
        assert_eq!(creative[0].username, "Bob");
        let non_creative =
            selector::resolve_players(&ctx, &sender, Some("@a[gamemode=!creative,sort=nearest]"))
                .unwrap();
        let names: Vec<&str> = non_creative.iter().map(|p| p.username.as_str()).collect();
        assert_eq!(names, vec!["Alice", "Carol"]);

        // distance ranges: ..5, 3..10, 5..
        let within5 = selector::resolve_entities(&ctx, &sender, "@e[distance=..5,sort=nearest]").unwrap();
        let ids5: Vec<i32> = within5.iter().map(|t| t.entity_id()).collect();
        assert_eq!(ids5, vec![alice_id, cow_near, _bob_id, item_id]);

        let mid = selector::resolve_entities(&ctx, &sender, "@e[distance=3..10,sort=nearest]").unwrap();
        let ids_mid: Vec<i32> = mid.iter().map(|t| t.entity_id()).collect();
        assert_eq!(ids_mid, vec![_bob_id, item_id, _carol_id]);

        let far = selector::resolve_entities(&ctx, &sender, "@e[distance=5..,sort=nearest]").unwrap();
        let ids_far: Vec<i32> = far.iter().map(|t| t.entity_id()).collect();
        assert_eq!(ids_far, vec![item_id, _carol_id, cow_far]);

        // type= and type=! (including items and mobs)
        let cows = selector::resolve_entities(&ctx, &sender, "@e[type=minecraft:cow,sort=nearest]").unwrap();
        assert_eq!(cows.iter().map(|t| t.entity_id()).collect::<Vec<_>>(), vec![cow_near, cow_far]);

        let items_only = selector::resolve_entities(&ctx, &sender, "@e[type=item]").unwrap();
        assert_eq!(items_only.len(), 1);
        assert_eq!(items_only[0].entity_id(), item_id);

        let non_players = selector::resolve_entities(&ctx, &sender, "@e[type=!player]").unwrap();
        assert_eq!(non_players.len(), 3);

        // name= and @r
        let named = selector::resolve_players(&ctx, &sender, Some("@a[name=Bob]")).unwrap();
        assert_eq!(named.len(), 1);
        assert_eq!(named[0].username, "Bob");
        let random_one = selector::resolve_players(&ctx, &sender, Some("@r")).unwrap();
        assert_eq!(random_one.len(), 1);

        // Player-only commands reject @e; single-entity slots reject @a.
        assert!(selector::resolve_players(&ctx, &sender, Some("@e")).is_err());
        assert!(selector::resolve_entity(&ctx, &sender, "@a").is_err());
    }

    #[tokio::test]
    async fn selectors_plugged_into_commands_and_tab_suggestions() {
        let (ctx, _) = test_ctx();
        let (alice_id, alice_uuid, mut alice_pkt, mut alice_cmd) =
            join_player_at(&ctx, "Alice", 1, 0, [0.0, 65.0, 0.0]);
        let (_bob_id, _, mut bob_pkt, mut bob_cmd) =
            join_player_at(&ctx, "Bob", 2, 0, [4.0, 65.0, 0.0]);
        let cow_id = ctx.entities.spawn_mob(crate::mobs::MobKind::Cow, [3.0, 65.0, 0.0], true);
        let item_id = ctx
            .entities
            .spawn_item(crate::inventory::ItemStack::new(1, 1), [2.0, 65.0, 0.0], [0.0; 3], 0)
            .unwrap();
        // Drain join packets.
        while alice_pkt.try_recv().is_ok() {}
        while bob_pkt.try_recv().is_ok() {}

        let lvl2 = CommandSender::Player {
            entity_id: alice_id,
            uuid: alice_uuid,
            username: "Alice".into(),
            permission_level: 2,
        };

        // /gamemode @a
        assert!(!dispatch(&ctx, &lvl2, "gamemode creative @a").await[0].is_error);
        assert!(matches!(alice_cmd.try_recv().unwrap(), PlayerCommand::SetGameMode(GameMode::Creative)));
        assert!(matches!(bob_cmd.try_recv().unwrap(), PlayerCommand::SetGameMode(GameMode::Creative)));

        // /give @a stone 4
        assert!(!dispatch(&ctx, &lvl2, "give @a stone 4").await[0].is_error);
        assert!(matches!(alice_cmd.try_recv().unwrap(), PlayerCommand::Give { item_id: 1, count: 4 }));
        assert!(matches!(bob_cmd.try_recv().unwrap(), PlayerCommand::Give { item_id: 1, count: 4 }));

        // /clear @a
        assert!(!dispatch(&ctx, &lvl2, "clear @a").await[0].is_error);
        assert!(matches!(alice_cmd.try_recv().unwrap(), PlayerCommand::ClearInventory));
        assert!(matches!(bob_cmd.try_recv().unwrap(), PlayerCommand::ClearInventory));

        // /xp add @a 10 points
        assert!(!dispatch(&ctx, &lvl2, "xp add @a 10 points").await[0].is_error);
        assert!(matches!(
            alice_cmd.try_recv().unwrap(),
            PlayerCommand::Experience(crate::experience::XpAction::AddPoints(10))
        ));
        assert!(matches!(
            bob_cmd.try_recv().unwrap(),
            PlayerCommand::Experience(crate::experience::XpAction::AddPoints(10))
        ));

        // /msg @a hello
        let out = dispatch(&ctx, &lvl2, "msg @a hello").await;
        assert!(out.is_empty());
        assert!(bob_pkt.try_recv().is_ok());

        // /tp @e[type=cow] 20 70 30 moves the mob in EntityManager.
        let out = dispatch(&ctx, &lvl2, "tp @e[type=cow] 20 70 30").await;
        assert!(!out[0].is_error, "{}", out[0].plain);
        assert_eq!(ctx.entities.get(cow_id).unwrap().pos, [20.0, 70.0, 30.0]);

        // /kill @e[type=item] removes dropped item entity.
        let out = dispatch(&ctx, &lvl2, "kill @e[type=item]").await;
        assert!(!out[0].is_error, "{}", out[0].plain);
        assert!(ctx.entities.get(item_id).is_none());

        // Tab suggestions for @ selectors and selector options.
        let (_, _, at_kill) = suggest(&ctx, &lvl2, "/kill @");
        let kill_texts: Vec<&str> = at_kill.iter().map(|m| m.text.as_str()).collect();
        assert_eq!(kill_texts, vec!["@a", "@e", "@p", "@r", "@s"]);

        let (_, _, at_give) = suggest(&ctx, &lvl2, "/give @");
        let give_texts: Vec<&str> = at_give.iter().map(|m| m.text.as_str()).collect();
        assert_eq!(give_texts, vec!["@a", "@p", "@r", "@s"]);

        let (start, len, opt_keys) = suggest(&ctx, &lvl2, "/kill @e[ty");
        assert_eq!((start, len), (9, 2));
        assert_eq!(opt_keys.iter().map(|m| m.text.as_str()).collect::<Vec<_>>(), vec!["type="]);

        let (start, len, type_vals) = suggest(&ctx, &lvl2, "/kill @e[type=c");
        assert_eq!((start, len), (14, 1));
        assert_eq!(
            type_vals.iter().map(|m| m.text.as_str()).collect::<Vec<_>>(),
            vec!["chicken", "cow", "creeper"]
        );

        let (_, _, sort_vals) = suggest(&ctx, &lvl2, "/tp @a[sort=f");
        assert_eq!(
            sort_vals.iter().map(|m| m.text.as_str()).collect::<Vec<_>>(),
            vec!["furthest"]
        );
    }

    #[test]
    fn brigadier_entity_parser_flags_match_command_semantics() {
        use mc_protocol::play::ArgumentParser;

        let nodes = build_command_tree(3);
        let child_by_name = |parent: usize, target: &str| -> usize {
            nodes[parent]
                .children
                .iter()
                .copied()
                .map(|i| i as usize)
                .find(|&idx| match &nodes[idx].kind {
                    CommandNodeKind::Literal { name } | CommandNodeKind::Argument { name, .. } => {
                        name == target
                    }
                    CommandNodeKind::Root => false,
                })
                .unwrap_or_else(|| panic!("missing child '{target}' under node {parent}"))
        };
        let entity_flags = |idx: usize| -> (bool, bool) {
            match &nodes[idx].kind {
                CommandNodeKind::Argument {
                    parser: ArgumentParser::Entity { single, players_only },
                    ..
                } => (*single, *players_only),
                other => panic!("expected Entity argument at {idx}, got {other:?}"),
            }
        };

        // Player-only multi-target commands: single=false, players_only=true (0x02)
        for (cmd, path) in [
            ("msg", vec!["targets"]),
            ("gamemode", vec!["gamemode", "target"]),
            ("give", vec!["targets"]),
            ("clear", vec!["targets"]),
            ("experience", vec!["add", "targets"]),
            ("spawnpoint", vec!["targets"]),
            ("tellraw", vec!["targets"]),
            ("title", vec!["targets"]),
            ("kick", vec!["targets"]),
        ] {
            let mut idx = child_by_name(0, cmd);
            for step in path {
                idx = child_by_name(idx, step);
            }
            assert_eq!(entity_flags(idx), (false, true), "wrong flags for /{cmd}");
        }

        // Entity multi-target commands: single=false, players_only=false (0x00)
        let kill_targets = child_by_name(child_by_name(0, "kill"), "targets");
        assert_eq!(entity_flags(kill_targets), (false, false));

        let eff_give_targets = child_by_name(child_by_name(child_by_name(0, "effect"), "give"), "targets");
        assert_eq!(entity_flags(eff_give_targets), (false, false));

        // /tp: targets (multi entity: false, false) -> destination (single entity: true, false)
        let tp = child_by_name(0, "tp");
        assert_eq!(entity_flags(child_by_name(tp, "destination")), (true, false));
        let tp_targets = child_by_name(tp, "targets");
        assert_eq!(entity_flags(tp_targets), (false, false));
        assert_eq!(entity_flags(child_by_name(tp_targets, "destination")), (true, false));

        // New op-level-2 commands are hidden at level 0 and visible at level 2.
        let lvl0 = build_command_tree(0);
        let root0_names: Vec<&str> = lvl0[0]
            .children
            .iter()
            .filter_map(|&i| match &lvl0[i as usize].kind {
                CommandNodeKind::Literal { name } => Some(name.as_str()),
                _ => None,
            })
            .collect();
        for cmd in [
            "setblock",
            "fill",
            "effect",
            "spawnpoint",
            "setworldspawn",
            "tellraw",
            "title",
        ] {
            assert!(!root0_names.contains(&cmd), "{cmd} should be hidden at level 0");
            let _ = child_by_name(0, cmd);
        }
    }

    #[tokio::test]
    async fn setblock_and_fill_modes_properties_and_volume_cap() {
        let (ctx, _) = test_ctx();
        let (alice_id, alice_uuid, _pkt, _cmd) =
            join_player_at(&ctx, "Alice", 1, 1, [0.0, 70.0, 0.0]);
        let lvl2 = CommandSender::Player {
            entity_id: alice_id,
            uuid: alice_uuid,
            username: "Alice".into(),
            permission_level: 2,
        };

        // Block state parsing with properties.
        let (stairs_def, stairs_state) =
            extra::parse_block_state("minecraft:oak_stairs[facing=east,half=top]").unwrap();
        assert_eq!(stairs_def.name, "oak_stairs");
        assert_eq!(stairs_def.prop_value(stairs_state, "facing"), Some("east"));
        assert_eq!(stairs_def.prop_value(stairs_state, "half"), Some("top"));
        assert!(extra::parse_block_state("minecraft:oak_stairs[nope=1]").is_err());
        assert!(extra::parse_block_state("minecraft:oak_stairs[facing=up]").is_err());
        assert!(extra::parse_block_state("minecraft:not_a_block").is_err());

        // /setblock replace + keep + destroy
        let out = dispatch(&ctx, &lvl2, "setblock 5 70 5 minecraft:oak_stairs[facing=east]").await;
        assert!(!out[0].is_error, "{}", out[0].plain);
        let placed = ctx.world.block_state_sync(5, 70, 5).unwrap();
        assert_eq!(stairs_def.prop_value(placed, "facing"), Some("east"));

        // keep refuses non-air
        assert!(dispatch(&ctx, &lvl2, "setblock 5 70 5 stone keep").await[0].is_error);
        // keep succeeds on air
        assert!(!dispatch(&ctx, &lvl2, "setblock 6 70 5 stone keep").await[0].is_error);
        assert_eq!(ctx.world.block_state_sync(6, 70, 5).unwrap(), crate::blocks::STONE);

        // destroy drops item from previous block and sets new block
        let before_entities = ctx.entities.len();
        let out = dispatch(&ctx, &lvl2, "setblock 6 70 5 dirt destroy").await;
        assert!(!out[0].is_error, "{}", out[0].plain);
        assert_eq!(ctx.world.block_state_sync(6, 70, 5).unwrap(), crate::blocks::DIRT);
        assert_eq!(ctx.entities.len(), before_entities + 1);

        // /fill volume cap: 33 * 32 * 32 = 33792 > 32768
        let err = dispatch(&ctx, &lvl2, "fill 0 70 0 32 101 31 stone").await;
        assert!(err[0].is_error);
        assert!(
            err[0].plain.contains("32768") && err[0].plain.contains("33792"),
            "unexpected cap message: {}",
            err[0].plain
        );

        // /fill hollow on 3x3x3 box: 26 shell stone + 1 center air.
        assert!(!dispatch(&ctx, &lvl2, "fill 10 70 10 12 72 12 dirt").await[0].is_error);
        let out = dispatch(&ctx, &lvl2, "fill 10 70 10 12 72 12 stone hollow").await;
        assert!(!out[0].is_error, "{}", out[0].plain);
        assert_eq!(ctx.world.block_state_sync(10, 70, 10).unwrap(), crate::blocks::STONE);
        assert_eq!(ctx.world.block_state_sync(11, 71, 11).unwrap(), crate::blocks::AIR);

        // /fill outline preserves interior.
        assert!(!dispatch(&ctx, &lvl2, "setblock 11 71 11 dirt").await[0].is_error);
        let out = dispatch(&ctx, &lvl2, "fill 10 70 10 12 72 12 cobblestone outline").await;
        assert!(!out[0].is_error, "{}", out[0].plain);
        assert_eq!(ctx.world.block_state_sync(10, 70, 10).unwrap(), crate::blocks::COBBLESTONE);
        assert_eq!(ctx.world.block_state_sync(11, 71, 11).unwrap(), crate::blocks::DIRT);

        // /fill keep only fills air inside region.
        assert!(!dispatch(&ctx, &lvl2, "setblock 11 71 11 air").await[0].is_error);
        let out = dispatch(&ctx, &lvl2, "fill 10 70 10 12 72 12 glass keep").await;
        assert!(!out[0].is_error, "{}", out[0].plain);
        assert!(out[0].plain.contains("1 block"));
        assert_eq!(ctx.world.block_state_sync(11, 71, 11).unwrap(), crate::blocks::GLASS);
        assert_eq!(ctx.world.block_state_sync(10, 70, 10).unwrap(), crate::blocks::COBBLESTONE);

        // /fill replace with filter
        let out = dispatch(&ctx, &lvl2, "fill 10 70 10 12 72 12 dirt replace glass").await;
        assert!(!out[0].is_error, "{}", out[0].plain);
        assert!(out[0].plain.contains("1 block"));
        assert_eq!(ctx.world.block_state_sync(11, 71, 11).unwrap(), crate::blocks::DIRT);
    }

    #[tokio::test]
    async fn fill_across_negative_chunk_boundaries_survives_restart() {
        let (ctx, _) = test_ctx();
        let path = ctx.world.root().to_path_buf();
        let sender = CommandSender::Console;
        let cmd = "fill 1 222 1 -2 221 -2 glass";
        let result = dispatch(&ctx, &sender, cmd).await;
        assert!(result[0].plain.contains("32 block"), "{}", result[0].plain);
        assert!(dispatch(&ctx, &sender, cmd).await[0].is_error);
        drop(ctx);
        let world = crate::world::World::open(crate::config::WorldConfig {
            path: path.clone(),
            ..Default::default()
        }).unwrap();
        for x in -2..=1 {
            for z in -2..=1 {
                for y in 221..=222 {
                    assert_eq!(world.block_state_sync(x, y, z).unwrap(), crate::blocks::GLASS);
                }
            }
        }
        drop(world);
        std::fs::remove_dir_all(path).unwrap();
    }

    #[tokio::test]
    async fn effect_spawnpoint_setworldspawn_tellraw_and_title_commands() {
        use mc_protocol::play;

        let (ctx, _) = test_ctx();
        let (alice_id, alice_uuid, mut alice_pkt, mut alice_cmd) =
            join_player_at(&ctx, "Alice", 1, 0, [10.0, 65.0, -5.0]);
        let lvl2 = CommandSender::Player {
            entity_id: alice_id,
            uuid: alice_uuid,
            username: "Alice".into(),
            permission_level: 2,
        };

        // /effect give & clear
        let out = dispatch(&ctx, &lvl2, "effect give @s speed 15 2 true").await;
        assert!(!out[0].is_error, "{}", out[0].plain);
        assert!(matches!(
            alice_cmd.try_recv().unwrap(),
            PlayerCommand::Effect(crate::effects::EffectCommand::Give {
                effect: crate::effects::EffectType::Speed,
                duration_ticks: 300,
                amplifier: 2,
                hide_particles: true,
            })
        ));

        let out = dispatch(&ctx, &lvl2, "effect give @s minecraft:night_vision infinite").await;
        assert!(!out[0].is_error, "{}", out[0].plain);
        assert!(matches!(
            alice_cmd.try_recv().unwrap(),
            PlayerCommand::Effect(crate::effects::EffectCommand::Give {
                effect: crate::effects::EffectType::NightVision,
                duration_ticks: crate::effects::INFINITE_DURATION,
                amplifier: 0,
                hide_particles: false,
            })
        ));

        let out = dispatch(&ctx, &lvl2, "effect clear @s speed").await;
        assert!(!out[0].is_error, "{}", out[0].plain);
        assert!(matches!(
            alice_cmd.try_recv().unwrap(),
            PlayerCommand::Effect(crate::effects::EffectCommand::Clear(Some(
                crate::effects::EffectType::Speed
            )))
        ));

        // /spawnpoint
        let out = dispatch(&ctx, &lvl2, "spawnpoint @s 100 70 -50 90").await;
        assert!(!out[0].is_error, "{}", out[0].plain);
        match alice_cmd.try_recv().unwrap() {
            PlayerCommand::SetSpawnPoint { pos, angle } => {
                assert_eq!(pos, (100, 70, -50));
                assert_eq!(angle, 90.0);
            }
            other => panic!("expected SetSpawnPoint, got {other:?}"),
        }

        // /setworldspawn updates world spawn and broadcasts spawn_position packet
        let out = dispatch(&ctx, &lvl2, "setworldspawn 20 80 -10 180").await;
        assert!(!out[0].is_error, "{}", out[0].plain);
        let spawn = ctx.world.spawn_state();
        assert_eq!((spawn.x, spawn.y, spawn.z, spawn.yaw), (20.5, 80.0, -9.5, 180.0));
        assert_eq!(alice_pkt.try_recv().unwrap().id, play::SERVER_SPAWN_POSITION_ID);

        // /tellraw sends JSON -> NBT system chat
        let out = dispatch(&ctx, &lvl2, r#"tellraw @a {"text":"Hello!","color":"gold","bold":true}"#).await;
        assert!(out.is_empty());
        let pkt = alice_pkt.try_recv().unwrap();
        assert_eq!(pkt.id, play::SERVER_SYSTEM_CHAT_ID);
        assert!(pkt.payload.windows(b"Hello!".len()).any(|w| w == b"Hello!"));
        assert!(pkt.payload.windows(b"gold".len()).any(|w| w == b"gold"));

        // /title subcommands
        assert!(!dispatch(&ctx, &lvl2, r#"title @s title {"text":"Boss"}"#).await[0].is_error);
        assert_eq!(alice_pkt.try_recv().unwrap().id, play::SERVER_SET_TITLE_TEXT_ID);

        assert!(!dispatch(&ctx, &lvl2, r#"title @s subtitle "Approaches""#).await[0].is_error);
        assert_eq!(alice_pkt.try_recv().unwrap().id, play::SERVER_SET_TITLE_SUBTITLE_ID);

        assert!(!dispatch(&ctx, &lvl2, r#"title @s actionbar {"text":"Watch out"}"#).await[0].is_error);
        assert_eq!(alice_pkt.try_recv().unwrap().id, play::SERVER_ACTION_BAR_ID);

        assert!(!dispatch(&ctx, &lvl2, "title @s times 10 2s 20t").await[0].is_error);
        let times_pkt = alice_pkt.try_recv().unwrap();
        assert_eq!(times_pkt.id, play::SERVER_SET_TITLE_TIME_ID);
        assert_eq!(times_pkt.payload, play::encode_set_title_time(10, 40, 20));

        assert!(!dispatch(&ctx, &lvl2, "title @s clear").await[0].is_error);
        let clear_pkt = alice_pkt.try_recv().unwrap();
        assert_eq!(clear_pkt.id, play::SERVER_CLEAR_TITLES_ID);
        assert_eq!(clear_pkt.payload, vec![0]);

        assert!(!dispatch(&ctx, &lvl2, "title @s reset").await[0].is_error);
        let reset_pkt = alice_pkt.try_recv().unwrap();
        assert_eq!(reset_pkt.id, play::SERVER_CLEAR_TITLES_ID);
        assert_eq!(reset_pkt.payload, vec![1]);
    }
}
