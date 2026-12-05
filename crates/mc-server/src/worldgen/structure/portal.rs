//! Ruined portals (`minecraft:ruined_portal` structure type): setup choice, template choice,
//! the six vertical placement types, the processors vanilla builds in code and the netherrack /
//! magma / vine / leaf decoration around the portal (`RuinedPortalPiece.postProcess`).
//!
//! Differences from vanilla: the corner column test of `findSuitableY` reads the pre-structure
//! terrain model of the [`Env`] (no caves), `isCold` uses the biome name instead of the
//! temperature at the position, and block positions of vines / leaves look at the template
//! blocks and the terrain model rather than the live level.

use std::collections::HashMap;

use super::{
    data::{self, PortalPlacement, PortalSetup, Processor, Rule, StructureDef},
    env::{self, Env},
    place::{self, Placed, Settings},
    template::{self, BBox, JRandom, Mirror, Rotation},
};
use crate::blocks;

/// Result of the planning step (everything decided before blocks are placed).
#[derive(Clone, Debug)]
pub struct Plan {
    pub setup: PortalSetup,
    pub template: String,
    pub rot: Rotation,
    pub mirror: Mirror,
    pub pivot: [i32; 3],
    pub pos: [i32; 3],
    pub bbox: BBox,
    pub air_pocket: bool,
    pub cold: bool,
}

fn sample(rng: &mut JRandom, p: f32) -> bool {
    if p == 0.0 {
        false
    } else if p == 1.0 {
        true
    } else {
        rng.next_float() < p
    }
}

fn within(rng: &mut JRandom, min: i32, max: i32) -> i32 {
    if min < max { rng.between(min, max) } else { max }
}

fn opaque(env: &dyn Env, ocean_floor: bool, x: i32, y: i32, z: i32) -> bool {
    let s = env.existing(x, y, z);
    if ocean_floor { blocks::is_solid(s) } else { s != blocks::AIR }
}

#[allow(clippy::too_many_arguments)]
fn find_suitable_y(
    rng: &mut JRandom,
    env: &dyn Env,
    placement: PortalPlacement,
    air_pocket: bool,
    height: i32,
    block_height: i32,
    bbox: &BBox,
) -> i32 {
    let min_y = env.min_y();
    let mut i = match placement {
        PortalPlacement::InNether => {
            if air_pocket {
                rng.between(32, 100)
            } else if rng.next_float() < 0.5 {
                rng.between(27, 29)
            } else {
                rng.between(29, 100)
            }
        }
        PortalPlacement::InMountain => within(rng, 70, height - block_height),
        PortalPlacement::Underground => within(rng, min_y + 15, height - block_height),
        PortalPlacement::PartlyBuried => height - block_height + rng.between(2, 8),
        PortalPlacement::OnLandSurface | PortalPlacement::OnOceanFloor => height,
    };
    let corners = [(bbox.min[0], bbox.min[2]), (bbox.max[0], bbox.min[2]), (bbox.min[0], bbox.max[2]), (bbox.max[0], bbox.max[2])];
    let ocean = placement == PortalPlacement::OnOceanFloor;
    while i > min_y + 15 {
        let count = corners.iter().filter(|(x, z)| opaque(env, ocean, *x, i, *z)).count();
        if count >= 3 {
            return i;
        }
        i -= 1;
    }
    i
}

fn base_height(env: &dyn Env, placement: PortalPlacement, x: i32, z: i32) -> i32 {
    if placement == PortalPlacement::OnOceanFloor { env.ocean_floor(x, z) } else { env.free_height(x, z) }
}

