//! Village generator (plains, desert, savanna and taiga palettes).
//!
//! A village is a well on a plaza with four roads (the "arms") running along
//! the axes. Houses and farms are attached to slots on both sides of every arm.
//! Each piece adapts to the terrain around it (foundation below, clearing
//! above) using only `terrain::column`, so the result is independent of which
//! chunk asks for it.

use crate::{
    biomes::Biome,
    blk, blocks,
    loot::LootKind,
    structures::{Builder, Rng, Structure, StructureKind, STRUCTURE_SEED, dir_name, flatness, ground, region_candidates},
    terrain::{self, SEA_LEVEL},
    wgblocks,
};

pub(crate) const VILLAGE_REGION_BLOCKS: i32 = crate::structures::VILLAGE_REGION_CHUNKS * 16;
const ARM_LENGTH: i32 = 44;
const SLOT_DISTANCES: [i32; 3] = [15, 27, 39];

struct Palette {
    planks: u32,
    log: u32,
    floor: u32,
    foundation: u32,
    stairs: &'static str,
    ridge: u32,
    fence: &'static str,
    door: &'static str,
    path: u32,
}

fn palette(biome: Biome) -> Palette {
    match biome {
        Biome::Desert => Palette {
            planks: blk!("cut_sandstone"),
            log: blk!("sandstone"),
            floor: blk!("smooth_sandstone"),
            foundation: blk!("sandstone"),
            stairs: "sandstone_stairs",
            ridge: blk!("sandstone"),
            fence: "birch_fence",
            door: "birch_door",
            path: blk!("sandstone"),
        },
        Biome::Savanna => Palette {
            planks: blk!("acacia_planks"),
            log: blk!("acacia_log"),
            floor: blocks::COBBLESTONE,
            foundation: blocks::COBBLESTONE,
            stairs: "acacia_stairs",
            ridge: blk!("acacia_planks"),
            fence: "acacia_fence",
            door: "acacia_door",
            path: blk!("dirt_path"),
        },
        Biome::Taiga | Biome::SnowyTaiga | Biome::SnowyPlains => Palette {
            planks: blk!("spruce_planks"),
            log: blk!("spruce_log"),
            floor: blocks::COBBLESTONE,
            foundation: blocks::COBBLESTONE,
            stairs: "spruce_stairs",
            ridge: blk!("spruce_planks"),
            fence: "spruce_fence",
            door: "spruce_door",
            path: blk!("dirt_path"),
        },
        _ => Palette {
            planks: blocks::OAK_PLANKS,
            log: blocks::OAK_LOG,
            floor: blocks::COBBLESTONE,
            foundation: blocks::COBBLESTONE,
            stairs: "oak_stairs",
            ridge: blocks::OAK_PLANKS,
            fence: "oak_fence",
            door: "oak_door",
            path: blk!("dirt_path"),
        },
    }
}

fn village_biome(biome: Biome) -> bool {
    matches!(
        biome,
        Biome::Plains | Biome::SunflowerPlains | Biome::Desert | Biome::Savanna | Biome::Taiga
    )
}

/// Local coordinate frame of a piece: `u` runs along the road, `v` away from it.
struct Frame {
    cx: i32,
    cz: i32,
    udir: (i32, i32),
    vdir: (i32, i32),
    u0: i32,
    v0: i32,
}

impl Frame {
    fn world(&self, u: i32, v: i32) -> (i32, i32) {
        (
            self.cx + self.udir.0 * (self.u0 + u) + self.vdir.0 * (self.v0 + v),
            self.cz + self.udir.1 * (self.u0 + u) + self.vdir.1 * (self.v0 + v),
        )
    }

    fn v_name(&self) -> &'static str {
        dir_name(self.vdir.0, self.vdir.1)
    }

    fn back_name(&self) -> &'static str {
        dir_name(-self.vdir.0, -self.vdir.1)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HouseKind {
    Small,
    Medium,
    Smith,
    Library,
}

