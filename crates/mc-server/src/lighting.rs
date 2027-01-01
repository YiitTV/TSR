//! Cross-chunk flood-fill lighting engine (sky light and block light) with
//! per-chunk caching and incremental relighting on block changes.
//!
//! Each cached chunk stores its flat block states, heightmaps, and compact
//! per-section nibble light arrays (`LightSection`). When a chunk is loaded,
//! local sky/block light is computed and stitched across borders with any
//! already-cached cardinal neighbor chunks. When a block changes, affected
//! sky and block light is removed via BFS and re-propagated across chunk
//! borders, producing sparse `Update Light` (`0x2f`) packets for every
//! modified chunk (including neighbors).

use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    sync::{Mutex, OnceLock},
};

use mc_protocol::{
    chunk::{
        ChunkSection, Heightmaps, LIGHT_ARRAY_BYTES, NETHER_LIGHT_SECTIONS, NETHER_SECTIONS,
        OVERWORLD_SECTIONS, SECTION_VOLUME, encode_chunk_data_with_biome, encode_chunk_packet_full,
        encode_update_light,
    },
    registries::{NETHER_WASTES_BIOME_ID, PLAINS_BIOME_ID},
};

use crate::{blocks, nether, terrain, world::Dimension};

const MAX_CACHED_CHUNKS: usize = 512;
const EVICT_BATCH: usize = 64;

const DIRS_6: [(i32, i32, i32); 6] = [
    (-1, 0, 0),
    (1, 0, 0),
    (0, 0, -1),
    (0, 0, 1),
    (0, -1, 0),
    (0, 1, 0),
];

const CARDINAL_4: [(i32, i32); 4] = [(-1, 0), (1, 0), (0, -1), (0, 1)];

fn uniform_array(level: u8) -> &'static [u8; LIGHT_ARRAY_BYTES] {
    static TABLE: OnceLock<[[u8; LIGHT_ARRAY_BYTES]; 16]> = OnceLock::new();
    let table = TABLE.get_or_init(|| {
        let mut arr = [[0_u8; LIGHT_ARRAY_BYTES]; 16];
        for (v, slot) in arr.iter_mut().enumerate() {
            let byte = ((v as u8) << 4) | (v as u8);
            slot.fill(byte);
        }
        arr
    });
    &table[usize::from(level & 0x0f)]
}

#[derive(Clone, Debug)]
enum LightSection {
    Uniform(u8),
    Array(Box<[u8; LIGHT_ARRAY_BYTES]>),
}

impl LightSection {
    fn get(&self, offset: usize) -> u8 {
        match self {
            Self::Uniform(v) => *v,
            Self::Array(arr) => (arr[offset >> 1] >> ((offset & 1) << 2)) & 0x0f,
        }
    }

    /// Sets nibble at `offset` to `val & 0x0f`. Returns `true` if the value changed.
    fn set(&mut self, offset: usize, val: u8) -> bool {
        let val = val & 0x0f;
        match self {
            Self::Uniform(u) => {
                if *u == val {
                    return false;
                }
                let fill = (*u << 4) | *u;
                let mut arr = Box::new([fill; LIGHT_ARRAY_BYTES]);
                write_nibble(&mut arr, offset, val);
                *self = Self::Array(arr);
                true
            }
            Self::Array(arr) => {
                let shift = (offset & 1) << 2;
                let byte = &mut arr[offset >> 1];
                let old = (*byte >> shift) & 0x0f;
                if old == val {
                    return false;
                }
                *byte = (*byte & !(0x0f << shift)) | (val << shift);
                true
            }
        }
    }

    fn as_slice(&self) -> &[u8] {
        match self {
            Self::Uniform(v) => uniform_array(*v),
            Self::Array(arr) => arr.as_slice(),
        }
    }

    fn to_vec(&self) -> Vec<u8> {
        self.as_slice().to_vec()
    }
}

#[inline]
fn write_nibble(arr: &mut [u8; LIGHT_ARRAY_BYTES], offset: usize, val: u8) {
    let shift = (offset & 1) << 2;
    let byte = &mut arr[offset >> 1];
    *byte = (*byte & !(0x0f << shift)) | ((val & 0x0f) << shift);
}

#[derive(Clone, Copy)]
struct DimSpec {
    dim: Dimension,
    min_y: i32,
    max_y: i32,
    sections: usize,
    light_sections: usize,
    has_sky_light: bool,
    biome_id: i32,
}

impl DimSpec {
    fn of(dim: Dimension) -> Self {
        match dim {
            Dimension::Overworld => Self {
                dim,
                min_y: terrain::MIN_Y,
                max_y: 320,
                sections: OVERWORLD_SECTIONS,
                light_sections: OVERWORLD_SECTIONS + 2,
                has_sky_light: true,
                biome_id: PLAINS_BIOME_ID,
            },
            Dimension::Nether => Self {
                dim,
                min_y: nether::MIN_Y,
                max_y: nether::MAX_Y,
                sections: NETHER_SECTIONS,
                light_sections: NETHER_LIGHT_SECTIONS,
                has_sky_light: false,
                biome_id: NETHER_WASTES_BIOME_ID,
            },
            Dimension::End => Self {
                dim,
                min_y: crate::end::MIN_Y,
                max_y: crate::end::MAX_Y,
                sections: NETHER_SECTIONS,
                light_sections: NETHER_LIGHT_SECTIONS,
                has_sky_light: false,
                biome_id: mc_protocol::registries::THE_END_BIOME_ID,
            },
        }
    }

    #[inline]
    fn height(&self) -> usize {
        self.sections * 16
    }
}

struct CachedChunk {
    blocks: Vec<u16>,
    heightmaps: Heightmaps,
    /// One entry per world section (`0..spec.sections`). Empty for dimensions without sky light.
    sky: Vec<LightSection>,
    /// One entry per world section (`0..spec.sections`).
    block: Vec<LightSection>,
    last_used: u64,
}

impl CachedChunk {
    #[inline]
    fn block_state(&self, lx: usize, layer: usize, lz: usize) -> u32 {
        u32::from(self.blocks[(layer << 8) | (lz << 4) | lx])
    }

    #[inline]
    fn get_sky(&self, lx: usize, layer: usize, lz: usize) -> u8 {
        if self.sky.is_empty() {
            return 0;
        }
        self.sky[layer >> 4].get(((layer & 15) << 8) | (lz << 4) | lx)
    }

    #[inline]
    fn set_sky(&mut self, lx: usize, layer: usize, lz: usize, val: u8) -> bool {
        if self.sky.is_empty() {
            return false;
        }
        self.sky[layer >> 4].set(((layer & 15) << 8) | (lz << 4) | lx, val)
    }

    #[inline]
    fn get_block(&self, lx: usize, layer: usize, lz: usize) -> u8 {
        self.block[layer >> 4].get(((layer & 15) << 8) | (lz << 4) | lx)
    }

    #[inline]
    fn set_block(&mut self, lx: usize, layer: usize, lz: usize, val: u8) -> bool {
        self.block[layer >> 4].set(((layer & 15) << 8) | (lz << 4) | lx, val)
    }

    fn update_column_heightmap(&mut self, lx: usize, lz: usize, height: usize) {
        let col = (lz << 4) | lx;
        let mut world_surface = 0_u16;
        let mut motion_blocking = 0_u16;
        let (mut sf, mut mf) = (false, false);
        for layer in (0..height).rev() {
            let state = u32::from(self.blocks[(layer << 8) | col]);
            if !sf && state != blocks::AIR {
                sf = true;
                world_surface = layer as u16 + 1;
            }
            if !mf && (blocks::is_solid(state) || is_fluid(state)) {
                mf = true;
                motion_blocking = layer as u16 + 1;
            }
            if sf && mf {
                break;
            }
        }
        self.heightmaps.world_surface[col] = world_surface;
        self.heightmaps.motion_blocking[col] = motion_blocking;
    }

