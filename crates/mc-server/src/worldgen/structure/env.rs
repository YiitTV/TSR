//! Dimension environments for structure generation: terrain, biome and height access for the
//! Overworld and the Nether, so jigsaw structures and ruined portals work in both.

use super::{
    place::Ground,
    template::BBox,
};
use crate::{blocks, terrain};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DimKind {
    Overworld,
    Nether,
}

pub trait Env: Ground + Sync {
    fn kind(&self) -> DimKind;
    fn min_y(&self) -> i32;
    /// Exclusive top of the world.
    fn max_y(&self) -> i32;
    fn sea_level(&self) -> i32;
    /// Biome name at the surface of a column (without namespace).
    fn surface_biome(&self, x: i32, z: i32) -> &'static str;
    /// Biome name at a block position.
    fn biome_at(&self, x: i32, y: i32, z: i32) -> &'static str;
    /// First free y above the ocean floor (`OCEAN_FLOOR_WG` + 1).
    fn ocean_floor(&self, x: i32, z: i32) -> i32;
}

/// Biomes whose temperature is below 0.15 (`coldEnoughToSnow` at sea level).
pub fn is_cold_biome(name: &str) -> bool {
    matches!(
        name,
        "snowy_plains"
            | "ice_spikes"
            | "snowy_taiga"
            | "snowy_beach"
            | "frozen_river"
            | "frozen_ocean"
            | "deep_frozen_ocean"
            | "grove"
            | "snowy_slopes"
            | "jagged_peaks"
            | "frozen_peaks"
    )
}

// ---------------------------------------------------------------- overworld

pub struct OverworldEnv;

impl Ground for OverworldEnv {
    fn free_height(&self, x: i32, z: i32) -> i32 {
        (terrain::column(x, z).height + 1).max(terrain::SEA_LEVEL)
    }

    fn existing(&self, x: i32, y: i32, z: i32) -> u32 {
        let h = terrain::column(x, z).height;
        if y <= h {
            blocks::STONE
        } else if y < terrain::SEA_LEVEL {
            blocks::WATER
        } else {
            blocks::AIR
        }
    }
}

impl Env for OverworldEnv {
    fn kind(&self) -> DimKind {
        DimKind::Overworld
    }
    fn min_y(&self) -> i32 {
        terrain::MIN_Y
    }
    fn max_y(&self) -> i32 {
        terrain::MIN_Y + terrain::WORLD_HEIGHT as i32
    }
    fn sea_level(&self) -> i32 {
        terrain::SEA_LEVEL
    }
    fn surface_biome(&self, x: i32, z: i32) -> &'static str {
        terrain::biome_at(x, z).name()
    }
    fn biome_at(&self, x: i32, y: i32, z: i32) -> &'static str {
        terrain::biome_at_block(x, y, z).name()
    }
    fn ocean_floor(&self, x: i32, z: i32) -> i32 {
        terrain::column(x, z).height + 1
    }
}

// ---------------------------------------------------------------- nether

pub struct NetherEnv;

fn nether_state(x: i32, y: i32, z: i32) -> u32 {
    if !(0..crate::nether::MAX_Y).contains(&y) {
        return blocks::AIR;
    }
    let chunk = crate::worldgen::dim::nether().base_chunk(x.div_euclid(16), z.div_euclid(16));
    u32::from(chunk.blocks[((y as usize) << 8) | ((z.rem_euclid(16) as usize) << 4) | x.rem_euclid(16) as usize])
}

impl Ground for NetherEnv {
    /// Height of the first free cell above the lowest cavern floor below the roof.
    fn free_height(&self, x: i32, z: i32) -> i32 {
        let mut y = 110;
        while y > 1 {
            if nether_state(x, y, z) != blocks::AIR && nether_state(x, y + 1, z) == blocks::AIR {
                return y + 1;
            }
            y -= 1;
        }
        1
    }

    /// Terrain before structures and decoration: the noise fill of the base chunk.
    fn existing(&self, x: i32, y: i32, z: i32) -> u32 {
        nether_state(x, y, z)
    }
}

impl Env for NetherEnv {
    fn kind(&self) -> DimKind {
        DimKind::Nether
    }
    fn min_y(&self) -> i32 {
        0
    }
    fn max_y(&self) -> i32 {
        128
    }
    fn sea_level(&self) -> i32 {
        crate::nether::LAVA_SEA_Y
    }
    fn surface_biome(&self, x: i32, z: i32) -> &'static str {
        self.biome_at(x, 64, z)
    }
    fn biome_at(&self, x: i32, _y: i32, z: i32) -> &'static str {
        let nether = crate::worldgen::dim::nether();
        let id = nether.biome_id_at(x, z);
        crate::worldgen::dim::NETHER_BIOMES.iter().copied().find(|n| nether.biome_id(n) == id).unwrap_or("nether_wastes")
    }
    fn ocean_floor(&self, x: i32, z: i32) -> i32 {
        self.free_height(x, z)
    }
}

/// Bounding box of a template placed at `pos` with rotation and mirror around `pivot`.
pub fn template_bbox(size: [i32; 3], mirror: super::template::Mirror, rot: super::template::Rotation, pivot: [i32; 3], pos: [i32; 3]) -> BBox {
    use super::template::{pos_add, transform};
    let a = transform([0, 0, 0], mirror, rot, pivot);
    let b = transform([size[0] - 1, size[1] - 1, size[2] - 1], mirror, rot, pivot);
    BBox::from_corners(pos_add(a, pos), pos_add(b, pos))
}
