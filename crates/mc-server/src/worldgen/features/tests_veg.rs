//! Tests of the vanilla tree and vegetation features.

use std::sync::Arc;

use super::{
    Decorator,
    core::BlockPos,
    data::{self, lib},
    extra,
    feature::{configured, placed},
    region::{BaseChunk, Extras, FeatureContext, Level, Region},
    rng::JavaRandom,
};

/// Flat world: stone, dirt, grass block on top (top grass at y = 63, ground level 64).
struct Flat {
    biome: usize,
    water_to: Option<i32>,
}

impl Level for Flat {
    fn min_y(&self) -> i32 {
        -64
    }
    fn height(&self) -> i32 {
        384
    }
    fn sea_level(&self) -> i32 {
        63
    }
    fn seed(&self) -> i64 {
        4242
    }
    fn base_chunk(&self, _: i32, _: i32) -> Arc<BaseChunk> {
        let mut blocks = vec![0_u16; 384 * 256];
        let mut fill = |lo: i32, hi: i32, s: u32| {
            for y in lo..=hi {
                let at = ((y + 64) as usize) << 8;
                blocks[at..at + 256].fill(s as u16);
            }
        };
        fill(-64, 60, crate::blocks::STONE);
        fill(61, 62, crate::blocks::DIRT);
        fill(63, 63, data::default_state("grass_block"));
        if let Some(w) = self.water_to {
            fill(64, w, crate::blocks::WATER);
        }
        Arc::new(BaseChunk::from_full(blocks))
    }
    fn biome_at(&self, _: i32, _: i32, _: i32) -> usize {
        self.biome
    }
    fn chunk_biomes(&self, _: i32, _: i32) -> Vec<usize> {
        vec![self.biome]
    }
}

fn ctx_for(level: &Flat) -> FeatureContext<'_> {
    FeatureContext { region: Region::new(level, 0, 0), level, extras: Extras::default(), top_feature: None, chunk: (0, 0) }
}

fn block(ctx: &FeatureContext, x: i32, y: i32, z: i32) -> u32 {
    ctx.get(BlockPos::new(x, y, z))
}

fn count(ctx: &FeatureContext, name: &str) -> usize {
    let mut n = 0;
    for y in -64..200 {
        for z in -16..32 {
            for x in -16..32 {
                if data::is_block(block(ctx, x, y, z), name) {
                    n += 1;
                }
            }
        }
    }
    n
}

fn place_tree(name: &str, seed: i64) -> Option<(FeatureContext<'static>, bool)> {
    let level: &'static Flat = Box::leak(Box::new(Flat { biome: lib().biome("forest").unwrap(), water_to: None }));
    let mut ctx = ctx_for(level);
    let mut rng = JavaRandom::new(seed);
    let ok = configured(name)?.place(&mut ctx, &mut rng, BlockPos::new(8, 64, 8));
    Some((ctx, ok))
}

/// Every leaf has `distance` 1..=6 and `persistent=false`; leaves touching a log have distance 1.
fn check_leaves(ctx: &FeatureContext, name: &str) -> usize {
    let mut leaves = 0;
    for y in 60..140 {
        for z in -16..32 {
            for x in -16..32 {
                let s = block(ctx, x, y, z);
                if !data::is_leaves(s) {
                    continue;
                }
                leaves += 1;
                let d: i32 = data::prop_value(s, "distance").unwrap().parse().unwrap();
                if d == 7 && name == "azalea_tree" {
                    continue; // scattered random-spread leaves may be unconnected (as in vanilla)
                }
                assert!((1..=6).contains(&d), "{name}: leaf at ({x},{y},{z}) distance {d}");
                assert_eq!(data::prop_value(s, "persistent"), Some("false"), "{name}");
                let next_to_log = crate::worldgen::features::core::Direction::ALL.iter().any(|dir| {
                    let (dx, dy, dz) = dir.step();
                    let n = block(ctx, x + dx, y + dy, z + dz);
                    data::flags(n) & data::F_LOG != 0
                });
                if next_to_log {
                    assert_eq!(d, 1, "{name}: leaf next to a log has distance 1");
                }
            }
        }
    }
    leaves
}

