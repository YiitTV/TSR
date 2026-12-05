#![allow(dead_code)]

//! Status effects (mob effects) for Minecraft 1.21.11 (protocol 774).
//!
//! Registry ids are 0-indexed directly from the vanilla `MobEffects` class
//! (`minecraft-1.21.11-client.jar`, `cfo.class`):
//! * `0` = `speed`
//! * `1` = `slowness`
//! * `2` = `haste`
//! * `4` = `strength`
//! * `5` = `instant_health`
//! * `6` = `instant_damage`
//! * `7` = `jump_boost`
//! * `9` = `regeneration`
//! * `10` = `resistance`
//! * `11` = `fire_resistance`
//! * `15` = `night_vision`
//!
//! Packets (protocol 774): Entity Effect (`0x82`), Remove Entity Effect (`0x4c`),
//! and Update Attributes (`0x81`, `generic.movement_speed` key `22`) so Speed
//! and Slowness take immediate effect on the vanilla client.

use std::collections::BTreeMap;

use mc_protocol::play;

use crate::players::Packet;

/// Infinite effect duration sentinel in protocol 774 (`-1`).
pub const INFINITE_DURATION: i32 = -1;

/// Supported status effects with exact 1.21.11 `minecraft:mob_effect` registry ids.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Ord, PartialOrd)]
pub enum EffectType {
    Speed,
    Slowness,
    Haste,
    MiningFatigue,
    Strength,
    InstantHealth,
    InstantDamage,
    JumpBoost,
    Regeneration,
    Resistance,
    FireResistance,
    WaterBreathing,
    Invisibility,
    NightVision,
    Weakness,
    Poison,
    Luck,
    SlowFalling,
    Hunger,
    Absorption,
}

impl EffectType {
    pub const ALL: &'static [EffectType] = &[
        Self::Speed,
        Self::Slowness,
        Self::Haste,
        Self::MiningFatigue,
        Self::Strength,
        Self::InstantHealth,
        Self::InstantDamage,
        Self::JumpBoost,
        Self::Regeneration,
        Self::Resistance,
        Self::FireResistance,
        Self::WaterBreathing,
        Self::Invisibility,
        Self::NightVision,
        Self::Weakness,
        Self::Poison,
        Self::Luck,
        Self::SlowFalling,
        Self::Hunger,
        Self::Absorption,
    ];

    /// 0-based `minecraft:mob_effect` registry protocol id for 1.21.11.
    pub fn id(self) -> i32 {
        match self {
            Self::Speed => 0,
            Self::Slowness => 1,
            Self::Haste => 2,
            Self::MiningFatigue => 3,
            Self::Strength => 4,
            Self::InstantHealth => 5,
            Self::InstantDamage => 6,
            Self::JumpBoost => 7,
            Self::Regeneration => 9,
            Self::Resistance => 10,
            Self::FireResistance => 11,
            Self::WaterBreathing => 12,
            Self::Invisibility => 13,
            Self::NightVision => 15,
            Self::Weakness => 17,
            Self::Poison => 18,
            Self::Luck => 25,
            Self::SlowFalling => 27,
            Self::Hunger => 16,
            Self::Absorption => 21,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Speed => "speed",
            Self::Slowness => "slowness",
            Self::Haste => "haste",
            Self::MiningFatigue => "mining_fatigue",
            Self::Strength => "strength",
            Self::InstantHealth => "instant_health",
            Self::InstantDamage => "instant_damage",
            Self::JumpBoost => "jump_boost",
            Self::Regeneration => "regeneration",
            Self::Resistance => "resistance",
            Self::FireResistance => "fire_resistance",
            Self::WaterBreathing => "water_breathing",
            Self::Invisibility => "invisibility",
            Self::NightVision => "night_vision",
            Self::Weakness => "weakness",
            Self::Poison => "poison",
            Self::Luck => "luck",
            Self::SlowFalling => "slow_falling",
            Self::Hunger => "hunger",
            Self::Absorption => "absorption",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Speed => "Speed",
            Self::Slowness => "Slowness",
            Self::Haste => "Haste",
            Self::MiningFatigue => "Mining Fatigue",
            Self::Strength => "Strength",
            Self::InstantHealth => "Instant Health",
            Self::InstantDamage => "Instant Damage",
            Self::JumpBoost => "Jump Boost",
            Self::Regeneration => "Regeneration",
            Self::Resistance => "Resistance",
            Self::FireResistance => "Fire Resistance",
            Self::WaterBreathing => "Water Breathing",
            Self::Invisibility => "Invisibility",
            Self::NightVision => "Night Vision",
            Self::Weakness => "Weakness",
            Self::Poison => "Poison",
            Self::Luck => "Luck",
            Self::SlowFalling => "Slow Falling",
            Self::Hunger => "Hunger",
            Self::Absorption => "Absorption",
        }
    }

    pub fn is_instant(self) -> bool {
        matches!(self, Self::InstantHealth | Self::InstantDamage)
    }

    pub fn affects_movement_speed(self) -> bool {
        matches!(self, Self::Speed | Self::Slowness)
    }

    /// Parses an effect name (`speed`, `minecraft:night_vision`, case-insensitive).
    pub fn parse(raw: &str) -> Option<Self> {
        let lower = raw.trim().to_ascii_lowercase();
        let key = lower.strip_prefix("minecraft:").unwrap_or(&lower);
        match key {
            "speed" => Some(Self::Speed),
            "slowness" => Some(Self::Slowness),
            "haste" => Some(Self::Haste),
            "mining_fatigue" => Some(Self::MiningFatigue),
            "strength" => Some(Self::Strength),
            "instant_health" => Some(Self::InstantHealth),
            "instant_damage" => Some(Self::InstantDamage),
            "jump_boost" => Some(Self::JumpBoost),
            "regeneration" => Some(Self::Regeneration),
            "resistance" => Some(Self::Resistance),
            "fire_resistance" => Some(Self::FireResistance),
            "water_breathing" => Some(Self::WaterBreathing),
            "invisibility" => Some(Self::Invisibility),
            "night_vision" => Some(Self::NightVision),
            "weakness" => Some(Self::Weakness),
            "poison" => Some(Self::Poison),
            "luck" => Some(Self::Luck),
            "slow_falling" => Some(Self::SlowFalling),
            "hunger" => Some(Self::Hunger),
            "absorption" => Some(Self::Absorption),
            _ => None,
        }
    }
}

