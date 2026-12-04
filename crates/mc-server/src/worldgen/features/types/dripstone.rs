//! Dripstone caves: `pointed_dripstone`, `dripstone_cluster`, `large_dripstone`.


use serde_json::Value;

use crate::worldgen::features::{
    core::{BlockPos, Direction, Heightmap},
    data::{self, lib},
    feature::Feature,
    provider::{FloatProvider, IntProvider},
    region::FeatureContext,
    rng::{JavaRandom, mth_cos, mth_sin},
};

fn empty_or_water(s: u32) -> bool {
    data::is_air(s) || data::is_water_block(s)
}

fn empty_water_lava(s: u32) -> bool {
    data::is_air(s) || data::is_liquid(s)
}

fn is_dripstone_base(s: u32) -> bool {
    data::is_block(s, "dripstone_block") || lib().tag("dripstone_replaceable_blocks").contains(s)
}

fn is_base_or_lava(s: u32) -> bool {
    is_dripstone_base(s) || data::is_lava_block(s)
}

fn place_dripstone_block(ctx: &mut FeatureContext, p: BlockPos) -> bool {
    if ctx.region.in_region(p) && lib().tag("dripstone_replaceable_blocks").contains(ctx.get(p)) {
        ctx.set(p, data::default_state("dripstone_block"));
        true
    } else {
        false
    }
}

fn pointed(dir: Direction, thickness: &str, waterlogged: bool) -> u32 {
    let s = data::default_state("pointed_dripstone");
    let s = data::with_prop(s, "vertical_direction", dir.name());
    let s = data::with_prop(s, "thickness", thickness);
    data::with_prop(s, "waterlogged", if waterlogged { "true" } else { "false" })
}

/// `DripstoneUtils.growPointedDripstone`.
fn grow_pointed(ctx: &mut FeatureContext, pos: BlockPos, dir: Direction, height: i32, merge_tip: bool) {
    if !is_dripstone_base(ctx.get(pos.relative(dir.opposite()))) {
        return;
    }
    let mut p = pos;
    let mut parts: Vec<&str> = Vec::new();
    if height >= 3 {
        parts.push("base");
        for _ in 0..height - 3 {
            parts.push("frustum");
        }
    }
    if height >= 2 {
        parts.push("middle");
    }
    if height >= 1 {
        parts.push(if merge_tip { "tip_merge" } else { "tip" });
    }
    for t in parts {
        let wl = data::is_water_block(ctx.get(p));
        if ctx.region.in_region(p) {
            ctx.set(p, pointed(dir, t, wl));
        }
        p = p.relative(dir);
    }
}

fn random_direction(rng: &mut JavaRandom) -> Direction {
    Direction::ALL[rng.next_int_bound(6) as usize]
}

// ---------------------------------------------------------------------- pointed

pub struct PointedDripstone {
    taller: f32,
    spread: f32,
    r2: f32,
    r3: f32,
}

impl PointedDripstone {
    pub fn create(c: &Value) -> Option<Box<dyn Feature>> {
        let f = |k: &str| c[k].as_f64().unwrap_or(0.0) as f32;
        Some(Box::new(PointedDripstone {
            taller: f("chance_of_taller_dripstone"),
            spread: f("chance_of_directional_spread"),
            r2: f("chance_of_spread_radius2"),
            r3: f("chance_of_spread_radius3"),
        }))
    }
}

impl Feature for PointedDripstone {
    fn place(&self, ctx: &mut FeatureContext, rng: &mut JavaRandom, origin: BlockPos) -> bool {
        let up = is_dripstone_base(ctx.get(origin.above()));
        let down = is_dripstone_base(ctx.get(origin.below()));
        let dir = if up && down {
            if rng.next_boolean() { Direction::Down } else { Direction::Up }
        } else if up {
            Direction::Down
        } else if down {
            Direction::Up
        } else {
            return false;
        };
        let pos = origin.relative(dir.opposite());
        place_dripstone_block(ctx, pos);
        for d in Direction::HORIZONTAL {
            if rng.next_float() > self.spread {
                continue;
            }
            let p1 = pos.relative(d);
            place_dripstone_block(ctx, p1);
            if rng.next_float() > self.r2 {
                continue;
            }
            let p2 = p1.relative(random_direction(rng));
            place_dripstone_block(ctx, p2);
            if rng.next_float() > self.r3 {
                continue;
            }
            let p3 = p2.relative(random_direction(rng));
            place_dripstone_block(ctx, p3);
        }
        let h = if rng.next_float() < self.taller && empty_or_water(ctx.get(origin.relative(dir))) { 2 } else { 1 };
        grow_pointed(ctx, origin, dir, h, false);
        true
    }
}

