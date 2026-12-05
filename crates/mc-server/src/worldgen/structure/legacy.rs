//! Helper for ports of vanilla code-built structure pieces (`StructurePiece`): a bounding box with
//! an orientation, local piece coordinates mapped to the world (`getWorldX/Y/Z`), orientation based
//! block rotation/mirroring and the usual `generateBox` / `fillColumnDown` / `createChest` helpers.
//!
//! Also holds the loader for `structures_data/legacy.pack` (ocean ruin and woodland mansion templates).

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock},
};

use super::{
    nbt,
    place::{Ground, Placed},
    template::{BBox, JRandom, Mirror, Rotation, Template, transform_state},
};
use crate::blocks;

static PACK: &[u8] = include_bytes!("../structures_data/legacy.pack");

fn pack_index() -> &'static HashMap<&'static str, &'static [u8]> {
    static INDEX: OnceLock<HashMap<&'static str, &'static [u8]>> = OnceLock::new();
    INDEX.get_or_init(|| {
        let mut map = HashMap::new();
        let rd32 = |at: usize| u32::from_be_bytes(PACK[at..at + 4].try_into().unwrap()) as usize;
        let n = rd32(0);
        let mut at = 4;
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

/// Loads a template of the legacy pack, e.g. `woodland_mansion/entrance` or `underwater_ruin/warm_1`.
pub fn load_template(name: &str) -> Option<Arc<Template>> {
    static CACHE: OnceLock<Mutex<HashMap<String, Option<Arc<Template>>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(found) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(name) {
        return found.clone();
    }
    let parsed = pack_index().get(name).and_then(|bytes| match nbt::read_gzip(bytes) {
        Ok((_, root)) => Template::from_nbt(&root).map(Arc::new),
        Err(e) => {
            tracing::warn!("legacy template {name}: {e}");
            None
        }
    });
    if parsed.is_none() {
        tracing::warn!("legacy template {name} is missing");
    }
    cache.lock().unwrap_or_else(|e| e.into_inner()).insert(name.to_owned(), parsed.clone());
    parsed
}

pub fn template_names() -> Vec<&'static str> {
    let mut v: Vec<_> = pack_index().keys().copied().collect();
    v.sort_unstable();
    v
}

pub const NORTH: usize = 0;
pub const EAST: usize = 1;
pub const SOUTH: usize = 2;
pub const WEST: usize = 3;

/// A code-built piece being written into a [`Placed`].
pub struct LPiece<'a> {
    pub bbox: BBox,
    pub orient: usize,
    rot: Rotation,
    mirror: Mirror,
    pub out: Placed,
    written: HashMap<[i32; 3], u32>,
    ground: &'a dyn Ground,
    pub rng: JRandom,
}

impl<'a> LPiece<'a> {
    /// `ScatteredFeaturePiece` style constructor: a `width x height x depth` piece whose minimum corner
    /// is `(x, y, z)` (the box is swapped for east/west orientations).
    pub fn scattered(x: i32, y: i32, z: i32, width: i32, height: i32, depth: i32, orient: usize, ground: &'a dyn Ground, rng: JRandom) -> Self {
        let bbox = if orient == NORTH || orient == SOUTH {
            BBox::from_corners([x, y, z], [x + width - 1, y + height - 1, z + depth - 1])
        } else {
            BBox::from_corners([x, y, z], [x + depth - 1, y + height - 1, z + width - 1])
        };
        let (mirror, rot) = match orient {
            SOUTH => (Mirror::LeftRight, Rotation::None),
            WEST => (Mirror::LeftRight, Rotation::Cw90),
            EAST => (Mirror::None, Rotation::Cw90),
            _ => (Mirror::None, Rotation::None),
        };
        LPiece { bbox, orient, rot, mirror, out: Placed::default(), written: HashMap::new(), ground, rng }
    }

    pub fn move_y(&mut self, dy: i32) {
        self.bbox = self.bbox.moved([0, dy, 0]);
    }

    pub fn wx(&self, x: i32, z: i32) -> i32 {
        match self.orient {
            NORTH | SOUTH => self.bbox.min[0] + x,
            WEST => self.bbox.max[0] - z,
            _ => self.bbox.min[0] + z,
        }
    }

    pub fn wy(&self, y: i32) -> i32 {
        self.bbox.min[1] + y
    }

    pub fn wz(&self, x: i32, z: i32) -> i32 {
        match self.orient {
            NORTH => self.bbox.max[2] - z,
            SOUTH => self.bbox.min[2] + z,
            _ => self.bbox.min[2] + x,
        }
    }

    pub fn world(&self, x: i32, y: i32, z: i32) -> [i32; 3] {
        [self.wx(x, z), self.wy(y), self.wz(x, z)]
    }

    /// Orientation transform of a state (facing, axis, ...) like `StructurePiece.placeBlock`.
    pub fn orient_state(&self, state: u32) -> u32 {
        transform_state(state, self.rot, self.mirror)
    }

    /// Block currently at a world position (what the piece wrote, else the terrain).
    pub fn get_world(&self, p: [i32; 3]) -> u32 {
        self.written.get(&p).copied().unwrap_or_else(|| self.ground.existing(p[0], p[1], p[2]))
    }

