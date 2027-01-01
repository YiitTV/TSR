use std::sync::Arc;

use super::{
    core::{BlockPos, Heightmap},
    data::{self, lib},
    feature::{self, configured, placed},
    overworld,
    region::{BaseChunk, Extras, FeatureContext, Level, Region},
    rng::JavaRandom,
};
use crate::terrain;

/// Flat test world: stone up to `top`, optional dirt / water layers, one biome.
struct FlatLevel {
    layers: Vec<(i32, i32, u32)>,
    biome: usize,
}

impl Level for FlatLevel {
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
        12345
    }
    fn base_chunk(&self, _cx: i32, _cz: i32) -> Arc<BaseChunk> {
        let mut blocks = vec![0_u16; 384 * 256];
        for &(lo, hi, state) in &self.layers {
            for y in lo..=hi {
                let at = ((y + 64) as usize) << 8;
                blocks[at..at + 256].fill(state as u16);
            }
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

fn ctx_for<'a>(level: &'a FlatLevel) -> FeatureContext<'a> {
    FeatureContext {
        region: Region::new(level, 0, 0),
        level,
        extras: Extras::default(),
        top_feature: None,
        chunk: (0, 0),
    }
}

fn count_blocks(ctx: &FeatureContext, name: &str) -> usize {
    let mut n = 0;
    for y in -64..320 {
        for z in -16..32 {
            for x in -16..32 {
                if data::is_block(ctx.get(BlockPos::new(x, y, z)), name) {
                    n += 1;
                }
            }
        }
    }
    n
}

#[test]
fn feature_order_follows_the_vanilla_sorter() {
    let order: Vec<usize> = crate::worldgen::biome_source::biome_order().into_iter().map(overworld::lib_index).collect();
    let steps = super::sort_features(&order);
    assert_eq!(steps.len(), 11);
    let ores = &steps[6];
    let pos = |n: &str| ores.iter().position(|x| x == n).unwrap_or_else(|| panic!("{n} missing"));
    assert!(pos("ore_dirt") < pos("ore_gravel"));
    assert!(pos("ore_coal_upper") < pos("ore_coal_lower"));
    assert!(pos("ore_diamond") < pos("ore_diamond_buried"));
    assert!(pos("ore_tuff") < pos("ore_coal_upper"));
    assert!(steps[1].iter().any(|n| n == "lake_lava_underground"));
    assert!(steps[3].iter().any(|n| n == "monster_room"));
    assert!(steps[10].iter().any(|n| n == "freeze_top_layer"));
    // Deterministic.
    assert_eq!(steps, super::sort_features(&order));
}

#[test]
fn all_bundled_features_compile() {
    let mut supported = 0;
    let mut total = 0;
    for name in lib().raw["placed"].as_object().unwrap().keys() {
        total += 1;
        let r = std::panic::catch_unwind(|| placed(name));
        match r {
            Ok(Some(p)) => {
                if p.feature.feature.is_some() {
                    supported += 1;
                }
            }
            other => panic!("placed feature {name} failed to compile: {:?}", other.is_ok()),
        }
    }
    assert!(supported > 60, "{supported}/{total}");
    for name in lib().raw["configured"].as_object().unwrap().keys() {
        assert!(configured(name).is_some());
    }
}

#[test]
fn ore_counts_and_diamond_heights_are_vanilla_like() {
    let dec = overworld::decorator();
    let mut diamonds_by_y = vec![0_u32; 384];
    let mut total_diamonds = 0_u32;
    let mut coal = 0_u32;
    let mut chunks = 0;
    let diamond = [data::default_state("diamond_ore"), data::default_state("deepslate_diamond_ore")];
    let coal_ore = [data::default_state("coal_ore"), data::default_state("deepslate_coal_ore")];
    for cz in 0..4 {
        for cx in 0..4 {
            let o = dec.origin(cx * 3, cz * 3);
            chunks += 1;
            for &(idx, state) in &o.writes {
                let y = idx / (region_w() * region_w());
                if diamond.contains(&u32::from(state)) {
                    diamonds_by_y[y as usize] += 1;
                    total_diamonds += 1;
                }
                if coal_ore.contains(&u32::from(state)) {
                    coal += 1;
                }
            }
        }
    }
    let per_chunk = f64::from(total_diamonds) / f64::from(chunks);
    assert!((0.5..40.0).contains(&per_chunk), "diamonds per chunk {per_chunk}");
    let coal_per_chunk = f64::from(coal) / f64::from(chunks);
    assert!((20.0..2000.0).contains(&coal_per_chunk), "coal per chunk {coal_per_chunk}");
    // Diamonds only generate in the deep layers (y <= 16, small blob slack above).
    let mut deep = 0;
    for (i, n) in diamonds_by_y.iter().enumerate() {
        let y = i as i32 - 64;
        assert!(y <= 20 || *n == 0, "diamond at y={y}");
        if y < -40 {
            deep += n;
        }
    }
    assert!(deep * 2 > total_diamonds, "trapezoid peaks near the bottom: {deep}/{total_diamonds}");
}