    fn encode_chunk_packet(
        &self,
        spec: DimSpec,
        cx: i32,
        cz: i32,
        signs: Option<&crate::signs::SignStore>,
    ) -> Vec<u8> {
        let sections: Vec<ChunkSection> = (0..spec.sections)
            .map(|s| {
                let slice = &self.blocks[s * SECTION_VOLUME..(s + 1) * SECTION_VOLUME];
                if slice.iter().all(|&st| st == slice[0]) {
                    ChunkSection::single(u32::from(slice[0]))
                } else {
                    let mut arr = [0_u32; SECTION_VOLUME];
                    for (dst, &st) in arr.iter_mut().zip(slice) {
                        *dst = u32::from(st);
                    }
                    ChunkSection::from_blocks(arr)
                }
            })
            .collect();
        let data = if matches!(spec.dim, Dimension::Overworld) {
            mc_protocol::chunk::encode_chunk_data_with_biome_cells(&sections, &terrain::chunk_biome_cells(cx, cz))
        } else if let Some(cols) = crate::worldgen::dim::biome_columns(spec.dim, cx, cz) {
            mc_protocol::chunk::encode_chunk_data_with_biome_columns(&sections, &cols)
        } else {
            encode_chunk_data_with_biome(&sections, spec.biome_id)
        };

        let sky_arrays: Vec<Vec<u8>> = if spec.has_sky_light {
            let mut out = Vec::with_capacity(spec.light_sections);
            out.push(vec![0_u8; LIGHT_ARRAY_BYTES]); // section below world
            for s in &self.sky {
                out.push(s.to_vec());
            }
            out.push(vec![0xff_u8; LIGHT_ARRAY_BYTES]); // section above world
            out
        } else {
            Vec::new()
        };

        let mut block_arrays = Vec::with_capacity(spec.light_sections);
        block_arrays.push(vec![0_u8; LIGHT_ARRAY_BYTES]);
        for s in &self.block {
            block_arrays.push(s.to_vec());
        }
        block_arrays.push(vec![0_u8; LIGHT_ARRAY_BYTES]);

        mc_protocol::chunk::encode_chunk_packet_full_with_block_entities(
            cx,
            cz,
            &data,
            &self.heightmaps,
            &sky_arrays,
            &block_arrays,
            spec.light_sections,
            &self.block_entities(spec, cx, cz, signs),
        )
    }

    /// Block entities of the chunk, found while walking the section data
    /// (uniform sections are checked once instead of per block).
    fn block_entities(
        &self,
        spec: DimSpec,
        cx: i32,
        cz: i32,
        signs: Option<&crate::signs::SignStore>,
    ) -> Vec<mc_protocol::block_entities::ChunkBlockEntity> {
        use mc_protocol::block_entities::{ChunkBlockEntity, block_entity_type, default_nbt};
        let spawner_entity = if matches!(spec.dim, Dimension::Nether) {
            "minecraft:blaze"
        } else {
            "minecraft:zombie"
        };
        let mut out = Vec::new();
        for section in 0..spec.sections {
            let slice = &self.blocks[section * SECTION_VOLUME..(section + 1) * SECTION_VOLUME];
            let first = slice[0];
            let uniform = slice.iter().all(|&st| st == first);
            if uniform && block_entity_type(u32::from(first)).is_none() {
                continue;
            }
            for (index, &state) in slice.iter().enumerate() {
                if let Some(type_id) = block_entity_type(u32::from(state)) {
                    let (lx, lz) = ((index & 15) as u8, ((index >> 4) & 15) as u8);
                    let y = (spec.dim.min_y() + (section * 16 + (index >> 8)) as i32) as i16;
                    let sign_nbt = if matches!(type_id, crate::signs::TYPE_SIGN | crate::signs::TYPE_HANGING_SIGN) {
                        signs.and_then(|store| {
                            store.nbt_at(spec.dim, (cx * 16 + i32::from(lx), i32::from(y), cz * 16 + i32::from(lz)))
                        })
                    } else {
                        None
                    };
                    out.push(ChunkBlockEntity {
                        x: lx,
                        z: lz,
                        y,
                        type_id,
                        nbt: sign_nbt.unwrap_or_else(|| default_nbt(type_id, spawner_entity)),
                    });
                }
            }
        }
        out
    }

    fn encode_update_light_packet(
        &self,
        spec: DimSpec,
        cx: i32,
        cz: i32,
        sky_mask: u64,
        block_mask: u64,
    ) -> Vec<u8> {
        let mut sky_opts: Vec<Option<&[u8]>> = vec![None; spec.light_sections];
        let mut block_opts: Vec<Option<&[u8]>> = vec![None; spec.light_sections];

        if spec.has_sky_light && sky_mask != 0 {
            for s in 0..spec.sections {
                let light_idx = s + 1;
                if sky_mask & (1_u64 << light_idx) != 0 {
                    sky_opts[light_idx] = Some(self.sky[s].as_slice());
                }
            }
        }
        if block_mask != 0 {
            for s in 0..spec.sections {
                let light_idx = s + 1;
                if block_mask & (1_u64 << light_idx) != 0 {
                    block_opts[light_idx] = Some(self.block[s].as_slice());
                }
            }
        }
        encode_update_light(cx, cz, &sky_opts, &block_opts)
    }
}

fn is_fluid(state: u32) -> bool {
    matches!(
        blocks::by_state(state).map(|b| b.name),
        Some("water" | "lava")
    )
}

fn pack_light_sections(flat: &[u8], sections: usize) -> Vec<LightSection> {
    (0..sections)
        .map(|s| {
            let slice = &flat[s * SECTION_VOLUME..(s + 1) * SECTION_VOLUME];
            let first = slice[0];
            if slice.iter().all(|&v| v == first) {
                LightSection::Uniform(first)
            } else {
                let mut arr = Box::new([0_u8; LIGHT_ARRAY_BYTES]);
                for (offset, &val) in slice.iter().enumerate() {
                    if val != 0 {
                        arr[offset >> 1] |= (val & 0x0f) << ((offset & 1) << 2);
                    }
                }
                LightSection::Array(arr)
            }
        })
        .collect()
}