    pub fn get(&self, x: i32, y: i32, z: i32) -> u32 {
        self.get_world(self.world(x, y, z))
    }

    fn put_world(&mut self, p: [i32; 3], state: u32) {
        self.written.insert(p, state);
        self.out.puts.push((p[0], p[1], p[2], state));
    }

    pub fn place(&mut self, state: u32, x: i32, y: i32, z: i32) {
        let s = self.orient_state(state);
        let p = self.world(x, y, z);
        self.put_world(p, s);
    }

    /// `generateBox(..., edge, fill, skipAir)`.
    #[allow(clippy::too_many_arguments)]
    pub fn gen_box(&mut self, x0: i32, y0: i32, z0: i32, x1: i32, y1: i32, z1: i32, edge: u32, fill: u32, skip_air: bool) {
        for y in y0..=y1 {
            for x in x0..=x1 {
                for z in z0..=z1 {
                    if skip_air && self.get(x, y, z) == blocks::AIR {
                        continue;
                    }
                    let is_edge = y == y0 || y == y1 || x == x0 || x == x1 || z == z0 || z == z1;
                    self.place(if is_edge { edge } else { fill }, x, y, z);
                }
            }
        }
    }

    /// `generateBox(..., skipAir, random, selector)`.
    #[allow(clippy::too_many_arguments)]
    pub fn gen_box_sel(&mut self, x0: i32, y0: i32, z0: i32, x1: i32, y1: i32, z1: i32, skip_air: bool, sel: &dyn Fn(&mut JRandom) -> u32) {
        for y in y0..=y1 {
            for x in x0..=x1 {
                for z in z0..=z1 {
                    if skip_air && self.get(x, y, z) == blocks::AIR {
                        continue;
                    }
                    let mut r = std::mem::replace(&mut self.rng, JRandom::new(0));
                    let s = sel(&mut r);
                    self.rng = r;
                    self.place(s, x, y, z);
                }
            }
        }
    }

    pub fn air_box(&mut self, x0: i32, y0: i32, z0: i32, x1: i32, y1: i32, z1: i32) {
        self.gen_box(x0, y0, z0, x1, y1, z1, blocks::AIR, blocks::AIR, false);
    }

    /// `fillColumnDown`: extends `state` downward from `(x, y, z)` while the world is air or liquid.
    pub fn fill_down(&mut self, state: u32, x: i32, y: i32, z: i32) {
        let s = self.orient_state(state);
        let mut p = self.world(x, y, z);
        for _ in 0..96 {
            let cur = self.get_world(p);
            let open = cur == blocks::AIR || (blocks::WATER..=blocks::WATER + 15).contains(&cur);
            if !open || p[1] <= crate::terrain::MIN_Y + 1 {
                break;
            }
            self.put_world(p, s);
            p[1] -= 1;
        }
    }

    /// Places a chest with a loot table (facing is a piece-local direction name).
    pub fn chest(&mut self, x: i32, y: i32, z: i32, facing: &str, table: &str) {
        let state = crate::wgblocks::props("chest", &[("facing", facing)]);
        self.place(state, x, y, z);
        let p = self.world(x, y, z);
        self.out.chests.push((p, table.to_owned()));
    }

    /// Placed block entities that are not chests (dispensers etc.) are plain blocks; kept here for symmetry.
    pub fn finish(self) -> (BBox, Placed) {
        let b = extent(&self.out);
        (b.unwrap_or(self.bbox), self.out)
    }
}

/// Bounding box of every placement (None for an empty list).
pub fn extent(p: &Placed) -> Option<BBox> {
    let first = p.puts.first()?;
    let mut b = BBox { min: [first.0, first.1, first.2], max: [first.0, first.1, first.2] };
    for &(x, y, z, _) in &p.puts {
        b.encapsulate([x, y, z]);
    }
    Some(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Flat;
    impl Ground for Flat {
        fn free_height(&self, _: i32, _: i32) -> i32 {
            70
        }
        fn existing(&self, _: i32, y: i32, _: i32) -> u32 {
            if y < 70 { blocks::STONE } else { blocks::AIR }
        }
    }

    #[test]
    fn legacy_pack_loads() {
        assert!(load_template("woodland_mansion/entrance").is_some());
        assert!(load_template("underwater_ruin/warm_1").is_some());
        assert!(template_names().len() > 100);
    }

    #[test]
    fn orientation_maps_corners_inside_the_box() {
        for orient in [NORTH, EAST, SOUTH, WEST] {
            let p = LPiece::scattered(100, 64, 200, 7, 5, 9, orient, &Flat, JRandom::new(1));
            for (x, z) in [(0, 0), (6, 0), (0, 8), (6, 8)] {
                let w = p.world(x, 0, z);
                assert!(p.bbox.contains(w), "{orient} {x},{z} -> {w:?} not in {:?}", p.bbox);
            }
            // The local origin is distinct for distinct corners.
            assert_ne!(p.world(0, 0, 0), p.world(6, 0, 8));
        }
    }
}
