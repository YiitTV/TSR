use std::{
    collections::{HashMap, VecDeque},
    net::IpAddr,
    time::{Duration, Instant},
};

use mc_protocol::login::{
    EncryptionResponse, GameProfile, MAX_PROFILE_PROPERTIES, ProfileProperty,
};
use rand::{RngCore, rngs::OsRng};
use rsa::{Pkcs1v15Encrypt, RsaPrivateKey, RsaPublicKey, pkcs8::EncodePublicKey};
use serde::Deserialize;
use sha1::{Digest, Sha1};
use thiserror::Error;
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::config::LoginConfig;

const SESSION_SERVER_URL: &str = "https://sessionserver.mojang.com/session/minecraft/hasJoined";
const MAX_AUTHENTICATION_RESPONSE_SIZE: usize = 1024 * 1024;
const RSA_KEY_BITS: usize = 1024;

pub struct LoginService {
    config: LoginConfig,
    client: reqwest::Client,
    key: Option<ServerKey>,
    session_server_url: String,
    attempts: Mutex<HashMap<IpAddr, VecDeque<Instant>>>,
}

struct ServerKey {
    private: RsaPrivateKey,
    public_der: Vec<u8>,
}

impl LoginService {
    pub fn new(config: LoginConfig) -> Result<Self, AuthenticationError> {
        Self::build(config, SESSION_SERVER_URL.to_owned())
    }

    #[cfg(test)]
    pub(crate) fn new_with_session_server(
        config: LoginConfig,
        session_server_url: String,
    ) -> Result<Self, AuthenticationError> {
        Self::build(config, session_server_url)
    }

    fn build(config: LoginConfig, session_server_url: String) -> Result<Self, AuthenticationError> {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(
                config.authentication_timeout_seconds,
            ))
            .user_agent("RustMC/0.1")
            .build()?;
        let key = if config.online_mode {
            let mut rng = OsRng;
            let private = RsaPrivateKey::new(&mut rng, RSA_KEY_BITS)?;
            let public_der = RsaPublicKey::from(&private)
                .to_public_key_der()
                .map_err(|error| AuthenticationError::KeyEncoding(error.to_string()))?
                .as_bytes()
                .to_vec();
            Some(ServerKey {
                private,
                public_der,
            })
        } else {
            None
        };
        Ok(Self {
            config,
            client,
            key,
            session_server_url,
            attempts: Mutex::new(HashMap::new()),
        })
    }

    pub fn online_mode(&self) -> bool {
        self.config.online_mode
    }

    pub async fn allow_login_attempt(&self, peer_ip: IpAddr) -> bool {
        let now = Instant::now();
        let mut attempts = self.attempts.lock().await;
        if attempts.len() > 4096 {
            attempts.retain(|_, timestamps| {
                timestamps
                    .back()
                    .is_some_and(|last| now.duration_since(*last) < Duration::from_secs(60))
            });
        }
        let timestamps = attempts.entry(peer_ip).or_default();
        while timestamps
            .front()
            .is_some_and(|timestamp| now.duration_since(*timestamp) >= Duration::from_secs(60))
        {
            timestamps.pop_front();
        }
        if timestamps.len() >= self.config.max_attempts_per_minute as usize {
            return false;
        }
        timestamps.push_back(now);
        true
    }

    pub fn public_key_der(&self) -> Option<&[u8]> {
        self.key.as_ref().map(|key| key.public_der.as_slice())
    }

    pub fn generate_verify_token(&self) -> [u8; 4] {
        let mut token = [0; 4];
        OsRng.fill_bytes(&mut token);
        token
    }

    pub fn decrypt_shared_secret(
        &self,
        response: &EncryptionResponse,
        expected_token: &[u8; 4],
    ) -> Result<[u8; 16], AuthenticationError> {
        let key = self
            .key
            .as_ref()
            .ok_or(AuthenticationError::NotOnlineMode)?;
        let decrypted_token = key
            .private
            .decrypt(Pkcs1v15Encrypt, &response.verify_token)?;
        if decrypted_token != expected_token {
            return Err(AuthenticationError::VerifyTokenMismatch);
        }
        let secret = key
            .private
            .decrypt(Pkcs1v15Encrypt, &response.shared_secret)?;
        let secret: [u8; 16] = secret
            .try_into()
            .map_err(|_| AuthenticationError::InvalidSharedSecretLength)?;
        Ok(secret)
    }

    pub async fn authenticate(
        &self,
        username: &str,
        shared_secret: &[u8; 16],
        peer_ip: IpAddr,
    ) -> Result<GameProfile, AuthenticationError> {
        let key = self
            .key
            .as_ref()
            .ok_or(AuthenticationError::NotOnlineMode)?;
        let server_id = server_id_hash("", shared_secret, &key.public_der);
        let mut request = self
            .client
            .get(&self.session_server_url)
            .query(&[("username", username), ("serverId", server_id.as_str())]);
        if self.config.prevent_proxy_connections {
            request = request.query(&[("ip", peer_ip.to_string())]);
        }
        let response = request.send().await?;
        if response.status() == reqwest::StatusCode::NO_CONTENT
            || response.status() == reqwest::StatusCode::NOT_FOUND
        {
            return Err(AuthenticationError::Denied);
        }
        if !response.status().is_success() {
            return Err(AuthenticationError::ServiceStatus(response.status()));
        }
        if response
            .content_length()
            .is_some_and(|length| length > MAX_AUTHENTICATION_RESPONSE_SIZE as u64)
        {
            return Err(AuthenticationError::ResponseTooLarge);
        }
        let body = response.bytes().await?;
        if body.len() > MAX_AUTHENTICATION_RESPONSE_SIZE {
            return Err(AuthenticationError::ResponseTooLarge);
        }
        let profile: MojangProfile = serde_json::from_slice(&body)?;
        if !profile.name.eq_ignore_ascii_case(username) || !valid_username(&profile.name) {
            return Err(AuthenticationError::InvalidProfile);
        }
        if profile.properties.len() > MAX_PROFILE_PROPERTIES {
            return Err(AuthenticationError::InvalidProfile);
        }
        let uuid = Uuid::parse_str(&profile.id).map_err(|_| AuthenticationError::InvalidProfile)?;
        Ok(GameProfile {
            uuid,
            username: profile.name,
            properties: profile
                .properties
                .into_iter()
                .map(|property| ProfileProperty {
                    name: property.name,
                    value: property.value,
                    signature: property.signature,
                })
                .collect(),
        })
    }
}