fn build_local_chunk(
    spec: DimSpec,
    cx: i32,
    cz: i32,
    changes: Option<&BTreeMap<(i32, i32, i32), u32>>,
    clock: u64,
) -> CachedChunk {
    let height = spec.height();
    let mut flat = match spec.dim {
        Dimension::Overworld => terrain::chunk_blocks_copy(cx, cz),
        Dimension::Nether => nether::chunk_blocks_copy(cx, cz),
        Dimension::End => crate::end::chunk_blocks_copy(cx, cz),
    };
    if let Some(edits) = changes {
        for (&(lx, y, lz), &state) in edits {
            if (0..16).contains(&lx) && (0..16).contains(&lz) && (spec.min_y..spec.max_y).contains(&y)
            {
                let layer = (y - spec.min_y) as usize;
                flat[(layer << 8) | ((lz as usize) << 4) | (lx as usize)] = state as u16;
            }
        }
    }

    let len = flat.len();
    let mut world_surface = [0_u16; 256];
    let mut motion_blocking = [0_u16; 256];
    let mut filter = vec![0_u8; len];
    let mut sky_flat = if spec.has_sky_light {
        vec![0_u8; len]
    } else {
        Vec::new()
    };
    let mut block_flat = vec![0_u8; len];
    let mut block_queue: Vec<usize> = Vec::new();
    let mut direct_bottom = [height; 256];

    for col in 0..256 {
        let mut direct_sky = spec.has_sky_light;
        let (mut sf, mut mf) = (false, false);
        for layer in (0..height).rev() {
            let at = (layer << 8) | col;
            let state = u32::from(flat[at]);
            let f = blocks::light_filter(state);
            filter[at] = f;
            if !sf && state != blocks::AIR {
                sf = true;
                world_surface[col] = layer as u16 + 1;
            }
            if !mf && (blocks::is_solid(state) || is_fluid(state)) {
                mf = true;
                motion_blocking[col] = layer as u16 + 1;
            }
            if direct_sky {
                if f == 0 {
                    sky_flat[at] = 15;
                    direct_bottom[col] = layer;
                } else {
                    direct_sky = false;
                    if f < 15 {
                        sky_flat[at] = 15 - f;
                    }
                }
            }
            let emit = blocks::light_emission(state);
            if emit > 0 {
                block_flat[at] = emit;
                if emit > 1 {
                    block_queue.push(at);
                }
            }
        }
    }

    // Local sky light BFS: only seed cells where a neighbor could receive light.
    if spec.has_sky_light {
        let mut sky_queue: Vec<usize> = Vec::new();
        for lz in 0..16 {
            for lx in 0..16 {
                let col = (lz << 4) | lx;
                let db = direct_bottom[col];
                // Compute highest direct_bottom among this column and its 4 neighbors:
                // above max_nb_db every adjacent column is also direct sky 15.
                let mut max_nb_db = db;
                if lx > 0 {
                    max_nb_db = max_nb_db.max(direct_bottom[col - 1]);
                }
                if lx < 15 {
                    max_nb_db = max_nb_db.max(direct_bottom[col + 1]);
                }
                if lz > 0 {
                    max_nb_db = max_nb_db.max(direct_bottom[col - 16]);
                }
                if lz < 15 {
                    max_nb_db = max_nb_db.max(direct_bottom[col + 16]);
                }
                let start_layer = db.saturating_sub(1);
                let end_layer = max_nb_db.min(height);
                for layer in start_layer..end_layer {
                    let at = (layer << 8) | col;
                    if sky_flat[at] > 1 {
                        sky_queue.push(at);
                    }
                }
            }
        }
        let mut head = 0;
        while head < sky_queue.len() {
            let at = sky_queue[head];
            head += 1;
            let cur = sky_flat[at];
            if cur <= 1 {
                continue;
            }
            let (layer, lz, lx) = (at >> 8, (at >> 4) & 15, at & 15);
            let mut try_push = |next: usize, going_down: bool| {
                let nf = filter[next];
                if nf >= 15 {
                    return;
                }
                let cand = if going_down && cur == 15 && nf == 0 {
                    15
                } else {
                    cur.saturating_sub(nf.max(1))
                };
                if cand > sky_flat[next] {
                    sky_flat[next] = cand;
                    if cand > 1 {
                        sky_queue.push(next);
                    }
                }
            };
            if lx > 0 {
                try_push(at - 1, false);
            }
            if lx < 15 {
                try_push(at + 1, false);
            }
            if lz > 0 {
                try_push(at - 16, false);
            }
            if lz < 15 {
                try_push(at + 16, false);
            }
            if layer > 0 {
                try_push(at - 256, true);
            }
            if layer + 1 < height {
                try_push(at + 256, false);
            }
        }
    }

    // Local block light BFS.
    let mut head = 0;
    while head < block_queue.len() {
        let at = block_queue[head];
        head += 1;
        let cur = block_flat[at];
        if cur <= 1 {
            continue;
        }
        let (layer, lz, lx) = (at >> 8, (at >> 4) & 15, at & 15);
        let mut try_push = |next: usize| {
            let nf = filter[next];
            if nf >= 15 {
                return;
            }
            let cand = cur.saturating_sub(nf.max(1));
            if cand > block_flat[next] {
                block_flat[next] = cand;
                if cand > 1 {
                    block_queue.push(next);
                }
            }
        };
        if lx > 0 {
            try_push(at - 1);
        }
        if lx < 15 {
            try_push(at + 1);
        }
        if lz > 0 {
            try_push(at - 16);
        }
        if lz < 15 {
            try_push(at + 16);
        }
        if layer > 0 {
            try_push(at - 256);
        }
        if layer + 1 < height {
            try_push(at + 256);
        }
    }

    let sky = if spec.has_sky_light {
        pack_light_sections(&sky_flat, spec.sections)
    } else {
        Vec::new()
    };
    let block = pack_light_sections(&block_flat, spec.sections);

    CachedChunk {
        blocks: flat,
        heightmaps: Heightmaps {
            world_surface,
            motion_blocking,
        },
        sky,
        block,
        last_used: clock,
    }
}

struct DimLightCache {
    spec: DimSpec,
    chunks: HashMap<(i32, i32), CachedChunk>,
    clock: u64,
}

pub(crate) struct CachedChunkRead<'a>(&'a DimLightCache);

impl CachedChunkRead<'_> {
    /// Returns the block state, sky light and block light, without loading a chunk.
    pub(crate) fn cell(&self, (x, y, z): (i32, i32, i32)) -> Option<(u32, u8, u8)> {
        let cache = self.0;
        if !(cache.spec.min_y..cache.spec.max_y).contains(&y) {
            return Some((blocks::AIR, 0, 0));
        }
        let chunk = cache.chunks.get(&(x.div_euclid(16), z.div_euclid(16)))?;
        let lx = x.rem_euclid(16) as usize;
        let lz = z.rem_euclid(16) as usize;
        let layer = (y - cache.spec.min_y) as usize;
        Some((
            chunk.block_state(lx, layer, lz),
            chunk.get_sky(lx, layer, lz),
            chunk.get_block(lx, layer, lz),
        ))
    }
}

impl DimLightCache {
    fn new(dim: Dimension) -> Self {
        Self {
            spec: DimSpec::of(dim),
            chunks: HashMap::new(),
            clock: 0,
        }
    }

    fn bump_clock(&mut self) -> u64 {
        self.clock += 1;
        self.clock
    }

    fn evict_if_full(&mut self, protect: (i32, i32)) {
        if self.chunks.len() < MAX_CACHED_CHUNKS {
            return;
        }
        let mut entries: Vec<((i32, i32), u64)> = self
            .chunks
            .iter()
            .filter(|&(&k, _)| k != protect)
            .map(|(&k, v)| (k, v.last_used))
            .collect();
        entries.sort_unstable_by_key(|&(_, ts)| ts);
        for (key, _) in entries.into_iter().take(EVICT_BATCH) {
            self.chunks.remove(&key);
        }
    }

    fn try_get_sky(&self, x: i32, y: i32, z: i32) -> Option<u8> {
        if !self.spec.has_sky_light || !(self.spec.min_y..self.spec.max_y).contains(&y) {
            return None;
        }
        let chunk = self.chunks.get(&(x.div_euclid(16), z.div_euclid(16)))?;
        Some(chunk.get_sky(
            x.rem_euclid(16) as usize,
            (y - self.spec.min_y) as usize,
            z.rem_euclid(16) as usize,
        ))
    }

    fn try_get_sky_and_filter(&self, x: i32, y: i32, z: i32) -> Option<(u8, u8)> {
        if !self.spec.has_sky_light || !(self.spec.min_y..self.spec.max_y).contains(&y) {
            return None;
        }
        let chunk = self.chunks.get(&(x.div_euclid(16), z.div_euclid(16)))?;
        let lx = x.rem_euclid(16) as usize;
        let layer = (y - self.spec.min_y) as usize;
        let lz = z.rem_euclid(16) as usize;
        let sky = chunk.get_sky(lx, layer, lz);
        let filter = blocks::light_filter(chunk.block_state(lx, layer, lz));
        Some((sky, filter))
    }

