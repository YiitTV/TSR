//! Survival polish: drowning and air supply, water/climbing fall rules, shared
//! entity-flag helpers (invisibility), golden apples / milk / honey effects,
//! absorption hearts and the End credits flow.
//!
//! Protocol notes (1.21.11, protocol 774):
//! * Entity metadata index 0 = flags byte (serializer 0): `0x01` on fire,
//!   `0x02` crouching, `0x08` sprinting, `0x10` swimming, `0x20` invisible,
//!   `0x40` glowing, `0x80` elytra flying.
//! * Entity metadata index 1 = air supply ticks (serializer 1, varint).
//! * `Player` metadata index 15 = absorption amount (serializer 3, float).
//! * Drown damage type id 6 (registry order of `minecraft:damage_type`).
//! * Game Event 4 = win game (`1.0` shows the credits, `0.0` respawns directly).
//!   The client leaves the credits with Client Command 0 (perform respawn).

use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};

use mc_protocol::{codec::PacketWriter, play};

use crate::{
    block_ticks::{self, FluidKind},
    blocks,
    effects::{ActiveEffects, EffectCommand, EffectType},
    players::Packet,
    world::{Dimension, World},
};

// ------------------------------------------------------------------ air supply

/// Full air supply in ticks (15 seconds).
pub const MAX_AIR: i32 = 300;
/// Air regained per tick while breathing.
pub const AIR_REFILL: i32 = 4;
/// Air value at which drowning damage happens (then air resets to 0).
pub const DROWN_AIR_FLOOR: i32 = -20;
/// Drowning damage (1 heart).
pub const DROWN_DAMAGE: f32 = 2.0;
/// `minecraft:drown` in the `minecraft:damage_type` registry.
pub const DAMAGE_TYPE_DROWN: i32 = 6;
/// Entity metadata index of the air supply.
pub const META_AIR: u8 = 1;
/// `Player` metadata index of the absorption amount.
pub const META_PLAYER_ABSORPTION: u8 = 15;
/// Translation key of the drowning death message.
pub const DROWN_DEATH_KEY: &str = "death.attack.drown";
/// Game Event "win game".
pub const GAME_EVENT_WIN_GAME: u8 = 4;

/// Result of one air tick.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AirTick {
    pub air: i32,
    /// The entity takes [`DROWN_DAMAGE`] this tick.
    pub drown: bool,
}

/// Advances the air supply by one tick.
///
/// `protected` covers creative/spectator players, Water Breathing and mobs that
/// breathe underwater (air refills even while submerged). `roll` is a uniform
/// random value in `0..=respiration`; Respiration `r` skips the decrease in
/// `r / (r + 1)` of the ticks (vanilla `nextInt(r + 1) > 0`).
pub fn tick_air(air: i32, submerged: bool, protected: bool, respiration: u8, roll: u32) -> AirTick {
    let mut air = air;
    if submerged && !protected {
        if respiration > 0 && roll > 0 {
            // Respiration saved this tick.
        } else {
            air -= 1;
        }
        if air <= DROWN_AIR_FLOOR {
            return AirTick { air: 0, drown: true };
        }
    } else if air < MAX_AIR {
        air = (air + AIR_REFILL).min(MAX_AIR);
    }
    AirTick { air, drown: false }
}

/// Random roll for [`tick_air`].
pub fn breath_roll(respiration: u8) -> u32 {
    if respiration == 0 {
        0
    } else {
        rand::Rng::gen_range(&mut rand::thread_rng(), 0..=u32::from(respiration))
    }
}

// ------------------------------------------------------------------ blocks

fn block_name(state: u32) -> &'static str {
    blocks::by_state(state).map_or("", |b| b.name)
}

/// Water, waterlogged blocks and plants that live in water.
pub fn is_water_like(state: u32) -> bool {
    if matches!(block_ticks::fluid_of(state), Some((FluidKind::Water, _))) {
        return true;
    }
    let Some(def) = blocks::by_state(state) else {
        return false;
    };
    matches!(def.name, "kelp" | "kelp_plant" | "seagrass" | "tall_seagrass" | "bubble_column")
        || def.prop_value(state, "waterlogged") == Some("true")
}

