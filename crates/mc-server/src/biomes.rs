//! Overworld biomes: the `Biome` enum, its registry ids and the climate
//! (temperature + humidity) noise used by `terrain.rs` to pick one per column.
//! Everything is a pure function of the world seed and the position.

use std::sync::OnceLock;

use mc_protocol::registries::SYNCED_REGISTRIES;

use crate::terrain::{SEED, fbm2, noise2};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Biome {
    Plains,
    SunflowerPlains,
    Forest,
    BirchForest,
    DarkForest,
    Taiga,
    SnowyPlains,
    SnowyTaiga,
    Desert,
    Savanna,
    Jungle,
    Swamp,
    Badlands,
    Ocean,
    DeepOcean,
    WarmOcean,
    ColdOcean,
    FrozenOcean,
    DeepFrozenOcean,
    DeepColdOcean,
    River,
    FrozenRiver,
    Beach,
    SnowyBeach,
    WindsweptHills,
    StonyPeaks,
    FrozenPeaks,
    MushroomFields,
}

impl Biome {
    pub const ALL: [Biome; 28] = [
        Biome::Plains,
        Biome::SunflowerPlains,
        Biome::Forest,
        Biome::BirchForest,
        Biome::DarkForest,
        Biome::Taiga,
        Biome::SnowyPlains,
        Biome::SnowyTaiga,
        Biome::Desert,
        Biome::Savanna,
        Biome::Jungle,
        Biome::Swamp,
        Biome::Badlands,
        Biome::Ocean,
        Biome::DeepOcean,
        Biome::WarmOcean,
        Biome::ColdOcean,
        Biome::FrozenOcean,
        Biome::DeepFrozenOcean,
        Biome::DeepColdOcean,
        Biome::River,
        Biome::FrozenRiver,
        Biome::Beach,
        Biome::SnowyBeach,
        Biome::WindsweptHills,
        Biome::StonyPeaks,
        Biome::FrozenPeaks,
        Biome::MushroomFields,
    ];

    /// Registry name (without the `minecraft:` prefix).
    pub fn name(self) -> &'static str {
        match self {
            Self::Plains => "plains",
            Self::SunflowerPlains => "sunflower_plains",
            Self::Forest => "forest",
            Self::BirchForest => "birch_forest",
            Self::DarkForest => "dark_forest",
            Self::Taiga => "taiga",
            Self::SnowyPlains => "snowy_plains",
            Self::SnowyTaiga => "snowy_taiga",
            Self::Desert => "desert",
            Self::Savanna => "savanna",
            Self::Jungle => "jungle",
            Self::Swamp => "swamp",
            Self::Badlands => "badlands",
            Self::Ocean => "ocean",
            Self::DeepOcean => "deep_ocean",
            Self::WarmOcean => "warm_ocean",
            Self::ColdOcean => "cold_ocean",
            Self::FrozenOcean => "frozen_ocean",
            Self::DeepFrozenOcean => "deep_frozen_ocean",
            Self::DeepColdOcean => "deep_cold_ocean",
            Self::River => "river",
            Self::FrozenRiver => "frozen_river",
            Self::Beach => "beach",
            Self::SnowyBeach => "snowy_beach",
            Self::WindsweptHills => "windswept_hills",
            Self::StonyPeaks => "stony_peaks",
            Self::FrozenPeaks => "frozen_peaks",
            Self::MushroomFields => "mushroom_fields",
        }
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
        ids[Biome::ALL.iter().position(|b| *b == self).expect("listed biome")]
    }

    pub fn is_ocean(self) -> bool {
        matches!(
            self,
            Self::Ocean
                | Self::DeepOcean
                | Self::WarmOcean
                | Self::ColdOcean
                | Self::FrozenOcean
                | Self::DeepFrozenOcean
                | Self::DeepColdOcean
        )
    }

    /// Water at the surface freezes into ice.
    pub fn is_frozen(self) -> bool {
        matches!(self, Self::FrozenOcean | Self::DeepFrozenOcean | Self::FrozenRiver)
    }

    /// Snow layers cover the ground.
    pub fn has_snow(self) -> bool {
        matches!(
            self,
            Self::SnowyPlains | Self::SnowyTaiga | Self::SnowyBeach | Self::FrozenPeaks
        )
    }

    /// Whether passive animals (cow/pig/sheep/chicken) spawn here naturally.
    pub fn allows_passive_mobs(self) -> bool {
        !matches!(
            self,
            Self::Desert
                | Self::Badlands
                | Self::MushroomFields
                | Self::River
                | Self::FrozenRiver
                | Self::Beach
                | Self::SnowyBeach
                | Self::StonyPeaks
        ) && !self.is_ocean()
    }

    /// Relative natural passive spawn frequency (1 = default).
    pub fn passive_spawn_weight(self) -> u32 {
        match self {
            Self::Plains | Self::SunflowerPlains | Self::Forest | Self::BirchForest | Self::Savanna => 3,
            Self::DarkForest | Self::Taiga | Self::SnowyTaiga | Self::WindsweptHills => 2,
            _ if self.allows_passive_mobs() => 1,
            _ => 0,
        }
    }
}

