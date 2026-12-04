//! Vegetation feature types: seagrass, kelp, sea pickles, bamboo, huge mushrooms, vines, corals,
//! desert wells, forest rocks and fallen trees.

use serde_json::Value;

use crate::worldgen::features::{
    core::{BlockPos, Direction, Heightmap},
    data::{self, default_state, lib, with_prop},
    feature::Feature,
    provider::{IntProvider, StateProvider},
    region::FeatureContext,
    rng::JavaRandom,
};

fn water(ctx: &FeatureContext, p: BlockPos) -> bool {
    ctx.region.in_region(p) && data::is_block(ctx.get(p), "water")
}

fn float_of(c: &Value, k: &str) -> f64 {
    c[k].as_f64().unwrap_or(0.0)
}

/// `Util.shuffle` / `Collections.shuffle`.
fn shuffle<T>(list: &mut [T], rng: &mut JavaRandom) {
    let mut i = list.len();
    while i > 1 {
        let j = rng.next_int_bound(i as i32) as usize;
        list.swap(i - 1, j);
        i -= 1;
    }
}

// ----------------------------------------------------------------------------- seagrass

pub struct Seagrass(f64);

impl Seagrass {
    pub fn create(c: &Value) -> Option<Box<dyn Feature>> {
        Some(Box::new(Seagrass(float_of(c, "probability"))))
    }
}

impl Feature for Seagrass {
    fn place(&self, ctx: &mut FeatureContext, rng: &mut JavaRandom, origin: BlockPos) -> bool {
        let i = rng.next_int_bound(8) - rng.next_int_bound(8);
        let j = rng.next_int_bound(8) - rng.next_int_bound(8);
        let (x, z) = (origin.x + i, origin.z + j);
        let k = ctx.height_at(Heightmap::OceanFloor, x, z);
        let p = BlockPos::new(x, k, z);
        if !water(ctx, p) {
            return false;
        }
        let tall = rng.next_double() < self.0;
        if !data::is_full_block(ctx.get(p.below())) {
            return false;
        }
        if tall {
            let up = p.above();
            if water(ctx, up) {
                let lower = with_prop(default_state("tall_seagrass"), "half", "lower");
                ctx.set(p, lower);
                ctx.set(up, with_prop(lower, "half", "upper"));
            }
        } else {
            ctx.set(p, default_state("seagrass"));
        }
        true
    }
}

// -------------------------------------------------------------------------------- kelp

pub struct Kelp;

impl Kelp {
    pub fn create(_: &Value) -> Option<Box<dyn Feature>> {
        Some(Box::new(Kelp))
    }
}

impl Feature for Kelp {
    fn place(&self, ctx: &mut FeatureContext, rng: &mut JavaRandom, origin: BlockPos) -> bool {
        let mut n = 0;
        let j = ctx.height_at(Heightmap::OceanFloor, origin.x, origin.z);
        let mut p = BlockPos::new(origin.x, j, origin.z);
        if !water(ctx, p) {
            return false;
        }
        let kelp = default_state("kelp");
        let plant = default_state("kelp_plant");
        let survives = |ctx: &FeatureContext, p: BlockPos| {
            let b = ctx.get(p.below());
            data::is_full_block(b) || data::is_block(b, "kelp") || data::is_block(b, "kelp_plant")
        };
        let k = 1 + rng.next_int_bound(10);
        for l in 0..=k {
            if water(ctx, p) && water(ctx, p.above()) && survives(ctx, p) {
                if l == k {
                    ctx.set(p, with_prop(kelp, "age", &(rng.next_int_bound(4) + 20).to_string()));
                    n += 1;
                } else {
                    ctx.set(p, plant);
                }
            } else if l > 0 {
                let b = p.below();
                if survives(ctx, b) && !data::is_block(ctx.get(b.below()), "kelp") {
                    ctx.set(b, with_prop(kelp, "age", &(rng.next_int_bound(4) + 20).to_string()));
                    n += 1;
                }
                break;
            }
            p = p.above();
        }
        n > 0
    }
}

// ------------------------------------------------------------------------- sea pickle

pub struct SeaPickle(IntProvider);