/// Instant Health healing amount (`4 << amplifier`, vanilla formula).
pub fn instant_health_amount(amplifier: u8) -> f32 {
    let shift = i32::from(amplifier.min(20));
    4.0 * 2.0_f32.powi(shift)
}

/// Instant Damage amount (`6 << amplifier`, vanilla formula).
pub fn instant_damage_amount(amplifier: u8) -> f32 {
    let shift = i32::from(amplifier.min(20));
    6.0 * 2.0_f32.powi(shift)
}

/// Instant effects (healing / harming) ignore their duration, so splash
/// potions pass the hit intensity in it: `INTENSITY_BASE + percent`.
pub const INTENSITY_BASE: i32 = 1_000_000_000;

pub fn instant_intensity_duration(intensity: f32) -> i32 {
    INTENSITY_BASE + (intensity.clamp(0.0, 1.0) * 100.0).round() as i32
}

/// Intensity (0..=1) encoded in the duration of an instant effect command.
pub fn instant_intensity(duration_ticks: i32) -> f32 {
    if duration_ticks >= INTENSITY_BASE {
        ((duration_ticks - INTENSITY_BASE) as f32 / 100.0).clamp(0.0, 1.0)
    } else {
        1.0
    }
}

/// Instant effect amount at `intensity` (`(int)(amount * intensity + 0.5)`).
pub fn scaled_instant(amount: f32, intensity: f32) -> f32 {
    if intensity >= 1.0 {
        amount
    } else {
        (amount * intensity + 0.5).floor()
    }
}

/// Command sent to a player's connection task from `/effect`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EffectCommand {
    Give {
        effect: EffectType,
        /// Remaining duration in ticks, or [`INFINITE_DURATION`] (`-1`).
        duration_ticks: i32,
        amplifier: u8,
        hide_particles: bool,
    },
    Clear(Option<EffectType>),
}

