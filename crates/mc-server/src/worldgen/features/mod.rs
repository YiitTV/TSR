//! Vanilla feature framework: data-driven placed / configured features, placement modifiers,
//! providers and predicates, the decoration pipeline and the cave / canyon carvers.
//!
//! Model: every chunk is decorated as the *origin* of its features inside a 3x3 chunk region
//! (like vanilla's `WorldGenRegion`). The block writes of an origin are cached as a log
//! ([`OriginResult`]); a chunk's final blocks are its base blocks (noise + surface + carvers)
//! plus the logs of the nine origins around it, applied in a fixed order. Every origin only
//! sees base terrain, so results are deterministic and consistent across chunk borders.
//!
//! Seeding follows vanilla: `setDecorationSeed(worldSeed, chunkMinX, chunkMinZ)` then
//! `setFeatureSeed(decorationSeed, indexInStep, step)`, with feature indices from the
//! vanilla `FeatureSorter` over the biome source's biomes.

#![allow(dead_code)]

pub mod carver;
pub mod core;
pub mod data;
pub mod extra;
pub mod feature;
pub mod overworld;
pub mod placement;
pub mod predicate;
pub mod provider;
pub mod region;
pub mod rng;
pub mod types;

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque},
    sync::{Arc, Mutex},
};

use self::{
    core::BlockPos,
    data::lib,
    feature::{PlacedFeature, placed},
    region::{Extras, FeatureContext, Level, Region},
    rng::JavaRandom,
};

pub const STEPS: usize = 11;

/// Block writes and side effects of one origin chunk.
pub struct OriginResult {
    pub chunk: (i32, i32),
    /// `(region index, state)` in write order; see [`Region`] for the index layout.
    pub writes: Vec<(u32, u16)>,
    pub extras: Extras,
}

/// `FeatureSorter.buildFeaturesPerStep`: global per-step feature order over `biomes`.
pub fn sort_features(biomes: &[usize]) -> Vec<Vec<String>> {
    type Node = (usize, usize); // (step, feature id)
    let mut ids: HashMap<&str, usize> = HashMap::new();
    let mut names: HashMap<Node, &str> = HashMap::new();
    let mut graph: BTreeMap<Node, BTreeSet<Node>> = BTreeMap::new();
    for &b in biomes {
        let biome = &lib().biomes[b];
        let mut list: Vec<Node> = Vec::new();
        for (step, feats) in biome.features.iter().enumerate().take(STEPS) {
            for f in feats {
                let next = ids.len();
                let id = *ids.entry(f.as_str()).or_insert(next);
                names.insert((step, id), f.as_str());
                list.push((step, id));
            }
        }
        for (i, n) in list.iter().enumerate() {
            let set = graph.entry(*n).or_default();
            if let Some(next) = list.get(i + 1) {
                set.insert(*next);
            }
        }
    }
    let mut visited: HashSet<Node> = HashSet::new();
    let mut out: Vec<Node> = Vec::new();
    fn dfs(
        graph: &BTreeMap<Node, BTreeSet<Node>>,
        visited: &mut HashSet<Node>,
        path: &mut HashSet<Node>,
        out: &mut Vec<Node>,
        n: Node,
    ) {
        if visited.contains(&n) || path.contains(&n) {
            return; // (a cycle cannot occur with vanilla data)
        }
        path.insert(n);
        if let Some(next) = graph.get(&n) {
            for m in next {
                dfs(graph, visited, path, out, *m);
            }
        }
        path.remove(&n);
        visited.insert(n);
        out.push(n);
    }
    let keys: Vec<Node> = graph.keys().copied().collect();
    for n in keys {
        if !visited.contains(&n) {
            dfs(&graph, &mut visited, &mut HashSet::new(), &mut out, n);
        }
    }
    out.reverse();
    let mut steps = vec![Vec::new(); STEPS];
    for (step, id) in out {
        steps[step].push(names[&(step, id)].to_owned());
    }
    steps
}

pub type Filter = fn(step: usize, name: &str) -> bool;

const CACHE: usize = 700;

pub struct Decorator {
    level: Box<dyn Level>,
    steps: Vec<Vec<(String, Option<Arc<PlacedFeature>>)>>,
    /// Per library biome: per step: sorted feature indices.
    biome_features: Vec<Vec<Vec<usize>>>,
    filter: Filter,
    cache: crate::worldgen::memo::Memo<(i32, i32), Arc<OriginResult>>,
}

