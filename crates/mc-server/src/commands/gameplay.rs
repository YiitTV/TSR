//! Level-2 gameplay commands: `/seed`, `/gamemode`, `/tp` (`/teleport`),
//! `/give`, `/time`, `/weather`, `/difficulty`, `/gamerule`, `/say`, `/clear`.

use tracing::info;

use crate::{
    chat,
    commands::{
        CommandContext, CommandOutput, CommandSender, Feedback, items, parser,
        selector::{self, ResolvedTarget},
    },
    game_state::{Difficulty, GameMode, GameRules, WeatherKind},
    players::PlayerCommand,
    text::{Color, Text},
    world::valid_position,
};

pub fn cmd_seed(ctx: &CommandContext) -> CommandOutput {
    let seed = ctx.world.seed();
    let component = Text::plain("Seed: [")
        .extra(Text::plain(seed.to_string()).color(Color::Green))
        .extra(Text::plain("]"));
    Ok(vec![Feedback::styled(component, format!("Seed: [{seed}]"))])
}

pub fn cmd_gamemode(
    ctx: &CommandContext,
    sender: &CommandSender,
    args: &[parser::Token],
) -> CommandOutput {
    if args.is_empty() || args.len() > 2 {
        return Err("Usage: /gamemode <survival|creative|adventure|spectator> [targets]".into());
    }
    let Some(mode) = GameMode::parse(&args[0].value) else {
        return Err(format!("Unknown game mode '{}'", args[0].value));
    };
    let targets = selector::resolve_players(ctx, sender, args.get(1).map(|t| t.value.as_str()))?;
    let mode_label = title_case(mode.name());
    let mut updated = 0_usize;
    for target in &targets {
        if ctx
            .players
            .send_command(target.entity_id, PlayerCommand::SetGameMode(mode))
        {
            updated += 1;
            if sender.entity_id() != Some(target.entity_id) {
                let notice = Text::plain(format!(
                    "Your game mode has been updated to {mode_label} Mode"
                ));
                chat::send_component(&ctx.players, target.entity_id, &notice);
            }
        }
    }
    if updated == 0 {
        return Err("No player was found".into());
    }
    if targets.len() == 1 {
        let target = &targets[0];
        if sender.entity_id() == Some(target.entity_id) {
            Ok(vec![Feedback::ok(format!(
                "Set own game mode to {mode_label} Mode"
            ))])
        } else {
            Ok(vec![Feedback::ok(format!(
                "Set {}'s game mode to {mode_label} Mode",
                target.username
            ))])
        }
    } else {
        Ok(vec![Feedback::ok(format!(
            "Set game mode to {mode_label} Mode for {updated} players"
        ))])
    }
}

