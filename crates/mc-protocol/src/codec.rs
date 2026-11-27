use std::io;

use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

#[derive(Debug, Error)]
pub enum CodecError {
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("VarInt exceeds five bytes")]
    VarIntTooLong,
    #[error("packet length {0} exceeds limit {1}")]
    PacketTooLarge(usize, usize),
    #[error("packet length must not be negative")]
    NegativePacketLength,
    #[error("packet is missing an ID")]
    MissingPacketId,
    #[error("string length {0} exceeds limit {1}")]
    StringTooLong(usize, usize),
    #[error("string length must not be negative")]
    NegativeStringLength,
    #[error("array length {0} exceeds limit {1}")]
    ArrayTooLong(usize, usize),
    #[error("array length must not be negative")]
    NegativeArrayLength,
    #[error("invalid UTF-8: {0}")]
    Utf8(#[from] std::str::Utf8Error),
    #[error("unexpected end of packet")]
    UnexpectedEndOfPacket,
    #[error("packet contains {0} trailing bytes")]
    TrailingBytes(usize),
    #[error("unknown handshake state {0}")]
    UnknownHandshakeState(i32),
    #[error("invalid value: {0}")]
    InvalidValue(&'static str),
}

#[derive(Debug, Eq, PartialEq)]
pub struct Frame {
    pub id: i32,
    pub payload: Vec<u8>,
}

#[derive(Clone, Copy)]
pub struct PacketReader<'a> {
    bytes: &'a [u8],
    position: usize,
}

impl<'a> PacketReader<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, position: 0 }
    }

    pub fn read_u8(&mut self) -> Result<u8, CodecError> {
        let byte = *self
            .bytes
            .get(self.position)
            .ok_or(CodecError::UnexpectedEndOfPacket)?;
        self.position += 1;
        Ok(byte)
    }

    pub fn read_u16(&mut self) -> Result<u16, CodecError> {
        let bytes = self.read_bytes(2)?;
        Ok(u16::from_be_bytes([bytes[0], bytes[1]]))
    }

    pub fn read_bool(&mut self) -> Result<bool, CodecError> {
        Ok(self.read_u8()? != 0)
    }

    pub fn read_uuid(&mut self) -> Result<uuid::Uuid, CodecError> {
        let bytes = self.read_bytes(16)?;
        let mut value = [0; 16];
        value.copy_from_slice(bytes);
        Ok(uuid::Uuid::from_bytes(value))
    }

    pub fn read_i64(&mut self) -> Result<i64, CodecError> {
        let bytes = self.read_bytes(8)?;
        let mut value = [0; 8];
        value.copy_from_slice(bytes);
        Ok(i64::from_be_bytes(value))
    }

    pub fn read_f64(&mut self) -> Result<f64, CodecError> {
        let bytes = self.read_bytes(8)?;
        let mut value = [0; 8];
        value.copy_from_slice(bytes);
        Ok(f64::from_be_bytes(value))
    }

    pub fn read_f32(&mut self) -> Result<f32, CodecError> {
        let bytes = self.read_bytes(4)?;
        let mut value = [0; 4];
        value.copy_from_slice(bytes);
        Ok(f32::from_be_bytes(value))
    }

    pub fn read_i32(&mut self) -> Result<i32, CodecError> {
        let bytes = self.read_bytes(4)?;
        let mut value = [0; 4];
        value.copy_from_slice(bytes);
        Ok(i32::from_be_bytes(value))
    }

    pub fn read_i16(&mut self) -> Result<i16, CodecError> {
        let bytes = self.read_bytes(2)?;
        let mut value = [0; 2];
        value.copy_from_slice(bytes);
        Ok(i16::from_be_bytes(value))
    }

    pub fn read_i8(&mut self) -> Result<i8, CodecError> {
        Ok(self.read_u8()? as i8)
    }

    pub fn read_position(&mut self) -> Result<(i32, i32, i32), CodecError> {
        let value = self.read_i64()?;
        Ok((
            (value >> 38) as i32,
            (value << 52 >> 52) as i32,
            ((value << 26) >> 38) as i32,
        ))
    }

    pub fn read_varint(&mut self) -> Result<i32, CodecError> {
        let mut value = 0_u32;
        for index in 0..5 {
            let byte = self.read_u8()?;
            value |= u32::from(byte & 0x7f) << (index * 7);
            if byte & 0x80 == 0 {
                return Ok(value as i32);
            }
        }
        Err(CodecError::VarIntTooLong)
    }

    pub fn read_string(&mut self, max_chars: usize) -> Result<String, CodecError> {
        let length = self.read_varint()?;
        if length < 0 {
            return Err(CodecError::NegativeStringLength);
        }
        let length = length as usize;
        let max_bytes = max_chars.saturating_mul(4);
        if length > max_bytes {
            return Err(CodecError::StringTooLong(length, max_bytes));
        }
        let value = std::str::from_utf8(self.read_bytes(length)?)?;
        let char_count = value.chars().count();
        if char_count > max_chars {
            return Err(CodecError::StringTooLong(char_count, max_chars));
        }
        Ok(value.to_owned())
    }

    pub fn read_byte_array(&mut self, max_length: usize) -> Result<Vec<u8>, CodecError> {
        let length = self.read_varint()?;
        if length < 0 {
            return Err(CodecError::NegativeArrayLength);
        }
        let length = length as usize;
        if length > max_length {
            return Err(CodecError::ArrayTooLong(length, max_length));
        }
        Ok(self.read_bytes(length)?.to_vec())
    }

    pub fn read_remaining(&mut self) -> &'a [u8] {
        let remaining = &self.bytes[self.position..];
        self.position = self.bytes.len();
        remaining
    }

    pub fn finish(self) -> Result<(), CodecError> {
        if self.position == self.bytes.len() {
            Ok(())
        } else {
            Err(CodecError::TrailingBytes(self.bytes.len() - self.position))
        }
    }

    fn read_bytes(&mut self, length: usize) -> Result<&'a [u8], CodecError> {
        let end = self
            .position
            .checked_add(length)
            .ok_or(CodecError::UnexpectedEndOfPacket)?;
        let bytes = self
            .bytes
            .get(self.position..end)
            .ok_or(CodecError::UnexpectedEndOfPacket)?;
        self.position = end;
        Ok(bytes)
    }
}

