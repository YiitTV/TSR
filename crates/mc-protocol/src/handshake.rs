use crate::codec::{CodecError, PacketReader};

pub const HANDSHAKE_PACKET_ID: i32 = 0;

#[derive(Debug, Eq, PartialEq)]
pub struct Handshake {
    pub protocol_version: i32,
    pub server_address: String,
    pub server_port: u16,
    pub next_state: NextState,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NextState {
    Status,
    Login,
    Transfer,
}

impl Handshake {
    pub fn decode(payload: &[u8]) -> Result<Self, CodecError> {
        let mut reader = PacketReader::new(payload);
        let protocol_version = reader.read_varint()?;
        let server_address = reader.read_string(255)?;
        let server_port = reader.read_u16()?;
        let next_state = match reader.read_varint()? {
            1 => NextState::Status,
            2 => NextState::Login,
            3 => NextState::Transfer,
            state => return Err(CodecError::UnknownHandshakeState(state)),
        };
        reader.finish()?;
        Ok(Self {
            protocol_version,
            server_address,
            server_port,
            next_state,
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::codec::PacketWriter;

    use super::*;

    #[test]
    fn decodes_status_handshake() {
        let mut writer = PacketWriter::new();
        writer.put_varint(774);
        writer.put_string("localhost", 255).unwrap();
        writer.put_u16(25565);
        writer.put_varint(1);
        let handshake = Handshake::decode(&writer.into_inner()).unwrap();
        assert_eq!(handshake.protocol_version, 774);
        assert_eq!(handshake.server_address, "localhost");
        assert_eq!(handshake.server_port, 25565);
        assert_eq!(handshake.next_state, NextState::Status);
    }
}