pub fn cmd_tp(
    ctx: &CommandContext,
    sender: &CommandSender,
    args: &[parser::Token],
) -> CommandOutput {
    let origin = sender
        .entity_id()
        .and_then(|id| ctx.players.find_by_entity(id));

    match args.len() {
        // /tp <destination_entity>
        1 => {
            let mover = ResolvedTarget::Player(selector::resolve_player(ctx, sender, None)?);
            let dest = selector::resolve_entity(ctx, sender, &args[0].value)?;
            let pos = dest.pos();
            let (yaw, pitch) = dest.rot();
            teleport_target(ctx, &mover, pos[0], pos[1], pos[2], Some(yaw), Some(pitch))?;
            Ok(vec![Feedback::ok(format!(
                "Teleported {} to {}",
                mover.name(),
                dest.name()
            ))])
        }
        // /tp <targets> <destination_entity>
        2 => {
            let targets = selector::resolve_entities(ctx, sender, &args[0].value)?;
            let dest = selector::resolve_entity(ctx, sender, &args[1].value)?;
            let pos = dest.pos();
            let (yaw, pitch) = dest.rot();
            let mut moved = 0_usize;
            for target in &targets {
                teleport_target(ctx, target, pos[0], pos[1], pos[2], Some(yaw), Some(pitch))?;
                moved += 1;
            }
            if targets.len() == 1 {
                Ok(vec![Feedback::ok(format!(
                    "Teleported {} to {}",
                    targets[0].name(),
                    dest.name()
                ))])
            } else {
                Ok(vec![Feedback::ok(format!(
                    "Teleported {moved} entities to {}",
                    dest.name()
                ))])
            }
        }
        // /tp <x> <y> <z>
        3 => {
            let mover = selector::resolve_player(ctx, sender, None)?;
            let base = origin.as_ref().unwrap_or(&mover);
            let x = parser::parse_coord(&args[0].value, Some(base.x)).map_err(|e| e.to_string())?;
            let y = parser::parse_coord(&args[1].value, Some(base.y)).map_err(|e| e.to_string())?;
            let z = parser::parse_coord(&args[2].value, Some(base.z)).map_err(|e| e.to_string())?;
            teleport_target(ctx, &ResolvedTarget::Player(mover.clone()), x, y, z, None, None)?;
            Ok(vec![Feedback::ok(format!(
                "Teleported {} to {x:.2}, {y:.2}, {z:.2}",
                mover.username
            ))])
        }
        // /tp <targets> <x> <y> <z> [yaw pitch]
        4 | 6 => {
            let targets = selector::resolve_entities(ctx, sender, &args[0].value)?;
            let base_pos = origin
                .as_ref()
                .map(|p| [p.x, p.y, p.z])
                .or_else(|| (targets.len() == 1).then(|| targets[0].pos()));
            let base_rot = origin
                .as_ref()
                .map(|p| (p.yaw, p.pitch))
                .or_else(|| (targets.len() == 1).then(|| targets[0].rot()));
            let x = parser::parse_coord(&args[1].value, base_pos.map(|p| p[0]))
                .map_err(|e| e.to_string())?;
            let y = parser::parse_coord(&args[2].value, base_pos.map(|p| p[1]))
                .map_err(|e| e.to_string())?;
            let z = parser::parse_coord(&args[3].value, base_pos.map(|p| p[2]))
                .map_err(|e| e.to_string())?;
            let (yaw, pitch) = if args.len() == 6 {
                let yaw = parser::parse_angle(&args[4].value, base_rot.map(|r| r.0))
                    .map_err(|e| e.to_string())?;
                let pitch = parser::parse_angle(&args[5].value, base_rot.map(|r| r.1))
                    .map_err(|e| e.to_string())?;
                (Some(yaw), Some(pitch))
            } else {
                (None, None)
            };
            let mut moved = 0_usize;
            for target in &targets {
                teleport_target(ctx, target, x, y, z, yaw, pitch)?;
                moved += 1;
            }
            if targets.len() == 1 {
                Ok(vec![Feedback::ok(format!(
                    "Teleported {} to {x:.2}, {y:.2}, {z:.2}",
                    targets[0].name()
                ))])
            } else {
                Ok(vec![Feedback::ok(format!(
                    "Teleported {moved} entities to {x:.2}, {y:.2}, {z:.2}"
                ))])
            }
        }
        // /tp <x> <y> <z> <yaw> <pitch>
        5 if parser::looks_like_coord(&args[0].value) => {
            let mover = selector::resolve_player(ctx, sender, None)?;
            let base = origin.as_ref().unwrap_or(&mover);
            let x = parser::parse_coord(&args[0].value, Some(base.x)).map_err(|e| e.to_string())?;
            let y = parser::parse_coord(&args[1].value, Some(base.y)).map_err(|e| e.to_string())?;
            let z = parser::parse_coord(&args[2].value, Some(base.z)).map_err(|e| e.to_string())?;
            let yaw =
                parser::parse_angle(&args[3].value, Some(base.yaw)).map_err(|e| e.to_string())?;
            let pitch =
                parser::parse_angle(&args[4].value, Some(base.pitch)).map_err(|e| e.to_string())?;
            teleport_target(
                ctx,
                &ResolvedTarget::Player(mover.clone()),
                x,
                y,
                z,
                Some(yaw),
                Some(pitch),
            )?;
            Ok(vec![Feedback::ok(format!(
                "Teleported {} to {x:.2}, {y:.2}, {z:.2}",
                mover.username
            ))])
        }
        _ => Err("Usage: /tp <destination> | /tp <x> <y> <z> | /tp <targets> <destination|x y z>".into()),
    }
}

