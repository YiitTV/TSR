//! Vanilla overworld multi-noise biome source: `OverworldBiomeBuilder`'s parameter table and the
//! `Climate` nearest-point search (a bounding-box tree instead of vanilla's RTree).
//!
//! Climate values come from the noise router (`temperature`, `vegetation`, `continents`,
//! `erosion`, `depth`, `ridges`) sampled at quart positions (`x >> 2` ...) and quantised by
//! `* 10000`, like `Climate.Sampler`.

use std::sync::{Arc, Mutex, OnceLock};

use crate::biomes::Biome;

#[derive(Clone, Copy, Debug)]
struct P(i64, i64);

fn q(v: f32) -> i64 {
    (v * 10000.0_f32) as i64
}

fn sp(a: f32, b: f32) -> P {
    P(q(a), q(b))
}

fn pt(a: f32) -> P {
    sp(a, a)
}

fn span(a: P, b: P) -> P {
    P(a.0, b.1)
}

/// Quantised parameter point: temperature, humidity, continentalness, erosion, depth, weirdness.
type Point = [P; 6];

struct Builder {
    full: P,
    temps: [P; 5],
    humids: [P; 5],
    erosions: [P; 7],
    mushroom: P,
    deep_ocean: P,
    ocean: P,
    coast: P,
    near_inland: P,
    mid_inland: P,
    far_inland: P,
    frozen: P,
    unfrozen: P,
    out: Vec<(Point, Biome)>,
}

use Biome as B;

const OCEANS: [[Biome; 5]; 2] = [
    [B::DeepFrozenOcean, B::DeepColdOcean, B::DeepOcean, B::DeepLukewarmOcean, B::WarmOcean],
    [B::FrozenOcean, B::ColdOcean, B::Ocean, B::LukewarmOcean, B::WarmOcean],
];

const MIDDLE: [[Biome; 5]; 5] = [
    [B::SnowyPlains, B::SnowyPlains, B::SnowyPlains, B::SnowyTaiga, B::Taiga],
    [B::Plains, B::Plains, B::Forest, B::Taiga, B::OldGrowthSpruceTaiga],
    [B::FlowerForest, B::Plains, B::Forest, B::BirchForest, B::DarkForest],
    [B::Savanna, B::Savanna, B::Forest, B::Jungle, B::Jungle],
    [B::Desert, B::Desert, B::Desert, B::Desert, B::Desert],
];

const MIDDLE_VARIANT: [[Option<Biome>; 5]; 5] = [
    [Some(B::IceSpikes), None, Some(B::SnowyTaiga), None, None],
    [None, None, None, None, Some(B::OldGrowthPineTaiga)],
    [Some(B::SunflowerPlains), None, None, Some(B::OldGrowthBirchForest), None],
    [None, None, Some(B::Plains), Some(B::SparseJungle), Some(B::BambooJungle)],
    [None, None, None, None, None],
];

const PLATEAU: [[Biome; 5]; 5] = [
    [B::SnowyPlains, B::SnowyPlains, B::SnowyPlains, B::SnowyTaiga, B::SnowyTaiga],
    [B::Meadow, B::Meadow, B::Forest, B::Taiga, B::OldGrowthSpruceTaiga],
    [B::Meadow, B::Meadow, B::Meadow, B::Meadow, B::PaleGarden],
    [B::SavannaPlateau, B::SavannaPlateau, B::Forest, B::Forest, B::Jungle],
    [B::Badlands, B::Badlands, B::Badlands, B::WoodedBadlands, B::WoodedBadlands],
];

const PLATEAU_VARIANT: [[Option<Biome>; 5]; 5] = [
    [Some(B::IceSpikes), None, None, None, None],
    [Some(B::CherryGrove), None, Some(B::Meadow), Some(B::Meadow), Some(B::OldGrowthPineTaiga)],
    [Some(B::CherryGrove), Some(B::CherryGrove), Some(B::Forest), Some(B::BirchForest), None],
    [None, None, None, None, None],
    [Some(B::ErodedBadlands), Some(B::ErodedBadlands), None, None, None],
];