/// Chooses setup, template, rotation and position of the ruined portal starting in chunk `(cx, cz)`.
pub fn plan(env: &dyn Env, def: &StructureDef, seed: i64, cx: i32, cz: i32) -> Option<Plan> {
    let mut rng = JRandom::large_feature_seed(seed, cx, cz);
    let setup = if def.setups.len() > 1 {
        let total: f32 = def.setups.iter().map(|s| s.weight).sum();
        let mut roll = rng.next_float();
        let mut chosen = None;
        for s in &def.setups {
            roll -= s.weight / total;
            if roll < 0.0 {
                chosen = Some(s);
                break;
            }
        }
        chosen.unwrap_or(&def.setups[def.setups.len() - 1]).clone()
    } else {
        def.setups.first()?.clone()
    };
    let air_pocket = sample(&mut rng, setup.air_pocket_probability);
    let template = if rng.next_float() < 0.05 {
        format!("ruined_portal/giant_portal_{}", rng.next_int_bound(3) + 1)
    } else {
        format!("ruined_portal/portal_{}", rng.next_int_bound(10) + 1)
    };
    let t = template::load(&template)?;
    let rot = Rotation::random(&mut rng);
    let mirror = if rng.next_float() < 0.5 { Mirror::None } else { Mirror::FrontBack };
    let pivot = [t.size[0] / 2, 0, t.size[2] / 2];
    let origin = [cx * 16, 0, cz * 16];
    let flat = env::template_bbox(t.size, mirror, rot, pivot, origin);
    let center = flat.center();
    let y = base_height(env, setup.placement, center[0], center[2]) - 1;
    let span = flat.span(1);
    let y = find_suitable_y(&mut rng, env, setup.placement, air_pocket, y, span, &flat);
    let pos = [origin[0], y, origin[2]];
    let bbox = env::template_bbox(t.size, mirror, rot, pivot, pos);
    let cold = setup.can_be_cold && env::is_cold_biome(env.biome_at(pos[0], pos[1], pos[2]));
    Some(Plan { setup, template, rot, mirror, pivot, pos, bbox, air_pocket, cold })
}

fn replace_rule(from: &str, to: &str, probability: Option<f32>) -> Option<Rule> {
    let def = blocks::by_name(from)?;
    let out = blocks::by_name(to)?.default_state;
    Some(Rule {
        input: match probability {
            Some(p) => data::Pred::RandomBlock(def.min_state, def.max_state, p),
            None => data::Pred::Block(def.min_state, def.max_state),
        },
        location: data::Pred::Always,
        pos: data::PosPred::Always,
        output: out,
        append_loot: None,
    })
}

/// The processors `RuinedPortalPiece.makeSettings` adds.
pub fn processors(plan: &Plan) -> Vec<Processor> {
    let mut rules: Vec<Rule> = Vec::new();
    rules.extend(replace_rule("gold_block", "air", Some(0.3)));
    match (plan.setup.placement, plan.cold) {
        (PortalPlacement::InNether, _) => rules.extend(replace_rule("lava", "magma_block", None)),
        (_, true) => rules.extend(replace_rule("lava", "netherrack", None)),
        _ => rules.extend(replace_rule("lava", "magma_block", Some(0.2))),
    }
    if !plan.cold {
        rules.extend(replace_rule("netherrack", "magma_block", Some(0.07)));
    }
    let mut list = vec![
        Processor::Rule(rules),
        Processor::BlockAge(plan.setup.mossiness),
        Processor::Protected(data::block_tag("features_cannot_replace").to_vec()),
        Processor::LavaSubmerged,
    ];
    if plan.setup.replace_with_blackstone {
        list.push(Processor::BlackstoneReplace);
    }
    list
}

const FALLOFF: [f32; 11] = [1.0, 1.0, 1.0, 1.0, 0.9, 0.9, 0.8, 0.7, 0.6, 0.4, 0.2];

struct Decor<'a> {
    env: &'a dyn Env,
    plan: &'a Plan,
    rng: JRandom,
    puts: Vec<(i32, i32, i32, u32)>,
}