    fn try_set_sky(
        &mut self,
        x: i32,
        y: i32,
        z: i32,
        val: u8,
        dirty: &mut HashMap<(i32, i32), (u64, u64)>,
    ) -> bool {
        if !self.spec.has_sky_light || !(self.spec.min_y..self.spec.max_y).contains(&y) {
            return false;
        }
        let cpos = (x.div_euclid(16), z.div_euclid(16));
        let Some(chunk) = self.chunks.get_mut(&cpos) else {
            return false;
        };
        let layer = (y - self.spec.min_y) as usize;
        let changed = chunk.set_sky(x.rem_euclid(16) as usize, layer, z.rem_euclid(16) as usize, val);
        if changed {
            let light_idx = (layer >> 4) + 1;
            dirty.entry(cpos).or_default().0 |= 1_u64 << light_idx;
        }
        changed
    }

    fn try_get_block_light(&self, x: i32, y: i32, z: i32) -> Option<u8> {
        if !(self.spec.min_y..self.spec.max_y).contains(&y) {
            return None;
        }
        let chunk = self.chunks.get(&(x.div_euclid(16), z.div_euclid(16)))?;
        Some(chunk.get_block(
            x.rem_euclid(16) as usize,
            (y - self.spec.min_y) as usize,
            z.rem_euclid(16) as usize,
        ))
    }

    fn try_get_block_and_filter(&self, x: i32, y: i32, z: i32) -> Option<(u8, u8)> {
        if !(self.spec.min_y..self.spec.max_y).contains(&y) {
            return None;
        }
        let chunk = self.chunks.get(&(x.div_euclid(16), z.div_euclid(16)))?;
        let lx = x.rem_euclid(16) as usize;
        let layer = (y - self.spec.min_y) as usize;
        let lz = z.rem_euclid(16) as usize;
        let bl = chunk.get_block(lx, layer, lz);
        let filter = blocks::light_filter(chunk.block_state(lx, layer, lz));
        Some((bl, filter))
    }

    fn try_get_block_and_emit(&self, x: i32, y: i32, z: i32) -> Option<(u8, u8)> {
        if !(self.spec.min_y..self.spec.max_y).contains(&y) {
            return None;
        }
        let chunk = self.chunks.get(&(x.div_euclid(16), z.div_euclid(16)))?;
        let lx = x.rem_euclid(16) as usize;
        let layer = (y - self.spec.min_y) as usize;
        let lz = z.rem_euclid(16) as usize;
        let bl = chunk.get_block(lx, layer, lz);
        let emit = blocks::light_emission(chunk.block_state(lx, layer, lz));
        Some((bl, emit))
    }

    fn try_set_block_light(
        &mut self,
        x: i32,
        y: i32,
        z: i32,
        val: u8,
        dirty: &mut HashMap<(i32, i32), (u64, u64)>,
    ) -> bool {
        if !(self.spec.min_y..self.spec.max_y).contains(&y) {
            return false;
        }
        let cpos = (x.div_euclid(16), z.div_euclid(16));
        let Some(chunk) = self.chunks.get_mut(&cpos) else {
            return false;
        };
        let layer = (y - self.spec.min_y) as usize;
        let changed =
            chunk.set_block(x.rem_euclid(16) as usize, layer, z.rem_euclid(16) as usize, val);
        if changed {
            let light_idx = (layer >> 4) + 1;
            dirty.entry(cpos).or_default().1 |= 1_u64 << light_idx;
        }
        changed
    }

    fn propagate_sky(
        &mut self,
        queue: &mut VecDeque<(i32, i32, i32)>,
        dirty: &mut HashMap<(i32, i32), (u64, u64)>,
    ) {
        if !self.spec.has_sky_light {
            return;
        }
        while let Some((px, py, pz)) = queue.pop_front() {
            let Some(cur) = self.try_get_sky(px, py, pz) else {
                continue;
            };
            if cur <= 1 {
                continue;
            }
            for (dx, dy, dz) in DIRS_6 {
                let (nx, ny, nz) = (px + dx, py + dy, pz + dz);
                let Some((nb_sky, nb_filter)) = self.try_get_sky_and_filter(nx, ny, nz) else {
                    continue;
                };
                if nb_filter >= 15 {
                    continue;
                }
                let cand = if dy == -1 && cur == 15 && nb_filter == 0 {
                    15
                } else {
                    cur.saturating_sub(nb_filter.max(1))
                };
                if cand > nb_sky {
                    self.try_set_sky(nx, ny, nz, cand, dirty);
                    if cand > 1 {
                        queue.push_back((nx, ny, nz));
                    }
                }
            }
        }
    }

    fn propagate_block(
        &mut self,
        queue: &mut VecDeque<(i32, i32, i32)>,
        dirty: &mut HashMap<(i32, i32), (u64, u64)>,
    ) {
        while let Some((px, py, pz)) = queue.pop_front() {
            let Some(cur) = self.try_get_block_light(px, py, pz) else {
                continue;
            };
            if cur <= 1 {
                continue;
            }
            for (dx, dy, dz) in DIRS_6 {
                let (nx, ny, nz) = (px + dx, py + dy, pz + dz);
                let Some((nb_bl, nb_filter)) = self.try_get_block_and_filter(nx, ny, nz) else {
                    continue;
                };
                if nb_filter >= 15 {
                    continue;
                }
                let cand = cur.saturating_sub(nb_filter.max(1));
                if cand > nb_bl {
                    self.try_set_block_light(nx, ny, nz, cand, dirty);
                    if cand > 1 {
                        queue.push_back((nx, ny, nz));
                    }
                }
            }
        }
    }

    /// Ensures chunk `(cx, cz)` is in the cache, stitching borders with any
    /// already-loaded cardinal neighbors. Returns dirty masks for all affected
    /// chunks (caller decides whether to exclude `(cx, cz)` itself).
    fn ensure_chunk_loaded<F>(
        &mut self,
        cx: i32,
        cz: i32,
        changes_for_chunk: &F,
    ) -> HashMap<(i32, i32), (u64, u64)>
    where
        F: Fn(i32, i32) -> Option<BTreeMap<(i32, i32, i32), u32>>,
    {
        self.ensure_chunk_loaded_with(cx, cz, changes_for_chunk, None)
    }

    /// [`Self::ensure_chunk_loaded`] with an optionally pre-built local chunk (built outside
    /// the dimension lock by [`LightEngine::encode_chunk_packet`]).
    fn ensure_chunk_loaded_with<F>(
        &mut self,
        cx: i32,
        cz: i32,
        changes_for_chunk: &F,
        prebuilt: Option<CachedChunk>,
    ) -> HashMap<(i32, i32), (u64, u64)>
    where
        F: Fn(i32, i32) -> Option<BTreeMap<(i32, i32, i32), u32>>,
    {
        let ts = self.bump_clock();
        if let Some(existing) = self.chunks.get_mut(&(cx, cz)) {
            existing.last_used = ts;
            return HashMap::new();
        }
        self.evict_if_full((cx, cz));
        let chunk = match prebuilt {
            Some(mut chunk) => {
                chunk.last_used = ts;
                chunk
            }
            None => {
                let changes = changes_for_chunk(cx, cz);
                build_local_chunk(self.spec, cx, cz, changes.as_ref(), ts)
            }
        };
        self.chunks.insert((cx, cz), chunk);

        let mut sky_queue = VecDeque::new();
        let mut block_queue = VecDeque::new();
        let height = self.spec.height();
        let min_y = self.spec.min_y;
        let base_x = cx * 16;
        let base_z = cz * 16;

        for (dx, dz) in CARDINAL_4 {
            let npos = (cx + dx, cz + dz);
            if !self.chunks.contains_key(&npos) {
                continue;
            }
            let c_chunk = &self.chunks[&(cx, cz)];
            let n_chunk = &self.chunks[&npos];
            for i in 0..16_usize {
                let (clx, clz, nlx, nlz) = match (dx, dz) {
                    (-1, 0) => (0, i, 15, i),
                    (1, 0) => (15, i, 0, i),
                    (0, -1) => (i, 0, i, 15),
                    _ => (i, 15, i, 0),
                };
                let cwx = base_x + clx as i32;
                let cwz = base_z + clz as i32;
                let nwx = cwx + dx;
                let nwz = cwz + dz;
                for layer in 0..height {
                    let y = min_y + layer as i32;
                    if self.spec.has_sky_light {
                        let cs = c_chunk.get_sky(clx, layer, clz);
                        let ns = n_chunk.get_sky(nlx, layer, nlz);
                        if cs > ns.saturating_add(1) {
                            sky_queue.push_back((cwx, y, cwz));
                        } else if ns > cs.saturating_add(1) {
                            sky_queue.push_back((nwx, y, nwz));
                        }
                    }
                    let cb = c_chunk.get_block(clx, layer, clz);
                    let nb = n_chunk.get_block(nlx, layer, nlz);
                    if cb > nb.saturating_add(1) {
                        block_queue.push_back((cwx, y, cwz));
                    } else if nb > cb.saturating_add(1) {
                        block_queue.push_back((nwx, y, nwz));
                    }
                }
            }
        }

        let mut dirty = HashMap::new();
        self.propagate_sky(&mut sky_queue, &mut dirty);
        self.propagate_block(&mut block_queue, &mut dirty);
        dirty
    }