const SHATTERED: [[Option<Biome>; 5]; 5] = [
    [
        Some(B::WindsweptGravellyHills),
        Some(B::WindsweptGravellyHills),
        Some(B::WindsweptHills),
        Some(B::WindsweptForest),
        Some(B::WindsweptForest),
    ],
    [
        Some(B::WindsweptGravellyHills),
        Some(B::WindsweptGravellyHills),
        Some(B::WindsweptHills),
        Some(B::WindsweptForest),
        Some(B::WindsweptForest),
    ],
    [
        Some(B::WindsweptHills),
        Some(B::WindsweptHills),
        Some(B::WindsweptHills),
        Some(B::WindsweptForest),
        Some(B::WindsweptForest),
    ],
    [None; 5],
    [None; 5],
];

impl Builder {
    fn new() -> Self {
        let temps = [sp(-1.0, -0.45), sp(-0.45, -0.15), sp(-0.15, 0.2), sp(0.2, 0.55), sp(0.55, 1.0)];
        Self {
            full: sp(-1.0, 1.0),
            temps,
            humids: [sp(-1.0, -0.35), sp(-0.35, -0.1), sp(-0.1, 0.1), sp(0.1, 0.3), sp(0.3, 1.0)],
            erosions: [
                sp(-1.0, -0.78),
                sp(-0.78, -0.375),
                sp(-0.375, -0.2225),
                sp(-0.2225, 0.05),
                sp(0.05, 0.45),
                sp(0.45, 0.55),
                sp(0.55, 1.0),
            ],
            mushroom: sp(-1.2, -1.05),
            deep_ocean: sp(-1.05, -0.455),
            ocean: sp(-0.455, -0.19),
            coast: sp(-0.19, -0.11),
            near_inland: sp(-0.11, 0.03),
            mid_inland: sp(0.03, 0.3),
            far_inland: sp(0.3, 1.0),
            frozen: temps[0],
            unfrozen: span(temps[1], temps[4]),
            out: Vec::new(),
        }
    }

    fn surface(&mut self, t: P, h: P, c: P, e: P, w: P, biome: Biome) {
        self.out.push(([t, h, c, e, pt(0.0), w], biome));
        self.out.push(([t, h, c, e, pt(1.0), w], biome));
    }

    fn underground(&mut self, t: P, h: P, c: P, e: P, w: P, biome: Biome) {
        self.out.push(([t, h, c, e, sp(0.2, 0.9), w], biome));
    }

    fn bottom(&mut self, t: P, h: P, c: P, e: P, w: P, biome: Biome) {
        self.out.push(([t, h, c, e, pt(1.1), w], biome));
    }

    // ---- pickers (weirdness `neg` == `weirdness.max() < 0`)

    fn middle(t: usize, h: usize, neg: bool) -> Biome {
        if neg { MIDDLE[t][h] } else { MIDDLE_VARIANT[t][h].unwrap_or(MIDDLE[t][h]) }
    }

    fn badlands(h: usize, neg: bool) -> Biome {
        if h < 2 {
            if neg { B::Badlands } else { B::ErodedBadlands }
        } else if h < 3 {
            B::Badlands
        } else {
            B::WoodedBadlands
        }
    }

    fn middle_or_badlands(t: usize, h: usize, neg: bool) -> Biome {
        if t == 4 { Self::badlands(h, neg) } else { Self::middle(t, h, neg) }
    }

    fn middle_or_badlands_or_slope(t: usize, h: usize, neg: bool) -> Biome {
        if t == 0 { Self::slope(t, h, neg) } else { Self::middle_or_badlands(t, h, neg) }
    }

    fn beach(t: usize) -> Biome {
        if t == 0 {
            B::SnowyBeach
        } else if t == 4 {
            B::Desert
        } else {
            B::Beach
        }
    }

    fn plateau(t: usize, h: usize, neg: bool) -> Biome {
        if neg { PLATEAU[t][h] } else { PLATEAU_VARIANT[t][h].unwrap_or(PLATEAU[t][h]) }
    }

