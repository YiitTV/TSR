//! The vanilla `tree` feature (`TreeFeature`): trunk / foliage / root placers, decorators and
//! the leaf `distance` update, so generated leaves never decay.

pub mod deco;
pub mod foliage;
pub mod roots;
pub mod trunk;

use std::{
    collections::{HashMap, VecDeque},
    sync::Arc,
};

use serde_json::Value;

use crate::worldgen::features::{
    core::BlockPos,
    data::{self, StateSet, lib, with_prop},
    feature::Feature,
    provider::StateProvider,
    region::FeatureContext,
    rng::JavaRandom,
};

/// `FoliagePlacer.FoliageAttachment`.
#[derive(Clone, Copy, Debug)]
pub struct Attach {
    pub pos: BlockPos,
    pub radius_offset: i32,
    pub double_trunk: bool,
}

impl Attach {
    pub fn new(pos: BlockPos, radius_offset: i32, double_trunk: bool) -> Attach {
        Attach { pos, radius_offset, double_trunk }
    }
}

/// `FeatureSize`.
pub enum Size {
    Two { limit: i32, lower: i32, upper: i32, min_clipped: Option<i32> },
    Three { limit: i32, upper_limit: i32, lower: i32, middle: i32, upper: i32, min_clipped: Option<i32> },
}

impl Size {
    fn parse(v: &Value) -> Size {
        let i = |k: &str| v[k].as_i64().unwrap_or(0) as i32;
        let clipped = v["min_clipped_height"].as_i64().map(|n| n as i32);
        if v["type"].as_str().is_some_and(|t| t.ends_with("three_layers_feature_size")) {
            Size::Three {
                limit: i("limit"),
                upper_limit: i("upper_limit"),
                lower: i("lower_size"),
                middle: i("middle_size"),
                upper: i("upper_size"),
                min_clipped: clipped,
            }
        } else {
            Size::Two { limit: i("limit"), lower: i("lower_size"), upper: i("upper_size"), min_clipped: clipped }
        }
    }

    fn at(&self, height: i32, y: i32) -> i32 {
        match self {
            Size::Two { limit, lower, upper, .. } => {
                if y < *limit { *lower } else { *upper }
            }
            Size::Three { limit, upper_limit, lower, middle, upper, .. } => {
                if y < *limit {
                    *lower
                } else if y >= height - upper_limit {
                    *upper
                } else {
                    *middle
                }
            }
        }
    }

    fn min_clipped(&self) -> Option<i32> {
        match self {
            Size::Two { min_clipped, .. } | Size::Three { min_clipped, .. } => *min_clipped,
        }
    }
}

pub struct TreeConfig {
    pub trunk: trunk::Trunk,
    pub foliage: foliage::Foliage,
    pub size: Size,
    pub trunk_provider: StateProvider,
    pub foliage_provider: StateProvider,
    pub dirt_provider: StateProvider,
    pub force_dirt: bool,
    pub ignore_vines: bool,
    pub decorators: Vec<deco::Deco>,
    pub roots: Option<roots::RootPlacer>,
}

/// Mutable state of one tree being placed.
pub struct TreeCtx<'a, 'c> {
    pub ctx: &'a mut FeatureContext<'c>,
    pub cfg: &'a TreeConfig,
    pub trunk: Vec<BlockPos>,
    pub foliage: Vec<BlockPos>,
    pub roots: Vec<BlockPos>,
    pub deco: Vec<BlockPos>,
    pub replaceable: Arc<StateSet>,
    pub dirt: Arc<StateSet>,
}

impl<'a, 'c> TreeCtx<'a, 'c> {
    pub fn new(ctx: &'a mut FeatureContext<'c>, cfg: &'a TreeConfig) -> Self {
        TreeCtx {
            ctx,
            cfg,
            trunk: Vec::new(),
            foliage: Vec::new(),
            roots: Vec::new(),
            deco: Vec::new(),
            replaceable: lib().tag("replaceable_by_trees"),
            dirt: lib().tag("dirt"),
        }
    }

    /// `TreeFeature.validTreePos`.
    pub fn valid_tree_pos(&self, p: BlockPos) -> bool {
        if !self.ctx.region.in_region(p) {
            return false;
        }
        let s = self.ctx.get(p);
        data::is_air(s) || self.replaceable.contains(s)
    }

