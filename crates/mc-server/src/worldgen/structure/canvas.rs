//! Sparse block canvas used by the code-built structures (strongholds, ocean monuments):
//! pieces write blocks in world coordinates, the finished canvas is bucketed per chunk and
//! clipped when a chunk is generated, so chunk borders are consistent by construction.

use std::collections::HashMap;

use super::template::BBox;

#[derive(Default)]
pub struct Canvas {
    map: HashMap<(i32, i32, i32), u32>,
}

impl Canvas {
    pub fn set(&mut self, x: i32, y: i32, z: i32, state: u32) {
        self.map.insert((x, y, z), state);
    }

    pub fn get(&self, x: i32, y: i32, z: i32) -> Option<u32> {
        self.map.get(&(x, y, z)).copied()
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    /// Buckets the placements per chunk, dropping everything outside `[min_y, min_y + height)`.
    pub fn bake(self, min_y: i32, height: i32) -> Baked {
        let mut buckets: HashMap<(i32, i32), Vec<Put>> = HashMap::new();
        let mut bbox: Option<BBox> = None;
        for ((x, y, z), state) in self.map {
            if y < min_y || y >= min_y + height {
                continue;
            }
            match &mut bbox {
                Some(b) => b.encapsulate([x, y, z]),
                None => bbox = Some(BBox { min: [x, y, z], max: [x, y, z] }),
            }
            buckets.entry((x.div_euclid(16), z.div_euclid(16))).or_default().push(Put {
                lx: x.rem_euclid(16) as u8,
                lz: z.rem_euclid(16) as u8,
                y: y as i16,
                state: state as u16,
            });
        }
        Baked { buckets, bbox }
    }
}

#[derive(Clone, Copy, Debug)]
struct Put {
    lx: u8,
    lz: u8,
    y: i16,
    state: u16,
}

/// A finished canvas, bucketed per chunk.
pub struct Baked {
    buckets: HashMap<(i32, i32), Vec<Put>>,
    /// Bounds of every placed block (`None` when nothing was placed).
    pub bbox: Option<BBox>,
}

impl Baked {
    /// Writes the placements of chunk `(cx, cz)` into its block data
    /// (`index = ((y - min_y) << 8) | (z << 4) | x`).
    pub fn apply(&self, data: &mut [u16], cx: i32, cz: i32, min_y: i32) {
        if let Some(puts) = self.buckets.get(&(cx, cz)) {
            for p in puts {
                let at = (((i32::from(p.y) - min_y) as usize) << 8) | (usize::from(p.lz) << 4) | usize::from(p.lx);
                if let Some(slot) = data.get_mut(at) {
                    *slot = p.state;
                }
            }
        }
    }

    /// Calls `f(x, y, z, state)` for every placement.
    pub fn for_each(&self, mut f: impl FnMut(i32, i32, i32, u32)) {
        for ((cx, cz), puts) in &self.buckets {
            for p in puts {
                f(cx * 16 + i32::from(p.lx), i32::from(p.y), cz * 16 + i32::from(p.lz), u32::from(p.state));
            }
        }
    }

    pub fn touches_chunk(&self, cx: i32, cz: i32) -> bool {
        self.buckets.contains_key(&(cx, cz))
    }

    pub fn placement_count(&self) -> usize {
        self.buckets.values().map(Vec::len).sum()
    }

    /// The state placed at a world position (linear scan of one bucket; for tests and lookups).
    pub fn state_at(&self, x: i32, y: i32, z: i32) -> Option<u32> {
        let bucket = self.buckets.get(&(x.div_euclid(16), z.div_euclid(16)))?;
        let (lx, lz) = (x.rem_euclid(16) as u8, z.rem_euclid(16) as u8);
        bucket.iter().find(|p| p.lx == lx && p.lz == lz && i32::from(p.y) == y).map(|p| u32::from(p.state))
    }
}
