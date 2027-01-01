#![allow(dead_code)]

//! Growing saplings, mangrove propagules, azaleas and mushrooms into the vanilla tree / huge
//! mushroom configured features (`worldgen::features`), on the live world.
//!
//! The feature framework works on a [`Region`] (a 3x3 chunk block buffer). Growth builds a region
//! around the plant from the live world (a window of blocks, everything else air), runs the
//! configured feature on it and writes the changed blocks back.

use std::sync::Arc;

use rand::Rng;

use crate::{
    farming::{Pos, nm, pbool, pval},
    spawn_protection::SpawnProtection,
    world::{Dimension, World},
    worldgen::features::{
        core::BlockPos,
        feature::configured,
        region::{BaseChunk, Extras, FeatureContext, Level, Region, W},
        rng::JavaRandom,
    },
};

/// Horizontal / vertical extent of the window read from the world around the plant.
const WINDOW_XZ: i32 = 14;
const WINDOW_BELOW: i32 = 8;
const WINDOW_ABOVE: i32 = 56;

/// A [`Level`] backed by the live world: only a window around `center` carries blocks.
struct LiveLevel<'a> {
    world: &'a World,
    dim: Dimension,
    center: Pos,
}

impl Level for LiveLevel<'_> {
    fn min_y(&self) -> i32 {
        self.dim.min_y()
    }
    fn height(&self) -> i32 {
        self.dim.max_y() - self.dim.min_y()
    }
    fn sea_level(&self) -> i32 {
        self.dim.sea_level()
    }
    fn seed(&self) -> i64 {
        self.world.with_generation_seed(crate::worldgen::seed)
    }
    fn base_chunk(&self, cx: i32, cz: i32) -> Arc<BaseChunk> {
        let min_y = self.dim.min_y();
        let height = (self.dim.max_y() - min_y) as usize;
        let mut blocks = vec![0u16; height * 256];
        let (x0, x1) = (self.center.0 - WINDOW_XZ, self.center.0 + WINDOW_XZ);
        let (z0, z1) = (self.center.2 - WINDOW_XZ, self.center.2 + WINDOW_XZ);
        let y0 = (self.center.1 - WINDOW_BELOW).max(min_y);
        let y1 = (self.center.1 + WINDOW_ABOVE).min(self.dim.max_y() - 1);
        for lz in 0..16 {
            for lx in 0..16 {
                let (x, z) = (cx * 16 + lx, cz * 16 + lz);
                if x < x0 || x > x1 || z < z0 || z > z1 {
                    continue;
                }
                for y in y0..=y1 {
                    let s = self.world.block_state_sync_in(self.dim, x, y, z).unwrap_or(0);
                    blocks[(((y - min_y) as usize) << 8) | ((lz as usize) << 4) | lx as usize] = s as u16;
                }
            }
        }
        Arc::new(BaseChunk::from_full(blocks))
    }
    fn biome_at(&self, x: i32, y: i32, z: i32) -> usize {
        if self.dim == Dimension::Overworld {
            self.world.with_generation_seed(|| {
                crate::worldgen::features::overworld::lib_index(crate::worldgen::biome_source::biome_at(x, y, z))
            })
        } else {
            0
        }
    }
    fn chunk_biomes(&self, cx: i32, cz: i32) -> Vec<usize> {
        vec![self.biome_at(cx * 16 + 8, self.center.1, cz * 16 + 8)]
    }
}

/// Runs the configured feature `name` at `origin` on the live world after clearing `clear`
/// (the plant blocks) and writes the result to the world. On failure the world is untouched.
/// Returns the changed blocks.
pub fn place_feature(
    world: &World,
    dim: Dimension,
    name: &str,
    origin: Pos,
    clear: &[Pos],
    seed: i64,
    protection: SpawnProtection,
) -> Option<Vec<(i32, i32, i32, u32)>> {
    let feature = configured(name)?;
    let level = LiveLevel { world, dim, center: origin };
    let mut ctx = FeatureContext {
        region: Region::new(&level, origin.0.div_euclid(16), origin.2.div_euclid(16)),
        level: &level,
        extras: Extras::default(),
        top_feature: None,
        chunk: (origin.0.div_euclid(16), origin.2.div_euclid(16)),
    };
    for p in clear {
        ctx.set(BlockPos::new(p.0, p.1, p.2), 0);
    }
    let mut rng = JavaRandom::new(seed);
    if !feature.place(&mut ctx, &mut rng, BlockPos::new(origin.0, origin.1, origin.2)) {
        return None;
    }
    let region = &ctx.region;
    let mut last: std::collections::HashMap<Pos, u32> = std::collections::HashMap::new();
    let mut order: Vec<Pos> = vec![];
    for &(idx, state) in &region.log {
        let idx = idx as i32;
        let x = idx % W + region.x0;
        let z = (idx / W) % W + region.z0;
        let y = idx / (W * W) + region.min_y;
        let p = (x, y, z);
        if last.insert(p, u32::from(state)).is_none() {
            order.push(p);
        }
    }
    if protection.is_active() && order.iter().any(|&pos| protection.contains(pos)) {
        return None;
    }
    // Write the result back to the live world, keeping only real changes.
    let mut changes = Vec::new();
    for p in order {
        let state = last[&p];
        if let Ok(prev) = world.set_block_sync_in(dim, p.0, p.1, p.2, state) {
            if prev != state {
                changes.push((p.0, p.1, p.2, state));
            }
        }
    }
    Some(changes)
}