impl SeaPickle {
    pub fn create(c: &Value) -> Option<Box<dyn Feature>> {
        Some(Box::new(SeaPickle(IntProvider::parse(&c["count"]))))
    }
}

impl Feature for SeaPickle {
    fn place(&self, ctx: &mut FeatureContext, rng: &mut JavaRandom, origin: BlockPos) -> bool {
        let mut n = 0;
        let count = self.0.sample(rng);
        for _ in 0..count {
            let i = rng.next_int_bound(8) - rng.next_int_bound(8);
            let j = rng.next_int_bound(8) - rng.next_int_bound(8);
            let (x, z) = (origin.x + i, origin.z + j);
            let y = ctx.height_at(Heightmap::OceanFloor, x, z);
            let p = BlockPos::new(x, y, z);
            let pickles = rng.next_int_bound(4) + 1;
            if water(ctx, p) && data::is_full_block(ctx.get(p.below())) {
                let s = with_prop(default_state("sea_pickle"), "pickles", &pickles.to_string());
                ctx.set(p, with_prop(s, "waterlogged", "true"));
                n += 1;
            }
        }
        n > 0
    }
}

// ---------------------------------------------------------------------------- bamboo

pub struct Bamboo(f32);

impl Bamboo {
    pub fn create(c: &Value) -> Option<Box<dyn Feature>> {
        Some(Box::new(Bamboo(c["probability"].as_f64().unwrap_or(0.0) as f32)))
    }
}

impl Feature for Bamboo {
    fn place(&self, ctx: &mut FeatureContext, rng: &mut JavaRandom, origin: BlockPos) -> bool {
        if !ctx.is_air(origin) {
            return false;
        }
        if !lib().tag("bamboo_plantable_on").contains(ctx.get(origin.below())) {
            return true;
        }
        let j = rng.next_int_bound(12) + 5;
        if rng.next_float() < self.0 {
            let k = rng.next_int_bound(4) + 1;
            for x in origin.x - k..=origin.x + k {
                for z in origin.z - k..=origin.z + k {
                    let (dx, dz) = (x - origin.x, z - origin.z);
                    if dx * dx + dz * dz <= k * k {
                        let y = ctx.height_at(Heightmap::WorldSurface, x, z) - 1;
                        let p = BlockPos::new(x, y, z);
                        if lib().tag("dirt").contains(ctx.get(p)) {
                            ctx.set(p, default_state("podzol"));
                        }
                    }
                }
            }
        }
        let trunk = default_state("bamboo");
        let trunk = with_prop(trunk, "age", "1");
        let mut m = origin;
        let mut l = 0;
        while l < j && ctx.is_air(m) {
            ctx.set(m, trunk);
            m = m.above();
            l += 1;
        }
        if m.y - origin.y >= 3 {
            ctx.set(m, with_prop(with_prop(trunk, "leaves", "large"), "stage", "1"));
            m = m.below();
            ctx.set(m, with_prop(trunk, "leaves", "large"));
            m = m.below();
            ctx.set(m, with_prop(trunk, "leaves", "small"));
        }
        true
    }
}

// ------------------------------------------------------------------- huge mushrooms

pub struct HugeMushroom {
    red: bool,
    cap: StateProvider,
    stem: StateProvider,
    radius: i32,
}

impl HugeMushroom {
    pub fn create_red(c: &Value) -> Option<Box<dyn Feature>> {
        Self::make(c, true)
    }
    pub fn create_brown(c: &Value) -> Option<Box<dyn Feature>> {
        Self::make(c, false)
    }
    fn make(c: &Value, red: bool) -> Option<Box<dyn Feature>> {
        Some(Box::new(HugeMushroom {
            red,
            cap: StateProvider::parse(&c["cap_provider"]),
            stem: StateProvider::parse(&c["stem_provider"]),
            radius: c["foliage_radius"].as_i64().unwrap_or(2) as i32,
        }))
    }

    fn radius_for_height(&self, height: i32, y: i32) -> i32 {
        if self.red {
            if y < height && y >= height - 3 || y == height { self.radius } else { 0 }
        } else if y <= 3 {
            0
        } else {
            self.radius
        }
    }
}

fn solid_render(s: u32) -> bool {
    data::is_full_block(s) && !data::is_leaves(s)
}

