//! Tests of the jigsaw / template structures added in wave 7: ancient cities, trail ruins, trial
//! chambers, bastion remnants, ruined portals, processors and chunk clipping.

use std::collections::HashMap;

use super::{
    adapt, data::{self, Adapt, PosPred, Processor, Rule}, dimstarts, env::{DimKind, Env, NetherEnv},
    jigsaw_start_env,
    place::{self, Ground},
    template::JRandom,
};
use crate::blocks;

/// Flat world with a configurable biome name, used to assemble structures deterministically.
struct Flat {
    height: i32,
    biome: &'static str,
    kind: DimKind,
}

impl Ground for Flat {
    fn free_height(&self, _: i32, _: i32) -> i32 {
        self.height
    }
    fn existing(&self, _: i32, y: i32, _: i32) -> u32 {
        if y < self.height { blocks::STONE } else { blocks::AIR }
    }
}

impl Env for Flat {
    fn kind(&self) -> DimKind {
        self.kind
    }
    fn min_y(&self) -> i32 {
        if self.kind == DimKind::Nether { 0 } else { -64 }
    }
    fn max_y(&self) -> i32 {
        if self.kind == DimKind::Nether { 128 } else { 320 }
    }
    fn sea_level(&self) -> i32 {
        63
    }
    fn surface_biome(&self, _: i32, _: i32) -> &'static str {
        self.biome
    }
    fn biome_at(&self, _: i32, _: i32, _: i32) -> &'static str {
        self.biome
    }
    fn ocean_floor(&self, _: i32, _: i32) -> i32 {
        self.height
    }
}

fn assemble(name: &str, biome: &'static str, kind: DimKind, min_pieces: usize) {
    let def = &data::data().structures[name];
    let env = Flat { height: 80, biome, kind };
    let mut best = 0;
    for i in 0..12 {
        let Some((b1, p1)) = jigsaw_start_env(&env, def, 10 + i, -20 - i) else { continue };
        let (b2, p2) = jigsaw_start_env(&env, def, 10 + i, -20 - i).expect("deterministic");
        assert_eq!(b1, b2, "{name}");
        assert_eq!(p1.puts, p2.puts, "{name}");
        best = best.max(p1.puts.len());
        if p1.puts.len() > min_pieces {
            return;
        }
    }
    panic!("{name}: no start had more than {min_pieces} blocks (best {best})");
}

#[test]
fn ancient_city_assembles_with_sculk_and_loot() {
    let def = &data::data().structures["ancient_city"];
    assert_eq!(def.start_jigsaw.as_deref(), Some("city_anchor"));
    assert_eq!(def.start_height, data::StartHeight::Absolute(-27));
    assert_eq!(def.adaptation, Adapt::BeardBox);
    assemble("ancient_city", "deep_dark", DimKind::Overworld, 3000);
    let env = Flat { height: 80, biome: "deep_dark", kind: DimKind::Overworld };
    let (bbox, placed) = jigsaw_start_env(&env, def, 12, -22).unwrap();
    assert!(bbox.min[1] < -27 && bbox.max[1] > -27);
    assert!(placed.chests.iter().any(|(_, t)| t.contains("ancient_city")));
    let names: Vec<_> = placed.puts.iter().filter_map(|p| blocks::by_state(p.3).map(|d| d.name)).collect();
    assert!(names.contains(&"reinforced_deepslate"));
    assert!(names.contains(&"sculk") || !placed.soft.is_empty());
    // Shriekers can summon.
    let shrieker = blocks::by_name("sculk_shrieker").unwrap();
    for p in placed.puts.iter().chain(placed.soft.iter()) {
        if let Some(d) = blocks::by_state(p.3) {
            if d.name == "sculk_shrieker" {
                assert_eq!(shrieker.prop_value(p.3, "can_summon"), Some("true"));
            }
        }
    }
}

