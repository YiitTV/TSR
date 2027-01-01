//! Vanilla-compatible server administration data stored in the server root:
//! `ops.json`, `whitelist.json`, `banned-players.json`, and `banned-ips.json`.

use std::{
    fs, io,
    net::IpAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use thiserror::Error;
use uuid::Uuid;

pub const OPS_FILE: &str = "ops.json";
pub const WHITELIST_FILE: &str = "whitelist.json";
pub const BANNED_PLAYERS_FILE: &str = "banned-players.json";
pub const BANNED_IPS_FILE: &str = "banned-ips.json";

pub const DEFAULT_BAN_REASON: &str = "Banned by an operator.";
pub const BAN_EXPIRES_FOREVER: &str = "forever";

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct OpEntry {
    pub uuid: String,
    pub name: String,
    pub level: u8,
    #[serde(rename = "bypassesPlayerLimit", default)]
    pub bypasses_player_limit: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WhitelistEntry {
    pub uuid: String,
    pub name: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct BannedPlayerEntry {
    pub uuid: String,
    pub name: String,
    pub created: String,
    pub source: String,
    pub expires: String,
    pub reason: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct BannedIpEntry {
    pub ip: String,
    pub created: String,
    pub source: String,
    pub expires: String,
    pub reason: String,
}

#[derive(Debug, Error)]
pub enum AdminError {
    #[error("could not access admin file '{path}': {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("could not parse admin file '{path}': {source}")]
    Parse {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum LoginCheck {
    Allowed,
    BannedPlayer { reason: String },
    BannedIp { reason: String },
    NotWhitelisted,
}

#[derive(Default)]
struct AdminData {
    ops: Vec<OpEntry>,
    whitelist: Vec<WhitelistEntry>,
    banned_players: Vec<BannedPlayerEntry>,
    banned_ips: Vec<BannedIpEntry>,
    whitelist_enabled: bool,
}

pub struct AdminStore {
    root: Option<PathBuf>,
    default_op_level: u8,
    data: Mutex<AdminData>,
}

impl AdminStore {
    #[allow(dead_code)]
    pub fn in_memory(whitelist_enabled: bool, default_op_level: u8) -> Arc<Self> {
        Arc::new(Self {
            root: None,
            default_op_level: default_op_level.min(4),
            data: Mutex::new(AdminData {
                whitelist_enabled,
                ..AdminData::default()
            }),
        })
    }

    pub fn load(
        root: impl AsRef<Path>,
        whitelist_enabled: bool,
        default_op_level: u8,
    ) -> Result<Arc<Self>, AdminError> {
        let root = root.as_ref().to_path_buf();
        let ops: Vec<OpEntry> = read_json_list(&root.join(OPS_FILE))?;
        let whitelist: Vec<WhitelistEntry> = read_json_list(&root.join(WHITELIST_FILE))?;
        let banned_players: Vec<BannedPlayerEntry> =
            read_json_list(&root.join(BANNED_PLAYERS_FILE))?;
        let banned_ips: Vec<BannedIpEntry> = read_json_list(&root.join(BANNED_IPS_FILE))?;
        Ok(Arc::new(Self {
            root: Some(root),
            default_op_level: default_op_level.min(4),
            data: Mutex::new(AdminData {
                ops,
                whitelist,
                banned_players,
                banned_ips,
                whitelist_enabled,
            }),
        }))
    }

    fn lock(&self) -> MutexGuard<'_, AdminData> {
        self.data.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn save_file<T: Serialize>(&self, filename: &str, entries: &[T]) -> Result<(), AdminError> {
        let Some(root) = &self.root else {
            return Ok(());
        };
        let path = root.join(filename);
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent).map_err(|source| AdminError::Io {
                path: path.clone(),
                source,
            })?;
        }
        let bytes = serde_json::to_vec_pretty(entries).map_err(|source| AdminError::Parse {
            path: path.clone(),
            source,
        })?;
        let tmp = path.with_extension("json.tmp");
        fs::write(&tmp, bytes).map_err(|source| AdminError::Io {
            path: tmp.clone(),
            source,
        })?;
        fs::rename(&tmp, &path).map_err(|source| AdminError::Io { path, source })?;
        Ok(())
    }

    pub fn default_op_level(&self) -> u8 {
        self.default_op_level
    }

    /// Evaluates IP ban, player ban, and whitelist rules at login.
    pub fn check_login(&self, uuid: Uuid, username: &str, ip: IpAddr) -> LoginCheck {
        let data = self.lock();
        let ip_str = ip.to_string();
        if let Some(ban) = data.banned_ips.iter().find(|entry| entry.ip == ip_str) {
            return LoginCheck::BannedIp {
                reason: ban.reason.clone(),
            };
        }
        let uuid_str = uuid.to_string();
        if let Some(ban) = data
            .banned_players
            .iter()
            .find(|entry| matches_identity(&entry.uuid, &entry.name, &uuid_str, username))
        {
            return LoginCheck::BannedPlayer {
                reason: ban.reason.clone(),
            };
        }
        if data.whitelist_enabled {
            let is_op = data
                .ops
                .iter()
                .any(|entry| matches_identity(&entry.uuid, &entry.name, &uuid_str, username));
            let is_listed = data
                .whitelist
                .iter()
                .any(|entry| matches_identity(&entry.uuid, &entry.name, &uuid_str, username));
            if !is_op && !is_listed {
                return LoginCheck::NotWhitelisted;
            }
        }
        LoginCheck::Allowed
    }

    pub fn permission_level(&self, uuid: Uuid, username: &str) -> u8 {
        let uuid_str = uuid.to_string();
        self.lock()
            .ops
            .iter()
            .find(|entry| matches_identity(&entry.uuid, &entry.name, &uuid_str, username))
            .map_or(0, |entry| entry.level.min(4))
    }

    /// Spawn protection is inactive until an operator exists.
    pub fn spawn_protection_applies(&self, uuid: Uuid) -> bool {
        let uuid = uuid.to_string();
        let data = self.lock();
        !data.ops.is_empty()
            && !data
                .ops
                .iter()
                .any(|entry| entry.uuid.eq_ignore_ascii_case(&uuid))
    }

    pub fn ops(&self) -> Vec<OpEntry> {
        self.lock().ops.clone()
    }

    pub fn add_op(&self, uuid: Uuid, name: &str, level: Option<u8>) -> Result<bool, AdminError> {
        let level = level.unwrap_or(self.default_op_level).min(4);
        let uuid_str = uuid.to_string();
        let mut data = self.lock();
        if data
            .ops
            .iter()
            .any(|e| matches_identity(&e.uuid, &e.name, &uuid_str, name))
        {
            return Ok(false);
        }
        data.ops.push(OpEntry {
            uuid: uuid_str,
            name: name.to_owned(),
            level,
            bypasses_player_limit: false,
        });
        self.save_file(OPS_FILE, &data.ops)?;
        Ok(true)
    }

    pub fn remove_op(&self, name: &str) -> Result<Option<OpEntry>, AdminError> {
        let mut data = self.lock();
        let Some(pos) = data
            .ops
            .iter()
            .position(|e| e.name.eq_ignore_ascii_case(name) || e.uuid.eq_ignore_ascii_case(name))
        else {
            return Ok(None);
        };
        let removed = data.ops.remove(pos);
        self.save_file(OPS_FILE, &data.ops)?;
        Ok(Some(removed))
    }

    #[allow(dead_code)]
    pub fn is_whitelist_enabled(&self) -> bool {
        self.lock().whitelist_enabled
    }

    pub fn set_whitelist_enabled(&self, enabled: bool) -> bool {
        let mut data = self.lock();
        let changed = data.whitelist_enabled != enabled;
        data.whitelist_enabled = enabled;
        changed
    }

    pub fn whitelist(&self) -> Vec<WhitelistEntry> {
        self.lock().whitelist.clone()
    }

    pub fn add_whitelist(&self, uuid: Uuid, name: &str) -> Result<bool, AdminError> {
        let uuid_str = uuid.to_string();
        let mut data = self.lock();
        if data
            .whitelist
            .iter()
            .any(|e| matches_identity(&e.uuid, &e.name, &uuid_str, name))
        {
            return Ok(false);
        }
        data.whitelist.push(WhitelistEntry {
            uuid: uuid_str,
            name: name.to_owned(),
        });
        self.save_file(WHITELIST_FILE, &data.whitelist)?;
        Ok(true)
    }

    pub fn remove_whitelist(&self, name: &str) -> Result<Option<WhitelistEntry>, AdminError> {
        let mut data = self.lock();
        let Some(pos) = data
            .whitelist
            .iter()
            .position(|e| e.name.eq_ignore_ascii_case(name) || e.uuid.eq_ignore_ascii_case(name))
        else {
            return Ok(None);
        };
        let removed = data.whitelist.remove(pos);
        self.save_file(WHITELIST_FILE, &data.whitelist)?;
        Ok(Some(removed))
    }

    pub fn reload_whitelist(&self) -> Result<(), AdminError> {
        let Some(root) = &self.root else {
            return Ok(());
        };
        let loaded: Vec<WhitelistEntry> = read_json_list(&root.join(WHITELIST_FILE))?;
        self.lock().whitelist = loaded;
        Ok(())
    }

    pub fn banned_players(&self) -> Vec<BannedPlayerEntry> {
        self.lock().banned_players.clone()
    }

    pub fn ban_player(
        &self,
        uuid: Uuid,
        name: &str,
        source: &str,
        reason: Option<&str>,
    ) -> Result<Option<BannedPlayerEntry>, AdminError> {
        let uuid_str = uuid.to_string();
        let mut data = self.lock();
        if data
            .banned_players
            .iter()
            .any(|e| matches_identity(&e.uuid, &e.name, &uuid_str, name))
        {
            return Ok(None);
        }
        let entry = BannedPlayerEntry {
            uuid: uuid_str,
            name: name.to_owned(),
            created: format_vanilla_timestamp(SystemTime::now()),
            source: source.to_owned(),
            expires: BAN_EXPIRES_FOREVER.to_owned(),
            reason: reason
                .map(str::trim)
                .filter(|r| !r.is_empty())
                .unwrap_or(DEFAULT_BAN_REASON)
                .to_owned(),
        };
        data.banned_players.push(entry.clone());
        self.save_file(BANNED_PLAYERS_FILE, &data.banned_players)?;
        Ok(Some(entry))
    }

    pub fn pardon_player(&self, name: &str) -> Result<Option<BannedPlayerEntry>, AdminError> {
        let mut data = self.lock();
        let Some(pos) = data
            .banned_players
            .iter()
            .position(|e| e.name.eq_ignore_ascii_case(name) || e.uuid.eq_ignore_ascii_case(name))
        else {
            return Ok(None);
        };
        let removed = data.banned_players.remove(pos);
        self.save_file(BANNED_PLAYERS_FILE, &data.banned_players)?;
        Ok(Some(removed))
    }

    pub fn banned_ips(&self) -> Vec<BannedIpEntry> {
        self.lock().banned_ips.clone()
    }

    pub fn ban_ip(
        &self,
        ip: IpAddr,
        source: &str,
        reason: Option<&str>,
    ) -> Result<Option<BannedIpEntry>, AdminError> {
        let ip_str = ip.to_string();
        let mut data = self.lock();
        if data.banned_ips.iter().any(|e| e.ip == ip_str) {
            return Ok(None);
        }
        let entry = BannedIpEntry {
            ip: ip_str,
            created: format_vanilla_timestamp(SystemTime::now()),
            source: source.to_owned(),
            expires: BAN_EXPIRES_FOREVER.to_owned(),
            reason: reason
                .map(str::trim)
                .filter(|r| !r.is_empty())
                .unwrap_or(DEFAULT_BAN_REASON)
                .to_owned(),
        };
        data.banned_ips.push(entry.clone());
        self.save_file(BANNED_IPS_FILE, &data.banned_ips)?;
        Ok(Some(entry))
    }

    pub fn pardon_ip(&self, ip: IpAddr) -> Result<Option<BannedIpEntry>, AdminError> {
        let ip_str = ip.to_string();
        let mut data = self.lock();
        let Some(pos) = data.banned_ips.iter().position(|e| e.ip == ip_str) else {
            return Ok(None);
        };
        let removed = data.banned_ips.remove(pos);
        self.save_file(BANNED_IPS_FILE, &data.banned_ips)?;
        Ok(Some(removed))
    }
}

fn matches_identity(entry_uuid: &str, entry_name: &str, uuid: &str, name: &str) -> bool {
    entry_uuid.eq_ignore_ascii_case(uuid) || entry_name.eq_ignore_ascii_case(name)
}

fn read_json_list<T: DeserializeOwned>(path: &Path) -> Result<Vec<T>, AdminError> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let bytes = fs::read(path).map_err(|source| AdminError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    serde_json::from_slice(&bytes).map_err(|source| AdminError::Parse {
        path: path.to_path_buf(),
        source,
    })
}

/// Formats UTC `SystemTime` as vanilla's `"YYYY-MM-DD HH:MM:SS +0000"`.
fn format_vanilla_timestamp(now: SystemTime) -> String {
    let secs = now.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()) as i64;
    let days = secs.div_euclid(86_400);
    let sec_of_day = secs.rem_euclid(86_400);
    let hour = sec_of_day / 3600;
    let minute = (sec_of_day % 3600) / 60;
    let second = sec_of_day % 60;
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02} +0000")
}

/// Howard Hinnant's civil-from-days algorithm (days since 1970-01-01 -> Y-M-D).
fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    (year, m as u32, d as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(label: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("rustmc-admin-{label}-{}", rand::random::<u64>()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn json_round_trip_for_ops_whitelist_and_bans() {
        let dir = temp_dir("roundtrip");
        let alice = Uuid::from_u128(0x1111_2222_3333_4444_5555_6666_7777_8888);
        let bob = Uuid::from_u128(0xaaaa_bbbb_cccc_dddd_eeee_ffff_0000_1111);
        let ip: IpAddr = "192.0.2.55".parse().unwrap();

        let store = AdminStore::load(&dir, true, 4).unwrap();
        assert!(store.add_op(alice, "Alice", None).unwrap());
        assert!(!store.add_op(alice, "Alice", None).unwrap());
        assert!(store.add_whitelist(bob, "Bob").unwrap());
        assert!(
            store
                .ban_player(bob, "Bob", "Alice", Some("Griefing"))
                .unwrap()
                .is_some()
        );
        assert!(store.ban_ip(ip, "Server", None).unwrap().is_some());

        // Verify vanilla JSON field names on disk.
        let ops_json: serde_json::Value =
            serde_json::from_slice(&fs::read(dir.join(OPS_FILE)).unwrap()).unwrap();
        assert_eq!(ops_json[0]["uuid"], alice.to_string());
        assert_eq!(ops_json[0]["name"], "Alice");
        assert_eq!(ops_json[0]["level"], 4);
        assert_eq!(ops_json[0]["bypassesPlayerLimit"], false);

        let ban_json: serde_json::Value =
            serde_json::from_slice(&fs::read(dir.join(BANNED_PLAYERS_FILE)).unwrap()).unwrap();
        assert_eq!(ban_json[0]["expires"], "forever");
        assert_eq!(ban_json[0]["reason"], "Griefing");
        assert_eq!(ban_json[0]["source"], "Alice");

        // Reload fresh from disk and check all lists + login enforcement.
        let reloaded = AdminStore::load(&dir, true, 4).unwrap();
        assert_eq!(reloaded.permission_level(alice, "Alice"), 4);
        assert_eq!(reloaded.whitelist().len(), 1);
        assert_eq!(reloaded.banned_players().len(), 1);
        assert_eq!(reloaded.banned_ips().len(), 1);

        let ok_ip: IpAddr = "127.0.0.1".parse().unwrap();
        assert_eq!(
            reloaded.check_login(alice, "Alice", ok_ip),
            LoginCheck::Allowed
        );
        assert_eq!(
            reloaded.check_login(bob, "Bob", ok_ip),
            LoginCheck::BannedPlayer {
                reason: "Griefing".into()
            }
        );
        assert_eq!(
            reloaded.check_login(alice, "Alice", ip),
            LoginCheck::BannedIp {
                reason: DEFAULT_BAN_REASON.into()
            }
        );
        let carol = Uuid::from_u128(3);
        assert_eq!(
            reloaded.check_login(carol, "Carol", ok_ip),
            LoginCheck::NotWhitelisted
        );

        // Pardon and deop persist too.
        assert!(reloaded.pardon_player("bob").unwrap().is_some());
        assert_eq!(reloaded.check_login(bob, "Bob", ok_ip), LoginCheck::Allowed);
        assert!(reloaded.pardon_ip(ip).unwrap().is_some());
        assert!(reloaded.remove_op("alice").unwrap().is_some());
        assert_eq!(reloaded.permission_level(alice, "Alice"), 0);

        let reloaded2 = AdminStore::load(&dir, false, 4).unwrap();
        assert!(reloaded2.ops().is_empty());
        assert!(reloaded2.banned_players().is_empty());
        assert!(reloaded2.banned_ips().is_empty());
        assert_eq!(
            reloaded2.check_login(carol, "Carol", ok_ip),
            LoginCheck::Allowed
        );

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn formats_unix_epoch_timestamp() {
        assert_eq!(
            format_vanilla_timestamp(UNIX_EPOCH),
            "1970-01-01 00:00:00 +0000"
        );
    }
}
