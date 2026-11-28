//! Clientbound Brigadier command tree (`0x10`) filtered by permission level
//! and server-side Command Suggestions (`0x0e` -> `0x0f`).

use mc_protocol::play::{
    self, ArgumentParser, CommandNode, CommandNodeKind, CommandSuggestion, StringBehavior,
};

use crate::{
    commands::{CommandContext, CommandSender, items},
    game_state::GameRules,
    players::Packet,
};

const ASK_SERVER: &str = "minecraft:ask_server";

struct TreeBuilder {
    nodes: Vec<CommandNode>,
}

impl TreeBuilder {
    fn new() -> Self {
        Self {
            nodes: vec![CommandNode {
                kind: CommandNodeKind::Root,
                children: Vec::new(),
                executable: false,
                redirect: None,
            }],
        }
    }

    fn push(&mut self, parent: usize, node: CommandNode) -> usize {
        let idx = self.nodes.len();
        self.nodes.push(node);
        self.nodes[parent].children.push(idx as i32);
        idx
    }

    fn literal(&mut self, parent: usize, name: &str, executable: bool) -> usize {
        self.push(
            parent,
            CommandNode {
                kind: CommandNodeKind::Literal {
                    name: name.to_owned(),
                },
                children: Vec::new(),
                executable,
                redirect: None,
            },
        )
    }

    fn redirect_literal(&mut self, parent: usize, name: &str, target: usize) -> usize {
        self.push(
            parent,
            CommandNode {
                kind: CommandNodeKind::Literal {
                    name: name.to_owned(),
                },
                children: Vec::new(),
                executable: false,
                redirect: Some(target as i32),
            },
        )
    }

    fn arg(
        &mut self,
        parent: usize,
        name: &str,
        parser: ArgumentParser,
        executable: bool,
        suggestions: Option<&str>,
    ) -> usize {
        self.push(
            parent,
            CommandNode {
                kind: CommandNodeKind::Argument {
                    name: name.to_owned(),
                    parser,
                    suggestions: suggestions.map(str::to_owned),
                },
                children: Vec::new(),
                executable,
                redirect: None,
            },
        )
    }

    fn into_nodes(self) -> Vec<CommandNode> {
        self.nodes
    }
}

