//! Dispenser and dropper behaviour. The redstone engine calls [`dispense`]
//! four ticks after a rising edge on a dispenser/dropper.
//!
//! * dropper: pushes one random item into the container in front, otherwise
//!   throws it out as an item entity;
//! * dispenser: arrows are shot, snowballs/eggs/potions thrown, fire charges
//!   become small fireballs, buckets place/pick up fluids, flint and steel
//!   lights fire or ignites TNT, TNT is primed, everything else is dropped like a dropper.
//!
//! Not implemented: bone meal, armor equipping, shulker boxes, boats.

use std::path::Path;

use crate::{
    blocks,
    entities::{EntityKind, EntityManager},
    hopper::{self, BoxKind, Face, SlotStore, Stores, Target},
    inventory::ItemStack,
    nether_mobs::{self, FireballState},
    placement,
    players::PlayerRegistry,
    projectiles::{self, ProjectileKind, ProjectileState},
    sounds::{self, SoundCategory},
    world::{Dimension, World},
};

pub type Pos = (i32, i32, i32);

pub const ITEM_TNT: u32 = 746;
pub const ITEM_FIRE_CHARGE: u32 = 1218;
pub const ITEM_FLINT_AND_STEEL: u32 = 891;
pub const ITEM_TIPPED_ARROW: u32 = 1293;
pub const ITEM_SPECTRAL_ARROW: u32 = 1292;
const BUCKET: u32 = 1012;
const WATER_BUCKET: u32 = 1013;
const LAVA_BUCKET: u32 = 1014;
const FLINT_AND_STEEL_DURABILITY: u16 = 64;

pub struct Ctx<'a> {
    pub world: &'a World,
    pub entities: &'a EntityManager,
    pub players: &'a PlayerRegistry,
}

/// What a firing changed in the world.
#[derive(Debug, Default)]
pub struct Fired {
    /// Block changes made through the world (position, new state).
    pub changes: Vec<(Pos, u32)>,
    /// Primed TNT to spawn (entity position).
    pub tnt: Vec<[f64; 3]>,
    /// Containers whose contents changed (for comparators).
    pub touched: Vec<Pos>,
    /// Whether the dispenser had something to give out.
    pub dispensed: bool,
}

enum Special {
    /// Not a special item: drop it.
    Default,
    /// Cannot be used now: nothing is consumed, the fail sound plays.
    Failed,
    /// Used one item; the optional stack replaces/joins the consumed one.
    Done { give_back: Option<ItemStack>, launch: bool },
}

fn gauss() -> f64 {
    let (a, b): (f64, f64) = (rand::random::<f64>().max(1e-12), rand::random());
    (-2.0 * a.ln()).sqrt() * (std::f64::consts::TAU * b).cos()
}

fn play(ctx: &Ctx, dim: Dimension, sound: &str, pos: Pos) {
    sounds::play_at_in(
        ctx.players,
        dim,
        sound,
        SoundCategory::Blocks,
        [f64::from(pos.0) + 0.5, f64::from(pos.1) + 0.5, f64::from(pos.2) + 0.5],
        1.0,
        1.0,
        None,
    );
}

