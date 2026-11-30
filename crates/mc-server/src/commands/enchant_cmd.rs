//! `/enchant <targets> <enchantment> [level]` (permission level 2).

use crate::{
    commands::{CommandContext, CommandOutput, CommandSender, Feedback, parser, selector},
    enchant,
    players::PlayerCommand,
};

pub fn cmd_enchant(ctx: &CommandContext, sender: &CommandSender, args: &[parser::Token]) -> CommandOutput {
    if args.len() < 2 || args.len() > 3 {
        return Err("Usage: /enchant <targets> <enchantment> [level]".into());
    }
    let targets = selector::resolve_players(ctx, sender, Some(&args[0].value))?;
    let name = args[1].value.to_ascii_lowercase();
    let Some(id) = enchant::id_by_name(&name) else {
        return Err(format!("Unknown enchantment '{}'", args[1].value));
    };
    let max = enchant::def(id).map_or(1, |d| d.max_level);
    let level = match args.get(2) {
        None => 1,
        Some(token) => {
            let parsed = parser::parse_i32(&token.value).map_err(|e| e.to_string())?;
            if !(0..=255).contains(&parsed) {
                return Err("Level must be between 0 and 255".into());
            }
            parsed as u8
        }
    };
    if level == 0 || level > max {
        return Err(format!(
            "{} does not support level {level} (maximum {max})",
            enchant::def(id).map_or("enchantment", |d| d.name)
        ));
    }
    let mut sent = 0_usize;
    for target in &targets {
        if ctx.players.send_command(target.entity_id, PlayerCommand::Enchant { id, level }) {
            sent += 1;
        }
    }
    if sent == 0 {
        return Err("No player was found".into());
    }
    let label = enchant::def(id).map_or("enchantment", |d| d.name);
    Ok(vec![Feedback::ok(if sent == 1 {
        format!("Applied enchantment {label} {level} to {}'s held item", targets[0].username)
    } else {
        format!("Applied enchantment {label} {level} to {sent} targets")
    })])
}

#[cfg(test)]
mod tests {
    use crate::{
        enchant::{self, ids},
        inventory::ItemStack,
    };

    #[test]
    fn apply_checks_support_level_and_compatibility() {
        let mut sword = ItemStack::new(931, 1);
        assert!(enchant::apply_command(&mut sword, ids::SHARPNESS, 5).is_ok());
        assert_eq!(sword.enchant_level(ids::SHARPNESS), 5);
        assert!(enchant::apply_command(&mut sword, ids::SHARPNESS, 6).is_err());
        assert!(enchant::apply_command(&mut sword, ids::SMITE, 1).is_err());
        assert!(enchant::apply_command(&mut sword, ids::PROTECTION, 1).is_err());
        assert!(enchant::apply_command(&mut sword, ids::UNBREAKING, 3).is_ok());
        assert!(enchant::apply_command(&mut ItemStack::EMPTY, ids::SHARPNESS, 1).is_err());
        assert_eq!(enchant::id_by_name("minecraft:Sharpness".to_ascii_lowercase().as_str()), Some(ids::SHARPNESS));
    }
}