/// Builds the Brigadier node graph visible to a player with `permission_level`.
pub fn build_command_tree(permission_level: u8) -> Vec<CommandNode> {
    let mut b = TreeBuilder::new();
    let root = 0;

    // ---- Level 0: everyone ----
    let help = b.literal(root, "help", true);
    b.arg(
        help,
        "command",
        ArgumentParser::String(StringBehavior::SingleWord),
        true,
        Some(ASK_SERVER),
    );

    b.literal(root, "list", true);

    let msg = b.literal(root, "msg", false);
    let msg_target = b.arg(
        msg,
        "targets",
        ArgumentParser::Entity {
            single: true,
            players_only: true,
        },
        false,
        Some(ASK_SERVER),
    );
    b.arg(msg_target, "message", ArgumentParser::Message, true, None);
    b.redirect_literal(root, "tell", msg);
    b.redirect_literal(root, "w", msg);

    let me = b.literal(root, "me", false);
    b.arg(me, "action", ArgumentParser::Message, true, None);

    let kill = b.literal(root, "kill", true);
    if permission_level >= 2 {
        b.arg(
            kill,
            "targets",
            ArgumentParser::Entity {
                single: true,
                players_only: true,
            },
            true,
            Some(ASK_SERVER),
        );
    }

    // ---- Level 2: gamemaster ----
    if permission_level >= 2 {
        b.literal(root, "seed", true);

        let gm = b.literal(root, "gamemode", false);
        let gm_mode = b.arg(gm, "gamemode", ArgumentParser::GameMode, true, None);
        b.arg(
            gm_mode,
            "target",
            ArgumentParser::Entity {
                single: true,
                players_only: true,
            },
            true,
            Some(ASK_SERVER),
        );

        let tp = b.literal(root, "tp", false);
        b.arg(tp, "location", ArgumentParser::Vec3, true, None);
        let tp_target = b.arg(
            tp,
            "targets",
            ArgumentParser::Entity {
                single: true,
                players_only: true,
            },
            true,
            Some(ASK_SERVER),
        );
        b.arg(
            tp_target,
            "destination",
            ArgumentParser::Entity {
                single: true,
                players_only: true,
            },
            true,
            Some(ASK_SERVER),
        );
        b.arg(tp_target, "location", ArgumentParser::Vec3, true, None);
        b.redirect_literal(root, "teleport", tp);

        let give = b.literal(root, "give", false);
        let give_target = b.arg(
            give,
            "targets",
            ArgumentParser::Entity {
                single: true,
                players_only: true,
            },
            false,
            Some(ASK_SERVER),
        );
        let give_item = b.arg(give_target, "item", ArgumentParser::ItemStack, true, None);
        b.arg(
            give_item,
            "count",
            ArgumentParser::Integer {
                min: Some(1),
                max: Some(6400),
            },
            true,
            None,
        );

        let time = b.literal(root, "time", false);
        let time_set = b.literal(time, "set", false);
        for preset in ["day", "noon", "night", "midnight"] {
            b.literal(time_set, preset, true);
        }
        b.arg(
            time_set,
            "time",
            ArgumentParser::Time { min: 0 },
            true,
            None,
        );
        let time_add = b.literal(time, "add", false);
        b.arg(
            time_add,
            "time",
            ArgumentParser::Time { min: 0 },
            true,
            None,
        );
        let time_query = b.literal(time, "query", false);
        for kind in ["daytime", "gametime", "day"] {
            b.literal(time_query, kind, true);
        }

        let weather = b.literal(root, "weather", false);
        for kind in ["clear", "rain", "thunder"] {
            let w_kind = b.literal(weather, kind, true);
            b.arg(
                w_kind,
                "duration",
                ArgumentParser::Time { min: 1 },
                true,
                None,
            );
        }

        let diff = b.literal(root, "difficulty", true);
        for level in ["peaceful", "easy", "normal", "hard"] {
            b.literal(diff, level, true);
        }

        let gamerule = b.literal(root, "gamerule", false);
        let rule_arg = b.arg(
            gamerule,
            "rule",
            ArgumentParser::String(StringBehavior::SingleWord),
            true,
            Some(ASK_SERVER),
        );
        b.arg(
            rule_arg,
            "value",
            ArgumentParser::String(StringBehavior::SingleWord),
            true,
            Some(ASK_SERVER),
        );

        let say = b.literal(root, "say", false);
        b.arg(say, "message", ArgumentParser::Message, true, None);

        let clear = b.literal(root, "clear", true);
        b.arg(
            clear,
            "targets",
            ArgumentParser::Entity {
                single: true,
                players_only: true,
            },
            true,
            Some(ASK_SERVER),
        );

        let summon = b.literal(root, "summon", false);
        let summon_entity = b.arg(
            summon,
            "entity",
            ArgumentParser::ResourceLocation,
            true,
            Some(ASK_SERVER),
        );
        b.arg(summon_entity, "pos", ArgumentParser::Vec3, true, None);

        let xp = b.literal(root, "experience", false);
        for sub in ["add", "set"] {
            let sub_node = b.literal(xp, sub, false);
            let target_node = b.arg(
                sub_node,
                "targets",
                ArgumentParser::Entity {
                    single: true,
                    players_only: true,
                },
                false,
                Some(ASK_SERVER),
            );
            let min = if sub == "set" { Some(0) } else { None };
            let amount_node = b.arg(
                target_node,
                "amount",
                ArgumentParser::Integer { min, max: None },
                true,
                None,
            );
            b.literal(amount_node, "points", true);
            b.literal(amount_node, "levels", true);
        }
        b.redirect_literal(root, "xp", xp);
    }

    // ---- Level 3: admin ----
    if permission_level >= 3 {
        let kick = b.literal(root, "kick", false);
        let kick_target = b.arg(
            kick,
            "targets",
            ArgumentParser::Entity {
                single: true,
                players_only: true,
            },
            true,
            Some(ASK_SERVER),
        );
        b.arg(
            kick_target,
            "reason",
            ArgumentParser::String(StringBehavior::GreedyPhrase),
            true,
            None,
        );

        let ban = b.literal(root, "ban", false);
        let ban_target = b.arg(
            ban,
            "targets",
            ArgumentParser::GameProfile,
            true,
            Some(ASK_SERVER),
        );
        b.arg(
            ban_target,
            "reason",
            ArgumentParser::String(StringBehavior::GreedyPhrase),
            true,
            None,
        );

        let ban_ip = b.literal(root, "ban-ip", false);
        let ban_ip_target = b.arg(
            ban_ip,
            "target",
            ArgumentParser::String(StringBehavior::SingleWord),
            true,
            Some(ASK_SERVER),
        );
        b.arg(
            ban_ip_target,
            "reason",
            ArgumentParser::String(StringBehavior::GreedyPhrase),
            true,
            None,
        );

        let pardon = b.literal(root, "pardon", false);
        b.arg(
            pardon,
            "targets",
            ArgumentParser::String(StringBehavior::SingleWord),
            true,
            Some(ASK_SERVER),
        );

        let pardon_ip = b.literal(root, "pardon-ip", false);
        b.arg(
            pardon_ip,
            "target",
            ArgumentParser::String(StringBehavior::SingleWord),
            true,
            Some(ASK_SERVER),
        );

        let banlist = b.literal(root, "banlist", true);
        b.literal(banlist, "players", true);
        b.literal(banlist, "ips", true);

        let whitelist = b.literal(root, "whitelist", false);
        b.literal(whitelist, "on", true);
        b.literal(whitelist, "off", true);
        b.literal(whitelist, "list", true);
        b.literal(whitelist, "reload", true);
        let wl_add = b.literal(whitelist, "add", false);
        b.arg(
            wl_add,
            "targets",
            ArgumentParser::GameProfile,
            true,
            Some(ASK_SERVER),
        );
        let wl_remove = b.literal(whitelist, "remove", false);
        b.arg(
            wl_remove,
            "targets",
            ArgumentParser::String(StringBehavior::SingleWord),
            true,
            Some(ASK_SERVER),
        );

        let op = b.literal(root, "op", false);
        b.arg(
            op,
            "targets",
            ArgumentParser::GameProfile,
            true,
            Some(ASK_SERVER),
        );

        let deop = b.literal(root, "deop", false);
        b.arg(
            deop,
            "targets",
            ArgumentParser::String(StringBehavior::SingleWord),
            true,
            Some(ASK_SERVER),
        );
    }

    // ---- Level 4: owner ----
    if permission_level >= 4 {
        b.literal(root, "save-all", true);
        b.literal(root, "stop", true);
    }

    b.into_nodes()
}