    fn peak(t: usize, h: usize, neg: bool) -> Biome {
        if t <= 2 {
            if neg { B::JaggedPeaks } else { B::FrozenPeaks }
        } else if t == 3 {
            B::StonyPeaks
        } else {
            Self::badlands(h, neg)
        }
    }

    fn slope(t: usize, h: usize, neg: bool) -> Biome {
        if t >= 3 {
            Self::plateau(t, h, neg)
        } else if h <= 1 {
            B::SnowySlopes
        } else {
            B::Grove
        }
    }

    fn shattered(t: usize, h: usize, neg: bool) -> Biome {
        SHATTERED[t][h].unwrap_or_else(|| Self::middle(t, h, neg))
    }

    fn windswept_savanna(t: usize, h: usize, neg: bool, fallback: Biome) -> Biome {
        if t > 1 && h < 4 && !neg { B::WindsweptSavanna } else { fallback }
    }

    fn shattered_coast(t: usize, h: usize, neg: bool) -> Biome {
        let biome = if !neg { Self::middle(t, h, neg) } else { Self::beach(t) };
        Self::windswept_savanna(t, h, neg, biome)
    }

    // ---- tables

    fn build(mut self) -> Vec<(Point, Biome)> {
        // Off-coast.
        let full = self.full;
        self.surface(full, full, self.mushroom, full, full, B::MushroomFields);
        for i in 0..5 {
            let t = self.temps[i];
            self.surface(t, full, self.deep_ocean, full, full, OCEANS[0][i]);
            self.surface(t, full, self.ocean, full, full, OCEANS[1][i]);
        }
        // Inland slices by weirdness.
        self.mid(sp(-1.0, -0.93333334));
        self.high(sp(-0.93333334, -0.7666667));
        self.peaks(sp(-0.7666667, -0.56666666));
        self.high(sp(-0.56666666, -0.4));
        self.mid(sp(-0.4, -0.26666668));
        self.low(sp(-0.26666668, -0.05));
        self.valleys(sp(-0.05, 0.05));
        self.low(sp(0.05, 0.26666668));
        self.mid(sp(0.26666668, 0.4));
        self.high(sp(0.4, 0.56666666));
        self.peaks(sp(0.56666666, 0.7666667));
        self.high(sp(0.7666667, 0.93333334));
        self.mid(sp(0.93333334, 1.0));
        // Caves.
        self.underground(full, full, sp(0.8, 1.0), full, full, B::DripstoneCaves);
        self.underground(full, sp(0.7, 1.0), full, full, full, B::LushCaves);
        let (e0, e1) = (self.erosions[0], self.erosions[1]);
        self.bottom(full, full, full, span(e0, e1), full, B::DeepDark);
        self.out
    }

    fn peaks(&mut self, w: P) {
        let neg = w.1 < 0;
        let (coast, near, mid, far) = (self.coast, self.near_inland, self.mid_inland, self.far_inland);
        let e = self.erosions;
        for i in 0..5 {
            for j in 0..5 {
                let (t, h) = (self.temps[i], self.humids[j]);
                let middle = Self::middle(i, j, neg);
                let middle_or_badlands = Self::middle_or_badlands(i, j, neg);
                let mobs = Self::middle_or_badlands_or_slope(i, j, neg);
                let plateau = Self::plateau(i, j, neg);
                let shattered = Self::shattered(i, j, neg);
                let windswept = Self::windswept_savanna(i, j, neg, shattered);
                let peak = Self::peak(i, j, neg);
                self.surface(t, h, span(coast, far), e[0], w, peak);
                self.surface(t, h, span(coast, near), e[1], w, mobs);
                self.surface(t, h, span(mid, far), e[1], w, peak);
                self.surface(t, h, span(coast, near), span(e[2], e[3]), w, middle);
                self.surface(t, h, span(mid, far), e[2], w, plateau);
                self.surface(t, h, mid, e[3], w, middle_or_badlands);
                self.surface(t, h, far, e[3], w, plateau);
                self.surface(t, h, span(coast, far), e[4], w, middle);
                self.surface(t, h, span(coast, near), e[5], w, windswept);
                self.surface(t, h, span(mid, far), e[5], w, shattered);
                self.surface(t, h, span(coast, far), e[6], w, middle);
            }
        }
    }