    fn build_update_packets(
        &self,
        dirty: &HashMap<(i32, i32), (u64, u64)>,
        exclude: Option<(i32, i32)>,
    ) -> Vec<(i32, i32, Vec<u8>)> {
        let mut updates = Vec::new();
        let mut keys: Vec<(i32, i32)> = dirty.keys().copied().collect();
        keys.sort_unstable();
        for cpos in keys {
            if Some(cpos) == exclude {
                continue;
            }
            let (sky_mask, block_mask) = dirty[&cpos];
            if sky_mask == 0 && block_mask == 0 {
                continue;
            }
            if let Some(chunk) = self.chunks.get(&cpos) {
                let payload = chunk.encode_update_light_packet(
                    self.spec, cpos.0, cpos.1, sky_mask, block_mask,
                );
                updates.push((cpos.0, cpos.1, payload));
            }
        }
        updates
    }

    fn on_block_changes<F>(
        &mut self,
        edits: &[(i32, i32, i32, u32, u32)],
        changes_for_chunk: &F,
    ) -> Vec<(i32, i32, Vec<u8>)>
    where
        F: Fn(i32, i32) -> Option<BTreeMap<(i32, i32, i32), u32>>,
    {
        let valid_y = self.spec.min_y..self.spec.max_y;
        let Some(&(x, _, z, _, _)) = edits.iter().find(|edit| valid_y.contains(&edit.1)) else {
            return Vec::new();
        };
        let cx = x.div_euclid(16);
        let cz = z.div_euclid(16);
        let cpos = (cx, cz);
        let chunk_loaded = self.chunks.contains_key(&(cx, cz));
        let neighbor_loaded = CARDINAL_4
            .iter()
            .any(|&(dx, dz)| self.chunks.contains_key(&(cx + dx, cz + dz)));
        if !chunk_loaded && !neighbor_loaded {
            return Vec::new();
        }

        let mut dirty = if chunk_loaded {
            HashMap::new()
        } else {
            // Restore the pre-edit states so removal can reach stale light from
            // this chunk in cached neighbors, even if the chunk was evicted.
            let old_changes = |qx: i32, qz: i32| {
                let mut map = changes_for_chunk(qx, qz).unwrap_or_default();
                if (qx, qz) == cpos {
                    for &(x, y, z, old_state, _) in edits.iter().rev() {
                        if (x.div_euclid(16), z.div_euclid(16)) == cpos && valid_y.contains(&y) {
                            map.insert((x.rem_euclid(16), y, z.rem_euclid(16)), old_state);
                        }
                    }
                }
                Some(map)
            };
            self.ensure_chunk_loaded(cx, cz, &old_changes)
        };

        let height = self.spec.height();
        let top_y = self.spec.max_y - 1;
        let ts = self.bump_clock();
        let mut sky_remove = VecDeque::new();
        let mut sky_openings = Vec::new();
        let mut sky_sources = Vec::new();
        let mut block_remove = VecDeque::new();
        let mut block_openings = Vec::new();
        let mut block_sources = Vec::new();
        let mut columns = [false; 256];
        let mut sky_mask = 0;
        let mut block_mask = 0;
        let chunk = self.chunks.get_mut(&cpos).expect("edited chunk is loaded");

        // Apply every state before propagating light. Clear the original removal
        // seeds as they are queued so overlapping edits share one removal walk.
        for &(x, y, z, _, new_state) in edits {
            debug_assert_eq!((x.div_euclid(16), z.div_euclid(16)), cpos);
            if !valid_y.contains(&y) || (x.div_euclid(16), z.div_euclid(16)) != cpos {
                continue;
            }
            let lx = x.rem_euclid(16) as usize;
            let lz = z.rem_euclid(16) as usize;
            let layer = (y - self.spec.min_y) as usize;
            let col = (lz << 4) | lx;
            let at = (layer << 8) | col;
            let old_state = std::mem::replace(&mut chunk.blocks[at], new_state as u16).into();
            if old_state == new_state {
                continue;
            }
            columns[col] = true;
            let old_filter = blocks::light_filter(old_state);
            let new_filter = blocks::light_filter(new_state);
            let old_emit = blocks::light_emission(old_state);
            let new_emit = blocks::light_emission(new_state);
            let section_bit = 1_u64 << ((layer >> 4) + 1);

            if self.spec.has_sky_light {
                if new_filter < old_filter {
                    sky_openings.push((x, y, z));
                } else if new_filter > old_filter {
                    let old_sky = chunk.get_sky(lx, layer, lz);
                    if old_sky > 0 {
                        chunk.set_sky(lx, layer, lz, 0);
                        sky_mask |= section_bit;
                        sky_remove.push_back((x, y, z, old_sky));
                    }
                }
                if y == top_y && old_filter != new_filter {
                    sky_sources.push((x, y, z));
                }
            }
            if new_emit < old_emit || new_filter > old_filter {
                let old_block = chunk.get_block(lx, layer, lz);
                if old_block > 0 {
                    chunk.set_block(lx, layer, lz, 0);
                    block_mask |= section_bit;
                    block_remove.push_back((x, y, z, old_block));
                }
            }
            if new_filter < old_filter {
                block_openings.push((x, y, z));
            }
            if new_emit > 0 && (new_emit != old_emit || new_filter != old_filter) {
                block_sources.push((x, y, z));
            }
        }
        for (col, changed) in columns.into_iter().enumerate() {
            if changed {
                chunk.update_column_heightmap(col & 15, col >> 4, height);
            }
        }
        chunk.last_used = ts;
        if sky_mask != 0 || block_mask != 0 {
            let masks = dirty.entry(cpos).or_default();
            masks.0 |= sky_mask;
            masks.1 |= block_mask;
        }

        let mut sky_prop = VecDeque::new();
        while let Some((px, py, pz, old_val)) = sky_remove.pop_front() {
            for (dx, dy, dz) in DIRS_6 {
                let (nx, ny, nz) = (px + dx, py + dy, pz + dz);
                let Some(level) = self.try_get_sky(nx, ny, nz).filter(|&level| level > 0) else {
                    continue;
                };
                if level < old_val || (dy == -1 && old_val == 15 && level == 15) {
                    self.try_set_sky(nx, ny, nz, 0, &mut dirty);
                    if ny == top_y {
                        sky_sources.push((nx, ny, nz));
                    }
                    sky_remove.push_back((nx, ny, nz, level));
                } else {
                    sky_prop.push_back((nx, ny, nz));
                }
            }
        }
        // Top cells receive sky light directly from above the world.
        for (x, y, z) in sky_sources {
            if let Some((cur, filter)) = self.try_get_sky_and_filter(x, y, z) {
                let level = 15 - filter;
                if level > cur {
                    self.try_set_sky(x, y, z, level, &mut dirty);
                    sky_prop.push_back((x, y, z));
                }
            }
        }
        for (x, y, z) in sky_openings {
            for (dx, dy, dz) in DIRS_6 {
                let (nx, ny, nz) = (x + dx, y + dy, z + dz);
                if self.try_get_sky(nx, ny, nz).unwrap_or(0) > 1 {
                    sky_prop.push_back((nx, ny, nz));
                }
            }
        }
        self.propagate_sky(&mut sky_prop, &mut dirty);

        let mut block_prop = VecDeque::new();
        while let Some((px, py, pz, old_val)) = block_remove.pop_front() {
            for (dx, dy, dz) in DIRS_6 {
                let (nx, ny, nz) = (px + dx, py + dy, pz + dz);
                let Some((level, emission)) = self.try_get_block_and_emit(nx, ny, nz) else {
                    continue;
                };
                if level == 0 {
                    continue;
                }
                if level < old_val {
                    self.try_set_block_light(nx, ny, nz, 0, &mut dirty);
                    if emission > 0 {
                        block_sources.push((nx, ny, nz));
                    }
                    block_remove.push_back((nx, ny, nz, level));
                } else {
                    block_prop.push_back((nx, ny, nz));
                }
            }
        }
        for (x, y, z) in block_sources {
            if let Some((level, emission)) = self.try_get_block_and_emit(x, y, z) {
                if emission > level {
                    self.try_set_block_light(x, y, z, emission, &mut dirty);
                    block_prop.push_back((x, y, z));
                }
            }
        }
        for (x, y, z) in block_openings {
            for (dx, dy, dz) in DIRS_6 {
                let (nx, ny, nz) = (x + dx, y + dy, z + dz);
                if self.try_get_block_light(nx, ny, nz).unwrap_or(0) > 1 {
                    block_prop.push_back((nx, ny, nz));
                }
            }
        }
        self.propagate_block(&mut block_prop, &mut dirty);

        self.build_update_packets(&dirty, None)
    }
}

