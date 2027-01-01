//! Clientbound Brigadier command tree (`0x10`) filtered by permission level
//! and server-side Command Suggestions (`0x0e` -> `0x0f`).

use mc_protocol::play::{
    self, ArgumentParser, CommandNode, CommandNodeKind, CommandSuggestion, StringBehavior,
};

use crate::{
    commands::{CommandContext, CommandSender, extra, items, selector},
    effects::EffectType,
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
            single: false,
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
                single: false,
                players_only: false,
            },
            true,
            Some(ASK_SERVER),
        );
    }

    // ---- Level 2: gamemaster ----
    if permission_level >= 2 {
        b.literal(root, "seed", true);
        b.literal(root, "tps", true);

        let gm = b.literal(root, "gamemode", false);
        let gm_mode = b.arg(gm, "gamemode", ArgumentParser::GameMode, true, None);
        b.arg(
            gm_mode,
            "target",
            ArgumentParser::Entity {
                single: false,
                players_only: true,
            },
            true,
            Some(ASK_SERVER),
        );

        let tp = b.literal(root, "tp", false);
        b.arg(tp, "location", ArgumentParser::Vec3, true, None);
        b.arg(
            tp,
            "destination",
            ArgumentParser::Entity {
                single: true,
                players_only: false,
            },
            true,
            Some(ASK_SERVER),
        );
        let tp_targets = b.arg(
            tp,
            "targets",
            ArgumentParser::Entity {
                single: false,
                players_only: false,
            },
            false,
            Some(ASK_SERVER),
        );
        b.arg(
            tp_targets,
            "destination",
            ArgumentParser::Entity {
                single: true,
                players_only: false,
            },
            true,
            Some(ASK_SERVER),
        );
        b.arg(tp_targets, "location", ArgumentParser::Vec3, true, None);
        b.redirect_literal(root, "teleport", tp);

        let give = b.literal(root, "give", false);
        let give_target = b.arg(
            give,
            "targets",
            ArgumentParser::Entity {
                single: false,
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

        let enchant = b.literal(root, "enchant", false);
        let enchant_targets = b.arg(
            enchant,
            "targets",
            ArgumentParser::Entity {
                single: false,
                players_only: true,
            },
            false,
            Some(ASK_SERVER),
        );
        let enchant_which = b.arg(
            enchant_targets,
            "enchantment",
            ArgumentParser::Resource("minecraft:enchantment"),
            true,
            Some(ASK_SERVER),
        );
        b.arg(
            enchant_which,
            "level",
            ArgumentParser::Integer {
                min: Some(0),
                max: None,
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
                single: false,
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
                    single: false,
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

        // /setblock <pos> <block> [replace|destroy|keep]
        let setblock = b.literal(root, "setblock", false);
        let sb_pos = b.arg(setblock, "pos", ArgumentParser::BlockPos, false, None);
        let sb_block = b.arg(sb_pos, "block", ArgumentParser::BlockState, true, None);
        for mode in ["replace", "destroy", "keep"] {
            b.literal(sb_block, mode, true);
        }

        // /fill <from> <to> <block> [replace [filter]|destroy|keep|hollow|outline]
        let fill = b.literal(root, "fill", false);
        let fill_from = b.arg(fill, "from", ArgumentParser::BlockPos, false, None);
        let fill_to = b.arg(fill_from, "to", ArgumentParser::BlockPos, false, None);
        let fill_block = b.arg(fill_to, "block", ArgumentParser::BlockState, true, None);
        let fill_replace = b.literal(fill_block, "replace", true);
        b.arg(
            fill_replace,
            "filter",
            ArgumentParser::BlockState,
            true,
            None,
        );
        for mode in ["destroy", "keep", "hollow", "outline"] {
            b.literal(fill_block, mode, true);
        }

        let clone_cmd = b.literal(root, "clone", false);
        let clone_from = b.arg(clone_cmd, "begin", ArgumentParser::BlockPos, false, None);
        let clone_to = b.arg(clone_from, "end", ArgumentParser::BlockPos, false, None);
        let clone_dest = b.arg(clone_to, "destination", ArgumentParser::BlockPos, true, None);
        for mode in ["replace", "masked"] {
            let node = b.literal(clone_dest, mode, true);
            b.literal(node, "normal", true);
            b.literal(node, "force", true);
        }
        let locate = b.literal(root, "locate", false);
        let locate_structure = b.literal(locate, "structure", false);
        b.arg(locate_structure, "structure", ArgumentParser::String(StringBehavior::SingleWord), true, Some(ASK_SERVER));
        let execute = b.literal(root, "execute", false);
        for condition in ["if", "unless"] {
            let condition_node = b.literal(execute, condition, false);
            let block = b.literal(condition_node, "block", false);
            let pos = b.arg(block, "pos", ArgumentParser::BlockPos, false, None);
            let state = b.arg(pos, "block", ArgumentParser::BlockState, false, None);
            let run = b.literal(state, "run", false);
            b.arg(run, "command", ArgumentParser::String(StringBehavior::GreedyPhrase), true, Some(ASK_SERVER));
        }
        let data = b.literal(root, "data", false);
        let data_get = b.literal(data, "get", false);
        let data_block = b.literal(data_get, "block", false);
        b.arg(data_block, "pos", ArgumentParser::BlockPos, true, None);

        // /effect give|clear ...
        let effect = b.literal(root, "effect", false);
        let eff_clear = b.literal(effect, "clear", true);
        let eff_clear_targets = b.arg(
            eff_clear,
            "targets",
            ArgumentParser::Entity {
                single: false,
                players_only: false,
            },
            true,
            Some(ASK_SERVER),
        );
        b.arg(
            eff_clear_targets,
            "effect",
            ArgumentParser::Resource("minecraft:mob_effect"),
            true,
            Some(ASK_SERVER),
        );

        let eff_give = b.literal(effect, "give", false);
        let eff_give_targets = b.arg(
            eff_give,
            "targets",
            ArgumentParser::Entity {
                single: false,
                players_only: false,
            },
            false,
            Some(ASK_SERVER),
        );
        let eff_give_effect = b.arg(
            eff_give_targets,
            "effect",
            ArgumentParser::Resource("minecraft:mob_effect"),
            true,
            Some(ASK_SERVER),
        );
        let eff_secs = b.arg(
            eff_give_effect,
            "seconds",
            ArgumentParser::Integer {
                min: Some(1),
                max: Some(1_000_000),
            },
            true,
            None,
        );
        let eff_amp = b.arg(
            eff_secs,
            "amplifier",
            ArgumentParser::Integer {
                min: Some(0),
                max: Some(255),
            },
            true,
            None,
        );
        b.arg(eff_amp, "hideParticles", ArgumentParser::Bool, true, None);
        let eff_inf = b.literal(eff_give_effect, "infinite", true);
        let eff_inf_amp = b.arg(
            eff_inf,
            "amplifier",
            ArgumentParser::Integer {
                min: Some(0),
                max: Some(255),
            },
            true,
            None,
        );
        b.arg(eff_inf_amp, "hideParticles", ArgumentParser::Bool, true, None);

        // /spawnpoint [targets] [pos] [angle]
        let spawnpoint = b.literal(root, "spawnpoint", true);
        let sp_targets = b.arg(
            spawnpoint,
            "targets",
            ArgumentParser::Entity {
                single: false,
                players_only: true,
            },
            true,
            Some(ASK_SERVER),
        );
        let sp_pos = b.arg(sp_targets, "pos", ArgumentParser::BlockPos, true, None);
        b.arg(sp_pos, "angle", ArgumentParser::Angle, true, None);

        // /setworldspawn [pos] [angle]
        let setworldspawn = b.literal(root, "setworldspawn", true);
        let sws_pos = b.arg(setworldspawn, "pos", ArgumentParser::BlockPos, true, None);
        b.arg(sws_pos, "angle", ArgumentParser::Angle, true, None);

        // /tellraw <targets> <message>
        let tellraw = b.literal(root, "tellraw", false);
        let tr_targets = b.arg(
            tellraw,
            "targets",
            ArgumentParser::Entity {
                single: false,
                players_only: true,
            },
            false,
            Some(ASK_SERVER),
        );
        b.arg(tr_targets, "message", ArgumentParser::Component, true, None);

        // /title <targets> <clear|reset|title|subtitle|actionbar|times> [...]
        let title = b.literal(root, "title", false);
        let title_targets = b.arg(
            title,
            "targets",
            ArgumentParser::Entity {
                single: false,
                players_only: true,
            },
            false,
            Some(ASK_SERVER),
        );
        b.literal(title_targets, "clear", true);
        b.literal(title_targets, "reset", true);
        for sub in ["title", "subtitle", "actionbar"] {
            let sub_node = b.literal(title_targets, sub, false);
            b.arg(sub_node, "title", ArgumentParser::Component, true, None);
        }
        let title_times = b.literal(title_targets, "times", false);
        let fade_in = b.arg(title_times, "fadeIn", ArgumentParser::Time { min: 0 }, false, None);
        let stay = b.arg(fade_in, "stay", ArgumentParser::Time { min: 0 }, false, None);
        b.arg(stay, "fadeOut", ArgumentParser::Time { min: 0 }, true, None);
    }

    // ---- Level 3: admin ----
    if permission_level >= 3 {
        let kick = b.literal(root, "kick", false);
        let kick_target = b.arg(
            kick,
            "targets",
            ArgumentParser::Entity {
                single: false,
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
    let parts = split_suggest_parts(stripped);

    // Calculate character start/length of the token being completed.
    let (mut start, mut length, mut current_prefix) = if ends_with_space || parts.is_empty() {
        (raw_text.chars().count() as i32, 0, "")
    } else {
        let &(byte_start, last) = parts.last().unwrap();
        let start_chars = prefix_offset + stripped[..byte_start].chars().count();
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
        let cmd = parts[0].1.to_ascii_lowercase();
        let online_names =
            || -> Vec<String> { ctx.players.list().into_iter().map(|p| p.username).collect() };

        // Determine if this argument slot accepts player/entity selectors.
        let selector_slot: Option<bool> = match (cmd.as_str(), arg_index) {
            ("msg" | "tell" | "w", 1) => Some(false),
            ("kill", 1) if level >= 2 => Some(true),
            ("gamemode", 2) if level >= 2 => Some(false),
            ("tp" | "teleport", 1 | 2) if level >= 2 => Some(true),
            ("give", 1) if level >= 2 => Some(false),
            ("clear", 1) if level >= 2 => Some(false),
            ("experience" | "xp", 2) if level >= 2 => Some(false),
            ("effect", 2) if level >= 2 => Some(true),
            ("spawnpoint", 1) if level >= 2 => Some(false),
            ("tellraw", 1) if level >= 2 => Some(false),
            ("title", 1) if level >= 2 => Some(false),
            ("kick", 1) if level >= 3 => Some(false),
            _ => None,
        };

        if let Some(allow_entities) = selector_slot {
            if let Some((sub_start_chars, sub_len, sub_prefix, sub_candidates)) =
                suggest_selector_options(current_prefix, &online_names())
            {
                start += sub_start_chars as i32;
                length = sub_len as i32;
                current_prefix = sub_prefix;
                candidates.extend(sub_candidates);
            } else {
                candidates.extend(online_names());
                for var in ["@a", "@p", "@r", "@s"] {
                    candidates.push(var.to_owned());
                }
                if allow_entities {
                    candidates.push("@e".to_owned());
                }
            }
        } else {
            match (cmd.as_str(), arg_index) {
                ("help", 1) => {
                    candidates.extend(
                        super::visible_command_names(level)
                            .into_iter()
                            .map(str::to_owned),
                    );
                }
                ("gamemode", 1) if level >= 2 => {
                    candidates.extend(
                        ["survival", "creative", "adventure", "spectator"]
                            .into_iter()
                            .map(str::to_owned),
                    );
                }
                ("give", 2) if level >= 2 => {
                    candidates.extend(items::suggest_items(current_prefix, 64));
                }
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
                ("experience" | "xp", 4) if level >= 2 => {
                    candidates.extend(["points", "levels"].into_iter().map(str::to_owned));
                }
                ("setblock", 4) if level >= 2 => {
                    candidates.extend(extra::suggest_blocks(current_prefix, 64));
                }
                ("setblock", 5) if level >= 2 => {
                    candidates.extend(
                        ["replace", "destroy", "keep"]
                            .into_iter()
                            .map(str::to_owned),
                    );
                }
                ("fill", 7) if level >= 2 => {
                    candidates.extend(extra::suggest_blocks(current_prefix, 64));
                }
                ("fill", 8) if level >= 2 => {
                    candidates.extend(
                        ["replace", "destroy", "keep", "hollow", "outline"]
                            .into_iter()
                            .map(str::to_owned),
                    );
                }
                ("fill", 9) if level >= 2 => {
                    if parts
                        .get(8)
                        .is_some_and(|(_, v)| v.eq_ignore_ascii_case("replace"))
                    {
                        candidates.extend(extra::suggest_blocks(current_prefix, 64));
                    }
                }
                ("clone", 10) if level >= 2 => candidates.extend(["replace", "masked"].into_iter().map(str::to_owned)),
                ("clone", 11) if level >= 2 => candidates.extend(["normal", "force"].into_iter().map(str::to_owned)),
                ("locate", 1) if level >= 2 => candidates.push("structure".to_owned()),
                ("locate", 2) if level >= 2 => {
                    let with_ns = current_prefix.contains(':');
                    candidates.extend(crate::worldgen::structure::data::data().structures.keys().map(|name| {
                        if with_ns { format!("minecraft:{name}") } else { name.clone() }
                    }));
                }
                ("execute", 1) if level >= 2 => candidates.extend(["if", "unless"].into_iter().map(str::to_owned)),
                ("execute", 2) if level >= 2 => candidates.push("block".to_owned()),
                ("execute", 6) if level >= 2 => candidates.extend(extra::suggest_blocks(current_prefix, 64)),
                ("execute", 7) if level >= 2 => candidates.push("run".to_owned()),
                ("data", 1) if level >= 2 => candidates.push("get".to_owned()),
                ("data", 2) if level >= 2 => candidates.push("block".to_owned()),
                ("effect", 1) if level >= 2 => {
                    candidates.extend(["give", "clear"].into_iter().map(str::to_owned));
                }
                ("effect", 3) if level >= 2 => {
                    let with_ns = current_prefix.contains(':');
                    for eff in EffectType::ALL {
                        if with_ns {
                            candidates.push(format!("minecraft:{}", eff.name()));
                        } else {
                            candidates.push(eff.name().to_owned());
                        }
                    }
                }
                ("effect", 4) if level >= 2 => {
                    if parts
                        .get(1)
                        .is_some_and(|(_, v)| v.eq_ignore_ascii_case("give"))
                    {
                        candidates.push("infinite".to_owned());
                    }
                }
                ("effect", 6) if level >= 2 => {
                    if parts
                        .get(1)
                        .is_some_and(|(_, v)| v.eq_ignore_ascii_case("give"))
                    {
                        candidates.push("true".to_owned());
                        candidates.push("false".to_owned());
                    }
                }
                ("title", 2) if level >= 2 => {
                    candidates.extend(
                        ["clear", "reset", "title", "subtitle", "actionbar", "times"]
                            .into_iter()
                            .map(str::to_owned),
                    );
                }
                ("time", 1) if level >= 2 => {
                    candidates.extend(["set", "add", "query"].into_iter().map(str::to_owned));
                }
                ("time", 2) if level >= 2 => match parts.get(1).map(|(_, v)| *v) {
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
                    if let Some((_, rule)) = parts.get(1) {
                        if let Some(crate::game_state::GameRuleValue::Bool(_)) =
                            ctx.game.get_gamerule(rule)
                        {
                            candidates.push("true".into());
                            candidates.push("false".into());
                        }
                    }
                }
                ("ban" | "ban-ip" | "op", 1) if level >= 3 => {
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
                ("whitelist", 2) if level >= 3 => match parts.get(1).map(|(_, v)| *v) {
                    Some("add") => candidates.extend(online_names()),
                    Some("remove") => {
                        candidates.extend(ctx.admin.whitelist().into_iter().map(|e| e.name));
                    }
                    _ => {}
                },
                _ => {}
            }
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

/// Splits `stripped` into `(byte_start, slice)` tokens while keeping `[...]` spans intact.
fn split_suggest_parts(input: &str) -> Vec<(usize, &str)> {
    let mut parts = Vec::new();
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    while i < len {
        while i < len && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= len {
            break;
        }
        let start = i;
        let mut depth: usize = 0;
        let mut in_quotes = false;
        while i < len {
            if depth == 0 && !in_quotes && bytes[i].is_ascii_whitespace() {
                break;
            }
            let ch = input[i..].chars().next().unwrap();
            i += ch.len_utf8();
            if in_quotes {
                if ch == '\\' && i < len {
                    let next = input[i..].chars().next().unwrap();
                    i += next.len_utf8();
                } else if ch == '"' {
                    in_quotes = false;
                }
            } else {
                match ch {
                    '[' => depth += 1,
                    ']' => depth = depth.saturating_sub(1),
                    '"' => in_quotes = true,
                    _ => {}
                }
            }
        }
        parts.push((start, &input[start..i]));
    }
    parts
}

/// Computes in-bracket suggestions for selectors like `@e[`, `@e[type=c`, `@a[type=player,s`.
/// Returns `(char_offset_within_token, replace_len_chars, filter_prefix, candidates)`.
fn suggest_selector_options<'a>(
    token: &'a str,
    online_names: &[String],
) -> Option<(usize, usize, &'a str, Vec<String>)> {
    if !token.starts_with('@') || token.ends_with(']') {
        return None;
    }
    let bracket_idx = token.find('[')?;
    let inside = &token[bracket_idx + 1..];
    let last_comma = inside.rfind(',');
    let seg_start_in_token = match last_comma {
        Some(c) => bracket_idx + 1 + c + 1,
        None => bracket_idx + 1,
    };
    let raw_seg = &token[seg_start_in_token..];
    let leading_ws = raw_seg.len() - raw_seg.trim_start().len();
    let seg_start = seg_start_in_token + leading_ws;
    let seg = &token[seg_start..];

    if let Some(eq_pos) = seg.find('=') {
        let key = seg[..eq_pos].trim().to_ascii_lowercase();
        let val_start = seg_start + eq_pos + 1;
        let val = &token[val_start..];
        let (neg_prefix, val_body, body_start) = match val.strip_prefix('!') {
            Some(rest) => ("!", rest, val_start + 1),
            None => ("", val, val_start),
        };
        let _ = neg_prefix;
        let mut cands = Vec::new();
        match key.as_str() {
            "sort" => {
                cands.extend(
                    ["nearest", "furthest", "random", "arbitrary"]
                        .into_iter()
                        .map(str::to_owned),
                );
                let char_off = token[..val_start].chars().count();
                return Some((char_off, val.chars().count(), val, cands));
            }
            "gamemode" => {
                cands.extend(
                    ["survival", "creative", "adventure", "spectator"]
                        .into_iter()
                        .map(str::to_owned),
                );
                let char_off = token[..body_start].chars().count();
                return Some((char_off, val_body.chars().count(), val_body, cands));
            }
            "type" => {
                let with_ns = val_body.contains(':');
                for ty in selector::ENTITY_TYPES {
                    if with_ns {
                        cands.push(format!("minecraft:{ty}"));
                    } else {
                        cands.push((*ty).to_owned());
                    }
                }
                let char_off = token[..body_start].chars().count();
                return Some((char_off, val_body.chars().count(), val_body, cands));
            }
            "name" => {
                cands.extend(online_names.iter().cloned());
                let char_off = token[..body_start].chars().count();
                return Some((char_off, val_body.chars().count(), val_body, cands));
            }
            _ => {
                let char_off = token[..val_start].chars().count();
                return Some((char_off, val.chars().count(), val, cands));
            }
        }
    }

    let char_off = token[..seg_start].chars().count();
    let cands = selector::SELECTOR_OPTIONS
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    Some((char_off, seg.chars().count(), seg, cands))
}
