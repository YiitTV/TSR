#![allow(dead_code)]
//! Sound Effect (`0x73`) broadcasting using inline sound events (no registry
//! ids needed), block material sound grouping, and gameplay sound helpers.

use mc_protocol::play;
use rand::Rng;

use crate::{
    blocks,
    mobs::MobKind,
    players::{Packet, PlayerRegistry},
    world::Dimension,
};

/// Standard sound hearing radius in blocks (when `volume <= 1.0`).
pub const SOUND_RANGE: f64 = 16.0;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SoundCategory {
    Blocks,
    Hostile,
    Neutral,
    Players,
}

impl SoundCategory {
    pub fn id(self) -> i32 {
        match self {
            Self::Blocks => play::SOUND_CATEGORY_BLOCKS,
            Self::Hostile => play::SOUND_CATEGORY_HOSTILE,
            Self::Neutral => play::SOUND_CATEGORY_NEUTRAL,
            Self::Players => play::SOUND_CATEGORY_PLAYERS,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MaterialGroup {
    Stone,
    Wood,
    Gravel,
    Grass,
    Sand,
    Glass,
    Wool,
    Metal,
}

impl MaterialGroup {
    pub fn break_sound(self) -> &'static str {
        match self {
            Self::Stone => "minecraft:block.stone.break",
            Self::Wood => "minecraft:block.wood.break",
            Self::Gravel => "minecraft:block.gravel.break",
            Self::Grass => "minecraft:block.grass.break",
            Self::Sand => "minecraft:block.sand.break",
            Self::Glass => "minecraft:block.glass.break",
            Self::Wool => "minecraft:block.wool.break",
            Self::Metal => "minecraft:block.metal.break",
        }
    }

    pub fn place_sound(self) -> &'static str {
        match self {
            Self::Stone => "minecraft:block.stone.place",
            Self::Wood => "minecraft:block.wood.place",
            Self::Gravel => "minecraft:block.gravel.place",
            Self::Grass => "minecraft:block.grass.place",
            Self::Sand => "minecraft:block.sand.place",
            Self::Glass => "minecraft:block.glass.place",
            Self::Wool => "minecraft:block.wool.place",
            Self::Metal => "minecraft:block.metal.place",
        }
    }
}

/// Maps a vanilla block name (without namespace) to its break/place sound group.
pub fn material_group(name: &str) -> MaterialGroup {
    // Ores and sandstone are always stone even though their names mention metal/sand.
    if name.ends_with("_ore") || name.contains("sandstone") {
        return MaterialGroup::Stone;
    }
    if name.contains("glass")
        || matches!(name, "ice" | "packed_ice" | "blue_ice" | "frosted_ice" | "sea_lantern" | "glowstone" | "beacon")
    {
        return MaterialGroup::Glass;
    }
    if name.ends_with("_wool")
        || name.ends_with("_carpet")
        || name.ends_with("_banner")
        || matches!(name, "cobweb" | "snow" | "snow_block" | "powder_snow")
    {
        return MaterialGroup::Wool;
    }
    if matches!(
        name,
        "iron_block"
            | "gold_block"
            | "diamond_block"
            | "emerald_block"
            | "netherite_block"
            | "copper_block"
            | "raw_iron_block"
            | "raw_gold_block"
            | "raw_copper_block"
            | "iron_bars"
            | "iron_door"
            | "iron_trapdoor"
            | "anvil"
            | "chipped_anvil"
            | "damaged_anvil"
            | "chain"
            | "lantern"
            | "soul_lantern"
            | "hopper"
            | "cauldron"
            | "bell"
            | "lightning_rod"
            | "heavy_weighted_pressure_plate"
            | "light_weighted_pressure_plate"
    ) || name.contains("copper")
    {
        return MaterialGroup::Metal;
    }
    if matches!(name, "sand" | "red_sand" | "soul_sand" | "suspicious_sand")
        || name.ends_with("_concrete_powder")
    {
        return MaterialGroup::Sand;
    }
    if matches!(
        name,
        "gravel"
            | "dirt"
            | "coarse_dirt"
            | "rooted_dirt"
            | "dirt_path"
            | "farmland"
            | "clay"
            | "mud"
            | "soul_soil"
            | "mycelium"
            | "podzol"
            | "suspicious_gravel"
    ) {
        return MaterialGroup::Gravel;
    }
    if matches!(
        name,
        "grass_block"
            | "short_grass"
            | "tall_grass"
            | "fern"
            | "large_fern"
            | "moss_block"
            | "vine"
            | "lily_pad"
            | "sugar_cane"
            | "cactus"
            | "hay_block"
            | "wheat"
            | "carrots"
            | "potatoes"
            | "beetroots"
            | "sweet_berry_bush"
            | "azalea"
            | "flowering_azalea"
            | "dead_bush"
            | "dandelion"
            | "poppy"
            | "blue_orchid"
            | "allium"
            | "azure_bluet"
            | "oxeye_daisy"
            | "cornflower"
            | "lily_of_the_valley"
            | "sunflower"
            | "lilac"
            | "rose_bush"
            | "peony"
            | "pink_petals"
            | "seagrass"
            | "tall_seagrass"
            | "kelp"
            | "kelp_plant"
            | "brown_mushroom"
            | "red_mushroom"
    ) || name.ends_with("_leaves")
        || name.ends_with("_sapling")
        || name.ends_with("_tulip")
        || name.ends_with("_flower")
        || name.ends_with("_fungus")
        || name.ends_with("_roots")
        || name.ends_with("_sprouts")
    {
        return MaterialGroup::Grass;
    }
    if name.starts_with("stone_")
        || name.starts_with("polished_blackstone_")
        || name.starts_with("cobblestone")
        || name.starts_with("deepslate")
        || name.starts_with("blackstone")
    {
        return MaterialGroup::Stone;
    }
    if name.contains("oak")
        || name.contains("spruce")
        || name.contains("birch")
        || name.contains("jungle")
        || name.contains("acacia")
        || name.contains("mangrove")
        || name.contains("cherry")
        || name.contains("bamboo")
        || name.contains("crimson")
        || name.contains("warped")
        || name.ends_with("_planks")
        || name.ends_with("_log")
        || name.ends_with("_wood")
        || name.ends_with("_stem")
        || name.ends_with("_hyphae")
        || name.ends_with("_bed")
        || name.ends_with("_sign")
        || name.ends_with("_fence")
        || name.ends_with("_fence_gate")
        || name.ends_with("_door")
        || name.ends_with("_trapdoor")
        || name.ends_with("_button")
        || name.ends_with("_pressure_plate")
        || matches!(
            name,
            "crafting_table"
                | "chest"
                | "trapped_chest"
                | "barrel"
                | "bookshelf"
                | "chiseled_bookshelf"
                | "lectern"
                | "loom"
                | "cartography_table"
                | "fletching_table"
                | "smithing_table"
                | "composter"
                | "note_block"
                | "jukebox"
                | "scaffolding"
                | "ladder"
                | "campfire"
                | "soul_campfire"
                | "beehive"
                | "bee_nest"
                | "pumpkin"
                | "carved_pumpkin"
                | "jack_o_lantern"
                | "melon"
                | "torch"
                | "wall_torch"
                | "soul_torch"
                | "soul_wall_torch"
                | "redstone_torch"
                | "redstone_wall_torch"
        )
    {
        return MaterialGroup::Wood;
    }
    MaterialGroup::Stone
}

/// Plays a sound effect to all players in the Overworld within range (16 blocks when `volume <= 1.0`),
/// optionally excluding `except` (for client-predicted actions).
pub fn play_at(
    players: &PlayerRegistry,
    sound: &str,
    category: SoundCategory,
    pos: [f64; 3],
    volume: f32,
    pitch: f32,
    except: Option<i32>,
) {
    play_at_in(players, Dimension::Overworld, sound, category, pos, volume, pitch, except);
}

/// Plays a sound effect to all players in `dim` within range (16 blocks when `volume <= 1.0`),
/// optionally excluding `except`.
#[allow(clippy::too_many_arguments)]
pub fn play_at_in(
    players: &PlayerRegistry,
    dim: Dimension,
    sound: &str,
    category: SoundCategory,
    pos: [f64; 3],
    volume: f32,
    pitch: f32,
    except: Option<i32>,
) {
    let range = SOUND_RANGE * f64::from(volume.max(1.0));
    let max_d2 = range * range;
    let seed = rand::random::<i64>();
    let payload = play::encode_sound_effect(
        sound,
        category.id(),
        pos[0],
        pos[1],
        pos[2],
        volume,
        pitch,
        seed,
    );
    let packet = Packet::new(play::SERVER_SOUND_EFFECT_ID, payload);
    for player in players.list_in(dim) {
        if Some(player.entity_id) == except {
            continue;
        }
        let dx = player.x - pos[0];
        let dy = player.y - pos[1];
        let dz = player.z - pos[2];
        if dx * dx + dy * dy + dz * dz <= max_d2 {
            players.send_to_entity(player.entity_id, packet.clone());
        }
    }
}

/// Block break sound (client-predicted: excludes the breaking player).
pub fn play_block_break(
    players: &PlayerRegistry,
    broken_state: u32,
    x: i32,
    y: i32,
    z: i32,
    actor: i32,
) {
    let Some(block) = blocks::by_state(broken_state) else {
        return;
    };
    if broken_state == blocks::AIR {
        return;
    }
    let sound = material_group(block.name).break_sound();
    play_at(
        players,
        sound,
        SoundCategory::Blocks,
        [f64::from(x) + 0.5, f64::from(y) + 0.5, f64::from(z) + 0.5],
        1.0,
        0.8,
        Some(actor),
    );
}

/// Block place sound (client-predicted: excludes the placing player).
pub fn play_block_place(
    players: &PlayerRegistry,
    placed_state: u32,
    x: i32,
    y: i32,
    z: i32,
    actor: i32,
) {
    let Some(block) = blocks::by_state(placed_state) else {
        return;
    };
    if placed_state == blocks::AIR {
        return;
    }
    let sound = material_group(block.name).place_sound();
    play_at(
        players,
        sound,
        SoundCategory::Blocks,
        [f64::from(x) + 0.5, f64::from(y) + 0.5, f64::from(z) + 0.5],
        1.0,
        0.8,
        Some(actor),
    );
}

/// Interactive block sound (doors, trapdoors, fence gates, levers, buttons)
/// based on the resulting block state after right-clicking.
pub fn play_block_interact(players: &PlayerRegistry, new_state: u32, x: i32, y: i32, z: i32) {
    let Some(block) = blocks::by_state(new_state) else {
        return;
    };
    let name = block.name;
    let pos = [f64::from(x) + 0.5, f64::from(y) + 0.5, f64::from(z) + 0.5];
    let mut rng = rand::thread_rng();
    if name == "lever" {
        let powered = block.prop_value(new_state, "powered") == Some("true");
        let pitch = if powered { 0.6 } else { 0.5 };
        play_at(players, "minecraft:block.lever.click", SoundCategory::Blocks, pos, 0.3, pitch, None);
    } else if name.ends_with("_button") {
        let powered = block.prop_value(new_state, "powered") == Some("true");
        let stone = name.starts_with("stone") || name.starts_with("polished_blackstone");
        let sound = match (stone, powered) {
            (true, true) => "minecraft:block.stone_button.click_on",
            (true, false) => "minecraft:block.stone_button.click_off",
            (false, true) => "minecraft:block.wooden_button.click_on",
            (false, false) => "minecraft:block.wooden_button.click_off",
        };
        play_at(players, sound, SoundCategory::Blocks, pos, 0.3, if powered { 0.6 } else { 0.5 }, None);
    } else if name.ends_with("_door") {
        let open = block.prop_value(new_state, "open") == Some("true");
        let sound = if name.contains("copper") {
            if open { "minecraft:block.copper_door.open" } else { "minecraft:block.copper_door.close" }
        } else if open {
            "minecraft:block.wooden_door.open"
        } else {
            "minecraft:block.wooden_door.close"
        };
        let pitch = rng.gen_range(0.9..=1.0);
        play_at(players, sound, SoundCategory::Blocks, pos, 1.0, pitch, None);
    } else if name.ends_with("_trapdoor") {
        let open = block.prop_value(new_state, "open") == Some("true");
        let sound = if name.contains("copper") {
            if open { "minecraft:block.copper_trapdoor.open" } else { "minecraft:block.copper_trapdoor.close" }
        } else if open {
            "minecraft:block.wooden_trapdoor.open"
        } else {
            "minecraft:block.wooden_trapdoor.close"
        };
        let pitch = rng.gen_range(0.9..=1.0);
        play_at(players, sound, SoundCategory::Blocks, pos, 1.0, pitch, None);
    } else if name.ends_with("_fence_gate") {
        let open = block.prop_value(new_state, "open") == Some("true");
        let sound = if open {
            "minecraft:block.fence_gate.open"
        } else {
            "minecraft:block.fence_gate.close"
        };
        let pitch = rng.gen_range(0.9..=1.0);
        play_at(players, sound, SoundCategory::Blocks, pos, 1.0, pitch, None);
    }
}

pub fn play_eat_burp(players: &PlayerRegistry, pos: [f64; 3]) {
    let pitch = rand::thread_rng().gen_range(0.9..=1.0);
    play_at(players, "minecraft:entity.player.burp", SoundCategory::Players, pos, 0.5, pitch, None);
}

pub fn play_item_pickup(players: &PlayerRegistry, pos: [f64; 3]) {
    let pitch = rand::thread_rng().gen_range(1.0..=2.0);
    play_at(players, "minecraft:entity.item.pickup", SoundCategory::Players, pos, 0.2, pitch, None);
}

pub fn play_xp_pickup(players: &PlayerRegistry, pos: [f64; 3]) {
    let pitch = rand::thread_rng().gen_range(0.55..=1.25);
    play_at(
        players,
        "minecraft:entity.experience_orb.pickup",
        SoundCategory::Players,
        pos,
        0.1,
        pitch,
        None,
    );
}

pub fn play_level_up(players: &PlayerRegistry, pos: [f64; 3]) {
    play_at(players, "minecraft:entity.player.levelup", SoundCategory::Players, pos, 0.75, 1.0, None);
}

pub fn play_player_hurt(players: &PlayerRegistry, pos: [f64; 3]) {
    let pitch = rand::thread_rng().gen_range(0.8..=1.2);
    play_at(players, "minecraft:entity.player.hurt", SoundCategory::Players, pos, 1.0, pitch, None);
}

#[allow(dead_code)]
pub fn play_player_death(players: &PlayerRegistry, pos: [f64; 3]) {
    let pitch = rand::thread_rng().gen_range(0.8..=1.2);
    play_at(players, "minecraft:entity.player.death", SoundCategory::Players, pos, 1.0, pitch, None);
}

/// Encodes a player death sound packet for immediate delivery to the dying
/// player, while broadcasting to other nearby players via [`PlayerRegistry`].
pub fn player_death_packet_and_broadcast(
    players: &PlayerRegistry,
    pos: [f64; 3],
    victim: i32,
) -> Packet {
    let pitch = rand::thread_rng().gen_range(0.8..=1.2);
    let seed = rand::random::<i64>();
    let payload = play::encode_sound_effect(
        "minecraft:entity.player.death",
        SoundCategory::Players.id(),
        pos[0],
        pos[1],
        pos[2],
        1.0,
        pitch,
        seed,
    );
    play_at(
        players,
        "minecraft:entity.player.death",
        SoundCategory::Players,
        pos,
        1.0,
        pitch,
        Some(victim),
    );
    Packet::new(play::SERVER_SOUND_EFFECT_ID, payload)
}

pub fn mob_ambient_sound(kind: MobKind) -> Option<&'static str> {
    match kind {
        MobKind::Cod => Some("minecraft:entity.cod.ambient"),
        MobKind::Cow => Some("minecraft:entity.cow.ambient"),
        MobKind::Pig => Some("minecraft:entity.pig.ambient"),
        MobKind::Sheep => Some("minecraft:entity.sheep.ambient"),
        MobKind::Chicken => Some("minecraft:entity.chicken.ambient"),
        MobKind::Zombie => Some("minecraft:entity.zombie.ambient"),
        MobKind::Skeleton => Some("minecraft:entity.skeleton.ambient"),
        MobKind::Spider => Some("minecraft:entity.spider.ambient"),
        MobKind::Creeper => None,
        MobKind::ZombifiedPiglin => Some("minecraft:entity.zombified_piglin.ambient"),
        MobKind::Ghast => Some("minecraft:entity.ghast.ambient"),
        MobKind::Blaze => Some("minecraft:entity.blaze.ambient"),
        MobKind::MagmaCube => None,
        MobKind::WitherSkeleton => Some("minecraft:entity.wither_skeleton.ambient"),
        MobKind::Piglin => Some("minecraft:entity.piglin.ambient"),
        MobKind::Hoglin => Some("minecraft:entity.hoglin.ambient"),
        MobKind::Villager => Some("minecraft:entity.villager.ambient"),
        MobKind::Enderman => Some("minecraft:entity.enderman.ambient"),
        MobKind::Silverfish => Some("minecraft:entity.silverfish.ambient"),
        MobKind::Guardian => Some("minecraft:entity.guardian.ambient"),
        MobKind::ElderGuardian => Some("minecraft:entity.elder_guardian.ambient"),
        MobKind::Witch => Some("minecraft:entity.witch.ambient"),
        MobKind::Vindicator => Some("minecraft:entity.vindicator.ambient"),
        MobKind::Evoker => Some("minecraft:entity.evoker.ambient"),
        k @ crate::mobs::animal_kinds!() => crate::animals::sounds_of(k).0,
    }
}

