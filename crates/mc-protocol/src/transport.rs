use std::io::{Read, Write};

use aes::Aes128;
use cfb8::{
    Decryptor, Encryptor,
    cipher::{BlockDecryptMut, BlockEncryptMut, KeyIvInit},
};
use flate2::{Compression, read::ZlibDecoder, write::ZlibEncoder};
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::codec::{CodecError, Frame, PacketReader, PacketWriter, decode_packet, encode_packet};

pub struct Transport<S> {
    stream: S,
    max_packet_size: usize,
    decryptor: Option<Decryptor<Aes128>>,
    encryptor: Option<Encryptor<Aes128>>,
    compression_threshold: Option<usize>,
    // The play loop can cancel a read at any await point via tokio::select!.
    prefix: u32,
    prefix_len: usize,
    incoming: Vec<u8>,
    received: usize,
}

impl<S> Transport<S>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    pub fn new(stream: S, max_packet_size: usize) -> Self {
        Self {
            stream,
            max_packet_size,
            decryptor: None,
            encryptor: None,
            compression_threshold: None,
            prefix: 0,
            prefix_len: 0,
            incoming: Vec::new(),
            received: 0,
        }
    }

    pub fn enable_encryption(&mut self, shared_secret: [u8; 16]) -> Result<(), TransportError> {
        self.decryptor = Some(
            Decryptor::new_from_slices(&shared_secret, &shared_secret)
                .map_err(|_| TransportError::InvalidEncryptionKey)?,
        );
        self.encryptor = Some(
            Encryptor::new_from_slices(&shared_secret, &shared_secret)
                .map_err(|_| TransportError::InvalidEncryptionKey)?,
        );
        Ok(())
    }

    pub fn enable_compression(&mut self, threshold: usize) {
        self.compression_threshold = Some(threshold);
    }

    pub async fn read_frame(&mut self) -> Result<Option<Frame>, TransportError> {
        if self.incoming.is_empty() {
            let Some(length) = self.read_varint().await? else {
                return Ok(None);
            };
            if length < 0 {
                return Err(CodecError::NegativePacketLength.into());
            }
            let length = length as usize;
            if length > self.max_packet_size {
                return Err(CodecError::PacketTooLarge(length, self.max_packet_size).into());
            }
            if length == 0 {
                return Err(CodecError::MissingPacketId.into());
            }
            self.incoming.resize(length, 0);
        }
        while self.received < self.incoming.len() {
            let n = self
                .stream
                .read(&mut self.incoming[self.received..])
                .await?;
            if n == 0 {
                return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof).into());
            }
            self.received += n;
        }
        if let Some(decryptor) = &mut self.decryptor {
            decrypt_bytes(decryptor, &mut self.incoming);
        }
        let frame = self.decode_frame(&self.incoming);
        self.received = 0;
        self.incoming.clear();
        if self.incoming.capacity() > 65536 {
            self.incoming = Vec::new();
        }
        frame.map(Some)
    }

    pub async fn write_frame(&mut self, id: i32, payload: &[u8]) -> Result<(), TransportError> {
        let body = encode_packet(id, payload)?;
        if body.len() > self.max_packet_size {
            return Err(CodecError::PacketTooLarge(body.len(), self.max_packet_size).into());
        }

        let frame = match self.compression_threshold {
            Some(threshold) if body.len() >= threshold => {
                let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
                encoder.write_all(&body).map_err(CodecError::Io)?;
                let compressed = encoder.finish().map_err(CodecError::Io)?;
                let mut writer = PacketWriter::new();
                writer.put_varint(body.len() as i32);
                writer.put_bytes(&compressed);
                writer.into_inner()
            }
            Some(_) => {
                let mut writer = PacketWriter::new();
                writer.put_varint(0);
                writer.put_bytes(&body);
                writer.into_inner()
            }
            None => body,
        };
        if frame.len() > self.max_packet_size {
            return Err(CodecError::PacketTooLarge(frame.len(), self.max_packet_size).into());
        }

        let mut writer = PacketWriter::new();
        writer.put_varint(frame.len() as i32);
        writer.put_bytes(&frame);
        let mut bytes = writer.into_inner();
        if let Some(encryptor) = &mut self.encryptor {
            encrypt_bytes(encryptor, &mut bytes);
        }
        self.stream.write_all(&bytes).await?;
        self.stream.flush().await?;
        Ok(())
    }

    fn decode_frame(&self, bytes: &[u8]) -> Result<Frame, TransportError> {
        let Some(threshold) = self.compression_threshold else {
            return Ok(decode_packet(bytes)?);
        };
        let mut reader = PacketReader::new(bytes);
        let uncompressed_length = reader.read_varint()?;
        if uncompressed_length < 0 {
            return Err(TransportError::NegativeUncompressedLength);
        }
        let uncompressed_length = uncompressed_length as usize;
        let data = reader.read_remaining();
        if uncompressed_length == 0 {
            return Ok(decode_packet(data)?);
        }
        if uncompressed_length > self.max_packet_size {
            return Err(
                CodecError::PacketTooLarge(uncompressed_length, self.max_packet_size).into(),
            );
        }
        if uncompressed_length < threshold {
            return Err(TransportError::InvalidCompressionThreshold {
                uncompressed_length,
                threshold,
            });
        }

        let decoder = ZlibDecoder::new(data);
        let mut decoded = Vec::with_capacity(uncompressed_length);
        decoder
            .take(self.max_packet_size as u64 + 1)
            .read_to_end(&mut decoded)
            .map_err(CodecError::Io)?;
        if decoded.len() != uncompressed_length {
            return Err(TransportError::CompressionLengthMismatch {
                expected: uncompressed_length,
                actual: decoded.len(),
            });
        }
        Ok(decode_packet(&decoded)?)
    }

    async fn read_varint(&mut self) -> Result<Option<i32>, TransportError> {
        while self.prefix_len < 5 {
            let index = self.prefix_len;
            let byte = match self.stream.read_u8().await {
                Ok(byte) => byte,
                Err(error) if index == 0 && error.kind() == std::io::ErrorKind::UnexpectedEof => {
                    return Ok(None);
                }
                Err(error) => return Err(CodecError::Io(error).into()),
            };
            let mut byte = [byte];
            if let Some(decryptor) = &mut self.decryptor {
                decrypt_bytes(decryptor, &mut byte);
            }
            let byte = byte[0];
            self.prefix |= u32::from(byte & 0x7f) << (index * 7);
            self.prefix_len += 1;
            if byte & 0x80 == 0 {
                self.prefix_len = 0;
                return Ok(Some(std::mem::take(&mut self.prefix) as i32));
            }
        }
        Err(CodecError::VarIntTooLong.into())
    }
}

