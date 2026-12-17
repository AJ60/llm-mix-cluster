//! Cross-platform real hardware probes (zero fake resources).

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "windows")]
pub mod windows;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LocalGpuDevice {
    pub dev_id: String,
    pub name: String,
    pub is_discrete: bool,
    pub total_mb: f64,
    pub free_mb: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostHardwareSnapshot {
    pub os_name: String,
    pub arch: String,
    pub hostname: String,
    pub total_ram_mb: f64,
    pub available_ram_mb: f64,
    pub vram_total_mb: f64,
    pub vram_free_mb: f64,
    pub gpu_name: Option<String>,
    #[serde(default)]
    pub local_gpus: Vec<LocalGpuDevice>,
    #[serde(default)]
    pub hardware_warnings: Vec<String>,
    pub cpu_cores: u32,
    pub big_cores: u32,
    pub cpu_temp_c: f64,
    pub gpu_temp_c: f64,
    pub cpu_usage_pct: f64,
    pub gpu_usage_pct: f64,
    pub storage_total_mb: f64,
    pub storage_free_mb: f64,
    pub is_raspberry_pi: bool,
    pub rpi_throttled_hex: Option<String>,
}

fn classify_discrete_gpu(name: &str, total_mb: f64, host_total_ram_mb: f64) -> bool {
    let lower = name.to_ascii_lowercase();
    if lower.contains("nvidia")
        || lower.contains("geforce")
        || lower.contains("rtx")
        || lower.contains("gtx")
        || lower.contains("quadro")
        || lower.contains("tesla")
        || lower.contains("radeon rx")
        || lower.contains("intel arc")
    {
        return true;
    }
    if lower.contains("radeon(tm) graphics")
        || lower.contains("radeon graphics")
        || lower.contains("uhd graphics")
        || lower.contains("iris")
        || lower.contains("hd graphics")
        || lower.contains("vega")
        || lower.contains("integrated")
        || lower.contains("apu")
        || lower.contains("llvmpipe")
        || lower.contains("swiftshader")
    {
        return false;
    }
    if host_total_ram_mb > 0.0
        && (total_mb - host_total_ram_mb * 0.5).abs() < host_total_ram_mb * 0.12
    {
        return false;
    }
    true
}

/// Parses `llama-server --list-devices` stdout into ordered local GPU devices
/// (discrete GPUs first, integrated GPUs second).
pub fn parse_llama_list_devices(output: &str, host_total_ram_mb: f64) -> Vec<LocalGpuDevice> {
    let mut devices = Vec::new();
    for raw in output.lines() {
        let line = raw.trim();
        let Some((dev_part, rest)) = line.split_once(':') else {
            continue;
        };
        let dev_id = dev_part.trim();
        let upper_id = dev_id.to_ascii_uppercase();
        if dev_id.is_empty()
            || dev_id.eq_ignore_ascii_case("Available devices")
            || upper_id.starts_with("RPC")
            || upper_id == "CPU"
        {
            continue;
        }
        let rest = rest.trim();
        let (name, total_mb, free_mb) = if let Some(open_idx) = rest.rfind('(') {
            if let Some(close_rel) = rest[open_idx..].rfind(')') {
                let name = rest[..open_idx].trim().to_string();
                let mem_str = &rest[open_idx + 1..open_idx + close_rel];
                let mut nums = mem_str.split(',').filter_map(|seg| {
                    seg.split_whitespace()
                        .find_map(|tok| tok.parse::<f64>().ok())
                });
                let total = nums.next().unwrap_or(0.0);
                let free = nums.next().unwrap_or(total);
                (name, total, free)
            } else {
                (rest.to_string(), 0.0, 0.0)
            }
        } else {
            (rest.to_string(), 0.0, 0.0)
        };
        if name.is_empty() {
            continue;
        }
        let is_discrete = classify_discrete_gpu(&name, total_mb, host_total_ram_mb);
        devices.push(LocalGpuDevice {
            dev_id: dev_id.to_string(),
            name,
            is_discrete,
            total_mb,
            free_mb,
        });
    }
    devices.sort_by(|a, b| {
        b.is_discrete.cmp(&a.is_discrete).then_with(|| {
            b.free_mb
                .partial_cmp(&a.free_mb)
                .unwrap_or(std::cmp::Ordering::Equal)
        })
    });
    devices
}

/// `llama-server --list-devices` answers in milliseconds. A binary that ignores the
/// flag and starts serving (a wrapper script, a test stub) would otherwise block the
/// hardware probe forever, and with it every request that builds a cluster snapshot.
const LIST_DEVICES_TIMEOUT: Duration = Duration::from_secs(2);

fn wait_with_timeout(
    mut child: std::process::Child,
    timeout: Duration,
) -> Option<std::process::Output> {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return child.wait_with_output().ok(),
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            Err(_) => return None,
        }
    }
}

