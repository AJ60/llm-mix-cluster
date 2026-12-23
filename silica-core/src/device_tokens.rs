//! Per-device bearer token registry with hashed-at-rest tokens.
//!
//! Tokens are issued once by `/api/pairing/claim`, stored as SHA-256 hashes in
//! `devices.json` under the per-user config/data directory, and can be revoked
//! or rotated without affecting other paired devices. The static
//! `CLUSTER_API_TOKEN` remains the admin credential.

use crate::auth::constant_time_eq;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::RwLock;

pub const DEVICE_TOKEN_PREFIX: &str = "sil_dev_";
pub const WORKER_CONTROL_TOKEN_PREFIX: &str = "sil_wctl_";
pub const DEVICE_SCOPE: &str = "device";
pub const ADMIN_SCOPE: &str = "admin";
pub const DEVICE_SCHEMA_VERSION: u32 = 1;
const LAST_SEEN_PERSIST_INTERVAL_S: u64 = 60;
const MAX_LABEL_CHARS: usize = 64;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DeviceRecord {
    pub device_id: String,
    pub label: String,
    #[serde(default = "default_scope")]
    pub scope: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    pub token_hash: String,
    /// Master-presented bearer credential for the worker's `+2000` control
    /// listener. The worker is the verifier; the master must retain the raw
    /// value to authenticate outbound calls. Never exposed via management APIs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_control_token: Option<String>,
    pub created_at_s: u64,
    pub last_used_at_s: u64,
    #[serde(default)]
    pub revoked: bool,
}

fn default_scope() -> String {
    DEVICE_SCOPE.to_string()
}

/// A device record as exposed over the management API. Deliberately omits
/// `token_hash` so listing devices can never leak credential material.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PublicDeviceRecord {
    pub device_id: String,
    pub label: String,
    pub scope: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    pub created_at_s: u64,
    pub last_used_at_s: u64,
    #[serde(default)]
    pub revoked: bool,
}

impl DeviceRecord {
    pub fn public_view(&self) -> PublicDeviceRecord {
        PublicDeviceRecord {
            device_id: self.device_id.clone(),
            label: self.label.clone(),
            scope: self.scope.clone(),
            node_id: self.node_id.clone(),
            created_at_s: self.created_at_s,
            last_used_at_s: self.last_used_at_s,
            revoked: self.revoked,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeviceFile {
    #[serde(default = "default_schema_version")]
    schema_version: u32,
    #[serde(default)]
    devices: Vec<DeviceRecord>,
}

fn default_schema_version() -> u32 {
    DEVICE_SCHEMA_VERSION
}

impl Default for DeviceFile {
    fn default() -> Self {
        Self {
            schema_version: DEVICE_SCHEMA_VERSION,
            devices: Vec::new(),
        }
    }
}

/// Default persistence path: sibling `devices.json` next to `settings.json`
/// (override with `SILICA_DEVICES_PATH`).
pub fn devices_path() -> PathBuf {
    if let Ok(p) = std::env::var("SILICA_DEVICES_PATH") {
        if !p.trim().is_empty() {
            return PathBuf::from(p);
        }
    }
    let mut path = crate::settings_store::settings_path();
    path.set_file_name("devices.json");
    path
}

pub fn now_epoch_s() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn random_bytes(len: usize) -> Result<Vec<u8>, String> {
    let mut buf = vec![0u8; len];
    getrandom::getrandom(&mut buf).map_err(|e| format!("OS CSPRNG unavailable: {e}"))?;
    Ok(buf)
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{:02x}", b));
    }
    out
}

fn base64url_nopad(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0];
        out.push(TABLE[(b0 >> 2) as usize] as char);
        if chunk.len() == 1 {
            out.push(TABLE[((b0 & 0x03) << 4) as usize] as char);
            break;
        }
        let b1 = chunk[1];
        out.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        if chunk.len() == 2 {
            out.push(TABLE[((b1 & 0x0f) << 2) as usize] as char);
            break;
        }
        let b2 = chunk[2];
        out.push(TABLE[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char);
        out.push(TABLE[(b2 & 0x3f) as usize] as char);
    }
    out
}

pub fn token_fingerprint(token: &str) -> String {
    let digest = Sha256::digest(token.as_bytes());
    hex_encode(&digest)
}

fn generate_token(prefix: &str) -> Result<String, String> {
    let bytes = random_bytes(32)?;
    Ok(format!("{}{}", prefix, base64url_nopad(&bytes)))
}

fn generate_device_id() -> Result<String, String> {
    let bytes = random_bytes(16)?;
    Ok(format!("dev_{}", hex_encode(&bytes)))
}

pub fn sanitize_label(raw: Option<&str>) -> String {
    let cleaned: String = raw
        .unwrap_or("")
        .chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .chars()
        .take(MAX_LABEL_CHARS)
        .collect();
    if cleaned.is_empty() {
        "paired-device".to_string()
    } else {
        cleaned
    }
}

/// Result of issuing or rotating a device: the stored record plus the raw
/// credentials returned once to the caller/worker.
#[derive(Clone, Debug)]
pub struct IssuedDeviceTokens {
    pub record: DeviceRecord,
    pub device_token: String,
    pub worker_control_token: String,
}

#[derive(Clone)]
pub struct DeviceTokenStore {
    inner: Arc<RwLock<DeviceFile>>,
    path: Option<PathBuf>,
}

impl Default for DeviceTokenStore {
    fn default() -> Self {
        Self::in_memory()
    }
}

impl DeviceTokenStore {
    pub fn in_memory() -> Self {
        Self {
            inner: Arc::new(RwLock::new(DeviceFile::default())),
            path: None,
        }
    }

