use mc_protocol::chunk::{ChunkSection, OVERWORLD_SECTIONS, SECTION_VOLUME};

pub const AIR: u32 = 0;
pub const STONE: u32 = 1;
pub const GRASS: u32 = 9;
pub const DIRT: u32 = 10;

pub fn chunk_area(center_x: i32, center_z: i32, radius: u8) -> Vec<(i32, i32)> {
    let radius = i32::from(radius);
    let mut chunks = Vec::new();
    for z in center_z - radius..=center_z + radius {
        for x in center_x - radius..=center_x + radius {
            chunks.push((x, z));
        }
    }
    chunks.sort_by_key(|&(x, z)| {
        let dx = x - center_x;
        let dz = z - center_z;
        (dx * dx + dz * dz, dx, dz)
    });
    chunks
}

pub fn flat_sections() -> Vec<ChunkSection> {
    let mut sections = vec![ChunkSection::single(AIR); OVERWORLD_SECTIONS];
    for section in sections.iter_mut().take(7) {
        *section = ChunkSection::single(STONE);
    }
    let mut dirt_and_stone = [STONE; SECTION_VOLUME];
    for y in 12..16 {
        for z in 0..16 {
            for x in 0..16 {
                dirt_and_stone[(y << 8) | (z << 4) | x] = DIRT;
            }
        }
    }
    sections[7] = ChunkSection::from_blocks(dirt_and_stone);
    let mut grass_and_air = [AIR; SECTION_VOLUME];
    for z in 0..16 {
        for x in 0..16 {
            grass_and_air[(z << 4) | x] = GRASS;
        }
    }
    sections[8] = ChunkSection::from_blocks(grass_and_air);
    sections
}

pub fn flat_block(y: i32) -> u32 {
    match y {
        64 => GRASS,
        60..=63 => DIRT,
        -64..=59 => STONE,
        _ => AIR,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunk_area_is_sorted_by_distance_and_contains_the_full_square() {
        let chunks = chunk_area(0, 0, 2);
        assert_eq!(chunks.len(), 25);
        assert_eq!(chunks[0], (0, 0));
        assert!(chunks.contains(&(-2, -2)));
        assert!(chunks.contains(&(2, 2)));
        assert!(chunks.windows(2).all(|pair| {
            pair[0].0 * pair[0].0 + pair[0].1 * pair[0].1
                <= pair[1].0 * pair[1].0 + pair[1].1 * pair[1].1
        }));
    }

    #[test]
    fn flat_world_has_the_expected_spawn_layers() {
        assert_eq!(flat_block(64), GRASS);
        assert_eq!(flat_block(63), DIRT);
        assert_eq!(flat_block(59), STONE);
        assert_eq!(flat_block(65), AIR);
    }
}