impl Decor<'_> {
    fn netherrack_or_magma(&mut self, x: i32, y: i32, z: i32) {
        let state = if !self.plan.cold && self.rng.next_float() < 0.07 { blocks::by_name("magma_block") } else { blocks::by_name("netherrack") };
        if let Some(d) = state {
            self.puts.push((x, y, z, d.default_state));
        }
    }

    fn drip_column(&mut self, x: i32, y: i32, z: i32) {
        let mut y = y;
        self.netherrack_or_magma(x, y, z);
        for _ in 0..8 {
            if self.rng.next_float() >= 0.5 {
                break;
            }
            y -= 1;
            self.netherrack_or_magma(x, y, z);
        }
    }

    fn surface_y(&self, x: i32, z: i32) -> i32 {
        base_height(self.env, self.plan.setup.placement, x, z) - 1
    }

    fn can_replace(&self, x: i32, y: i32, z: i32) -> bool {
        let s = self.env.existing(x, y, z);
        let protected = data::block_tag("features_cannot_replace").iter().any(|&(lo, hi)| (lo..=hi).contains(&s));
        let obsidian = blocks::by_name("obsidian").is_some_and(|d| (d.min_state..=d.max_state).contains(&s));
        let lava = (blocks::LAVA..=blocks::LAVA + 15).contains(&s);
        s != blocks::AIR && !obsidian && !protected && (self.plan.setup.placement == PortalPlacement::InNether || !lava)
    }

    fn leaves_above(&mut self, states: &HashMap<(i32, i32, i32), u32>, x: i32, y: i32, z: i32) {
        let s = self.state(states, x, y, z);
        let vine = blocks::by_name("vine").is_some_and(|d| (d.min_state..=d.max_state).contains(&s));
        if s != blocks::AIR && !vine && self.rng.next_float() < 0.5 && self.state(states, x, y + 1, z) == blocks::AIR {
            if let Some(d) = blocks::by_name("jungle_leaves") {
                self.puts.push((x, y + 1, z, d.with_prop(d.default_state, "persistent", "true")));
            }
        }
    }

    fn state(&self, states: &HashMap<(i32, i32, i32), u32>, x: i32, y: i32, z: i32) -> u32 {
        states.get(&(x, y, z)).copied().unwrap_or_else(|| self.env.existing(x, y, z))
    }

    fn vines(&mut self, states: &HashMap<(i32, i32, i32), u32>, x: i32, y: i32, z: i32) {
        let s = self.state(states, x, y, z);
        let vine = blocks::by_name("vine").is_some_and(|d| (d.min_state..=d.max_state).contains(&s));
        if s == blocks::AIR || vine || self.rng.next_float() >= 0.5 {
            return;
        }
        let dir = self.rng.next_int_bound(4) as usize;
        let step = template::dir_step(dir);
        let (nx, nz) = (x + step[0], z + step[2]);
        if self.state(states, nx, y, nz) != blocks::AIR || !blocks::is_solid(s) {
            return;
        }
        // The vine clings to the face pointing back at the block.
        let face = template::DIR_NAMES[(dir + 2) % 4];
        if let Some(d) = blocks::by_name("vine") {
            self.puts.push((nx, y, nz, d.with_prop(d.default_state, face, "true")));
        }
    }
}