pub struct LightEngine {
    overworld: Mutex<DimLightCache>,
    nether: Mutex<DimLightCache>,
    end: Mutex<DimLightCache>,
    /// Sign text of the world, put into the chunk packets' block entities.
    signs: std::sync::RwLock<Option<std::sync::Arc<crate::signs::SignStore>>>,
}

impl Default for LightEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl LightEngine {
    pub fn new() -> Self {
        Self {
            overworld: Mutex::new(DimLightCache::new(Dimension::Overworld)),
            nether: Mutex::new(DimLightCache::new(Dimension::Nether)),
            end: Mutex::new(DimLightCache::new(Dimension::End)),
            signs: std::sync::RwLock::new(None),
        }
    }

    /// Gives the engine the world's sign text store.
    pub fn set_sign_store(&self, store: std::sync::Arc<crate::signs::SignStore>) {
        *self.signs.write().unwrap_or_else(|e| e.into_inner()) = Some(store);
    }

    fn cache_for(&self, dim: Dimension) -> std::sync::MutexGuard<'_, DimLightCache> {
        let m = match dim {
            Dimension::Overworld => &self.overworld,
            Dimension::Nether => &self.nether,
            Dimension::End => &self.end,
        };
        m.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn with_cached_chunk<R>(
        &self,
        dim: Dimension,
        chunk: (i32, i32),
        sample: impl FnOnce(CachedChunkRead<'_>) -> R,
    ) -> Option<R> {
        let cache = self.cache_for(dim);
        cache
            .chunks
            .contains_key(&chunk)
            .then(|| sample(CachedChunkRead(&cache)))
    }

    /// Encodes chunk `(cx, cz)` in `dim` using cached blocks + cross-chunk light.
    /// Returns `(map_chunk_payload, neighbor_update_light_packets)` where each
    /// neighbor entry is `(ncx, ncz, update_light_payload)`.
    pub fn encode_chunk_packet<F>(
        &self,
        dim: Dimension,
        cx: i32,
        cz: i32,
        changes_for_chunk: F,
    ) -> (Vec<u8>, Vec<(i32, i32, Vec<u8>)>)
    where
        F: Fn(i32, i32) -> Option<BTreeMap<(i32, i32, i32), u32>>,
    {
        // Generate + locally light the chunk before taking the dimension lock so several
        // chunks can be built on different threads at once.
        let prebuilt = {
            let cache = self.cache_for(dim);
            if cache.chunks.contains_key(&(cx, cz)) { None } else { Some(cache.spec) }
        }
        .map(|spec| {
            let changes = changes_for_chunk(cx, cz);
            build_local_chunk(spec, cx, cz, changes.as_ref(), 0)
        });
        let mut cache = self.cache_for(dim);
        let dirty = cache.ensure_chunk_loaded_with(cx, cz, &changes_for_chunk, prebuilt);
        let neighbor_updates = cache.build_update_packets(&dirty, Some((cx, cz)));
        let signs = self.signs.read().unwrap_or_else(|e| e.into_inner()).clone();
        let packet = cache.chunks[&(cx, cz)].encode_chunk_packet(cache.spec, cx, cz, signs.as_deref());
        (packet, neighbor_updates)
    }

    /// Incrementally relights after `(x, y, z)` changed from `old_state` to `new_state`.
    /// Returns `(cx, cz, update_light_payload)` for every affected chunk (including neighbors).
    pub fn on_block_change<F>(
        &self,
        dim: Dimension,
        x: i32,
        y: i32,
        z: i32,
        old_state: u32,
        new_state: u32,
        changes_for_chunk: F,
    ) -> Vec<(i32, i32, Vec<u8>)>
    where
        F: Fn(i32, i32) -> Option<BTreeMap<(i32, i32, i32), u32>>,
    {
        self.on_block_changes(dim, &[(x, y, z, old_state, new_state)], changes_for_chunk)
    }

    /// Relights a batch of absolute-position edits to one chunk.
    /// `changes_for_chunk` returns the final state and each affected chunk receives one update.
    pub fn on_block_changes<F>(
        &self,
        dim: Dimension,
        edits: &[(i32, i32, i32, u32, u32)],
        changes_for_chunk: F,
    ) -> Vec<(i32, i32, Vec<u8>)>
    where
        F: Fn(i32, i32) -> Option<BTreeMap<(i32, i32, i32), u32>>,
    {
        self.cache_for(dim).on_block_changes(edits, &changes_for_chunk)
    }

    /// Queries sky light at `(x, y, z)` in `dim` (loading the chunk into the cache if needed).
    pub fn sky_light<F>(&self, dim: Dimension, x: i32, y: i32, z: i32, changes_for_chunk: F) -> u8
    where
        F: Fn(i32, i32) -> Option<BTreeMap<(i32, i32, i32), u32>>,
    {
        let mut cache = self.cache_for(dim);
        if !cache.spec.has_sky_light || !(cache.spec.min_y..cache.spec.max_y).contains(&y) {
            return 0;
        }
        cache.ensure_chunk_loaded(x.div_euclid(16), z.div_euclid(16), &changes_for_chunk);
        cache.try_get_sky(x, y, z).unwrap_or(0)
    }

    /// Queries block light at `(x, y, z)` in `dim` (loading the chunk into the cache if needed).
    pub fn block_light<F>(&self, dim: Dimension, x: i32, y: i32, z: i32, changes_for_chunk: F) -> u8
    where
        F: Fn(i32, i32) -> Option<BTreeMap<(i32, i32, i32), u32>>,
    {
        let mut cache = self.cache_for(dim);
        if !(cache.spec.min_y..cache.spec.max_y).contains(&y) {
            return 0;
        }
        cache.ensure_chunk_loaded(x.div_euclid(16), z.div_euclid(16), &changes_for_chunk);
        cache.try_get_block_light(x, y, z).unwrap_or(0)
    }

    /// Ensures chunk `(cx, cz)` is cached and returns any neighbor `Update Light` packets.
    #[allow(dead_code)]
    pub fn ensure_chunk<F>(
        &self,
        dim: Dimension,
        cx: i32,
        cz: i32,
        changes_for_chunk: F,
    ) -> Vec<(i32, i32, Vec<u8>)>
    where
        F: Fn(i32, i32) -> Option<BTreeMap<(i32, i32, i32), u32>>,
    {
        let mut cache = self.cache_for(dim);
        let dirty = cache.ensure_chunk_loaded(cx, cz, &changes_for_chunk);
        cache.build_update_packets(&dirty, Some((cx, cz)))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use mc_protocol::codec::PacketReader;

    use crate::{
        blocks,
        config::WorldConfig,
        furnace,
        world::{Dimension, World},
    };

    #[test]
    fn chunk_packet_lists_block_entities_of_generated_and_placed_blocks() {
        let world = temp_world();
        let chest = 3787_u32;
        let (cx, cz) = (40, 40);
        let (x, y, z) = (cx * 16 + 3, 70, cz * 16 + 5);
        let count_at = |packet: &[u8]| {
            // The entry bytes: xz, y (i16), type varint 1, empty compound.
            let entry = [0x35_u8, 0x00, 0x46, 1, 10, 0];
            packet.windows(entry.len()).filter(|w| *w == entry).count()
        };
        let before = world.chunk_packet_sync_in(Dimension::Overworld, cx, cz).unwrap();
        assert_eq!(count_at(&before), 0);
        world.set_block_sync_in(Dimension::Overworld, x, y, z, chest).unwrap();
        let after = world.chunk_packet_sync_in(Dimension::Overworld, cx, cz).unwrap();
        assert_eq!(count_at(&after), 1);
    }

    fn temp_world() -> Arc<World> {
        let dir = std::env::temp_dir().join(format!("rustmc-light-{}", rand::random::<u64>()));
        Arc::new(
            World::open(WorldConfig {
                path: dir,
                ..WorldConfig::default()
            })
            .unwrap(),
        )
    }

    fn decode_update_light_coords(payload: &[u8]) -> (i32, i32, i64, i64, i64, i64) {
        let mut r = PacketReader::new(payload);
        let cx = r.read_varint().unwrap();
        let cz = r.read_varint().unwrap();
        let read_mask = |r: &mut PacketReader<'_>| -> i64 {
            let n = r.read_varint().unwrap();
            let mut m = 0_i64;
            for _ in 0..n {
                m = r.read_i64().unwrap();
            }
            m
        };
        let sky_mask = read_mask(&mut r);
        let block_mask = read_mask(&mut r);
        let empty_sky = read_mask(&mut r);
        let empty_block = read_mask(&mut r);
        let sky_count = r.read_varint().unwrap() as usize;
        assert_eq!(sky_count, sky_mask.count_ones() as usize);
        for _ in 0..sky_count {
            let bytes = r.read_byte_array(mc_protocol::chunk::LIGHT_ARRAY_BYTES).unwrap();
            assert_eq!(bytes.len(), mc_protocol::chunk::LIGHT_ARRAY_BYTES);
        }
        let block_count = r.read_varint().unwrap() as usize;
        assert_eq!(block_count, block_mask.count_ones() as usize);
        for _ in 0..block_count {
            let bytes = r.read_byte_array(mc_protocol::chunk::LIGHT_ARRAY_BYTES).unwrap();
            assert_eq!(bytes.len(), mc_protocol::chunk::LIGHT_ARRAY_BYTES);
        }
        r.finish().unwrap();
        (cx, cz, sky_mask, block_mask, empty_sky, empty_block)
    }

    #[test]
    fn bulk_lighting_updates_each_loaded_chunk_once_and_clears_neighbor() {
        let world = temp_world();
        let dim = Dimension::Overworld;
        let _ = world.chunk_packet_sync_in(dim, 0, 0).unwrap();
        let _ = world.chunk_packet_sync_in(dim, 1, 0).unwrap();
        let updates = Arc::new(Mutex::new(Vec::new()));
        let sink = updates.clone();
        world.set_light_update_hook(Arc::new(move |_, cx, cz, _| {
            sink.lock().unwrap().push((cx, cz));
        }));
        let line: Vec<_> = (2..14).map(|z| (15, 230, z)).collect();
        let torch = blocks::by_name("torch").unwrap().default_state;
        for (state, expected) in [(torch, 13), (blocks::AIR, 0)] {
            world.edit_chunk(dim, (0, 0), &line, |_, _| Some(state)).unwrap();
            assert_eq!(world.block_light_sync(16, 230, 8), expected);
            let mut sent = std::mem::take(&mut *updates.lock().unwrap());
            sent.sort_unstable();
            assert_eq!(sent, [(0, 0), (1, 0)]);
        }
        std::fs::remove_dir_all(world.root()).unwrap();
    }

    #[test]
    fn block_light_crosses_chunk_border_and_relights_on_place_and_remove_torch() {
        let world = temp_world();
        let updates: Arc<Mutex<Vec<(Dimension, i32, i32, Vec<u8>)>>> = Arc::new(Mutex::new(Vec::new()));
        let sink = updates.clone();
        world.set_light_update_hook(Arc::new(move |dim, cx, cz, payload| {
            sink.lock().unwrap().push((dim, cx, cz, payload));
        }));

        // Load chunks (0, 0) and (1, 0) into the cache.
        world.chunk_packet_sync_in(Dimension::Overworld, 0, 0).unwrap();
        world.chunk_packet_sync_in(Dimension::Overworld, 1, 0).unwrap();
        updates.lock().unwrap().clear();

        // Place a torch at x=15 (chunk 0,0 border) y=65 z=8.
        world.set_block_sync(15, 65, 8, blocks::TORCH).unwrap();
        assert_eq!(world.block_light_sync(15, 65, 8), 14);
        assert_eq!(world.block_light_sync(16, 65, 8), 13); // across border into chunk (1, 0)
        assert_eq!(world.block_light_sync(17, 65, 8), 12);
        assert_eq!(world.block_light_sync(28, 65, 8), 1);
        assert_eq!(world.block_light_sync(29, 65, 8), 0);

        let place_updates: Vec<_> = updates.lock().unwrap().drain(..).collect();
        let chunks_updated: Vec<(i32, i32)> = place_updates
            .iter()
            .map(|(dim, cx, cz, payload)| {
                assert_eq!(*dim, Dimension::Overworld);
                let (px, pz, _, bm, _, _) = decode_update_light_coords(payload);
                assert_eq!((px, pz), (*cx, *cz));
                assert_ne!(bm, 0, "blockLightMask should be non-zero when placing torch");
                (*cx, *cz)
            })
            .collect();
        assert!(chunks_updated.contains(&(0, 0)), "chunk (0,0) must receive Update Light");
        assert!(chunks_updated.contains(&(1, 0)), "neighbor chunk (1,0) must receive Update Light");

        // Place a weaker redstone torch inside the torch's radius at (18, 65, 8) (emit=7).
        let redstone_torch = blocks::by_name("redstone_torch").unwrap().default_state;
        assert_eq!(blocks::light_emission(redstone_torch), 7);
        world.set_block_sync(18, 65, 8, redstone_torch).unwrap();
        assert_eq!(world.block_light_sync(18, 65, 8), 11); // torch still brighter here
        updates.lock().unwrap().clear();

        // Remove the bright torch: its light is cleared across both chunks while
        // the redstone torch's 7 light survives and re-propagates!
        world.set_block_sync(15, 65, 8, blocks::AIR).unwrap();
        assert_eq!(world.block_light_sync(18, 65, 8), 7);
        assert_eq!(world.block_light_sync(17, 65, 8), 6);
        assert_eq!(world.block_light_sync(16, 65, 8), 5);
        assert_eq!(world.block_light_sync(15, 65, 8), 4);

        // Now remove the redstone torch too -> everything returns to 0 across both chunks.
        updates.lock().unwrap().clear();
        world.set_block_sync(18, 65, 8, blocks::AIR).unwrap();
        assert_eq!(world.block_light_sync(18, 65, 8), 0);
        assert_eq!(world.block_light_sync(16, 65, 8), 0);
        assert_eq!(world.block_light_sync(15, 65, 8), 0);
        let remove_updates: Vec<_> = updates.lock().unwrap().drain(..).collect();
        let removed_chunks: Vec<(i32, i32)> = remove_updates
            .iter()
            .map(|(_, cx, cz, payload)| {
                let (px, pz, _, _, _, empty_bm) = decode_update_light_coords(payload);
                assert_eq!((px, pz), (*cx, *cz));
                assert_ne!(empty_bm, 0, "emptyBlockLightMask should clear darkened sections");
                (*cx, *cz)
            })
            .collect();
        assert!(removed_chunks.contains(&(0, 0)));
        assert!(removed_chunks.contains(&(1, 0)));

        std::fs::remove_dir_all(world.root()).unwrap();
    }

    #[test]
    fn sky_light_crosses_chunk_border_and_relights_after_covering_and_uncovering_column() {
        let world = temp_world();
        // Terrain is not flat: build the test structures well above every nearby tree.
        let o = (4..=19).flat_map(|x| (4..=10).map(move |z| (x, z)))
            .map(|(x, z)| crate::terrain::column(x, z).height).max().unwrap() + 18 - 65;
        let updates: Arc<Mutex<Vec<(i32, i32, Vec<u8>)>>> = Arc::new(Mutex::new(Vec::new()));
        let sink = updates.clone();
        world.set_light_update_hook(Arc::new(move |_, cx, cz, payload| {
            sink.lock().unwrap().push((cx, cz, payload));
        }));

        world.chunk_packet_sync_in(Dimension::Overworld, 0, 0).unwrap();
        world.chunk_packet_sync_in(Dimension::Overworld, 1, 0).unwrap();

        // Build a sealed stone room spanning the chunk border (interior at (15, 65..=69, 8) and (16, 65..=69, 8))
        // with a 1-block skylight opening at (15, 70, 8).
        for y in 64 + o..=70 + o {
            for z in 7..=9 {
                for x in 14..=17 {
                    let is_interior = (x == 15 || x == 16) && z == 8 && y < 70 + o && y > 64 + o;
                    let is_skylight = x == 15 && z == 8 && y == 70 + o;
                    if !is_interior && !is_skylight {
                        world.set_block_sync(x, y, z, blocks::STONE).unwrap();
                    }
                }
            }
        }

        // Direct sky column at x=15 has 15; across the border at x=16 under roof gets 14.
        assert_eq!(world.sky_light_sync(15, 69 + o, 8), 15);
        assert_eq!(world.sky_light_sync(15, 65 + o, 8), 15);
        assert_eq!(world.sky_light_sync(16, 69 + o, 8), 14);
        assert_eq!(world.sky_light_sync(16, 65 + o, 8), 14);

        // Cover the skylit column at (15, 70, 8) with stone -> entire room goes dark across both chunks!
        updates.lock().unwrap().clear();
        world.set_block_sync(15, 70 + o, 8, blocks::STONE).unwrap();
        assert_eq!(world.sky_light_sync(15, 69 + o, 8), 0);
        assert_eq!(world.sky_light_sync(15, 65 + o, 8), 0);
        assert_eq!(world.sky_light_sync(16, 69 + o, 8), 0);
        assert_eq!(world.sky_light_sync(16, 65 + o, 8), 0);

        let cover_updates: Vec<_> = updates.lock().unwrap().drain(..).collect();
        let cover_chunks: Vec<(i32, i32)> = cover_updates
            .iter()
            .map(|(cx, cz, payload)| {
                let (px, pz, sm, _, esm, _) = decode_update_light_coords(payload);
                assert_eq!((px, pz), (*cx, *cz));
                assert_ne!(sm | esm, 0, "sky light masks must be updated");
                (*cx, *cz)
            })
            .collect();
        assert!(cover_chunks.contains(&(0, 0)));
        assert!(cover_chunks.contains(&(1, 0)));

        // Uncover (15, 70, 8) -> sky light floods back down and across the border!
        world.set_block_sync(15, 70 + o, 8, blocks::AIR).unwrap();
        assert_eq!(world.sky_light_sync(15, 65 + o, 8), 15);
        assert_eq!(world.sky_light_sync(16, 65 + o, 8), 14);

        std::fs::remove_dir_all(world.root()).unwrap();
    }

    #[test]
    fn leaves_attenuate_sky_light_and_lit_furnace_updates_block_light() {
        let world = temp_world();
        world.chunk_packet_sync_in(Dimension::Overworld, 0, 0).unwrap();

        // Build a narrow 1x1 stone chimney at (5, 65..=70, 5) open on top.
        for y in 65..=70 {
            for (dx, dz) in [(-1, 0), (1, 0), (0, -1), (0, 1)] {
                world.set_block_sync(5 + dx, y, 5 + dz, blocks::STONE).unwrap();
            }
        }
        assert_eq!(world.sky_light_sync(5, 68, 5), 15);
        // Place two oak leaf blocks at y=70 and y=69 (filter_light = 1 each).
        world.set_block_sync(5, 70, 5, blocks::OAK_LEAVES).unwrap();
        assert_eq!(world.sky_light_sync(5, 70, 5), 14);
        world.set_block_sync(5, 69, 5, blocks::OAK_LEAVES).unwrap();
        assert_eq!(world.sky_light_sync(5, 69, 5), 13);

        // Lit vs unlit furnace block light emission.
        let unlit = blocks::FURNACE;
        let lit = furnace::state_with_lit(unlit, true);
        assert_eq!(blocks::light_emission(unlit), 0);
        assert_eq!(blocks::light_emission(lit), 13);

        world.set_block_sync(8, 65, 8, lit).unwrap();
        assert_eq!(world.block_light_sync(8, 65, 8), 13);
        assert_eq!(world.block_light_sync(9, 65, 8), 12);
        world.set_block_sync(8, 65, 8, unlit).unwrap();
        assert_eq!(world.block_light_sync(8, 65, 8), 0);
        assert_eq!(world.block_light_sync(9, 65, 8), 0);

        std::fs::remove_dir_all(world.root()).unwrap();
    }

    #[test]
    fn chunk_loading_stitches_preexisting_light_across_border() {
        let world = temp_world();
        // Place torch in chunk (1, 0) BEFORE either chunk is loaded in the light cache.
        world.set_block_sync(16, 65, 8, blocks::TORCH).unwrap();

        let updates: Arc<Mutex<Vec<(i32, i32)>>> = Arc::new(Mutex::new(Vec::new()));
        let sink = updates.clone();
        world.set_light_update_hook(Arc::new(move |_, cx, cz, _| {
            sink.lock().unwrap().push((cx, cz));
        }));

        // Load (0, 0) first: torch in (1, 0) is not loaded yet.
        world.chunk_packet_sync_in(Dimension::Overworld, 0, 0).unwrap();
        assert_eq!(world.block_light_sync(15, 65, 8), 0);

        // Now load (1, 0): border stitching floods light into (0, 0) and notifies (0, 0).
        world.chunk_packet_sync_in(Dimension::Overworld, 1, 0).unwrap();
        assert_eq!(world.block_light_sync(16, 65, 8), 14);
        assert_eq!(world.block_light_sync(15, 65, 8), 13);
        assert!(updates.lock().unwrap().contains(&(0, 0)));

        std::fs::remove_dir_all(world.root()).unwrap();
    }
}
