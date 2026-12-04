//! The generation region of one decoration origin: a 3x3 chunk block buffer (the origin chunk
//! and its neighbours, like vanilla's `WorldGenRegion`), a write log, heightmaps and the
//! `FeatureContext` handed to feature implementations.

use std::sync::Arc;

use super::{
    core::{BlockPos, Heightmap},
    data::{self, F_AIR, F_LAVA, F_SOLID, F_WATER, F_WATERLOGGED},
    predicate::BlockView,
};
use crate::structures::{ChestSpot, SpawnerSpot};

pub const REGION_CHUNKS: i32 = 3;
pub const W: i32 = REGION_CHUNKS * 16;
const COLS: usize = (W * W) as usize;

/// A chunk's blocks after noise, surface and carvers; index `(y_idx << 8) | (z << 4) | x`.
/// Only the lowest `layers` y layers are stored; everything above is air.
pub struct BaseChunk {
    pub blocks: Vec<u16>,
    pub layers: usize,
}

impl BaseChunk {
    pub fn from_full(mut blocks: Vec<u16>) -> BaseChunk {
        let mut layers = blocks.len() / 256;
        while layers > 0 && blocks[(layers - 1) * 256..layers * 256].iter().all(|&b| b == 0) {
            layers -= 1;
        }
        blocks.truncate(layers * 256);
        blocks.shrink_to_fit();
        BaseChunk { blocks, layers }
    }

    pub fn get(&self, lx: usize, y_idx: usize, lz: usize) -> u16 {
        if y_idx < self.layers { self.blocks[(y_idx << 8) | (lz << 4) | lx] } else { 0 }
    }
}

/// The world a decorator works on (overworld, nether, end).
pub trait Level: Send + Sync {
    fn min_y(&self) -> i32;
    fn height(&self) -> i32;
    fn sea_level(&self) -> i32;
    fn seed(&self) -> i64;
    /// Blocks of a chunk after noise / surface / carvers, before features.
    fn base_chunk(&self, cx: i32, cz: i32) -> Arc<BaseChunk>;
    /// Library biome index (`Library::biome`) at a position.
    fn biome_at(&self, x: i32, y: i32, z: i32) -> usize;
    /// All distinct biomes of the chunk column.
    fn chunk_biomes(&self, cx: i32, cz: i32) -> Vec<usize>;
}

pub struct Region {
    pub min_y: i32,
    pub height: i32,
    pub x0: i32,
    pub z0: i32,
    blocks: Vec<u16>,
    pub log: Vec<(u32, u16)>,
    wg_surface: Vec<i16>,
    wg_floor: Vec<i16>,
    /// Highest layer index (exclusive) that may hold a non-air block.
    top: i32,
}

impl Region {
    /// Builds the region around origin chunk `(cx, cz)`.
    pub fn new(level: &dyn Level, cx: i32, cz: i32) -> Region {
        let (min_y, height) = (level.min_y(), level.height());
        let (x0, z0) = ((cx - 1) * 16, (cz - 1) * 16);
        let mut blocks = vec![0_u16; (height * W * W) as usize];
        let mut wg_surface = vec![min_y as i16; COLS];
        let mut wg_floor = vec![min_y as i16; COLS];
        let mut top = 0_i32;
        for dz in 0..REGION_CHUNKS {
            for dx in 0..REGION_CHUNKS {
                let base = level.base_chunk(cx - 1 + dx, cz - 1 + dz);
                top = top.max(base.layers as i32);
                for y in 0..base.layers {
                    let layer = &base.blocks[y << 8..(y + 1) << 8];
                    for lz in 0..16_usize {
                        let row = (y * W as usize + (dz as usize * 16 + lz)) * W as usize + dx as usize * 16;
                        blocks[row..row + 16].copy_from_slice(&layer[lz << 4..(lz + 1) << 4]);
                    }
                }
                for lz in 0..16_usize {
                    for lx in 0..16_usize {
                        let col = (dz as usize * 16 + lz) * W as usize + dx as usize * 16 + lx;
                        let (mut surf, mut floor) = (None, None);
                        for y in (0..base.layers).rev() {
                            let s = u32::from(base.blocks[(y << 8) | (lz << 4) | lx]);
                            let f = data::flags(s);
                            if surf.is_none() && f & F_AIR == 0 {
                                surf = Some(y);
                            }
                            if floor.is_none() && f & F_SOLID != 0 {
                                floor = Some(y);
                            }
                            if surf.is_some() && floor.is_some() {
                                break;
                            }
                        }
                        wg_surface[col] = surf.map_or(min_y, |y| y as i32 + min_y + 1) as i16;
                        wg_floor[col] = floor.map_or(min_y, |y| y as i32 + min_y + 1) as i16;
                    }
                }
            }
        }
        Region { min_y, height, x0, z0, blocks, log: Vec::new(), wg_surface, wg_floor, top }
    }

