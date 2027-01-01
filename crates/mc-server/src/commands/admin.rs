//! Level-3/4 server administration commands: `/kick`, `/ban`, `/ban-ip`,
//! `/pardon`, `/pardon-ip`, `/banlist`, `/whitelist`, `/op`, `/deop`,
//! `/save-all`, `/stop`.

use std::{net::IpAddr, time::Duration};

use tokio::time::{Instant, timeout_at};
use uuid::Uuid;

use crate::{
    authentication::offline_uuid,
    chat,
    commands::{CommandContext, CommandOutput, CommandSender, Feedback, parser},
    players::PlayerCommand,
    text::Text,
};

pub fn cmd_kick(
    ctx: &CommandContext,
    sender: &CommandSender,
    raw: &str,
    tokens: &[parser::Token],
) -> CommandOutput {
    if tokens.len() < 2 {
        return Err("Usage: /kick <targets> [reason]".into());
    }
    let targets = crate::commands::selector::resolve_players(ctx, sender, Some(&tokens[1].value))?;
    let reason = parser::remainder(raw, tokens, 2).unwrap_or("Kicked by an operator.");
    let disconnect = Text::plain(reason);
    let mut kicked = Vec::new();
    for target in &targets {
        if ctx
            .players
            .send_command(target.entity_id, PlayerCommand::Kick(disconnect.clone()))
        {
            kicked.push(target.username.clone());
        }
    }
    if kicked.is_empty() {
        return Err("No player was found".into());
    }
    Ok(kicked
        .into_iter()
        .map(|name| Feedback::ok(format!("Kicked {name}: {reason}")))
        .collect())
}

pub fn cmd_ban(
    ctx: &CommandContext,
    sender: &CommandSender,
    raw: &str,
    tokens: &[parser::Token],
) -> CommandOutput {
    if tokens.len() < 2 {
        return Err("Usage: /ban <player> [reason]".into());
    }
    let (uuid, name, online_entity) = resolve_identity(ctx, &tokens[1].value);
    let reason = parser::remainder(raw, tokens, 2);
    let entry = ctx
        .admin
        .ban_player(uuid, &name, sender.name(), reason)
        .map_err(|e| e.to_string())?;
    let Some(entry) = entry else {
        return Err(format!("Nothing changed. {name} is already banned"));
    };
    if let Some(entity_id) = online_entity {
        let disconnect = Text::translate(
            "multiplayer.disconnect.banned.reason",
            vec![Text::plain(&entry.reason)],
        );
        ctx.players
            .send_command(entity_id, PlayerCommand::Kick(disconnect));
    }
    Ok(vec![Feedback::ok(format!(
        "Banned {}: {}",
        entry.name, entry.reason
    ))])
}

pub fn cmd_ban_ip(
    ctx: &CommandContext,
    sender: &CommandSender,
    raw: &str,
    tokens: &[parser::Token],
) -> CommandOutput {
    if tokens.len() < 2 {
        return Err("Usage: /ban-ip <ip|player> [reason]".into());
    }
    let target = &tokens[1].value;
    let ip: IpAddr = match target.parse() {
        Ok(ip) => ip,
        Err(_) => {
            let Some(snap) = ctx.players.find_by_name(target) else {
                return Err(format!("Invalid IP address or unknown player '{target}'"));
            };
            let Some(ip) = ctx.players.ip_of(snap.entity_id) else {
                return Err(format!(
                    "Could not determine IP address for {}",
                    snap.username
                ));
            };
            ip
        }
    };
    let reason = parser::remainder(raw, tokens, 2);
    let entry = ctx
        .admin
        .ban_ip(ip, sender.name(), reason)
        .map_err(|e| e.to_string())?;
    let Some(entry) = entry else {
        return Err(format!("Nothing changed. {ip} is already banned"));
    };
    let disconnect = Text::translate(
        "multiplayer.disconnect.banned_ip.reason",
        vec![Text::plain(&entry.reason)],
    );
    let affected = ctx.players.find_by_ip(ip);
    for player in &affected {
        ctx.players
            .send_command(player.entity_id, PlayerCommand::Kick(disconnect.clone()));
    }
    Ok(vec![Feedback::ok(format!(
        "Banned IP {}: {}",
        entry.ip, entry.reason
    ))])
}