pub fn mob_hurt_sound(kind: MobKind) -> &'static str {
    match kind {
        MobKind::Cod => "minecraft:entity.cod.hurt",
        MobKind::Cow => "minecraft:entity.cow.hurt",
        MobKind::Pig => "minecraft:entity.pig.hurt",
        MobKind::Sheep => "minecraft:entity.sheep.hurt",
        MobKind::Chicken => "minecraft:entity.chicken.hurt",
        MobKind::Zombie => "minecraft:entity.zombie.hurt",
        MobKind::Skeleton => "minecraft:entity.skeleton.hurt",
        MobKind::Creeper => "minecraft:entity.creeper.hurt",
        MobKind::Spider => "minecraft:entity.spider.hurt",
        MobKind::ZombifiedPiglin => "minecraft:entity.zombified_piglin.hurt",
        MobKind::Ghast => "minecraft:entity.ghast.hurt",
        MobKind::Blaze => "minecraft:entity.blaze.hurt",
        MobKind::MagmaCube => "minecraft:entity.magma_cube.hurt",
        MobKind::WitherSkeleton => "minecraft:entity.wither_skeleton.hurt",
        MobKind::Piglin => "minecraft:entity.piglin.hurt",
        MobKind::Hoglin => "minecraft:entity.hoglin.hurt",
        MobKind::Villager => "minecraft:entity.villager.hurt",
        MobKind::Enderman => "minecraft:entity.enderman.hurt",
        MobKind::Silverfish => "minecraft:entity.silverfish.hurt",
        MobKind::Guardian => "minecraft:entity.guardian.hurt",
        MobKind::ElderGuardian => "minecraft:entity.elder_guardian.hurt",
        MobKind::Witch => "minecraft:entity.witch.hurt",
        MobKind::Vindicator => "minecraft:entity.vindicator.hurt",
        MobKind::Evoker => "minecraft:entity.evoker.hurt",
        k @ crate::mobs::animal_kinds!() => crate::animals::sounds_of(k).1,
    }
}

