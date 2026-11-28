//! Additional op-level-2 commands:
//! `/setblock`, `/fill`, `/effect`, `/spawnpoint`, `/setworldspawn`, `/tellraw`, `/title`.

use mc_protocol::play;

use crate::{
    blocks::{self, BlockDef},
    chat,
    commands::{
        CommandContext, CommandOutput, CommandSender, Feedback, parser,
        selector::{self, ResolvedTarget},
    },
    effects::{
        ActiveEffect, EffectCommand, EffectType, INFINITE_DURATION, instant_damage_amount,
        instant_health_amount,
    },
    inventory::ItemStack,
    players::{Packet, PlayerCommand},
    sounds,
    text::Text,
};

/// Vanilla maximum volume for `/fill`.
pub const FILL_MAX_BLOCKS: i64 = 32_768;

// ---------------------------------------------------------------------------
// Block argument parsing (`stone`, `minecraft:oak_stairs[facing=east,half=top]`)
// ---------------------------------------------------------------------------

/// Parses a block state specification like `stone`, `minecraft:stone`, or
/// `minecraft:oak_stairs[facing=east,half=top]` using [`blocks`] property helpers.
pub fn parse_block_state(raw: &str) -> Result<(&'static BlockDef, u32), String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Expected block type".into());
    }

    let (name_part, props_part) = match trimmed.find('[') {
        Some(idx) => {
            let Some(rest) = trimmed[idx + 1..].strip_suffix(']') else {
                return Err(format!("Expected ']' in block state '{raw}'"));
            };
            (&trimmed[..idx], Some(rest))
        }
        None => (trimmed, None),
    };

    let lower_name = name_part.trim().to_ascii_lowercase();
    let short_name = lower_name.strip_prefix("minecraft:").unwrap_or(&lower_name);
    let Some(block) = blocks::by_name(short_name) else {
        return Err(format!("Unknown block type '{name_part}'"));
    };

    let Some(props_str) = props_part else {
        return Ok((block, block.default_state));
    };

    let props_str = props_str.trim();
    if props_str.is_empty() {
        return Ok((block, block.default_state));
    }

    let mut pairs: Vec<(String, String)> = Vec::new();
    for entry in props_str.split(',') {
        let entry = entry.trim();
        if entry.is_empty() {
            continue;
        }
        let Some((k, v)) = entry.split_once('=') else {
            return Err(format!(
                "Expected 'key=value' for block property '{entry}' on '{}'",
                block.name
            ));
        };
        let key = k.trim().to_ascii_lowercase();
        let val = v.trim().to_ascii_lowercase();
        let Some(prop_idx) = block.prop_index(&key) else {
            return Err(format!(
                "Block 'minecraft:{}' does not have property '{key}'",
                block.name
            ));
        };
        if !block.props[prop_idx].values.contains(&val.as_str()) {
            return Err(format!(
                "Block 'minecraft:{}' does not accept '{val}' for property '{key}'",
                block.name
            ));
        }
        pairs.push((key, val));
    }

    let borrowed: Vec<(&str, &str)> = pairs
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let state = block.state_with(&borrowed);
    Ok((block, state))
}

/// Suggests block names matching `prefix` (with or without `minecraft:`).
pub fn suggest_blocks(prefix: &str, limit: usize) -> Vec<String> {
    let lower = prefix.to_ascii_lowercase();
    let with_ns = lower.contains(':');
    let needle = lower.strip_prefix("minecraft:").unwrap_or(&lower);
    let mut out = Vec::new();
    for block in blocks::BLOCKS {
        if block.name.starts_with(needle) {
            if with_ns {
                out.push(format!("minecraft:{}", block.name));
            } else {
                out.push(block.name.to_owned());
            }
            if out.len() >= limit {
                break;
            }
        }
    }
    out
}

fn is_air_state(state: u32) -> bool {
    if state == blocks::AIR {
        return true;
    }
    blocks::by_state(state)
        .is_some_and(|b| matches!(b.name, "air" | "cave_air" | "void_air"))
}