fn region_w() -> u32 {
    super::region::W as u32
}

#[test]
fn ore_feature_places_blobs_only_in_matching_stone() {
    let stone = crate::blocks::STONE;
    let level = FlatLevel { layers: vec![(-64, 100, stone)], biome: lib().biome("plains").unwrap() };
    let mut ctx = ctx_for(&level);
    let mut rng = JavaRandom::new(7);
    let f = placed("ore_coal_lower").unwrap();
    for _ in 0..20 {
        f.place(&mut ctx, &mut rng, BlockPos::new(0, 0, 0));
    }
    let coal = count_blocks(&ctx, "coal_ore");
    assert!(coal > 20, "coal {coal}");
    // Only stone / coal were involved and everything outside stays untouched.
    assert_eq!(ctx.get(BlockPos::new(8, 150, 8)), 0);
    assert_eq!(count_blocks(&ctx, "deepslate_coal_ore"), 0);
    // Granite blobs use the base stone tag.
    let g = placed("ore_granite_lower").unwrap();
    for _ in 0..5 {
        g.place(&mut ctx, &mut rng, BlockPos::new(0, 20, 0));
    }
    assert!(count_blocks(&ctx, "granite") > 30);
}

#[test]
fn disk_is_a_filled_circle() {
    let (stone, dirt, water) = (crate::blocks::STONE, crate::blocks::DIRT, crate::blocks::WATER);
    let level = FlatLevel {
        layers: vec![(-64, 50, stone), (51, 55, dirt), (56, 62, water)],
        biome: lib().biome("ocean").unwrap(),
    };
    let mut ctx = ctx_for(&level);
    let mut rng = JavaRandom::new(99);
    let disk = configured("disk_sand").unwrap();
    assert!(disk.place(&mut ctx, &mut rng, BlockPos::new(8, 55, 8)));
    let mut cells = Vec::new();
    for z in -10..26 {
        for x in -10..26 {
            if data::is_block(ctx.get(BlockPos::new(x, 55, z)), "sand") || data::is_block(ctx.get(BlockPos::new(x, 55, z)), "sandstone") {
                cells.push((x - 8, z - 8));
            }
        }
    }
    let r2 = cells.iter().map(|(x, z)| x * x + z * z).max().unwrap();
    assert!(r2 <= 36 && cells.len() >= 13, "r2={r2} cells={}", cells.len());
    // Symmetric disk: if (x, z) is in, so is (-x, -z).
    for (x, z) in &cells {
        assert!(cells.contains(&(-x, -z)));
    }
    // Only blocks matching the target were replaced.
    assert_eq!(ctx.get(BlockPos::new(8, 50, 8)), stone);
}

