//! Structure templates (`data/minecraft/structure/**.nbt`): loading from the bundled pack,
//! rotation / mirror of positions and block states, and bounding boxes.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock},
};

use super::nbt::{self, Nbt};
use crate::blocks::{self, BlockDef};

static PACK: &[u8] = include_bytes!("../structures_data/templates.pack");

// ---------------------------------------------------------------- java.util.Random

/// `java.util.Random` / `LegacyRandomSource` with the helpers structure code needs.
#[derive(Clone, Debug)]
pub struct JRandom {
    seed: u64,
}

impl JRandom {
    const MASK: u64 = (1 << 48) - 1;

    pub fn new(seed: i64) -> Self {
        Self { seed: (seed as u64 ^ 0x5_DEEC_E66D) & Self::MASK }
    }

    pub fn set_seed(&mut self, seed: i64) {
        self.seed = (seed as u64 ^ 0x5_DEEC_E66D) & Self::MASK;
    }

    fn next(&mut self, bits: u32) -> i32 {
        self.seed = (self.seed.wrapping_mul(0x5_DEEC_E66D).wrapping_add(0xB)) & Self::MASK;
        (self.seed >> (48 - bits)) as i32
    }

    pub fn next_int(&mut self) -> i32 {
        self.next(32)
    }

    pub fn next_int_bound(&mut self, bound: i32) -> i32 {
        if bound <= 0 {
            return 0;
        }
        if bound & (bound - 1) == 0 {
            return ((i64::from(bound) * i64::from(self.next(31))) >> 31) as i32;
        }
        loop {
            let bits = self.next(31);
            let value = bits % bound;
            if bits.wrapping_sub(value).wrapping_add(bound - 1) >= 0 {
                return value;
            }
        }
    }

    /// `Mth.randomBetweenInclusive`.
    pub fn between(&mut self, min: i32, max: i32) -> i32 {
        self.next_int_bound(max - min + 1) + min
    }

    pub fn next_long(&mut self) -> i64 {
        (i64::from(self.next(32)) << 32).wrapping_add(i64::from(self.next(32)))
    }

    pub fn next_boolean(&mut self) -> bool {
        self.next(1) != 0
    }

    pub fn next_float(&mut self) -> f32 {
        self.next(24) as f32 * 5.960_464_5e-8
    }

    pub fn next_double(&mut self) -> f64 {
        let hi = (self.next(26) as i64) << 27;
        (hi + i64::from(self.next(27))) as f64 * 1.110_223_024_625_156_5e-16
    }

    /// `Util.shuffle` (Fisher-Yates from the end).
    pub fn shuffle<T>(&mut self, list: &mut [T]) {
        let mut i = list.len();
        while i > 1 {
            let j = self.next_int_bound(i as i32) as usize;
            list.swap(i - 1, j);
            i -= 1;
        }
    }

    /// `WorldgenRandom.setLargeFeatureSeed`.
    pub fn large_feature_seed(world_seed: i64, chunk_x: i32, chunk_z: i32) -> Self {
        let mut r = JRandom::new(world_seed);
        let l = r.next_long();
        let m = r.next_long();
        let n = (i64::from(chunk_x).wrapping_mul(l)) ^ (i64::from(chunk_z).wrapping_mul(m)) ^ world_seed;
        JRandom::new(n)
    }

    /// `WorldgenRandom.setLargeFeatureWithSalt`.
    pub fn large_feature_with_salt(world_seed: i64, x: i32, z: i32, salt: i32) -> Self {
        let n = i64::from(x)
            .wrapping_mul(341_873_128_712)
            .wrapping_add(i64::from(z).wrapping_mul(132_897_987_541))
            .wrapping_add(world_seed)
            .wrapping_add(i64::from(salt));
        JRandom::new(n)
    }
}

// ---------------------------------------------------------------- geometry

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Rotation {
    None,
    Cw90,
    Cw180,
    Ccw90,
}

impl Rotation {
    pub const ALL: [Rotation; 4] = [Rotation::None, Rotation::Cw90, Rotation::Cw180, Rotation::Ccw90];