// ----------------------------------------------------------------------- column

/// `Column.scan`: ceiling / floor y of the first blocks failing `inside_air` above / below.
struct Column {
    ceiling: Option<i32>,
    floor: Option<i32>,
}

fn scan_dir(
    ctx: &FeatureContext,
    max: i32,
    pos: BlockPos,
    dir: Direction,
    air: &dyn Fn(u32) -> bool,
    inside: &dyn Fn(u32) -> bool,
) -> Option<i32> {
    let mut p = pos;
    let mut i = 1;
    while i < max && ctx.region.in_region(p) && air(ctx.get(p)) {
        p = p.relative(dir);
        i += 1;
    }
    (ctx.region.in_region(p) && inside(ctx.get(p))).then_some(p.y)
}

fn scan_column(
    ctx: &FeatureContext,
    pos: BlockPos,
    max: i32,
    air: &dyn Fn(u32) -> bool,
    inside: &dyn Fn(u32) -> bool,
) -> Option<Column> {
    if !ctx.region.in_region(pos) || !air(ctx.get(pos)) {
        return None;
    }
    let ceiling = scan_dir(ctx, max, pos, Direction::Up, air, inside);
    let floor = scan_dir(ctx, max, pos, Direction::Down, air, inside);
    Some(Column { ceiling, floor })
}

fn clamped_map(v: f64, in_min: f64, in_max: f64, out_min: f64, out_max: f64) -> f64 {
    let t = (v - in_min) / (in_max - in_min);
    if t < 0.0 {
        out_min
    } else if t > 1.0 {
        out_max
    } else {
        out_min + t * (out_max - out_min)
    }
}

pub struct DripstoneCluster {
    floor_to_ceiling: i32,
    height: IntProvider,
    radius: IntProvider,
    density: FloatProvider,
    wetness: FloatProvider,
    layer_thickness: IntProvider,
    height_deviation: i32,
    max_dist_height_bias: i32,
    max_dist_edge: i32,
    chance_column_at_max: f32,
    max_diff: i32,
}

impl DripstoneCluster {
    pub fn create(c: &Value) -> Option<Box<dyn Feature>> {
        Some(Box::new(DripstoneCluster {
            floor_to_ceiling: c["floor_to_ceiling_search_range"].as_i64()? as i32,
            height: IntProvider::parse(&c["height"]),
            radius: IntProvider::parse(&c["radius"]),
            density: FloatProvider::parse(&c["density"]),
            wetness: FloatProvider::parse(&c["wetness"]),
            layer_thickness: IntProvider::parse(&c["dripstone_block_layer_thickness"]),
            height_deviation: c["height_deviation"].as_i64()? as i32,
            max_dist_height_bias: c["max_distance_from_center_affecting_height_bias"].as_i64()? as i32,
            max_dist_edge: c["max_distance_from_edge_affecting_chance_of_dripstone_column"].as_i64()? as i32,
            chance_column_at_max: c["chance_of_dripstone_column_at_max_distance_from_center"].as_f64()? as f32,
            max_diff: c["max_stalagmite_stalactite_height_diff"].as_i64()? as i32,
        }))
    }

    fn height_at(&self, rng: &mut JavaRandom, x: i32, z: i32, density: f32, max_height: i32) -> i32 {
        if rng.next_float() > density {
            return 0;
        }
        let i = x.abs() + z.abs();
        let mean = clamped_map(f64::from(i), 0.0, f64::from(self.max_dist_height_bias), f64::from(max_height) / 2.0, 0.0) as f32;
        let v = (mean + rng.next_gaussian() as f32 * self.height_deviation as f32).clamp(0.0, max_height as f32);
        v as i32
    }