/// Fires the dispenser/dropper at `pos` once.
pub fn dispense(ctx: &Ctx, dim: Dimension, pos: Pos, state: u32) -> Fired {
    let mut fired = Fired::default();
    let dropper = hopper::is_dropper(state);
    if !dropper && !hopper::is_dispenser(state) {
        return fired;
    }
    let root = ctx.world.dim_root(dim);
    let store = SlotStore::shared(&root, BoxKind::Dispenser);
    let slots = store.get(pos);
    let filled: Vec<usize> = (0..slots.len()).filter(|&i| !slots[i].is_empty()).collect();
    if filled.is_empty() {
        play(ctx, dim, "minecraft:block.dispenser.fail", pos);
        return fired;
    }
    let slot = filled[rand::random::<usize>() % filled.len()];
    let item = slots[slot];
    let facing = hopper::facing_name(state).unwrap_or("north");
    let (dx, dy, dz) = placement::dir_offset(facing);
    let front = (pos.0 + dx, pos.1 + dy, pos.2 + dz);
    let front_state = ctx.world.block_state_sync_in(dim, front.0, front.1, front.2).unwrap_or(blocks::AIR);

    if dropper {
        if let Some(target) = hopper::target_of_state(front_state, front) {
            let face = match facing {
                "down" => Face::Top,
                "up" => Face::Bottom,
                _ => Face::Side,
            };
            let stores = Stores::for_root(&root);
            if stores.insert(target, face, item.with_count(1)).is_empty() {
                store.edit(pos, |s| s[slot].shrink(1));
                fired.touched.push(front);
                fired.touched.push(pos);
                fired.dispensed = true;
            }
            return fired;
        }
        drop_item(ctx, dim, pos, (dx, dy, dz), item.with_count(1));
        store.edit(pos, |s| s[slot].shrink(1));
        play(ctx, dim, "minecraft:block.dispenser.dispense", pos);
        fired.touched.push(pos);
        fired.dispensed = true;
        return fired;
    }

    let one = item.with_count(1);
    match special(ctx, dim, pos, (dx, dy, dz), front, front_state, one, &mut fired) {
        Special::Failed => {
            play(ctx, dim, "minecraft:block.dispenser.fail", pos);
        }
        Special::Default => {
            drop_item(ctx, dim, pos, (dx, dy, dz), one);
            store.edit(pos, |s| s[slot].shrink(1));
            play(ctx, dim, "minecraft:block.dispenser.dispense", pos);
            fired.touched.push(pos);
            fired.dispensed = true;
        }
        Special::Done { give_back, launch } => {
            let mut overflow = None;
            store.edit(pos, |s| {
                s[slot].shrink(1);
                if let Some(back) = give_back {
                    if s[slot].is_empty() {
                        s[slot] = back;
                    } else {
                        let mut rest = back;
                        for target in s.iter_mut() {
                            if rest.is_empty() {
                                break;
                            }
                            if target.is_empty() {
                                *target = rest;
                                rest = ItemStack::EMPTY;
                            } else if target.same_item(rest) && target.count < target.max() {
                                let moved = rest.count.min(target.max() - target.count);
                                target.count += moved;
                                rest = rest.with_count(rest.count - moved);
                            }
                        }
                        if !rest.is_empty() {
                            overflow = Some(rest);
                        }
                    }
                }
            });
            if let Some(rest) = overflow {
                drop_item(ctx, dim, pos, (dx, dy, dz), rest);
            }
            let sound = if launch { "minecraft:block.dispenser.launch" } else { "minecraft:block.dispenser.dispense" };
            play(ctx, dim, sound, pos);
            fired.touched.push(pos);
            fired.dispensed = true;
        }
    }
    fired
}

/// Item entity thrown out of the front face (`DefaultDispenseItemBehavior`).
fn drop_item(ctx: &Ctx, dim: Dimension, pos: Pos, dir: Pos, stack: ItemStack) {
    let vertical = dir.1 != 0;
    let x = f64::from(pos.0) + 0.5 + 0.7 * f64::from(dir.0);
    let y = f64::from(pos.1) + 0.5 + 0.7 * f64::from(dir.1) - if vertical { 0.125 } else { 0.15625 };
    let z = f64::from(pos.2) + 0.5 + 0.7 * f64::from(dir.2);
    let speed = rand::random::<f64>() * 0.1 + 0.2;
    let vel = [
        f64::from(dir.0) * speed + gauss() * 0.0075 * 6.0,
        0.2 + gauss() * 0.0075 * 6.0,
        f64::from(dir.2) * speed + gauss() * 0.0075 * 6.0,
    ];
    ctx.entities.spawn_item_in(dim, stack, [x, y, z], vel, 10);
}

/// Velocity of `Projectile.shoot` for direction `dir`.
fn shoot_velocity(dir: Pos, power: f64, uncertainty: f64) -> [f64; 3] {
    let v = [f64::from(dir.0), f64::from(dir.1) + 0.1, f64::from(dir.2)];
    let length = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    let jitter = 0.0075 * uncertainty;
    [
        (v[0] / length + gauss() * jitter) * power,
        (v[1] / length + gauss() * jitter) * power,
        (v[2] / length + gauss() * jitter) * power,
    ]
}