fn decrypt_bytes(decryptor: &mut Decryptor<Aes128>, bytes: &mut [u8]) {
    for byte in bytes {
        let block =
            cfb8::cipher::Block::<Decryptor<Aes128>>::from_mut_slice(std::slice::from_mut(byte));
        decryptor.decrypt_block_mut(block);
    }
}

fn encrypt_bytes(encryptor: &mut Encryptor<Aes128>, bytes: &mut [u8]) {
    for byte in bytes {
        let block =
            cfb8::cipher::Block::<Encryptor<Aes128>>::from_mut_slice(std::slice::from_mut(byte));
        encryptor.encrypt_block_mut(block);
    }
}

#[derive(Debug, Error)]
pub enum TransportError {
    #[error(transparent)]
    Codec(#[from] CodecError),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid AES key")]
    InvalidEncryptionKey,
    #[error("uncompressed packet length must not be negative")]
    NegativeUncompressedLength,
    #[error("compressed packet length {uncompressed_length} is below threshold {threshold}")]
    InvalidCompressionThreshold {
        uncompressed_length: usize,
        threshold: usize,
    },
    #[error("decompressed packet length mismatch: expected {expected}, received {actual}")]
    CompressionLengthMismatch { expected: usize, actual: usize },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn cancelled_reads_resume_inside_encrypted_prefix_and_body() {
        let (source, mut wire) = tokio::io::duplex(1024);
        let mut sender = Transport::new(source, 1024);
        sender.enable_encryption([7; 16]).unwrap();
        sender.write_frame(9, &[42; 200]).await.unwrap();
        sender.write_frame(4, &[1]).await.unwrap();
        drop(sender);
        let mut bytes = Vec::new();
        wire.read_to_end(&mut bytes).await.unwrap();
        let (mut socket, input) = tokio::io::duplex(1024);
        let mut receiver = Transport::new(input, 1024);
        receiver.enable_encryption([7; 16]).unwrap();
        for part in [&bytes[..1], &bytes[1..12], &bytes[12..150]] {
            socket.write_all(part).await.unwrap();
            tokio::select! {
                biased;
                result = receiver.read_frame() => panic!("premature result: {result:?}"),
                _ = std::future::ready(()) => {}
            }
        }
        socket.write_all(&bytes[150..]).await.unwrap();
        drop(socket);
        assert_eq!(
            receiver.read_frame().await.unwrap(),
            Some(Frame {
                id: 9,
                payload: vec![42; 200]
            })
        );
        assert_eq!(
            receiver.read_frame().await.unwrap(),
            Some(Frame {
                id: 4,
                payload: vec![1]
            })
        );
        assert!(receiver.read_frame().await.unwrap().is_none());
    }

    #[tokio::test]
    async fn encrypted_compressed_round_trip() {
        let key = [7; 16];
        let (server_io, client_io) = tokio::io::duplex(16 * 1024);
        let mut server = Transport::new(server_io, 16 * 1024);
        let mut client = Transport::new(client_io, 16 * 1024);
        server.enable_encryption(key).unwrap();
        client.enable_encryption(key).unwrap();
        server.enable_compression(64);
        client.enable_compression(64);

        let large_payload = vec![42; 4096];
        let (write_result, read_result) =
            tokio::join!(server.write_frame(9, &large_payload), client.read_frame());
        write_result.unwrap();
        assert_eq!(
            read_result.unwrap(),
            Some(Frame {
                id: 9,
                payload: large_payload
            })
        );

        let (write_result, read_result) =
            tokio::join!(client.write_frame(4, &[1, 2, 3]), server.read_frame());
        write_result.unwrap();
        assert_eq!(
            read_result.unwrap(),
            Some(Frame {
                id: 4,
                payload: vec![1, 2, 3]
            })
        );
    }

    #[tokio::test]
    async fn rejects_oversized_decompressed_packet() {
        let body = encode_packet(1, &vec![0; 2048]).unwrap();
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(&body).unwrap();
        let compressed = encoder.finish().unwrap();
        let mut frame = PacketWriter::new();
        frame.put_varint(body.len() as i32);
        frame.put_bytes(&compressed);
        let frame = frame.into_inner();
        let mut bytes = PacketWriter::new();
        bytes.put_varint(frame.len() as i32);
        bytes.put_bytes(&frame);

        let (mut sender, receiver) = tokio::io::duplex(1024);
        tokio::io::AsyncWriteExt::write_all(&mut sender, &bytes.into_inner())
            .await
            .unwrap();
        let mut transport = Transport::new(receiver, 64);
        transport.enable_compression(0);
        assert!(matches!(
            transport.read_frame().await,
            Err(TransportError::Codec(CodecError::PacketTooLarge(_, 64)))
        ));
    }
}