    fn replace_blocks(&self, ctx: &mut FeatureContext, pos: BlockPos, thickness: i32, dir: Direction) {
        let mut p = pos;
        for _ in 0..thickness {
            if !place_dripstone_block(ctx, p) {
                return;
            }
            p = p.relative(dir);
        }
    }

    fn can_place_pool(&self, ctx: &FeatureContext, pos: BlockPos) -> bool {
        let s = ctx.get(pos);
        if data::is_water_block(s) || data::is_block(s, "dripstone_block") || data::is_block(s, "pointed_dripstone") {
            return false;
        }
        if data::has_water(ctx.get(pos.above())) {
            return false;
        }
        let ok = |p: BlockPos| {
            let s = ctx.get(p);
            lib().tag("base_stone_overworld").contains(s) || data::has_water(s)
        };
        Direction::HORIZONTAL.iter().all(|d| ok(pos.relative(*d))) && ok(pos.below())
    }

    #[allow(clippy::too_many_arguments)]
    fn place_column(
        &self,
        ctx: &mut FeatureContext,
        rng: &mut JavaRandom,
        pos: BlockPos,
        x: i32,
        z: i32,
        wetness: f32,
        chance: f64,
        cluster_height: i32,
        density: f32,
    ) {
        let Some(col) = scan_column(ctx, pos, self.floor_to_ceiling, &empty_or_water, &|s| !empty_or_water(s)) else {
            return;
        };
        let ceiling = col.ceiling;
        let mut floor = col.floor;
        if ceiling.is_none() && floor.is_none() {
            return;
        }
        let wet = rng.next_float() < wetness;
        if wet {
            if let Some(f) = floor {
                if self.can_place_pool(ctx, pos.at_y(f)) {
                    ctx.set(pos.at_y(f), data::default_state("water"));
                    floor = Some(f - 1);
                }
            }
        }
        let flag1 = rng.next_double() < chance;
        let j;
        if let (Some(c), false) = (ceiling, flag1) {
            if !data::is_lava_block(ctx.get(pos.at_y(c))) {
                let k = self.layer_thickness.sample(rng);
                self.replace_blocks(ctx, pos.at_y(c), k, Direction::Up);
                let l = match floor {
                    Some(f) => cluster_height.min(c - f),
                    None => cluster_height,
                };
                j = self.height_at(rng, x, z, density, l);
            } else {
                j = 0;
            }
        } else {
            j = 0;
        }
        let flag2 = rng.next_double() < chance;
        let i3;
        match floor {
            Some(f) if flag2 && !data::is_lava_block(ctx.get(pos.at_y(f))) => {
                let j1 = self.layer_thickness.sample(rng);
                self.replace_blocks(ctx, pos.at_y(f), j1, Direction::Down);
                if ceiling.is_some() {
                    i3 = (j + rng.between(-self.max_diff, self.max_diff)).max(0);
                } else {
                    i3 = self.height_at(rng, x, z, density, cluster_height);
                }
            }
            _ => i3 = 0,
        }
        let (j3, k3);
        match (ceiling, floor) {
            (Some(c), Some(f)) if c - j <= f + i3 => {
                let i2 = (c - j).max(f + 1);
                let j2 = (f + i3).min(c - 1);
                let k2 = rng.between(i2, j2 + 1);
                let l2 = k2 - 1;
                j3 = c - k2;
                k3 = l2 - f;
            }
            _ => {
                j3 = j;
                k3 = i3;
            }
        }
        let height = match (ceiling, floor) {
            (Some(c), Some(f)) => Some(c - f - 1),
            _ => None,
        };
        let merge = rng.next_boolean() && j3 > 0 && k3 > 0 && height.is_some_and(|h| j3 + k3 == h);
        if let Some(c) = ceiling {
            grow_pointed(ctx, pos.at_y(c - 1), Direction::Down, j3, merge);
        }
        if let Some(f) = floor {
            grow_pointed(ctx, pos.at_y(f + 1), Direction::Up, k3, merge);
        }
    }
}