pub fn cmd_pardon(ctx: &CommandContext, args: &[parser::Token]) -> CommandOutput {
    if args.len() != 1 {
        return Err("Usage: /pardon <player>".into());
    }
    let removed = ctx
        .admin
        .pardon_player(&args[0].value)
        .map_err(|e| e.to_string())?;
    let Some(entry) = removed else {
        return Err(format!("Nothing changed. {} is not banned", args[0].value));
    };
    Ok(vec![Feedback::ok(format!("Unbanned {}", entry.name))])
}

pub fn cmd_pardon_ip(ctx: &CommandContext, args: &[parser::Token]) -> CommandOutput {
    if args.len() != 1 {
        return Err("Usage: /pardon-ip <ip>".into());
    }
    let ip: IpAddr = args[0]
        .value
        .parse()
        .map_err(|_| format!("Invalid IP address '{}'", args[0].value))?;
    let removed = ctx.admin.pardon_ip(ip).map_err(|e| e.to_string())?;
    let Some(entry) = removed else {
        return Err(format!("Nothing changed. {ip} is not banned"));
    };
    Ok(vec![Feedback::ok(format!("Unbanned IP {}", entry.ip))])
}

pub fn cmd_banlist(ctx: &CommandContext, args: &[parser::Token]) -> CommandOutput {
    if args.len() > 1 {
        return Err("Usage: /banlist [players|ips]".into());
    }
    let mode = args
        .first()
        .map(|t| t.value.to_ascii_lowercase())
        .unwrap_or_else(|| "players".to_owned());
    match mode.as_str() {
        "players" => {
            let bans = ctx.admin.banned_players();
            if bans.is_empty() {
                return Ok(vec![Feedback::ok("There are no bans")]);
            }
            let mut out = vec![Feedback::ok(format!("There are {} ban(s):", bans.len()))];
            for ban in bans {
                out.push(Feedback::ok(format!(
                    "{} was banned by {}: {}",
                    ban.name, ban.source, ban.reason
                )));
            }
            Ok(out)
        }
        "ips" => {
            let bans = ctx.admin.banned_ips();
            if bans.is_empty() {
                return Ok(vec![Feedback::ok("There are no IP bans")]);
            }
            let mut out = vec![Feedback::ok(format!("There are {} IP ban(s):", bans.len()))];
            for ban in bans {
                out.push(Feedback::ok(format!(
                    "{} was banned by {}: {}",
                    ban.ip, ban.source, ban.reason
                )));
            }
            Ok(out)
        }
        other => Err(format!(
            "Unknown banlist type '{other}' (expected players or ips)"
        )),
    }
}

pub fn cmd_whitelist(ctx: &CommandContext, args: &[parser::Token]) -> CommandOutput {
    let Some(sub) = args.first() else {
        return Err("Usage: /whitelist <on|off|add|remove|list|reload>".into());
    };
    match sub.value.to_ascii_lowercase().as_str() {
        "on" => {
            if ctx.admin.set_whitelist_enabled(true) {
                Ok(vec![Feedback::ok("Whitelist is now turned on")])
            } else {
                Err("Whitelist is already turned on".into())
            }
        }
        "off" => {
            if ctx.admin.set_whitelist_enabled(false) {
                Ok(vec![Feedback::ok("Whitelist is now turned off")])
            } else {
                Err("Whitelist is already turned off".into())
            }
        }
        "list" => {
            let list = ctx.admin.whitelist();
            if list.is_empty() {
                Ok(vec![Feedback::ok("There are no whitelisted players")])
            } else {
                let names: Vec<&str> = list.iter().map(|e| e.name.as_str()).collect();
                Ok(vec![Feedback::ok(format!(
                    "There are {} whitelisted player(s): {}",
                    names.len(),
                    names.join(", ")
                ))])
            }
        }
        "reload" => {
            ctx.admin.reload_whitelist().map_err(|e| e.to_string())?;
            Ok(vec![Feedback::ok("Reloaded the whitelist")])
        }
        "add" => {
            if args.len() != 2 {
                return Err("Usage: /whitelist add <player>".into());
            }
            let (uuid, name, _) = resolve_identity(ctx, &args[1].value);
            if ctx
                .admin
                .add_whitelist(uuid, &name)
                .map_err(|e| e.to_string())?
            {
                Ok(vec![Feedback::ok(format!("Added {name} to the whitelist"))])
            } else {
                Err(format!("{name} is already whitelisted"))
            }
        }
        "remove" => {
            if args.len() != 2 {
                return Err("Usage: /whitelist remove <player>".into());
            }
            let Some(removed) = ctx
                .admin
                .remove_whitelist(&args[1].value)
                .map_err(|e| e.to_string())?
            else {
                return Err(format!("{} is not whitelisted", args[1].value));
            };
            Ok(vec![Feedback::ok(format!(
                "Removed {} from the whitelist",
                removed.name
            ))])
        }
        other => Err(format!(
            "Unknown whitelist subcommand '{other}' (expected on, off, add, remove, list, or reload)"
        )),
    }
}