pub fn mob_death_sound(kind: MobKind) -> &'static str {
    match kind {
        MobKind::Cod => "minecraft:entity.cod.death",
        MobKind::Cow => "minecraft:entity.cow.death",
        MobKind::Pig => "minecraft:entity.pig.death",
        MobKind::Sheep => "minecraft:entity.sheep.death",
        MobKind::Chicken => "minecraft:entity.chicken.death",
        MobKind::Zombie => "minecraft:entity.zombie.death",
        MobKind::Skeleton => "minecraft:entity.skeleton.death",
        MobKind::Creeper => "minecraft:entity.creeper.death",
        MobKind::Spider => "minecraft:entity.spider.death",
        MobKind::ZombifiedPiglin => "minecraft:entity.zombified_piglin.death",
        MobKind::Ghast => "minecraft:entity.ghast.death",
        MobKind::Blaze => "minecraft:entity.blaze.death",
        MobKind::MagmaCube => "minecraft:entity.magma_cube.death",
        MobKind::WitherSkeleton => "minecraft:entity.wither_skeleton.death",
        MobKind::Piglin => "minecraft:entity.piglin.death",
        MobKind::Hoglin => "minecraft:entity.hoglin.death",
        MobKind::Villager => "minecraft:entity.villager.death",
        MobKind::Enderman => "minecraft:entity.enderman.death",
        MobKind::Silverfish => "minecraft:entity.silverfish.death",
        MobKind::Guardian => "minecraft:entity.guardian.death",
        MobKind::ElderGuardian => "minecraft:entity.elder_guardian.death",
        MobKind::Witch => "minecraft:entity.witch.death",
        MobKind::Vindicator => "minecraft:entity.vindicator.death",
        MobKind::Evoker => "minecraft:entity.evoker.death",
        k @ crate::mobs::animal_kinds!() => crate::animals::sounds_of(k).2,
    }
}