impl Feature for DripstoneCluster {
    fn place(&self, ctx: &mut FeatureContext, rng: &mut JavaRandom, origin: BlockPos) -> bool {
        if !ctx.region.in_region(origin) || !empty_or_water(ctx.get(origin)) {
            return false;
        }
        let i = self.height.sample(rng);
        let wetness = self.wetness.sample(rng);
        let density = self.density.sample(rng);
        let j = self.radius.sample(rng);
        let k = self.radius.sample(rng);
        for l in -j..=j {
            for i1 in -k..=k {
                let m = (j - l.abs()).min(k - i1.abs());
                let chance = clamped_map(
                    f64::from(m),
                    0.0,
                    f64::from(self.max_dist_edge),
                    f64::from(self.chance_column_at_max),
                    1.0,
                );
                self.place_column(ctx, rng, origin.offset(l, 0, i1), l, i1, wetness, chance, i, density);
            }
        }
        true
    }
}

// ------------------------------------------------------------------------ large

pub struct LargeDripstone {
    search: i32,
    column_radius: IntProvider,
    height_scale: FloatProvider,
    ratio: f32,
    stalactite_bluntness: FloatProvider,
    stalagmite_bluntness: FloatProvider,
    wind_speed: FloatProvider,
    wind_max: f32,
    min_radius_wind: i32,
    min_bluntness_wind: f64,
}

struct Wind {
    origin_y: i32,
    speed: Option<(f64, f64)>,
}

impl Wind {
    fn offset(&self, p: BlockPos) -> BlockPos {
        match self.speed {
            None => p,
            Some((sx, sz)) => {
                let i = f64::from(self.origin_y - p.y);
                p.offset((sx * i).floor() as i32, 0, (sz * i).floor() as i32)
            }
        }
    }
}

struct Stone {
    root: BlockPos,
    up: bool,
    radius: i32,
    bluntness: f64,
    scale: f64,
}

fn dripstone_height(xz_dist: f64, xz_radius: f64, scale: f64, bluntness: f64) -> f64 {
    let d = xz_dist.max(bluntness);
    let e = d / xz_radius * 0.384;
    let f = 0.75 * e.powf(1.333_333_333_333_333_3);
    let g = e.powf(0.666_666_666_666_666_6);
    let h = 0.333_333_333_333_333_3 * e.ln();
    let i = (scale * (f - g - h)).max(0.0);
    i / 0.384 * xz_radius
}

impl Stone {
    fn height_at_radius(&self, r: f32) -> i32 {
        dripstone_height(f64::from(r), f64::from(self.radius), self.scale, self.bluntness) as i32
    }

    fn height(&self) -> i32 {
        self.height_at_radius(0.0)
    }

    fn embedded(&self, ctx: &FeatureContext, pos: BlockPos) -> bool {
        let r = self.radius;
        if empty_water_lava(ctx.get(pos)) {
            return false;
        }
        let f = 6.0 / r as f32;
        let mut g = 0.0_f32;
        while g < std::f32::consts::PI * 2.0 {
            let i = (mth_cos(g) * r as f32) as i32;
            let j = (mth_sin(g) * r as f32) as i32;
            if empty_water_lava(ctx.get(pos.offset(i, 0, j))) {
                return false;
            }
            g += f;
        }
        true
    }

    fn move_back(&mut self, ctx: &FeatureContext, wind: &Wind) -> bool {
        while self.radius > 1 {
            let mut p = self.root;
            let n = 10.min(self.height());
            for _ in 0..n {
                if data::is_lava_block(ctx.get(p)) {
                    return false;
                }
                if self.embedded(ctx, wind.offset(p)) {
                    self.root = p;
                    return true;
                }
                p = if self.up { p.below() } else { p.above() };
            }
            self.radius /= 2;
        }
        false
    }