    fn high(&mut self, w: P) {
        let neg = w.1 < 0;
        let (coast, near, mid, far) = (self.coast, self.near_inland, self.mid_inland, self.far_inland);
        let e = self.erosions;
        for i in 0..5 {
            for j in 0..5 {
                let (t, h) = (self.temps[i], self.humids[j]);
                let middle = Self::middle(i, j, neg);
                let middle_or_badlands = Self::middle_or_badlands(i, j, neg);
                let mobs = Self::middle_or_badlands_or_slope(i, j, neg);
                let plateau = Self::plateau(i, j, neg);
                let shattered = Self::shattered(i, j, neg);
                let windswept = Self::windswept_savanna(i, j, neg, shattered);
                let slope = Self::slope(i, j, neg);
                let peak = Self::peak(i, j, neg);
                self.surface(t, h, coast, span(e[0], e[1]), w, middle);
                self.surface(t, h, near, e[0], w, slope);
                self.surface(t, h, span(mid, far), e[0], w, peak);
                self.surface(t, h, near, e[1], w, mobs);
                self.surface(t, h, span(mid, far), e[1], w, slope);
                self.surface(t, h, span(coast, near), span(e[2], e[3]), w, middle);
                self.surface(t, h, span(mid, far), e[2], w, plateau);
                self.surface(t, h, mid, e[3], w, middle_or_badlands);
                self.surface(t, h, far, e[3], w, plateau);
                self.surface(t, h, span(coast, far), e[4], w, middle);
                self.surface(t, h, span(coast, near), e[5], w, windswept);
                self.surface(t, h, span(mid, far), e[5], w, shattered);
                self.surface(t, h, span(coast, far), e[6], w, middle);
            }
        }
    }

    fn mid(&mut self, w: P) {
        let neg = w.1 < 0;
        let (coast, near, mid, far) = (self.coast, self.near_inland, self.mid_inland, self.far_inland);
        let (full, e) = (self.full, self.erosions);
        let t = self.temps;
        self.surface(full, full, coast, span(e[0], e[2]), w, B::StonyShore);
        self.surface(span(t[1], t[2]), full, span(near, far), e[6], w, B::Swamp);
        self.surface(span(t[3], t[4]), full, span(near, far), e[6], w, B::MangroveSwamp);
        for i in 0..5 {
            for j in 0..5 {
                let (tp, h) = (self.temps[i], self.humids[j]);
                let middle = Self::middle(i, j, neg);
                let middle_or_badlands = Self::middle_or_badlands(i, j, neg);
                let mobs = Self::middle_or_badlands_or_slope(i, j, neg);
                let shattered = Self::shattered(i, j, neg);
                let plateau = Self::plateau(i, j, neg);
                let beach = Self::beach(i);
                let windswept = Self::windswept_savanna(i, j, neg, shattered);
                let shattered_coast = Self::shattered_coast(i, j, neg);
                let slope = Self::slope(i, j, neg);
                self.surface(tp, h, span(near, far), e[0], w, slope);
                self.surface(tp, h, span(near, mid), e[1], w, mobs);
                self.surface(tp, h, far, e[1], w, if i == 0 { slope } else { plateau });
                self.surface(tp, h, near, e[2], w, middle);
                self.surface(tp, h, mid, e[2], w, middle_or_badlands);
                self.surface(tp, h, far, e[2], w, plateau);
                self.surface(tp, h, span(coast, near), e[3], w, middle);
                self.surface(tp, h, span(mid, far), e[3], w, middle_or_badlands);
                if neg {
                    self.surface(tp, h, coast, e[4], w, beach);
                    self.surface(tp, h, span(near, far), e[4], w, middle);
                } else {
                    self.surface(tp, h, span(coast, far), e[4], w, middle);
                }
                self.surface(tp, h, coast, e[5], w, shattered_coast);
                self.surface(tp, h, near, e[5], w, windswept);
                self.surface(tp, h, span(mid, far), e[5], w, shattered);
                if neg {
                    self.surface(tp, h, coast, e[6], w, beach);
                } else {
                    self.surface(tp, h, coast, e[6], w, middle);
                }
                if i == 0 {
                    self.surface(tp, h, span(near, far), e[6], w, middle);
                }
            }
        }
    }