impl HouseKind {
    fn size(self) -> (i32, i32) {
        match self {
            Self::Small => (5, 5),
            Self::Medium | Self::Smith | Self::Library => (7, 5),
        }
    }
}

pub fn generate(rx: i32, rz: i32) -> Option<Structure> {
    let mut rng = Rng::new(STRUCTURE_SEED ^ 0x5649_4C4C, rx, rz);
    if !rng.chance(0.8) {
        return None;
    }
    let (cx, cz) = region_candidates(
        STRUCTURE_SEED ^ 0x5649_4C4D,
        rx,
        rz,
        VILLAGE_REGION_BLOCKS,
        64,
        14,
    )
    .into_iter()
    .find(|&(x, z)| {
        let column = terrain::column(x, z);
        village_biome(column.biome) && column.height >= SEA_LEVEL + 1 && flatness(x, z, 22).is_some_and(|d| d <= 6)
    })?;
    let biome = terrain::column(cx, cz).biome;
    let pal = palette(biome);
    let mut b = Builder::default();
    let g0 = ground(cx, cz);
    build_well(&mut b, cx, g0, cz, &pal, &mut rng);

    // Roads.
    let arms: [(i32, i32); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];
    for &(dx, dz) in &arms {
        let (px, pz) = (dz.abs(), dx.abs());
        for t in 4..=ARM_LENGTH {
            for w in -1..=1 {
                road_cell(&mut b, cx + dx * t + px * w, cz + dz * t + pz * w, &pal, &mut rng);
            }
        }
        // Lamp posts between the house slots.
        for t in [9, 21, 33] {
            let side = if rng.chance(0.5) { 2 } else { -2 };
            lamp(&mut b, cx + dx * t + px * side, cz + dz * t + pz * side, &pal);
        }
    }

    // Slots, shuffled.
    let mut slots = Vec::new();
    for (arm, _) in arms.iter().enumerate() {
        for &d in &SLOT_DISTANCES {
            for side in [-1, 1] {
                slots.push((arm, d, side));
            }
        }
    }
    for i in (1..slots.len()).rev() {
        let j = rng.below(i as u64 + 1) as usize;
        slots.swap(i, j);
    }
    let target_houses = rng.range(5, 10);
    let (mut houses, mut farms) = (0, 0);
    for (arm, d, side) in slots {
        if houses >= target_houses {
            break;
        }
        let (dx, dz) = arms[arm];
        let perp = (dz.abs() * side, dx.abs() * side);
        let want_farm = farms < 2 && rng.chance(0.3);
        let (w, depth, kind) = if want_farm {
            (9, 9, None)
        } else {
            let kind = *rng.pick(&[HouseKind::Small, HouseKind::Medium, HouseKind::Medium, HouseKind::Smith, HouseKind::Library]);
            let (w, depth) = kind.size();
            (w, depth, Some(kind))
        };
        let frame = Frame {
            cx,
            cz,
            udir: (dx, dz),
            vdir: perp,
            u0: d - w / 2,
            v0: 3,
        };
        let (fx, fz) = frame.world(w / 2, 0);
        let y0 = ground(fx, fz);
        let tolerance = if want_farm { 1 } else { 2 };
        if !footprint_ok(&frame, w, depth, y0, tolerance) {
            continue;
        }
        match kind {
            None => {
                build_farm(&mut b, &frame, y0, &pal, &mut rng);
                farms += 1;
            }
            Some(kind) => {
                build_house(&mut b, &frame, kind, y0, &pal, &mut rng);
                houses += 1;
            }
        }
    }
    if houses < 3 {
        return None;
    }
    // A couple of villagers around the well.
    for _ in 0..2 {
        let (x, z) = (cx + rng.range(-3, 3), cz + rng.range(-3, 3));
        b.villagers.push([f64::from(x) + 0.5, f64::from(ground(x, z) + 1), f64::from(z) + 0.5]);
    }
    Some(b.finish(StructureKind::Village))
}

