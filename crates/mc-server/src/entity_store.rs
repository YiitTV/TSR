//! Atomic persistence for world entities (mobs and dropped items).
//!
//! Stored in `<world>/entities.bin` as a length-bounded binary record with a
//! magic header, version byte, and trailing CRC32 checksum. Writes go to a
//! sibling `.tmp` file, are flushed with `sync_all`, and atomically renamed
//! into place (matching `world.rs` / `furnace.rs`).

use std::{
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
};

use mc_protocol::codec::{PacketReader, PacketWriter};
use uuid::Uuid;

use crate::{
    inventory::ItemStack,
    mobs::{MobKind, MobState},
    world::{Dimension, valid_position},
};

const MAGIC: &[u8; 4] = b"RMCE";
/// Version 2 appends the trading data of villagers to their mob record.
const FORMAT_VERSION: u8 = 2;
const TAG_ITEM: u8 = 1;
const TAG_MOB: u8 = 2;
/// Vehicles / hanging entities / armor stands: an opaque `vehicles::ExtraEntity` blob.
const TAG_EXTRA: u8 = 20;
const MAX_VILLAGER_BYTES: usize = 16 * 1024;
const MAX_EXTRA_BYTES: usize = 4 * 1024;
const MAX_ENTITIES: usize = 200_000;
const MAX_FILE_BYTES: usize = 32 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub enum PersistedKind {
    Item {
        stack: ItemStack,
        pickup_delay: u16,
        age: u32,
    },
    Mob {
        kind: MobKind,
        persistent: bool,
        wool_color: u8,
        panic_ticks: u16,
        attack_cooldown: u16,
        /// Serialized `trading::VillagerData` (villagers only).
        villager: Option<Vec<u8>>,
    },
    /// Encoded `vehicles::ExtraEntity`.
    Extra(Vec<u8>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct PersistedEntity {
    pub uuid: Uuid,
    pub dimension: Dimension,
    pub pos: [f64; 3],
    pub vel: [f64; 3],
    pub yaw: f32,
    pub pitch: f32,
    pub on_ground: bool,
    pub health: f32,
    pub kind: PersistedKind,
}

impl PersistedEntity {
    pub fn into_mob_state(
        kind: MobKind,
        persistent: bool,
        wool_color: u8,
        panic_ticks: u16,
        attack_cooldown: u16,
        villager: Option<&[u8]>,
    ) -> MobState {
        let mut mob = MobState::new(kind, persistent);
        if kind == MobKind::Villager {
            if let Some(data) = villager.and_then(crate::trading::VillagerData::decode) {
                mob.villager = Some(Box::new(data));
            }
        }
        if kind == MobKind::MagmaCube {
            // Magma cubes persist their size in the (otherwise unused) wool byte.
            mob.size = crate::nether_mobs::valid_size(wool_color);
        }
        mob.wool_color = wool_color & 0x0f;
        if kind == MobKind::Sheep {
            if let Some(animal) = mob.animal.as_mut() {
                animal.variant = i32::from(mob.wool_color);
            }
        }
        mob.panic_ticks = panic_ticks;
        mob.attack_cooldown = attack_cooldown;
        mob
    }
}

pub fn store_path(world_root: &Path) -> PathBuf {
    world_root.join("entities.bin")
}

pub fn encode_entities(entities: &[PersistedEntity]) -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_bytes(MAGIC);
    writer.put_u8(FORMAT_VERSION);
    let count = entities.len().min(MAX_ENTITIES);
    writer.put_varint(count as i32);
    for entity in &entities[..count] {
        match &entity.kind {
            PersistedKind::Item { .. } => writer.put_u8(TAG_ITEM),
            PersistedKind::Mob { .. } => writer.put_u8(TAG_MOB),
            PersistedKind::Extra(_) => writer.put_u8(TAG_EXTRA),
        }
        writer.put_uuid(entity.uuid);
        writer.put_u8(entity.dimension.id());
        for c in entity.pos {
            writer.put_f64(c);
        }
        for c in entity.vel {
            writer.put_f64(c);
        }
        writer.put_f32(entity.yaw);
        writer.put_f32(entity.pitch);
        writer.put_bool(entity.on_ground);
        writer.put_f32(entity.health);
        match &entity.kind {
            PersistedKind::Item {
                stack,
                pickup_delay,
                age,
            } => {
                writer.put_varint(crate::enchant::stored_id(stack));
                writer.put_u8(stack.count);
                crate::enchant::write_meta_tail(&mut writer, stack);
                writer.put_varint(i32::from(*pickup_delay));
                writer.put_varint(*age as i32);
            }
            PersistedKind::Extra(bytes) => {
                let _ = writer.put_byte_array(bytes);
            }
            PersistedKind::Mob {
                kind,
                persistent,
                wool_color,
                panic_ticks,
                attack_cooldown,
                villager,
            } => {
                let _ = writer.put_string(kind.name(), 64);
                writer.put_bool(*persistent);
                writer.put_u8(*wool_color & 0x0f);
                writer.put_varint(i32::from(*panic_ticks));
                writer.put_varint(i32::from(*attack_cooldown));
                if *kind == MobKind::Villager {
                    writer.put_bool(villager.is_some());
                    if let Some(bytes) = villager {
                        let _ = writer.put_byte_array(bytes);
                    }
                }
            }
        }
    }
    let mut bytes = writer.into_inner();
    let checksum = crc32fast::hash(&bytes);
    bytes.extend_from_slice(&checksum.to_be_bytes());
    bytes
}

pub fn decode_entities(bytes: &[u8]) -> io::Result<Vec<PersistedEntity>> {
    if bytes.len() < MAGIC.len() + 1 + 4 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "entity store file is truncated",
        ));
    }
    let body_len = bytes.len() - 4;
    let body = &bytes[..body_len];
    let expected_crc = u32::from_be_bytes(bytes[body_len..].try_into().expect("4 checksum bytes"));
    if crc32fast::hash(body) != expected_crc {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "entity store checksum mismatch",
        ));
    }
    if &body[..MAGIC.len()] != MAGIC {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid entity store magic header",
        ));
    }
    let mut reader = PacketReader::new(&body[MAGIC.len()..]);
    let map_err = |e| io::Error::new(io::ErrorKind::InvalidData, format!("entity store codec: {e}"));
    let version = reader.read_u8().map_err(map_err)?;
    if !(1..=FORMAT_VERSION).contains(&version) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("unsupported entity store version {version}"),
        ));
    }
    let count = reader.read_varint().map_err(map_err)?;
    if count < 0 || (count as usize) > MAX_ENTITIES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid entity count in entity store",
        ));
    }
    let mut out = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let tag = reader.read_u8().map_err(map_err)?;
        let uuid = reader.read_uuid().map_err(map_err)?;
        let dim_id = reader.read_u8().map_err(map_err)?;
        let dimension = Dimension::from_id(dim_id).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidData, "invalid entity dimension")
        })?;
        let pos = [
            reader.read_f64().map_err(map_err)?,
            reader.read_f64().map_err(map_err)?,
            reader.read_f64().map_err(map_err)?,
        ];
        let vel = [
            reader.read_f64().map_err(map_err)?,
            reader.read_f64().map_err(map_err)?,
            reader.read_f64().map_err(map_err)?,
        ];
        let yaw = reader.read_f32().map_err(map_err)?;
        let pitch = reader.read_f32().map_err(map_err)?;
        let on_ground = reader.read_bool().map_err(map_err)?;
        let health = reader.read_f32().map_err(map_err)?;

        let kind = match tag {
            TAG_ITEM => {
                let raw_id = reader.read_varint().map_err(map_err)?;
                let stack_count = reader.read_u8().map_err(map_err)?;
                let (item_id, has_meta) = crate::enchant::split_stored_id(raw_id).unwrap_or((0, false));
                let item_meta = if has_meta {
                    crate::enchant::read_meta_tail(&mut reader).map_err(map_err)?
                } else {
                    Default::default()
                };
                let pickup_delay = reader.read_varint().map_err(map_err)?;
                let age = reader.read_varint().map_err(map_err)?;
                if item_id == 0 || stack_count == 0 || stack_count > 64 {
                    continue;
                }
                PersistedKind::Item {
                    stack: {
                        let mut stack = ItemStack::new(item_id, stack_count);
                        stack.meta = item_meta;
                        stack
                    },
                    pickup_delay: pickup_delay.clamp(0, i32::from(u16::MAX)) as u16,
                    age: age.max(0) as u32,
                }
            }
            TAG_MOB => {
                let name = reader.read_string(64).map_err(map_err)?;
                let persistent = reader.read_bool().map_err(map_err)?;
                let wool_color = reader.read_u8().map_err(map_err)?;
                let panic_ticks = reader.read_varint().map_err(map_err)?;
                let attack_cooldown = reader.read_varint().map_err(map_err)?;
                let villager = if version >= 2 && name == "villager" {
                    if reader.read_bool().map_err(map_err)? {
                        Some(reader.read_byte_array(MAX_VILLAGER_BYTES).map_err(map_err)?)
                    } else {
                        None
                    }
                } else {
                    None
                };
                let Some(mob_kind) = MobKind::parse(&name) else {
                    continue;
                };
                PersistedKind::Mob {
                    kind: mob_kind,
                    persistent,
                    wool_color: wool_color & 0x0f,
                    panic_ticks: panic_ticks.clamp(0, i32::from(u16::MAX)) as u16,
                    attack_cooldown: attack_cooldown.clamp(0, i32::from(u16::MAX)) as u16,
                    villager,
                }
            }
            TAG_EXTRA => PersistedKind::Extra(reader.read_byte_array(MAX_EXTRA_BYTES).map_err(map_err)?),
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("unknown persisted entity tag {tag}"),
                ));
            }
        };

        if !valid_position(pos[0], pos[1], pos[2])
            || !vel.iter().all(|c| c.is_finite())
            || !yaw.is_finite()
            || !pitch.is_finite()
            || !health.is_finite()
            || health <= 0.0
        {
            continue;
        }
        let clamped_health = match &kind {
            PersistedKind::Item { .. } => health.min(crate::entities::DEFAULT_ITEM_HEALTH),
            PersistedKind::Extra(_) => health,
            PersistedKind::Mob { kind, wool_color, .. } => health.min(if *kind == MobKind::MagmaCube {
                crate::nether_mobs::magma_health(*wool_color)
            } else {
                kind.max_health()
            }),
        };
        out.push(PersistedEntity {
            uuid,
            dimension,
            pos,
            vel,
            yaw,
            pitch,
            on_ground,
            health: clamped_health,
            kind,
        });
    }
    reader.finish().map_err(map_err)?;
    Ok(out)
}