    fn low(&mut self, w: P) {
        let neg = w.1 < 0;
        let (coast, near, mid, far) = (self.coast, self.near_inland, self.mid_inland, self.far_inland);
        let (full, e) = (self.full, self.erosions);
        let t = self.temps;
        self.surface(full, full, coast, span(e[0], e[2]), w, B::StonyShore);
        self.surface(span(t[1], t[2]), full, span(near, far), e[6], w, B::Swamp);
        self.surface(span(t[3], t[4]), full, span(near, far), e[6], w, B::MangroveSwamp);
        for i in 0..5 {
            for j in 0..5 {
                let (tp, h) = (self.temps[i], self.humids[j]);
                let middle = Self::middle(i, j, neg);
                let middle_or_badlands = Self::middle_or_badlands(i, j, neg);
                let mobs = Self::middle_or_badlands_or_slope(i, j, neg);
                let beach = Self::beach(i);
                let shattered = Self::shattered(i, j, neg);
                let windswept = Self::windswept_savanna(i, j, neg, shattered);
                let shattered_coast = Self::shattered_coast(i, j, neg);
                self.surface(tp, h, near, span(e[0], e[1]), w, middle_or_badlands);
                self.surface(tp, h, span(mid, far), span(e[0], e[1]), w, mobs);
                self.surface(tp, h, near, span(e[2], e[3]), w, middle);
                self.surface(tp, h, span(mid, far), span(e[2], e[3]), w, middle_or_badlands);
                self.surface(tp, h, coast, span(e[3], e[4]), w, beach);
                self.surface(tp, h, span(near, far), e[4], w, middle);
                self.surface(tp, h, coast, e[5], w, shattered_coast);
                self.surface(tp, h, near, e[5], w, windswept);
                self.surface(tp, h, span(mid, far), e[5], w, shattered);
                self.surface(tp, h, coast, e[6], w, beach);
                if i == 0 {
                    self.surface(tp, h, span(near, far), e[6], w, middle);
                }
            }
        }
    }

    fn valleys(&mut self, w: P) {
        let neg = w.1 < 0;
        let (coast, near, mid, far) = (self.coast, self.near_inland, self.mid_inland, self.far_inland);
        let (full, e, frozen, unfrozen) = (self.full, self.erosions, self.frozen, self.unfrozen);
        let t = self.temps;
        let (coast_frozen, coast_river) =
            if neg { (B::StonyShore, B::StonyShore) } else { (B::FrozenRiver, B::River) };
        self.surface(frozen, full, coast, span(e[0], e[1]), w, coast_frozen);
        self.surface(unfrozen, full, coast, span(e[0], e[1]), w, coast_river);
        self.surface(frozen, full, near, span(e[0], e[1]), w, B::FrozenRiver);
        self.surface(unfrozen, full, near, span(e[0], e[1]), w, B::River);
        self.surface(frozen, full, span(coast, far), span(e[2], e[5]), w, B::FrozenRiver);
        self.surface(unfrozen, full, span(coast, far), span(e[2], e[5]), w, B::River);
        self.surface(frozen, full, coast, e[6], w, B::FrozenRiver);
        self.surface(unfrozen, full, coast, e[6], w, B::River);
        self.surface(span(t[1], t[2]), full, span(near, far), e[6], w, B::Swamp);
        self.surface(span(t[3], t[4]), full, span(near, far), e[6], w, B::MangroveSwamp);
        self.surface(frozen, full, span(near, far), e[6], w, B::FrozenRiver);
        for i in 0..5 {
            for j in 0..5 {
                let (tp, h) = (self.temps[i], self.humids[j]);
                let middle = Self::middle(i, j, neg);
                self.surface(tp, h, span(mid, far), span(e[0], e[1]), w, middle);
            }
        }
    }
}