    /// Loads hashed device records from disk. A corrupt file is logged and
    /// treated as empty (tokens can be re-issued through pairing).
    pub fn load_or_default(path: PathBuf) -> Self {
        let data = match fs::read_to_string(&path) {
            Ok(raw) => match serde_json::from_str::<DeviceFile>(&raw) {
                Ok(file) => file,
                Err(err) => {
                    tracing::warn!(
                        "Failed to parse device token registry {}: {}; starting with an empty registry",
                        path.display(),
                        err
                    );
                    DeviceFile::default()
                }
            },
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => DeviceFile::default(),
            Err(err) => {
                tracing::warn!(
                    "Failed to read device token registry {}: {}; starting with an empty registry",
                    path.display(),
                    err
                );
                DeviceFile::default()
            }
        };
        Self {
            inner: Arc::new(RwLock::new(data)),
            path: Some(path),
        }
    }

    fn write_file(path: &Path, file: &DeviceFile) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("create_dir_all(devices) failed: {e}"))?;
            }
        }
        let tmp = path.with_extension(format!("json.{}.{}.tmp", std::process::id(), now_epoch_s()));
        let serialized = serde_json::to_string_pretty(file)
            .map_err(|e| format!("serialize devices failed: {e}"))?;
        fs::write(&tmp, serialized).map_err(|e| format!("write devices failed: {e}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
        }
        if let Err(err) = fs::rename(&tmp, path) {
            if path.exists() {
                let _ = fs::remove_file(path);
            }
            fs::rename(&tmp, path).map_err(|e| {
                let _ = fs::remove_file(&tmp);
                format!("rename devices failed: {e} (initial: {err})")
            })?;
        }
        Ok(())
    }

    async fn persist(&self) -> Result<(), String> {
        let Some(path) = self.path.clone() else {
            return Ok(());
        };
        let snapshot = self.inner.read().await.clone();
        tokio::task::spawn_blocking(move || Self::write_file(&path, &snapshot))
            .await
            .map_err(|e| format!("devices persist task failed: {e}"))?
    }

    /// Issues a new per-device token plus a distinct worker-control token.
    /// Returns the raw values exactly once; only the device token is hashed.
    pub async fn issue(
        &self,
        label: &str,
        scope: &str,
        node_id: Option<&str>,
    ) -> Result<IssuedDeviceTokens, String> {
        let token = generate_token(DEVICE_TOKEN_PREFIX)?;
        let worker_control_token = generate_token(WORKER_CONTROL_TOKEN_PREFIX)?;
        let device_id = generate_device_id()?;
        let now = now_epoch_s();
        let record = DeviceRecord {
            device_id,
            label: sanitize_label(Some(label)),
            scope: if scope.trim().is_empty() {
                DEVICE_SCOPE.to_string()
            } else {
                scope.trim().to_string()
            },
            node_id: node_id.map(|s| s.to_string()),
            token_hash: token_fingerprint(&token),
            worker_control_token: Some(worker_control_token.clone()),
            created_at_s: now,
            last_used_at_s: now,
            revoked: false,
        };
        {
            let mut guard = self.inner.write().await;
            guard.schema_version = DEVICE_SCHEMA_VERSION;
            guard.devices.push(record.clone());
        }
        if let Err(err) = self.persist().await {
            // Roll back the in-memory record if it could not be persisted.
            let mut guard = self.inner.write().await;
            guard.devices.retain(|r| r.device_id != record.device_id);
            return Err(err);
        }
        Ok(IssuedDeviceTokens {
            record,
            device_token: token,
            worker_control_token,
        })
    }

    /// Verifies a raw bearer token against active device records. Updates
    /// `last_used_at_s` at most once per minute per device.
    pub async fn verify(&self, token: &str) -> Option<DeviceRecord> {
        let trimmed = token.trim();
        if trimmed.is_empty() {
            return None;
        }
        let candidate_hash = token_fingerprint(trimmed);
        let now = now_epoch_s();
        let (record, changed) = {
            let mut guard = self.inner.write().await;
            let mut matched: Option<(DeviceRecord, bool)> = None;
            for rec in guard.devices.iter_mut() {
                if rec.revoked {
                    continue;
                }
                if constant_time_eq(&rec.token_hash, &candidate_hash) {
                    let changed =
                        now.saturating_sub(rec.last_used_at_s) >= LAST_SEEN_PERSIST_INTERVAL_S;
                    if changed {
                        rec.last_used_at_s = now;
                    }
                    matched = Some((rec.clone(), changed));
                    break;
                }
            }
            match matched {
                Some((rec, changed)) => (rec, changed),
                None => return None,
            }
        };
        if changed {
            let _ = self.persist().await;
        }
        Some(record)
    }

    pub async fn list(&self) -> Vec<DeviceRecord> {
        let guard = self.inner.read().await;
        let mut records = guard.devices.clone();
        records.sort_by_key(|r| r.created_at_s);
        records
    }

    pub async fn find(&self, device_id: &str) -> Option<DeviceRecord> {
        self.inner
            .read()
            .await
            .devices
            .iter()
            .find(|r| r.device_id == device_id)
            .cloned()
    }

    pub async fn revoke(&self, device_id: &str) -> Result<bool, String> {
        let found = {
            let mut guard = self.inner.write().await;
            match guard.devices.iter_mut().find(|r| r.device_id == device_id) {
                Some(rec) => {
                    rec.revoked = true;
                    true
                }
                None => false,
            }
        };
        if found {
            self.persist().await?;
        }
        Ok(found)
    }

    /// Rotates the token for an existing device id. Returns the new raw tokens
    /// once; the old tokens stop working immediately.
    pub async fn rotate(&self, device_id: &str) -> Result<Option<IssuedDeviceTokens>, String> {
        let new_token = generate_token(DEVICE_TOKEN_PREFIX)?;
        let new_worker_control_token = generate_token(WORKER_CONTROL_TOKEN_PREFIX)?;
        let new_hash = token_fingerprint(&new_token);
        let now = now_epoch_s();
        let record = {
            let mut guard = self.inner.write().await;
            match guard.devices.iter_mut().find(|r| r.device_id == device_id) {
                Some(rec) => {
                    rec.token_hash = new_hash;
                    rec.worker_control_token = Some(new_worker_control_token.clone());
                    rec.revoked = false;
                    rec.last_used_at_s = now;
                    rec.clone()
                }
                None => return Ok(None),
            }
        };
        self.persist().await?;
        Ok(Some(IssuedDeviceTokens {
            record,
            device_token: new_token,
            worker_control_token: new_worker_control_token,
        }))
    }

    /// Associates a paired device with the node id it registers as. Any stale
    /// binding of the same node id on another device is cleared so worker-control
    /// token lookup is unambiguous.
    pub async fn bind_node(&self, device_id: &str, node_id: &str) -> Result<bool, String> {
        let node = node_id.trim();
        if node.is_empty() {
            return Ok(false);
        }
        let (found, changed) = {
            let mut guard = self.inner.write().await;
            let mut found = false;
            let mut changed = false;
            for rec in guard.devices.iter_mut() {
                if rec.device_id == device_id {
                    found = true;
                    if rec.node_id.as_deref() != Some(node) {
                        rec.node_id = Some(node.to_string());
                        changed = true;
                    }
                }
            }
            if found {
                for rec in guard.devices.iter_mut() {
                    if rec.device_id != device_id && rec.node_id.as_deref() == Some(node) {
                        rec.node_id = None;
                        changed = true;
                    }
                }
            }
            (found, changed)
        };
        if changed {
            self.persist().await?;
        }
        Ok(found)
    }

    /// Returns the raw worker-control token for the device currently bound to
    /// `node_id`, or None when the node has no active paired device token.
    pub async fn worker_control_token_for_node(&self, node_id: &str) -> Option<String> {
        let node = node_id.trim();
        if node.is_empty() {
            return None;
        }
        let guard = self.inner.read().await;
        guard
            .devices
            .iter()
            .find(|r| {
                !r.revoked
                    && r.node_id.as_deref() == Some(node)
                    && r.worker_control_token
                        .as_deref()
                        .is_some_and(|t| !t.trim().is_empty())
            })
            .and_then(|r| r.worker_control_token.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_registry_path(tag: &str) -> PathBuf {
        std::env::temp_dir()
            .join(format!(
                "silica-device-tokens-{}-{}-{}",
                tag,
                std::process::id(),
                now_epoch_s()
            ))
            .join("devices.json")
    }

    #[test]
    fn base64url_matches_known_vectors() {
        assert_eq!(base64url_nopad(b""), "");
        assert_eq!(base64url_nopad(b"f"), "Zg");
        assert_eq!(base64url_nopad(b"fo"), "Zm8");
        assert_eq!(base64url_nopad(b"foo"), "Zm9v");
        assert_eq!(base64url_nopad(&[0xfb, 0xff]), "-_8");
    }

    #[tokio::test]
    async fn issue_verify_revoke_and_rotate() {
        let store = DeviceTokenStore::in_memory();
        let issued = store
            .issue("SM-G990E\n", DEVICE_SCOPE, Some("node-1"))
            .await
            .expect("issue");
        let rec = issued.record;
        let token = issued.device_token;
        let worker_control = issued.worker_control_token;
        assert!(token.starts_with(DEVICE_TOKEN_PREFIX));
        assert!(worker_control.starts_with(WORKER_CONTROL_TOKEN_PREFIX));
        assert_ne!(token, worker_control);
        assert_eq!(rec.label, "SM-G990E");
        assert_eq!(rec.scope, "device");
        assert_eq!(rec.node_id.as_deref(), Some("node-1"));
        assert!(!rec.token_hash.contains(&token));
        assert_eq!(store.list().await.len(), 1);

        let verified = store.verify(&token).await.expect("verify");
        assert_eq!(verified.device_id, rec.device_id);
        assert!(store.verify("sil_dev_not-a-token").await.is_none());
        assert_eq!(
            store
                .worker_control_token_for_node("node-1")
                .await
                .as_deref(),
            Some(worker_control.as_str())
        );
        assert!(store
            .worker_control_token_for_node("node-missing")
            .await
            .is_none());
        assert!(store
            .bind_node(&rec.device_id, "node-2")
            .await
            .expect("bind"));
        assert!(store
            .worker_control_token_for_node("node-1")
            .await
            .is_none());
        assert_eq!(
            store
                .worker_control_token_for_node("node-2")
                .await
                .as_deref(),
            Some(worker_control.as_str())
        );

        assert!(store.revoke(&rec.device_id).await.expect("revoke"));
        assert!(store.verify(&token).await.is_none());
        assert!(store
            .worker_control_token_for_node("node-2")
            .await
            .is_none());
        assert!(!store.revoke("dev_missing").await.expect("revoke missing"));

        let rotated = store
            .rotate(&rec.device_id)
            .await
            .expect("rotate")
            .expect("existing device");
        let new_token = rotated.device_token;
        let new_worker_control = rotated.worker_control_token;
        assert_ne!(new_token, token);
        assert_ne!(new_worker_control, worker_control);
        assert!(store.verify(&token).await.is_none());
        let verified_new = store.verify(&new_token).await.expect("new token verifies");
        assert!(!verified_new.revoked);
        assert_eq!(
            store
                .worker_control_token_for_node("node-2")
                .await
                .as_deref(),
            Some(new_worker_control.as_str())
        );
        assert!(store
            .rotate("dev_missing")
            .await
            .expect("rotate missing")
            .is_none());
    }

    #[tokio::test]
    async fn registry_persists_hashes_and_reloads() {
        let path = temp_registry_path("persist");
        let store = DeviceTokenStore::load_or_default(path.clone());
        let issued = store
            .issue("Pixel", DEVICE_SCOPE, Some("node-pixel"))
            .await
            .expect("issue");
        let rec = issued.record;
        let token = issued.device_token;
        let worker_control = issued.worker_control_token;
        let raw = fs::read_to_string(&path).expect("devices file written");
        assert!(
            !raw.contains(&token),
            "raw device token must never be stored"
        );
        assert!(raw.contains(&rec.token_hash));

        let reloaded = DeviceTokenStore::load_or_default(path.clone());
        let verified = reloaded.verify(&token).await.expect("verify after reload");
        assert_eq!(verified.device_id, rec.device_id);
        assert_eq!(
            reloaded
                .worker_control_token_for_node("node-pixel")
                .await
                .as_deref(),
            Some(worker_control.as_str())
        );
        let public_json =
            serde_json::to_string(&reloaded.find(&rec.device_id).await.unwrap().public_view())
                .unwrap();
        assert!(
            !public_json.contains(&worker_control),
            "public device view must not leak worker-control token"
        );

        if let Some(dir) = path.parent() {
            let _ = fs::remove_dir_all(dir);
        }
    }

    #[tokio::test]
    async fn corrupt_registry_starts_empty() {
        let path = temp_registry_path("corrupt");
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).expect("dir");
        }
        fs::write(&path, "{not json").expect("write corrupt");
        let store = DeviceTokenStore::load_or_default(path.clone());
        assert!(store.list().await.is_empty());
        if let Some(dir) = path.parent() {
            let _ = fs::remove_dir_all(dir);
        }
    }
}
