//! Per-device bearer token registry with hashed device tokens at rest.
//!
//! Credentials are issued once by `/api/pairing/claim` and stored in
//! `devices.json` under the per-user config/data directory (mode `0600` on
//! Unix). Each device's bearer token is stored only as a SHA-256 `token_hash`
//! digest; `worker_control_token` and `hmac_key` are stored in plaintext on
//! disk (protected by file permissions) because the master must present or use
//! the raw values for outbound worker-control bearer auth and v11 HMAC
//! handshake probing. Devices can be revoked or rotated without affecting other
//! paired devices. The static `CLUSTER_API_TOKEN` remains the admin credential.
//!
//! The registry is keyed by token hash so bearer verification is O(1) and runs
//! under a read lock. Device-scoped mutations (revoke/rotate/bind) are rare and
//! iterate by device_id. The store is capacity-capped: when full, the oldest
//! revoked (then oldest stale) entry is evicted, and revoked entries older than
//! `REVOKED_TTL_S` are pruned.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::sync::{Mutex, RwLock};

static NEXT_DEVICES_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

pub const DEVICE_TOKEN_PREFIX: &str = "sil_dev_";
pub const WORKER_CONTROL_TOKEN_PREFIX: &str = "sil_wctl_";
pub const DEVICE_SCOPE: &str = "device";
pub const ADMIN_SCOPE: &str = "admin";
/// Schema v3 adds the optional per-device `hmac_key` field. Schema v2 files
/// load cleanly with `hmac_key: None`, and schema v1 (`Vec<DeviceRecord>`)
/// files are migrated to the `HashMap` layout. Files with a version newer than
/// `DEVICE_SCHEMA_VERSION` are rejected and the registry starts empty.
pub const DEVICE_SCHEMA_VERSION: u32 = 3;
/// Last-seen writes are debounced to once per minute per device.
const LAST_SEEN_PERSIST_INTERVAL_S: u64 = 60;
const MAX_LABEL_CHARS: usize = 64;
/// Hard cap on simultaneously-tracked devices. Prevents unbounded registry
/// growth from a flood of pairing claims.
pub const MAX_ACTIVE_DEVICES: usize = 1024;
/// Revoked entries older than 30 days are pruned so revoked devices cannot
/// accumulate forever.
const REVOKED_TTL_S: u64 = 30 * 86_400;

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
    /// Per-device HMAC key derived during pairing claim, used for v11
    /// handshake authentication instead of the shared `CLUSTER_SECRET`.
    /// Compromising one phone cannot forge handshakes for another.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hmac_key: Option<String>,
    pub created_at_s: u64,
    pub last_used_at_s: u64,
    #[serde(default)]
    pub revoked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_at_s: Option<u64>,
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

/// Keyed by token hash (SHA-256 hex) so bearer verification is O(1).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeviceFile {
    #[serde(default = "default_schema_version")]
    schema_version: u32,
    #[serde(default)]
    devices: HashMap<String, DeviceRecord>,
}

fn default_schema_version() -> u32 {
    DEVICE_SCHEMA_VERSION
}

impl Default for DeviceFile {
    fn default() -> Self {
        Self {
            schema_version: DEVICE_SCHEMA_VERSION,
            devices: HashMap::new(),
        }
    }
}

/// Schema v1 of the device registry used a `Vec<DeviceRecord>` instead of a
/// `HashMap<String, DeviceRecord>`. Kept for migration of existing
/// `devices.json` files written before the v2 format change.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeviceFileV1 {
    #[serde(default)]
    schema_version: u32,
    devices: Vec<DeviceRecord>,
}