// ------------------------------------------------------------------ search tree

const LEAF: usize = 8;

struct Node {
    lo: [i64; 6],
    hi: [i64; 6],
    /// `Leaf`: entry indices; inner: child node indices.
    items: Vec<usize>,
    leaf: bool,
}

pub struct BiomeTree {
    entries: Vec<(Point, Biome)>,
    nodes: Vec<Node>,
    root: usize,
}

fn dist(p: P, t: i64) -> i64 {
    let d1 = t - p.1;
    let d2 = p.0 - t;
    if d1 > 0 { d1 } else { d2.max(0) }
}

impl BiomeTree {
    fn new(entries: Vec<(Point, Biome)>) -> Self {
        let mut tree = Self { entries, nodes: Vec::new(), root: 0 };
        let all: Vec<usize> = (0..tree.entries.len()).collect();
        tree.root = tree.build(all);
        tree
    }

    fn bounds_of_entries(&self, ids: &[usize]) -> ([i64; 6], [i64; 6]) {
        let mut lo = [i64::MAX; 6];
        let mut hi = [i64::MIN; 6];
        for &i in ids {
            for d in 0..6 {
                lo[d] = lo[d].min(self.entries[i].0[d].0);
                hi[d] = hi[d].max(self.entries[i].0[d].1);
            }
        }
        (lo, hi)
    }

    fn build(&mut self, mut ids: Vec<usize>) -> usize {
        if ids.len() <= LEAF {
            let (lo, hi) = self.bounds_of_entries(&ids);
            self.nodes.push(Node { lo, hi, items: ids, leaf: true });
            return self.nodes.len() - 1;
        }
        // Split along the dimension with the widest spread of centres.
        let mut best = (0, i64::MIN);
        for d in 0..6 {
            let (mut mn, mut mx) = (i64::MAX, i64::MIN);
            for &i in &ids {
                let c = self.entries[i].0[d].0 + self.entries[i].0[d].1;
                mn = mn.min(c);
                mx = mx.max(c);
            }
            if mx - mn > best.1 {
                best = (d, mx - mn);
            }
        }
        let d = best.0;
        ids.sort_by_key(|&i| self.entries[i].0[d].0 + self.entries[i].0[d].1);
        let right = ids.split_off(ids.len() / 2);
        let a = self.build(ids);
        let b = self.build(right);
        let mut lo = [i64::MAX; 6];
        let mut hi = [i64::MIN; 6];
        for &c in &[a, b] {
            for k in 0..6 {
                lo[k] = lo[k].min(self.nodes[c].lo[k]);
                hi[k] = hi[k].max(self.nodes[c].hi[k]);
            }
        }
        self.nodes.push(Node { lo, hi, items: vec![a, b], leaf: false });
        self.nodes.len() - 1
    }

    fn node_bound(&self, n: usize, target: &[i64; 6]) -> i64 {
        let node = &self.nodes[n];
        let mut sum = 0;
        for d in 0..6 {
            let x = dist(P(node.lo[d], node.hi[d]), target[d]);
            sum += x * x;
        }
        sum
    }

    fn search(&self, n: usize, target: &[i64; 6], best: &mut (i64, usize)) {
        let node = &self.nodes[n];
        if node.leaf {
            for &i in &node.items {
                let mut sum = 0;
                for d in 0..6 {
                    let x = dist(self.entries[i].0[d], target[d]);
                    sum += x * x;
                    if sum >= best.0 {
                        break;
                    }
                }
                if sum < best.0 {
                    *best = (sum, i);
                }
            }
            return;
        }
        let (a, b) = (node.items[0], node.items[1]);
        let (ba, bb) = (self.node_bound(a, target), self.node_bound(b, target));
        let ((first, bf), (second, bs)) = if ba <= bb { ((a, ba), (b, bb)) } else { ((b, bb), (a, ba)) };
        if bf < best.0 {
            self.search(first, target, best);
        }
        if bs < best.0 {
            self.search(second, target, best);
        }
    }