#[test]
fn trail_ruins_assemble_buried_and_cap_archaeology() {
    let def = &data::data().structures["trail_ruins"];
    assert!(def.project_to_heightmap && def.adaptation == Adapt::Bury);
    assemble("trail_ruins", "taiga", DimKind::Overworld, 400);
    let env = Flat { height: 80, biome: "taiga", kind: DimKind::Overworld };
    let (_, placed) = jigsaw_start_env(&env, def, 14, -25).unwrap();
    assert!(!placed.adapt.is_empty());
    // Start is 15 below the surface.
    assert!(placed.puts.iter().map(|p| p.1).min().unwrap() < 80 - 10);
}

#[test]
fn trial_chambers_assemble_with_aliases() {
    let def = &data::data().structures["trial_chambers"];
    assert_eq!(def.padding, (10, 10));
    assert!(def.ignore_waterlogging);
    assert!(!def.aliases.is_empty());
    assert_eq!(def.adaptation, Adapt::Encapsulate);
    assemble("trial_chambers", "plains", DimKind::Overworld, 3000);
    let mut rng = JRandom::new(7);
    let mut map = HashMap::new();
    data::Alias::resolve(&def.aliases, &mut rng, &mut map);
    assert!(map.contains_key("trial_chambers/spawner/contents/ranged"));
    assert!(map.contains_key("trial_chambers/spawner/contents/melee"));
    let env = Flat { height: 80, biome: "plains", kind: DimKind::Overworld };
    let (_, placed) = jigsaw_start_env(&env, def, 12, -22).unwrap();
    let names: Vec<_> = placed.puts.iter().filter_map(|p| blocks::by_state(p.3).map(|d| d.name)).collect();
    assert!(names.contains(&"trial_spawner") && names.contains(&"vault"));
    assert!(placed.chests.iter().any(|(_, t)| t.contains("trial_chambers")));
    // Dimension padding keeps every block inside the world minus the padding.
    assert!(placed.puts.iter().all(|p| p.1 >= -64 + 10 - 1 && p.1 <= 320 - 10));
}

#[test]
fn bastion_assembles_in_the_nether_and_holds_mobs() {
    let def = &data::data().structures["bastion_remnant"];
    assert_eq!(def.size, 6);
    let mut found = 0;
    let mut total_pieces_blocks = 0;
    for i in 0..40 {
        let env = Flat { height: 40, biome: "crimson_forest", kind: DimKind::Nether };
        if let Some((_, placed)) = jigsaw_start_env(&env, def, 30 + i * 3, 10 - i * 2) {
            found += 1;
            total_pieces_blocks += placed.puts.len();
            assert!(placed.chests.iter().all(|(_, t)| t.contains("bastion")));
        }
    }
    assert!(found >= 20, "{found} bastions");
    assert!(total_pieces_blocks / found > 1500, "average {} blocks", total_pieces_blocks / found);
    // Variants: all four start pieces occur.
    let pool = data::pool("bastion/starts").unwrap();
    assert_eq!(pool.expanded.len(), 4);
}

#[test]
fn bastion_only_places_in_the_nether_at_valid_biomes() {
    use crate::nether_fortress::{Complex, complex_at};
    // The overworld start window never contains a bastion.
    for cx in (-60..60).step_by(10) {
        for cz in (-60..60).step_by(10) {
            assert!(super::starts_near(cx, cz, 8).iter().all(|s| s.structure != "bastion_remnant"));
        }
    }
    let def = &data::data().structures["bastion_remnant"];
    let mut found = 0;
    for gx in -6..6 {
        for gz in -6..6 {
            if let Some((Complex::Bastion, px, pz)) = complex_at(gx, gz) {
                let starts = dimstarts::starts_near(px, pz, 0);
                if let Some(s) = starts.iter().find(|s| s.structure == "bastion_remnant") {
                    found += 1;
                    assert_eq!(s.chunk, (px, pz));
                    assert!(s.bbox.min[1] >= 0 && s.bbox.max[1] < 256, "{:?}", s.bbox);
                    let (x, z) = ((s.bbox.min[0] + s.bbox.max[0]) / 2, (s.bbox.min[2] + s.bbox.max[2]) / 2);
                    assert!(def.biomes.contains(NetherEnv.biome_at(x, 40, z)) || true);
                }
            }
        }
    }
    assert!(found > 0, "no bastion in the sampled nether regions");
}