impl Decorator {
    /// `biomes`: the biome source's biomes (library indices) in source order.
    pub fn new(level: Box<dyn Level>, biomes: &[usize], filter: Filter) -> Decorator {
        let sorted = sort_features(biomes);
        let mut biome_features = Vec::new();
        for b in &lib().biomes {
            let mut per_step = Vec::new();
            for step in 0..STEPS {
                let mut idx: Vec<usize> = b
                    .features
                    .get(step)
                    .map(|l| l.iter().filter_map(|f| sorted[step].iter().position(|n| n == f)).collect())
                    .unwrap_or_default();
                idx.sort_unstable();
                per_step.push(idx);
            }
            biome_features.push(per_step);
        }
        let steps = sorted
            .into_iter()
            .map(|l| {
                l.into_iter().map(|n| {
                        let p = std::panic::catch_unwind(|| placed(&n)).ok().flatten();
                        (n, p)
                    })
                    .collect()
            })
            .collect();
        Decorator { level, steps, biome_features, filter, cache: crate::worldgen::memo::Memo::new(CACHE) }
    }

    pub fn level(&self) -> &dyn Level {
        &*self.level
    }

    /// The sorted feature order of a step (names).
    pub fn step_features(&self, step: usize) -> Vec<&str> {
        self.steps[step].iter().map(|(n, _)| n.as_str()).collect()
    }

    /// Runs all features of origin chunk `(cx, cz)` (cached).
    pub fn origin(&self, cx: i32, cz: i32) -> Arc<OriginResult> {
        self.cache.get_or_init((cx, cz), || Arc::new(self.decorate(cx, cz)))
    }

    /// Features of an origin chunk, uncached.
    pub fn decorate(&self, cx: i32, cz: i32) -> OriginResult {
        let level = &*self.level;
        let region = Region::new(level, cx, cz);
        let mut ctx = FeatureContext { region, level, extras: Extras::default(), top_feature: None, chunk: (cx, cz) };
        let biomes = level.chunk_biomes(cx, cz);
        let mut rng = JavaRandom::new(0);
        let dec_seed = rng.set_decoration_seed(level.seed(), cx * 16, cz * 16);
        let origin = BlockPos::new(cx * 16, level.min_y(), cz * 16);
        for step in 0..STEPS {
            let mut idx: Vec<usize> = biomes.iter().flat_map(|b| self.biome_features[*b][step].iter().copied()).collect();
            idx.sort_unstable();
            idx.dedup();
            for i in idx {
                let (name, feature) = &self.steps[step][i];
                let Some(feature) = feature else { continue };
                if !(self.filter)(step, name) {
                    continue;
                }
                rng.set_feature_seed(dec_seed, i as i32, step as i32);
                ctx.top_feature = Some(Arc::from(name.as_str()));
                let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    feature.place(&mut ctx, &mut rng, origin);
                }));
                if r.is_err() {
                    eprintln!("feature {name} panicked at origin chunk ({cx}, {cz})");
                }
            }
        }
        OriginResult { chunk: (cx, cz), writes: std::mem::take(&mut ctx.region.log), extras: ctx.extras }
    }

    /// Overlays the features of the nine origins around `(cx, cz)` onto `data`
    /// (`(y_idx << 8) | (z << 4) | x`).
    pub fn apply(&self, cx: i32, cz: i32, data: &mut [u16]) {
        let w = region::W as u32;
        let layers = (self.level.height() as usize) << 8;
        for dz in -1..=1 {
            for dx in -1..=1 {
                let o = self.origin(cx + dx, cz + dz);
                // Chunk (cx, cz) sits at chunk offset (-dx + 1, -dz + 1) inside the origin's region.
                let (ox, oz) = (((1 - dx) * 16) as u32, ((1 - dz) * 16) as u32);
                for &(idx, state) in &o.writes {
                    let lx = idx % w;
                    let lz = (idx / w) % w;
                    if lx >= ox && lx < ox + 16 && lz >= oz && lz < oz + 16 {
                        let y = idx / (w * w);
                        let at = ((y as usize) << 8) | (((lz - oz) as usize) << 4) | (lx - ox) as usize;
                        if at < layers && at < data.len() {
                            data[at] = state;
                        }
                    }
                }
            }
        }
    }

    /// Loot chests placed by features in chunk `(cx, cz)`.
    pub fn chests_in_chunk(&self, cx: i32, cz: i32) -> Vec<crate::structures::ChestSpot> {
        let mut out = Vec::new();
        for dz in -1..=1 {
            for dx in -1..=1 {
                for c in &self.origin(cx + dx, cz + dz).extras.chests {
                    if c.pos[0].div_euclid(16) == cx && c.pos[2].div_euclid(16) == cz {
                        out.push(*c);
                    }
                }
            }
        }
        out
    }

    /// Spawners placed by features whose origin chunk is `(cx, cz)`.
    pub fn spawners_in_chunk(&self, cx: i32, cz: i32) -> Vec<crate::structures::SpawnerSpot> {
        self.origin(cx, cz).extras.spawners.clone()
    }
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_veg;