    /// Biome of the entry nearest to `target` (quantised temperature, humidity, continentalness,
    /// erosion, depth, weirdness).
    pub fn find(&self, target: &[i64; 6]) -> Biome {
        let mut best = (i64::MAX, 0);
        self.search(self.root, target, &mut best);
        self.entries[best.1].1
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }
}

pub fn tree() -> &'static BiomeTree {
    static TREE: OnceLock<BiomeTree> = OnceLock::new();
    TREE.get_or_init(|| BiomeTree::new(Builder::new().build()))
}

// ------------------------------------------------------------------ sampling + caches

pub const BIOME_CELLS_Y: usize = (super::HEIGHT / 4) as usize;
const UNKNOWN: u8 = 255;

/// Lazily filled 4x4x96 biome cells of one chunk (`[(qy * 4 + qz) * 4 + qx]`).
pub struct ChunkBiomes {
    router: Arc<super::NoiseRouter>,
    chunk_x: i32,
    chunk_z: i32,
    cells: Vec<std::cell::Cell<u8>>,
    /// Quantised `[temperature, humidity, continentalness, erosion, weirdness]` per quart column.
    cols: [std::cell::Cell<Option<[i64; 5]>>; 16],
}

/// How much smaller than vanilla the temperature/humidity biome regions are (1 = vanilla).
pub const BIOME_ZOOM: i32 = 1;

impl ChunkBiomes {
    fn new(chunk_x: i32, chunk_z: i32) -> Self {
        Self {
            router: super::router(),
            chunk_x,
            chunk_z,
            cells: (0..16 * BIOME_CELLS_Y).map(|_| std::cell::Cell::new(UNKNOWN)).collect(),
            cols: std::array::from_fn(|_| std::cell::Cell::new(None)),
        }
    }

    fn column_values(&self, qx: usize, qz: usize) -> [i64; 5] {
        if let Some(v) = self.cols[qz * 4 + qx].get() {
            return v;
        }
        let (bx, bz) = (self.chunk_x * 16 + qx as i32 * 4, self.chunk_z * 16 + qz as i32 * 4);
        let r = &self.router;
        let f = |name: &str| q(r.sample(name, bx, 0, bz) as f32);
        // Temperature and humidity are sampled on a zoomed coordinate so biomes are
        // BIOME_ZOOM times smaller than vanilla; continents/erosion/ridges stay at the real
        // position because they also shape the terrain.
        let (zx, zz) = (bx.saturating_mul(BIOME_ZOOM), bz.saturating_mul(BIOME_ZOOM));
        let g = |name: &str| q(r.sample(name, zx, 0, zz) as f32);
        let v = [g("temperature"), g("vegetation"), f("continents"), f("erosion"), f("ridges")];
        self.cols[qz * 4 + qx].set(Some(v));
        v
    }

    /// Biome of cell `(qx, qy, qz)`; `qy` is `(y - MIN_Y) >> 2`.
    pub fn cell(&self, qx: usize, qy: usize, qz: usize) -> Biome {
        let at = (qy * 4 + qz) * 4 + qx;
        if self.cells[at].get() != UNKNOWN {
            return Biome::ALL[self.cells[at].get() as usize];
        }
        let c = self.column_values(qx, qz);
        let (bx, by, bz) = (
            self.chunk_x * 16 + qx as i32 * 4,
            super::MIN_Y + qy as i32 * 4,
            self.chunk_z * 16 + qz as i32 * 4,
        );
        let depth = q(self.router.sample("depth", bx, by, bz) as f32);
        let biome = tree().find(&[c[0], c[1], c[2], c[3], depth, c[4]]);
        self.cells[at].set(Biome::ALL.iter().position(|b| *b == biome).unwrap() as u8);
        biome
    }

    /// All cells, in vanilla `(y << 4) | (z << 2) | x` order, as registry ids.
    pub fn registry_ids(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(16 * BIOME_CELLS_Y);
        for qy in 0..BIOME_CELLS_Y {
            for qz in 0..4 {
                for qx in 0..4 {
                    out.push(self.cell(qx, qy, qz).registry_id());
                }
            }
        }
        out
    }
}

const CACHE: usize = 1024;