fn mob_category(kind: MobKind) -> SoundCategory {
    if kind.is_hostile() {
        SoundCategory::Hostile
    } else {
        SoundCategory::Neutral
    }
}

pub fn play_mob_ambient(players: &PlayerRegistry, kind: MobKind, pos: [f64; 3]) {
    let Some(sound) = mob_ambient_sound(kind) else {
        return;
    };
    let pitch = rand::thread_rng().gen_range(0.8..=1.2);
    play_at(players, sound, mob_category(kind), pos, 1.0, pitch, None);
}

pub fn play_mob_hurt(players: &PlayerRegistry, kind: MobKind, pos: [f64; 3]) {
    let pitch = rand::thread_rng().gen_range(0.8..=1.2);
    play_at(players, mob_hurt_sound(kind), mob_category(kind), pos, 1.0, pitch, None);
}

pub fn play_mob_death(players: &PlayerRegistry, kind: MobKind, pos: [f64; 3]) {
    let pitch = rand::thread_rng().gen_range(0.8..=1.2);
    play_at(players, mob_death_sound(kind), mob_category(kind), pos, 1.0, pitch, None);
}

pub fn play_creeper_fuse(players: &PlayerRegistry, pos: [f64; 3]) {
    play_at(players, "minecraft:entity.creeper.primed", SoundCategory::Hostile, pos, 1.0, 0.5, None);
}