    fn place_blocks(&self, ctx: &mut FeatureContext, rng: &mut JavaRandom, wind: &Wind) {
        let base = lib().tag("base_stone_overworld");
        let block = data::default_state("dripstone_block");
        for i in -self.radius..=self.radius {
            for j in -self.radius..=self.radius {
                let f = ((i * i + j * j) as f32).sqrt();
                if f > self.radius as f32 {
                    continue;
                }
                let mut k = self.height_at_radius(f);
                if k <= 0 {
                    continue;
                }
                if f64::from(rng.next_float()) < 0.2 {
                    k = (k as f32 * rng.float_between(0.8, 1.0)) as i32;
                }
                let mut p = self.root.offset(i, 0, j);
                let mut flag = false;
                let l = if self.up { ctx.height_at(Heightmap::WorldSurfaceWg, p.x, p.z) } else { i32::MAX };
                let mut i1 = 0;
                while i1 < k && p.y < l {
                    let pos = wind.offset(p);
                    if ctx.region.in_region(pos) {
                        let s = ctx.get(pos);
                        if empty_water_lava(s) {
                            flag = true;
                            ctx.set(pos, block);
                        } else if flag && base.contains(s) {
                            break;
                        }
                    }
                    p = if self.up { p.above() } else { p.below() };
                    i1 += 1;
                }
            }
        }
    }
}

impl LargeDripstone {
    pub fn create(c: &Value) -> Option<Box<dyn Feature>> {
        Some(Box::new(LargeDripstone {
            search: c["floor_to_ceiling_search_range"].as_i64()? as i32,
            column_radius: IntProvider::parse(&c["column_radius"]),
            height_scale: FloatProvider::parse(&c["height_scale"]),
            ratio: c["max_column_radius_to_cave_height_ratio"].as_f64()? as f32,
            stalactite_bluntness: FloatProvider::parse(&c["stalactite_bluntness"]),
            stalagmite_bluntness: FloatProvider::parse(&c["stalagmite_bluntness"]),
            wind_speed: FloatProvider::parse(&c["wind_speed"]),
            wind_max: c["wind_speed"]["max_exclusive"].as_f64().unwrap_or(0.0) as f32,
            min_radius_wind: c["min_radius_for_wind"].as_i64()? as i32,
            min_bluntness_wind: c["min_bluntness_for_wind"].as_f64()?,
        }))
    }
}

impl Feature for LargeDripstone {
    fn place(&self, ctx: &mut FeatureContext, rng: &mut JavaRandom, origin: BlockPos) -> bool {
        if !ctx.region.in_region(origin) || !empty_or_water(ctx.get(origin)) {
            return false;
        }
        let Some(col) = scan_column(ctx, origin, self.search, &empty_or_water, &is_base_or_lava) else {
            return false;
        };
        let (Some(ceiling), Some(floor)) = (col.ceiling, col.floor) else { return false };
        let height = ceiling - floor - 1;
        if height < 4 {
            return false;
        }
        let i = (height as f32 * self.ratio) as i32;
        let j = i.clamp(self.column_radius.min_value(), self.column_radius.max_value());
        let k = rng.between(self.column_radius.min_value(), j);
        let make = |root: BlockPos, up: bool, blunt: &FloatProvider, rng: &mut JavaRandom| Stone {
            root,
            up,
            radius: k,
            bluntness: f64::from(blunt.sample(rng)),
            scale: f64::from(self.height_scale.sample(rng)),
        };
        let mut ls = make(origin.at_y(ceiling - 1), false, &self.stalactite_bluntness, rng);
        let mut ls1 = make(origin.at_y(floor + 1), true, &self.stalagmite_bluntness, rng);
        let suitable = |s: &Stone| s.radius >= self.min_radius_wind && s.bluntness >= self.min_bluntness_wind;
        let wind = if suitable(&ls) && suitable(&ls1) && self.wind_max > 0.0 {
            let f = self.wind_speed.sample(rng);
            let g = rng.float_between(0.0, std::f32::consts::PI);
            Wind { origin_y: origin.y, speed: Some((f64::from(mth_cos(g) * f), f64::from(mth_sin(g) * f))) }
        } else {
            Wind { origin_y: origin.y, speed: None }
        };
        let a = ls.move_back(ctx, &wind);
        let b = ls1.move_back(ctx, &wind);
        if a {
            ls.place_blocks(ctx, rng, &wind);
        }
        if b {
            ls1.place_blocks(ctx, rng, &wind);
        }
        true
    }
}