fn valid_block_coords_in(dim: crate::world::Dimension, x: i32, y: i32, z: i32) -> bool {
    x.abs() <= 30_000_000 && z.abs() <= 30_000_000 && (dim.min_y()..dim.max_y()).contains(&y)
}

fn sender_dim(ctx: &CommandContext, sender: &CommandSender) -> crate::world::Dimension {
    sender
        .entity_id()
        .and_then(|id| ctx.players.find_by_entity(id))
        .map_or(crate::world::Dimension::Overworld, |p| p.dimension)
}

fn sender_pos(ctx: &CommandContext, sender: &CommandSender) -> Option<[f64; 3]> {
    sender
        .entity_id()
        .and_then(|id| ctx.players.find_by_entity(id))
        .map(|p| [p.x, p.y, p.z])
}

fn sender_yaw(ctx: &CommandContext, sender: &CommandSender) -> Option<f32> {
    sender
        .entity_id()
        .and_then(|id| ctx.players.find_by_entity(id))
        .map(|p| p.yaw)
}

fn parse_block_xyz(
    args: &[parser::Token],
    origin: Option<[f64; 3]>,
) -> Result<(i32, i32, i32), String> {
    let x = parser::parse_block_coord(&args[0].value, origin.map(|p| p[0]))
        .map_err(|e| e.to_string())?;
    let y = parser::parse_block_coord(&args[1].value, origin.map(|p| p[1]))
        .map_err(|e| e.to_string())?;
    let z = parser::parse_block_coord(&args[2].value, origin.map(|p| p[2]))
        .map_err(|e| e.to_string())?;
    Ok((x, y, z))
}

// ---------------------------------------------------------------------------
// /setblock <pos> <block> [replace|destroy|keep]
// ---------------------------------------------------------------------------

pub fn cmd_setblock(
    ctx: &CommandContext,
    sender: &CommandSender,
    args: &[parser::Token],
) -> CommandOutput {
    if args.len() != 4 && args.len() != 5 {
        return Err("Usage: /setblock <x> <y> <z> <block> [replace|destroy|keep]".into());
    }
    let dim = sender_dim(ctx, sender);
    let origin = sender_pos(ctx, sender);
    let (x, y, z) = parse_block_xyz(&args[0..3], origin)?;
    if !valid_block_coords_in(dim, x, y, z) {
        return Err("That position is out of this world!".into());
    }
    let (_, new_state) = parse_block_state(&args[3].value)?;
    let mode = args
        .get(4)
        .map(|t| t.value.to_ascii_lowercase())
        .unwrap_or_else(|| "replace".to_owned());
    if !matches!(mode.as_str(), "replace" | "destroy" | "keep") {
        return Err(format!(
            "Unknown setblock mode '{mode}' (expected replace, destroy, or keep)"
        ));
    }

    let old_state = ctx
        .world
        .block_state_sync_in(dim, x, y, z)
        .map_err(|e| e.to_string())?;

    match mode.as_str() {
        "keep" => {
            if !is_air_state(old_state) {
                return Err("Could not set the block".into());
            }
        }
        "destroy" => {
            if !is_air_state(old_state) {
                drop_destroyed_block(ctx, dim, x, y, z, old_state);
                sounds::play_block_break(&ctx.players, old_state, x, y, z, -1);
            }
        }
        "replace" => {
            if old_state == new_state {
                return Err("Could not set the block".into());
            }
        }
        _ => unreachable!(),
    }

    ctx.world
        .set_block_sync_in(dim, x, y, z, new_state)
        .map_err(|e| e.to_string())?;
    ctx.players.broadcast_block_change_in(dim, x, y, z, new_state, None);
    Ok(vec![Feedback::ok(format!("Changed the block at {x}, {y}, {z}"))])
}

fn drop_destroyed_block(
    ctx: &CommandContext,
    dim: crate::world::Dimension,
    x: i32,
    y: i32,
    z: i32,
    old_state: u32,
) {
    if let Some(block) = blocks::by_state(old_state) {
        if block.drop_item != 0 && block.drop_count > 0 {
            ctx.entities
                .drop_block_item_in(dim, x, y, z, ItemStack::new(block.drop_item, block.drop_count));
        }
    }
}

