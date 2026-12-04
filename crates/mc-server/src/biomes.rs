//! Overworld biomes: the `Biome` enum (every vanilla overworld biome) with its registry ids and
//! a few gameplay helpers. Selection itself lives in `worldgen::biome_source` (vanilla
//! multi-noise `OverworldBiomeBuilder`).

use std::sync::OnceLock;

use mc_protocol::registries::SYNCED_REGISTRIES;

macro_rules! biome_list {
    ($($variant:ident => $name:literal),* $(,)?) => {
        #[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
        pub enum Biome {
            $($variant),*
        }

        impl Biome {
            pub const ALL: &'static [Biome] = &[$(Biome::$variant),*];

            /// Registry name (without the `minecraft:` prefix).
            pub fn name(self) -> &'static str {
                match self {
                    $(Self::$variant => $name),*
                }
            }
        }
    };
}

biome_list! {
    Plains => "plains",
    SunflowerPlains => "sunflower_plains",
    Forest => "forest",
    FlowerForest => "flower_forest",
    BirchForest => "birch_forest",
    OldGrowthBirchForest => "old_growth_birch_forest",
    DarkForest => "dark_forest",
    PaleGarden => "pale_garden",
    Taiga => "taiga",
    OldGrowthPineTaiga => "old_growth_pine_taiga",
    OldGrowthSpruceTaiga => "old_growth_spruce_taiga",
    SnowyPlains => "snowy_plains",
    IceSpikes => "ice_spikes",
    SnowyTaiga => "snowy_taiga",
    Desert => "desert",
    Savanna => "savanna",
    SavannaPlateau => "savanna_plateau",
    WindsweptSavanna => "windswept_savanna",
    Jungle => "jungle",
    SparseJungle => "sparse_jungle",
    BambooJungle => "bamboo_jungle",
    Swamp => "swamp",
    MangroveSwamp => "mangrove_swamp",
    Badlands => "badlands",
    ErodedBadlands => "eroded_badlands",
    WoodedBadlands => "wooded_badlands",
    Ocean => "ocean",
    DeepOcean => "deep_ocean",
    WarmOcean => "warm_ocean",
    LukewarmOcean => "lukewarm_ocean",
    DeepLukewarmOcean => "deep_lukewarm_ocean",
    ColdOcean => "cold_ocean",
    FrozenOcean => "frozen_ocean",
    DeepFrozenOcean => "deep_frozen_ocean",
    DeepColdOcean => "deep_cold_ocean",
    River => "river",
    FrozenRiver => "frozen_river",
    Beach => "beach",
    SnowyBeach => "snowy_beach",
    StonyShore => "stony_shore",
    WindsweptHills => "windswept_hills",
    WindsweptGravellyHills => "windswept_gravelly_hills",
    WindsweptForest => "windswept_forest",
    Meadow => "meadow",
    CherryGrove => "cherry_grove",
    Grove => "grove",
    SnowySlopes => "snowy_slopes",
    JaggedPeaks => "jagged_peaks",
    StonyPeaks => "stony_peaks",
    FrozenPeaks => "frozen_peaks",
    MushroomFields => "mushroom_fields",
    LushCaves => "lush_caves",
    DripstoneCaves => "dripstone_caves",
    DeepDark => "deep_dark",
}

impl Biome {
    /// Looks a biome up by registry name (with or without the `minecraft:` prefix).
    pub fn from_name(name: &str) -> Option<Biome> {
        let name = name.strip_prefix("minecraft:").unwrap_or(name);
        Self::ALL.iter().copied().find(|b| b.name() == name)
    }

    /// Network id in the synced `worldgen/biome` registry.
    pub fn registry_id(self) -> u8 {
        static IDS: OnceLock<Vec<u8>> = OnceLock::new();
        let ids = IDS.get_or_init(|| {
            let (_, entries) = SYNCED_REGISTRIES
                .iter()
                .find(|(id, _)| *id == "minecraft:worldgen/biome")
                .expect("biome registry");
            Biome::ALL
                .iter()
                .map(|biome| {
                    let full = format!("minecraft:{}", biome.name());
                    entries.iter().position(|entry| *entry == full).expect("biome in registry") as u8
                })
                .collect()
        });
        ids[self as usize]
    }

    pub fn is_ocean(self) -> bool {
        matches!(
            self,
            Self::Ocean
                | Self::DeepOcean
                | Self::WarmOcean
                | Self::LukewarmOcean
                | Self::DeepLukewarmOcean
                | Self::ColdOcean
                | Self::FrozenOcean
                | Self::DeepFrozenOcean
                | Self::DeepColdOcean
        )
    }

    pub fn is_river(self) -> bool {
        matches!(self, Self::River | Self::FrozenRiver)
    }

    pub fn is_cave(self) -> bool {
        matches!(self, Self::LushCaves | Self::DripstoneCaves | Self::DeepDark)
    }

