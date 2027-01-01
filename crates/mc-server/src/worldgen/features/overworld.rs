//! The overworld [`Level`] and its global [`Decorator`].

use std::sync::{Arc, OnceLock};

use super::{
    Decorator,
    data::lib,
    extra,
    region::{BaseChunk, Level},
};
use crate::{
    biomes::Biome,
    terrain,
    worldgen::{HEIGHT, MIN_Y, SEA_LEVEL, biome_source},
};

pub struct OverworldLevel;

/// Library biome index of every [`Biome`] (`Biome::ALL` order).
pub fn biome_table() -> &'static [usize] {
    static T: OnceLock<Vec<usize>> = OnceLock::new();
    T.get_or_init(|| {
        Biome::ALL.iter().map(|b| lib().biome(b.name()).unwrap_or_else(|| panic!("biome {}", b.name()))).collect()
    })
}

pub fn lib_index(b: Biome) -> usize {
    biome_table()[b as usize]
}

impl Level for OverworldLevel {
    fn min_y(&self) -> i32 {
        MIN_Y
    }
    fn height(&self) -> i32 {
        HEIGHT
    }
    fn sea_level(&self) -> i32 {
        SEA_LEVEL
    }
    fn seed(&self) -> i64 {
        crate::worldgen::seed()
    }
    fn base_chunk(&self, cx: i32, cz: i32) -> Arc<BaseChunk> {
        terrain::base_chunk(cx, cz)
    }
    fn biome_at(&self, x: i32, y: i32, z: i32) -> usize {
        lib_index(biome_source::biome_at(x, y, z))
    }
    fn chunk_biomes(&self, cx: i32, cz: i32) -> Vec<usize> {
        let chunk = biome_source::chunk(cx, cz);
        let guard = chunk.lock().unwrap_or_else(|e| e.into_inner());
        let mut seen = vec![false; Biome::ALL.len()];
        for qy in 0..biome_source::BIOME_CELLS_Y {
            for qz in 0..4 {
                for qx in 0..4 {
                    seen[guard.cell(qx, qy, qz) as usize] = true;
                }
            }
        }
        (0..seen.len()).filter(|i| seen[*i]).map(|i| biome_table()[i]).collect()
    }
}

/// The overworld decorator (features of all origins, cached).
pub fn decorator() -> Arc<Decorator> {
    static D: crate::worldgen::memo::SeededMemo<(), Arc<Decorator>> = crate::worldgen::memo::SeededMemo::new(4);
    D.get_or_init((), || {
        let order: Vec<usize> = biome_source::biome_order().into_iter().map(lib_index).collect();
        Arc::new(Decorator::new(Box::new(OverworldLevel), &order, extra::default_filter))
    })
}