#[allow(clippy::too_many_arguments)]
fn teleport_target(
    ctx: &CommandContext,
    target: &ResolvedTarget,
    x: f64,
    y: f64,
    z: f64,
    yaw: Option<f32>,
    pitch: Option<f32>,
) -> Result<(), String> {
    if !valid_position(x, y, z) {
        return Err("Position is outside the supported world bounds".into());
    }
    let ok = match target {
        ResolvedTarget::Player(p) => ctx.players.send_command(
            p.entity_id,
            PlayerCommand::Teleport {
                x,
                y,
                z,
                yaw,
                pitch,
            },
        ),
        ResolvedTarget::Entity(e) => ctx.entities.teleport(e.id, [x, y, z], yaw, pitch),
    };
    if !ok {
        return Err("No entity was found".into());
    }
    Ok(())
}

pub fn cmd_give(
    ctx: &CommandContext,
    sender: &CommandSender,
    args: &[parser::Token],
) -> CommandOutput {
    if args.len() < 2 || args.len() > 3 {
        return Err("Usage: /give <targets> <item> [count]".into());
    }
    let targets = selector::resolve_players(ctx, sender, Some(&args[0].value))?;
    let Some((item_id, canonical)) = items::resolve_item(&args[1].value) else {
        return Err(format!("Unknown item '{}'", args[1].value));
    };
    let count: u32 = match args.get(2) {
        None => 1,
        Some(tok) => {
            let parsed = parser::parse_i32(&tok.value).map_err(|e| e.to_string())?;
            if !(1..=6400).contains(&parsed) {
                return Err("Count must be between 1 and 6400".into());
            }
            parsed as u32
        }
    };
    let mut given = 0_usize;
    for target in &targets {
        if ctx
            .players
            .send_command(target.entity_id, PlayerCommand::Give { item_id, count })
        {
            given += 1;
        }
    }
    if given == 0 {
        return Err("No player was found".into());
    }
    if targets.len() == 1 {
        Ok(vec![Feedback::ok(format!(
            "Gave {count} [minecraft:{canonical}] to {}",
            targets[0].username
        ))])
    } else {
        Ok(vec![Feedback::ok(format!(
            "Gave {count} [minecraft:{canonical}] to {given} players"
        ))])
    }
}

pub fn cmd_time(ctx: &CommandContext, args: &[parser::Token]) -> CommandOutput {
    if args.len() != 2 {
        return Err(
            "Usage: /time set <value> | /time add <value> | /time query <daytime|gametime|day>"
                .into(),
        );
    }
    match args[0].value.to_ascii_lowercase().as_str() {
        "set" => {
            let ticks = match args[1].value.to_ascii_lowercase().as_str() {
                "day" => 1_000,
                "noon" => 6_000,
                "night" => 13_000,
                "midnight" => 18_000,
                "sunset" => 12_000,
                "sunrise" => 23_000,
                other => {
                    let v = parser::parse_time_ticks(other).map_err(|e| e.to_string())?;
                    if v < 0 {
                        return Err("Time value must not be negative".into());
                    }
                    v
                }
            };
            ctx.game.set_time(ticks);
            Ok(vec![Feedback::ok(format!("Set the time to {ticks}"))])
        }
        "add" => {
            let delta = parser::parse_time_ticks(&args[1].value).map_err(|e| e.to_string())?;
            ctx.game.add_time(delta);
            let now = ctx.game.snapshot().day_time();
            Ok(vec![Feedback::ok(format!("Set the time to {now}"))])
        }
        "query" => {
            let snap = ctx.game.snapshot();
            let value = match args[1].value.to_ascii_lowercase().as_str() {
                "daytime" => snap.day_time(),
                "gametime" => snap.world_age,
                "day" => snap.day(),
                other => {
                    return Err(format!(
                        "Unknown time query '{other}' (expected daytime, gametime, or day)"
                    ));
                }
            };
            Ok(vec![Feedback::ok(format!("The time is {value}"))])
        }
        other => Err(format!(
            "Unknown time subcommand '{other}' (expected set, add, or query)"
        )),
    }
}

