//! Command parsing, permission filtering, Brigadier command tree generation,
//! tab completion, and command dispatch.

mod admin;
mod basic;
mod gameplay;
pub mod items;
pub mod parser;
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
    players::{PlayerRegistry, PlayerSnapshot},
    text::{Color, Text},
};

pub use tree::{commands_packet, suggest};

/// Shared server handles needed to execute commands.
#[derive(Clone)]
pub struct CommandContext {
    pub config: Arc<Config>,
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
        usage: "experience <add|set> <player> <amount> [points|levels]",
        summary: "Add or set a player's experience",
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

/// Resolves an optional player target (`None` or `"@s"` defaults to the caller).
pub(crate) fn resolve_target(
    ctx: &CommandContext,
    sender: &CommandSender,
    arg: Option<&str>,
) -> Result<PlayerSnapshot, String> {
    match arg {
        None | Some("@s") => {
            let Some(entity_id) = sender.entity_id() else {
                return Err(
                    "You must specify which player you wish to perform this action on".into(),
                );
            };
            ctx.players
                .find_by_entity(entity_id)
                .ok_or_else(|| "No player was found".to_owned())
        }
        Some(name) => ctx
            .players
            .find_by_name(name)
            .ok_or_else(|| "No player was found".to_owned()),
    }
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

    let args = &tokens[1..];
    let result: CommandOutput = match spec.name {
        "help" => basic::cmd_help(sender, args),
        "list" => basic::cmd_list(ctx),
        "msg" => basic::cmd_msg(ctx, sender, stripped, &tokens),
        "me" => basic::cmd_me(ctx, sender, stripped, &tokens),
        "kill" => basic::cmd_kill(ctx, sender, args),
        "seed" => gameplay::cmd_seed(ctx),
        "gamemode" => gameplay::cmd_gamemode(ctx, sender, args),
        "tp" => gameplay::cmd_tp(ctx, sender, args),
        "give" => gameplay::cmd_give(ctx, sender, args),
        "time" => gameplay::cmd_time(ctx, args),
        "weather" => gameplay::cmd_weather(ctx, args),
        "difficulty" => gameplay::cmd_difficulty(ctx, args),
        "gamerule" => gameplay::cmd_gamerule(ctx, args),
        "say" => gameplay::cmd_say(ctx, sender, stripped, &tokens),
        "clear" => gameplay::cmd_clear(ctx, sender, args),
        "summon" => gameplay::cmd_summon(ctx, sender, args),
        "experience" => gameplay::cmd_experience(ctx, sender, args),
        "kick" => admin::cmd_kick(ctx, stripped, &tokens),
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
        let entities = EntityManager::with_game(players.clone(), world, game.clone());
        let ctx = CommandContext {
            config: Arc::new(Config::default()),
            players,
            entities,
            game,
            admin: AdminStore::in_memory(false, 4),
            shutdown,
        };
        (ctx, shutdown_rx)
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
        for denied in ["gamemode creative", "seed", "stop", "kill Bob"] {
            let out = dispatch(&ctx, &player_lvl0, denied).await;
            assert!(
                out.len() == 1 && out[0].is_error,
                "expected error for '{denied}'"
            );
        }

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
        assert_eq!(mob_names, vec!["chicken", "cow", "creeper"]);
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
}