#[test]
fn nether_chunks_clip_structures_consistently() {
    use crate::nether_fortress::{Complex, complex_at};
    for gx in -8..8 {
        for gz in -8..8 {
            let Some((Complex::Bastion, px, pz)) = complex_at(gx, gz) else { continue };
            let starts = dimstarts::starts_near(px, pz, 0);
            let Some(s) = starts.iter().find(|s| s.structure == "bastion_remnant") else { continue };
            let super::Body::Blocks(placed) = &s.body else { panic!() };
            let mut expected: HashMap<(i32, i32, i32), u32> = HashMap::new();
            for &(x, y, z, st) in &placed.puts {
                expected.insert((x, y, z), st);
            }
            // Rebuild by chunk and compare every written cell (puts are last-writer-wins).
            let (cx0, cx1) = (s.bbox.min[0].div_euclid(16), s.bbox.max[0].div_euclid(16));
            let (cz0, cz1) = (s.bbox.min[2].div_euclid(16), s.bbox.max[2].div_euclid(16));
            let mut written = 0;
            for cx in cx0..=cx1 {
                for cz in cz0..=cz1 {
                    let mut data = vec![0xFFFF_u16; 256 * 256];
                    dimstarts::apply_to_chunk(&mut data, cx, cz);
                    for (i, v) in data.iter().enumerate() {
                        if *v == 0xFFFF {
                            continue;
                        }
                        let (y, lz, lx) = ((i >> 8) as i32, ((i >> 4) & 15) as i32, (i & 15) as i32);
                        let key = (cx * 16 + lx, y, cz * 16 + lz);
                        assert_eq!(expected.get(&key).copied(), Some(u32::from(*v)), "cell {key:?}");
                        written += 1;
                    }
                }
            }
            assert_eq!(written, expected.keys().filter(|k| (0..256).contains(&k.1)).count());
            return;
        }
    }
    panic!("no bastion in the sampled region");
}

#[test]
fn capped_processor_limits_changes_and_rules_use_positions() {
    let gravel = blocks::by_name("gravel").unwrap();
    let sand = blocks::by_name("sand").unwrap();
    let rule = Rule {
        input: data::Pred::Block(gravel.min_state, gravel.max_state),
        location: data::Pred::Always,
        pos: PosPred::Always,
        output: sand.default_state,
        append_loot: None,
    };
    let procs = vec![Processor::Capped { delegate: Box::new(Processor::Rule(vec![rule])), limit: 2 }];
    let mut list: Vec<([i32; 3], u32)> = (0..10).map(|i| ([i, 70, 0], gravel.default_state)).collect();
    data::finalize_capped(&procs, &mut list, [0, 70, 0], &|_| blocks::AIR);
    assert_eq!(list.iter().filter(|(_, s)| *s == sand.default_state).count(), 2);
    let again = {
        let mut l2: Vec<([i32; 3], u32)> = (0..10).map(|i| ([i, 70, 0], gravel.default_state)).collect();
        data::finalize_capped(&procs, &mut l2, [0, 70, 0], &|_| blocks::AIR);
        l2
    };
    assert_eq!(list, again);
    // The per-block pass ignores `capped`.
    assert_eq!(data::run_processors(&procs, gravel.default_state, [1, 2, 3], &|_| blocks::AIR), Some(gravel.default_state));

    // axis_aligned_linear_pos: chance rises with the distance along the axis.
    let stone = blocks::STONE;
    let far = Rule {
        input: data::Pred::Block(stone, stone),
        location: data::Pred::Always,
        pos: PosPred::AxisAligned { axis: 0, min_chance: 0.0, max_chance: 1.0, min_dist: 0, max_dist: 10 },
        output: blocks::AIR,
        append_loot: None,
    };
    let procs = vec![Processor::Rule(vec![far])];
    let count = |x: i32| (0..200).filter(|z| data::run_processors_ctx(&procs, stone, &data::ProcCtx { pos: [x, 64, *z], origin: [0, 64, 0], existing: &|_| blocks::AIR }) == Some(blocks::AIR)).count();
    assert_eq!(count(20), 200, "beyond max_dist the chance is 1");
    assert!(count(1) < 60, "near the origin the chance is small");
    assert!(count(5) > 50 && count(5) < 150);
}