/// Migrates a schema v1 `DeviceFile` (Vec-based) to the current schema
/// (HashMap-based) by keying each record by its token hash.
fn migrate_v1_to_v2(v1: DeviceFileV1) -> DeviceFile {
    let devices = v1
        .devices
        .into_iter()
        .map(|rec| (rec.token_hash.clone(), rec))
        .collect();
    DeviceFile {
        schema_version: DEVICE_SCHEMA_VERSION,
        devices,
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
    /// Per-device HMAC key for v11 handshake authentication.
    pub hmac_key: String,
}

#[derive(Clone)]
pub struct DeviceTokenStore {
    inner: Arc<RwLock<DeviceFile>>,
    save_lock: Arc<Mutex<()>>,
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
            save_lock: Arc::new(Mutex::new(())),
            path: None,
        }
    }

    /// Loads device records from disk. A corrupt file or a file written by a
    /// newer schema version (> `DEVICE_SCHEMA_VERSION`) is logged and treated
    /// as empty (tokens can be re-issued through pairing). Schema v2 files are
    /// accepted with `hmac_key: None`, and schema v1 (`Vec<DeviceRecord>`)
    /// files are migrated to the `HashMap<String, DeviceRecord>` layout.
    pub fn load_or_default(path: PathBuf) -> Self {
        let data = match fs::read_to_string(&path) {
            Ok(raw) => {
                // First try the HashMap-based schema (v2/v3).
                match serde_json::from_str::<DeviceFile>(&raw) {
                    Ok(file) => {
                        if file.schema_version > DEVICE_SCHEMA_VERSION {
                            tracing::warn!(
                                "Device token registry {} is from a newer schema ({} > {}); starting with an empty registry",
                                path.display(),
                                file.schema_version,
                                DEVICE_SCHEMA_VERSION
                            );
                            DeviceFile::default()
                        } else {
                            file
                        }
                    }
                    Err(_) => match serde_json::from_str::<DeviceFileV1>(&raw) {
                        Ok(v1) => {
                            tracing::info!(
                                "Migrating device token registry {} from schema v1 to v{}",
                                path.display(),
                                DEVICE_SCHEMA_VERSION
                            );
                            migrate_v1_to_v2(v1)
                        }
                        Err(err) => {
                            tracing::warn!(
                                "Failed to parse device token registry {}: {}; starting with an empty registry",
                                path.display(),
                                err
                            );
                            DeviceFile::default()
                        }
                    },
                }
            }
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
            save_lock: Arc::new(Mutex::new(())),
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
        let seq = NEXT_DEVICES_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = path.with_extension(format!(
            "json.{}.{}.{}.tmp",
            std::process::id(),
            now_epoch_s(),
            seq
        ));
        let serialized = serde_json::to_string_pretty(file)
            .map_err(|e| format!("serialize devices failed: {e}"))?;
        #[cfg(unix)]
        {
            use std::io::Write;
            use std::os::unix::fs::OpenOptionsExt;
            let mut f = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&tmp)
                .map_err(|e| format!("open devices temp file failed: {e}"))?;
            if let Err(e) = f.write_all(serialized.as_bytes()) {
                let _ = fs::remove_file(&tmp);
                return Err(format!("write devices failed: {e}"));
            }
        }
        #[cfg(not(unix))]
        {
            if let Err(e) = fs::write(&tmp, serialized) {
                let _ = fs::remove_file(&tmp);
                return Err(format!("write devices failed: {e}"));
            }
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
        // Lock order is always save_lock -> inner so snapshots hit disk in order.
        let _save_guard = self.save_lock.lock().await;
        let snapshot = self.inner.read().await.clone();
        tokio::task::spawn_blocking(move || Self::write_file(&path, &snapshot))
            .await
            .map_err(|e| format!("devices persist task failed: {e}"))?
    }

    /// Evicts entries when the registry is full: oldest revoked first, then
    /// oldest stale (by `last_used_at_s`). Caller holds the write lock.
    fn evict_stale(guard: &mut tokio::sync::RwLockWriteGuard<'_, DeviceFile>, _now: u64) {
        let mut oldest_revoked: Option<(String, u64)> = None;
        for (hash, rec) in guard.devices.iter() {
            if rec.revoked {
                let age = rec.revoked_at_s.unwrap_or(rec.created_at_s);
                match &oldest_revoked {
                    None => oldest_revoked = Some((hash.clone(), age)),
                    Some((_, c)) if age < *c => oldest_revoked = Some((hash.clone(), age)),
                    _ => {}
                }
            }
        }
        if let Some((hash, _)) = oldest_revoked {
            guard.devices.remove(&hash);
            return;
        }
        let mut oldest: Option<(String, u64)> = None;
        for (hash, rec) in guard.devices.iter() {
            match &oldest {
                None => oldest = Some((hash.clone(), rec.last_used_at_s)),
                Some((_, c)) if rec.last_used_at_s < *c => {
                    oldest = Some((hash.clone(), rec.last_used_at_s))
                }
                _ => {}
            }
        }
        if let Some((hash, _)) = oldest {
            guard.devices.remove(&hash);
        }
    }

    /// Removes revoked entries older than `REVOKED_TTL_S`. Caller holds the
    /// write lock.
    fn prune_revoked(guard: &mut tokio::sync::RwLockWriteGuard<'_, DeviceFile>, now: u64) {
        guard.devices.retain(|_, rec| {
            !(rec.revoked
                && rec
                    .revoked_at_s
                    .is_some_and(|ts| now.saturating_sub(ts) > REVOKED_TTL_S))
        });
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
        let hmac_key = generate_token("sil_hmac_")?;
        let device_id = generate_device_id()?;
        let now = now_epoch_s();
        let token_hash = token_fingerprint(&token);
        let record = DeviceRecord {
            device_id: device_id.clone(),
            label: sanitize_label(Some(label)),
            scope: if scope.trim().is_empty() {
                DEVICE_SCOPE.to_string()
            } else {
                scope.trim().to_string()
            },
            node_id: node_id.map(|s| s.to_string()),
            token_hash: token_hash.clone(),
            worker_control_token: Some(worker_control_token.clone()),
            hmac_key: Some(hmac_key.clone()),
            created_at_s: now,
            last_used_at_s: now,
            revoked: false,
            revoked_at_s: None,
        };
        {
            let mut guard = self.inner.write().await;
            guard.schema_version = DEVICE_SCHEMA_VERSION;
            Self::prune_revoked(&mut guard, now);
            if guard.devices.len() >= MAX_ACTIVE_DEVICES {
                Self::evict_stale(&mut guard, now);
            }
            if guard
                .devices
                .insert(token_hash.clone(), record.clone())
                .is_some()
            {
                // Token hash is unique (CSPRNG); treat collision as a hard error.
                return Err("device token hash collision".to_string());
            }
        }
        if let Err(err) = self.persist().await {
            // Roll back the in-memory record if it could not be persisted.
            let mut guard = self.inner.write().await;
            guard.devices.remove(&token_hash);
            return Err(err);
        }
        Ok(IssuedDeviceTokens {
            record,
            device_token: token,
            worker_control_token,
            hmac_key,
        })
    }

    /// Verifies a raw bearer token against active device records. The lookup is
    /// O(1) (hash map keyed by token hash) and runs under a read lock;
    /// `last_used_at_s` is updated under a write lock at most once per minute
    /// per device. Updates `last_used_at_s` at most once per minute per device.
    pub async fn verify(&self, token: &str) -> Option<DeviceRecord> {
        let trimmed = token.trim();
        if trimmed.is_empty() {
            return None;
        }
        let candidate_hash = token_fingerprint(trimmed);
        let now = now_epoch_s();
        // Phase 1: read lock — O(1) lookup, no mutation.
        let (record, changed) = {
            let guard = self.inner.read().await;
            let rec = match guard.devices.get(&candidate_hash) {
                Some(r) => r,
                None => return None,
            };
            if rec.revoked {
                return None;
            }
            let changed = now.saturating_sub(rec.last_used_at_s) >= LAST_SEEN_PERSIST_INTERVAL_S;
            (rec.clone(), changed)
        };
        // Phase 2: serialize persistence and re-check revocation & debounce under write lock.
        if changed {
            let _save_guard = self.save_lock.lock().await;
            let (updated_record, snapshot_opt) = {
                let mut guard = self.inner.write().await;
                let rec = match guard.devices.get_mut(&candidate_hash) {
                    Some(r) if !r.revoked => r,
                    _ => return None,
                };
                if now.saturating_sub(rec.last_used_at_s) < LAST_SEEN_PERSIST_INTERVAL_S {
                    return Some(rec.clone());
                }
                rec.last_used_at_s = now;
                let updated = rec.clone();
                let snapshot = if self.path.is_some() {
                    Some(guard.clone())
                } else {
                    None
                };
                (updated, snapshot)
            };
            if let (Some(path), Some(snapshot)) = (self.path.clone(), snapshot_opt) {
                tokio::task::spawn_blocking(move || Self::write_file(&path, &snapshot))
                    .await
                    .ok();
            }
            return Some(updated_record);
        }
        Some(record)
    }

    pub async fn list(&self) -> Vec<DeviceRecord> {
        let guard = self.inner.read().await;
        let mut records: Vec<DeviceRecord> = guard.devices.values().cloned().collect();
        records.sort_by_key(|r| r.created_at_s);
        records
    }

    pub async fn find(&self, device_id: &str) -> Option<DeviceRecord> {
        self.inner
            .read()
            .await
            .devices
            .values()
            .find(|r| r.device_id == device_id)
            .cloned()
    }

    pub async fn revoke(&self, device_id: &str) -> Result<bool, String> {
        let rollback = {
            let mut guard = self.inner.write().await;
            let now = now_epoch_s();
            Self::prune_revoked(&mut guard, now);
            match guard.devices.values().find(|r| r.device_id == device_id) {
                Some(rec) => {
                    let hash = rec.token_hash.clone();
                    let prev = (rec.revoked, rec.revoked_at_s);
                    if let Some(rec) = guard.devices.get_mut(&hash) {
                        rec.revoked = true;
                        rec.revoked_at_s = Some(now);
                    }
                    Some((hash, prev))
                }
                None => None,
            }
        };
        let Some((hash, (prev_revoked, prev_revoked_at_s))) = rollback else {
            return Ok(false);
        };
        if let Err(err) = self.persist().await {
            let mut guard = self.inner.write().await;
            if let Some(rec) = guard.devices.get_mut(&hash) {
                if rec.device_id == device_id {
                    rec.revoked = prev_revoked;
                    rec.revoked_at_s = prev_revoked_at_s;
                }
            }
            return Err(err);
        }
        Ok(true)
    }

    /// Rotates the token for an existing device id. Returns the new raw tokens
    /// once; the old tokens stop working immediately.
    pub async fn rotate(&self, device_id: &str) -> Result<Option<IssuedDeviceTokens>, String> {
        let new_token = generate_token(DEVICE_TOKEN_PREFIX)?;
        let new_worker_control_token = generate_token(WORKER_CONTROL_TOKEN_PREFIX)?;
        let new_hmac_key = generate_token("sil_hmac_")?;
        let new_hash = token_fingerprint(&new_token);
        let now = now_epoch_s();
        let (old_hash, old_rec, record) = {
            let mut guard = self.inner.write().await;
            // Capture the old record (for rollback and non-credential fields) before removal.
            let old_rec = match guard.devices.values().find(|r| r.device_id == device_id) {
                Some(r) => r.clone(),
                None => return Ok(None),
            };
            let old_hash = old_rec.token_hash.clone();
            // Remove old entry (keyed by old token hash) and insert new one.
            guard.devices.remove(&old_hash);
            let new_record = DeviceRecord {
                device_id: device_id.to_string(),
                label: old_rec.label.clone(),
                scope: old_rec.scope.clone(),
                node_id: old_rec.node_id.clone(),
                token_hash: new_hash.clone(),
                worker_control_token: Some(new_worker_control_token.clone()),
                hmac_key: Some(new_hmac_key.clone()),
                created_at_s: old_rec.created_at_s,
                last_used_at_s: now,
                revoked: false,
                revoked_at_s: None,
            };
            guard.devices.insert(new_hash.clone(), new_record.clone());
            (old_hash, old_rec, new_record)
        };
        if let Err(err) = self.persist().await {
            let mut guard = self.inner.write().await;
            if guard
                .devices
                .get(&new_hash)
                .is_some_and(|r| r.device_id == device_id)
            {
                guard.devices.remove(&new_hash);
                guard.devices.entry(old_hash).or_insert(old_rec);
            }
            return Err(err);
        }
        Ok(Some(IssuedDeviceTokens {
            record,
            device_token: new_token,
            worker_control_token: new_worker_control_token,
            hmac_key: new_hmac_key,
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
        let (found, changed, _now) = {
            let mut guard = self.inner.write().await;
            let now = now_epoch_s();
            Self::prune_revoked(&mut guard, now);
            let mut found = false;
            let mut changed = false;
            for rec in guard.devices.values_mut() {
                if rec.device_id == device_id {
                    found = true;
                    if rec.node_id.as_deref() != Some(node) {
                        rec.node_id = Some(node.to_string());
                        changed = true;
                    }
                }
            }
            if found {
                for rec in guard.devices.values_mut() {
                    if rec.device_id != device_id && rec.node_id.as_deref() == Some(node) {
                        rec.node_id = None;
                        changed = true;
                    }
                }
            }
            (found, changed, now)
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
            .values()
            .find(|r| {
                !r.revoked
                    && r.node_id.as_deref() == Some(node)
                    && r.worker_control_token
                        .as_deref()
                        .is_some_and(|t| !t.trim().is_empty())
            })
            .and_then(|r| r.worker_control_token.clone())
    }

    /// Returns the device id of the active (non-revoked) paired device bound to
    /// `node_id`, or None when the node has no active owner.
    pub async fn owner_device_id_for_node(&self, node_id: &str) -> Option<String> {
        let node = node_id.trim();
        if node.is_empty() {
            return None;
        }
        let guard = self.inner.read().await;
        guard
            .devices
            .values()
            .find(|r| !r.revoked && r.node_id.as_deref() == Some(node))
            .map(|r| r.device_id.clone())
    }

    /// Returns the per-device HMAC key for the device with `device_id`, or
    /// None when the device has no non-empty HMAC key (legacy/unpaired device).
    pub async fn hmac_key_for_device(&self, device_id: &str) -> Option<String> {
        let device_id = device_id.trim();
        if device_id.is_empty() {
            return None;
        }
        let guard = self.inner.read().await;
        guard
            .devices
            .values()
            .find(|r| {
                !r.revoked
                    && r.device_id == device_id
                    && r.hmac_key.as_deref().is_some_and(|t| !t.trim().is_empty())
            })
            .and_then(|r| r.hmac_key.clone())
    }

    /// Returns the per-device HMAC key for the device currently bound to
    /// `node_id`, or None when the node has no active paired device token.
    pub async fn hmac_key_for_node(&self, node_id: &str) -> Option<String> {
        let node = node_id.trim();
        if node.is_empty() {
            return None;
        }
        let guard = self.inner.read().await;
        guard
            .devices
            .values()
            .find(|r| {
                !r.revoked
                    && r.node_id.as_deref() == Some(node)
                    && r.hmac_key.as_deref().is_some_and(|t| !t.trim().is_empty())
            })
            .and_then(|r| r.hmac_key.clone())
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

    #[tokio::test]
    async fn migrates_v1_vec_format_to_v2_hashmap() {
        use serde_json::json;

        // Build a v1-format file: { "schema_version": 1, "devices": [ {...} ] }
        let token = generate_token(DEVICE_TOKEN_PREFIX).expect("generate token");
        let token_hash = token_fingerprint(&token);
        let v1_devices = json!({
            "schema_version": 1,
            "devices": [
                {
                    "deviceId": "dev-migrated",
                    "label": "Migrated Device",
                    "scope": "device",
                    "tokenHash": token_hash,
                    "createdAtS": 1000,
                    "lastUsedAtS": 1000,
                    "revoked": false
                }
            ]
        });
        let path = temp_registry_path("migrate-v1");
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).expect("dir");
        }
        let raw = serde_json::to_string(&v1_devices).unwrap();
        fs::write(&path, &raw).expect("write v1 file");

        let store = DeviceTokenStore::load_or_default(path.clone());

        // The migrated record should be verifiable by its token hash.
        let verified = store.verify(&token).await.expect("migrated token verifies");
        assert_eq!(verified.device_id, "dev-migrated");
        assert_eq!(verified.label, "Migrated Device");
        // Schema version tracked at DeviceFile level, not per-record

        // The record should be keyed by its token hash in the HashMap.
        assert_eq!(store.list().await.len(), 1);

        if let Some(dir) = path.parent() {
            let _ = fs::remove_dir_all(dir);
        }
    }

    #[tokio::test]
    async fn issued_records_have_device_id() {
        let store = DeviceTokenStore::in_memory();
        let issued = store
            .issue("schema-test", DEVICE_SCOPE, None)
            .await
            .expect("issue");
        assert!(issued.record.device_id.starts_with("dev_"));
    }

    #[tokio::test]
    async fn issued_records_have_hmac_key() {
        let store = DeviceTokenStore::in_memory();
        let issued = store
            .issue("hmac-test", DEVICE_SCOPE, Some("node-hmac"))
            .await
            .expect("issue");
        assert!(issued.hmac_key.starts_with("sil_hmac_"));
        assert_ne!(issued.hmac_key, issued.device_token);
        assert_ne!(issued.hmac_key, issued.worker_control_token);

        // Lookup by device_id
        let looked_up = store
            .hmac_key_for_device(&issued.record.device_id)
            .await
            .expect("hmac key lookup by device_id");
        assert_eq!(looked_up, issued.hmac_key);

        // Bind node then lookup by node_id
        store
            .bind_node(&issued.record.device_id, "node-hmac")
            .await
            .expect("bind");
        let by_node = store
            .hmac_key_for_node("node-hmac")
            .await
            .expect("hmac key lookup by node_id");
        assert_eq!(by_node, issued.hmac_key);

        // Unknown device/node returns None
        assert!(store.hmac_key_for_device("dev-unknown").await.is_none());
        assert!(store.hmac_key_for_node("node-unknown").await.is_none());
    }

    #[tokio::test]
    async fn rotate_changes_hmac_key() {
        let store = DeviceTokenStore::in_memory();
        let issued = store
            .issue("rotate-hmac", DEVICE_SCOPE, Some("node-rotate"))
            .await
            .expect("issue");
        let old_hmac = issued.hmac_key.clone();
        let rotated = store
            .rotate(&issued.record.device_id)
            .await
            .expect("rotate")
            .expect("existing device");
        assert_ne!(rotated.hmac_key, old_hmac);
        assert_ne!(rotated.hmac_key, issued.hmac_key);

        // Old HMAC key no longer matches lookup
        let looked_up = store
            .hmac_key_for_device(&issued.record.device_id)
            .await
            .expect("new hmac key lookup");
        assert_ne!(looked_up, old_hmac);

        // New HMAC key works
        assert_eq!(looked_up, rotated.hmac_key);
    }
}