/// One active status effect tracked on a player.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ActiveEffect {
    pub effect: EffectType,
    pub amplifier: u8,
    /// Remaining ticks (`> 0`), or [`INFINITE_DURATION`] (`-1`) for infinite.
    pub duration_ticks: i32,
    pub show_particles: bool,
    pub show_icon: bool,
    pub ambient: bool,
}

impl ActiveEffect {
    pub fn new(effect: EffectType, duration_ticks: i32, amplifier: u8, hide_particles: bool) -> Self {
        Self {
            effect,
            amplifier,
            duration_ticks,
            show_particles: !hide_particles,
            show_icon: true,
            ambient: false,
        }
    }

    pub fn flags(&self) -> u8 {
        (u8::from(self.ambient) * play::EFFECT_FLAG_AMBIENT)
            | (u8::from(self.show_particles) * play::EFFECT_FLAG_SHOW_PARTICLES)
            | (u8::from(self.show_icon) * play::EFFECT_FLAG_SHOW_ICON)
    }

    pub fn packet(&self, entity_id: i32) -> Packet {
        Packet::new(
            play::SERVER_ENTITY_EFFECT_ID,
            play::encode_entity_effect(
                entity_id,
                self.effect.id(),
                i32::from(self.amplifier),
                self.duration_ticks,
                self.flags(),
            ),
        )
    }
}

/// Outcome of one 20-TPS tick of [`ActiveEffects`].
#[derive(Clone, Debug, Default)]
pub struct EffectTickResult {
    pub packets: Vec<Packet>,
    pub health_changed: bool,
}

/// Per-player active status effect container.
#[derive(Clone, Debug, Default)]
pub struct ActiveEffects {
    effects: BTreeMap<EffectType, ActiveEffect>,
    tick_counter: u64,
}

impl ActiveEffects {
    pub fn is_empty(&self) -> bool {
        self.effects.is_empty()
    }

    pub fn len(&self) -> usize {
        self.effects.len()
    }

    pub fn get(&self, effect: EffectType) -> Option<&ActiveEffect> {
        self.effects.get(&effect)
    }

    pub fn has(&self, effect: EffectType) -> bool {
        self.effects.contains_key(&effect)
    }

    pub fn amplifier(&self, effect: EffectType) -> Option<u8> {
        self.effects.get(&effect).map(|e| e.amplifier)
    }

    /// Applies or updates a non-instant effect and returns packets to send to the client.
    pub fn apply(&mut self, entity_id: i32, active: ActiveEffect) -> Vec<Packet> {
        if active.effect.is_instant() {
            return Vec::new();
        }
        let mut packets = Vec::new();
        let pkt = active.packet(entity_id);
        let speed_changed = active.effect.affects_movement_speed();
        self.effects.insert(active.effect, active);
        packets.push(pkt);
        if speed_changed {
            packets.push(self.movement_speed_packet(entity_id));
        }
        packets
    }

    /// Removes one effect if present. Returns `(removed, packets)`.
    pub fn remove(&mut self, entity_id: i32, effect: EffectType) -> (bool, Vec<Packet>) {
        if self.effects.remove(&effect).is_none() {
            return (false, Vec::new());
        }
        let mut packets = vec![Packet::new(
            play::SERVER_REMOVE_ENTITY_EFFECT_ID,
            play::encode_remove_entity_effect(entity_id, effect.id()),
        )];
        if effect.affects_movement_speed() {
            packets.push(self.movement_speed_packet(entity_id));
        }
        (true, packets)
    }

    /// Removes all active effects. Returns `(count, packets)`.
    pub fn clear(&mut self, entity_id: i32) -> (usize, Vec<Packet>) {
        if self.effects.is_empty() {
            return (0, Vec::new());
        }
        let had_speed = self.has(EffectType::Speed) || self.has(EffectType::Slowness);
        let mut packets = Vec::with_capacity(self.effects.len() + usize::from(had_speed));
        let count = self.effects.len();
        for effect in self.effects.keys().copied() {
            packets.push(Packet::new(
                play::SERVER_REMOVE_ENTITY_EFFECT_ID,
                play::encode_remove_entity_effect(entity_id, effect.id()),
            ));
        }
        self.effects.clear();
        if had_speed {
            packets.push(self.movement_speed_packet(entity_id));
        }
        (count, packets)
    }

