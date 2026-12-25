//! Cross-platform real hardware probes (zero fake resources).

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(all(unix, not(target_os = "linux")))]
pub mod unix;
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

/// Hides console windows when spawning helper subprocesses on Windows
/// (prevents flashing black terminals under Tauri / headless master runs).
#[cfg(target_os = "windows")]
pub(crate) fn apply_no_window(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(target_os = "windows"))]
pub(crate) fn apply_no_window(_cmd: &mut Command) {}

pub(crate) fn wait_with_timeout(
    mut child: std::process::Child,
    timeout: Duration,
) -> Option<std::process::Output> {
    use std::io::Read;
    // Drain stdout and stderr concurrently so children emitting >64 KB cannot deadlock on a full pipe.
    let stdout_handle = child.stdout.take().map(|mut pipe| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = pipe.read_to_end(&mut buf);
            buf
        })
    });
    let stderr_handle = child.stderr.take().map(|mut pipe| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = pipe.read_to_end(&mut buf);
            buf
        })
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            Err(_) => break None,
        }
    }?;
    let stdout = stdout_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    let stderr = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();
    Some(std::process::Output {
        status,
        stdout,
        stderr,
    })
}

/// Resolves the preferred `llama-server` executable path across Windows, macOS,
/// Linux, and Termux:
/// 1. Explicit caller path
/// 2. `SILICA_LLAMA_SERVER_BINARY`
/// 3. Binary sibling next to `clusterd` (portable release bundle) or `./bin/`
/// 4. OS accelerator / package manager standard install paths
/// 5. Fallback `"llama-server"` on `PATH`.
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
    let exe_name = if cfg!(windows) {
        "llama-server.exe"
    } else {
        "llama-server"
    };
    if let Ok(current_exe) = std::env::current_exe() {
        if let Some(dir) = current_exe.parent() {
            let sibling = dir.join(exe_name);
            if sibling.is_file() {
                return sibling.to_string_lossy().into_owned();
            }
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
    #[cfg(unix)]
    {
        let mut unix_candidates: Vec<std::path::PathBuf> = Vec::new();
        if let Ok(home) = std::env::var("HOME") {
            if !home.trim().is_empty() {
                unix_candidates.push(
                    std::path::PathBuf::from(&home)
                        .join(".clusterlab")
                        .join("bin")
                        .join(exe_name),
                );
            }
        }
        if let Ok(prefix) = std::env::var("PREFIX") {
            if !prefix.trim().is_empty() {
                unix_candidates.push(std::path::PathBuf::from(prefix).join("bin").join(exe_name));
            }
        }
        unix_candidates.extend([
            std::path::PathBuf::from("/opt/homebrew/bin").join(exe_name),
            std::path::PathBuf::from("/usr/local/bin").join(exe_name),
            std::path::PathBuf::from("/usr/bin").join(exe_name),
        ]);
        for candidate in unix_candidates {
            if candidate.is_file() {
                return candidate.to_string_lossy().into_owned();
            }
        }
    }
    let _ = accelerator_hint;
    exe_name.to_string()
}

/// Checks if a llama-server binary has CUDA support.
///
/// Modern `GGML_BACKEND_DL=ON` builds (e.g., Unsloth / recent llama.cpp) do not
/// print `cuda` in `--version`; check sibling `ggml-cuda` backend libs and fall
/// back to `--list-devices` as well.
pub fn binary_has_cuda_support(binary: &str) -> bool {
    let mtime = std::fs::metadata(binary).and_then(|m| m.modified()).ok();
    type CudaCacheMap = Mutex<HashMap<(String, Option<std::time::SystemTime>), bool>>;
    static CACHE: OnceLock<CudaCacheMap> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let key = (binary.to_string(), mtime);
    if let Ok(guard) = cache.lock() {
        if let Some(&cached) = guard.get(&key) {
            return cached;
        }
    }
    let mut supported = false;
    if let Some(parent) = std::path::Path::new(binary).parent() {
        for lib in ["ggml-cuda.dll", "libggml-cuda.so", "libggml-cuda.dylib"] {
            if parent.join(lib).is_file() {
                supported = true;
                break;
            }
        }
    }
    if !supported {
        for flag in ["--version", "--list-devices"] {
            let mut cmd = Command::new(binary);
            cmd.arg(flag)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            apply_no_window(&mut cmd);
            let out = cmd
                .spawn()
                .ok()
                .and_then(|child| wait_with_timeout(child, LIST_DEVICES_TIMEOUT));
            if let Some(o) = out {
                let stdout = String::from_utf8_lossy(&o.stdout);
                let stderr = String::from_utf8_lossy(&o.stderr);
                let combined = format!("{}\n{}", stdout, stderr).to_ascii_lowercase();
                if combined.contains("cuda") || combined.contains("cublas") {
                    supported = true;
                    break;
                }
            }
        }
    }
    if let Ok(mut guard) = cache.lock() {
        guard.insert(key, supported);
    }
    supported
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
    let mut cmd = Command::new(&bin);
    cmd.arg("--list-devices")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    apply_no_window(&mut cmd);
    let output = cmd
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

#[cfg_attr(not(unix), allow(dead_code))]
pub fn parse_df_kp_output(output: &str) -> (f64, f64) {
    let Some(fields) = output.lines().nth(1) else {
        return (0.0, 0.0);
    };
    let parts: Vec<&str> = fields.split_whitespace().collect();
    if parts.len() < 4 {
        return (0.0, 0.0);
    }
    let total_kb = parts[1].parse::<f64>().unwrap_or(0.0);
    let free_kb = parts[3].parse::<f64>().unwrap_or(0.0);
    (total_kb / 1024.0, free_kb / 1024.0)
}

#[cfg(unix)]
pub fn query_unix_storage_mb() -> (f64, f64) {
    let Ok(out) = Command::new("df").args(["-kP", "."]).output() else {
        return (0.0, 0.0);
    };
    if !out.status.success() {
        return (0.0, 0.0);
    }
    parse_df_kp_output(&String::from_utf8_lossy(&out.stdout))
}

/// Measures sustained host memory-copy bandwidth in GB/s once per process.
pub fn measure_host_mem_bw_gbps() -> f64 {
    static CACHE: OnceLock<f64> = OnceLock::new();
    *CACHE.get_or_init(|| {
        const SIZE: usize = 32 * 1024 * 1024;
        let source = vec![7u8; SIZE];
        let mut destination = vec![0u8; SIZE];
        let started = Instant::now();
        for _ in 0..4 {
            destination.copy_from_slice(&source);
        }
        std::hint::black_box(&destination);
        let seconds = started.elapsed().as_secs_f64().max(1e-6);
        (SIZE as f64 * 2.0 * 4.0 / 1_000_000_000.0) / seconds
    })
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct DiskReadEstimate {
    pub sequential_mbps: Option<f64>,
    pub random_mbps: Option<f64>,
}

#[derive(Debug, Clone, Copy)]
enum DiskProbeState {
    Pending,
    Ready(DiskReadEstimate),
}

static DISK_READ_PROBES: OnceLock<Mutex<HashMap<PathBuf, DiskProbeState>>> = OnceLock::new();

fn disk_read_probe_cache() -> &'static Mutex<HashMap<PathBuf, DiskProbeState>> {
    DISK_READ_PROBES.get_or_init(|| Mutex::new(HashMap::new()))
}

fn sanitize_disk_mbps(value: f64) -> Option<f64> {
    if value.is_finite() && value > 0.0 && value <= 1_000_000.0 {
        Some(value)
    } else {
        None
    }
}

/// Starts a one-shot best-effort warm-cache read estimate without blocking planning.
/// Results describe this directory's filesystem; they are not cold-storage guarantees.
pub fn schedule_disk_read_probe(directory: &Path) {
    let key = directory.to_path_buf();
    {
        let mut cache = disk_read_probe_cache()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if cache.contains_key(&key) {
            return;
        }
        cache.insert(key.clone(), DiskProbeState::Pending);
    }
    std::thread::spawn(move || {
        let estimate = measure_disk_read_estimate(&key);
        let mut cache = disk_read_probe_cache()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        cache.insert(key, DiskProbeState::Ready(estimate));
    });
}

pub fn cached_disk_read_estimate(directory: &Path) -> DiskReadEstimate {
    let cache = disk_read_probe_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    match cache.get(directory) {
        Some(DiskProbeState::Ready(estimate)) => *estimate,
        _ => DiskReadEstimate::default(),
    }
}

fn measure_disk_read_estimate(directory: &Path) -> DiskReadEstimate {
    use std::io::{Read, Seek, SeekFrom, Write};

    const PROBE_BYTES: usize = 16 * 1024 * 1024;
    const CHUNK_BYTES: usize = 1024 * 1024;
    const RANDOM_CHUNK_BYTES: usize = 16 * 1024;
    const RANDOM_READS: usize = 1024;

    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let path = directory.join(format!(
        ".silica-disk-read-{}-{}.tmp",
        std::process::id(),
        unique
    ));
    let result = (|| -> Option<DiskReadEstimate> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .ok()?;
        let chunk = vec![0x5au8; CHUNK_BYTES];
        for _ in 0..(PROBE_BYTES / CHUNK_BYTES) {
            file.write_all(&chunk).ok()?;
        }
        file.flush().ok()?;
        file.sync_all().ok()?;
        drop(file);

        let mut sequential = std::fs::File::open(&path).ok()?;
        let mut buffer = vec![0u8; CHUNK_BYTES];
        let mut total = 0usize;
        let started = Instant::now();
        loop {
            let count = sequential.read(&mut buffer).ok()?;
            if count == 0 {
                break;
            }
            total += count;
            std::hint::black_box(buffer[0]);
        }
        let seconds = started.elapsed().as_secs_f64();
        if total != PROBE_BYTES || seconds <= 0.0 {
            return None;
        }
        let sequential_mbps = total as f64 / (1024.0 * 1024.0) / seconds;

        let mut random = std::fs::File::open(&path).ok()?;
        let mut random_chunk = vec![0u8; RANDOM_CHUNK_BYTES];
        let mut random_state = 0x4d595df4d0f33173u64;
        let started = Instant::now();
        for _ in 0..RANDOM_READS {
            random_state ^= random_state << 13;
            random_state ^= random_state >> 7;
            random_state ^= random_state << 17;
            let offset = random_state % (PROBE_BYTES - RANDOM_CHUNK_BYTES) as u64;
            random.seek(SeekFrom::Start(offset)).ok()?;
            random.read_exact(&mut random_chunk).ok()?;
            std::hint::black_box(random_chunk[0]);
        }
        let seconds = started.elapsed().as_secs_f64();
        if seconds <= 0.0 {
            return None;
        }
        let random_mbps = (RANDOM_READS * RANDOM_CHUNK_BYTES) as f64 / (1024.0 * 1024.0) / seconds;
        Some(DiskReadEstimate {
            sequential_mbps: sanitize_disk_mbps(sequential_mbps),
            random_mbps: sanitize_disk_mbps(random_mbps),
        })
    })();
    let _ = std::fs::remove_file(&path);
    result.unwrap_or_default()
}

/// Runs a deterministic 8-way unrolled FP32 multiply-add kernel across active
/// performance cores to calibrate sustained host CPU compute throughput (TFLOPS + 1..100 score).
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
unsafe fn run_fp32_kernel_avx2_fma(a: &[f32], b: &[f32], iters: usize) -> f32 {
    use std::arch::x86_64::{
        _mm256_add_ps, _mm256_fmadd_ps, _mm256_loadu_ps, _mm256_setzero_ps, _mm256_storeu_ps,
    };
    let mut acc0 = _mm256_setzero_ps();
    let mut acc1 = _mm256_setzero_ps();
    let mut acc2 = _mm256_setzero_ps();
    let mut acc3 = _mm256_setzero_ps();
    let len = a.len().min(b.len());
    for _ in 0..iters {
        let mut i = 0usize;
        while i + 31 < len {
            let va0 = _mm256_loadu_ps(a.as_ptr().add(i));
            let vb0 = _mm256_loadu_ps(b.as_ptr().add(i));
            acc0 = _mm256_fmadd_ps(va0, vb0, acc0);

            let va1 = _mm256_loadu_ps(a.as_ptr().add(i + 8));
            let vb1 = _mm256_loadu_ps(b.as_ptr().add(i + 8));
            acc1 = _mm256_fmadd_ps(va1, vb1, acc1);

            let va2 = _mm256_loadu_ps(a.as_ptr().add(i + 16));
            let vb2 = _mm256_loadu_ps(b.as_ptr().add(i + 16));
            acc2 = _mm256_fmadd_ps(va2, vb2, acc2);

            let va3 = _mm256_loadu_ps(a.as_ptr().add(i + 24));
            let vb3 = _mm256_loadu_ps(b.as_ptr().add(i + 24));
            acc3 = _mm256_fmadd_ps(va3, vb3, acc3);

            i += 32;
        }
    }
    let sum = _mm256_add_ps(_mm256_add_ps(acc0, acc1), _mm256_add_ps(acc2, acc3));
    let mut out = [0.0f32; 8];
    _mm256_storeu_ps(out.as_mut_ptr(), sum);
    out.iter().sum()
}

pub fn calibrate_cpu_compute_tflops(big_cores: u32) -> (f64, u32) {
    // 4096 f32s = 16 KB per vector (both fit inside L1D cache on Zen 3 / Cortex / Apple).
    const ELEMENTS: usize = 4_096;
    const ITERS: usize = 16_384;
    let threads = big_cores.clamp(1, 32) as usize;
    let a: Vec<f32> = (0..ELEMENTS)
        .map(|i| ((i % 97) as f32) * 0.01 + 0.5)
        .collect();
    let b: Vec<f32> = (0..ELEMENTS)
        .map(|i| ((i % 89) as f32) * 0.01 + 0.25)
        .collect();

    #[cfg(target_arch = "x86_64")]
    let use_avx2_fma =
        std::is_x86_feature_detected!("avx2") && std::is_x86_feature_detected!("fma");
    #[cfg(not(target_arch = "x86_64"))]
    let use_avx2_fma = false;

    let run_kernel = |a: &[f32], b: &[f32], iters: usize| -> f32 {
        #[cfg(target_arch = "x86_64")]
        if use_avx2_fma {
            // SAFETY: guarded by runtime `is_x86_feature_detected!("avx2" && "fma")`.
            return unsafe { run_fp32_kernel_avx2_fma(a, b, iters) };
        }
        let mut acc = [0.0f32; 8];
        for _ in 0..iters {
            let mut i = 0usize;
            while i + 7 < a.len() {
                acc[0] += a[i] * b[i];
                acc[1] += a[i + 1] * b[i + 1];
                acc[2] += a[i + 2] * b[i + 2];
                acc[3] += a[i + 3] * b[i + 3];
                acc[4] += a[i + 4] * b[i + 4];
                acc[5] += a[i + 5] * b[i + 5];
                acc[6] += a[i + 6] * b[i + 6];
                acc[7] += a[i + 7] * b[i + 7];
                i += 8;
            }
        }
        acc.iter().sum()
    };
    let _ = use_avx2_fma;
    std::hint::black_box(run_kernel(&a, &b, 32));

    // Synchronize workers before timing so OS thread-spawn overhead never skews TFLOPS.
    let barrier = std::sync::Barrier::new(threads);
    let started_cell = OnceLock::<Instant>::new();
    let elapsed_s = std::thread::scope(|scope| {
        let mut handles = Vec::with_capacity(threads);
        for tid in 0..threads {
            let a_ref = a.as_slice();
            let b_ref = b.as_slice();
            let barrier_ref = &barrier;
            let started_ref = &started_cell;
            handles.push(scope.spawn(move || {
                barrier_ref.wait();
                if tid == 0 {
                    let _ = started_ref.set(Instant::now());
                }
                barrier_ref.wait();
                std::hint::black_box(run_kernel(a_ref, b_ref, ITERS));
            }));
        }
        for handle in handles {
            let _ = handle.join();
        }
        started_cell
            .get()
            .map(|t| t.elapsed().as_secs_f64().max(1e-6))
            .unwrap_or(1e-6)
    });
    let total_flops = threads as f64 * ELEMENTS as f64 * ITERS as f64 * 2.0;
    let total_tflops = (total_flops / elapsed_s / 1e12).clamp(0.05, 128.0);
    let rounded_tflops = (total_tflops * 100.0).round() / 100.0;
    let score = ((rounded_tflops / 10.0) * 100.0).clamp(1.0, 100.0).round() as u32;
    (rounded_tflops, score)
}

pub fn cached_cpu_compute_tflops(big_cores: u32) -> (f64, u32) {
    static CACHE: OnceLock<(f64, u32)> = OnceLock::new();
    *CACHE.get_or_init(|| calibrate_cpu_compute_tflops(big_cores))
}

/// Lightweight available-RAM query that avoids spawning PowerShell, `nvidia-smi`,
/// or CPU-usage sleep intervals.
pub(crate) fn query_available_ram_mb() -> f64 {
    #[cfg(target_os = "windows")]
    {
        windows::query_windows_ram_mb().1
    }
    #[cfg(target_os = "linux")]
    {
        linux::read_proc_meminfo().1
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        unix::query_unix_available_ram_mb()
    }
    #[cfg(not(any(target_os = "windows", unix)))]
    {
        0.0
    }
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
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        unix::probe_unix_hardware()
    }
    #[cfg(not(any(target_os = "windows", unix)))]
    {
        let cores = std::thread::available_parallelism()
            .map(|n| n.get() as u32)
            .unwrap_or(4);
        HostHardwareSnapshot {
            os_name: std::env::consts::OS.to_string(),
            arch: std::env::consts::ARCH.to_string(),
            hostname: std::env::var("HOSTNAME").unwrap_or_else(|_| "silica-host".to_string()),
            total_ram_mb: 0.0,
            available_ram_mb: 0.0,
            vram_total_mb: 0.0,
            vram_free_mb: 0.0,
            gpu_name: None,
            local_gpus: Vec::new(),
            hardware_warnings: vec![
                "Unsupported OS hardware probe; reporting zero resources".to_string()
            ],
            cpu_cores: cores,
            big_cores: (cores / 2).max(1),
            cpu_temp_c: 0.0,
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

    #[test]
    fn df_kp_parser_extracts_mb_accurately() {
        let sample = "Filesystem   1024-blocks      Used Available Capacity Mounted on\n\
                      /dev/disk3s1   976773168 419430400 557342768    43%    /\n";
        let (tot, free) = parse_df_kp_output(sample);
        assert!((tot - 953_880.046875).abs() < 1e-2);
        assert!((free - 544_280.046875).abs() < 1e-2);
    }

    #[test]
    fn disk_read_probe_returns_bounded_estimates_and_cleans_up() {
        let dir = std::env::temp_dir().join(format!(
            "silica-disk-probe-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let estimate = measure_disk_read_estimate(&dir);
        assert!(estimate.sequential_mbps.is_some_and(|v| v > 0.0));
        assert!(estimate.random_mbps.is_some_and(|v| v > 0.0));
        assert!(std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .all(|entry| !entry
                .file_name()
                .to_string_lossy()
                .starts_with(".silica-disk-read-")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn real_host_probe_and_cpu_calibration_return_positive_physical_metrics() {
        let snap = probe_real_host_hardware();
        assert!(snap.total_ram_mb > 0.0);
        assert!(snap.cpu_cores >= 1);
        let (tflops, score) = calibrate_cpu_compute_tflops(snap.big_cores);
        assert!(tflops >= 0.05);
        assert!((1..=100).contains(&score));
    }
}