    pub fn contains(&self, x: i32, z: i32) -> bool {
        x >= self.x0 && x < self.x0 + W && z >= self.z0 && z < self.z0 + W
    }

    pub fn in_region(&self, p: BlockPos) -> bool {
        self.contains(p.x, p.z) && p.y >= self.min_y && p.y < self.min_y + self.height
    }

    fn index(&self, p: BlockPos) -> usize {
        (((p.y - self.min_y) * W + (p.z - self.z0)) * W + (p.x - self.x0)) as usize
    }

    pub fn get(&self, p: BlockPos) -> u32 {
        if self.in_region(p) { u32::from(self.blocks[self.index(p)]) } else { 0 }
    }

    pub fn set(&mut self, p: BlockPos, state: u32) -> bool {
        if !self.in_region(p) {
            return false;
        }
        let i = self.index(p);
        if u32::from(self.blocks[i]) != state {
            self.blocks[i] = state as u16;
            self.top = self.top.max(p.y - self.min_y + 1);
            self.log.push((i as u32, state as u16));
        }
        true
    }

    /// `WorldGenLevel.getHeight`: y of the first free block above the topmost matching block.
    pub fn height_at(&self, hm: Heightmap, x: i32, z: i32) -> i32 {
        if !self.contains(x, z) {
            return self.min_y;
        }
        let col = ((z - self.z0) * W + (x - self.x0)) as usize;
        match hm {
            Heightmap::WorldSurfaceWg => i32::from(self.wg_surface[col]),
            Heightmap::OceanFloorWg => i32::from(self.wg_floor[col]),
            _ => {
                for y in (self.min_y..self.min_y + self.top.min(self.height)).rev() {
                    let s = u32::from(self.blocks[self.index(BlockPos::new(x, y, z))]);
                    let f = data::flags(s);
                    let hit = match hm {
                        Heightmap::WorldSurface => f & F_AIR == 0,
                        Heightmap::OceanFloor => f & F_SOLID != 0,
                        Heightmap::MotionBlocking => f & (F_SOLID | F_WATER | F_LAVA | F_WATERLOGGED) != 0,
                        _ => {
                            f & (F_SOLID | F_WATER | F_LAVA | F_WATERLOGGED) != 0 && f & data::F_LEAVES == 0
                        }
                    };
                    if hit {
                        return y + 1;
                    }
                }
                self.min_y
            }
        }
    }
}

impl BlockView for Region {
    fn state(&self, p: BlockPos) -> u32 {
        self.get(p)
    }
    fn min_y(&self) -> i32 {
        self.min_y
    }
    fn height(&self) -> i32 {
        self.height
    }
    fn in_region(&self, p: BlockPos) -> bool {
        Region::in_region(self, p)
    }
}

/// Block-entity-like side effects of an origin (loot chests, spawners).
#[derive(Default, Clone)]
pub struct Extras {
    pub chests: Vec<ChestSpot>,
    pub spawners: Vec<SpawnerSpot>,
}

/// Everything a feature needs: the region, the level (biomes, seed) and side-effect sinks.
pub struct FeatureContext<'a> {
    pub region: Region,
    pub level: &'a dyn Level,
    pub extras: Extras,
    /// Placed feature currently being placed at the top level (for the `biome` filter).
    pub top_feature: Option<Arc<str>>,
    /// Origin chunk.
    pub chunk: (i32, i32),
}

impl BlockView for FeatureContext<'_> {
    fn state(&self, p: BlockPos) -> u32 {
        self.region.get(p)
    }
    fn min_y(&self) -> i32 {
        self.region.min_y
    }
    fn height(&self) -> i32 {
        self.region.height
    }
    fn in_region(&self, p: BlockPos) -> bool {
        self.region.in_region(p)
    }
}

impl FeatureContext<'_> {
    pub fn get(&self, p: BlockPos) -> u32 {
        self.region.get(p)
    }

    pub fn set(&mut self, p: BlockPos, state: u32) -> bool {
        self.region.set(p, state)
    }

    pub fn is_air(&self, p: BlockPos) -> bool {
        data::is_air(self.region.get(p)) && self.region.in_region(p)
    }

    pub fn height_at(&self, hm: Heightmap, x: i32, z: i32) -> i32 {
        self.region.height_at(hm, x, z)
    }

    pub fn min_y(&self) -> i32 {
        self.region.min_y
    }

    pub fn max_y(&self) -> i32 {
        self.region.min_y + self.region.height - 1
    }

    pub fn sea_level(&self) -> i32 {
        self.level.sea_level()
    }

    pub fn biome_at(&self, p: BlockPos) -> usize {
        self.level.biome_at(p.x, p.y, p.z)
    }

    pub fn is_outside_build_height(&self, y: i32) -> bool {
        y < self.min_y() || y > self.max_y()
    }
}