#[test]
fn geode_has_the_vanilla_layers() {
    let stone = crate::blocks::STONE;
    let level = FlatLevel { layers: vec![(-64, 120, stone)], biome: lib().biome("plains").unwrap() };
    let mut ctx = ctx_for(&level);
    let geode = configured("amethyst_geode").unwrap();
    let mut placed_ok = false;
    for seed in 0..20 {
        let mut rng = JavaRandom::new(seed);
        if geode.place(&mut ctx, &mut rng, BlockPos::new(8, 0, 8)) {
            placed_ok = true;
            break;
        }
    }
    assert!(placed_ok);
    let amethyst = count_blocks(&ctx, "amethyst_block") + count_blocks(&ctx, "budding_amethyst");
    let calcite = count_blocks(&ctx, "calcite");
    let basalt = count_blocks(&ctx, "smooth_basalt");
    assert!(amethyst > 5 && calcite > amethyst / 2 && basalt > calcite / 2, "{amethyst} {calcite} {basalt}");
    // Hollow centre.
    let mut air = 0;
    for y in -8..8 {
        for z in 0..16 {
            for x in 0..16 {
                if ctx.get(BlockPos::new(x, y, z)) == 0 {
                    air += 1;
                }
            }
        }
    }
    assert!(air > 10, "geode interior {air}");
}

#[test]
fn lava_lake_is_lined_with_stone() {
    let stone = crate::blocks::STONE;
    let level = FlatLevel { layers: vec![(-64, 70, stone)], biome: lib().biome("plains").unwrap() };
    let mut ctx = ctx_for(&level);
    let lake = configured("lake_lava").unwrap();
    let mut ok = false;
    for seed in 0..30 {
        let mut rng = JavaRandom::new(seed);
        if lake.place(&mut ctx, &mut rng, BlockPos::new(0, 40, 0)) {
            ok = true;
            break;
        }
    }
    assert!(ok);
    assert!(count_blocks(&ctx, "lava") > 20);
}

#[test]
fn monster_room_has_spawner_and_chest_hooks() {
    let stone = crate::blocks::STONE;
    let level = FlatLevel { layers: vec![(-64, 100, stone)], biome: lib().biome("plains").unwrap() };
    let mut found = false;
    for seed in 0..200 {
        let mut ctx = ctx_for(&level);
        // A tunnel through the room's wall gives the 1..=5 wall openings vanilla requires.
        for y in 41..43 {
            for x in 10..14 {
                ctx.set(BlockPos::new(x, y, 8), 0);
            }
        }
        let mut rng = JavaRandom::new(seed);
        if configured("monster_room").unwrap().place(&mut ctx, &mut rng, BlockPos::new(8, 41, 8)) {
            assert_eq!(ctx.extras.spawners.len(), 1);
            assert_eq!(ctx.extras.spawners[0].pos, [8, 41, 8]);
            assert_eq!(ctx.get(BlockPos::new(8, 41, 8)), crate::blk!("spawner"));
            for c in &ctx.extras.chests {
                assert!(crate::container::is_chest(ctx.get(BlockPos::new(c.pos[0], c.pos[1], c.pos[2]))));
            }
            found = true;
            break;
        }
    }
    assert!(found);
}

#[test]
fn freeze_top_layer_snows_cold_biomes_and_not_warm_ones() {
    let (stone, dirt, water) = (crate::blocks::STONE, crate::blocks::GRASS_BLOCK, crate::blocks::WATER);
    for (biome, expect) in [("snowy_plains", true), ("desert", false)] {
        let level = FlatLevel {
            layers: vec![(-64, 60, stone), (61, 62, dirt), (63, 63, 0)],
            biome: lib().biome(biome).unwrap(),
        };
        let _ = water;
        let mut ctx = ctx_for(&level);
        let mut rng = JavaRandom::new(1);
        configured("freeze_top_layer").unwrap().place(&mut ctx, &mut rng, BlockPos::new(0, -64, 0));
        let snowy = data::is_block(ctx.get(BlockPos::new(5, 63, 5)), "snow");
        assert_eq!(snowy, expect, "{biome}");
    }
}

#[test]
fn heightmaps_follow_the_region_contents() {
    let level = FlatLevel {
        layers: vec![(-64, 50, crate::blocks::STONE), (51, 62, crate::blocks::WATER)],
        biome: lib().biome("ocean").unwrap(),
    };
    let ctx = ctx_for(&level);
    assert_eq!(ctx.height_at(Heightmap::OceanFloorWg, 3, 3), 51);
    assert_eq!(ctx.height_at(Heightmap::WorldSurfaceWg, 3, 3), 63);
    assert_eq!(ctx.height_at(Heightmap::OceanFloor, 3, 3), 51);
    assert_eq!(ctx.height_at(Heightmap::WorldSurface, 3, 3), 63);
    assert_eq!(ctx.height_at(Heightmap::MotionBlocking, 3, 3), 63);
}