#[allow(clippy::too_many_arguments)]
fn special(
    ctx: &Ctx,
    dim: Dimension,
    pos: Pos,
    dir: Pos,
    front: Pos,
    front_state: u32,
    item: ItemStack,
    fired: &mut Fired,
) -> Special {
    let origin = [
        f64::from(pos.0) + 0.5 + 0.7 * f64::from(dir.0),
        f64::from(pos.1) + 0.5 + 0.7 * f64::from(dir.1),
        f64::from(pos.2) + 0.5 + 0.7 * f64::from(dir.2),
    ];
    match item.item_id {
        projectiles::ITEM_ARROW | ITEM_TIPPED_ARROW | ITEM_SPECTRAL_ARROW => {
            let mut arrow = ProjectileState::arrow(0, "Dispenser".to_owned(), false, false, true, 2.0);
            if item.item_id == ITEM_TIPPED_ARROW {
                arrow.potion = item.potion().unwrap_or(0);
            }
            ctx.entities.spawn_projectile_in(dim, arrow, origin, shoot_velocity(dir, 1.1, 6.0));
            Special::Done { give_back: None, launch: true }
        }
        id if ProjectileKind::from_thrown_item(id).is_some_and(|k| k != ProjectileKind::EnderPearl) => {
            let kind = ProjectileKind::from_thrown_item(id).unwrap_or(ProjectileKind::Snowball);
            let mut state = ProjectileState::thrown(kind, 0, "Dispenser".to_owned(), false);
            let potion = matches!(kind, ProjectileKind::SplashPotion | ProjectileKind::LingeringPotion);
            let (power, uncertainty) = if potion {
                state.potion = item.potion().unwrap_or(0);
                (1.1 * 1.25, 3.0)
            } else {
                (1.1, 6.0)
            };
            ctx.entities.spawn_projectile_in(dim, state, origin, shoot_velocity(dir, power, uncertainty));
            Special::Done { give_back: None, launch: true }
        }
        crate::bonemeal::ITEM_BONE_MEAL => {
            if crate::bonemeal::dispense_bonemeal(ctx.world, ctx.players, ctx.entities, dim, front) {
                fired.touched.push(front);
                Special::Done { give_back: None, launch: false }
            } else {
                Special::Failed
            }
        }
        ITEM_FIRE_CHARGE => {
            let direction = [
                f64::from(dir.0) + gauss() * 0.05,
                f64::from(dir.1) + gauss() * 0.05,
                f64::from(dir.2) + gauss() * 0.05,
            ];
            let state = FireballState::new(false, 0, "Dispenser".to_owned());
            ctx.entities.spawn_in(dim, EntityKind::Fireball(state), origin, nether_mobs::initial_velocity(direction));
            sounds::play_at_in(
                ctx.players,
                dim,
                "minecraft:entity.blaze.shoot",
                SoundCategory::Blocks,
                origin,
                1.0,
                1.0,
                None,
            );
            Special::Done { give_back: None, launch: false }
        }
        ITEM_TNT => {
            fired.tnt.push([f64::from(front.0) + 0.5, f64::from(front.1), f64::from(front.2) + 0.5]);
            Special::Done { give_back: None, launch: false }
        }
        WATER_BUCKET | LAVA_BUCKET => {
            if !(front_state == blocks::AIR || blocks::is_replaceable(front_state)) {
                return Special::Default;
            }
            let water = item.item_id == WATER_BUCKET;
            // Water evaporates in the Nether: the bucket is used up without a fluid.
            if !(water && dim.is_nether()) {
                let fluid = if water { blocks::WATER } else { blocks::LAVA };
                if ctx.world.set_block_sync_in(dim, front.0, front.1, front.2, fluid).is_err() {
                    return Special::Default;
                }
                fired.changes.push((front, fluid));
            }
            Special::Done { give_back: Some(ItemStack::new(BUCKET, 1)), launch: false }
        }
        BUCKET => {
            let filled = match front_state {
                blocks::WATER => WATER_BUCKET,
                blocks::LAVA => LAVA_BUCKET,
                _ => return Special::Default,
            };
            if ctx.world.set_block_sync_in(dim, front.0, front.1, front.2, blocks::AIR).is_err() {
                return Special::Default;
            }
            fired.changes.push((front, blocks::AIR));
            Special::Done { give_back: Some(ItemStack::new(filled, 1)), launch: false }
        }
        ITEM_FLINT_AND_STEEL => {
            if crate::redstone::ignite_tnt(ctx.world, dim, front) {
                let now = ctx.world.block_state_sync_in(dim, front.0, front.1, front.2).unwrap_or(blocks::AIR);
                fired.changes.push((front, now));
            } else if let Some(fire) = crate::fire::ignition_state(ctx.world, dim, front) {
                if ctx.world.set_block_sync_in(dim, front.0, front.1, front.2, fire).is_err() {
                    return Special::Failed;
                }
                fired.changes.push((front, fire));
            } else {
                return Special::Failed;
            }
            let mut tool = item;
            tool.meta.damage += 1;
            let give_back = (tool.meta.damage < FLINT_AND_STEEL_DURABILITY).then_some(tool);
            Special::Done { give_back, launch: false }
        }
        _ => Special::Default,
    }
}