pub fn play_bow_shoot(players: &PlayerRegistry, pos: [f64; 3], power: f32) {
    let r: f32 = rand::thread_rng().gen_range(0.0..1.0);
    let pitch = 1.0 / (r * 0.4 + 1.2) + power * 0.5;
    play_at(players, "minecraft:entity.arrow.shoot", SoundCategory::Players, pos, 1.0, pitch, None);
}

pub fn play_skeleton_shoot(players: &PlayerRegistry, pos: [f64; 3]) {
    let r: f32 = rand::thread_rng().gen_range(0.0..1.0);
    let pitch = 1.0 / (r * 0.4 + 0.8);
    play_at(players, "minecraft:entity.skeleton.shoot", SoundCategory::Hostile, pos, 1.0, pitch, None);
}

pub fn play_arrow_hit(players: &PlayerRegistry, pos: [f64; 3]) {
    let r: f32 = rand::thread_rng().gen_range(0.0..1.0);
    let pitch = 1.2 / (r * 0.2 + 0.9);
    play_at(players, "minecraft:entity.arrow.hit", SoundCategory::Players, pos, 1.0, pitch, None);
}

#[cfg(test)]
mod tests {
    use mc_protocol::codec::PacketReader;
    use uuid::Uuid;

    use super::*;
    use crate::players::{JoinInfo, PacketReceiver};