/// Resolves the preferred `llama-server` executable path.
/// Honors explicit caller path and `SILICA_LLAMA_SERVER_BINARY` first (preserving test
/// harnesses), then auto-discovers a native CUDA build on Windows when appropriate.
pub fn resolve_llama_server_binary(
    explicit: Option<&str>,
    accelerator_hint: Option<&str>,
) -> String {
    if let Some(p) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        return p.to_string();
    }
    if let Ok(env_bin) = std::env::var("SILICA_LLAMA_SERVER_BINARY") {
        let trimmed = env_bin.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    #[cfg(target_os = "windows")]
    {
        let prefer_cuda = accelerator_hint
            .map(|h| h.to_ascii_lowercase().contains("cuda") || h.trim().is_empty())
            .unwrap_or(true);
        if prefer_cuda {
            if let Some(cuda_bin) = find_windows_cuda_llama_server() {
                return cuda_bin;
            }
        }
    }
    let _ = accelerator_hint;
    "llama-server".to_string()
}

#[cfg(target_os = "windows")]
fn find_windows_cuda_llama_server() -> Option<String> {
    let mut roots: Vec<std::path::PathBuf> = Vec::new();
    for var in ["USERPROFILE", "LOCALAPPDATA", "ProgramFiles"] {
        if let Ok(val) = std::env::var(var) {
            if !val.trim().is_empty() {
                roots.push(std::path::PathBuf::from(val));
            }
        }
    }
    roots.push(std::path::PathBuf::from("C:\\"));
    let mut candidates: Vec<(String, String)> = Vec::new();
    for root in roots {
        let Ok(entries) = std::fs::read_dir(&root) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let dir_name = entry.file_name().to_string_lossy().to_ascii_lowercase();
            if !(dir_name.contains("llama.cpp") && dir_name.contains("cuda")) {
                continue;
            }
            for rel in ["llama-server.exe", "build\\bin\\llama-server.exe"] {
                let exe = path.join(rel);
                if exe.is_file() {
                    candidates.push((dir_name.clone(), exe.to_string_lossy().into_owned()));
                }
            }
        }
    }
    candidates.sort_by(|a, b| b.0.cmp(&a.0));
    candidates.into_iter().next().map(|(_, p)| p)
}

pub fn probe_llama_local_devices(
    binary_path: Option<&str>,
    host_total_ram_mb: f64,
) -> Vec<LocalGpuDevice> {
    let bin = resolve_llama_server_binary(binary_path, None);
    type GpuCacheMap = Mutex<HashMap<String, (Instant, Vec<LocalGpuDevice>)>>;
    static CACHE: OnceLock<GpuCacheMap> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock() {
        if let Some((ts, cached)) = guard.get(&bin) {
            if ts.elapsed() < Duration::from_secs(60) {
                return cached.clone();
            }
        }
    }
    let output = Command::new(&bin)
        .arg("--list-devices")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .ok()
        .and_then(|child| wait_with_timeout(child, LIST_DEVICES_TIMEOUT));
    let parsed = match output {
        Some(out) if out.status.success() => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            let combined = format!("{}\n{}", stdout, stderr);
            parse_llama_list_devices(&combined, host_total_ram_mb)
        }
        _ => Vec::new(),
    };
    if let Ok(mut guard) = cache.lock() {
        guard.insert(bin, (Instant::now(), parsed.clone()));
    }
    parsed
}