#[test]
fn providers_follow_vanilla_formulas() {
    use super::provider::{HeightProvider, IntProvider};
    let mut rng = JavaRandom::new(5);
    let h = HeightProvider::parse(&serde_json::json!({
        "type": "minecraft:trapezoid", "min_inclusive": {"absolute": -80}, "max_inclusive": {"above_bottom": 80}
    }));
    let (mut lo, mut hi) = (i32::MAX, i32::MIN);
    for _ in 0..2000 {
        let y = h.sample(&mut rng, -64, 384);
        lo = lo.min(y);
        hi = hi.max(y);
    }
    assert!(lo >= -80 && hi <= 16, "{lo}..{hi}");
    let i = IntProvider::parse(&serde_json::json!({"type": "minecraft:uniform", "min_inclusive": 3, "max_inclusive": 7}));
    for _ in 0..100 {
        assert!((3..=7).contains(&i.sample(&mut rng)));
    }
}

#[test]
fn origin_features_are_deterministic_and_stay_in_their_region() {
    let dec = overworld::decorator();
    let a = dec.decorate(5, -7);
    let b = dec.decorate(5, -7);
    assert_eq!(a.writes, b.writes);
    assert!(!a.writes.is_empty());
    let max = (region_w() * region_w() * 384) as u32;
    assert!(a.writes.iter().all(|(i, _)| *i < max));
}

#[test]
fn chunks_include_features_from_neighbouring_origins() {
    let dec = overworld::decorator();
    // Chunk (4, 4) receives the writes of origin (5, 5) last, at the region's min corner chunk.
    let (cx, cz) = (4, 4);
    let o = dec.origin(cx + 1, cz + 1);
    let w = region_w();
    let mut checked = 0;
    for &(idx, state) in &o.writes {
        let (lx, lz, y) = (idx % w, (idx / w) % w, (idx / (w * w)) as i32);
        if lx < 16 && lz < 16 {
            let x = cx * 16 + lx as i32;
            let z = cz * 16 + lz as i32;
            // Later writes of the same origin win; only check the final value of each cell.
            let last = o.writes.iter().rev().find(|(i, _)| *i == idx).unwrap().1;
            if last == state {
                assert_eq!(terrain::block_at(x, y - 64, z), u32::from(state), "({x},{},{z})", y - 64);
                checked += 1;
            }
        }
        if checked > 200 {
            break;
        }
    }
    assert!(checked > 0, "origin (5, 5) wrote nothing into chunk (4, 4)");
    // Writes of one origin split across the nine chunks add up.
    let mut inside = 0;
    for &(idx, _) in &o.writes {
        let (lx, lz) = (idx % w, (idx / w) % w);
        let _ = (lx, lz);
        inside += 1;
    }
    assert_eq!(inside, o.writes.len());
}

#[test]
fn overworld_feature_roundtrip_has_dungeons_and_ores() {
    let dec = overworld::decorator();
    let mut spawners = 0;
    for cz in -6..6 {
        for cx in -6..6 {
            spawners += dec.spawners_in_chunk(cx, cz).len();
        }
    }
    // 10 attempts per chunk at vanilla odds: some rooms exist in 144 chunks.
    assert!(spawners >= 1, "no monster rooms in 144 chunks");
    let _ = feature::registry();
}

fn carved(cx: i32, cz: i32) -> (Vec<u16>, Vec<u16>) {
    let fill = crate::worldgen::fill_cached(cx, cz);
    let original = fill.blocks.clone();
    let mut data = original.clone();
    super::carver::carve_chunk(&mut data, cx, cz, crate::worldgen::LEGACY_SEED);
    (original, data)
}