pub fn cmd_weather(ctx: &CommandContext, args: &[parser::Token]) -> CommandOutput {
    if args.is_empty() || args.len() > 2 {
        return Err("Usage: /weather <clear|rain|thunder> [duration]".into());
    }
    let Some(kind) = WeatherKind::parse(&args[0].value) else {
        return Err(format!(
            "Unknown weather '{}' (expected clear, rain, or thunder)",
            args[0].value
        ));
    };
    let duration = match args.get(1) {
        None => None,
        Some(tok) => {
            Some(parser::parse_weather_duration_ticks(&tok.value).map_err(|e| e.to_string())?)
        }
    };
    ctx.game.set_weather(kind, duration);
    let msg = match kind {
        WeatherKind::Clear => "Set the weather to clear",
        WeatherKind::Rain => "Set the weather to rain",
        WeatherKind::Thunder => "Set the weather to rain & thunder",
    };
    Ok(vec![Feedback::ok(msg)])
}

pub fn cmd_difficulty(ctx: &CommandContext, args: &[parser::Token]) -> CommandOutput {
    if args.is_empty() {
        let current = title_case(ctx.game.difficulty().name());
        return Ok(vec![Feedback::ok(format!("The difficulty is {current}"))]);
    }
    if args.len() > 1 {
        return Err("Usage: /difficulty [peaceful|easy|normal|hard]".into());
    }
    let Some(diff) = Difficulty::parse(&args[0].value) else {
        return Err(format!("Unknown difficulty '{}'", args[0].value));
    };
    ctx.game.set_difficulty(diff).map_err(|e| e.to_string())?;
    let label = title_case(diff.name());
    Ok(vec![Feedback::ok(format!(
        "The difficulty has been set to {label}"
    ))])
}

pub fn cmd_gamerule(ctx: &CommandContext, args: &[parser::Token]) -> CommandOutput {
    if args.is_empty() || args.len() > 2 {
        return Err("Usage: /gamerule <rule> [value]".into());
    }
    let Some(canonical) = GameRules::canonical_name(&args[0].value) else {
        return Err(format!("Unknown game rule '{}'", args[0].value));
    };
    if let Some(value_tok) = args.get(1) {
        let value = ctx
            .game
            .set_gamerule(canonical, &value_tok.value)
            .map_err(|e| e.to_string())?;
        Ok(vec![Feedback::ok(format!(
            "Gamerule {canonical} is now set to: {value}"
        ))])
    } else {
        let value = ctx
            .game
            .get_gamerule(canonical)
            .ok_or_else(|| format!("Unknown game rule '{}'", args[0].value))?;
        Ok(vec![Feedback::ok(format!(
            "Gamerule {canonical} is currently set to: {value}"
        ))])
    }
}

pub fn cmd_say(
    ctx: &CommandContext,
    sender: &CommandSender,
    raw: &str,
    tokens: &[parser::Token],
) -> CommandOutput {
    let Some(message) = parser::remainder(raw, tokens, 1) else {
        return Err("Usage: /say <message>".into());
    };
    info!(sender = sender.name(), "[{}] {message}", sender.name());
    let component = Text::translate(
        "chat.type.announcement",
        vec![Text::plain(sender.name()), Text::plain(message)],
    );
    chat::broadcast_component(&ctx.players, &component);
    Ok(Vec::new())
}

pub fn cmd_clear(
    ctx: &CommandContext,
    sender: &CommandSender,
    args: &[parser::Token],
) -> CommandOutput {
    if args.len() > 1 {
        return Err("Usage: /clear [targets]".into());
    }
    let targets = selector::resolve_players(ctx, sender, args.first().map(|t| t.value.as_str()))?;
    let mut cleared = 0_usize;
    for target in &targets {
        if ctx
            .players
            .send_command(target.entity_id, PlayerCommand::ClearInventory)
        {
            cleared += 1;
        }
    }
    if cleared == 0 {
        return Err("No player was found".into());
    }
    if targets.len() == 1 {
        Ok(vec![Feedback::ok(format!(
            "Cleared the inventory of {}",
            targets[0].username
        ))])
    } else {
        Ok(vec![Feedback::ok(format!(
            "Cleared the inventory of {cleared} players"
        ))])
    }
}