pub fn cmd_op(ctx: &CommandContext, args: &[parser::Token]) -> CommandOutput {
    if args.len() != 1 {
        return Err("Usage: /op <player>".into());
    }
    let (uuid, name, online_entity) = resolve_identity(ctx, &args[0].value);
    let level = ctx.admin.default_op_level();
    if !ctx
        .admin
        .add_op(uuid, &name, Some(level))
        .map_err(|e| e.to_string())?
    {
        return Err(format!("Nothing changed. {name} is already an operator"));
    }
    if let Some(entity_id) = online_entity {
        ctx.players
            .send_command(entity_id, PlayerCommand::UpdatePermissionLevel(level));
        let notice = Text::plain(format!("Made {name} a server operator"));
        chat::send_component(&ctx.players, entity_id, &notice);
    }
    Ok(vec![Feedback::ok(format!("Made {name} a server operator"))])
}

pub fn cmd_deop(ctx: &CommandContext, args: &[parser::Token]) -> CommandOutput {
    if args.len() != 1 {
        return Err("Usage: /deop <player>".into());
    }
    let Some(removed) = ctx
        .admin
        .remove_op(&args[0].value)
        .map_err(|e| e.to_string())?
    else {
        return Err(format!(
            "Nothing changed. {} is not an operator",
            args[0].value
        ));
    };
    let online = ctx.players.find_by_name(&removed.name).or_else(|| {
        Uuid::parse_str(&removed.uuid)
            .ok()
            .and_then(|u| ctx.players.find_by_uuid(u))
    });
    if let Some(snap) = online {
        ctx.players
            .send_command(snap.entity_id, PlayerCommand::UpdatePermissionLevel(0));
        let notice = Text::plain(format!("Made {} no longer a server operator", removed.name));
        chat::send_component(&ctx.players, snap.entity_id, &notice);
    }
    Ok(vec![Feedback::ok(format!(
        "Made {} no longer a server operator",
        removed.name
    ))])
}

pub async fn cmd_save_all(ctx: &CommandContext) -> CommandOutput {
    let deadline = Instant::now() + Duration::from_secs(3);
    let waiters = ctx.players.request_save_all();
    let world_save = crate::server::save_state(ctx.game.clone(), ctx.entities.clone());
    let player_saves = async {
        let mut failures = Vec::new();
        for (name, waiter) in waiters {
            let reason = match timeout_at(deadline, waiter).await {
                Ok(Ok(Ok(()))) => continue,
                Ok(Ok(Err(error))) => error.to_string(),
                Ok(Err(_)) => "connection closed before confirming the save".to_owned(),
                Err(_) => "save timed out".to_owned(),
            };
            failures.push(format!("{name} ({reason})"));
        }
        failures
    };
    let (world_result, player_failures) = tokio::join!(world_save, player_saves);
    world_result.map_err(|e| format!("Could not save world state: {e}"))?;
    if !player_failures.is_empty() {
        return Err(format!(
            "Could not save players: {}",
            player_failures.join(", ")
        ));
    }
    Ok(vec![Feedback::ok("Saved the game")])
}

pub fn cmd_stop(ctx: &CommandContext) -> CommandOutput {
    let _ = ctx.shutdown.send(true);
    Ok(vec![Feedback::ok("Stopping the server")])
}

fn resolve_identity(ctx: &CommandContext, name: &str) -> (Uuid, String, Option<i32>) {
    if let Some(snap) = ctx.players.find_by_name(name) {
        (snap.uuid, snap.username, Some(snap.entity_id))
    } else {
        (offline_uuid(name), name.to_owned(), None)
    }
}
