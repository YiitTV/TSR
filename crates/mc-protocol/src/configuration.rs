use crate::{
    MAX_STRING_CHARS,
    codec::{CodecError, PacketReader, PacketWriter},
};

pub const SERVER_SELECT_KNOWN_PACKS_ID: i32 = 0x0e;
pub const SERVER_FEATURE_FLAGS_ID: i32 = 0x0c;
pub const SERVER_TAGS_ID: i32 = 0x0d;
pub const SERVER_FINISH_CONFIGURATION_ID: i32 = 0x03;
pub const SERVER_KEEP_ALIVE_ID: i32 = 0x04;

pub const CLIENT_SETTINGS_ID: i32 = 0x00;
pub const CLIENT_COOKIE_RESPONSE_ID: i32 = 0x01;
pub const CLIENT_CUSTOM_PAYLOAD_ID: i32 = 0x02;
pub const CLIENT_FINISH_CONFIGURATION_ID: i32 = 0x03;
pub const CLIENT_KEEP_ALIVE_ID: i32 = 0x04;
pub const CLIENT_PONG_ID: i32 = 0x05;
pub const CLIENT_RESOURCE_PACK_RESPONSE_ID: i32 = 0x06;
pub const CLIENT_SELECT_KNOWN_PACKS_ID: i32 = 0x07;

pub const MAX_KNOWN_PACKS: usize = 64;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct KnownPack {
    pub namespace: String,
    pub id: String,
    pub version: String,
}

impl KnownPack {
    pub fn vanilla() -> Self {
        Self {
            namespace: "minecraft".to_owned(),
            id: "core".to_owned(),
            version: crate::version::GAME_VERSION.to_owned(),
        }
    }
}

pub fn encode_known_packs(packs: &[KnownPack]) -> Result<Vec<u8>, CodecError> {
    if packs.len() > MAX_KNOWN_PACKS {
        return Err(CodecError::ArrayTooLong(packs.len(), MAX_KNOWN_PACKS));
    }
    let mut writer = PacketWriter::new();
    writer.put_varint(packs.len() as i32);
    for pack in packs {
        writer.put_string(&pack.namespace, MAX_STRING_CHARS)?;
        writer.put_string(&pack.id, MAX_STRING_CHARS)?;
        writer.put_string(&pack.version, MAX_STRING_CHARS)?;
    }
    Ok(writer.into_inner())
}

pub fn decode_known_packs(payload: &[u8]) -> Result<Vec<KnownPack>, CodecError> {
    let mut reader = PacketReader::new(payload);
    let count = reader.read_varint()?;
    if count < 0 {
        return Err(CodecError::NegativeArrayLength);
    }
    let count = count as usize;
    if count > MAX_KNOWN_PACKS {
        return Err(CodecError::ArrayTooLong(count, MAX_KNOWN_PACKS));
    }
    let mut packs = Vec::with_capacity(count);
    for _ in 0..count {
        packs.push(KnownPack {
            namespace: reader.read_string(MAX_STRING_CHARS)?,
            id: reader.read_string(MAX_STRING_CHARS)?,
            version: reader.read_string(MAX_STRING_CHARS)?,
        });
    }
    reader.finish()?;
    Ok(packs)
}

pub fn encode_empty_list() -> Vec<u8> {
    let mut writer = PacketWriter::new();
    writer.put_varint(0);
    writer.into_inner()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_packs_round_trip() {
        let packs = vec![KnownPack::vanilla()];
        let decoded = decode_known_packs(&encode_known_packs(&packs).unwrap()).unwrap();
        assert_eq!(decoded, packs);
    }
}