impl Feature for HugeMushroom {
    fn place(&self, ctx: &mut FeatureContext, rng: &mut JavaRandom, origin: BlockPos) -> bool {
        let mut height = rng.next_int_bound(3) + 4;
        if rng.next_int_bound(12) == 0 {
            height *= 2;
        }
        let j = origin.y;
        if j < ctx.min_y() + 1 || j + height + 1 >= ctx.max_y() + 1 {
            return false;
        }
        let below = ctx.get(origin.below());
        if !lib().tag("dirt").contains(below) && !lib().tag("mushroom_grow_block").contains(below) {
            return false;
        }
        for k in 0..=height {
            let l = self.radius_for_height(height, k);
            for dx in -l..=l {
                for dz in -l..=l {
                    let p = origin.offset(dx, k, dz);
                    if !ctx.region.in_region(p) {
                        return false;
                    }
                    let s = ctx.get(p);
                    if !data::is_air(s) && !data::is_leaves(s) {
                        return false;
                    }
                }
            }
        }
        // Cap.
        let r = self.radius;
        if self.red {
            let mut y = height - 3;
            while y <= height {
                let k = if y < height { r } else { r - 1 };
                let l = r - 2;
                for dx in -k..=k {
                    for dz in -k..=k {
                        let (a, b) = (dx == -k || dx == k, dz == -k || dz == k);
                        if y >= height || a != b {
                            let p = origin.offset(dx, y, dz);
                            if !solid_render(ctx.get(p)) && ctx.region.in_region(p) {
                                let mut s = self.cap.get(&*ctx, rng, origin);
                                s = with_prop(s, "up", if y >= height - 1 { "true" } else { "false" });
                                s = with_prop(s, "west", if dx < -l { "true" } else { "false" });
                                s = with_prop(s, "east", if dx > l { "true" } else { "false" });
                                s = with_prop(s, "north", if dz < -l { "true" } else { "false" });
                                s = with_prop(s, "south", if dz > l { "true" } else { "false" });
                                ctx.set(p, s);
                            }
                        }
                    }
                }
                y += 1;
            }
        } else {
            for dx in -r..=r {
                for dz in -r..=r {
                    let (a, b) = (dx == -r || dx == r, dz == -r || dz == r);
                    if !(a && b) {
                        let p = origin.offset(dx, height, dz);
                        if !solid_render(ctx.get(p)) && ctx.region.in_region(p) {
                            let mut s = self.cap.get(&*ctx, rng, origin);
                            let west = dx == -r || (b && dx < 0 && false);
                            s = with_prop(s, "up", "true");
                            s = with_prop(s, "west", if west { "true" } else { "false" });
                            s = with_prop(s, "east", if dx == r { "true" } else { "false" });
                            s = with_prop(s, "north", if dz == -r { "true" } else { "false" });
                            s = with_prop(s, "south", if dz == r { "true" } else { "false" });
                            ctx.set(p, s);
                        }
                    }
                }
            }
        }
        // Stem.
        for i in 0..height {
            let p = origin.above_n(i);
            if !solid_render(ctx.get(p)) {
                let s = self.stem.get(&*ctx, rng, origin);
                ctx.set(p, s);
            }
        }
        true
    }
}

// ----------------------------------------------------------------------------- vines

pub struct Vines;

impl Vines {
    pub fn create(_: &Value) -> Option<Box<dyn Feature>> {
        Some(Box::new(Vines))
    }
}

impl Feature for Vines {
    fn place(&self, ctx: &mut FeatureContext, _rng: &mut JavaRandom, origin: BlockPos) -> bool {
        if !ctx.is_air(origin) {
            return false;
        }
        for d in Direction::ALL {
            if d == Direction::Down {
                continue;
            }
            let n = origin.relative(d);
            if ctx.region.in_region(n) && data::is_full_block(ctx.get(n)) {
                ctx.set(origin, with_prop(default_state("vine"), d.name(), "true"));
                return true;
            }
        }
        false
    }
}

// ----------------------------------------------------------------------------- corals

#[derive(Clone, Copy)]
pub enum CoralKind {
    Tree,
    Claw,
    Mushroom,
}