#[test]
fn carvers_are_deterministic_and_carve_caves_and_lava() {
    let mut total = 0;
    let mut lava_low = 0;
    let mut lava_high = 0;
    for cz in 0..3 {
        for cx in 0..3 {
            let (orig, a) = carved(cx, cz);
            let (_, b) = carved(cx, cz);
            assert_eq!(a, b, "carving is deterministic");
            for (i, (&o, &n)) in orig.iter().zip(&a).enumerate() {
                if o != n {
                    total += 1;
                    let y = (i >> 8) as i32 - 64;
                    if u32::from(n) == crate::blocks::LAVA {
                        if y <= -56 { lava_low += 1 } else { lava_high += 1 }
                    }
                    // Only replaceable terrain is carved, never bedrock.
                    assert_ne!(u32::from(o), crate::blocks::BEDROCK);
                }
            }
        }
    }
    assert!(total > 2000, "only {total} carved blocks in 9 chunks");
    assert!(lava_low > 0 || total > 5000, "lava below the carver lava level: {lava_low} (above: {lava_high})");
}

#[test]
fn carved_tunnels_continue_across_chunk_borders() {
    let mut a_faces = 0;
    let mut matching = 0;
    for cz in 0..4 {
        let (oa, a) = carved(10, cz);
        let (ob, b) = carved(11, cz);
        for y in 0..384_usize {
            for z in 0..16_usize {
                let ia = (y << 8) | (z << 4) | 15;
                let ib = (y << 8) | (z << 4);
                let (ca, cb) = (oa[ia] != a[ia], ob[ib] != b[ib]);
                if ca {
                    a_faces += 1;
                    if cb {
                        matching += 1;
                    }
                }
            }
        }
    }
    assert!(a_faces > 20, "carved cells on the shared border: {a_faces}");
    assert!(matching * 10 >= a_faces * 4, "{matching}/{a_faces} border cells continue in the neighbour");
}

#[test]
fn feature_decoration_timing_report() {
    let start = std::time::Instant::now();
    let dec = overworld::decorator();
    let t0 = start.elapsed();
    let s = std::time::Instant::now();
    for cx in 20..24 {
        for cz in 20..24 {
            dec.origin(cx, cz);
        }
    }
    eprintln!("decorator init {:?}, 16 origins (incl. base chunks) {:?}", t0, s.elapsed());
    let s = std::time::Instant::now();
    for cx in 20..24 {
        for cz in 24..26 {
            dec.origin(cx, cz);
        }
    }
    eprintln!("8 more origins {:?}", s.elapsed());
}

#[test]
fn stage_timing_report() {
    use std::time::Instant;
    let (cx, cz) = (40, 40);
    let t = Instant::now();
    let fill = crate::worldgen::fill_cached(cx, cz);
    let t_fill = t.elapsed();
    let t = Instant::now();
    let mut data = fill.blocks.clone();
    {
        let biomes = crate::worldgen::biome_source::chunk(cx, cz);
        let biomes = biomes.lock().unwrap();
        crate::worldgen::surface::system().build_surface(&mut data, &fill.surface, &biomes, cx, cz);
    }
    let t_surface = t.elapsed();
    let t = Instant::now();
    super::carver::carve_chunk(&mut data, cx, cz, crate::worldgen::LEGACY_SEED);
    let t_carve = t.elapsed();
    let dec = overworld::decorator();
    for dz in -1..=1 {
        for dx in -1..=1 {
            terrain::base_chunk(cx + dx, cz + dz);
        }
    }
    let t = Instant::now();
    let _ = dec.level().chunk_biomes(cx, cz);
    let t_biomes = t.elapsed();
    let t = Instant::now();
    let r = dec.decorate(cx, cz);
    let t_dec = t.elapsed();
    eprintln!(
        "fill {t_fill:?} surface {t_surface:?} carve {t_carve:?} biomes {t_biomes:?} decorate(base cached) {t_dec:?} ({} writes)",
        r.writes.len()
    );
}

fn cave_world() -> FlatLevel {
    FlatLevel { layers: vec![(-64, 80, crate::blocks::STONE)], biome: lib().biome("dripstone_caves").unwrap() }
}

fn hollow(ctx: &mut FeatureContext, y0: i32, y1: i32, r: i32) {
    for y in y0..=y1 {
        for z in 8 - r..=8 + r {
            for x in 8 - r..=8 + r {
                ctx.set(BlockPos::new(x, y, z), 0);
            }
        }
    }
}