/// Blocks that reset the fall distance while the player is inside them.
pub fn cancels_fall(state: u32) -> bool {
    is_water_like(state)
        || matches!(
            block_name(state),
            "ladder"
                | "vine"
                | "cobweb"
                | "scaffolding"
                | "weeping_vines"
                | "weeping_vines_plant"
                | "twisting_vines"
                | "twisting_vines_plant"
                | "cave_vines"
                | "cave_vines_plant"
        )
}

/// Climbable / thin blocks the movement validation lets the player stand in.
pub fn passes_player(state: u32) -> bool {
    matches!(block_name(state), "ladder" | "scaffolding")
}

/// Height of the water surface inside a water-like block (`0.0..=1.0`).
pub fn water_height(state: u32) -> f64 {
    match block_ticks::fluid_of(state) {
        Some((FluidKind::Water, level)) => {
            if level == 0 || level >= 8 {
                8.0 / 9.0
            } else {
                f64::from(8 - level) / 9.0
            }
        }
        _ => 1.0,
    }
}

/// Whether a point at height `y` lies in the water of the block `state`
/// (the vanilla eye check samples 1/9 below the eyes).
pub fn point_in_water_state(state: u32, y: f64) -> bool {
    if !is_water_like(state) {
        return false;
    }
    let sample = y - 1.0 / 9.0;
    sample - sample.floor() < water_height(state)
}

/// Whether the point `(x, y, z)` (e.g. a player's eyes) is inside water.
pub fn point_in_water(world: &World, dim: Dimension, x: f64, y: f64, z: f64) -> bool {
    let sample = y - 1.0 / 9.0;
    let by = sample.floor() as i32;
    if !(dim.min_y()..dim.max_y()).contains(&by) {
        return false;
    }
    world
        .block_state_sync_in(dim, x.floor() as i32, by, z.floor() as i32)
        .is_ok_and(|state| point_in_water_state(state, y))
}

/// Whether a player with feet at `(x, y, z)` stands in a fall-cancelling block
/// (water, ladder, vine, cobweb, ...) at their feet or body.
pub fn fall_reset_at(world: &World, dim: Dimension, x: f64, y: f64, z: f64) -> bool {
    let (bx, bz) = (x.floor() as i32, z.floor() as i32);
    [0.05, 0.9].iter().any(|offset| {
        let by = (y + offset).floor() as i32;
        (dim.min_y()..dim.max_y()).contains(&by)
            && world.block_state_sync_in(dim, bx, by, bz).is_ok_and(cancels_fall)
    })
}

// ------------------------------------------------------------------ metadata

pub const FLAG_ON_FIRE: u8 = 0x01;
pub const FLAG_SNEAKING: u8 = 0x02;
pub const FLAG_SPRINTING: u8 = 0x08;
pub const FLAG_SWIMMING: u8 = 0x10;
pub const FLAG_INVISIBLE: u8 = 0x20;
pub const FLAG_GLOWING: u8 = 0x40;
pub const FLAG_FALL_FLYING: u8 = 0x80;

/// Combines the entity flag bits (the single place that knows their layout).
pub fn compose_flags(on_fire: bool, sneaking: bool, sprinting: bool, invisible: bool) -> u8 {
    (u8::from(on_fire) * FLAG_ON_FIRE)
        | (u8::from(sneaking) * FLAG_SNEAKING)
        | (u8::from(sprinting) * FLAG_SPRINTING)
        | (u8::from(invisible) * FLAG_INVISIBLE)
}

/// Set Entity Metadata payload carrying only the flags byte (index 0).
pub fn encode_flags_metadata(entity_id: i32, flags: u8) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_varint(entity_id);
    writer.put_u8(0);
    writer.put_varint(0); // byte
    writer.put_u8(flags);
    writer.put_u8(0xff);
    writer.into_inner()
}