pub fn chunk(chunk_x: i32, chunk_z: i32) -> Arc<Mutex<ChunkBiomes>> {
    static C: super::memo::SeededMemo<(i32, i32), Arc<Mutex<ChunkBiomes>>> = super::memo::SeededMemo::new(CACHE);
    C.get_or_init((chunk_x, chunk_z), || Arc::new(Mutex::new(ChunkBiomes::new(chunk_x, chunk_z))))
}

/// Biome at a block position (resolution: its 4x4x4 cell, like the stored chunk biomes).
pub fn biome_at(x: i32, y: i32, z: i32) -> Biome {
    let y = y.clamp(super::MIN_Y, super::MIN_Y + super::HEIGHT - 1);
    let c = chunk(x.div_euclid(16), z.div_euclid(16));
    let guard = c.lock().unwrap_or_else(|e| e.into_inner());
    guard.cell(
        (x.rem_euclid(16) >> 2) as usize,
        ((y - super::MIN_Y) >> 2) as usize,
        (z.rem_euclid(16) >> 2) as usize,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_is_complete_and_searches_find_biomes() {
        assert!(tree().len() > 1000);
        // Mid-weirdness, mid-everything temperate flatland.
        let t = [q(0.0), q(0.0), q(0.3), q(0.3), 0, q(0.0)];
        let b = tree().find(&t);
        assert!(!b.is_ocean() && !b.is_cave(), "{b:?}");
        // Deep ocean continentalness.
        assert!(tree().find(&[q(0.0), 0, q(-0.8), 0, 0, 0]).is_ocean());
        // Mushroom islands at extreme negative continentalness.
        assert_eq!(tree().find(&[q(0.0), 0, q(-1.1), 0, 0, 0]), Biome::MushroomFields);
        // Underground biomes by depth.
        assert_eq!(tree().find(&[q(0.0), q(0.9), q(0.5), q(0.6), q(0.5), 0]), Biome::LushCaves);
        assert_eq!(tree().find(&[q(0.0), q(0.0), q(0.9), q(0.6), q(0.5), 0]), Biome::DripstoneCaves);
        assert_eq!(tree().find(&[q(0.0), q(0.0), q(0.0), q(-0.9), q(1.1), 0]), Biome::DeepDark);
    }

    #[test]
    fn tree_matches_brute_force() {
        let t = tree();
        let mut seed = 12345_u64;
        let mut next = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((seed >> 33) as i64 % 24000) - 12000
        };
        for _ in 0..300 {
            let target = [next(), next(), next() / 2 - 1500, next(), next().abs() / 2, next()];
            let mut best = (i64::MAX, 0);
            for (i, (p, _)) in t.entries.iter().enumerate() {
                let mut sum = 0;
                for d in 0..6 {
                    let x = dist(p[d], target[d]);
                    sum += x * x;
                }
                if sum < best.0 {
                    best = (sum, i);
                }
            }
            // Fitness (not necessarily the same entry on ties) must be equal.
            let found = t.find(&target);
            let mut fit = i64::MAX;
            for (p, b) in t.entries.iter() {
                if *b == found {
                    let mut sum = 0;
                    for d in 0..6 {
                        let x = dist(p[d], target[d]);
                        sum += x * x;
                    }
                    fit = fit.min(sum);
                }
            }
            assert_eq!(fit, best.0);
        }
    }

    #[test]
    fn world_biomes_cover_many_kinds() {
        let mut seen = std::collections::HashSet::new();
        for x in (-4000..4000).step_by(200) {
            for z in (-4000..4000).step_by(200) {
                seen.insert(biome_at(x, 70, z));
            }
        }
        assert!(seen.len() >= 10, "{seen:?}");
    }
}

/// The biome source's distinct biomes in parameter-list order (vanilla `possibleBiomes`), used to
/// order decoration features like `FeatureSorter`.
pub fn biome_order() -> Vec<Biome> {
    let mut seen = Vec::new();
    for (_, b) in &tree().entries {
        if !seen.contains(b) {
            seen.push(*b);
        }
    }
    seen
}