// ---------------------------------------------------------------------------
// /fill <from> <to> <block> [replace [filter]|destroy|keep|hollow|outline]
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug)]
enum FillMode {
    Replace(Option<&'static BlockDef>),
    Destroy,
    Keep,
    Hollow,
    Outline,
}

pub fn cmd_fill(
    ctx: &CommandContext,
    sender: &CommandSender,
    args: &[parser::Token],
) -> CommandOutput {
    if args.len() < 7 || args.len() > 9 {
        return Err(
            "Usage: /fill <from_x> <from_y> <from_z> <to_x> <to_y> <to_z> <block> [replace|destroy|keep|hollow|outline]"
                .into(),
        );
    }
    let dim = sender_dim(ctx, sender);
    let origin = sender_pos(ctx, sender);
    let (x1, y1, z1) = parse_block_xyz(&args[0..3], origin)?;
    let (x2, y2, z2) = parse_block_xyz(&args[3..6], origin)?;
    let (_, new_state) = parse_block_state(&args[6].value)?;

    let mode = match args.get(7).map(|t| t.value.to_ascii_lowercase()).as_deref() {
        None => {
            if args.len() > 7 {
                return Err("Unexpected trailing argument".into());
            }
            FillMode::Replace(None)
        }
        Some("replace") => {
            let filter = match args.get(8) {
                None => None,
                Some(tok) => {
                    let (def, _) = parse_block_state(&tok.value)?;
                    Some(def)
                }
            };
            FillMode::Replace(filter)
        }
        Some(other) => {
            if args.len() > 8 {
                return Err(format!("Unexpected argument after fill mode '{other}'"));
            }
            match other {
                "destroy" => FillMode::Destroy,
                "keep" => FillMode::Keep,
                "hollow" => FillMode::Hollow,
                "outline" => FillMode::Outline,
                _ => {
                    return Err(format!(
                        "Unknown fill mode '{other}' (expected replace, destroy, keep, hollow, or outline)"
                    ));
                }
            }
        }
    };

    let (min_x, max_x) = (x1.min(x2), x1.max(x2));
    let (min_y, max_y) = (y1.min(y2), y1.max(y2));
    let (min_z, max_z) = (z1.min(z2), z1.max(z2));

    if !valid_block_coords_in(dim, min_x, min_y, min_z)
        || !valid_block_coords_in(dim, max_x, max_y, max_z)
    {
        return Err("That position is out of this world!".into());
    }

    let dx = i64::from(max_x) - i64::from(min_x) + 1;
    let dy = i64::from(max_y) - i64::from(min_y) + 1;
    let dz = i64::from(max_z) - i64::from(min_z) + 1;
    let volume = dx.saturating_mul(dy).saturating_mul(dz);
    if volume > FILL_MAX_BLOCKS {
        return Err(format!(
            "Too many blocks in the specified area (maximum {FILL_MAX_BLOCKS}, specified {volume})"
        ));
    }

    let mut changes: Vec<(i32, i32, i32, u32)> = Vec::new();
    for x in min_x..=max_x {
        for y in min_y..=max_y {
            for z in min_z..=max_z {
                let is_shell = x == min_x
                    || x == max_x
                    || y == min_y
                    || y == max_y
                    || z == min_z
                    || z == max_z;
                let old_state = ctx
                    .world
                    .block_state_sync_in(dim, x, y, z)
                    .map_err(|e| e.to_string())?;
                let target_state = match mode {
                    FillMode::Replace(None) => Some(new_state),
                    FillMode::Replace(Some(filter_def)) => {
                        let matches = blocks::by_state(old_state)
                            .is_some_and(|b| b.name == filter_def.name);
                        matches.then_some(new_state)
                    }
                    FillMode::Keep => is_air_state(old_state).then_some(new_state),
                    FillMode::Destroy => {
                        if !is_air_state(old_state) {
                            drop_destroyed_block(ctx, dim, x, y, z, old_state);
                        }
                        Some(new_state)
                    }
                    FillMode::Hollow => Some(if is_shell { new_state } else { blocks::AIR }),
                    FillMode::Outline => is_shell.then_some(new_state),
                };

                if let Some(state) = target_state {
                    if old_state != state {
                        ctx.world
                            .set_block_sync_in(dim, x, y, z, state)
                            .map_err(|e| e.to_string())?;
                        changes.push((x, y, z, state));
                    }
                }
            }
        }
    }

    if changes.is_empty() {
        return Err("No blocks were filled".into());
    }
    ctx.players.broadcast_block_changes_in(dim, &changes, None);
    Ok(vec![Feedback::ok(format!(
        "Successfully filled {} block(s)",
        changes.len()
    ))])
}

// ---------------------------------------------------------------------------
// /effect give|clear <targets> <effect> [seconds] [amplifier] [hideParticles]
// ---------------------------------------------------------------------------

pub fn cmd_effect(
    ctx: &CommandContext,
    sender: &CommandSender,
    args: &[parser::Token],
) -> CommandOutput {
    let Some(sub) = args.first() else {
        return Err(
            "Usage: /effect give <targets> <effect> [seconds|infinite] [amplifier] [hideParticles] | /effect clear [targets] [effect]"
                .into(),
        );
    };

    match sub.value.to_ascii_lowercase().as_str() {
        "clear" => {
            if args.len() > 3 {
                return Err("Usage: /effect clear [targets] [effect]".into());
            }
            let targets: Vec<ResolvedTarget> = match args.get(1) {
                None => {
                    let player = selector::resolve_player(ctx, sender, None)?;
                    vec![ResolvedTarget::Player(player)]
                }
                Some(tok) => selector::resolve_entities(ctx, sender, &tok.value)?,
            };
            let effect = match args.get(2) {
                None => None,
                Some(tok) => {
                    let Some(eff) = EffectType::parse(&tok.value) else {
                        return Err(format!("Unknown effect '{}'", tok.value));
                    };
                    Some(eff)
                }
            };

            let mut applied = 0_usize;
            for target in &targets {
                match target {
                    ResolvedTarget::Player(p) => {
                        if ctx
                            .players
                            .send_command(p.entity_id, PlayerCommand::Effect(EffectCommand::Clear(effect)))
                        {
                            applied += 1;
                        }
                    }
                    ResolvedTarget::Entity(e) => {
                        if let Some(eff) = effect {
                            if ctx.entities.remove_effect_for_viewers(e.id, eff.id()) {
                                applied += 1;
                            }
                        } else {
                            for eff in EffectType::ALL {
                                ctx.entities.remove_effect_for_viewers(e.id, eff.id());
                            }
                            applied += 1;
                        }
                    }
                }
            }
            if applied == 0 {
                return Err("No target was found".into());
            }
            let msg = match (effect, targets.len()) {
                (Some(eff), 1) => {
                    format!("Removed effect {} from {}", eff.display_name(), targets[0].name())
                }
                (Some(eff), n) => format!("Removed effect {} from {n} targets", eff.display_name()),
                (None, 1) => format!("Removed every effect from {}", targets[0].name()),
                (None, n) => format!("Removed every effect from {n} targets"),
            };
            Ok(vec![Feedback::ok(msg)])
        }
        "give" => {
            if args.len() < 3 || args.len() > 6 {
                return Err(
                    "Usage: /effect give <targets> <effect> [seconds|infinite] [amplifier] [hideParticles]"
                        .into(),
                );
            }
            let targets = selector::resolve_entities(ctx, sender, &args[1].value)?;
            let Some(effect) = EffectType::parse(&args[2].value) else {
                return Err(format!("Unknown effect '{}'", args[2].value));
            };

            let duration_ticks: i32 = match args.get(3) {
                None => {
                    if effect.is_instant() {
                        1
                    } else {
                        30 * 20
                    }
                }
                Some(tok) if tok.value.eq_ignore_ascii_case("infinite") => {
                    if effect.is_instant() {
                        1
                    } else {
                        INFINITE_DURATION
                    }
                }
                Some(tok) => {
                    let secs = parser::parse_i32(&tok.value).map_err(|e| e.to_string())?;
                    if !(1..=1_000_000).contains(&secs) {
                        return Err("Duration must be between 1 and 1000000 seconds".into());
                    }
                    if effect.is_instant() {
                        secs
                    } else {
                        secs.saturating_mul(20)
                    }
                }
            };

            let amplifier: u8 = match args.get(4) {
                None => 0,
                Some(tok) => {
                    let amp = parser::parse_i32(&tok.value).map_err(|e| e.to_string())?;
                    if !(0..=255).contains(&amp) {
                        return Err("Amplifier must be between 0 and 255".into());
                    }
                    amp as u8
                }
            };

            let hide_particles = match args.get(5) {
                None => false,
                Some(tok) => match tok.value.to_ascii_lowercase().as_str() {
                    "true" => true,
                    "false" => false,
                    other => {
                        return Err(format!(
                            "Invalid boolean '{other}' for hideParticles (expected true or false)"
                        ));
                    }
                },
            };

            let cmd = EffectCommand::Give {
                effect,
                duration_ticks,
                amplifier,
                hide_particles,
            };
            let active = ActiveEffect::new(effect, duration_ticks, amplifier, hide_particles);

            let mut applied = 0_usize;
            for target in &targets {
                match target {
                    ResolvedTarget::Player(p) => {
                        if ctx
                            .players
                            .send_command(p.entity_id, PlayerCommand::Effect(cmd))
                        {
                            applied += 1;
                        }
                    }
                    ResolvedTarget::Entity(e) => match effect {
                        EffectType::InstantHealth => {
                            if e.kind.is_undead() {
                                ctx.entities.damage(e.id, instant_damage_amount(amplifier));
                            } else {
                                ctx.entities.heal(e.id, instant_health_amount(amplifier));
                            }
                            applied += 1;
                        }
                        EffectType::InstantDamage => {
                            if e.kind.is_undead() {
                                ctx.entities.heal(e.id, instant_health_amount(amplifier));
                            } else {
                                ctx.entities.damage(e.id, instant_damage_amount(amplifier));
                            }
                            applied += 1;
                        }
                        _ => {
                            if ctx.entities.send_effect_to_viewers(
                                e.id,
                                effect.id(),
                                i32::from(amplifier),
                                duration_ticks,
                                active.flags(),
                            ) {
                                applied += 1;
                            }
                        }
                    },
                }
            }

            if applied == 0 {
                return Err("Unable to apply this effect".into());
            }
            let msg = if targets.len() == 1 {
                format!(
                    "Applied effect {} to {}",
                    effect.display_name(),
                    targets[0].name()
                )
            } else {
                format!(
                    "Applied effect {} to {} targets",
                    effect.display_name(),
                    targets.len()
                )
            };
            Ok(vec![Feedback::ok(msg)])
        }
        other => Err(format!(
            "Unknown effect subcommand '{other}' (expected give or clear)"
        )),
    }
}

// ---------------------------------------------------------------------------
// /spawnpoint [targets] [pos] [angle]
// ---------------------------------------------------------------------------

pub fn cmd_spawnpoint(
    ctx: &CommandContext,
    sender: &CommandSender,
    args: &[parser::Token],
) -> CommandOutput {
    if !matches!(args.len(), 0 | 1 | 4 | 5) {
        return Err("Usage: /spawnpoint [targets] [x y z] [angle]".into());
    }
    let targets = selector::resolve_players(
        ctx,
        sender,
        args.first().map(|t| t.value.as_str()),
    )?;
    let dim = sender_dim(ctx, sender);
    let origin = sender_pos(ctx, sender);
    let (x, y, z) = if args.len() >= 4 {
        parse_block_xyz(&args[1..4], origin)?
    } else if let Some(pos) = origin {
        (
            pos[0].floor() as i32,
            pos[1].floor() as i32,
            pos[2].floor() as i32,
        )
    } else {
        return Err("Console must specify coordinates: /spawnpoint <targets> <x> <y> <z> [angle]".into());
    };
    if !valid_block_coords_in(dim, x, y, z) {
        return Err("That position is out of this world!".into());
    }
    let angle = match args.get(4) {
        Some(tok) => parser::parse_angle(&tok.value, sender_yaw(ctx, sender))
            .map_err(|e| e.to_string())?,
        None => 0.0,
    };

    for player in &targets {
        ctx.players.send_command(
            player.entity_id,
            PlayerCommand::SetSpawnPoint {
                pos: (x, y, z),
                angle,
            },
        );
    }

    let msg = if targets.len() == 1 {
        format!(
            "Set spawn point to {x}, {y}, {z} [{angle:.1}] in minecraft:overworld for {}",
            targets[0].username
        )
    } else {
        format!(
            "Set spawn point to {x}, {y}, {z} [{angle:.1}] in minecraft:overworld for {} players",
            targets.len()
        )
    };
    Ok(vec![Feedback::ok(msg)])
}

// ---------------------------------------------------------------------------
// /setworldspawn [pos] [angle]
// ---------------------------------------------------------------------------

pub fn cmd_setworldspawn(
    ctx: &CommandContext,
    sender: &CommandSender,
    args: &[parser::Token],
) -> CommandOutput {
    if !matches!(args.len(), 0 | 3 | 4) {
        return Err("Usage: /setworldspawn [x y z] [angle]".into());
    }
    let dim = sender_dim(ctx, sender);
    let origin = sender_pos(ctx, sender);
    let (x, y, z) = if args.len() >= 3 {
        parse_block_xyz(&args[0..3], origin)?
    } else if let Some(pos) = origin {
        (
            pos[0].floor() as i32,
            pos[1].floor() as i32,
            pos[2].floor() as i32,
        )
    } else {
        return Err("Console must specify coordinates: /setworldspawn <x> <y> <z> [angle]".into());
    };
    if !valid_block_coords_in(dim, x, y, z) {
        return Err("That position is out of this world!".into());
    }
    let angle = match args.get(3) {
        Some(tok) => parser::parse_angle(&tok.value, sender_yaw(ctx, sender))
            .map_err(|e| e.to_string())?,
        None => 0.0,
    };

    ctx.world.set_world_spawn(x, y, z, angle);
    ctx.players.broadcast(
        Packet::new(
            play::SERVER_SPAWN_POSITION_ID,
            play::encode_spawn_position(x, y, z, angle, 0.0),
        ),
        None,
    );
    Ok(vec![Feedback::ok(format!(
        "Set the world spawn point to {x}, {y}, {z} [{angle:.1}]"
    ))])
}

// ---------------------------------------------------------------------------
// /tellraw <targets> <json>
// ---------------------------------------------------------------------------

pub fn cmd_tellraw(
    ctx: &CommandContext,
    sender: &CommandSender,
    raw: &str,
    tokens: &[parser::Token],
) -> CommandOutput {
    if tokens.len() < 3 {
        return Err("Usage: /tellraw <targets> <message>".into());
    }
    let targets = selector::resolve_players(ctx, sender, Some(&tokens[1].value))?;
    let Some(json_str) = parser::remainder(raw, tokens, 2) else {
        return Err("Usage: /tellraw <targets> <message>".into());
    };
    let component = Text::from_json(json_str)?;
    for player in &targets {
        chat::send_component(&ctx.players, player.entity_id, &component);
    }
    Ok(Vec::new())
}

// ---------------------------------------------------------------------------
// /title <targets> <clear|reset|title|subtitle|actionbar|times> [...]
// ---------------------------------------------------------------------------

pub fn cmd_title(
    ctx: &CommandContext,
    sender: &CommandSender,
    raw: &str,
    tokens: &[parser::Token],
) -> CommandOutput {
    if tokens.len() < 3 {
        return Err(
            "Usage: /title <targets> <clear|reset|title|subtitle|actionbar|times> [...]".into(),
        );
    }
    let targets = selector::resolve_players(ctx, sender, Some(&tokens[1].value))?;
    let sub = tokens[2].value.to_ascii_lowercase();
    match sub.as_str() {
        "clear" => {
            if tokens.len() != 3 {
                return Err("Usage: /title <targets> clear".into());
            }
            let pkt = Packet::new(play::SERVER_CLEAR_TITLES_ID, play::encode_clear_titles(false));
            for player in &targets {
                ctx.players.send_to_entity(player.entity_id, pkt.clone());
            }
            let msg = if targets.len() == 1 {
                format!("Cleared titles for {}", targets[0].username)
            } else {
                format!("Cleared titles for {} players", targets.len())
            };
            Ok(vec![Feedback::ok(msg)])
        }
        "reset" => {
            if tokens.len() != 3 {
                return Err("Usage: /title <targets> reset".into());
            }
            let pkt = Packet::new(play::SERVER_CLEAR_TITLES_ID, play::encode_clear_titles(true));
            for player in &targets {
                ctx.players.send_to_entity(player.entity_id, pkt.clone());
            }
            let msg = if targets.len() == 1 {
                format!("Reset title options for {}", targets[0].username)
            } else {
                format!("Reset title options for {} players", targets.len())
            };
            Ok(vec![Feedback::ok(msg)])
        }
        "title" | "subtitle" | "actionbar" => {
            let Some(json_str) = parser::remainder(raw, tokens, 3) else {
                return Err(format!("Usage: /title <targets> {sub} <title>"));
            };
            let component = Text::from_json(json_str)?;
            let nbt = component.to_nbt();
            let pkt = match sub.as_str() {
                "title" => Packet::new(
                    play::SERVER_SET_TITLE_TEXT_ID,
                    play::encode_set_title_text(&nbt),
                ),
                "subtitle" => Packet::new(
                    play::SERVER_SET_TITLE_SUBTITLE_ID,
                    play::encode_set_title_subtitle(&nbt),
                ),
                _ => Packet::new(
                    play::SERVER_ACTION_BAR_ID,
                    play::encode_action_bar(&nbt),
                ),
            };
            for player in &targets {
                ctx.players.send_to_entity(player.entity_id, pkt.clone());
            }
            let msg = if targets.len() == 1 {
                format!("Showing new {sub} for {}", targets[0].username)
            } else {
                format!("Showing new {sub} for {} players", targets.len())
            };
            Ok(vec![Feedback::ok(msg)])
        }
        "times" => {
            if tokens.len() != 6 {
                return Err("Usage: /title <targets> times <fadeIn> <stay> <fadeOut>".into());
            }
            let parse_non_neg = |tok: &str| -> Result<i32, String> {
                let v = parser::parse_time_ticks(tok).map_err(|e| e.to_string())?;
                if v < 0 || v > i64::from(i32::MAX) {
                    return Err(format!("Title time '{tok}' must be non-negative"));
                }
                Ok(v as i32)
            };
            let fade_in = parse_non_neg(&tokens[3].value)?;
            let stay = parse_non_neg(&tokens[4].value)?;
            let fade_out = parse_non_neg(&tokens[5].value)?;
            let pkt = Packet::new(
                play::SERVER_SET_TITLE_TIME_ID,
                play::encode_set_title_time(fade_in, stay, fade_out),
            );
            for player in &targets {
                ctx.players.send_to_entity(player.entity_id, pkt.clone());
            }
            let msg = if targets.len() == 1 {
                format!("Changed title display times for {}", targets[0].username)
            } else {
                format!("Changed title display times for {} players", targets.len())
            };
            Ok(vec![Feedback::ok(msg)])
        }
        other => Err(format!(
            "Unknown title subcommand '{other}' (expected clear, reset, title, subtitle, actionbar, or times)"
        )),
    }
}