fn footprint_ok(frame: &Frame, w: i32, d: i32, y0: i32, tolerance: i32) -> bool {
    for v in -1..=d {
        for u in -1..=w {
            let (x, z) = frame.world(u, v);
            let column = terrain::column(x, z);
            if column.height <= SEA_LEVEL
                || column.biome.is_ocean()
                || matches!(column.biome, Biome::River | Biome::FrozenRiver)
                || (column.height - y0).abs() > tolerance
            {
                return false;
            }
        }
    }
    true
}

fn road_cell(b: &mut Builder, x: i32, z: i32, pal: &Palette, rng: &mut Rng) {
    let column = terrain::column(x, z);
    if column.height <= SEA_LEVEL || column.biome.is_ocean() || matches!(column.biome, Biome::River | Biome::FrozenRiver) {
        return;
    }
    let h = column.height;
    let state = if rng.chance(0.08) {
        blocks::GRAVEL
    } else if rng.chance(0.04) {
        blocks::COBBLESTONE
    } else {
        pal.path
    };
    b.set(x, h, z, state);
    b.fill(x, h + 1, z, x, h + 3, z, blocks::AIR);
}

fn lamp(b: &mut Builder, x: i32, z: i32, pal: &Palette) {
    let column = terrain::column(x, z);
    if column.height <= SEA_LEVEL {
        return;
    }
    let h = column.height;
    let fence = wgblocks::state(pal.fence);
    b.fill(x, h + 1, z, x, h + 2, z, fence);
    b.set(x, h + 3, z, blocks::TORCH);
}

fn build_well(b: &mut Builder, cx: i32, g0: i32, cz: i32, pal: &Palette, rng: &mut Rng) {
    let cobble = blocks::COBBLESTONE;
    // Plaza and foundation.
    for dz in -4..=4 {
        for dx in -4..=4 {
            let (x, z) = (cx + dx, cz + dz);
            let h = ground(x, z);
            if dx.abs() <= 1 && dz.abs() <= 1 {
                if h < g0 {
                    b.fill(x, h, z, x, g0 - 1, z, cobble);
                }
                b.fill(x, g0 + 1, z, x, g0 + 7, z, blocks::AIR);
                b.set(x, g0, z, cobble);
            } else if terrain::column(x, z).height > SEA_LEVEL {
                b.set(x, h, z, if rng.chance(0.1) { blocks::GRAVEL } else { pal.path });
                b.fill(x, h + 1, z, x, h + 3, z, blocks::AIR);
            }
        }
    }
    // Water shaft.
    b.set(cx, g0 - 2, cz, cobble);
    b.set(cx, g0 - 1, cz, blocks::WATER);
    b.set(cx, g0, cz, blocks::WATER);
    // Rim.
    for dz in -1..=1 {
        for dx in -1..=1 {
            if dx != 0 || dz != 0 {
                b.set(cx + dx, g0 + 1, cz + dz, cobble);
            }
        }
    }
    // Posts and roof.
    let fence = wgblocks::state(pal.fence);
    for &(dx, dz) in &[(-1, -1), (1, -1), (-1, 1), (1, 1)] {
        b.fill(cx + dx, g0 + 2, cz + dz, cx + dx, g0 + 3, cz + dz, fence);
    }
    b.fill(cx - 1, g0 + 4, cz - 1, cx + 1, g0 + 4, cz + 1, blk!("cobblestone_slab"));
}

fn world_dir(frame: &Frame, du: i32, dv: i32) -> (i32, i32) {
    (frame.udir.0 * du + frame.vdir.0 * dv, frame.udir.1 * du + frame.vdir.1 * dv)
}