    fn join_at(reg: &PlayerRegistry, name: &str, seed: u128, pos: [f64; 3]) -> (i32, PacketReceiver) {
        let id = reg.allocate_entity_id();
        let rx = reg
            .join(JoinInfo {
                entity_id: id,
                uuid: Uuid::from_u128(seed),
                username: name.into(),
                properties: Vec::new(),
                game_mode: 0,
                x: pos[0],
                y: pos[1],
                z: pos[2],
                yaw: 0.0,
                pitch: 0.0,
            })
            .unwrap();
        (id, rx)
    }

    fn drain(rx: &mut PacketReceiver) -> Vec<Packet> {
        let mut out = Vec::new();
        while let Ok(p) = rx.try_recv() {
            out.push(p);
        }
        out
    }

    #[test]
    fn maps_blocks_to_all_eight_material_groups() {
        assert_eq!(material_group("stone"), MaterialGroup::Stone);
        assert_eq!(material_group("diamond_ore"), MaterialGroup::Stone);
        assert_eq!(material_group("sandstone"), MaterialGroup::Stone);
        assert_eq!(material_group("stone_button"), MaterialGroup::Stone);
        assert_eq!(material_group("oak_planks"), MaterialGroup::Wood);
        assert_eq!(material_group("oak_log"), MaterialGroup::Wood);
        assert_eq!(material_group("crafting_table"), MaterialGroup::Wood);
        assert_eq!(material_group("gravel"), MaterialGroup::Gravel);
        assert_eq!(material_group("dirt"), MaterialGroup::Gravel);
        assert_eq!(material_group("grass_block"), MaterialGroup::Grass);
        assert_eq!(material_group("oak_leaves"), MaterialGroup::Grass);
        assert_eq!(material_group("sand"), MaterialGroup::Sand);
        assert_eq!(material_group("glass"), MaterialGroup::Glass);
        assert_eq!(material_group("ice"), MaterialGroup::Glass);
        assert_eq!(material_group("white_wool"), MaterialGroup::Wool);
        assert_eq!(material_group("iron_block"), MaterialGroup::Metal);
        assert_eq!(material_group("copper_block"), MaterialGroup::Metal);
        assert_eq!(material_group("copper_ore"), MaterialGroup::Stone);
    }

