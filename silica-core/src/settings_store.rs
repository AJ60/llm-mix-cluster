use std::env;
use std::fs;
use std::path::PathBuf;

/// Engine-side settings blob persisted per-machine (not per-cluster secret).
/// Path: %APPDATA%\silica\settings.json (Windows), $XDG_CONFIG_HOME/silica/settings.json
/// or ~/.config/silica/settings.json (Unix), overridable via SILICA_SETTINGS_PATH.
pub fn settings_path() -> PathBuf {
    if let Ok(p) = env::var("SILICA_SETTINGS_PATH") {
        if !p.is_empty() {
            return PathBuf::from(p);
        }
    }
    if cfg!(windows) {
        if let Ok(appdata) = env::var("APPDATA") {
            if !appdata.is_empty() {
                return PathBuf::from(appdata).join("silica").join("settings.json");
            }
        }
    }
    if let Ok(xdg) = env::var("XDG_CONFIG_HOME") {
        if !xdg.is_empty() {
            return PathBuf::from(xdg).join("silica").join("settings.json");
        }
    }
    if let Ok(home) = env::var("HOME") {
        if !home.is_empty() {
            return PathBuf::from(home)
                .join(".config")
                .join("silica")
                .join("settings.json");
        }
    }
    PathBuf::from("settings.json")
}

pub fn load_settings() -> serde_json::Value {
    let path = settings_path();
    match fs::read_to_string(&path) {
        Ok(raw) => serde_json::from_str(&raw).unwrap_or_else(|_| serde_json::json!({})),
        Err(_) => serde_json::json!({}),
    }
}

/// Returns Ok(()) when the value is a JSON object (any settings shape is accepted;
/// the web client owns validation), Err(message) otherwise.
pub fn save_settings(value: &serde_json::Value) -> Result<(), String> {
    if !value.is_object() {
        return Err("settings must be a JSON object".to_string());
    }
    static SAVE_LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    static TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let _guard = SAVE_LOCK
        .get_or_init(|| std::sync::Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let path = settings_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create_dir_all failed: {e}"))?;
    }
    let seq = TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = path.with_extension(format!("json.{}.{}.tmp", std::process::id(), seq));
    let serialized =
        serde_json::to_string_pretty(value).map_err(|e| format!("serialize failed: {e}"))?;
    fs::write(&tmp, serialized).map_err(|e| format!("write failed: {e}"))?;
    if let Err(err) = fs::rename(&tmp, &path) {
        if path.exists() {
            let _ = fs::remove_file(&path);
        }
        fs::rename(&tmp, &path).map_err(|e| {
            let _ = fs::remove_file(&tmp);
            format!("rename failed: {e} (initial: {err})")
        })?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    // Env-mutating tests must not run concurrently.
    static ENV_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn save_rejects_non_objects() {
        assert!(save_settings(&serde_json::json!(42)).is_err());
        assert!(save_settings(&serde_json::json!([1, 2])).is_err());
    }

    #[test]
    fn path_override_and_round_trip() {
        let _guard = ENV_LOCK.lock().unwrap();
        env::set_var("SILICA_SETTINGS_PATH", "/tmp/silica-test-settings.json");
        assert_eq!(
            settings_path(),
            PathBuf::from("/tmp/silica-test-settings.json")
        );

        let dir = env::temp_dir().join(format!("silica-settings-test-{}", std::process::id()));
        let file = dir.join("settings.json");
        env::set_var("SILICA_SETTINGS_PATH", &file);
        let value =
            serde_json::json!({ "updateChannel": "beta", "engine": { "defaultGpuAssist": true } });
        save_settings(&value).expect("save should succeed");
        let loaded = load_settings();
        assert_eq!(loaded, value);
        env::remove_var("SILICA_SETTINGS_PATH");
        let _ = fs::remove_dir_all(&dir);
    }
}