/// `spreadNetherrack`, drip columns, vines and leaves around the placed portal blocks.
fn decorate(env: &dyn Env, plan: &Plan, rng: JRandom, placed: &Placed) -> Vec<(i32, i32, i32, u32)> {
    let mut d = Decor { env, plan, rng, puts: Vec::new() };
    let states: HashMap<(i32, i32, i32), u32> = placed.puts.iter().map(|&(x, y, z, s)| ((x, y, z), s)).collect();
    let b = plan.bbox;
    let placement = plan.setup.placement;
    // spreadNetherrack
    let flag = matches!(placement, PortalPlacement::OnLandSurface | PortalPlacement::OnOceanFloor);
    let center = b.center();
    let k = FALLOFF.len() as i32;
    let l = (b.span(0) + b.span(2)) / 2;
    let i1 = d.rng.next_int_bound((8 - l / 2).max(1));
    for x in center[0] - k..=center[0] + k {
        for z in center[2] - k..=center[2] + k {
            let dist = (x - center[0]).abs() + (z - center[2]).abs();
            let j = (dist + i1).max(0);
            if j >= k {
                continue;
            }
            if d.rng.next_double() >= f64::from(FALLOFF[j as usize]) {
                continue;
            }
            let k2 = d.surface_y(x, z);
            let l2 = if flag { k2 } else { b.min[1].min(k2) };
            if (l2 - b.min[1]).abs() <= 3 && d.can_replace(x, l2, z) {
                d.netherrack_or_magma(x, l2, z);
                if plan.setup.overgrown {
                    d.leaves_above(&states, x, l2, z);
                }
                d.drip_column(x, l2 - 1, z);
            }
        }
    }
    // addNetherrackDripColumnsBelowPortal
    let netherrack = blocks::by_name("netherrack").map(|n| (n.min_state, n.max_state));
    for x in b.min[0] + 1..b.max[0] {
        for z in b.min[2] + 1..b.max[2] {
            if let (Some((lo, hi)), Some(&s)) = (netherrack, states.get(&(x, b.min[1], z))) {
                if (lo..=hi).contains(&s) {
                    d.drip_column(x, b.min[1] - 1, z);
                }
            }
        }
    }
    if plan.setup.vines || plan.setup.overgrown {
        for y in b.min[1]..=b.max[1] {
            for z in b.min[2]..=b.max[2] {
                for x in b.min[0]..=b.max[0] {
                    if plan.setup.vines {
                        d.vines(&states, x, y, z);
                    }
                    if plan.setup.overgrown {
                        d.leaves_above(&states, x, y, z);
                    }
                }
            }
        }
    }
    d.puts
}