pub(crate) fn prepare_save(entities: &[PersistedEntity]) -> io::Result<Vec<u8>> {
    if entities.len() > MAX_ENTITIES {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "too many entities to save"));
    }
    let bytes = encode_entities(entities);
    if bytes.len() > MAX_FILE_BYTES {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "entity store exceeds maximum file size"));
    }
    Ok(bytes)
}

pub(crate) fn save_prepared(world_root: &Path, bytes: &[u8]) -> io::Result<()> {
    let path = store_path(world_root);
    let tmp = world_root.join("entities.bin.tmp");
    {
        let mut file = File::create(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    fs::rename(&tmp, &path)
}

pub fn load_file(world_root: &Path) -> io::Result<Vec<PersistedEntity>> {
    let path = store_path(world_root);
    let bytes = match fs::read(&path) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    if bytes.len() > MAX_FILE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "entity store exceeds maximum file size",
        ));
    }
    decode_entities(&bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_and_decodes_mobs_and_items_and_rejects_corruption() {
        let dir = std::env::temp_dir().join(format!("rustmc-entstore-{}", rand::random::<u64>()));
        fs::create_dir_all(&dir).unwrap();
        let records = vec![
            PersistedEntity {
                uuid: Uuid::from_u128(0x1111),
                dimension: Dimension::Overworld,
                pos: [12.5, 65.0, -4.25],
                vel: [0.1, 0.0, -0.05],
                yaw: 45.0,
                pitch: -10.0,
                on_ground: true,
                health: 7.5,
                kind: PersistedKind::Mob {
                    kind: MobKind::Sheep,
                    persistent: true,
                    wool_color: 14,
                    panic_ticks: 30,
                    attack_cooldown: 5,
                    villager: None,
                },
            },
            PersistedEntity {
                uuid: Uuid::from_u128(0x3333),
                dimension: Dimension::Overworld,
                pos: [1.5, 70.0, 2.5],
                vel: [0.0; 3],
                yaw: 0.0,
                pitch: 0.0,
                on_ground: true,
                health: 20.0,
                kind: PersistedKind::Mob {
                    kind: MobKind::Villager,
                    persistent: false,
                    wool_color: 0,
                    panic_ticks: 0,
                    attack_cooldown: 0,
                    villager: Some(
                        crate::trading::VillagerData::with_profession(
                            crate::trading::profession::FARMER,
                            &mut rand::thread_rng(),
                        )
                        .encode(),
                    ),
                },
            },
            PersistedEntity {
                uuid: Uuid::from_u128(0x2222),
                dimension: Dimension::Nether,
                pos: [3.0, 50.0, 7.0],
                vel: [0.0, -0.04, 0.0],
                yaw: 0.0,
                pitch: 0.0,
                on_ground: false,
                health: 5.0,
                kind: PersistedKind::Item {
                    stack: ItemStack::new(28, 17),
                    pickup_delay: 12,
                    age: 400,
                },
            },
        ];
        let mut extra = Vec::new();
        {
            let mut w = PacketWriter::new();
            crate::vehicles::ExtraEntity::Frame(crate::vehicles::FrameState::new(true, 3, [1, 64, 2])).encode(&mut w);
            extra.extend(w.into_inner());
        }
        let mut records = records;
        records.push(PersistedEntity {
            uuid: Uuid::from_u128(0x4444),
            dimension: Dimension::End,
            pos: [1.5, 64.5, 2.47],
            vel: [0.0; 3],
            yaw: 0.0,
            pitch: 0.0,
            on_ground: false,
            health: 20.0,
            kind: PersistedKind::Extra(extra),
        });
        save_prepared(&dir, &prepare_save(&records).unwrap()).unwrap();
        let loaded = load_file(&dir).unwrap();
        assert_eq!(loaded, records);

        // Corrupt a byte and verify checksum catches it.
        let mut raw = fs::read(store_path(&dir)).unwrap();
        raw[10] ^= 0xff;
        assert!(decode_entities(&raw).is_err());

        fs::remove_dir_all(&dir).unwrap();
    }
}