pub fn probe_real_host_hardware() -> HostHardwareSnapshot {
    #[cfg(target_os = "windows")]
    {
        windows::probe_windows_hardware()
    }
    #[cfg(target_os = "linux")]
    {
        linux::probe_linux_hardware()
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux")))]
    {
        let cores = std::thread::available_parallelism()
            .map(|n| n.get() as u32)
            .unwrap_or(4);
        HostHardwareSnapshot {
            os_name: std::env::consts::OS.to_string(),
            arch: std::env::consts::ARCH.to_string(),
            hostname: std::env::var("HOSTNAME").unwrap_or_else(|_| "silica-host".to_string()),
            total_ram_mb: 8192.0,
            available_ram_mb: 4096.0,
            vram_total_mb: 0.0,
            vram_free_mb: 0.0,
            gpu_name: None,
            local_gpus: Vec::new(),
            hardware_warnings: Vec::new(),
            cpu_cores: cores,
            big_cores: (cores / 2).max(2),
            cpu_temp_c: 45.0,
            gpu_temp_c: 0.0,
            cpu_usage_pct: 0.0,
            gpu_usage_pct: 0.0,
            storage_total_mb: 0.0,
            storage_free_mb: 0.0,
            is_raspberry_pi: false,
            rpi_throttled_hex: None,
        }
    }
}

/// UMA/APU devices share system memory and often report 0 dedicated VRAM. Fall back to a
/// fraction of system RAM so the planner treats them as GPU workers instead of silently
/// degrading them to the CPU/NEON path. Dedicated GPUs (vram_total_mb > 0) are untouched,
/// and CPU-only systems (no gpu_name) keep 0.
pub fn apply_uma_vram_fallback(
    gpu_name: Option<&str>,
    vram_total_mb: f64,
    vram_free_mb: f64,
    total_ram_mb: f64,
    available_ram_mb: f64,
) -> (f64, f64) {
    if gpu_name.is_some() && vram_total_mb <= 0.0 {
        (total_ram_mb * 0.5, available_ram_mb * 0.5)
    } else {
        (vram_total_mb, vram_free_mb)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn hanging_list_devices_probe_is_killed_instead_of_blocking_forever() {
        use std::os::unix::fs::PermissionsExt;

        let dir = std::env::temp_dir().join(format!("silica-list-devices-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let script = dir.join("hanging-llama-server.sh");
        std::fs::write(&script, "#!/bin/sh\nsleep 30\n").expect("script body");
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("chmod");

        let started = Instant::now();
        let devices = probe_llama_local_devices(script.to_str(), 8192.0);
        let elapsed = started.elapsed();

        let _ = std::fs::remove_dir_all(&dir);
        assert!(devices.is_empty());
        assert!(
            elapsed < Duration::from_secs(8),
            "a binary that never answers --list-devices must be killed, not awaited (took {:?})",
            elapsed
        );
    }

    #[test]
    fn uma_vram_fallback_uses_half_of_system_ram_for_apu() {
        let (tot, free) =
            apply_uma_vram_fallback(Some("AMD Radeon 780M"), 0.0, 0.0, 16384.0, 8192.0);
        assert!((tot - 8192.0).abs() < 1e-9);
        assert!((free - 4096.0).abs() < 1e-9);
    }

    #[test]
    fn uma_vram_fallback_leaves_dedicated_gpu_untouched() {
        let (tot, free) =
            apply_uma_vram_fallback(Some("NVIDIA RTX 3050"), 4096.0, 2048.0, 16384.0, 8192.0);
        assert!((tot - 4096.0).abs() < 1e-9);
        assert!((free - 2048.0).abs() < 1e-9);
    }

    #[test]
    fn uma_vram_fallback_keeps_zero_for_cpu_only() {
        let (tot, free) = apply_uma_vram_fallback(None, 0.0, 0.0, 16384.0, 8192.0);
        assert!((tot - 0.0).abs() < 1e-9);
        assert!((free - 0.0).abs() < 1e-9);
    }

    #[test]
    fn resolve_binary_honors_explicit_path_first() {
        let resolved =
            resolve_llama_server_binary(Some("C:\\custom\\llama-server.exe"), Some("CUDA 12.6"));
        assert_eq!(resolved, "C:\\custom\\llama-server.exe");
    }
}