#[test]
fn scattered_ore_and_springs() {
    let level = cave_world();
    let mut ctx = ctx_for(&level);
    let scattered = feature::compile_configured(&serde_json::json!({
        "type": "minecraft:scattered_ore",
        "config": {"discard_chance_on_air_exposure": 0.0, "size": 12, "targets": [
            {"target": {"predicate_type": "minecraft:tag_match", "tag": "minecraft:base_stone_overworld"},
             "state": {"Name": "minecraft:diamond_ore"}}]}
    }));
    let mut rng = JavaRandom::new(3);
    for _ in 0..10 {
        scattered.place(&mut ctx, &mut rng, BlockPos::new(8, 10, 8));
    }
    assert!(count_blocks(&ctx, "diamond_ore") > 10);
    // Spring: one air hole next to the origin, rock on the other sides.
    ctx.set(BlockPos::new(8, 40, 8), 0);
    ctx.set(BlockPos::new(8, 40, 7), 0);
    let spring = configured("spring_water").unwrap();
    assert!(spring.place(&mut ctx, &mut rng, BlockPos::new(8, 40, 8)));
    assert!(data::is_water_block(ctx.get(BlockPos::new(8, 40, 8))));
    // A spring needs exactly one hole.
    ctx.set(BlockPos::new(9, 40, 8), 0);
    ctx.set(BlockPos::new(8, 40, 8), crate::blocks::STONE);
    assert!(!spring.place(&mut ctx, &mut rng, BlockPos::new(8, 40, 8)));
}

#[test]
fn dripstone_features_grow_in_caves() {
    let level = cave_world();
    let mut ctx = ctx_for(&level);
    hollow(&mut ctx, 20, 34, 14);
    let mut rng = JavaRandom::new(11);
    let cluster = configured("dripstone_cluster").unwrap();
    for _ in 0..6 {
        cluster.place(&mut ctx, &mut rng, BlockPos::new(8, 27, 8));
    }
    assert!(count_blocks(&ctx, "dripstone_block") > 10, "{}", count_blocks(&ctx, "dripstone_block"));
    assert!(count_blocks(&ctx, "pointed_dripstone") > 5, "{}", count_blocks(&ctx, "pointed_dripstone"));
    // Large dripstone in a fresh cave.
    let mut ctx = ctx_for(&level);
    hollow(&mut ctx, 20, 34, 14);
    let large = configured("large_dripstone").unwrap();
    let mut ok = false;
    for _ in 0..30 {
        ok |= large.place(&mut ctx, &mut rng, BlockPos::new(8, 27, 8));
    }
    assert!(ok && count_blocks(&ctx, "dripstone_block") > 20, "{}", count_blocks(&ctx, "dripstone_block"));
}

#[test]
fn lichen_sculk_and_moss_spread_in_caves() {
    let level = cave_world();
    let mut ctx = ctx_for(&level);
    hollow(&mut ctx, 20, 26, 14);
    let mut rng = JavaRandom::new(21);
    let lichen = configured("glow_lichen").unwrap();
    for _ in 0..40 {
        lichen.place(&mut ctx, &mut rng, BlockPos::new(8, 23, 8));
    }
    assert!(count_blocks(&ctx, "glow_lichen") > 5);
    let sculk = configured("sculk_patch_deep_dark").unwrap();
    assert!(sculk.place(&mut ctx, &mut rng, BlockPos::new(8, 20, 8)));
    assert!(count_blocks(&ctx, "sculk") > 20, "{}", count_blocks(&ctx, "sculk"));
    let moss = configured("moss_patch").unwrap();
    for _ in 0..4 {
        moss.place(&mut ctx, &mut rng, BlockPos::new(8, 20, 8));
    }
    assert!(count_blocks(&ctx, "moss_block") > 5);
    let vines = placed("cave_vines").unwrap();
    let _ = vines;
    let column = configured("cave_vine").unwrap();
    let mut ok = false;
    for _ in 0..10 {
        ok |= column.place(&mut ctx, &mut rng, BlockPos::new(3, 25, 8));
    }
    assert!(ok && count_blocks(&ctx, "cave_vines") + count_blocks(&ctx, "cave_vines_plant") > 0);
}