/// Directory-based helper for tests and diagnostics.
pub fn contents(root: &Path, pos: Pos) -> Vec<ItemStack> {
    SlotStore::shared(root, BoxKind::Dispenser).get(pos)
}

/// Target of the container in front of a dispenser, if any.
pub fn front_container(world: &World, dim: Dimension, pos: Pos, state: u32) -> Option<Target> {
    let (dx, dy, dz) = placement::dir_offset(hopper::facing_name(state)?);
    let front = (pos.0 + dx, pos.1 + dy, pos.2 + dz);
    let s = world.block_state_sync_in(dim, front.0, front.1, front.2).ok()?;
    hopper::target_of_state(s, front)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{block_ticks::BlockTickManager, config::WorldConfig};
    use std::sync::Arc;

    struct H {
        world: Arc<World>,
        players: Arc<PlayerRegistry>,
        entities: Arc<EntityManager>,
        ticks: Arc<BlockTickManager>,
        stores: Stores,
    }

    impl H {
        fn new() -> Self {
            let world = Arc::new(
                World::open(WorldConfig {
                    path: std::env::temp_dir().join(format!("rustmc-dispenser-{}", rand::random::<u64>())),
                    ..WorldConfig::default()
                })
                .unwrap(),
            );
            let players = Arc::new(PlayerRegistry::new());
            let entities = EntityManager::new(players.clone(), world.clone());
            let ticks = BlockTickManager::new(world.clone(), players.clone(), entities.clone());
            let stores = Stores::for_root(&world.dim_root(Dimension::Overworld));
            for x in -3..=6 {
                for z in -3..=3 {
                    world.set_block_sync(x, 100, z, blocks::STONE).unwrap();
                    for y in 101..=104 {
                        world.set_block_sync(x, y, z, blocks::AIR).unwrap();
                    }
                }
            }
            Self { world, players, entities, ticks, stores }
        }

        fn ctx(&self) -> Ctx<'_> {
            Ctx { world: &self.world, entities: &self.entities, players: &self.players }
        }

        fn put(&self, pos: Pos, name: &str, props: &[(&str, &str)]) -> u32 {
            let state = blocks::by_name(name).unwrap().state_with(props);
            self.world.set_block_sync(pos.0, pos.1, pos.2, state).unwrap();
            state
        }

        fn at(&self, pos: Pos) -> u32 {
            self.world.block_state_sync(pos.0, pos.1, pos.2).unwrap()
        }

        fn fill(&self, pos: Pos, stack: ItemStack) {
            let mut slots = vec![ItemStack::EMPTY; 9];
            slots[4] = stack;
            self.stores.dispensers.set(pos, &slots);
        }

        fn total(&self, pos: Pos) -> u32 {
            self.stores.dispensers.get(pos).iter().map(|s| u32::from(s.count)).sum()
        }
    }

    impl Drop for H {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(self.world.root());
        }
    }

    const COBBLE: u32 = 14;

    #[test]
    fn dropper_ejects_one_item_entity_in_front() {
        let h = H::new();
        let state = h.put((0, 101, 0), "dropper", &[("facing", "east"), ("triggered", "false")]);
        h.fill((0, 101, 0), ItemStack::new(COBBLE, 5));
        let fired = dispense(&h.ctx(), Dimension::Overworld, (0, 101, 0), state);
        assert!(fired.dispensed);
        assert_eq!(h.total((0, 101, 0)), 4);
        let items = h.entities.list();
        assert_eq!(items.len(), 1);
        let EntityKind::Item { stack, .. } = items[0].kind else { panic!("not an item") };
        assert_eq!(stack, ItemStack::new(COBBLE, 1));
        assert!(items[0].pos[0] > 0.5 + 0.5, "spawned in front of the east face");
        assert!(items[0].vel[0] > 0.0);
    }

    #[test]
    fn empty_dropper_does_nothing() {
        let h = H::new();
        let state = h.put((0, 101, 0), "dropper", &[("facing", "east"), ("triggered", "false")]);
        let fired = dispense(&h.ctx(), Dimension::Overworld, (0, 101, 0), state);
        assert!(!fired.dispensed);
        assert!(h.entities.is_empty());
    }

    #[test]
    fn dropper_pushes_into_a_container_in_front() {
        let h = H::new();
        let state = h.put((0, 101, 0), "dropper", &[("facing", "east"), ("triggered", "false")]);
        h.world.set_block_sync(1, 101, 0, blocks::CHEST).unwrap();
        h.fill((0, 101, 0), ItemStack::new(COBBLE, 2));
        dispense(&h.ctx(), Dimension::Overworld, (0, 101, 0), state);
        assert_eq!(h.total((0, 101, 0)), 1);
        assert_eq!(h.stores.chests.get((1, 101, 0))[0], ItemStack::new(COBBLE, 1));
        assert!(h.entities.is_empty());
    }

    #[test]
    fn dispenser_shoots_arrows_along_its_facing() {
        let h = H::new();
        let state = h.put((0, 101, 0), "dispenser", &[("facing", "east"), ("triggered", "false")]);
        h.fill((0, 101, 0), ItemStack::new(projectiles::ITEM_ARROW, 3));
        dispense(&h.ctx(), Dimension::Overworld, (0, 101, 0), state);
        assert_eq!(h.total((0, 101, 0)), 2);
        let shot = h.entities.list();
        assert_eq!(shot.len(), 1);
        let EntityKind::Projectile(proj) = &shot[0].kind else { panic!("not a projectile") };
        assert_eq!(proj.kind, ProjectileKind::Arrow);
        assert!(proj.pickup_allowed);
        assert!(shot[0].vel[0] > 0.5 && shot[0].vel[0] < 1.6);
        assert!(shot[0].vel[2].abs() < 0.3);
    }

    #[test]
    fn dispenser_throws_snowballs_and_launches_fire_charges() {
        let h = H::new();
        let state = h.put((0, 101, 0), "dispenser", &[("facing", "up"), ("triggered", "false")]);
        h.fill((0, 101, 0), ItemStack::new(1016, 2));
        dispense(&h.ctx(), Dimension::Overworld, (0, 101, 0), state);
        let thrown = h.entities.list();
        let EntityKind::Projectile(proj) = &thrown[0].kind else { panic!("not a projectile") };
        assert_eq!(proj.kind, ProjectileKind::Snowball);
        assert!(thrown[0].vel[1] > 0.5);
        h.fill((0, 101, 0), ItemStack::new(ITEM_FIRE_CHARGE, 1));
        dispense(&h.ctx(), Dimension::Overworld, (0, 101, 0), state);
        assert!(h.entities.list().iter().any(|e| matches!(e.kind, EntityKind::Fireball(_))));
        assert_eq!(h.total((0, 101, 0)), 0);
    }

    #[test]
    fn dispenser_primes_tnt_in_front() {
        let h = H::new();
        let state = h.put((0, 101, 0), "dispenser", &[("facing", "south"), ("triggered", "false")]);
        h.fill((0, 101, 0), ItemStack::new(ITEM_TNT, 2));
        let fired = dispense(&h.ctx(), Dimension::Overworld, (0, 101, 0), state);
        assert_eq!(fired.tnt, vec![[0.5, 101.0, 1.5]]);
        assert_eq!(h.total((0, 101, 0)), 1);
    }

    #[test]
    fn flint_and_steel_lights_fire_and_wears_out() {
        let h = H::new();
        let state = h.put((0, 101, 0), "dispenser", &[("facing", "east"), ("triggered", "false")]);
        h.fill((0, 101, 0), ItemStack::new(ITEM_FLINT_AND_STEEL, 1));
        let fired = dispense(&h.ctx(), Dimension::Overworld, (0, 101, 0), state);
        assert!(fired.dispensed);
        assert!(blocks::by_state(h.at((1, 101, 0))).unwrap().name.ends_with("fire"));
        let tool = h.stores.dispensers.get((0, 101, 0))[4];
        assert_eq!((tool.item_id, tool.meta.damage), (ITEM_FLINT_AND_STEEL, 1));
        // Fire cannot stand on nothing: the dispense fails and keeps the tool.
        h.put((1, 101, 0), "stone", &[]);
        let fired = dispense(&h.ctx(), Dimension::Overworld, (0, 101, 0), state);
        assert!(!fired.dispensed);
        assert_eq!(h.stores.dispensers.get((0, 101, 0))[4].meta.damage, 1);
    }

    #[test]
    fn dispenser_places_and_picks_up_fluids() {
        let h = H::new();
        let state = h.put((0, 101, 0), "dispenser", &[("facing", "east"), ("triggered", "false")]);
        h.fill((0, 101, 0), ItemStack::new(WATER_BUCKET, 1));
        let fired = dispense(&h.ctx(), Dimension::Overworld, (0, 101, 0), state);
        assert_eq!(h.at((1, 101, 0)), blocks::WATER);
        assert_eq!(fired.changes, vec![((1, 101, 0), blocks::WATER)]);
        assert_eq!(h.stores.dispensers.get((0, 101, 0))[4], ItemStack::new(BUCKET, 1), "empty bucket comes back");
        // The empty bucket now picks the water up again.
        dispense(&h.ctx(), Dimension::Overworld, (0, 101, 0), state);
        assert_eq!(h.at((1, 101, 0)), blocks::AIR);
        assert_eq!(h.stores.dispensers.get((0, 101, 0))[4], ItemStack::new(WATER_BUCKET, 1));
        // A full bucket facing a solid block is thrown out instead.
        h.put((1, 101, 0), "stone", &[]);
        dispense(&h.ctx(), Dimension::Overworld, (0, 101, 0), state);
        assert_eq!(h.total((0, 101, 0)), 0);
        assert_eq!(h.entities.len(), 1);
    }

    #[test]
    fn redstone_rising_edge_fires_once_after_four_ticks() {
        let h = H::new();
        h.put((0, 101, 0), "dropper", &[("facing", "east"), ("triggered", "false")]);
        h.fill((0, 101, 0), ItemStack::new(COBBLE, 5));
        h.ticks.tick();
        h.world.set_block_sync(0, 101, 1, 11109).unwrap(); // redstone block
        for _ in 0..2 {
            h.ticks.tick();
        }
        assert_eq!(h.total((0, 101, 0)), 5, "not fired yet");
        for _ in 0..6 {
            h.ticks.tick();
        }
        assert_eq!(h.total((0, 101, 0)), 4);
        assert_eq!(blocks::by_state(h.at((0, 101, 0))).unwrap().prop_value(h.at((0, 101, 0)), "triggered"), Some("true"));
        for _ in 0..20 {
            h.ticks.tick();
        }
        assert_eq!(h.total((0, 101, 0)), 4, "held power fires only once");
        h.world.set_block_sync(0, 101, 1, blocks::AIR).unwrap();
        for _ in 0..4 {
            h.ticks.tick();
        }
        h.world.set_block_sync(0, 101, 1, 11109).unwrap();
        for _ in 0..10 {
            h.ticks.tick();
        }
        assert_eq!(h.total((0, 101, 0)), 3, "a new edge fires again");
    }

    #[test]
    fn redstone_locks_and_unlocks_a_hopper() {
        let h = H::new();
        h.put((0, 101, 0), "hopper", &[("facing", "down"), ("enabled", "true")]);
        h.world.set_block_sync(0, 100, 0, blocks::CHEST).unwrap();
        h.stores.hoppers.set((0, 101, 0), &[ItemStack::new(COBBLE, 40), ItemStack::EMPTY, ItemStack::EMPTY, ItemStack::EMPTY, ItemStack::EMPTY]);
        h.world.set_block_sync(1, 101, 0, 11109).unwrap();
        h.ticks.tick();
        h.ticks.tick();
        let hopper = blocks::by_name("hopper").unwrap();
        assert_eq!(hopper.prop_value(h.at((0, 101, 0)), "enabled"), Some("false"));
        let moved_locked = h.stores.chests.get((0, 100, 0))[0].count;
        for _ in 0..30 {
            h.ticks.tick();
        }
        assert_eq!(h.stores.chests.get((0, 100, 0))[0].count, moved_locked, "powered hopper is locked");
        h.world.set_block_sync(1, 101, 0, blocks::AIR).unwrap();
        for _ in 0..20 {
            h.ticks.tick();
        }
        assert_eq!(hopper.prop_value(h.at((0, 101, 0)), "enabled"), Some("true"));
        assert!(h.stores.chests.get((0, 100, 0))[0].count > moved_locked);
    }

    #[test]
    fn comparator_reads_a_hopper() {
        let h = H::new();
        h.put((0, 101, 0), "hopper", &[("facing", "north"), ("enabled", "true")]);
        h.stores.hoppers.set((0, 101, 0), &[ItemStack::new(COBBLE, 64); 5]);
        h.put((1, 101, 0), "comparator", &[("facing", "west"), ("mode", "compare"), ("powered", "false")]);
        h.put((2, 101, 0), "redstone_lamp", &[("lit", "false")]);
        for _ in 0..8 {
            h.ticks.tick();
        }
        let lamp = blocks::by_name("redstone_lamp").unwrap();
        assert_eq!(lamp.prop_value(h.at((2, 101, 0)), "lit"), Some("true"));
    }
}