    /// Builds an Update Attributes (`0x81`) packet for `generic.movement_speed`
    /// reflecting active Speed / Slowness modifiers.
    pub fn movement_speed_packet(&self, entity_id: i32) -> Packet {
        let mut modifiers: Vec<(&str, f64, i8)> = Vec::new();
        if let Some(amp) = self.amplifier(EffectType::Speed) {
            modifiers.push((
                "minecraft:effect.speed",
                0.2 * f64::from(u16::from(amp) + 1),
                2, // ADD_MULTIPLIED_TOTAL
            ));
        }
        if let Some(amp) = self.amplifier(EffectType::Slowness) {
            modifiers.push((
                "minecraft:effect.slowness",
                -0.15 * f64::from(u16::from(amp) + 1),
                2, // ADD_MULTIPLIED_TOTAL
            ));
        }
        let payload = play::encode_entity_attributes(
            entity_id,
            &[(play::ATTRIBUTE_MOVEMENT_SPEED, 0.1, &modifiers)],
        )
        .expect("valid attribute identifiers");
        Packet::new(play::SERVER_ENTITY_UPDATE_ATTRIBUTES_ID, payload)
    }

    /// Digging speed multiplier from Haste (`1.0 + 0.2 * (amplifier + 1)`).
    pub fn dig_speed_multiplier(&self) -> f32 {
        let haste = match self.amplifier(EffectType::Haste) {
            Some(amp) => 1.0 + 0.2 * f32::from(u16::from(amp) + 1),
            None => 1.0,
        };
        // Mining fatigue: `0.3 ^ min(amplifier + 1, 4)`.
        let fatigue = match self.amplifier(EffectType::MiningFatigue) {
            Some(amp) => 0.3_f32.powi(i32::from(amp.min(3)) + 1),
            None => 1.0,
        };
        haste * fatigue
    }

    /// Flat melee damage bonus from Strength (`+3.0 * (amplifier + 1)`).
    pub fn melee_damage_bonus(&self) -> f32 {
        let strength = match self.amplifier(EffectType::Strength) {
            Some(amp) => 3.0 * f32::from(u16::from(amp) + 1),
            None => 0.0,
        };
        // Weakness removes 4 attack damage per level.
        let weakness = match self.amplifier(EffectType::Weakness) {
            Some(amp) => 4.0 * f32::from(u16::from(amp) + 1),
            None => 0.0,
        };
        strength - weakness
    }

    /// Incoming damage after Resistance (`-20% * (amplifier + 1)`, clamped to `>= 0`).
    pub fn reduce_damage(&self, damage: f32) -> f32 {
        match self.amplifier(EffectType::Resistance) {
            Some(amp) => {
                let reduction = 0.2 * f32::from(u16::from(amp) + 1);
                damage * (1.0 - reduction).max(0.0)
            }
            None => damage,
        }
    }

    /// Fall distance reduction in blocks from Jump Boost (`amplifier + 1`).
    pub fn fall_distance_reduction(&self) -> f64 {
        // Slow Falling cancels fall damage entirely.
        if self.has(EffectType::SlowFalling) {
            return 1.0e9;
        }
        match self.amplifier(EffectType::JumpBoost) {
            Some(amp) => f64::from(u16::from(amp) + 1),
            None => 0.0,
        }
    }

    /// Whether the player has Fire Resistance active.
    pub fn has_fire_resistance(&self) -> bool {
        self.has(EffectType::FireResistance)
    }