/// Encodes the Clientbound Commands (`0x10`) packet for `permission_level`.
pub fn commands_packet(permission_level: u8) -> Result<Packet, mc_protocol::codec::CodecError> {
    let nodes = build_command_tree(permission_level);
    let payload = play::encode_commands(&nodes, 0)?;
    Ok(Packet::new(play::SERVER_DECLARE_COMMANDS_ID, payload))
}

/// Computes Command Suggestions (`0x0f`) for a Serverbound Command Suggestions Request (`0x0e`).
/// Returns `(start, length, matches)`.
pub fn suggest(
    ctx: &CommandContext,
    sender: &CommandSender,
    raw_text: &str,
) -> (i32, i32, Vec<CommandSuggestion>) {
    let level = sender.permission_level();
    let (prefix_offset, stripped) = match raw_text.strip_prefix('/') {
        Some(rest) => (1usize, rest),
        None => (0usize, raw_text),
    };
    let ends_with_space = stripped.ends_with(char::is_whitespace);
    let parts: Vec<&str> = stripped.split_whitespace().collect();

    // Calculate character start/length of the token being completed.
    let (start, length, current_prefix) = if ends_with_space || parts.is_empty() {
        (raw_text.chars().count() as i32, 0, "")
    } else {
        let last = *parts.last().unwrap();
        let last_byte = stripped.len() - last.len();
        let start_chars = prefix_offset + stripped[..last_byte].chars().count();
        (start_chars as i32, last.chars().count() as i32, last)
    };

    let arg_index = if ends_with_space {
        parts.len()
    } else {
        parts.len().saturating_sub(1)
    };

    let mut candidates: Vec<String> = Vec::new();
    if arg_index == 0 {
        candidates.extend(
            super::visible_command_names(level)
                .into_iter()
                .map(str::to_owned),
        );
    } else {
        let cmd = parts[0].to_ascii_lowercase();
        let online_names =
            || -> Vec<String> { ctx.players.list().into_iter().map(|p| p.username).collect() };
        match (cmd.as_str(), arg_index) {
            ("help", 1) => {
                candidates.extend(
                    super::visible_command_names(level)
                        .into_iter()
                        .map(str::to_owned),
                );
            }
            ("msg" | "tell" | "w", 1) => candidates.extend(online_names()),
            ("kill", 1) if level >= 2 => candidates.extend(online_names()),
            ("gamemode", 1) if level >= 2 => {
                candidates.extend(
                    ["survival", "creative", "adventure", "spectator"]
                        .into_iter()
                        .map(str::to_owned),
                );
            }
            ("gamemode", 2) if level >= 2 => candidates.extend(online_names()),
            ("tp" | "teleport", 1 | 2) if level >= 2 => candidates.extend(online_names()),
            ("give", 1) if level >= 2 => candidates.extend(online_names()),
            ("give", 2) if level >= 2 => {
                candidates.extend(items::suggest_items(current_prefix, 64));
            }
            ("clear", 1) if level >= 2 => candidates.extend(online_names()),
            ("summon", 1) if level >= 2 => {
                let with_ns = current_prefix.contains(':');
                for kind in crate::mobs::MobKind::ALL {
                    if with_ns {
                        candidates.push(format!("minecraft:{}", kind.name()));
                    } else {
                        candidates.push(kind.name().to_owned());
                    }
                }
            }
            ("experience" | "xp", 1) if level >= 2 => {
                candidates.extend(["add", "set"].into_iter().map(str::to_owned));
            }
            ("experience" | "xp", 2) if level >= 2 => candidates.extend(online_names()),
            ("experience" | "xp", 4) if level >= 2 => {
                candidates.extend(["points", "levels"].into_iter().map(str::to_owned));
            }
            ("time", 1) if level >= 2 => {
                candidates.extend(["set", "add", "query"].into_iter().map(str::to_owned));
            }
            ("time", 2) if level >= 2 => match parts.get(1).copied() {
                Some("set") => candidates.extend(
                    ["day", "noon", "night", "midnight"]
                        .into_iter()
                        .map(str::to_owned),
                ),
                Some("query") => candidates.extend(
                    ["daytime", "gametime", "day"]
                        .into_iter()
                        .map(str::to_owned),
                ),
                _ => {}
            },
            ("weather", 1) if level >= 2 => {
                candidates.extend(["clear", "rain", "thunder"].into_iter().map(str::to_owned));
            }
            ("difficulty", 1) if level >= 2 => {
                candidates.extend(
                    ["peaceful", "easy", "normal", "hard"]
                        .into_iter()
                        .map(str::to_owned),
                );
            }
            ("gamerule", 1) if level >= 2 => {
                candidates.extend(GameRules::names().map(str::to_owned));
            }
            ("gamerule", 2) if level >= 2 => {
                if let Some(rule) = parts.get(1) {
                    if let Some(crate::game_state::GameRuleValue::Bool(_)) =
                        ctx.game.get_gamerule(rule)
                    {
                        candidates.push("true".into());
                        candidates.push("false".into());
                    }
                }
            }
            ("kick" | "ban" | "ban-ip" | "op", 1) if level >= 3 => {
                candidates.extend(online_names());
            }
            ("deop", 1) if level >= 3 => {
                candidates.extend(ctx.admin.ops().into_iter().map(|e| e.name));
            }
            ("pardon", 1) if level >= 3 => {
                candidates.extend(ctx.admin.banned_players().into_iter().map(|e| e.name));
            }
            ("pardon-ip", 1) if level >= 3 => {
                candidates.extend(ctx.admin.banned_ips().into_iter().map(|e| e.ip));
            }
            ("banlist", 1) if level >= 3 => {
                candidates.extend(["players", "ips"].into_iter().map(str::to_owned));
            }
            ("whitelist", 1) if level >= 3 => {
                candidates.extend(
                    ["on", "off", "add", "remove", "list", "reload"]
                        .into_iter()
                        .map(str::to_owned),
                );
            }
            ("whitelist", 2) if level >= 3 => match parts.get(1).copied() {
                Some("add") => candidates.extend(online_names()),
                Some("remove") => {
                    candidates.extend(ctx.admin.whitelist().into_iter().map(|e| e.name));
                }
                _ => {}
            },
            _ => {}
        }
    }

    let needle = current_prefix.to_ascii_lowercase();
    candidates.retain(|c| c.to_ascii_lowercase().starts_with(&needle));
    candidates.sort_by_key(|c| c.to_ascii_lowercase());
    candidates.dedup();

    let matches = candidates
        .into_iter()
        .map(CommandSuggestion::plain)
        .collect();
    (start, length, matches)
}