/// A ruined portal start in chunk `(cx, cz)`: `None` when the biome is not valid.
pub fn start(env: &dyn Env, def: &StructureDef, seed: i64, cx: i32, cz: i32) -> Option<(BBox, Placed, Plan)> {
    let plan = plan(env, def, seed, cx, cz)?;
    if !def.biomes.contains(env.biome_at(plan.pos[0], plan.pos[1], plan.pos[2])) {
        return None;
    }
    let t = template::load(&plan.template)?;
    let procs = processors(&plan);
    let mut placed = Placed::default();
    place::place_template(
        &t,
        &Settings {
            rot: plan.rot,
            mirror: plan.mirror,
            pivot: plan.pivot,
            origin: plan.pos,
            processors: &procs,
            replace_jigsaws: true,
            ignore_air: !plan.air_pocket,
            gravity: false,
        },
        env,
        &mut placed,
    );
    let rng = JRandom::new(crate::worldgen::random::get_seed(plan.pos[0], plan.pos[1], plan.pos[2]) ^ 0x504f_5254);
    let extra = decorate(env, &plan, rng, &placed);
    placed.puts.extend(extra);
    let mut bbox = plan.bbox;
    for &(x, y, z, _) in &placed.puts {
        bbox.encapsulate([x, y, z]);
    }
    Some((bbox, placed, plan))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worldgen::structure::env::{NetherEnv, OverworldEnv};

    fn def(name: &str) -> &'static StructureDef {
        &data::data().structures[name]
    }

    struct FlatEnv {
        height: i32,
    }
    impl place::Ground for FlatEnv {
        fn free_height(&self, _: i32, _: i32) -> i32 {
            self.height
        }
        fn existing(&self, _: i32, y: i32, _: i32) -> u32 {
            if y < self.height { blocks::STONE } else { blocks::AIR }
        }
    }
    impl Env for FlatEnv {
        fn kind(&self) -> env::DimKind {
            env::DimKind::Overworld
        }
        fn min_y(&self) -> i32 {
            -64
        }
        fn max_y(&self) -> i32 {
            320
        }
        fn sea_level(&self) -> i32 {
            63
        }
        fn surface_biome(&self, _: i32, _: i32) -> &'static str {
            "plains"
        }
        fn biome_at(&self, _: i32, _: i32, _: i32) -> &'static str {
            "plains"
        }
        fn ocean_floor(&self, _: i32, _: i32) -> i32 {
            self.height
        }
    }

    fn plan_for(name: &str, env: &dyn Env, cx: i32, cz: i32) -> Plan {
        plan(env, def(name), 777, cx, cz).unwrap()
    }

    #[test]
    fn vertical_placements_put_the_portal_where_vanilla_does() {
        let env = FlatEnv { height: 90 };
        // desert: partly buried => 2..=8 blocks above (surface - height of the portal).
        for i in 0..30 {
            let p = plan_for("ruined_portal_desert", &env, i, -i);
            assert_eq!(p.setup.placement, PortalPlacement::PartlyBuried);
            let span = p.bbox.span(1);
            let base = 89 - span;
            assert!(p.pos[1] >= base + 2 - 8 && p.pos[1] <= base + 8, "y {} span {span}", p.pos[1]);
            assert!(p.pos[1] + span > 90 - 1, "partly buried still pokes out");
            assert!(p.bbox.min[1] < 90, "bottom is below the surface");
        }
        // swamp: on the ocean floor, jungle: on the land surface.
        let on_land = plan_for("ruined_portal_jungle", &env, 3, 4);
        assert_eq!(on_land.setup.placement, PortalPlacement::OnLandSurface);
        assert_eq!(on_land.pos[1], 89);
        // overworld standard has both underground and surface setups; underground ones sit below the surface.
        let mut seen = std::collections::HashSet::new();
        for i in 0..80 {
            let p = plan_for("ruined_portal", &env, i * 3, i);
            seen.insert(p.setup.placement);
            match p.setup.placement {
                PortalPlacement::Underground => assert!(p.pos[1] + p.bbox.span(1) <= 90, "underground y {}", p.pos[1]),
                PortalPlacement::OnLandSurface => assert_eq!(p.pos[1], 89),
                other => panic!("unexpected {other:?}"),
            }
        }
        assert_eq!(seen.len(), 2);
        // mountain: at or above y=70 (or the surface when it is lower than that)
        for i in 0..20 {
            let p = plan_for("ruined_portal_mountain", &env, i, i);
            if p.setup.placement == PortalPlacement::InMountain {
                assert!(p.pos[1] >= 70 - 1 && p.pos[1] + p.bbox.span(1) <= 91, "mountain y {}", p.pos[1]);
            }
        }
    }

    #[test]
    fn nether_portal_uses_the_nether_range_and_blackstone() {
        let p = plan_for("ruined_portal_nether", &NetherEnv, 20, 30);
        assert_eq!(p.setup.placement, PortalPlacement::InNether);
        assert!(p.setup.replace_with_blackstone && !p.cold);
        assert!((15..=100).contains(&p.pos[1]) || p.pos[1] <= 29, "y {}", p.pos[1]);
        let procs = processors(&p);
        assert!(procs.iter().any(|x| matches!(x, Processor::BlackstoneReplace)));
    }

    #[test]
    fn portal_places_blocks_chest_loot_and_is_deterministic() {
        let env = FlatEnv { height: 80 };
        let d = &data::data().structures["ruined_portal_jungle"];
        let (b1, a, _) = start(&env, &{ let mut x = d.clone(); x.biomes.insert("plains".into()); x }, 5, 7, -3).unwrap();
        let (b2, b, _) = start(&env, &{ let mut x = d.clone(); x.biomes.insert("plains".into()); x }, 5, 7, -3).unwrap();
        assert_eq!(b1, b2);
        assert_eq!(a.puts, b.puts);
        assert!(a.puts.len() > 20);
        assert!(a.puts.iter().any(|p| blocks::by_state(p.3).is_some_and(|d| d.name == "netherrack" || d.name == "magma_block")));
        // Every block lies within the reported box.
        assert!(a.puts.iter().all(|&(x, y, z, _)| b1.contains([x, y, z])));
    }

    #[test]
    fn overworld_biome_gate_rejects_non_matching_biomes() {
        // The nether portal can never start on an overworld biome.
        let (mut ok, mut total) = (0, 0);
        for i in 0..40 {
            total += 1;
            if start(&OverworldEnv, def("ruined_portal_nether"), 11, i * 5, i).is_some() {
                ok += 1;
            }
        }
        assert_eq!(ok, 0, "{ok}/{total}");
    }
}