    pub fn steps(self) -> usize {
        match self {
            Rotation::None => 0,
            Rotation::Cw90 => 1,
            Rotation::Cw180 => 2,
            Rotation::Ccw90 => 3,
        }
    }

    pub fn from_steps(n: usize) -> Rotation {
        Self::ALL[n % 4]
    }

    /// `Rotation.getRandom`.
    pub fn random(r: &mut JRandom) -> Rotation {
        Self::ALL[r.next_int_bound(4) as usize]
    }

    pub fn shuffled(r: &mut JRandom) -> [Rotation; 4] {
        let mut all = Self::ALL;
        r.shuffle(&mut all);
        all
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Mirror {
    None,
    LeftRight,
    FrontBack,
}

/// `StructureTemplate.transform`: mirror, then rotate around `pivot`.
pub fn transform(p: [i32; 3], mirror: Mirror, rot: Rotation, pivot: [i32; 3]) -> [i32; 3] {
    let (mut x, y, mut z) = (p[0], p[1], p[2]);
    match mirror {
        Mirror::LeftRight => z = -z,
        Mirror::FrontBack => x = -x,
        Mirror::None => {}
    }
    let (px, pz) = (pivot[0], pivot[2]);
    match rot {
        Rotation::None => [x, y, z],
        Rotation::Cw90 => [px + pz - z, y, pz - px + x],
        Rotation::Cw180 => [px + px - x, y, pz + pz - z],
        Rotation::Ccw90 => [px - pz + z, y, px + pz - x],
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct BBox {
    pub min: [i32; 3],
    pub max: [i32; 3],
}

impl BBox {
    pub fn from_corners(a: [i32; 3], b: [i32; 3]) -> Self {
        BBox {
            min: [a[0].min(b[0]), a[1].min(b[1]), a[2].min(b[2])],
            max: [a[0].max(b[0]), a[1].max(b[1]), a[2].max(b[2])],
        }
    }

    pub fn moved(&self, d: [i32; 3]) -> Self {
        BBox {
            min: [self.min[0] + d[0], self.min[1] + d[1], self.min[2] + d[2]],
            max: [self.max[0] + d[0], self.max[1] + d[1], self.max[2] + d[2]],
        }
    }

    pub fn span(&self, axis: usize) -> i32 {
        self.max[axis] - self.min[axis] + 1
    }

    pub fn contains(&self, p: [i32; 3]) -> bool {
        (0..3).all(|a| p[a] >= self.min[a] && p[a] <= self.max[a])
    }

    pub fn intersects(&self, o: &BBox) -> bool {
        (0..3).all(|a| self.min[a] <= o.max[a] && o.min[a] <= self.max[a])
    }

    pub fn intersects_xz(&self, min_x: i32, min_z: i32, max_x: i32, max_z: i32) -> bool {
        self.min[0] <= max_x && min_x <= self.max[0] && self.min[2] <= max_z && min_z <= self.max[2]
    }

    pub fn encapsulate(&mut self, p: [i32; 3]) {
        for a in 0..3 {
            self.min[a] = self.min[a].min(p[a]);
            self.max[a] = self.max[a].max(p[a]);
        }
    }

    pub fn center(&self) -> [i32; 3] {
        [
            self.min[0] + (self.max[0] - self.min[0] + 1) / 2,
            self.min[1] + (self.max[1] - self.min[1] + 1) / 2,
            self.min[2] + (self.max[2] - self.min[2] + 1) / 2,
        ]
    }
}

// ---------------------------------------------------------------- directions

/// Horizontal directions in clockwise order, then up and down.
pub const DIR_NAMES: [&str; 6] = ["north", "east", "south", "west", "up", "down"];

pub fn dir_index(name: &str) -> Option<usize> {
    DIR_NAMES.iter().position(|n| *n == name)
}

pub fn rotate_dir(d: usize, rot: Rotation) -> usize {
    if d < 4 { (d + rot.steps()) % 4 } else { d }
}

pub fn mirror_dir(d: usize, mirror: Mirror) -> usize {
    match (mirror, d) {
        (Mirror::LeftRight, 0) => 2,
        (Mirror::LeftRight, 2) => 0,
        (Mirror::FrontBack, 1) => 3,
        (Mirror::FrontBack, 3) => 1,
        _ => d,
    }
}

/// Unit step of a direction index (`north` = -z).
pub fn dir_step(d: usize) -> [i32; 3] {
    match d {
        0 => [0, 0, -1],
        1 => [1, 0, 0],
        2 => [0, 0, 1],
        3 => [-1, 0, 0],
        4 => [0, 1, 0],
        _ => [0, -1, 0],
    }
}

// ---------------------------------------------------------------- template

#[derive(Clone, Debug, PartialEq)]
pub struct PaletteEntry {
    pub name: String,
    pub props: Vec<(String, String)>,
}

#[derive(Clone, Debug)]
pub struct TBlock {
    pub pos: [i32; 3],
    pub state: usize,
    pub nbt: Option<Nbt>,
}

#[derive(Clone, Debug)]
pub struct TEntity {
    pub pos: [f64; 3],
    pub block_pos: [i32; 3],
    pub nbt: Nbt,
}

#[derive(Clone, Debug)]
pub struct Jigsaw {
    pub pos: [i32; 3],
    pub front: usize,
    pub top: usize,
    pub name: String,
    pub target: String,
    pub pool: String,
    pub final_state: String,
    pub rollable: bool,
    pub selection_priority: i32,
}

impl Jigsaw {
    pub fn rotated(&self, rot: Rotation, pos: [i32; 3]) -> Jigsaw {
        let mut j = self.clone();
        j.pos = transform(pos_add(self.pos, [0, 0, 0]), Mirror::None, rot, [0, 0, 0]);
        j.pos = pos_add(j.pos, pos);
        j.front = rotate_dir(self.front, rot);
        j.top = rotate_dir(self.top, rot);
        j
    }
}

pub fn pos_add(a: [i32; 3], b: [i32; 3]) -> [i32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

#[derive(Debug)]
pub struct Template {
    pub size: [i32; 3],
    pub palettes: Vec<Vec<PaletteEntry>>,
    pub blocks: Vec<TBlock>,
    pub entities: Vec<TEntity>,
    pub jigsaws: Vec<Jigsaw>,
}

fn int3(n: Option<&Nbt>) -> Option<[i32; 3]> {
    let l = n?.as_list()?;
    Some([l.first()?.as_i32()?, l.get(1)?.as_i32()?, l.get(2)?.as_i32()?])
}

fn strip_ns(s: &str) -> &str {
    s.strip_prefix("minecraft:").unwrap_or(s)
}

fn parse_palette(list: &[Nbt]) -> Vec<PaletteEntry> {
    list.iter()
        .map(|e| PaletteEntry {
            name: strip_ns(e.str_of("Name").unwrap_or("air")).to_owned(),
            props: match e.get("Properties") {
                Some(Nbt::Compound(p)) => p
                    .iter()
                    .filter_map(|(k, v)| v.as_str().map(|v| (k.clone(), v.to_owned())))
                    .collect(),
                _ => Vec::new(),
            },
        })
        .collect()
}

impl Template {
    pub fn from_nbt(root: &Nbt) -> Option<Template> {
        let size = int3(root.get("size"))?;
        let palettes = if let Some(p) = root.get("palette").and_then(Nbt::as_list) {
            vec![parse_palette(p)]
        } else {
            root.get("palettes")?
                .as_list()?
                .iter()
                .filter_map(|p| p.as_list().map(parse_palette))
                .collect()
        };
        if palettes.is_empty() {
            return None;
        }
        let mut blocks = Vec::new();
        for b in root.get("blocks")?.as_list()? {
            blocks.push(TBlock {
                pos: int3(b.get("pos"))?,
                state: b.get("state")?.as_i32()? as usize,
                nbt: b.get("nbt").cloned(),
            });
        }
        let mut entities = Vec::new();
        if let Some(list) = root.get("entities").and_then(Nbt::as_list) {
            for e in list {
                let p = e.get("pos").and_then(Nbt::as_list);
                let pos = match p {
                    Some(l) if l.len() == 3 => [l[0].as_f64()?, l[1].as_f64()?, l[2].as_f64()?],
                    _ => continue,
                };
                entities.push(TEntity {
                    pos,
                    block_pos: int3(e.get("blockPos")).unwrap_or([pos[0] as i32, pos[1] as i32, pos[2] as i32]),
                    nbt: e.get("nbt").cloned().unwrap_or(Nbt::Compound(Vec::new())),
                });
            }
        }
        let mut jigsaws = Vec::new();
        let first = &palettes[0];
        for b in &blocks {
            let Some(entry) = first.get(b.state) else { continue };
            if entry.name != "jigsaw" {
                continue;
            }
            let orientation = entry.props.iter().find(|(k, _)| k == "orientation").map_or("north_up", |(_, v)| v.as_str());
            let (f, t) = orientation.split_once('_').unwrap_or(("north", "up"));
            let front = dir_index(f).unwrap_or(0);
            let nbt = b.nbt.as_ref();
            let s = |k: &str| nbt.and_then(|n| n.str_of(k)).map(|v| v.to_owned());
            let joint = s("joint");
            jigsaws.push(Jigsaw {
                pos: b.pos,
                front,
                top: dir_index(t).unwrap_or(4),
                name: s("name").unwrap_or_else(|| "minecraft:empty".into()),
                target: s("target").unwrap_or_else(|| "minecraft:empty".into()),
                pool: s("pool").unwrap_or_else(|| "minecraft:empty".into()),
                final_state: s("final_state").unwrap_or_else(|| "minecraft:air".into()),
                rollable: match joint.as_deref() {
                    Some("rollable") => true,
                    Some("aligned") => false,
                    _ => front >= 4,
                },
                selection_priority: nbt.and_then(|n| n.get("selection_priority")).and_then(Nbt::as_i32).unwrap_or(0),
            });
        }
        Some(Template { size, palettes, blocks, entities, jigsaws })
    }

    /// Bounding box when placed at `pos` with `rot` around `pivot`.
    pub fn bbox(&self, rot: Rotation, pivot: [i32; 3], pos: [i32; 3]) -> BBox {
        let a = transform([0, 0, 0], Mirror::None, rot, pivot);
        let b = transform([self.size[0] - 1, self.size[1] - 1, self.size[2] - 1], Mirror::None, rot, pivot);
        BBox::from_corners(pos_add(a, pos), pos_add(b, pos))
    }

    /// Jigsaws of the first palette moved to `pos` after rotation.
    pub fn jigsaws_at(&self, rot: Rotation, pos: [i32; 3]) -> Vec<Jigsaw> {
        self.jigsaws.iter().map(|j| j.rotated(rot, pos)).collect()
    }
}

// ---------------------------------------------------------------- pack / cache

fn pack_index() -> &'static HashMap<&'static str, &'static [u8]> {
    static INDEX: OnceLock<HashMap<&'static str, &'static [u8]>> = OnceLock::new();
    INDEX.get_or_init(|| {
        let mut map = HashMap::new();
        let mut at = 0;
        let rd32 = |at: usize| u32::from_be_bytes(PACK[at..at + 4].try_into().unwrap()) as usize;
        let n = rd32(0);
        at += 4;
        for _ in 0..n {
            let nl = u16::from_be_bytes(PACK[at..at + 2].try_into().unwrap()) as usize;
            at += 2;
            let name = std::str::from_utf8(&PACK[at..at + nl]).unwrap();
            at += nl;
            let len = rd32(at);
            at += 4;
            map.insert(name, &PACK[at..at + len]);
            at += len;
        }
        map
    })
}

/// Names of every bundled template.
pub fn template_names() -> Vec<&'static str> {
    let mut v: Vec<_> = pack_index().keys().copied().collect();
    v.sort_unstable();
    v
}

/// Loads (and caches) a template by name, e.g. `village/plains/houses/plains_small_house_1`.
pub fn load(name: &str) -> Option<Arc<Template>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Option<Arc<Template>>>>> = OnceLock::new();
    let name = strip_ns(name);
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(found) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(name) {
        return found.clone();
    }
    let parsed = pack_index().get(name).and_then(|bytes| match nbt::read_gzip(bytes) {
        Ok((_, root)) => Template::from_nbt(&root).map(Arc::new),
        Err(e) => {
            tracing::warn!("structure template {name}: {e}");
            None
        }
    });
    if parsed.is_none() {
        tracing::warn!("structure template {name} is missing");
    }
    cache.lock().unwrap_or_else(|e| e.into_inner()).insert(name.to_owned(), parsed.clone());
    parsed
}

// ---------------------------------------------------------------- block states

fn block_by_name(name: &str) -> Option<&'static BlockDef> {
    static MAP: OnceLock<HashMap<&'static str, &'static BlockDef>> = OnceLock::new();
    let map = MAP.get_or_init(|| {
        let mut m = HashMap::new();
        let mut state = 0;
        while let Some(def) = blocks::by_state(state) {
            m.insert(def.name, def);
            state = def.max_state + 1;
        }
        m
    });
    map.get(strip_ns(name)).copied()
}

/// State id of `name[props]` (unlisted properties keep their defaults); `None` for unknown blocks.
pub fn state_of(name: &str, props: &[(String, String)]) -> Option<u32> {
    let def = block_by_name(name)?;
    if props.is_empty() {
        return Some(def.default_state);
    }
    let pairs: Vec<(&str, &str)> = props.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    Some(def.state_with(&pairs))
}

/// Parses `minecraft:oak_log[axis=x]`.
pub fn parse_state(text: &str) -> Option<u32> {
    let text = strip_ns(text.trim());
    let (name, props) = match text.split_once('[') {
        Some((n, rest)) => {
            let props = rest
                .trim_end_matches(']')
                .split(',')
                .filter_map(|kv| kv.split_once('='))
                .map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned()))
                .collect();
            (n, props)
        }
        None => (text, Vec::new()),
    };
    state_of(name, &props)
}