fn smooth(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// 0 at the spawn point (and out to ~48 blocks) rising to 1 at ~192 blocks.
pub fn spawn_climate_freedom(x: i32, z: i32) -> f64 {
    let (dx, dz) = (f64::from(x) + 0.5, f64::from(z) + 0.5);
    smooth(((dx * dx + dz * dz).sqrt() - 48.0) / 144.0)
}

/// `(temperature, humidity)`, each in `[-1, 1]`. Near the spawn point the
/// climate is pulled towards a temperate plains/forest mix.
pub fn climate(x: i32, z: i32) -> (f64, f64) {
    let (fx, fz) = (f64::from(x), f64::from(z));
    let temperature = (fbm2(SEED ^ 0x71, fx / 420.0, fz / 420.0, 3) * 2.6).clamp(-1.0, 1.0);
    let humidity = (fbm2(SEED ^ 0x72, fx / 360.0, fz / 360.0, 3) * 2.6).clamp(-1.0, 1.0);
    let free = spawn_climate_freedom(x, z);
    (
        temperature * free + 0.05 * (1.0 - free),
        humidity * free + -0.4 * (1.0 - free),
    )
}

/// Low-frequency noise that splits temperate lowlands into sub-biomes.
pub fn variant_noise(x: i32, z: i32) -> f64 {
    noise2(SEED ^ 0x73, f64::from(x) / 70.0, f64::from(z) / 70.0)
}

/// River mask value: `|noise|`; rivers run where this is small.
pub fn river_distance(x: i32, z: i32) -> f64 {
    let (fx, fz) = (f64::from(x), f64::from(z));
    (fbm2(SEED ^ 0x74, fx / 300.0, fz / 300.0, 2) + noise2(SEED ^ 0x75, fx / 110.0, fz / 110.0) * 0.12).abs()
}

pub const RIVER_HALF_WIDTH: f64 = 0.03;

/// Mushroom-island noise (> ~0.6 inside islands).
pub fn island_noise(x: i32, z: i32) -> f64 {
    noise2(SEED ^ 0x76, f64::from(x) / 260.0, f64::from(z) / 260.0)
}

/// Land biome from climate; `altitude_cooling` already applied to `temperature`.
pub fn land_biome(temperature: f64, humidity: f64, variant: f64) -> Biome {
    if temperature < -0.5 {
        return if humidity > 0.1 { Biome::SnowyTaiga } else { Biome::SnowyPlains };
    }
    if temperature < -0.15 {
        return if humidity > -0.3 { Biome::Taiga } else if variant > 0.2 { Biome::Forest } else { Biome::Plains };
    }
    if temperature < 0.4 {
        // Temperate band.
        return if humidity < -0.25 {
            if variant > 0.35 { Biome::SunflowerPlains } else { Biome::Plains }
        } else if humidity < 0.05 {
            if variant > 0.45 { Biome::SunflowerPlains } else if variant < -0.3 { Biome::Forest } else { Biome::Plains }
        } else if humidity < 0.5 {
            if variant > 0.15 { Biome::BirchForest } else { Biome::Forest }
        } else if variant > 0.0 {
            Biome::DarkForest
        } else {
            Biome::Forest
        };
    }
    if temperature < 0.62 {
        return if humidity < -0.05 {
            Biome::Savanna
        } else if humidity < 0.45 {
            if variant > 0.3 { Biome::Savanna } else { Biome::Forest }
        } else {
            Biome::Jungle
        };
    }
    if humidity < 0.1 {
        Biome::Desert
    } else if humidity < 0.5 {
        Biome::Badlands
    } else {
        Biome::Jungle
    }
}

/// Swamp mask in `[0, 1]`: wet temperate lowlands.
pub fn swamp_factor(temperature: f64, humidity: f64) -> f64 {
    if !(-0.1..0.55).contains(&temperature) {
        return 0.0;
    }
    let edge = ((temperature + 0.1) / 0.1).min((0.55 - temperature) / 0.1).clamp(0.0, 1.0);
    smooth((humidity - 0.55) / 0.15) * edge
}

pub fn ocean_biome(temperature: f64, deep: bool) -> Biome {
    if temperature < -0.55 {
        if deep { Biome::DeepFrozenOcean } else { Biome::FrozenOcean }
    } else if temperature < -0.2 {
        if deep { Biome::DeepColdOcean } else { Biome::ColdOcean }
    } else if temperature > 0.55 && !deep {
        Biome::WarmOcean
    } else if deep {
        Biome::DeepOcean
    } else {
        Biome::Ocean
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_ids_resolve_and_are_unique() {
        let mut ids: Vec<u8> = Biome::ALL.iter().map(|b| b.registry_id()).collect();
        assert_eq!(Biome::Plains.registry_id() as i32, mc_protocol::registries::PLAINS_BIOME_ID);
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), Biome::ALL.len());
    }

    #[test]
    fn climate_is_deterministic_and_temperate_at_spawn() {
        assert_eq!(climate(500, -300), climate(500, -300));
        let (t, h) = climate(0, 0);
        assert!(matches!(land_biome(t, h, 0.0), Biome::Plains));
        assert!(matches!(land_biome(t, h, 0.9), Biome::SunflowerPlains | Biome::Plains));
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
        for x in (-4000..4000).step_by(40) {
            for z in (-4000..4000).step_by(40) {
                let b = terrain::biome_at(x, z);
                assert_eq!(b, terrain::biome_at(x, z));
                seen.insert(b);
            }
        }
        for want in [Biome::Plains, Biome::Forest, Biome::Desert, Biome::Taiga, Biome::Ocean, Biome::River, Biome::Beach] {
            assert!(seen.contains(&want), "{want:?} missing; saw {seen:?}");
        }
        assert!(seen.len() >= 14, "only {} biomes", seen.len());
    }

    #[test]
    fn oceans_are_water_filled_and_deserts_are_sandy() {
        let mut ocean = None;
        let mut desert = None;
        'o: for x in (-4000..4000).step_by(16) {
            for z in (-4000..4000).step_by(16) {
                let c = terrain::column(x, z);
                if ocean.is_none() && c.biome == Biome::Ocean && c.height < 60 {
                    ocean = Some((x, z, c.height));
                }
                if desert.is_none() && c.biome == Biome::Desert {
                    desert = Some((x, z, c.height));
                }
                if ocean.is_some() && desert.is_some() {
                    break 'o;
                }
            }
        }
        let (x, z, h) = ocean.expect("ocean");
        assert_eq!(terrain::block_at(x, terrain::SEA_LEVEL - 1, z), blocks::WATER);
        assert_eq!(terrain::block_at(x, h + 1, z) == blocks::AIR, false);
        let (x, z, h) = desert.expect("desert");
        assert_eq!(terrain::block_at(x, h, z), blocks::SAND);
        assert_eq!(terrain::block_at(x, h - 4, z), blocks::SANDSTONE);
    }

    #[test]
    fn generating_100_chunks_is_fast() {
        let start = std::time::Instant::now();
        for cz in 0..10 {
            for cx in 0..10 {
                let _ = terrain::chunk_blocks_copy(cx * 7 + 500, cz * 7 - 300);
            }
        }
        let elapsed = start.elapsed();
        eprintln!("100 chunks: {elapsed:?}");
        assert!(elapsed.as_secs() < 60, "{elapsed:?}");
    }
}
