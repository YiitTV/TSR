use uuid::Uuid;

use crate::{
    MAX_STRING_CHARS,
    codec::{CodecError, PacketReader, PacketWriter},
};

pub const LOGIN_START_ID: i32 = 0x00;
pub const ENCRYPTION_RESPONSE_ID: i32 = 0x01;
pub const LOGIN_ACKNOWLEDGED_ID: i32 = 0x03;

pub const LOGIN_DISCONNECT_ID: i32 = 0x00;
pub const ENCRYPTION_REQUEST_ID: i32 = 0x01;
pub const LOGIN_SUCCESS_ID: i32 = 0x02;
pub const SET_COMPRESSION_ID: i32 = 0x03;

pub const MAX_USERNAME_CHARS: usize = 16;
pub const MAX_PROFILE_PROPERTIES: usize = 64;

#[derive(Debug, Eq, PartialEq)]
pub struct LoginStart {
    pub username: String,
    pub player_uuid: Uuid,
}

impl LoginStart {
    pub fn decode(payload: &[u8]) -> Result<Self, CodecError> {
        let mut reader = PacketReader::new(payload);
        let username = reader.read_string(MAX_USERNAME_CHARS)?;
        let player_uuid = reader.read_uuid()?;
        reader.finish()?;
        Ok(Self {
            username,
            player_uuid,
        })
    }
}

#[derive(Debug, Eq, PartialEq)]
pub struct EncryptionResponse {
    pub shared_secret: Vec<u8>,
    pub verify_token: Vec<u8>,
}

impl EncryptionResponse {
    pub fn decode(payload: &[u8]) -> Result<Self, CodecError> {
        let mut reader = PacketReader::new(payload);
        let shared_secret = reader.read_byte_array(1024)?;
        let verify_token = reader.read_byte_array(1024)?;
        reader.finish()?;
        Ok(Self {
            shared_secret,
            verify_token,
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProfileProperty {
    pub name: String,
    pub value: String,
    pub signature: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GameProfile {
    pub uuid: Uuid,
    pub username: String,
    pub properties: Vec<ProfileProperty>,
}

impl GameProfile {
    pub fn encode_login_success(&self) -> Result<Vec<u8>, CodecError> {
        if self.properties.len() > MAX_PROFILE_PROPERTIES {
            return Err(CodecError::ArrayTooLong(
                self.properties.len(),
                MAX_PROFILE_PROPERTIES,
            ));
        }
        let mut writer = PacketWriter::new();
        writer.put_uuid(self.uuid);
        writer.put_string(&self.username, MAX_USERNAME_CHARS)?;
        writer.put_varint(self.properties.len() as i32);
        for property in &self.properties {
            writer.put_string(&property.name, MAX_STRING_CHARS)?;
            writer.put_string(&property.value, MAX_STRING_CHARS)?;
            writer.put_bool(property.signature.is_some());
            if let Some(signature) = &property.signature {
                writer.put_string(signature, MAX_STRING_CHARS)?;
            }
        }
        Ok(writer.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_start_round_trip_fields() {
        let uuid = Uuid::from_bytes([4; 16]);
        let mut writer = PacketWriter::new();
        writer
            .put_string("Test_Player", MAX_USERNAME_CHARS)
            .unwrap();
        writer.put_uuid(uuid);
        let start = LoginStart::decode(&writer.into_inner()).unwrap();
        assert_eq!(start.username, "Test_Player");
        assert_eq!(start.player_uuid, uuid);
    }

    #[test]
    fn encodes_profile_properties() {
        let profile = GameProfile {
            uuid: Uuid::from_bytes([3; 16]),
            username: "Player".to_owned(),
            properties: vec![ProfileProperty {
                name: "textures".to_owned(),
                value: "value".to_owned(),
                signature: Some("signature".to_owned()),
            }],
        };
        let payload = profile.encode_login_success().unwrap();
        let mut reader = PacketReader::new(&payload);
        assert_eq!(reader.read_uuid().unwrap(), profile.uuid);
        assert_eq!(reader.read_string(16).unwrap(), "Player");
        assert_eq!(reader.read_varint().unwrap(), 1);
        assert_eq!(reader.read_string(32).unwrap(), "textures");
        assert_eq!(reader.read_string(32).unwrap(), "value");
        assert!(reader.read_bool().unwrap());
        assert_eq!(reader.read_string(32).unwrap(), "signature");
        reader.finish().unwrap();
    }
}