/// ORs `extra` into the flags byte of a metadata payload that starts with
/// `entity id, index 0, serializer 0, flags` (every pose encoder does).
pub fn patch_flags(payload: &mut [u8], extra: u8) {
    if extra == 0 {
        return;
    }
    let mut i = 0;
    while i < payload.len() && payload[i] & 0x80 != 0 {
        i += 1;
    }
    // varint end + index byte + serializer byte => flags byte.
    let flags = i + 3;
    if flags < payload.len() && payload[i + 1] == 0 && payload[i + 2] == 0 {
        payload[flags] |= extra;
    }
}

/// Damage Event for drowning (no attacker): victim, type 6, cause 0, direct 0, no position.
pub fn encode_drown_damage_event(entity_id: i32) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_varint(entity_id);
    writer.put_varint(DAMAGE_TYPE_DROWN);
    writer.put_varint(0);
    writer.put_varint(0);
    writer.put_bool(false);
    writer.into_inner()
}

/// Air supply metadata (index 1, varint).
pub fn encode_air_metadata(entity_id: i32, air: i32) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_varint(entity_id);
    writer.put_u8(META_AIR);
    writer.put_varint(1); // varint serializer
    writer.put_varint(air);
    writer.put_u8(0xff);
    writer.into_inner()
}

/// Player absorption metadata (index 15, float).
pub fn encode_absorption_metadata(entity_id: i32, amount: f32) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_varint(entity_id);
    writer.put_u8(META_PLAYER_ABSORPTION);
    writer.put_varint(3); // float serializer
    writer.put_f32(amount);
    writer.put_u8(0xff);
    writer.into_inner()
}

fn invisible_players() -> &'static Mutex<HashSet<i32>> {
    static SET: OnceLock<Mutex<HashSet<i32>>> = OnceLock::new();
    SET.get_or_init(|| Mutex::new(HashSet::new()))
}

/// Marks a player entity (in)visible; returns whether the state changed.
pub fn set_player_invisible(entity_id: i32, invisible: bool) -> bool {
    let mut set = invisible_players().lock().unwrap_or_else(|e| e.into_inner());
    if invisible {
        set.insert(entity_id)
    } else {
        set.remove(&entity_id)
    }
}

/// Extra flag bits (`0x20` when invisible) the player pose metadata must carry.
pub fn player_extra_flags(entity_id: i32) -> u8 {
    let set = invisible_players().lock().unwrap_or_else(|e| e.into_inner());
    if set.contains(&entity_id) { FLAG_INVISIBLE } else { 0 }
}

// ------------------------------------------------------------------ absorption

/// Absorption hearts granted by an Absorption effect (`4 * (amplifier + 1)`).
pub fn absorption_amount(amplifier: u8) -> f32 {
    4.0 * (f32::from(amplifier) + 1.0)
}

/// Tracks the yellow absorption hearts that sit on top of health.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Absorption {
    pub amount: f32,
    present: bool,
    last_duration: i32,
    last_amplifier: u8,
}

impl Absorption {
    /// Syncs with the Absorption effect: a fresh or refreshed effect grants its
    /// hearts, an ended one removes them. Returns whether the amount changed.
    pub fn sync(&mut self, effects: &ActiveEffects) -> bool {
        let before = self.amount;
        match effects.get(EffectType::Absorption) {
            Some(active) => {
                let duration = if active.duration_ticks < 0 { i32::MAX } else { active.duration_ticks };
                if !self.present || duration > self.last_duration || active.amplifier > self.last_amplifier {
                    self.amount = absorption_amount(active.amplifier);
                }
                self.present = true;
                self.last_duration = duration;
                self.last_amplifier = active.amplifier;
            }
            None => {
                if self.present {
                    self.amount = 0.0;
                }
                self.present = false;
                self.last_duration = 0;
            }
        }
        self.amount != before
    }