    /// `TrunkPlacer.validTreePos` (the mangrove placer also grows through its tag).
    pub fn trunk_valid(&self, p: BlockPos) -> bool {
        self.valid_tree_pos(p)
            || self.cfg.trunk.can_grow.as_ref().is_some_and(|t| self.ctx.region.in_region(p) && t.contains(self.ctx.get(p)))
    }

    pub fn air(&self, p: BlockPos) -> bool {
        self.ctx.is_air(p)
    }

    /// Writes a decoration block (counted for the leaf distance update).
    pub fn set_deco(&mut self, p: BlockPos, s: u32) {
        if self.ctx.set(p, s) {
            self.deco.push(p);
        }
    }

    pub fn is_foliage(&self, p: BlockPos) -> bool {
        self.foliage.contains(&p)
    }

    /// `TrunkPlacer.setDirtAt`.
    pub fn set_dirt_at(&mut self, rng: &mut JavaRandom, p: BlockPos) {
        if !self.ctx.region.in_region(p) {
            return;
        }
        if self.cfg.force_dirt || !self.dirt.contains(self.ctx.get(p)) {
            let s = self.cfg.dirt_provider.get(&*self.ctx, rng, p);
            self.ctx.set(p, s);
        }
    }

    /// `TrunkPlacer.placeLog`.
    pub fn place_log(&mut self, rng: &mut JavaRandom, p: BlockPos, axis: Option<&str>) -> bool {
        if !self.trunk_valid(p) {
            return false;
        }
        let mut s = self.cfg.trunk_provider.get(&*self.ctx, rng, p);
        if let Some(a) = axis {
            s = with_prop(s, "axis", a);
        }
        self.ctx.set(p, s);
        self.trunk.push(p);
        true
    }

    /// `FoliagePlacer.tryPlaceLeaf`.
    pub fn try_place_leaf(&mut self, rng: &mut JavaRandom, p: BlockPos) -> bool {
        if !self.valid_tree_pos(p) {
            return false;
        }
        let mut s = self.cfg.foliage_provider.get(&*self.ctx, rng, p);
        if data::prop_value(s, "waterlogged").is_some() {
            let cur = self.ctx.get(p);
            let src = data::is_block(cur, "water") && data::prop_value(cur, "level") == Some("0");
            s = with_prop(s, "waterlogged", if src { "true" } else { "false" });
        }
        self.ctx.set(p, s);
        self.foliage.push(p);
        true
    }

    /// `TreeFeature.getMaxFreeTreeHeight`.
    fn max_free(&self, height: i32, origin: BlockPos) -> i32 {
        for i in 0..=height + 1 {
            let r = self.cfg.size.at(height, i);
            for dx in -r..=r {
                for dz in -r..=r {
                    let p = origin.offset(dx, i, dz);
                    if !self.trunk_valid(p) || (!self.cfg.ignore_vines && data::is_block(self.ctx.get(p), "vine")) {
                        return i - 2;
                    }
                }
            }
        }
        height
    }

    /// `TreeFeature.updateLeaves`: leaf `distance` = steps to the nearest log (7 when unreached).
    fn update_leaves(&mut self) {
        let mut all: Vec<BlockPos> = Vec::new();
        all.extend_from_slice(&self.trunk);
        all.extend_from_slice(&self.foliage);
        all.extend_from_slice(&self.roots);
        all.extend_from_slice(&self.deco);
        if all.is_empty() {
            return;
        }
        let (mut lo, mut hi) = (all[0], all[0]);
        for p in &all {
            lo = BlockPos::new(lo.x.min(p.x), lo.y.min(p.y), lo.z.min(p.z));
            hi = BlockPos::new(hi.x.max(p.x), hi.y.max(p.y), hi.z.max(p.z));
        }
        let inside = |p: BlockPos| p.x >= lo.x && p.x <= hi.x && p.y >= lo.y && p.y <= hi.y && p.z >= lo.z && p.z <= hi.z;
        let mut queue: VecDeque<(BlockPos, i32)> = VecDeque::new();
        let mut seen: HashMap<BlockPos, i32> = HashMap::new();
        for p in self.trunk.iter().chain(&self.roots).chain(&self.deco) {
            if seen.insert(*p, 0).is_none() {
                queue.push_back((*p, 0));
            }
        }
        while let Some((p, d)) = queue.pop_front() {
            if d >= 6 {
                continue;
            }
            for dir in crate::worldgen::features::core::Direction::ALL {
                let n = p.relative(dir);
                if !inside(n) || !self.ctx.region.in_region(n) {
                    continue;
                }
                let s = self.ctx.get(n);
                let Some(cur) = data::prop_value(s, "distance").and_then(|v| v.parse::<i32>().ok()) else { continue };
                if !data::is_leaves(s) {
                    continue;
                }
                let nd = cur.min(d + 1);
                if seen.get(&n).is_some_and(|&old| old <= nd) {
                    continue;
                }
                seen.insert(n, nd);
                if nd < cur {
                    self.ctx.set(n, with_prop(s, "distance", &nd.to_string()));
                }
                queue.push_back((n, nd));
            }
        }
    }
}