#[derive(Default)]
pub struct PacketWriter {
    bytes: Vec<u8>,
}

impl PacketWriter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn put_u8(&mut self, value: u8) {
        self.bytes.push(value);
    }

    pub fn put_u16(&mut self, value: u16) {
        self.bytes.extend_from_slice(&value.to_be_bytes());
    }

    pub fn put_bool(&mut self, value: bool) {
        self.put_u8(u8::from(value));
    }

    pub fn put_uuid(&mut self, value: uuid::Uuid) {
        self.bytes.extend_from_slice(value.as_bytes());
    }

    pub fn put_i64(&mut self, value: i64) {
        self.bytes.extend_from_slice(&value.to_be_bytes());
    }

    pub fn put_f64(&mut self, value: f64) {
        self.bytes.extend_from_slice(&value.to_be_bytes());
    }

    pub fn put_f32(&mut self, value: f32) {
        self.bytes.extend_from_slice(&value.to_be_bytes());
    }

    pub fn put_u32(&mut self, value: u32) {
        self.bytes.extend_from_slice(&value.to_be_bytes());
    }

    pub fn put_position(&mut self, x: i32, y: i32, z: i32) {
        let packed = ((i64::from(x) & 0x3ff_ffff) << 38)
            | ((i64::from(z) & 0x3ff_ffff) << 12)
            | (i64::from(y) & 0xfff);
        self.put_i64(packed);
    }

    pub fn put_i32(&mut self, value: i32) {
        self.bytes.extend_from_slice(&value.to_be_bytes());
    }

    pub fn put_i16(&mut self, value: i16) {
        self.bytes.extend_from_slice(&value.to_be_bytes());
    }

    pub fn put_i8(&mut self, value: i8) {
        self.bytes.push(value as u8);
    }

    pub fn put_varint(&mut self, value: i32) {
        let mut value = value as u32;
        loop {
            let mut byte = (value & 0x7f) as u8;
            value >>= 7;
            if value != 0 {
                byte |= 0x80;
            }
            self.bytes.push(byte);
            if value == 0 {
                break;
            }
        }
    }

    pub fn put_varlong(&mut self, mut value: u64) {
        loop {
            let mut byte = (value & 0x7f) as u8;
            value >>= 7;
            if value != 0 {
                byte |= 0x80;
            }
            self.bytes.push(byte);
            if value == 0 {
                break;
            }
        }
    }

    pub fn put_string(&mut self, value: &str, max_chars: usize) -> Result<(), CodecError> {
        let char_count = value.chars().count();
        if char_count > max_chars || value.len() > max_chars.saturating_mul(4) {
            return Err(CodecError::StringTooLong(char_count, max_chars));
        }
        self.put_varint(value.len() as i32);
        self.bytes.extend_from_slice(value.as_bytes());
        Ok(())
    }

    pub fn put_byte_array(&mut self, value: &[u8]) -> Result<(), CodecError> {
        if value.len() > i32::MAX as usize {
            return Err(CodecError::ArrayTooLong(value.len(), i32::MAX as usize));
        }
        self.put_varint(value.len() as i32);
        self.bytes.extend_from_slice(value);
        Ok(())
    }

    pub fn put_bytes(&mut self, value: &[u8]) {
        self.bytes.extend_from_slice(value);
    }

    pub fn into_inner(self) -> Vec<u8> {
        self.bytes
    }
}

