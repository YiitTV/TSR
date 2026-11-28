//! Level-0 player commands: `/help`, `/list`, `/msg` (`/tell`, `/w`), `/me`,
//! and `/kill` (self at level 0, targeting others at level 2).

use tracing::info;

use crate::{
    chat,
    commands::{
        COMMAND_SPECS, CommandContext, CommandOutput, CommandSender, Feedback, parser,
        selector::{self, ResolvedTarget},
    },
    players::PlayerCommand,
    text::Text,
};

pub fn cmd_help(sender: &CommandSender, args: &[parser::Token]) -> CommandOutput {
    let level = sender.permission_level();
    if let Some(arg) = args.first() {
        let name = arg.value.trim_start_matches('/').to_ascii_lowercase();
        let Some(spec) = COMMAND_SPECS
            .iter()
            .find(|s| s.name == name || s.aliases.contains(&name.as_str()))
        else {
            return Err(format!("Unknown command: '{name}'"));
        };
        if level < spec.min_level {
            return Err(format!("Unknown command: '{name}'"));
        }
        return Ok(vec![Feedback::ok(format!(
            "/{} - {}",
            spec.usage, spec.summary
        ))]);
    }

    let mut out = vec![Feedback::ok("Available commands:")];
    for spec in COMMAND_SPECS {
        if level >= spec.min_level {
            out.push(Feedback::ok(format!("/{} - {}", spec.usage, spec.summary)));
        }
    }
    Ok(out)
}

pub fn cmd_list(ctx: &CommandContext) -> CommandOutput {
    let online = ctx.players.list();
    let max = ctx.config.status.max_players;
    let names: Vec<&str> = online.iter().map(|p| p.username.as_str()).collect();
    let message = if names.is_empty() {
        format!("There are 0 of a max of {max} players online")
    } else {
        format!(
            "There are {} of a max of {max} players online: {}",
            names.len(),
            names.join(", ")
        )
    };
    Ok(vec![Feedback::ok(message)])
}

pub fn cmd_msg(
    ctx: &CommandContext,
    sender: &CommandSender,
    raw: &str,
    tokens: &[parser::Token],
) -> CommandOutput {
    if tokens.len() < 3 {
        return Err("Usage: /msg <targets> <message>".into());
    }
    let Some(message) = parser::remainder(raw, tokens, 2) else {
        return Err("Usage: /msg <targets> <message>".into());
    };
    let targets = selector::resolve_players(ctx, sender, Some(&tokens[1].value))?;
    let mut console_feedback = Vec::new();
    let mut delivered = 0_usize;
    for target in &targets {
        if chat::send_private(&ctx.players, sender.name(), &target.username, message) {
            delivered += 1;
            if sender.entity_id().is_none() {
                console_feedback.push(Feedback::ok(format!(
                    "You whisper to {}: {message}",
                    target.username
                )));
            }
        }
    }
    if delivered == 0 {
        return Err("No player was found".into());
    }
    Ok(console_feedback)
}

pub fn cmd_me(
    ctx: &CommandContext,
    sender: &CommandSender,
    raw: &str,
    tokens: &[parser::Token],
) -> CommandOutput {
    let Some(action) = parser::remainder(raw, tokens, 1) else {
        return Err("Usage: /me <action>".into());
    };
    info!(sender = sender.name(), "* {} {action}", sender.name());
    let component = Text::translate(
        "chat.type.emote",
        vec![Text::plain(sender.name()), Text::plain(action)],
    );
    chat::broadcast_component(&ctx.players, &component);
    Ok(Vec::new())
}

pub fn cmd_kill(
    ctx: &CommandContext,
    sender: &CommandSender,
    args: &[parser::Token],
) -> CommandOutput {
    if args.len() > 1 {
        return Err("Usage: /kill [targets]".into());
    }
    let targets: Vec<ResolvedTarget> = match args.first() {
        None => vec![ResolvedTarget::Player(selector::resolve_player(
            ctx, sender, None,
        )?)],
        Some(arg) => {
            let resolved = selector::resolve_entities(ctx, sender, &arg.value)?;
            let hits_other = resolved
                .iter()
                .any(|t| sender.entity_id() != Some(t.entity_id()));
            if hits_other && sender.permission_level() < 2 {
                return Err("You do not have permission to kill other players".into());
            }
            resolved
        }
    };
    let mut killed = 0_usize;
    for target in &targets {
        let ok = match target {
            ResolvedTarget::Player(p) => ctx.players.send_command(p.entity_id, PlayerCommand::Kill),
            ResolvedTarget::Entity(e) => ctx.entities.kill(e.id),
        };
        if ok {
            killed += 1;
        }
    }
    if killed == 0 {
        return Err("No entity was found".into());
    }
    if targets.len() == 1 {
        Ok(vec![Feedback::ok(format!("Killed {}", targets[0].name()))])
    } else {
        Ok(vec![Feedback::ok(format!("Killed {killed} entities"))])
    }
}