    /// Advances all active effects by one tick (20 TPS): applies Regeneration
    /// healing and expires finished effects.
    pub fn tick(&mut self, entity_id: i32, health: &mut f32, alive: bool) -> EffectTickResult {
        self.tick_counter = self.tick_counter.wrapping_add(1);
        let mut out = EffectTickResult::default();
        if self.effects.is_empty() {
            return out;
        }

        // Regeneration ticks every `max(50 >> amplifier, 1)` ticks (vanilla formula).
        if alive {
            if let Some(regen) = self.effects.get(&EffectType::Regeneration) {
                let interval = (50_u64 >> regen.amplifier.min(5)).max(1);
                let should_heal = if regen.duration_ticks == INFINITE_DURATION {
                    self.tick_counter % interval == 0
                } else {
                    (regen.duration_ticks.max(0) as u64) % interval == 0
                };
                if should_heal && *health < 20.0 {
                    *health = (*health + 1.0).min(20.0);
                    out.health_changed = true;
                }
            }
        }

        // Poison deals 1 damage every `max(25 >> amplifier, 1)` ticks but never kills.
        if alive {
            if let Some(poison) = self.effects.get(&EffectType::Poison) {
                let interval = (25_u64 >> poison.amplifier.min(5)).max(1);
                let should_hurt = if poison.duration_ticks == INFINITE_DURATION {
                    self.tick_counter % interval == 0
                } else {
                    (poison.duration_ticks.max(0) as u64) % interval == 0
                };
                if should_hurt && *health > 1.0 {
                    *health = (*health - 1.0).max(1.0);
                    out.health_changed = true;
                }
            }
        }

        let mut expired = Vec::new();
        for (&effect, active) in &mut self.effects {
            if active.duration_ticks == INFINITE_DURATION {
                continue;
            }
            active.duration_ticks -= 1;
            if active.duration_ticks <= 0 {
                expired.push(effect);
            }
        }

        let mut speed_expired = false;
        for effect in expired {
            self.effects.remove(&effect);
            speed_expired |= effect.affects_movement_speed();
            out.packets.push(Packet::new(
                play::SERVER_REMOVE_ENTITY_EFFECT_ID,
                play::encode_remove_entity_effect(entity_id, effect.id()),
            ));
        }
        if speed_expired {
            out.packets.push(self.movement_speed_packet(entity_id));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effect_registry_ids_and_parsing_match_1_21_11() {
        assert_eq!(EffectType::parse("speed").map(EffectType::id), Some(0));
        assert_eq!(EffectType::parse("minecraft:slowness").map(EffectType::id), Some(1));
        assert_eq!(EffectType::parse("HASTE").map(EffectType::id), Some(2));
        assert_eq!(EffectType::parse("strength").map(EffectType::id), Some(4));
        assert_eq!(EffectType::parse("instant_health").map(EffectType::id), Some(5));
        assert_eq!(EffectType::parse("instant_damage").map(EffectType::id), Some(6));
        assert_eq!(EffectType::parse("jump_boost").map(EffectType::id), Some(7));
        assert_eq!(EffectType::parse("regeneration").map(EffectType::id), Some(9));
        assert_eq!(EffectType::parse("resistance").map(EffectType::id), Some(10));
        assert_eq!(EffectType::parse("fire_resistance").map(EffectType::id), Some(11));
        assert_eq!(EffectType::parse("night_vision").map(EffectType::id), Some(15));
        assert_eq!(EffectType::parse("unknown_effect"), None);
    }

    #[test]
    fn duration_ticks_down_and_emits_remove_and_attribute_packets() {
        let mut effects = ActiveEffects::default();
        let pkts = effects.apply(7, ActiveEffect::new(EffectType::Speed, 3, 1, false));
        assert_eq!(pkts.len(), 2);
        assert_eq!(pkts[0].id, play::SERVER_ENTITY_EFFECT_ID);
        assert_eq!(pkts[1].id, play::SERVER_ENTITY_UPDATE_ATTRIBUTES_ID);

        let mut hp = 20.0;
        assert!(effects.tick(7, &mut hp, true).packets.is_empty());
        assert_eq!(effects.get(EffectType::Speed).unwrap().duration_ticks, 2);
        assert!(effects.tick(7, &mut hp, true).packets.is_empty());
        assert_eq!(effects.get(EffectType::Speed).unwrap().duration_ticks, 1);

        let last = effects.tick(7, &mut hp, true);
        assert!(!effects.has(EffectType::Speed));
        assert_eq!(last.packets.len(), 2);
        assert_eq!(last.packets[0].id, play::SERVER_REMOVE_ENTITY_EFFECT_ID);
        assert_eq!(last.packets[1].id, play::SERVER_ENTITY_UPDATE_ATTRIBUTES_ID);
    }

    #[test]
    fn regeneration_heals_on_vanilla_interval_and_infinite_never_expires() {
        let mut effects = ActiveEffects::default();
        // Regeneration I: heals 1 HP every 50 ticks.
        effects.apply(1, ActiveEffect::new(EffectType::Regeneration, 100, 0, true));
        assert_eq!(
            effects.get(EffectType::Regeneration).unwrap().flags(),
            play::EFFECT_FLAG_SHOW_ICON
        );
        let mut hp = 10.0;
        let mut healed_ticks = 0;
        for _ in 0..100 {
            let res = effects.tick(1, &mut hp, true);
            if res.health_changed {
                healed_ticks += 1;
            }
        }
        assert_eq!(healed_ticks, 2);
        assert_eq!(hp, 12.0);
        assert!(!effects.has(EffectType::Regeneration));

        // Infinite night vision never expires.
        effects.apply(
            1,
            ActiveEffect::new(EffectType::NightVision, INFINITE_DURATION, 0, false),
        );
        for _ in 0..200 {
            assert!(effects.tick(1, &mut hp, true).packets.is_empty());
        }
        assert!(effects.has(EffectType::NightVision));
    }

    #[test]
    fn potion_effect_ids_poison_weakness_and_slow_falling() {
        assert_eq!(EffectType::WaterBreathing.id(), 12);
        assert_eq!(EffectType::Invisibility.id(), 13);
        assert_eq!(EffectType::Weakness.id(), 17);
        assert_eq!(EffectType::Poison.id(), 18);
        assert_eq!(EffectType::SlowFalling.id(), 27);
        assert_eq!(EffectType::parse("minecraft:poison"), Some(EffectType::Poison));
        let mut effects = ActiveEffects::default();
        effects.apply(1, ActiveEffect::new(EffectType::Poison, 100, 0, false));
        let mut hp = 3.0;
        for _ in 0..100 {
            effects.tick(1, &mut hp, true);
        }
        // Poison I: 1 damage per 25 ticks, never below 1 HP.
        assert_eq!(hp, 1.0);
        effects.apply(1, ActiveEffect::new(EffectType::Weakness, 100, 0, false));
        effects.apply(1, ActiveEffect::new(EffectType::Strength, 100, 0, false));
        assert_eq!(effects.melee_damage_bonus(), -1.0);
        effects.apply(1, ActiveEffect::new(EffectType::SlowFalling, 100, 0, false));
        assert!(effects.fall_distance_reduction() > 1000.0);
    }

    #[test]
    fn gameplay_modifiers_match_vanilla_formulas() {
        let mut effects = ActiveEffects::default();
        effects.apply(1, ActiveEffect::new(EffectType::Haste, 200, 1, false));
        effects.apply(1, ActiveEffect::new(EffectType::Strength, 200, 0, false));
        effects.apply(1, ActiveEffect::new(EffectType::Resistance, 200, 1, false));
        effects.apply(1, ActiveEffect::new(EffectType::JumpBoost, 200, 1, false));
        effects.apply(1, ActiveEffect::new(EffectType::FireResistance, 200, 0, false));

        assert!((effects.dig_speed_multiplier() - 1.4).abs() < 1e-5);
        assert_eq!(effects.melee_damage_bonus(), 3.0);
        assert!((effects.reduce_damage(10.0) - 6.0).abs() < 1e-5);
        assert_eq!(effects.fall_distance_reduction(), 2.0);
        assert!(effects.has_fire_resistance());
        assert_eq!(instant_health_amount(0), 4.0);
        assert_eq!(instant_health_amount(1), 8.0);
        assert_eq!(instant_damage_amount(0), 6.0);
        assert_eq!(instant_damage_amount(1), 12.0);

        // Resistance V (amp 4) gives full immunity.
        effects.apply(1, ActiveEffect::new(EffectType::Resistance, 200, 4, false));
        assert_eq!(effects.reduce_damage(10.0), 0.0);
    }
}