    #[test]
    fn sound_range_and_actor_exclusion_work() {
        let reg = PlayerRegistry::new();
        let (actor, mut rx_actor) = join_at(&reg, "Alice", 1, [0.0, 64.0, 0.0]);
        let (_near, mut rx_near) = join_at(&reg, "Bob", 2, [10.0, 64.0, 0.0]);
        let (_far, mut rx_far) = join_at(&reg, "Far", 3, [25.0, 64.0, 0.0]);
        drain(&mut rx_actor);
        drain(&mut rx_near);
        drain(&mut rx_far);

        // Client-predicted block break excludes actor and out-of-range players.
        play_block_break(&reg, blocks::OAK_PLANKS, 0, 64, 0, actor);
        assert!(drain(&mut rx_actor).is_empty());
        assert!(drain(&mut rx_far).is_empty());
        let near_pkts = drain(&mut rx_near);
        assert_eq!(near_pkts.len(), 1);
        assert_eq!(near_pkts[0].id, play::SERVER_SOUND_EFFECT_ID);
        let mut r = PacketReader::new(&near_pkts[0].payload);
        assert_eq!(r.read_varint().unwrap(), 0);
        assert_eq!(r.read_string(64).unwrap(), "minecraft:block.wood.break");
        assert!(!r.read_bool().unwrap());
        assert_eq!(r.read_varint().unwrap(), play::SOUND_CATEGORY_BLOCKS);
        assert_eq!(r.read_i32().unwrap(), 4); // 0.5 * 8
        assert_eq!(r.read_i32().unwrap(), 516); // 64.5 * 8
        assert_eq!(r.read_i32().unwrap(), 4);
        assert_eq!(r.read_f32().unwrap(), 1.0);
        assert_eq!(r.read_f32().unwrap(), 0.8);
        let _seed = r.read_i64().unwrap();
        r.finish().unwrap();

        // Non-predicted sound (burp) reaches both actor and near, still not far.
        play_eat_burp(&reg, [0.5, 64.5, 0.5]);
        assert_eq!(drain(&mut rx_actor).len(), 1);
        assert_eq!(drain(&mut rx_near).len(), 1);
        assert!(drain(&mut rx_far).is_empty());
    }

    #[test]
    fn mob_sound_tables_cover_all_mobs() {
        for &kind in MobKind::ALL {
            assert!(mob_hurt_sound(kind).starts_with("minecraft:entity."));
            assert!(mob_death_sound(kind).starts_with("minecraft:entity."));
            if matches!(kind, MobKind::Creeper | MobKind::MagmaCube) {
                assert!(mob_ambient_sound(kind).is_none());
            } else {
                assert!(mob_ambient_sound(kind).is_some());
            }
        }
    }
}