    /// Soaks up damage; returns what is left for health.
    pub fn absorb(&mut self, damage: f32) -> f32 {
        if self.amount <= 0.0 || damage <= 0.0 {
            return damage;
        }
        let soaked = damage.min(self.amount);
        self.amount -= soaked;
        damage - soaked
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

// ------------------------------------------------------------------ foods

pub const GOLDEN_APPLE: u32 = 986;
pub const ENCHANTED_GOLDEN_APPLE: u32 = 987;
pub const MILK_BUCKET: u32 = 1018;
pub const HONEY_BOTTLE: u32 = 1381;
pub const SPIDER_EYE: u32 = 1122;
pub const PUFFERFISH: u32 = 1060;
pub const ROTTEN_FLESH: u32 = 1114;
pub const POISONOUS_POTATO: u32 = 1230;

fn give(effect: EffectType, duration_ticks: i32, amplifier: u8) -> EffectCommand {
    EffectCommand::Give { effect, duration_ticks, amplifier, hide_particles: false }
}

/// Effects applied when `item` is eaten or drunk. `roll` is a uniform value in
/// `0.0..1.0` for the chance based foods.
pub fn food_effects(item: u32, roll: f32) -> Vec<EffectCommand> {
    use EffectType as E;
    match item {
        GOLDEN_APPLE => vec![give(E::Regeneration, 100, 1), give(E::Absorption, 2400, 0)],
        ENCHANTED_GOLDEN_APPLE => vec![
            give(E::Regeneration, 400, 1),
            give(E::Resistance, 6000, 0),
            give(E::FireResistance, 6000, 0),
            give(E::Absorption, 2400, 3),
        ],
        MILK_BUCKET => vec![EffectCommand::Clear(None)],
        HONEY_BOTTLE => vec![EffectCommand::Clear(Some(E::Poison))],
        SPIDER_EYE => vec![give(E::Poison, 100, 0)],
        PUFFERFISH => vec![give(E::Poison, 1200, 1), give(E::Hunger, 300, 2)],
        ROTTEN_FLESH if roll < 0.8 => vec![give(E::Hunger, 600, 0)],
        POISONOUS_POTATO if roll < 0.6 => vec![give(E::Poison, 100, 0)],
        _ => Vec::new(),
    }
}

/// Extra exhaustion per tick from the Hunger effect (`0.005 * (amplifier + 1)`).
pub fn hunger_exhaustion(effects: &ActiveEffects) -> f32 {
    effects.amplifier(EffectType::Hunger).map_or(0.0, |amp| 0.005 * (f32::from(amp) + 1.0))
}

// ------------------------------------------------------------------ per-player state

/// Output of [`PlayerVitals::tick`].
#[derive(Debug, Default)]
pub struct VitalsOutput {
    /// Set Entity Metadata packets for the player's own client.
    pub packets: Vec<Packet>,
    /// The player drowns this tick ([`DROWN_DAMAGE`]).
    pub drown: bool,
}

/// Air supply, absorption and credits state of one connection.
#[derive(Clone, Debug)]
pub struct PlayerVitals {
    pub air: i32,
    pub absorption: Absorption,
    pub credits: Credits,
    sent_air: i32,
    sent_absorption: f32,
}

impl Default for PlayerVitals {
    fn default() -> Self {
        Self {
            air: MAX_AIR,
            absorption: Absorption::default(),
            credits: Credits::default(),
            sent_air: MAX_AIR,
            sent_absorption: 0.0,
        }
    }
}

impl PlayerVitals {
    /// Back to full air and no absorption (respawn); the client is told on the next tick.
    pub fn reset(&mut self) {
        self.air = MAX_AIR;
        self.absorption.reset();
    }

    /// One 20 TPS tick. `submerged` = eyes in water. Creative/spectator players
    /// and Water Breathing keep their air.
    pub fn tick(
        &mut self,
        entity_id: i32,
        game_mode: u8,
        submerged: bool,
        respiration: u8,
        effects: &ActiveEffects,
    ) -> VitalsOutput {
        let mut out = VitalsOutput::default();
        let protected = matches!(game_mode, 1 | 3) || effects.has(EffectType::WaterBreathing);
        let result = tick_air(self.air, submerged, protected, respiration, breath_roll(respiration));
        self.air = result.air;
        out.drown = result.drown;
        if self.air != self.sent_air {
            self.sent_air = self.air;
            out.packets.push(Packet::new(
                play::SERVER_ENTITY_METADATA_ID,
                encode_air_metadata(entity_id, self.air),
            ));
        }
        self.absorption.sync(effects);
        self.sync_absorption(entity_id, &mut out);
        out
    }

    /// Emits the absorption metadata when it changed (also after damage).
    pub fn sync_absorption(&mut self, entity_id: i32, out: &mut VitalsOutput) {
        if (self.absorption.amount - self.sent_absorption).abs() > f32::EPSILON {
            self.sent_absorption = self.absorption.amount;
            out.packets.push(Packet::new(
                play::SERVER_ENTITY_METADATA_ID,
                encode_absorption_metadata(entity_id, self.absorption.amount),
            ));
        }
    }
}

// ------------------------------------------------------------------ credits

/// End credits flow: entering the exit portal after the dragon died shows the
/// credits once; the client answers with Client Command 0 to be sent home.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Credits {
    seen: bool,
    awaiting: bool,
}

impl Credits {
    /// Whether the credits must start now.
    pub fn should_start(&self, in_end: bool, dragon_killed: bool) -> bool {
        in_end && dragon_killed && !self.seen && !self.awaiting
    }