    /// Water at the surface freezes into ice.
    pub fn is_frozen(self) -> bool {
        matches!(self, Self::FrozenOcean | Self::DeepFrozenOcean | Self::FrozenRiver)
    }

    /// Snow layers cover the ground.
    pub fn has_snow(self) -> bool {
        matches!(
            self,
            Self::SnowyPlains
                | Self::IceSpikes
                | Self::SnowyTaiga
                | Self::SnowyBeach
                | Self::SnowySlopes
                | Self::Grove
                | Self::FrozenPeaks
                | Self::JaggedPeaks
        )
    }

    pub fn is_badlands(self) -> bool {
        matches!(self, Self::Badlands | Self::ErodedBadlands | Self::WoodedBadlands)
    }

    /// Whether passive animals (cow/pig/sheep/chicken) spawn here naturally.
    pub fn allows_passive_mobs(self) -> bool {
        self.passive_spawn_weight() > 0
    }

    /// Relative natural passive spawn frequency (1 = default).
    pub fn passive_spawn_weight(self) -> u32 {
        match self {
            Self::Plains
            | Self::SunflowerPlains
            | Self::Forest
            | Self::FlowerForest
            | Self::BirchForest
            | Self::OldGrowthBirchForest
            | Self::Savanna
            | Self::SavannaPlateau
            | Self::WindsweptSavanna
            | Self::Meadow => 3,
            Self::DarkForest
            | Self::Taiga
            | Self::OldGrowthPineTaiga
            | Self::OldGrowthSpruceTaiga
            | Self::SnowyTaiga
            | Self::WindsweptHills
            | Self::WindsweptGravellyHills
            | Self::WindsweptForest
            | Self::CherryGrove
            | Self::Grove => 2,
            Self::SnowyPlains | Self::Jungle | Self::SparseJungle | Self::BambooJungle | Self::Swamp => 1,
            _ => 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_ids_resolve_and_are_unique() {
        let mut ids: Vec<u8> = Biome::ALL.iter().map(|b| b.registry_id()).collect();
        assert_eq!(Biome::Plains.registry_id() as i32, mc_protocol::registries::PLAINS_BIOME_ID);
        let total = ids.len();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), total);
        assert_eq!(Biome::from_name("minecraft:deep_dark"), Some(Biome::DeepDark));
    }

    #[test]
    fn passive_spawn_rules() {
        assert!(!Biome::Desert.allows_passive_mobs());
        assert!(!Biome::Ocean.allows_passive_mobs());
        assert!(Biome::Plains.passive_spawn_weight() > Biome::Jungle.passive_spawn_weight());
    }
}

#[cfg(test)]
mod world_tests {
    use super::*;
    use crate::{blocks, terrain};
    use std::collections::HashSet;

    #[test]
    fn biome_selection_is_deterministic_and_varied() {
        let mut seen = HashSet::new();
        for x in (-6000..6000).step_by(150) {
            for z in (-6000..6000).step_by(150) {
                let b = terrain::biome_at(x, z);
                assert_eq!(b, terrain::biome_at(x, z));
                seen.insert(b);
            }
        }
        assert!(seen.contains(&Biome::Ocean) || seen.contains(&Biome::DeepOcean), "no ocean; saw {seen:?}");
        assert!(seen.len() >= 12, "only {} biomes: {seen:?}", seen.len());
    }

    #[test]
    fn oceans_are_water_filled_and_deserts_are_sandy() {
        let mut ocean = None;
        let mut desert = None;
        'o: for x in (-8000..8000).step_by(96) {
            for z in (-8000..8000).step_by(96) {
                if ocean.is_none() {
                    let c = terrain::column(x, z);
                    if c.biome == Biome::Ocean && c.height < 58 {
                        ocean = Some((x, z, c.height));
                    }
                }
                if desert.is_none() && terrain::biome_at(x, z) == Biome::Desert {
                    let c = terrain::column(x, z);
                    if c.biome == Biome::Desert && c.height >= terrain::SEA_LEVEL {
                        desert = Some((x, z, c.height));
                    }
                }
                if ocean.is_some() && desert.is_some() {
                    break 'o;
                }
            }
        }
        let (x, z, h) = ocean.expect("ocean");
        assert_eq!(terrain::block_at(x, terrain::SEA_LEVEL - 1, z), blocks::WATER);
        assert_ne!(terrain::block_at(x, h + 1, z), blocks::AIR);
        let (x, z, h) = desert.expect("desert");
        assert_eq!(terrain::block_at(x, h, z), blocks::SAND);
    }

    #[test]
    fn generating_16_chunks_is_fast() {
        let start = std::time::Instant::now();
        for cz in 0..4 {
            for cx in 0..4 {
                let _ = terrain::chunk_blocks_copy(cx + 500, cz - 300);
            }
        }
        let elapsed = start.elapsed();
        eprintln!("16 chunks: {elapsed:?}");
        assert!(elapsed.as_secs() < 120, "{elapsed:?}");
    }
}