pub struct Coral(CoralKind);

impl Coral {
    pub fn create_tree(_: &Value) -> Option<Box<dyn Feature>> {
        Some(Box::new(Coral(CoralKind::Tree)))
    }
    pub fn create_claw(_: &Value) -> Option<Box<dyn Feature>> {
        Some(Box::new(Coral(CoralKind::Claw)))
    }
    pub fn create_mushroom(_: &Value) -> Option<Box<dyn Feature>> {
        Some(Box::new(Coral(CoralKind::Mushroom)))
    }
}

fn tag_list(name: &str) -> Vec<&'static str> {
    lib().raw["block_tags"][name]
        .as_array()
        .map(|a| a.iter().filter_map(|v| v.as_str().map(|s| s.trim_start_matches("minecraft:"))).collect())
        .unwrap_or_default()
}

fn random_of(list: &[&'static str], rng: &mut JavaRandom) -> Option<&'static str> {
    if list.is_empty() { None } else { Some(list[rng.next_int_bound(list.len() as i32) as usize]) }
}

/// `CoralFeature.placeCoralBlock`.
fn place_coral_block(ctx: &mut FeatureContext, rng: &mut JavaRandom, p: BlockPos, state: u32) -> bool {
    if !ctx.region.in_region(p) || !ctx.region.in_region(p.above()) {
        return false;
    }
    let cur = ctx.get(p);
    let coral = lib().tag("corals");
    if (data::is_block(cur, "water") || coral.contains(cur)) && water(ctx, p.above()) {
        ctx.set(p, state);
        if rng.next_float() < 0.25 {
            if let Some(n) = random_of(&tag_list("corals"), rng) {
                ctx.set(p.above(), default_state(n));
            }
        } else if rng.next_float() < 0.05 {
            let pickles = rng.next_int_bound(4) + 1;
            let s = with_prop(default_state("sea_pickle"), "pickles", &pickles.to_string());
            ctx.set(p.above(), s);
        }
        for d in Direction::HORIZONTAL {
            if rng.next_float() < 0.2 {
                let bp = p.relative(d);
                if water(ctx, bp) {
                    if let Some(n) = random_of(&tag_list("wall_corals"), rng) {
                        ctx.set(bp, with_prop(default_state(n), "facing", d.name()));
                    }
                }
            }
        }
        true
    } else {
        false
    }
}

impl Feature for Coral {
    fn place(&self, ctx: &mut FeatureContext, rng: &mut JavaRandom, origin: BlockPos) -> bool {
        let Some(name) = random_of(&tag_list("coral_blocks"), rng) else { return false };
        let state = default_state(name);
        match self.0 {
            CoralKind::Tree => {
                let mut m = origin;
                let i = rng.next_int_bound(3) + 1;
                for _ in 0..i {
                    if !place_coral_block(ctx, rng, m, state) {
                        return true;
                    }
                    m = m.above();
                }
                let top = m;
                let k = (rng.next_int_bound(3) + 2) as usize;
                let mut dirs = Direction::HORIZONTAL.to_vec();
                shuffle(&mut dirs, rng);
                for d in dirs.into_iter().take(k) {
                    let mut m = top.relative(d);
                    let l = rng.next_int_bound(5) + 2;
                    let mut i1 = 0;
                    let mut j = 0;
                    while j < l && place_coral_block(ctx, rng, m, state) {
                        i1 += 1;
                        m = m.above();
                        if j == 0 || (i1 >= 2 && rng.next_float() < 0.25) {
                            m = m.relative(d);
                            i1 = 0;
                        }
                        j += 1;
                    }
                }
                true
            }
            CoralKind::Claw => {
                if !place_coral_block(ctx, rng, origin, state) {
                    return false;
                }
                let d = Direction::HORIZONTAL[rng.next_int_bound(4) as usize];
                let i = (rng.next_int_bound(2) + 2) as usize;
                let mut list = vec![d, d.clockwise(), d.counter_clockwise()];
                shuffle(&mut list, rng);
                for d1 in list.into_iter().take(i) {
                    let mut m = origin.relative(d1);
                    let j = rng.next_int_bound(2) + 1;
                    m = m.relative(d1);
                    let (d2, k) = if d1 == d {
                        (Some(d), rng.next_int_bound(3) + 2)
                    } else {
                        m = m.above();
                        let pick = if rng.next_int_bound(2) == 0 { Some(d1) } else { None };
                        (pick, rng.next_int_bound(3) + 3)
                    };
                    let step = |p: BlockPos| match d2 {
                        Some(dd) => p.relative(dd),
                        None => p.above(),
                    };
                    let mut l = 0;
                    while l < j && place_coral_block(ctx, rng, m, state) {
                        m = step(m);
                        l += 1;
                    }
                    m = match d2 {
                        Some(dd) => m.relative(dd.opposite()),
                        None => m.below(),
                    };
                    m = m.above();
                    for _ in 0..k {
                        m = m.relative(d);
                        if !place_coral_block(ctx, rng, m, state) {
                            break;
                        }
                        if rng.next_float() < 0.25 {
                            m = m.above();
                        }
                    }
                }
                true
            }
            CoralKind::Mushroom => {
                let i = rng.next_int_bound(3) + 3;
                let j = rng.next_int_bound(3) + 3;
                let k = rng.next_int_bound(3) + 3;
                let l = rng.next_int_bound(3) + 1;
                for x in 0..=i {
                    for y in 0..=j {
                        for z in 0..=k {
                            let (ex, ey, ez) = (x == 0 || x == i, y == 0 || y == j, z == 0 || z == k);
                            let extremes = i32::from(ex) + i32::from(ey) + i32::from(ez);
                            if extremes == 1 && rng.next_float() >= 0.1 {
                                place_coral_block(ctx, rng, origin.offset(x, y - l, z), state);
                            }
                        }
                    }
                }
                true
            }
        }
    }
}

// ------------------------------------------------------------------------ desert well

pub struct DesertWell;

impl DesertWell {
    pub fn create(_: &Value) -> Option<Box<dyn Feature>> {
        Some(Box::new(DesertWell))
    }
}

impl Feature for DesertWell {
    fn place(&self, ctx: &mut FeatureContext, _rng: &mut JavaRandom, origin: BlockPos) -> bool {
        let mut o = origin.above();
        while ctx.is_air(o) && o.y > ctx.min_y() + 2 {
            o = o.below();
        }
        if !lib().tag("sand").contains(ctx.get(o)) {
            return false;
        }
        for i in -2..=2 {
            for j in -2..=2 {
                if ctx.is_air(o.offset(i, -1, j)) && ctx.is_air(o.offset(i, -2, j)) {
                    return false;
                }
            }
        }
        let sandstone = default_state("sandstone");
        for y in -2..=0 {
            for x in -2..=2 {
                for z in -2..=2 {
                    ctx.set(o.offset(x, y, z), sandstone);
                }
            }
        }
        let water_state = default_state("water");
        ctx.set(o, water_state);
        for d in Direction::HORIZONTAL {
            ctx.set(o.relative(d), water_state);
        }
        let b = o.below();
        let sand = default_state("sand");
        ctx.set(b, sand);
        for d in Direction::HORIZONTAL {
            ctx.set(b.relative(d), sand);
        }
        for x in -2..=2 {
            for z in -2..=2 {
                if x == -2 || x == 2 || z == -2 || z == 2 {
                    ctx.set(o.offset(x, 1, z), sandstone);
                }
            }
        }
        let slab = default_state("sandstone_slab");
        for (x, z) in [(2, 0), (-2, 0), (0, 2), (0, -2)] {
            ctx.set(o.offset(x, 1, z), slab);
        }
        for x in -1..=1 {
            for z in -1..=1 {
                ctx.set(o.offset(x, 4, z), if x == 0 && z == 0 { sandstone } else { slab });
            }
        }
        for y in 1..=3 {
            for (x, z) in [(-1, -1), (-1, 1), (1, -1), (1, 1)] {
                ctx.set(o.offset(x, y, z), sandstone);
            }
        }
        true
    }
}

// ----------------------------------------------------------------------- forest rock

pub struct ForestRock(u32);

impl ForestRock {
    pub fn create(c: &Value) -> Option<Box<dyn Feature>> {
        Some(Box::new(ForestRock(data::parse_state(&c["state"]))))
    }
}

impl Feature for ForestRock {
    fn place(&self, ctx: &mut FeatureContext, rng: &mut JavaRandom, origin: BlockPos) -> bool {
        let mut o = origin;
        let (dirt, stone) = (lib().tag("dirt"), lib().tag("base_stone_overworld"));
        while o.y > ctx.min_y() + 3 {
            let s = ctx.get(o.below());
            if !data::is_air(s) && (dirt.contains(s) || stone.contains(s)) {
                break;
            }
            o = o.below();
        }
        if o.y <= ctx.min_y() + 3 {
            return false;
        }
        for _ in 0..3 {
            let i = rng.next_int_bound(2);
            let j = rng.next_int_bound(2);
            let k = rng.next_int_bound(2);
            let f = (i + j + k) as f32 * 0.333 + 0.5;
            for x in -i..=i {
                for y in -j..=j {
                    for z in -k..=k {
                        if ((x * x + y * y + z * z) as f64) <= f64::from(f * f) {
                            ctx.set(o.offset(x, y, z), self.0);
                        }
                    }
                }
            }
            o = o.offset(-1 + rng.next_int_bound(2), -rng.next_int_bound(2), -1 + rng.next_int_bound(2));
        }
        true
    }
}

// ----------------------------------------------------------------------- fallen tree

pub struct FallenTree {
    trunk: StateProvider,
    length: IntProvider,
    stump: Vec<super::tree::deco::Deco>,
    logs: Vec<super::tree::deco::Deco>,
}

impl FallenTree {
    pub fn create(c: &Value) -> Option<Box<dyn Feature>> {
        let decos = |k: &str| -> Vec<super::tree::deco::Deco> {
            c[k].as_array().map(|a| a.iter().filter_map(super::tree::deco::Deco::parse).collect()).unwrap_or_default()
        };
        Some(Box::new(FallenTree {
            trunk: StateProvider::parse(&c["trunk_provider"]),
            length: IntProvider::parse(&c["log_length"]),
            stump: decos("stump_decorators"),
            logs: decos("log_decorators"),
        }))
    }
}

impl Feature for FallenTree {
    fn place(&self, ctx: &mut FeatureContext, rng: &mut JavaRandom, origin: BlockPos) -> bool {
        use super::tree::deco::DecoCtx;
        let replaceable = lib().tag("replaceable_by_trees");
        let free = |ctx: &FeatureContext, p: BlockPos| {
            ctx.region.in_region(p) && (data::is_air(ctx.get(p)) || replaceable.contains(ctx.get(p)))
        };
        // Stump.
        let mut stump_logs = Vec::new();
        if free(ctx, origin) {
            let s = self.trunk.get(&*ctx, rng, origin);
            ctx.set(origin, s);
            stump_logs.push(origin);
        }
        let dir = Direction::HORIZONTAL[rng.next_int_bound(4) as usize];
        let len = self.length.sample(rng) - 2;
        let mut start = origin.relative_n(dir, 2 + rng.next_int_bound(2));
        // Settle onto the ground.
        for _ in 0..4 {
            if ctx.region.in_region(start.below()) && data::is_air(ctx.get(start.below())) {
                start = start.below();
            }
        }
        for _ in 0..2 {
            if !free(ctx, start) {
                start = start.above();
            }
        }
        let axis = if matches!(dir, Direction::East | Direction::West) { "x" } else { "z" };
        let ok = (0..len).all(|i| {
            let p = start.relative_n(dir, i);
            free(ctx, p) && data::is_solid(ctx.get(p.below()))
        });
        let mut logs = Vec::new();
        if ok {
            for i in 0..len {
                let p = start.relative_n(dir, i);
                let s = with_prop(self.trunk.get(&*ctx, rng, p), "axis", axis);
                ctx.set(p, s);
                logs.push(p);
            }
        }
        // Decorators (vines on the stump, mushrooms on the log).
        let mut d = DecoCtx::new(ctx);
        for x in &self.stump {
            x.apply(&mut d, rng, &stump_logs, &[], &[]);
        }
        for x in &self.logs {
            x.apply(&mut d, rng, &logs, &[], &[]);
        }
        true
    }
}