pub fn cmd_summon(
    ctx: &CommandContext,
    sender: &CommandSender,
    args: &[parser::Token],
) -> CommandOutput {
    if args.len() != 1 && args.len() != 4 {
        return Err("Usage: /summon <entity> [x y z]".into());
    }
    let extra = crate::vehicles::summon_extra(&args[0].value);
    let mob_kind = crate::mobs::MobKind::parse(&args[0].value);
    if extra.is_none() && mob_kind.is_none() {
        return Err(format!("Unable to summon entity '{}'", args[0].value));
    }
    let origin = sender
        .entity_id()
        .and_then(|id| ctx.players.find_by_entity(id));
    let dim = origin
        .as_ref()
        .map_or(crate::world::Dimension::Overworld, |p| p.dimension);
    let (x, y, z) = if args.len() == 4 {
        let x = parser::parse_coord(&args[1].value, origin.as_ref().map(|p| p.x))
            .map_err(|e| e.to_string())?;
        let y = parser::parse_coord(&args[2].value, origin.as_ref().map(|p| p.y))
            .map_err(|e| e.to_string())?;
        let z = parser::parse_coord(&args[3].value, origin.as_ref().map(|p| p.z))
            .map_err(|e| e.to_string())?;
        (x, y, z)
    } else if let Some(player) = origin {
        (player.x, player.y, player.z)
    } else {
        return Err("Console must specify coordinates: /summon <entity> <x> <y> <z>".into());
    };
    if !valid_position(x, y, z) {
        return Err("Position is outside the supported world bounds".into());
    }
    if let Some(extra) = extra {
        let name = extra.type_name();
        ctx.entities.spawn_extra(dim, extra, [x, y, z], 0.0, 0.0);
        return Ok(vec![Feedback::ok(format!("Summoned new {name}"))]);
    }
    let Some(mob_kind) = mob_kind else {
        return Err(format!("Unable to summon entity '{}'", args[0].value));
    };
    ctx.entities.spawn_mob_in(dim, mob_kind, [x, y, z], true);
    Ok(vec![Feedback::ok(format!(
        "Summoned new {}",
        mob_kind.display_name()
    ))])
}

pub fn cmd_experience(
    ctx: &CommandContext,
    sender: &CommandSender,
    args: &[parser::Token],
) -> CommandOutput {
    if args.len() != 3 && args.len() != 4 {
        return Err("Usage: /experience <add|set> <targets> <amount> [points|levels]".into());
    }
    let sub = args[0].value.to_ascii_lowercase();
    if !matches!(sub.as_str(), "add" | "set") {
        return Err(format!(
            "Unknown experience subcommand '{}' (expected add or set)",
            args[0].value
        ));
    }
    let targets = selector::resolve_players(ctx, sender, Some(&args[1].value))?;
    let amount = parser::parse_i32(&args[2].value).map_err(|e| e.to_string())?;
    let unit = match args.get(3).map(|t| t.value.to_ascii_lowercase()) {
        None => "points".to_owned(),
        Some(u) if u == "points" || u == "levels" => u,
        Some(other) => {
            return Err(format!(
                "Unknown experience unit '{other}' (expected points or levels)"
            ));
        }
    };
    if sub == "set" && amount < 0 {
        return Err("Experience amount must not be negative when using set".into());
    }
    let action = match (sub.as_str(), unit.as_str()) {
        ("add", "points") => crate::experience::XpAction::AddPoints(amount),
        ("add", "levels") => crate::experience::XpAction::AddLevels(amount),
        ("set", "points") => crate::experience::XpAction::SetPoints(amount),
        _ => crate::experience::XpAction::SetLevels(amount),
    };
    let mut updated = 0_usize;
    for target in &targets {
        if ctx
            .players
            .send_command(target.entity_id, PlayerCommand::Experience(action))
        {
            updated += 1;
        }
    }
    if updated == 0 {
        return Err("No player was found".into());
    }
    let msg = if targets.len() == 1 {
        if sub == "add" {
            format!("Gave {amount} experience {unit} to {}", targets[0].username)
        } else {
            format!("Set {amount} experience {unit} on {}", targets[0].username)
        }
    } else if sub == "add" {
        format!("Gave {amount} experience {unit} to {updated} players")
    } else {
        format!("Set {amount} experience {unit} on {updated} players")
    };
    Ok(vec![Feedback::ok(msg)])
}

fn title_case(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        None => String::new(),
        Some(first) => first.to_uppercase().chain(chars).collect(),
    }
}