/// Vanilla `TreeGrower` for a sapling-like block: the configured feature to place.
pub fn tree_feature(block: &str, mega: bool, rng: &mut impl Rng, flowers_nearby: bool) -> Option<String> {
    let bees = |plain: &str, with_bees: &str| {
        if flowers_nearby { with_bees.to_owned() } else { plain.to_owned() }
    };
    Some(match block {
        "oak_sapling" => {
            if rng.r#gen::<f32>() < 0.1 {
                bees("fancy_oak", "fancy_oak_bees_005")
            } else {
                bees("oak", "oak_bees_005")
            }
        }
        "spruce_sapling" => {
            if mega {
                if rng.r#gen::<bool>() { "mega_pine".to_owned() } else { "mega_spruce".to_owned() }
            } else {
                "spruce".to_owned()
            }
        }
        "birch_sapling" => bees("birch", "birch_bees_005"),
        "jungle_sapling" => {
            if mega { "mega_jungle_tree".to_owned() } else { "jungle_tree_no_vine".to_owned() }
        }
        "acacia_sapling" => "acacia".to_owned(),
        "dark_oak_sapling" => {
            if !mega {
                return None;
            }
            "dark_oak".to_owned()
        }
        "pale_oak_sapling" => {
            if !mega {
                return None;
            }
            "pale_oak_bonemeal".to_owned()
        }
        "cherry_sapling" => bees("cherry", "cherry_bees_005"),
        "mangrove_propagule" => {
            if rng.r#gen::<f32>() < 0.85 { "tall_mangrove".to_owned() } else { "mangrove".to_owned() }
        }
        "azalea" | "flowering_azalea" => "azalea_tree".to_owned(),
        "brown_mushroom" => "huge_brown_mushroom".to_owned(),
        "red_mushroom" => "huge_red_mushroom".to_owned(),
        _ => return None,
    })
}

/// Saplings that grow in 2x2 groups (`TreeGrower` with a mega feature).
pub fn has_mega(block: &str) -> bool {
    matches!(block, "spruce_sapling" | "jungle_sapling" | "dark_oak_sapling" | "pale_oak_sapling")
}

/// North-west corner offset `(dx, dz)` of a 2x2 sapling group containing `pos`, if any.
pub fn find_two_by_two(get: &dyn Fn(Pos) -> u32, pos: Pos) -> Option<(i32, i32)> {
    let name = nm(get(pos));
    for dx in [0, -1] {
        for dz in [0, -1] {
            let all = (0..2).all(|i| (0..2).all(|j| nm(get((pos.0 + dx + i, pos.1, pos.2 + dz + j))) == name));
            if all {
                return Some((dx, dz));
            }
        }
    }
    None
}

/// Whether a flower is within the vanilla bee-nest check box around `pos`.
pub fn flowers_nearby(get: &dyn Fn(Pos) -> u32, pos: Pos) -> bool {
    for dx in -2..=2 {
        for dy in -1..=1 {
            for dz in -2..=2 {
                if crate::farming::in_tag(get((pos.0 + dx, pos.1 + dy, pos.2 + dz)), "flowers") {
                    return true;
                }
            }
        }
    }
    false
}