#[test]
fn every_tree_type_generates_a_valid_tree() {
    let trees = [
        ("oak", "oak_log", 4, 20),
        ("birch", "birch_log", 5, 20),
        ("spruce", "spruce_log", 5, 25),
        ("pine", "spruce_log", 6, 8),
        ("jungle_tree", "jungle_log", 4, 20),
        ("acacia", "acacia_log", 5, 8),
        ("dark_oak", "dark_oak_log", 6, 40),
        ("fancy_oak", "oak_log", 3, 40),
        ("mega_jungle_tree", "jungle_log", 40, 60),
        ("mega_pine", "spruce_log", 30, 60),
        ("mega_spruce", "spruce_log", 30, 60),
        ("cherry", "cherry_log", 6, 40),
        ("swamp_oak", "oak_log", 4, 20),
        ("azalea_tree", "oak_log", 4, 10),
    ];
    for (name, log, min_logs, min_leaves) in trees {
        let mut best = 0;
        let mut worked = 0;
        for seed in 0..12 {
            let Some((ctx, ok)) = place_tree(name, seed) else { panic!("{name} not found") };
            assert!(ok, "{name} seed {seed} failed to place on open flat ground");
            worked += 1;
            let logs = count(&ctx, log);
            assert!(logs >= min_logs, "{name}: {logs} logs");
            let leaves = check_leaves(&ctx, name);
            assert!(leaves >= min_leaves, "{name}: {leaves} leaves");
            best = best.max(logs);
        }
        assert!(worked > 0 && best > 0, "{name}");
    }
}

#[test]
fn oak_has_vanilla_proportions() {
    // Plain oak: trunk 4..=6 tall, blob canopy of radius 2 (5x5) around the top.
    for seed in 0..20 {
        let (ctx, ok) = place_tree("oak", seed).unwrap();
        assert!(ok);
        let mut top = 0;
        for y in 64..80 {
            if data::is_block(block(&ctx, 8, y, 8), "oak_log") {
                top = y;
            }
        }
        let height = top - 63;
        assert!((4..=6).contains(&height), "trunk height {height}");
        // Canopy lowest layer 2 below the trunk top.. widest rows are 5x5.
        assert!(data::is_leaves(block(&ctx, 10, top - 1, 8)) || data::is_leaves(block(&ctx, 10, top - 1, 7)));
        assert!(!data::is_leaves(block(&ctx, 8 + 4, top, 8)));
        assert!(data::is_block(block(&ctx, 8, 63, 8), "grass_block") || data::is_block(block(&ctx, 8, 63, 8), "dirt"));
    }
}

#[test]
fn trees_do_not_grow_into_stone() {
    let level = Flat { biome: lib().biome("forest").unwrap(), water_to: None };
    let mut ctx = ctx_for(&level);
    // A ceiling just above the ground: the tree cannot fit.
    for z in 0..16 {
        for x in 0..16 {
            ctx.set(BlockPos::new(x, 67, z), crate::blocks::STONE);
        }
    }
    let mut rng = JavaRandom::new(1);
    let ok = configured("oak").unwrap().place(&mut ctx, &mut rng, BlockPos::new(8, 64, 8));
    assert!(!ok, "no room for the tree");
    assert_eq!(count(&ctx, "oak_log"), 0);
}

fn run_decorator(biome: &str, _chunks: i32) -> (Decorator, usize) {
    let b = lib().biome(biome).unwrap();
    (Decorator::new(Box::new(Flat { biome: b, water_to: None }), &[b], extra::default_filter), b)
}

#[test]
fn forest_tree_density_is_vanilla_like() {
    let (dec, _) = run_decorator("forest", 0);
    let mut trees = 0;
    let n = 12;
    for cz in 0..n {
        let o = dec.origin(cz * 3, 5);
        let w = super::region::W as u32;
        for &(idx, state) in &o.writes {
            let (lx, lz, y) = (idx % w, (idx / w) % w, (idx / (w * w)) as i32 - 64);
            let in_origin = (16..32).contains(&lx) && (16..32).contains(&lz);
            if in_origin && y == 64 && data::flags(u32::from(state)) & data::F_LOG != 0 {
                trees += 1;
            }
        }
    }
    let per_chunk = f64::from(trees) / f64::from(n);
    assert!((4.0..22.0).contains(&per_chunk), "forest trees per chunk {per_chunk}");
}