pub fn offline_uuid(username: &str) -> Uuid {
    let digest = md5::compute(format!("OfflinePlayer:{username}").as_bytes());
    let mut bytes = digest.0;
    bytes[6] = (bytes[6] & 0x0f) | 0x30;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Uuid::from_bytes(bytes)
}

pub fn valid_username(username: &str) -> bool {
    (1..=16).contains(&username.len())
        && username
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

pub fn server_id_hash(server_id: &str, shared_secret: &[u8], public_key: &[u8]) -> String {
    let mut hasher = Sha1::new();
    hasher.update(server_id.as_bytes());
    hasher.update(shared_secret);
    hasher.update(public_key);
    signed_hex(hasher.finalize().into())
}

fn signed_hex(digest: [u8; 20]) -> String {
    let negative = digest[0] & 0x80 != 0;
    let mut magnitude = digest;
    if negative {
        for byte in &mut magnitude {
            *byte = !*byte;
        }
        for byte in magnitude.iter_mut().rev() {
            let (next, carry) = byte.overflowing_add(1);
            *byte = next;
            if !carry {
                break;
            }
        }
    }
    let mut hex = String::with_capacity(41);
    if negative {
        hex.push('-');
    }
    let mut started = false;
    for byte in magnitude {
        if byte == 0 && !started {
            continue;
        }
        if started {
            use std::fmt::Write;
            write!(&mut hex, "{byte:02x}").expect("writing to a string cannot fail");
        } else {
            use std::fmt::Write;
            write!(&mut hex, "{byte:x}").expect("writing to a string cannot fail");
            started = true;
        }
    }
    if !started {
        hex.push('0');
    }
    hex
}

#[derive(Deserialize)]
struct MojangProfile {
    id: String,
    name: String,
    #[serde(default)]
    properties: Vec<MojangProperty>,
}

#[derive(Deserialize)]
struct MojangProperty {
    name: String,
    value: String,
    signature: Option<String>,
}

#[derive(Debug, Error)]
pub enum AuthenticationError {
    #[error("RSA error: {0}")]
    Rsa(#[from] rsa::errors::Error),
    #[error("could not encode RSA public key: {0}")]
    KeyEncoding(String),
    #[error("HTTP client error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("could not decode authentication response: {0}")]
    Json(#[from] serde_json::Error),
    #[error("encryption is only available in online mode")]
    NotOnlineMode,
    #[error("verify token does not match")]
    VerifyTokenMismatch,
    #[error("shared secret must be 16 bytes")]
    InvalidSharedSecretLength,
    #[error("Mojang authentication was denied")]
    Denied,
    #[error("session server returned HTTP {0}")]
    ServiceStatus(reqwest::StatusCode),
    #[error("authentication response exceeds the size limit")]
    ResponseTooLarge,
    #[error("session server returned an invalid profile")]
    InvalidProfile,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signed_sha1_hex_handles_sign_and_zero() {
        assert_eq!(signed_hex([0; 20]), "0");
        assert_eq!(signed_hex([0xff; 20]), "-1");
        let mut minimum = [0; 20];
        minimum[0] = 0x80;
        assert_eq!(
            signed_hex(minimum),
            "-8000000000000000000000000000000000000000"
        );
    }

    #[test]
    fn offline_uuid_matches_vanilla() {
        assert_eq!(
            offline_uuid("Notch").to_string(),
            "b50ad385-829d-3141-a216-7e7d7539ba7f"
        );
        assert_eq!(
            offline_uuid("Test_Player").to_string(),
            "a33ac9aa-13a8-3009-a068-bb1380a2d0b0"
        );
    }

    #[tokio::test]
    async fn limits_login_attempts_per_ip() {
        let config = LoginConfig {
            online_mode: false,
            max_attempts_per_minute: 2,
            ..LoginConfig::default()
        };
        let service = LoginService::new(config).unwrap();
        let address: IpAddr = "127.0.0.1".parse().unwrap();
        assert!(service.allow_login_attempt(address).await);
        assert!(service.allow_login_attempt(address).await);
        assert!(!service.allow_login_attempt(address).await);
    }

    #[test]
    fn validates_protocol_usernames() {
        assert!(valid_username("Test_Player123"));
        assert!(!valid_username(""));
        assert!(!valid_username("has-dash"));
        assert!(!valid_username("seventeen_characters"));
    }
}