/// Grows the plant `state` at `pos`; returns the block changes, or `None` when growth failed.
pub fn grow_at(
    world: &World,
    dim: Dimension,
    pos: Pos,
    state: u32,
    protection: SpawnProtection,
) -> Option<Vec<(i32, i32, i32, u32)>> {
    let get = |p: Pos| world.block_state_sync_in(dim, p.0, p.1, p.2).unwrap_or(0);
    let name = nm(state);
    let mut rng = rand::thread_rng();
    let mut origin = pos;
    let mut clear = vec![pos];
    let mut mega = false;
    if has_mega(name) {
        if let Some((dx, dz)) = find_two_by_two(&get, pos) {
            mega = true;
            origin = (pos.0 + dx, pos.1, pos.2 + dz);
            clear = (0..2).flat_map(|i| (0..2).map(move |j| (origin.0 + i, pos.1, origin.2 + j))).collect();
        }
    }
    let feature = tree_feature(name, mega, &mut rng, flowers_nearby(&get, pos))?;
    let _ = (pbool, pval);
    place_feature(world, dim, &feature, origin, &clear, rng.r#gen(), protection)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::farming::{id, item_id};
    use rand::{SeedableRng, rngs::StdRng};

    #[test]
    fn every_grower_feature_exists() {
        let mut rng = StdRng::seed_from_u64(3);
        for (block, mega) in [
            ("oak_sapling", false),
            ("spruce_sapling", false),
            ("spruce_sapling", true),
            ("birch_sapling", false),
            ("jungle_sapling", false),
            ("jungle_sapling", true),
            ("acacia_sapling", false),
            ("dark_oak_sapling", true),
            ("pale_oak_sapling", true),
            ("cherry_sapling", false),
            ("mangrove_propagule", false),
            ("azalea", false),
            ("brown_mushroom", false),
            ("red_mushroom", false),
        ] {
            for flowers in [false, true] {
                for _ in 0..20 {
                    let name = tree_feature(block, mega, &mut rng, flowers).unwrap_or_else(|| panic!("{block}"));
                    assert!(configured(&name).is_some(), "missing configured feature {name} for {block}");
                }
            }
        }
        assert!(tree_feature("dark_oak_sapling", false, &mut rng, false).is_none());
        let _ = item_id("stick");
    }

    #[test]
    fn two_by_two_detection_finds_the_corner() {
        let mut m = std::collections::HashMap::new();
        for (x, z) in [(10, 10), (11, 10), (10, 11), (11, 11)] {
            m.insert((x, 64, z), id("spruce_sapling"));
        }
        let get = |p: Pos| m.get(&p).copied().unwrap_or(0);
        assert_eq!(find_two_by_two(&get, (11, 64, 11)), Some((-1, -1)));
        assert_eq!(find_two_by_two(&get, (10, 64, 10)), Some((0, 0)));
        m.remove(&(11, 64, 11));
        let get = |p: Pos| m.get(&p).copied().unwrap_or(0);
        assert_eq!(find_two_by_two(&get, (10, 64, 10)), None);
    }

    #[test]
    fn oak_sapling_grows_into_an_oak_on_the_live_world() {
        let dir = std::env::temp_dir().join(format!("tsr-tree-{}", rand::random::<u64>()));
        let world = World::open(crate::config::WorldConfig { path: dir.clone(), ..Default::default() })
            .expect("open world");
        // Find flat ground: put our own grass platform high above the terrain.
        let dim = Dimension::Overworld;
        let y = 200;
        for x in 90..=110 {
            for z in 90..=110 {
                world.set_block_sync_in(dim, x, y, z, id("grass_block")).unwrap();
                for yy in (y + 1)..(y + 30) {
                    world.set_block_sync_in(dim, x, yy, z, 0).unwrap();
                }
            }
        }
        world.set_block_sync_in(dim, 100, y + 1, 100, id("oak_sapling")).unwrap();
        let mut grown = None;
        for _ in 0..20 {
            // Retry: a feature may legitimately fail on some random rolls.
            let state = id("oak_sapling");
            if let Some(c) = grow_at(&world, dim, (100, y + 1, 100), state, SpawnProtection::default()) {
                grown = Some(c);
                break;
            }
        }
        let changes = grown.expect("tree grew");
        let mut names: Vec<&str> = changes.iter().map(|c| crate::farming::nm(c.3)).collect(); names.sort(); names.dedup(); eprintln!("changes {} {:?}", changes.len(), names);
        assert!(changes.iter().any(|c| crate::farming::nm(c.3).ends_with("_log")));
        assert!(changes.iter().any(|c| crate::farming::nm(c.3) == "oak_leaves"));
        assert!(crate::farming::nm(world.block_state_sync_in(dim, 100, y + 1, 100).unwrap()).ends_with("_log"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