    /// Starts the credits and returns the Game Event payload to send.
    pub fn start(&mut self) -> Vec<u8> {
        self.seen = true;
        self.awaiting = true;
        play::encode_game_event(GAME_EVENT_WIN_GAME, 1.0)
    }

    /// While the credits run the player must not be moved on.
    pub fn awaiting(&self) -> bool {
        self.awaiting
    }

    /// Handles Client Command `action`; true when it ended the credits and the
    /// player may now return to the Overworld.
    pub fn on_client_command(&mut self, action: i32) -> bool {
        if action == 0 && self.awaiting {
            self.awaiting = false;
            return true;
        }
        false
    }
}

// ------------------------------------------------------------------ tests

#[cfg(test)]
mod tests {
    use super::*;
    use crate::effects::ActiveEffect;

    #[test]
    fn air_decreases_underwater_and_refills_outside() {
        let mut air = MAX_AIR;
        for _ in 0..10 {
            air = tick_air(air, true, false, 0, 0).air;
        }
        assert_eq!(air, 290);
        air = tick_air(air, false, false, 0, 0).air;
        assert_eq!(air, 294);
        for _ in 0..5 {
            air = tick_air(air, false, false, 0, 0).air;
        }
        assert_eq!(air, MAX_AIR);
    }

    #[test]
    fn drowning_hurts_at_minus_twenty_and_resets_air() {
        let mut air = MAX_AIR;
        let mut ticks = 0;
        loop {
            ticks += 1;
            let t = tick_air(air, true, false, 0, 0);
            air = t.air;
            if t.drown {
                break;
            }
        }
        assert_eq!(ticks, 320);
        assert_eq!(air, 0);
        // Another second (20 ticks) of drowning later it hurts again.
        let mut again = 0;
        loop {
            again += 1;
            let t = tick_air(air, true, false, 0, 0);
            air = t.air;
            if t.drown {
                break;
            }
        }
        assert_eq!(again, 20);
    }

    #[test]
    fn respiration_and_water_breathing_slow_or_prevent_drowning() {
        // Respiration roll > 0 skips the decrease, roll 0 loses a tick.
        assert_eq!(tick_air(100, true, false, 3, 2).air, 100);
        assert_eq!(tick_air(100, true, false, 3, 0).air, 99);
        // Protected (water breathing / creative) refills even while submerged.
        assert_eq!(tick_air(100, true, true, 0, 0).air, 104);
        assert!(!tick_air(-19, true, true, 0, 0).drown);
    }

    #[test]
    fn player_vitals_sends_air_metadata_and_protects_creative() {
        let mut v = PlayerVitals::default();
        let effects = ActiveEffects::default();
        let out = v.tick(7, 0, true, 0, &effects);
        assert_eq!(v.air, 299);
        assert_eq!(out.packets.len(), 1);
        assert_eq!(out.packets[0].id, play::SERVER_ENTITY_METADATA_ID);
        assert_eq!(out.packets[0].payload, vec![7, 1, 1, 0xab, 0x02, 0xff]);
        let creative = v.tick(7, 1, true, 0, &effects);
        assert_eq!(v.air, 303.min(MAX_AIR));
        assert!(!creative.drown);
        let mut breathing = ActiveEffects::default();
        breathing.apply(7, ActiveEffect::new(EffectType::WaterBreathing, 100, 0, false));
        v.air = 50;
        v.tick(7, 0, true, 0, &breathing);
        assert_eq!(v.air, 54);
    }

