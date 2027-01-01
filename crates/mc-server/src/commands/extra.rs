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
    x.unsigned_abs() <= 30_000_000 && z.unsigned_abs() <= 30_000_000 && (dim.min_y()..dim.max_y()).contains(&y)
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

pub fn execute_block_condition(ctx: &CommandContext, sender: &CommandSender, args: &[parser::Token]) -> Result<bool, String> {
    let dim = sender_dim(ctx, sender);
    let (x, y, z) = parse_block_xyz(&args[..3], sender_pos(ctx, sender))?;
    if !valid_block_coords_in(dim, x, y, z) { return Err("That position is out of this world!".into()); }
    let (_, expected) = parse_block_state(&args[3].value)?;
    let actual = ctx.world.block_state_sync_in(dim, x, y, z).map_err(|e| e.to_string())?;
    Ok(actual == expected)
}

pub fn cmd_data(ctx: &CommandContext, sender: &CommandSender, args: &[parser::Token]) -> CommandOutput {
    if args.len() != 5 || args[0].value != "get" || args[1].value != "block" {
        return Err("Usage: /data get block <pos> (sign text only)".into());
    }
    let dim = sender_dim(ctx, sender);
    let (x, y, z) = parse_block_xyz(&args[2..5], sender_pos(ctx, sender))?;
    if !valid_block_coords_in(dim, x, y, z) { return Err("That position is out of this world!".into()); }
    let state = ctx.world.block_state_sync_in(dim, x, y, z).map_err(|e| e.to_string())?;
    if !crate::signs::is_sign_state(state) {
        return Err("Only sign text is supported by /data get block".into());
    }
    let text = ctx.world.signs.get(dim, (x, y, z)).unwrap_or_default();
    let value = serde_json::json!({ "front": text.front, "back": text.back });
    Ok(vec![Feedback::ok(format!("Sign text at {x}, {y}, {z}: {value}"))])
}

/// Copies block states only. Block entities are rejected to avoid losing their data.
pub fn cmd_clone(ctx: &CommandContext, sender: &CommandSender, args: &[parser::Token]) -> CommandOutput {
    if !(9..=11).contains(&args.len()) {
        return Err("Usage: /clone <begin> <end> <destination> [replace|masked] [normal|force]".into());
    }
    let mode = args.get(9).map_or("replace", |t| t.value.as_str());
    let overlap_mode = args.get(10).map_or("normal", |t| t.value.as_str());
    if !matches!(mode, "replace" | "masked") || !matches!(overlap_mode, "normal" | "force") {
        return Err("Supported clone modes: replace or masked; normal or force".into());
    }
    let dim = sender_dim(ctx, sender);
    let origin = sender_pos(ctx, sender);
    let a = parse_block_xyz(&args[0..3], origin)?;
    let b = parse_block_xyz(&args[3..6], origin)?;
    let dest = parse_block_xyz(&args[6..9], origin)?;
    let min = (a.0.min(b.0), a.1.min(b.1), a.2.min(b.2));
    let max = (a.0.max(b.0), a.1.max(b.1), a.2.max(b.2));
    if !valid_block_coords_in(dim, min.0, min.1, min.2) || !valid_block_coords_in(dim, max.0, max.1, max.2) || !valid_block_coords_in(dim, dest.0, dest.1, dest.2) {
        return Err("That position is out of this world!".into());
    }
    let size = (i64::from(max.0) - i64::from(min.0) + 1, i64::from(max.1) - i64::from(min.1) + 1, i64::from(max.2) - i64::from(min.2) + 1);
    if size.0 * size.1 * size.2 > FILL_MAX_BLOCKS {
        return Err(format!("Too many blocks (maximum {FILL_MAX_BLOCKS})"));
    }
    let end = (i64::from(dest.0) + size.0 - 1, i64::from(dest.1) + size.1 - 1, i64::from(dest.2) + size.2 - 1);
    if end.0 > 30_000_000 || end.2 > 30_000_000 || end.1 >= i64::from(dim.max_y()) {
        return Err("That position is out of this world!".into());
    }
    if overlap_mode == "normal" && i64::from(dest.0) <= i64::from(max.0) && end.0 >= i64::from(min.0)
        && i64::from(dest.1) <= i64::from(max.1) && end.1 >= i64::from(min.1)
        && i64::from(dest.2) <= i64::from(max.2) && end.2 >= i64::from(min.2) {
        return Err("Source and destination overlap; use force".into());
    }
    let mut changes = Vec::new();
    for x in min.0..=max.0 { for y in min.1..=max.1 { for z in min.2..=max.2 {
        let state = ctx.world.block_state_sync_in(dim, x, y, z).map_err(|e| e.to_string())?;
        if mode == "masked" && is_air_state(state) { continue; }
        let (dx, dy, dz) = (dest.0 + (x - min.0), dest.1 + (y - min.1), dest.2 + (z - min.2));
        let old = ctx.world.block_state_sync_in(dim, dx, dy, dz).map_err(|e| e.to_string())?;
        if mc_protocol::block_entities::block_entity_type(state).is_some() || mc_protocol::block_entities::block_entity_type(old).is_some() {
            return Err("Cloning block entities is not supported".into());
        }
        if old != state { changes.push((dx, dy, dz, state)); }
    } } }
    if changes.is_empty() { return Err("No blocks were changed".into()); }
    for &(x, y, z, state) in &changes {
        ctx.world.set_block_sync_in(dim, x, y, z, state).map_err(|e| e.to_string())?;
        ctx.players.broadcast_block_change_in(dim, x, y, z, state, None);
    }
    Ok(vec![Feedback::ok(format!("Cloned {} blocks", changes.len()))])
}