fn pane(frame: &Frame, along_v: bool) -> u32 {
    let (dx, dz) = if along_v { world_dir(frame, 0, 1) } else { world_dir(frame, 1, 0) };
    if dx != 0 {
        wgblocks::props("glass_pane", &[("east", "true"), ("west", "true")])
    } else {
        let _ = dz;
        wgblocks::props("glass_pane", &[("north", "true"), ("south", "true")])
    }
}

fn build_house(b: &mut Builder, f: &Frame, kind: HouseKind, y0: i32, pal: &Palette, rng: &mut Rng) {
    let (w, d) = kind.size();
    // Foundation below and clearing above (with a one block margin).
    for v in -1..=d {
        for u in -1..=w {
            let (x, z) = f.world(u, v);
            let g = ground(x, z);
            let inside = (0..w).contains(&u) && (0..d).contains(&v);
            if g < y0 && inside {
                b.fill(x, g, z, x, y0 - 1, z, pal.foundation);
            } else if g < y0 {
                b.fill(x, g, z, x, y0 - 1, z, blocks::DIRT);
            }
            b.fill(x, y0 + 1, z, x, y0 + 10, z, blocks::AIR);
            if inside {
                b.set(x, y0, z, pal.floor);
            }
        }
    }
    // Walls.
    for v in 0..d {
        for u in 0..w {
            let edge_u = u == 0 || u == w - 1;
            let edge_v = v == 0 || v == d - 1;
            if !(edge_u || edge_v) {
                continue;
            }
            let (x, z) = f.world(u, v);
            b.set(x, y0, z, pal.foundation);
            let corner = edge_u && edge_v;
            let state = if corner { pal.log } else { pal.planks };
            b.fill(x, y0 + 1, z, x, y0 + 3, z, state);
        }
    }
    // Door and its path.
    let door_u = w / 2;
    let (dx, dz) = f.world(door_u, 0);
    let facing = f.back_name();
    b.fill(dx, y0 + 1, dz, dx, y0 + 2, dz, blocks::AIR);
    b.set(dx, y0 + 1, dz, wgblocks::props(pal.door, &[("facing", facing), ("half", "lower")]));
    b.set(dx, y0 + 2, dz, wgblocks::props(pal.door, &[("facing", facing), ("half", "upper")]));
    let (px, pz) = f.world(door_u, -1);
    b.set(px, ground(px, pz), pz, pal.path);
    let (tx, tz) = f.world(door_u + 1, -1);
    b.set(
        tx,
        y0 + 2,
        tz,
        wgblocks::props("wall_torch", &[("facing", f.back_name())]),
    );
    // Windows.
    for (u, v, along_v) in [(0, d / 2, true), (w - 1, d / 2, true), (w / 2, d - 1, false)] {
        let (x, z) = f.world(u, v);
        b.set(x, y0 + 2, z, pane(f, along_v));
    }
    // Gable roof: stairs rise towards the ridge in the middle of the depth.
    let half = d / 2;
    for k in 0..=half {
        let y = y0 + 4 + k;
        for u in 0..w {
            if k == half {
                let (x, z) = f.world(u, k);
                b.set(x, y, z, pal.ridge);
            } else {
                let (x, z) = f.world(u, k);
                b.set(x, y, z, wgblocks::props(pal.stairs, &[("facing", f.v_name())]));
                let (x, z) = f.world(u, d - 1 - k);
                b.set(x, y, z, wgblocks::props(pal.stairs, &[("facing", f.back_name())]));
            }
        }
        // Gable end walls under the slope.
        if k < half {
            for v in k + 1..=d - 2 - k {
                for u in [0, w - 1] {
                    let (x, z) = f.world(u, v);
                    b.set(x, y, z, pal.planks);
                }
            }
        }
    }
    // Interior.
    let back_torch = wgblocks::props("wall_torch", &[("facing", f.back_name())]);
    let (tx, tz) = f.world(w / 2, d - 2);
    b.set(tx, y0 + 2, tz, back_torch);
    let table = blocks::CRAFTING_TABLE;
    let bed_name = *rng.pick(&["red_bed", "white_bed", "blue_bed", "green_bed", "yellow_bed"]);
    let mut bed = |b: &mut Builder, u: i32, v: i32| {
        let (fx, fz) = f.world(u, v);
        let (hx, hz) = f.world(u, v + 1);
        let facing = f.v_name();
        b.set(fx, y0 + 1, fz, wgblocks::props(bed_name, &[("facing", facing), ("part", "foot")]));
        b.set(hx, y0 + 1, hz, wgblocks::props(bed_name, &[("facing", facing), ("part", "head")]));
    };
    match kind {
        HouseKind::Small => {
            bed(b, 1, 2);
            let (x, z) = f.world(w - 2, d - 2);
            b.set(x, y0 + 1, z, table);
        }
        HouseKind::Medium => {
            bed(b, 1, 2);
            bed(b, w - 2, 2);
            let (x, z) = f.world(w / 2 - 1, d - 2);
            b.set(x, y0 + 1, z, table);
            let (x, z) = f.world(w / 2 + 1, d - 2);
            b.chest([x, y0 + 1, z], f.back_name(), LootKind::VillageHouse);
        }
        HouseKind::Smith => {
            let (x, z) = f.world(1, d - 2);
            b.set(x, y0 + 1, z, wgblocks::props("furnace", &[("facing", f.back_name())]));
            let (x, z) = f.world(w - 2, d - 2);
            b.set(x, y0 + 1, z, table);
            let (x, z) = f.world(w / 2, 1);
            b.chest([x, y0 + 1, z], f.v_name(), LootKind::VillageSmith);
            bed(b, 1, 1);
        }
        HouseKind::Library => {
            for u in 1..w - 1 {
                if u == w / 2 {
                    continue;
                }
                let (x, z) = f.world(u, d - 2);
                b.fill(x, y0 + 1, z, x, y0 + 2, z, blk!("bookshelf"));
            }
            let (x, z) = f.world(w / 2, d - 2);
            b.chest([x, y0 + 1, z], f.back_name(), LootKind::VillageLibrary);
            let (x, z) = f.world(1, 1);
            b.set(x, y0 + 1, z, table);
        }
    }
    let (vx, vz) = f.world(w / 2, d / 2);
    b.villagers.push([f64::from(vx) + 0.5, f64::from(y0 + 1), f64::from(vz) + 0.5]);
}