const SIDE_PROPS: [&str; 4] = ["north", "east", "south", "west"];

fn rotate_word(word: &str, rot: Rotation, mirror: Mirror) -> String {
    match dir_index(word) {
        Some(d) if d < 4 => DIR_NAMES[rotate_dir(mirror_dir(d, mirror), rot)].to_owned(),
        _ => word.to_owned(),
    }
}

/// Rotates / mirrors a block state (facing, axis, rotation, connection sides, rail shape, hinge, chest type).
pub fn transform_state(state: u32, rot: Rotation, mirror: Mirror) -> u32 {
    if rot == Rotation::None && mirror == Mirror::None {
        return state;
    }
    let Some(def) = blocks::by_state(state) else { return state };
    let mut out: Vec<(&str, String)> = Vec::new();
    let mut sides: [Option<&'static str>; 4] = [None; 4];
    let mut has_sides = false;
    for prop in def.props {
        let Some(value) = def.prop_value(state, prop.name) else { continue };
        match prop.name {
            "facing" => out.push(("facing", rotate_word(value, rot, mirror))),
            "axis" => {
                let swap = rot.steps() % 2 == 1;
                let v = match (value, swap) {
                    ("x", true) => "z",
                    ("z", true) => "x",
                    (v, _) => v,
                };
                out.push(("axis", v.to_owned()));
            }
            "rotation" => {
                let r: i32 = value.parse().unwrap_or(0);
                let m = match mirror {
                    Mirror::LeftRight => (16 - r).rem_euclid(16),
                    Mirror::FrontBack => (8 - r).rem_euclid(16),
                    Mirror::None => r,
                };
                out.push(("rotation", ((m + rot.steps() as i32 * 4) % 16).to_string()));
            }
            "north" | "east" | "south" | "west" if def.name != "jigsaw" => {
                has_sides = true;
                let d = dir_index(prop.name).unwrap();
                sides[rotate_dir(mirror_dir(d, mirror), rot)] = Some(value);
            }
            "shape" if value.contains("north") || value.contains("east") || value.contains("south") || value.contains("west") => {
                let parts: Vec<String> = value.split('_').map(|w| rotate_word(w, rot, mirror)).collect();
                let direct = parts.join("_");
                let swapped = if parts.len() == 2 { format!("{}_{}", parts[1], parts[0]) } else { direct.clone() };
                let v = if prop.values.contains(&direct.as_str()) { direct } else { swapped };
                out.push(("shape", v));
            }
            "shape" if mirror != Mirror::None && prop.values.contains(&"inner_left") => {
                let v = if value.ends_with("left") {
                    value.replace("left", "right")
                } else {
                    value.replace("right", "left")
                };
                out.push(("shape", v));
            }
            "hinge" if mirror != Mirror::None => out.push(("hinge", if value == "left" { "right" } else { "left" }.to_owned())),
            "type" if mirror != Mirror::None && (value == "left" || value == "right") => {
                out.push(("type", if value == "left" { "right" } else { "left" }.to_owned()))
            }
            _ => {}
        }
    }
    if has_sides {
        for (i, v) in sides.iter().enumerate() {
            if let Some(v) = v {
                out.push((SIDE_PROPS[i], (*v).to_owned()));
            }
        }
    }
    let pairs: Vec<(&str, &str)> = out.iter().map(|(k, v)| (*k, v.as_str())).collect();
    // `state_with` resets unlisted properties, so start from the existing values.
    let mut s = state;
    for (k, v) in pairs {
        s = def.with_prop(s, k, v);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_has_templates_and_round_trips() {
        let names = template_names();
        assert!(names.len() > 100);
        let bytes = pack_index()["village/plains/houses/plains_small_house_1"];
        let (_, root) = nbt::read_gzip(bytes).unwrap();
        let again = nbt::read(&nbt::write("", &root)).unwrap().1;
        assert_eq!(root, again);
        let t = Template::from_nbt(&root).unwrap();
        assert!(t.size[0] > 3 && !t.blocks.is_empty());
        assert!(!t.jigsaws.is_empty());
        assert_eq!(load("village/plains/houses/plains_small_house_1").unwrap().size, t.size);
    }

    #[test]
    fn rotation_of_positions_and_states() {
        assert_eq!(transform([1, 2, 3], Mirror::None, Rotation::Cw90, [0, 0, 0]), [-3, 2, 1]);
        assert_eq!(transform([1, 2, 3], Mirror::None, Rotation::Ccw90, [0, 0, 0]), [3, 2, -1]);
        assert_eq!(transform([1, 2, 3], Mirror::None, Rotation::Cw180, [0, 0, 0]), [-1, 2, -3]);
        let stairs = blocks::by_name("oak_stairs").unwrap();
        let s = stairs.state_with(&[("facing", "north")]);
        let r = transform_state(s, Rotation::Cw90, Mirror::None);
        assert_eq!(stairs.prop_value(r, "facing"), Some("east"));
        let r = transform_state(s, Rotation::Cw180, Mirror::None);
        assert_eq!(stairs.prop_value(r, "facing"), Some("south"));
        let log = blocks::by_name("oak_log").unwrap();
        let l = log.state_with(&[("axis", "x")]);
        assert_eq!(log.prop_value(transform_state(l, Rotation::Cw90, Mirror::None), "axis"), Some("z"));
        let fence = blocks::by_name("oak_fence").unwrap();
        let f = fence.state_with(&[("north", "true")]);
        let r = transform_state(f, Rotation::Cw90, Mirror::None);
        assert_eq!(fence.prop_value(r, "east"), Some("true"));
        assert_eq!(fence.prop_value(r, "north"), Some("false"));
        let rail = blocks::by_name("rail").unwrap();
        let ns = rail.state_with(&[("shape", "north_south")]);
        assert_eq!(rail.prop_value(transform_state(ns, Rotation::Cw90, Mirror::None), "shape"), Some("east_west"));
        let sign = blocks::by_name("oak_sign").unwrap();
        let sg = sign.state_with(&[("rotation", "3")]);
        assert_eq!(sign.prop_value(transform_state(sg, Rotation::Cw90, Mirror::None), "rotation"), Some("7"));
        assert_eq!(parse_state("minecraft:oak_log[axis=x]"), Some(l));
    }

    #[test]
    fn jigsaw_orientation_rotates() {
        let t = load("village/plains/town_centers/plains_fountain_01").unwrap();
        let j = &t.jigsaws[0];
        let r = j.rotated(Rotation::Cw90, [0, 0, 0]);
        assert_eq!(r.front, rotate_dir(j.front, Rotation::Cw90));
    }
}