pub async fn read_frame<R>(
    reader: &mut R,
    max_packet_size: usize,
) -> Result<Option<Frame>, CodecError>
where
    R: AsyncRead + Unpin,
{
    let Some(length) = read_varint_async(reader).await? else {
        return Ok(None);
    };
    if length < 0 {
        return Err(CodecError::NegativePacketLength);
    }
    let length = length as usize;
    if length > max_packet_size {
        return Err(CodecError::PacketTooLarge(length, max_packet_size));
    }
    if length == 0 {
        return Err(CodecError::MissingPacketId);
    }

    let mut bytes = vec![0; length];
    reader.read_exact(&mut bytes).await?;
    let mut packet = PacketReader::new(&bytes);
    let id = packet.read_varint()?;
    let position = packet.position;
    Ok(Some(Frame {
        id,
        payload: bytes[position..].to_vec(),
    }))
}

pub fn encode_packet(id: i32, payload: &[u8]) -> Result<Vec<u8>, CodecError> {
    let mut body = PacketWriter::new();
    body.put_varint(id);
    body.put_bytes(payload);
    let body = body.into_inner();
    if body.len() > i32::MAX as usize {
        return Err(CodecError::PacketTooLarge(body.len(), i32::MAX as usize));
    }
    Ok(body)
}

pub fn decode_packet(bytes: &[u8]) -> Result<Frame, CodecError> {
    if bytes.is_empty() {
        return Err(CodecError::MissingPacketId);
    }
    let mut packet = PacketReader::new(bytes);
    let id = packet.read_varint()?;
    Ok(Frame {
        id,
        payload: packet.read_remaining().to_vec(),
    })
}

pub async fn write_frame<W>(writer: &mut W, id: i32, payload: &[u8]) -> Result<(), CodecError>
where
    W: AsyncWrite + Unpin,
{
    let body = encode_packet(id, payload)?;
    let mut length = PacketWriter::new();
    length.put_varint(body.len() as i32);
    writer.write_all(&length.into_inner()).await?;
    writer.write_all(&body).await?;
    writer.flush().await?;
    Ok(())
}

async fn read_varint_async<R>(reader: &mut R) -> Result<Option<i32>, CodecError>
where
    R: AsyncRead + Unpin,
{
    let mut value = 0_u32;
    for index in 0..5 {
        let byte = match reader.read_u8().await {
            Ok(byte) => byte,
            Err(error) if index == 0 && error.kind() == io::ErrorKind::UnexpectedEof => {
                return Ok(None);
            }
            Err(error) => return Err(error.into()),
        };
        value |= u32::from(byte & 0x7f) << (index * 7);
        if byte & 0x80 == 0 {
            return Ok(Some(value as i32));
        }
    }
    Err(CodecError::VarIntTooLong)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn varint_round_trip() {
        for value in [0, 1, 127, 128, 255, 2_097_151, i32::MAX, -1, i32::MIN] {
            let mut writer = PacketWriter::new();
            writer.put_varint(value);
            let bytes = writer.into_inner();
            let mut reader = PacketReader::new(&bytes);
            assert_eq!(reader.read_varint().unwrap(), value);
            reader.finish().unwrap();
        }
    }

    #[test]
    fn varint_matches_reference_encoding() {
        let mut writer = PacketWriter::new();
        writer.put_varint(300);
        assert_eq!(writer.into_inner(), [0xac, 0x02]);
    }

    #[test]
    fn rejects_overlong_varint() {
        let mut reader = PacketReader::new(&[0x80; 6]);
        assert!(matches!(
            reader.read_varint(),
            Err(CodecError::VarIntTooLong)
        ));
    }

    #[test]
    fn string_round_trip_and_character_limit() {
        let mut writer = PacketWriter::new();
        writer.put_string("Merhaba dünya", 32).unwrap();
        let bytes = writer.into_inner();
        let mut reader = PacketReader::new(&bytes);
        assert_eq!(reader.read_string(32).unwrap(), "Merhaba dünya");
        assert!(matches!(
            PacketReader::new(&bytes).read_string(3),
            Err(CodecError::StringTooLong(_, _))
        ));
    }

    #[tokio::test]
    async fn frame_round_trip_over_async_io() {
        let (mut writer, mut reader) = tokio::io::duplex(256);
        let write = write_frame(&mut writer, 7, &[1, 2, 3]);
        let read = read_frame(&mut reader, 64);
        let (write_result, read_result) = tokio::join!(write, read);
        write_result.unwrap();
        assert_eq!(
            read_result.unwrap(),
            Some(Frame {
                id: 7,
                payload: vec![1, 2, 3]
            })
        );
    }

    #[tokio::test]
    async fn rejects_negative_frame_length() {
        let bytes = [0xff, 0xff, 0xff, 0xff, 0x0f];
        let mut input = &bytes[..];
        assert!(matches!(
            read_frame(&mut input, 64).await,
            Err(CodecError::NegativePacketLength)
        ));
    }
}