    #[test]
    fn player_drowns_after_air_runs_out() {
        let mut v = PlayerVitals::default();
        let effects = ActiveEffects::default();
        let mut drowned = 0;
        for _ in 0..(320 + 20) {
            if v.tick(1, 0, true, 0, &effects).drown {
                drowned += 1;
            }
        }
        assert_eq!(drowned, 2);
    }

    #[test]
    fn water_blocks_and_fall_cancelling_blocks() {
        assert!(is_water_like(blocks::WATER));
        assert!(is_water_like(blocks::WATER + 3));
        assert!(!is_water_like(blocks::LAVA));
        assert!(!is_water_like(blocks::AIR));
        let ladder = blocks::by_name("ladder").unwrap().default_state;
        let vine = blocks::by_name("vine").unwrap().default_state;
        let web = blocks::by_name("cobweb").unwrap().default_state;
        assert!(cancels_fall(ladder) && cancels_fall(vine) && cancels_fall(web));
        assert!(cancels_fall(blocks::WATER));
        assert!(!cancels_fall(blocks::LAVA));
        assert!(passes_player(ladder));
        assert!(!passes_player(blocks::OAK_LOG));
        let seagrass = blocks::by_name("seagrass").unwrap().default_state;
        assert!(is_water_like(seagrass));
    }

    #[test]
    fn eye_water_check_uses_the_surface_height() {
        // Source water reaches 8/9 of the block; the eye sample sits 1/9 lower.
        assert!(point_in_water_state(blocks::WATER, 64.5));
        assert!(point_in_water_state(blocks::WATER, 64.95));
        assert!(!point_in_water_state(blocks::WATER, 65.1));
        assert!(!point_in_water_state(blocks::AIR, 64.5));
        assert!(point_in_water_state(blocks::WATER + 1, 64.3));
        assert!(!point_in_water_state(blocks::WATER + 7, 64.5));
    }

    #[test]
    fn flag_metadata_bytes() {
        assert_eq!(encode_flags_metadata(5, FLAG_INVISIBLE), vec![5, 0, 0, 0x20, 0xff]);
        assert_eq!(
            encode_flags_metadata(5, compose_flags(true, true, false, true)),
            vec![5, 0, 0, 0x23, 0xff]
        );
        assert_eq!(compose_flags(false, false, true, false), FLAG_SPRINTING);
        // Pose payload gets the invisible bit OR-ed in.
        let mut pose = play::encode_entity_pose_metadata(300, true, false);
        patch_flags(&mut pose, FLAG_INVISIBLE);
        let flags_index = 2 + 2; // 2-byte varint id, index 0, serializer 0 => flags at 4
        assert_eq!(pose[flags_index], 0x22);
        let mut untouched = encode_flags_metadata(5, 0x02);
        patch_flags(&mut untouched, 0);
        assert_eq!(untouched[3], 0x02);
    }

    #[test]
    fn invisible_players_set_the_flag() {
        assert_eq!(player_extra_flags(910_001), 0);
        assert!(set_player_invisible(910_001, true));
        assert!(!set_player_invisible(910_001, true));
        assert_eq!(player_extra_flags(910_001), FLAG_INVISIBLE);
        assert!(set_player_invisible(910_001, false));
        assert_eq!(player_extra_flags(910_001), 0);
    }