pub struct Tree(pub TreeConfig);

impl Tree {
    pub fn parse(c: &Value) -> Option<TreeConfig> {
        Some(TreeConfig {
            trunk: trunk::Trunk::parse(&c["trunk_placer"])?,
            foliage: foliage::Foliage::parse(&c["foliage_placer"])?,
            size: Size::parse(&c["minimum_size"]),
            trunk_provider: StateProvider::parse(&c["trunk_provider"]),
            foliage_provider: StateProvider::parse(&c["foliage_provider"]),
            dirt_provider: if c.get("dirt_provider").is_some() {
                StateProvider::parse(&c["dirt_provider"])
            } else {
                StateProvider::simple(data::default_state("dirt"))
            },
            force_dirt: c["force_dirt"].as_bool().unwrap_or(false),
            ignore_vines: c["ignore_vines"].as_bool().unwrap_or(false),
            decorators: c["decorators"].as_array().map(|a| a.iter().filter_map(deco::Deco::parse).collect()).unwrap_or_default(),
            roots: c.get("root_placer").and_then(roots::RootPlacer::parse),
        })
    }

    pub fn create(c: &Value) -> Option<Box<dyn Feature>> {
        Some(Box::new(Tree(Tree::parse(c)?)))
    }
}

impl Tree {
    /// Places the tree and returns the positions of its parts; `None` when it does not fit.
    pub fn place_tree(&self, ctx: &mut FeatureContext, rng: &mut JavaRandom, origin: BlockPos) -> bool {
        let cfg = &self.0;
        let mut t = TreeCtx::new(ctx, cfg);
        let height = cfg.trunk.tree_height(rng);
        let fh = cfg.foliage.foliage_height(rng, height);
        let trunk_len = height - fh;
        let _ = trunk_len;
        let fr = cfg.foliage.radius.sample(rng);
        let root_pos = match &cfg.roots {
            Some(r) => r.trunk_origin(origin, rng),
            None => origin,
        };
        let lowest = origin.y.min(root_pos.y);
        let highest = origin.y.max(root_pos.y) + height + 1;
        if lowest < t.ctx.min_y() + 1 || highest > t.ctx.max_y() + 1 {
            return false;
        }
        let max_free = t.max_free(height, root_pos);
        if !(max_free >= height || cfg.size.min_clipped().is_some_and(|m| max_free >= m)) {
            return false;
        }
        if let Some(r) = &cfg.roots {
            if !r.place_roots(&mut t, rng, origin, root_pos) {
                return false;
            }
        }
        let attachments = cfg.trunk.place_trunk(&mut t, rng, max_free.min(height), root_pos);
        for a in &attachments {
            cfg.foliage.create(&mut t, rng, max_free, a, fh, fr);
        }
        if t.trunk.is_empty() && t.foliage.is_empty() {
            return false;
        }
        if !cfg.decorators.is_empty() {
            let sorted = |v: &Vec<BlockPos>| {
                let mut v = v.clone();
                v.sort_by_key(|p| p.y);
                v.dedup();
                v
            };
            let (logs, leaves, roots) = (sorted(&t.trunk), sorted(&t.foliage), sorted(&t.roots));
            let mut dc = deco::DecoCtx { ctx: &mut *t.ctx, dirt: t.dirt.clone(), deco: Vec::new() };
            for d in &cfg.decorators {
                d.apply(&mut dc, rng, &logs, &leaves, &roots);
            }
            let placed = dc.deco;
            t.deco.extend(placed);
        }
        t.update_leaves();
        true
    }
}

impl Feature for Tree {
    fn place(&self, ctx: &mut FeatureContext, rng: &mut JavaRandom, origin: BlockPos) -> bool {
        self.place_tree(ctx, rng, origin)
    }
}