fn build_farm(b: &mut Builder, f: &Frame, y0: i32, pal: &Palette, rng: &mut Rng) {
    let crop = *rng.pick(&["wheat", "carrots", "potatoes", "wheat"]);
    let farmland = wgblocks::props("farmland", &[("moisture", "7")]);
    for v in -1..=9 {
        for u in -1..=9 {
            let (x, z) = f.world(u, v);
            let g = ground(x, z);
            if g < y0 {
                b.fill(x, g, z, x, y0 - 1, z, blocks::DIRT);
            }
            b.fill(x, y0 + 1, z, x, y0 + 4, z, blocks::AIR);
            if (0..9).contains(&u) && (0..9).contains(&v) {
                b.set(x, y0, z, blocks::DIRT);
            }
        }
    }
    for v in 1..=7 {
        for u in 1..=7 {
            let (x, z) = f.world(u, v);
            if u == 4 {
                b.set(x, y0, z, blocks::WATER);
            } else {
                b.set(x, y0, z, farmland);
                let age = rng.range(3, 7).to_string();
                b.set(x, y0 + 1, z, wgblocks::props(crop, &[("age", age.as_str())]));
            }
        }
    }
    // Torch posts at two corners.
    let fence = wgblocks::state(pal.fence);
    for &(u, v) in &[(0, 0), (8, 8)] {
        let (x, z) = f.world(u, v);
        b.set(x, y0 + 1, z, fence);
        b.set(x, y0 + 2, z, blocks::TORCH);
    }
    let (vx, vz) = f.world(4, 0);
    b.villagers.push([f64::from(vx) + 0.5, f64::from(y0 + 1), f64::from(vz) + 0.5]);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::structures;

    fn first_village() -> (i32, i32, std::sync::Arc<Structure>) {
        for rz in -12..12 {
            for rx in -12..12 {
                if let Some(village) = structures::village_for_region(rx, rz) {
                    return (rx, rz, village);
                }
            }
        }
        panic!("no village within 12 regions");
    }

    #[test]
    fn villages_exist_and_are_deterministic() {
        let (rx, rz, village) = first_village();
        let again = generate(rx, rz).expect("same village");
        assert_eq!(village.placement_count(), again.placement_count());
        assert_eq!(village.min, again.min);
        assert_eq!(village.max, again.max);
        assert_eq!(village.chests.len(), again.chests.len());
        assert!(village.chests.len() >= 1 || village.villagers.len() >= 3);
        assert!(village.villagers.len() >= 4);
        // Stays within its region.
        let (x0, z0) = (rx * VILLAGE_REGION_BLOCKS, rz * VILLAGE_REGION_BLOCKS);
        assert!(village.min[0] >= x0 && village.max[0] < x0 + VILLAGE_REGION_BLOCKS);
        assert!(village.min[2] >= z0 && village.max[2] < z0 + VILLAGE_REGION_BLOCKS);
        let biome = terrain::column(village.center()[0], village.center()[2]).biome;
        assert!(village_biome(biome), "{biome:?}");
    }

    #[test]
    fn village_blocks_are_consistent_across_chunk_borders() {
        let (_, _, village) = first_village();
        let c = village.center();
        // Every placement of every touched chunk shows up in the generated
        // terrain of that chunk, and neighbouring chunks agree on shared data.
        let (ccx, ccz) = (c[0].div_euclid(16), c[2].div_euclid(16));
        let mut touched = 0;
        for cz in ccz - 4..=ccz + 4 {
            for cx in ccx - 4..=ccx + 4 {
                if village.touches_chunk(cx, cz) {
                    touched += 1;
                    let mut expected = terrain::chunk_blocks_copy(cx, cz);
                    village.apply(&mut expected, cx, cz);
                    assert_eq!(expected, terrain::chunk_blocks_copy(cx, cz), "chunk {cx},{cz}");
                }
            }
        }
        assert!(touched >= 4, "village only touches {touched} chunks near its center");
        // Generating a chunk twice (cache cleared by capacity) is identical.
        assert_eq!(terrain::chunk_blocks_copy(ccx, ccz), terrain::chunk_blocks_copy(ccx, ccz));
    }

    #[test]
    fn village_has_houses_with_doors_beds_and_loot() {
        let (_, _, village) = first_village();
        let mut kinds = std::collections::HashSet::new();
        let (min, max) = (village.min, village.max);
        let (c0x, c1x) = (min[0].div_euclid(16), max[0].div_euclid(16));
        let (c0z, c1z) = (min[2].div_euclid(16), max[2].div_euclid(16));
        for cz in c0z..=c1z {
            for cx in c0x..=c1x {
                let data = terrain::chunk_blocks_copy(cx, cz);
                for &state in &data {
                    if let Some(block) = blocks::by_state(u32::from(state)) {
                        if block.name.ends_with("_door") || block.name.ends_with("_bed") || block.name == "chest" || block.name == "glass_pane" {
                            kinds.insert(block.name.rsplit('_').next().unwrap().to_string());
                        }
                    }
                }
            }
        }
        assert!(kinds.contains("door"), "{kinds:?}");
        assert!(kinds.contains("pane"), "{kinds:?}");
        assert!(kinds.contains("bed") || kinds.contains("chest"), "{kinds:?}");
    }
}