/// Searches a bounded area, using the world's seed on the blocking worker.
pub async fn cmd_locate(ctx: &CommandContext, sender: &CommandSender, args: &[parser::Token]) -> CommandOutput {
    if args.len() != 2 || args[0].value != "structure" {
        return Err("Usage: /locate structure <structure> (Overworld, within 8 chunks)".into());
    }
    if sender_dim(ctx, sender) != crate::world::Dimension::Overworld {
        return Err("Structure search currently supports the Overworld only".into());
    }
    let name = args[1].value.strip_prefix("minecraft:").unwrap_or(&args[1].value).to_owned();
    if !crate::worldgen::structure::data::data().structures.contains_key(&name) {
        return Err(format!("Unknown structure '{name}'"));
    }
    let pos = sender_pos(ctx, sender).unwrap_or([0.0, 0.0, 0.0]);
    let (x, z) = (pos[0].floor() as i32, pos[2].floor() as i32);
    let world = ctx.world.clone();
    let found = tokio::task::spawn_blocking(move || world.with_generation_seed(|| {
        crate::worldgen::structure::starts_near(x.div_euclid(16), z.div_euclid(16), 8)
            .iter().filter(|start| start.structure == name)
            .map(|start| (start.chunk.0 * 16 + 8, start.chunk.1 * 16 + 8))
            .min_by_key(|&(sx, sz)| {
                let dx = i64::from(sx) - i64::from(x);
                let dz = i64::from(sz) - i64::from(z);
                dx * dx + dz * dz
            })
    })).await.map_err(|e| e.to_string())?;
    match found {
        Some((sx, sz)) => Ok(vec![Feedback::ok(format!("Nearest matching structure start within 8 chunks: {sx}, ~, {sz}"))]),
        None => Err("No matching structure found within 8 chunks".into()),
    }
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

pub async fn cmd_fill(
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

    let ctx = ctx.clone();
    tokio::task::spawn_blocking(move || {
        let mut count = 0;
        for cx in min_x.div_euclid(16)..=max_x.div_euclid(16) {
            for cz in min_z.div_euclid(16)..=max_z.div_euclid(16) {
                let mut positions = Vec::new();
                let shell = |(x, y, z)| {
                    x == min_x || x == max_x || y == min_y || y == max_y || z == min_z || z == max_z
                };
                for x in min_x.max(cx * 16)..=max_x.min(cx * 16 + 15) {
                    for y in min_y..=max_y {
                        for z in min_z.max(cz * 16)..=max_z.min(cz * 16 + 15) {
                            if !matches!(mode, FillMode::Outline) || shell((x, y, z)) {
                                positions.push((x, y, z));
                            }
                        }
                    }
                }
                if positions.is_empty() {
                    continue;
                }
                let edits = ctx.world.edit_chunk(dim, (cx, cz), &positions, |pos, old| match mode {
                    FillMode::Replace(Some(filter)) => blocks::by_state(old)
                        .is_some_and(|b| b.name == filter.name)
                        .then_some(new_state),
                    FillMode::Keep => is_air_state(old).then_some(new_state),
                    FillMode::Hollow if !shell(pos) => Some(blocks::AIR),
                    _ => Some(new_state),
                }).map_err(|error| format!("Fill stopped after {count} block(s): {error}"))?;
                let mut changes = Vec::with_capacity(edits.len());
                for (x, y, z, old, new) in edits {
                    if matches!(mode, FillMode::Destroy) && !is_air_state(old) {
                        drop_destroyed_block(&ctx, dim, x, y, z, old);
                    }
                    changes.push((x, y, z, new));
                }
                count += changes.len();
                ctx.players.broadcast_block_changes_in(dim, &changes, None);
            }
        }
        if count == 0 {
            return Err("No blocks were filled".into());
        }
        Ok(vec![Feedback::ok(format!("Successfully filled {count} block(s)"))])
    })
    .await
    .map_err(|error| format!("Fill task failed: {error}"))?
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
    let angle = match args.get(3) {
        Some(tok) => parser::parse_angle(&tok.value, sender_yaw(ctx, sender))
            .map_err(|e| e.to_string())?,
        None => 0.0,
    };

    ctx.world
        .set_world_spawn(x, y, z, angle)
        .map_err(|error| format!("Could not set world spawn: {error}"))?;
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