    #[test]
    fn absorption_metadata_and_damage_soaking() {
        assert_eq!(
            encode_absorption_metadata(5, 4.0),
            vec![5, 15, 3, 0x40, 0x80, 0x00, 0x00, 0xff]
        );
        let mut effects = ActiveEffects::default();
        let mut abs = Absorption::default();
        effects.apply(1, ActiveEffect::new(EffectType::Absorption, 2400, 0, false));
        assert!(abs.sync(&effects));
        assert_eq!(abs.amount, 4.0);
        assert_eq!(abs.absorb(3.0), 0.0);
        assert_eq!(abs.amount, 1.0);
        assert_eq!(abs.absorb(3.0), 2.0);
        assert_eq!(abs.amount, 0.0);
        assert!(!abs.sync(&effects)); // still the same effect, no refresh
        effects.apply(1, ActiveEffect::new(EffectType::Absorption, 2400, 3, false));
        assert!(abs.sync(&effects));
        assert_eq!(abs.amount, 16.0);
        effects.clear(1);
        abs.sync(&effects);
        assert_eq!(abs.amount, 0.0);
    }

    #[test]
    fn golden_apples_grant_regeneration_and_absorption() {
        let cmds = food_effects(GOLDEN_APPLE, 0.0);
        assert_eq!(cmds.len(), 2);
        assert!(matches!(
            cmds[0],
            EffectCommand::Give { effect: EffectType::Regeneration, duration_ticks: 100, amplifier: 1, .. }
        ));
        assert!(matches!(
            cmds[1],
            EffectCommand::Give { effect: EffectType::Absorption, duration_ticks: 2400, amplifier: 0, .. }
        ));
        let ench = food_effects(ENCHANTED_GOLDEN_APPLE, 0.0);
        assert_eq!(ench.len(), 4);
        assert!(matches!(
            ench[0],
            EffectCommand::Give { effect: EffectType::Regeneration, duration_ticks: 400, amplifier: 1, .. }
        ));
        assert!(matches!(
            ench[3],
            EffectCommand::Give { effect: EffectType::Absorption, amplifier: 3, .. }
        ));
        assert_eq!(absorption_amount(3), 16.0);
    }

    #[test]
    fn milk_clears_everything_and_honey_only_poison() {
        assert_eq!(food_effects(MILK_BUCKET, 0.0), vec![EffectCommand::Clear(None)]);
        assert_eq!(
            food_effects(HONEY_BOTTLE, 0.0),
            vec![EffectCommand::Clear(Some(EffectType::Poison))]
        );
        let mut effects = ActiveEffects::default();
        effects.apply(1, ActiveEffect::new(EffectType::Poison, 100, 0, false));
        effects.apply(1, ActiveEffect::new(EffectType::Speed, 100, 0, false));
        let (removed, _) = effects.remove(1, EffectType::Poison);
        assert!(removed && effects.has(EffectType::Speed));
        let (count, packets) = effects.clear(1);
        assert_eq!(count, 1);
        assert!(!packets.is_empty());
        assert!(effects.is_empty());
    }

    #[test]
    fn chance_foods_and_hunger_effect() {
        assert!(food_effects(ROTTEN_FLESH, 0.5).len() == 1);
        assert!(food_effects(ROTTEN_FLESH, 0.9).is_empty());
        assert!(food_effects(POISONOUS_POTATO, 0.7).is_empty());
        let mut effects = ActiveEffects::default();
        assert_eq!(hunger_exhaustion(&effects), 0.0);
        effects.apply(1, ActiveEffect::new(EffectType::Hunger, 100, 1, false));
        assert!((hunger_exhaustion(&effects) - 0.01).abs() < 1e-6);
        assert_eq!(EffectType::Hunger.id(), 16);
        assert_eq!(EffectType::Absorption.id(), 21);
    }

    #[test]
    fn credits_flow_waits_for_the_respawn_command() {
        let mut credits = Credits::default();
        assert!(!credits.should_start(true, false));
        assert!(!credits.should_start(false, true));
        assert!(credits.should_start(true, true));
        let payload = credits.start();
        assert_eq!(payload, vec![4, 0x3f, 0x80, 0, 0]);
        assert!(credits.awaiting());
        assert!(!credits.should_start(true, true));
        assert!(!credits.on_client_command(1));
        assert!(credits.awaiting());
        assert!(credits.on_client_command(0));
        assert!(!credits.awaiting());
        // The credits only show once.
        assert!(!credits.should_start(true, true));
        assert!(!credits.on_client_command(0));
    }
}