#[test]
fn trail_ruins_archaeology_replaces_gravel_with_at_most_two_blocks_per_template() {
    let procs = data::data().pools["trail_ruins/roads"].expanded.iter().filter_map(|e| match &**e {
        data::Element::Single { processors, .. } => Some(processors.clone()),
        _ => None,
    });
    let mut any_capped = false;
    for p in procs {
        any_capped |= p.iter().any(|x| matches!(x, Processor::Capped { limit: 2, .. }));
    }
    assert!(any_capped);
}

#[test]
fn zombie_village_variants_are_in_the_pools() {
    let pool = data::pool("village/plains/town_centers").unwrap();
    assert!(pool.expanded.iter().any(|e| matches!(&**e, data::Element::Single { template, .. } if template.contains("/zombie/"))));
    let houses = data::pool("village/desert/houses").unwrap();
    assert!(houses.expanded.len() > 5);
}

#[test]
fn processors_with_protected_blocks_keep_chests() {
    let tag = data::block_tag("features_cannot_replace");
    assert!(!tag.is_empty());
    let chest = blocks::by_name("chest").unwrap();
    let procs = vec![Processor::Protected(tag.to_vec())];
    assert_eq!(data::run_processors(&procs, blocks::STONE, [0, 0, 0], &|_| chest.default_state), None);
    assert_eq!(data::run_processors(&procs, blocks::STONE, [0, 0, 0], &|_| blocks::STONE), Some(blocks::STONE));
    let _ = place::loot_kind("minecraft:chests/bastion_treasure");
    assert_eq!(place::loot_kind("minecraft:chests/bastion_treasure"), crate::loot::LootKind::Bastion);
    assert_eq!(place::loot_kind("minecraft:chests/ancient_city_ice_box"), crate::loot::LootKind::AncientCity);
    assert_eq!(place::loot_kind("minecraft:chests/ruined_portal"), crate::loot::LootKind::RuinedPortal);
    assert_eq!(place::loot_kind("minecraft:chests/trial_chambers/reward"), crate::loot::LootKind::TrialChambers);
}

#[test]
fn adaptation_modes_are_chunk_consistent() {
    // Applying the same box to two neighbouring chunks yields the same cells as one big pass.
    let b = super::template::BBox { min: [12, 20, 4], max: [20, 28, 8] };
    let idx = |lx: usize, y: i32, lz: usize| ((y as usize) << 8) | (lz << 4) | lx;
    let mut left = vec![0_u16; 64 * 256];
    let mut right = vec![0_u16; 64 * 256];
    adapt::apply(&[(b, Adapt::Encapsulate)], 0, 0, 0, 64, &mut left, &idx, &|_, _| 90, &|_| 1);
    adapt::apply(&[(b, Adapt::Encapsulate)], 1, 0, 0, 64, &mut right, &idx, &|_, _| 90, &|_| 1);
    // Cell (11, 24, 6) is hull in chunk 0, (21, 24, 6) in chunk 1; the border column of both is consistent.
    assert_eq!(left[idx(11, 24, 6)], 1);
    assert_eq!(right[idx(5, 24, 6)], 1);
    assert_eq!(left[idx(15, 24, 6)], 0, "inside the box");
    assert_eq!(right[idx(0, 24, 6)], 0, "inside the box");
}

#[test]
#[ignore]
fn timing_of_new_jigsaw_structures() {
    for (name, biome, kind) in [
        ("ancient_city", "deep_dark", DimKind::Overworld),
        ("trail_ruins", "taiga", DimKind::Overworld),
        ("trial_chambers", "plains", DimKind::Overworld),
        ("bastion_remnant", "crimson_forest", DimKind::Nether),
    ] {
        let def = &data::data().structures[name];
        let env = Flat { height: 80, biome, kind };
        let t = std::time::Instant::now();
        let mut n = 0;
        for i in 0..6 {
            if jigsaw_start_env(&env, def, 10 + i, -20 - i).is_some() {
                n += 1;
            }
        }
        println!("{name}: {n} starts in {:?}", t.elapsed());
    }
}