#[test]
fn plains_have_grass_flowers_and_complete_double_plants() {
    let (dec, _) = run_decorator("plains", 0);
    let (mut grass, mut flowers, mut lower, mut upper) = (0, 0, 0, 0);
    let flower_names = ["dandelion", "poppy", "azure_bluet", "oxeye_daisy", "cornflower", "red_tulip", "orange_tulip", "white_tulip", "pink_tulip"];
    let mut kinds = std::collections::HashSet::new();
    for cz in 0..12 {
        let o = dec.origin(cz * 3, 9);
        for &(_, st) in &o.writes {
            let st = u32::from(st);
            let n = data::name_of(st);
            if n == "short_grass" {
                grass += 1;
            }
            if flower_names.contains(&n) {
                flowers += 1;
                kinds.insert(n);
            }
            if matches!(n, "tall_grass" | "sunflower" | "lilac" | "rose_bush" | "peony" | "large_fern") {
                match data::prop_value(st, "half") {
                    Some("lower") => lower += 1,
                    Some("upper") => upper += 1,
                    _ => {}
                }
            }
        }
    }
    assert!(grass > 200, "grass {grass}");
    assert!(flowers > 0, "flowers {flowers}");
    assert!(lower > 0 && lower == upper, "double plants lower {lower} upper {upper}");
}

#[test]
fn flower_noise_providers_form_patches() {
    // Flower forest: noise provider picks one flower type per area, so a patch is mostly uniform.
    let level = Flat { biome: lib().biome("flower_forest").unwrap(), water_to: None };
    let mut ctx = ctx_for(&level);
    let mut rng = JavaRandom::new(5);
    let f = configured("flower_flower_forest").unwrap();
    for _ in 0..6 {
        f.place(&mut ctx, &mut rng, BlockPos::new(8, 64, 8));
    }
    let mut kinds = std::collections::HashMap::new();
    for z in -16..32 {
        for x in -16..32 {
            let s = block(&ctx, x, 64, z);
            if data::flags(s) & data::F_AIR == 0 {
                *kinds.entry(data::name_of(s)).or_insert(0) += 1;
            }
        }
    }
    let total: i32 = kinds.values().sum();
    let max = *kinds.values().max().unwrap_or(&0);
    assert!(total > 50, "{total}");
    assert!(f64::from(max) / f64::from(total) > 0.3, "dominant flower share {max}/{total}: {kinds:?}");
}

#[test]
fn desert_and_ocean_vegetation() {
    let level = Flat { biome: lib().biome("desert").unwrap(), water_to: None };
    let mut ctx = ctx_for(&level);
    for z in 0..16 {
        for x in 0..16 {
            ctx.set(BlockPos::new(x, 63, z), data::default_state("sand"));
        }
    }
    let mut rng = JavaRandom::new(3);
    let cactus = placed("patch_cactus_desert").unwrap();
    for _ in 0..40 {
        cactus.place(&mut ctx, &mut rng, BlockPos::new(0, 0, 0));
    }
    assert!(count(&ctx, "cactus") > 0);
    // Underwater: seagrass and kelp on a sea floor 5 deep.
    let sea = Flat { biome: lib().biome("ocean").unwrap(), water_to: Some(68) };
    let mut ctx = ctx_for(&sea);
    let mut rng = JavaRandom::new(8);
    let seagrass = placed("seagrass_normal").unwrap();
    let kelp = configured("kelp").unwrap();
    for _ in 0..30 {
        seagrass.place(&mut ctx, &mut rng, BlockPos::new(0, 0, 0));
        kelp.place(&mut ctx, &mut rng, BlockPos::new(8, 64, 8));
    }
    assert!(count(&ctx, "seagrass") + count(&ctx, "tall_seagrass") > 0);
    assert!(count(&ctx, "kelp") > 0);
}

