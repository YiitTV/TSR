//! Vanilla `DungeonsFeature` (`monster_room`).

use serde_json::Value;

use crate::{
    loot::LootKind,
    mobs::MobKind,
    structures::{ChestSpot, SpawnerSpot},
    worldgen::features::{
        core::{BlockPos, Direction},
        data::{self, lib},
        feature::Feature,
        region::FeatureContext,
        rng::JavaRandom,
    },
};

pub struct MonsterRoom;

impl MonsterRoom {
    pub fn create(_: &Value) -> Option<Box<dyn Feature>> {
        Some(Box::new(MonsterRoom))
    }
}

impl Feature for MonsterRoom {
    fn place(&self, ctx: &mut FeatureContext, rng: &mut JavaRandom, origin: BlockPos) -> bool {
        let cannot_replace = lib().tag("features_cannot_replace");
        let j = rng.next_int_bound(2) + 2;
        let (k, l) = (-j - 1, j + 1);
        let k1 = rng.next_int_bound(2) + 2;
        let (l1, i2) = (-k1 - 1, k1 + 1);
        let mut openings = 0;
        for dx in k..=l {
            for dy in -1..=4 {
                for dz in l1..=i2 {
                    let p = origin.offset(dx, dy, dz);
                    if !ctx.region.in_region(p) {
                        return false;
                    }
                    let solid = data::is_solid(ctx.get(p));
                    if dy == -1 && !solid {
                        return false;
                    }
                    if dy == 4 && !solid {
                        return false;
                    }
                    if (dx == k || dx == l || dz == l1 || dz == i2) && dy == 0 && ctx.is_air(p) && ctx.is_air(p.above()) {
                        openings += 1;
                    }
                }
            }
        }
        if !(1..=5).contains(&openings) {
            return false;
        }
        let (cobble, mossy) = (data::default_state("cobblestone"), data::default_state("mossy_cobblestone"));
        for dx in k..=l {
            for dy in (-1..=3).rev() {
                for dz in l1..=i2 {
                    let p = origin.offset(dx, dy, dz);
                    let s = ctx.get(p);
                    if dx == k || dy == -1 || dz == l1 || dx == l || dy == 4 || dz == i2 {
                        if p.y >= ctx.min_y() && !data::is_solid(ctx.get(p.below())) {
                            ctx.set(p, 0);
                        } else if data::is_solid(s) && !data::is_block(s, "chest") && !cannot_replace.contains(s) {
                            if dy == -1 && rng.next_int_bound(4) != 0 {
                                ctx.set(p, mossy);
                            } else {
                                ctx.set(p, cobble);
                            }
                        }
                    } else if !data::is_block(s, "chest") && !data::is_block(s, "spawner") {
                        ctx.set(p, 0);
                    }
                }
            }
        }
        for _ in 0..2 {
            for _ in 0..3 {
                let x = origin.x + rng.next_int_bound(j * 2 + 1) - j;
                let y = origin.y;
                let z = origin.z + rng.next_int_bound(k1 * 2 + 1) - k1;
                let p = BlockPos::new(x, y, z);
                if !ctx.is_air(p) {
                    continue;
                }
                let solid: Vec<Direction> =
                    Direction::HORIZONTAL.iter().copied().filter(|d| data::is_solid(ctx.get(p.relative(*d)))).collect();
                if solid.len() == 1 {
                    let facing = solid[0].opposite();
                    ctx.set(p, crate::wgblocks::props("chest", &[("facing", facing.name())]));
                    ctx.extras.chests.push(ChestSpot { pos: [p.x, p.y, p.z], loot: LootKind::Dungeon });
                    break;
                }
            }
        }
        ctx.set(origin, data::default_state("spawner"));
        let mob = [MobKind::Skeleton, MobKind::Zombie, MobKind::Zombie, MobKind::Spider][rng.next_int_bound(4) as usize];
        ctx.extras.spawners.push(SpawnerSpot { pos: [origin.x, origin.y, origin.z], mob });
        true
    }
}
