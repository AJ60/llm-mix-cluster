//! Stock `llama.cpp v1.0.0` (`llama-server`) supervisor with:
//! - Graceful turn-boundary draining before thermal/failover/manual hot-reloads
//! - Windows Job Object child isolation (zero orphaned `llama-server` processes)
//! - Live SSE startup/reload progress stream
//! - 10-second SSE `: keepalive\n\n` heartbeats during long prompt prefills
//! - Full OpenAI `image_url`, `tools`/`tool_choice`/`delta.tool_calls`, and `reasoning_content` passthrough
//! - Honest HTTP 503 when no live engine is loaded

use crate::planner::validate_stock_llama_cpp_flags;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;
use tokio::sync::{broadcast, Mutex, Notify};

#[cfg(target_os = "windows")]
use crate::hardware::windows::WindowsJobGuard;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EngineStatus {
    pub running: bool,
    pub draining: bool,
    pub active_turns: usize,
    pub upstream_url: Option<String>,
    pub model_name: Option<String>,
    pub has_mmproj: bool,
    pub cli_args: Vec<String>,
    pub last_event: String,
    pub stderr_tail: String,
    #[serde(default)]
    pub rpc_fallback_active: bool,
    #[serde(default)]
    pub rpc_fallback_reason: Option<String>,
}

/// Tracks active chat/agent generation turns so reloads wait cleanly at turn boundaries.
pub struct ActiveTurnTracker {
    active_count: AtomicUsize,
    draining: AtomicBool,
    drained_notify: Notify,
}

impl ActiveTurnTracker {
    pub fn new() -> Self {
        Self {
            active_count: AtomicUsize::new(0),
            draining: AtomicBool::new(false),
            drained_notify: Notify::new(),
        }
    }

    pub fn try_acquire(&self) -> Option<TurnGuard<'_>> {
        if self.draining.load(Ordering::Acquire) {
            return None;
        }
        self.active_count.fetch_add(1, Ordering::AcqRel);
        if self.draining.load(Ordering::Acquire) {
            self.release_one();
            return None;
        }
        Some(TurnGuard { tracker: self })
    }

    fn release_one(&self) {
        let prev = self.active_count.fetch_sub(1, Ordering::AcqRel);
        if prev == 1 && self.draining.load(Ordering::Acquire) {
            self.drained_notify.notify_waiters();
        }
    }

    pub fn active_turns(&self) -> usize {
        self.active_count.load(Ordering::Acquire)
    }

    pub fn is_draining(&self) -> bool {
        self.draining.load(Ordering::Acquire)
    }

    /// Signals drain mode and waits until active turns complete or grace timeout expires.
    pub async fn drain_until_turn_boundary(&self, max_wait: Duration) -> bool {
        self.draining.store(true, Ordering::Release);
        if self.active_count.load(Ordering::Acquire) == 0 {
            return true;
        }
        tokio::time::timeout(max_wait, async {
            let notified = self.drained_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            loop {
                if self.active_count.load(Ordering::Acquire) == 0 {
                    break;
                }
                notified.as_mut().await;
            }
        })
        .await
        .is_ok()
    }

    pub fn resume_accepting(&self) {
        self.draining.store(false, Ordering::Release);
    }
}

pub struct TurnGuard<'a> {
    tracker: &'a ActiveTurnTracker,
}

impl<'a> Drop for TurnGuard<'a> {
    fn drop(&mut self) {
        self.tracker.release_one();
    }
}

struct ResumeTurnsGuard<'a> {
    tracker: &'a ActiveTurnTracker,
}

impl<'a> Drop for ResumeTurnsGuard<'a> {
    fn drop(&mut self) {
        self.tracker.resume_accepting();
    }
}

fn extract_engine_port(cli_args: &[String]) -> u16 {
    cli_args
        .windows(2)
        .find(|w| w[0] == "--port" || w[0] == "-p")
        .and_then(|w| w[1].parse::<u16>().ok())
        .filter(|&p| p > 0)
        .unwrap_or(8080)
}

async fn kill_and_reap_child(mut child: Child) {
    let _ = child.kill();
    let _ = tokio::task::spawn_blocking(move || {
        let _ = child.wait();
    })
    .await;
}

#[derive(Clone)]
pub struct EngineSupervisor {
    child: Arc<Mutex<Option<Child>>>,
    #[cfg(target_os = "windows")]
    job_guard: Arc<Option<WindowsJobGuard>>,
    pub turns: Arc<ActiveTurnTracker>,
    pub events_tx: broadcast::Sender<String>,
    status: Arc<Mutex<EngineStatus>>,
    generation: Arc<AtomicU64>,
    op_lock: Arc<Mutex<()>>,
    log_tail: Arc<StdMutex<String>>,
    last_output: Arc<StdMutex<std::time::Instant>>,
    last_binary: Arc<Mutex<Option<String>>>,
    compute_fallback_armed: Arc<std::sync::atomic::AtomicBool>,
    health_client: reqwest::Client,
}

impl EngineSupervisor {
    pub fn new() -> Self {
        let (events_tx, _) = broadcast::channel(64);
        let health_client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            child: Arc::new(Mutex::new(None)),
            #[cfg(target_os = "windows")]
            job_guard: Arc::new(WindowsJobGuard::new().ok()),
            turns: Arc::new(ActiveTurnTracker::new()),
            events_tx,
            status: Arc::new(Mutex::new(EngineStatus {
                running: false,
                draining: false,
                active_turns: 0,
                upstream_url: None,
                model_name: None,
                has_mmproj: false,
                cli_args: Vec::new(),
                last_event: "Idle - no live llama-server loaded".to_string(),
                stderr_tail: String::new(),
                rpc_fallback_active: false,
                rpc_fallback_reason: None,
            })),
            generation: Arc::new(AtomicU64::new(0)),
            op_lock: Arc::new(Mutex::new(())),
            log_tail: Arc::new(StdMutex::new(String::new())),
            last_output: Arc::new(StdMutex::new(std::time::Instant::now())),
            last_binary: Arc::new(Mutex::new(None)),
            compute_fallback_armed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            health_client,
        }
    }

    fn read_log_tail(&self) -> String {
        self.log_tail
            .lock()
            .map(|g| g.clone())
            .unwrap_or_else(|p| p.into_inner().clone())
    }

    fn capture_stream<R: std::io::Read + Send + 'static>(
        reader: R,
        tail: Arc<StdMutex<String>>,
        last_output: Arc<StdMutex<std::time::Instant>>,
        label: &'static str,
        log_path: Option<PathBuf>,
    ) {
        tokio::task::spawn_blocking(move || {
            use std::io::BufRead;
            let mut reader = std::io::BufReader::new(reader);
            const MAX_LINE_BYTES: usize = 16 * 1024;
            let mut line_buf: Vec<u8> = Vec::with_capacity(512);
            let mut log_file = log_path.and_then(|path| {
                fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(path)
                    .ok()
                    .map(std::io::BufWriter::new)
            });
            let mut last_flush = std::time::Instant::now();
            loop {
                line_buf.clear();
                let mut eof = false;
                loop {
                    let available = match reader.fill_buf() {
                        Ok(buf) => buf,
                        Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(_) => {
                            eof = true;
                            break;
                        }
                    };
                    if available.is_empty() {
                        eof = true;
                        break;
                    }
                    let (take, found_nl) = match available.iter().position(|&b| b == b'\n') {
                        Some(pos) => (pos + 1, true),
                        None => (available.len(), false),
                    };
                    let remaining_cap = MAX_LINE_BYTES.saturating_sub(line_buf.len());
                    let copy_len = take.min(remaining_cap);
                    if copy_len > 0 {
                        line_buf.extend_from_slice(&available[..copy_len]);
                    }
                    reader.consume(take);
                    if found_nl || line_buf.len() >= MAX_LINE_BYTES {
                        break;
                    }
                }
                if line_buf.is_empty() && eof {
                    break;
                }
                if line_buf.is_empty() {
                    continue;
                }
                if let Ok(mut guard) = last_output.lock() {
                    *guard = std::time::Instant::now();
                }
                if let Some(ref mut file) = log_file {
                    let _ = file.write_all(label.as_bytes());
                    let _ = file.write_all(&line_buf);
                    if !line_buf.ends_with(b"\n") {
                        let _ = file.write_all(b"\n");
                    }
                    if last_flush.elapsed() >= Duration::from_millis(250) {
                        let _ = file.flush();
                        last_flush = std::time::Instant::now();
                    }
                }
                let text = String::from_utf8_lossy(&line_buf);
                let mut guard = tail.lock().unwrap_or_else(|p| p.into_inner());
                guard.push_str(label);
                guard.push_str(&text);
                if !text.ends_with('\n') {
                    guard.push('\n');
                }
                if guard.len() > 16384 {
                    let mut start = guard.len() - 16384;
                    while start < guard.len() && !guard.is_char_boundary(start) {
                        start += 1;
                    }
                    let remainder = guard.split_off(start);
                    *guard = remainder;
                }
            }
            if let Some(ref mut file) = log_file {
                let _ = file.flush();
            }
        });
    }

    async fn wait_for_engine_ready(&self, generation: u64, timeout: Duration, port: u16) -> bool {
        let client = &self.health_client;
        let health_url = format!("http://127.0.0.1:{}/health", port);
        let deadline = tokio::time::Instant::now() + timeout;
        let stall = Duration::from_secs(
            std::env::var("SILICA_ENGINE_STALL_SECS")
                .ok()
                .and_then(|value| value.parse::<u64>().ok())
                .filter(|secs| *secs > 0)
                .unwrap_or(60),
        );
        let health_poll_interval = Duration::from_millis(
            std::env::var("SILICA_ENGINE_HEALTH_POLL_MS")
                .ok()
                .and_then(|value| value.parse::<u64>().ok())
                .filter(|ms| *ms > 0)
                .unwrap_or(250),
        );
        loop {
            if self.generation.load(Ordering::Acquire) != generation {
                return false;
            }
            {
                let mut guard = self.child.lock().await;
                match guard.as_mut() {
                    Some(c) => match c.try_wait() {
                        Ok(Some(exit_status)) => {
                            *guard = None;
                            let mut st = self.status.lock().await;
                            st.last_event = format!(
                                "llama-server exited unexpectedly during startup: {}",
                                exit_status
                            );
                            return false;
                        }
                        Ok(None) => {}
                        Err(_) => return false,
                    },
                    None => return false,
                }
            }
            if tokio::time::Instant::now() >= deadline {
                return false;
            }
            if let Ok(last) = self.last_output.lock() {
                if last.elapsed() >= stall {
                    let _ = self.events_tx.send(format!(
                        "llama-server produced no output for {}s - treating load as stalled",
                        stall.as_secs()
                    ));
                    return false;
                }
            }
            match client.get(&health_url).send().await {
                Ok(response) if response.status().as_u16() == 200 => return true,
                Ok(response) => {
                    let _ = self.events_tx.send(format!(
                        "llama-server still loading (HTTP {})",
                        response.status()
                    ));
                }
                Err(_) => {}
            }
            tokio::time::sleep(health_poll_interval).await;
        }
    }

    pub async fn upstream_url(&self) -> Option<String> {
        self.status.lock().await.upstream_url.clone()
    }

    pub async fn status(&self) -> EngineStatus {
        let mut s = self.status.lock().await.clone();
        s.draining = self.turns.is_draining();
        s.active_turns = self.turns.active_turns();
        s
    }

    pub async fn set_external_upstream(&self, url: Option<String>, model_name: Option<String>) {
        // Cancel any in-flight startup wait before taking op_lock, then reap any managed child
        // so switching to an external upstream never leaves an orphaned llama-server running.
        self.generation.fetch_add(1, Ordering::AcqRel);
        let _op_guard = self.op_lock.lock().await;
        self.generation.fetch_add(1, Ordering::AcqRel);
        let old_child = self.child.lock().await.take();
        if let Some(child) = old_child {
            kill_and_reap_child(child).await;
        }
        if let Ok(mut tail) = self.log_tail.lock() {
            tail.clear();
        }
        let mut st = self.status.lock().await;
        st.upstream_url = url.clone();
        st.running = url.is_some();
        st.stderr_tail.clear();
        st.rpc_fallback_active = false;
        st.rpc_fallback_reason = None;
        if let Some(m) = model_name {
            st.model_name = Some(m);
        }
        st.last_event = match url {
            Some(ref u) => format!("Connected to live upstream server at {}", u),
            None => "Engine offline (HTTP 503 mode)".to_string(),
        };
        let _ = self.events_tx.send(st.last_event.clone());
    }

    fn cpu_only_retry_args(args: &[String]) -> Option<Vec<String>> {
        if args.windows(2).any(|w| w[0] == "-dev" && w[1] == "none") {
            return None;
        }
        let mut retry: Vec<String> = Vec::with_capacity(args.len() + 2);
        let mut iter = args.iter().cloned().peekable();
        while let Some(arg) = iter.next() {
            match arg.as_str() {
                "-ngl" => {
                    retry.push(arg);
                    if iter.peek().is_some() {
                        retry.push("0".to_string());
                        let _ = iter.next();
                    }
                }
                "-dev"
                | "--rpc"
                | "-rpc"
                | "--tensor-split"
                | "-ts"
                | "-sm"
                | "-ot"
                | "-devd"
                | "--spec-draft-device"
                | "-ngld"
                | "--spec-draft-ngl" => {
                    let _ = iter.next();
                }
                _ => retry.push(arg),
            }
        }
        retry.push("-dev".to_string());
        retry.push("none".to_string());
        Some(retry)
    }

    fn is_fatal_model_error(log: &str) -> bool {
        if Self::is_rpc_failure(log) {
            return false;
        }
        let lower = log.to_ascii_lowercase();
        lower.contains("unknown model architecture")
            || lower.contains("failed to load model")
            || lower.contains("no such file or directory")
            || lower.contains("invalid device")
            || lower.contains("error while handling argument")
    }

    /// Conservative fallback used when llama-server stalls or misses readiness:
    /// restore mmap, force f16 KV, ensure CPU KV offload, and cap context.
    fn safe_retry_args(args: &[String]) -> Option<Vec<String>> {
        let mut out: Vec<String> = Vec::with_capacity(args.len() + 4);
        let mut changed = false;
        let mut iter = args.iter().cloned().peekable();
        while let Some(arg) = iter.next() {
            match arg.as_str() {
                "-lm" => {
                    // Keep `-lm mmap` (required by `--lazy-mode on` for NVMe engram streaming),
                    // but drop non-mmap modes (`none`, `dio`, `mlock`) back to mmap on retry.
                    if let Some(mode) = iter.next() {
                        if mode == "mmap" {
                            out.push(arg);
                            out.push(mode);
                        } else {
                            changed = true;
                        }
                    } else {
                        changed = true;
                    }
                }
                "-ncmoe"
                | "--n-cpu-moe"
                | "--moe-cache-mib"
                | "--moe-cache-cpu-share"
                | "--spec-type"
                | "--spec-draft-n-max"
                | "--spec-draft-n-min"
                | "--spec-draft-p-min"
                | "--spec-ngram-simple-size-m"
                | "--spec-ngram-mod-n-max"
                | "--spec-ngram-mod-n-min"
                | "--spec-ngram-mod-n-match"
                | "-ngld"
                | "--spec-draft-ngl"
                | "-devd"
                | "--spec-draft-device"
                | "--model-draft" => {
                    let _ = iter.next();
                    changed = true;
                }
                "-ctk" | "-ctv" => {
                    out.push(arg);
                    if let Some(value) = iter.next() {
                        if value != "f16" {
                            changed = true;
                        }
                        out.push("f16".to_string());
                    }
                }
                "-c" => {
                    out.push(arg);
                    if let Some(value) = iter.next() {
                        let parsed = value.parse::<u32>().unwrap_or(8192);
                        if parsed > 8192 {
                            changed = true;
                        }
                        out.push(parsed.min(8192).to_string());
                    }
                }
                _ => out.push(arg),
            }
        }
        if !out.iter().any(|a| a == "-nkvo") {
            changed = true;
            if let Some(pos) = out.iter().position(|a| a == "--kv-unified") {
                out.insert(pos + 1, "-nkvo".to_string());
            } else {
                out.push("-nkvo".to_string());
            }
        }
        if changed {
            Some(out)
        } else {
            None
        }
    }

    /// Removes worker offload (`--rpc` + `--tensor-split`) so the engine can still start
    /// master-only when an RPC worker is unreachable or speaks an incompatible RPC version.
    fn master_only_args(args: &[String]) -> Option<Vec<String>> {
        if !args.iter().any(|a| a == "--rpc") {
            return None;
        }
        let local_devs: Vec<String> = args
            .windows(2)
            .find(|w| w[0] == "-dev")
            .map(|w| {
                w[1].split(',')
                    .map(str::trim)
                    .filter(|d| !d.is_empty() && !d.starts_with("RPC") && *d != "none")
                    .map(ToOwned::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let had_rpc_only_dev = args
            .windows(2)
            .any(|w| w[0] == "-dev" && w[1].contains("RPC"))
            && local_devs.is_empty();
        let local_ngl_fraction: Option<f64> = if !local_devs.is_empty() {
            args.windows(2)
                .find(|w| w[0] == "--tensor-split" || w[0] == "-ts")
                .and_then(|w| {
                    let all: Vec<f64> = w[1]
                        .split(',')
                        .filter_map(|v| v.trim().parse::<f64>().ok())
                        .collect();
                    let total: f64 = all.iter().sum();
                    if all.len() > local_devs.len() && total > 0.0 {
                        let local_sum: f64 = all.iter().take(local_devs.len()).sum();
                        Some((local_sum / total).clamp(0.0, 1.0))
                    } else {
                        None
                    }
                })
        } else {
            None
        };
        let mut out = Vec::with_capacity(args.len());
        let mut iter = args.iter().cloned().peekable();
        while let Some(arg) = iter.next() {
            match arg.as_str() {
                "--rpc" | "-rpc" => {
                    let _ = iter.next();
                }
                "--tensor-split" | "-ts" => {
                    if let Some(raw_ts) = iter.next() {
                        if local_devs.len() > 1 {
                            let kept: Vec<f64> = raw_ts
                                .split(',')
                                .take(local_devs.len())
                                .filter_map(|v| v.trim().parse::<f64>().ok())
                                .collect();
                            let sum: f64 = kept.iter().sum();
                            if kept.len() == local_devs.len() && sum > 0.0 {
                                out.push(arg);
                                out.push(
                                    kept.iter()
                                        .map(|w| format!("{:.1}", (w / sum * 100.0).max(0.1)))
                                        .collect::<Vec<_>>()
                                        .join(","),
                                );
                            }
                        }
                    }
                }
                "-sm" if local_devs.len() <= 1 => {
                    let _ = iter.next();
                }
                "-ngl" if had_rpc_only_dev => {
                    out.push(arg);
                    if iter.peek().is_some() {
                        out.push("0".to_string());
                        let _ = iter.next();
                    }
                }
                "-ngl" if local_ngl_fraction.is_some() => {
                    out.push(arg);
                    if let Some(raw_ngl) = iter.next() {
                        let parsed = raw_ngl.parse::<u32>().unwrap_or(0);
                        let frac = local_ngl_fraction.unwrap_or(1.0);
                        let scaled = if frac <= 0.0 {
                            0
                        } else {
                            ((parsed as f64) * frac).round().max(1.0) as u32
                        };
                        out.push(scaled.min(parsed).to_string());
                    }
                }
                "-devd" | "--spec-draft-device" => {
                    if let Some(dev_val) = iter.next() {
                        if !dev_val.to_ascii_uppercase().contains("RPC") {
                            out.push(arg);
                            out.push(dev_val);
                        }
                    }
                }
                "-dev" => {
                    out.push(arg);
                    if iter.peek().is_some() {
                        let _ = iter.next();
                        if !local_devs.is_empty() {
                            out.push(local_devs.join(","));
                        } else {
                            out.push("none".to_string());
                        }
                    }
                }
                _ => out.push(arg),
            }
        }
        Some(out)
    }

    fn is_rpc_failure(log: &str) -> bool {
        let lower = log.to_ascii_lowercase();
        lower.contains("ggml-rpc")
            || lower.contains("remote rpc server")
            || lower.contains("malformed response")
            || lower.contains("rpc server crashed")
            || lower.contains("invalid device: rpc")
            || (lower.contains("rpc") && lower.contains("peer closed"))
    }

    fn vulkan_ubatch_retry_args(args: &[String]) -> Option<Vec<String>> {
        let uses_vulkan = args
            .windows(2)
            .any(|w| w[0] == "-dev" && w[1].contains("Vulkan"));
        if !uses_vulkan {
            return None;
        }
        let mut retry = args.to_vec();
        if let Some(pos) = retry.iter().position(|a| a == "-ub") {
            if let Some(val) = retry.get_mut(pos + 1) {
                let parsed = val.parse::<u32>().unwrap_or(256);
                if parsed > 16 {
                    *val = "16".to_string();
                    return Some(retry);
                }
            }
            return None;
        }
        retry.push("-ub".to_string());
        retry.push("16".to_string());
        Some(retry)
    }

    fn is_vram_oom(log: &str) -> bool {
        let lower = log.to_ascii_lowercase();
        log.contains("ErrorOutOfDeviceMemory")
            || lower.contains("out of device memory")
            || lower.contains("failed to allocate vulkan")
            || lower.contains("failed to allocate compute buffers")
            || lower.contains("failed to allocate compute pp buffers")
            || lower.contains("cuda error: out of memory")
            || lower.contains("cudamalloc failed")
    }

    fn spawn_exit_monitor(&self, generation: u64) {
        let supervisor = self.clone();
        tokio::spawn(async move {
            let exit: Option<std::process::ExitStatus> = loop {
                if supervisor.generation.load(Ordering::Acquire) != generation {
                    return;
                }
                let mut guard = supervisor.child.lock().await;
                let Some(c) = guard.as_mut() else {
                    return;
                };
                match c.try_wait() {
                    Ok(Some(s)) => {
                        *guard = None;
                        break Some(s);
                    }
                    Ok(None) => {
                        drop(guard);
                        tokio::time::sleep(Duration::from_millis(750)).await;
                    }
                    Err(e) => {
                        *guard = None;
                        let tail = supervisor.read_log_tail();
                        let mut st = supervisor.status.lock().await;
                        st.running = false;
                        st.upstream_url = None;
                        st.stderr_tail = tail;
                        st.last_event = format!("Engine process monitor failed: {}", e);
                        let _ = supervisor.events_tx.send(st.last_event.clone());
                        return;
                    }
                }
            };

            if supervisor.generation.load(Ordering::Acquire) != generation {
                return;
            }
            let tail = supervisor.read_log_tail();
            let (should_fallback, cli_args, model_name, has_mmproj) = {
                let mut st = supervisor.status.lock().await;
                if !st.running {
                    return;
                }
                st.running = false;
                st.upstream_url = None;
                st.stderr_tail = tail.clone();
                let summary = match exit {
                    Some(s) if s.success() => "llama-server exited cleanly".to_string(),
                    Some(s) => format!("llama-server exited unexpectedly: {}", s),
                    None => "llama-server exited unexpectedly".to_string(),
                };
                let short_tail: String = tail
                    .chars()
                    .rev()
                    .take(700)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect();
                st.last_event = if short_tail.is_empty() {
                    summary
                } else {
                    format!("{} | {}", summary, short_tail.replace('\n', " "))
                };
                let _ = supervisor.events_tx.send(st.last_event.clone());
                let rpc_crash = Self::is_rpc_failure(&tail)
                    && supervisor
                        .compute_fallback_armed
                        .swap(false, Ordering::AcqRel);
                (
                    rpc_crash,
                    st.cli_args.clone(),
                    st.model_name.clone().unwrap_or_default(),
                    st.has_mmproj,
                )
            };

            if should_fallback {
                if let Some(retry_args) = Self::master_only_args(&cli_args) {
                    let binary = supervisor.last_binary.lock().await.clone();
                    if let Some(binary) = binary {
                        let _op_guard = supervisor.op_lock.lock().await;
                        // Re-check generation after acquiring op_lock: stop() or a newer reload
                        // bumps generation before waiting on op_lock, cancelling stale retries.
                        if supervisor.generation.load(Ordering::Acquire) != generation {
                            return;
                        }
                        let reason: String = tail
                            .chars()
                            .rev()
                            .take(400)
                            .collect::<Vec<_>>()
                            .into_iter()
                            .rev()
                            .collect::<String>()
                            .replace('\n', " ");
                        let _ = supervisor.events_tx.send(
                            "Post-ready RPC worker crash detected - retrying master-only without --rpc"
                                .to_string(),
                        );
                        let _ = supervisor
                            .hot_reload_impl(
                                &binary,
                                retry_args,
                                model_name,
                                has_mmproj,
                                ReloadPolicy {
                                    drain_grace: Duration::from_secs(1),
                                    allow_safe_retry: true,
                                    allow_master_only: false,
                                    rpc_fallback_reason: Some(format!(
                                        "Post-ready RPC worker failure: {}",
                                        reason.trim()
                                    )),
                                    ready_timeout: None,
                                },
                            )
                            .await;
                    }
                }
            }
        });
    }

    /// Drains active turns briefly, terminates the supervised child, and marks the engine offline.
    pub async fn stop(&self) -> Result<EngineStatus, String> {
        self.generation.fetch_add(1, Ordering::AcqRel);
        let _op_guard = self.op_lock.lock().await;
        self.generation.fetch_add(1, Ordering::AcqRel);
        let stop_drain_secs = std::env::var("SILICA_ENGINE_STOP_DRAIN_SECS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .filter(|secs| *secs > 0)
            .unwrap_or(2);
        let _resume_guard = ResumeTurnsGuard {
            tracker: &self.turns,
        };
        let _ = self
            .turns
            .drain_until_turn_boundary(Duration::from_secs(stop_drain_secs))
            .await;
        let prev_child = self.child.lock().await.take();
        let had_child = prev_child.is_some();
        if let Some(child) = prev_child {
            kill_and_reap_child(child).await;
        }
        if had_child {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        drop(_resume_guard);
        let mut st = self.status.lock().await;
        st.running = false;
        st.upstream_url = None;
        st.model_name = None;
        st.has_mmproj = false;
        st.cli_args.clear();
        st.rpc_fallback_active = false;
        st.rpc_fallback_reason = None;
        st.last_event = "Engine stopped cleanly".to_string();
        let _ = self.events_tx.send(st.last_event.clone());
        Ok(st.clone())
    }

    /// Gracefully drains active generation turns, stops any running `llama-server`,
    /// validates stock `llama.cpp v1.0.0` flags, and spawns the new process.
    pub fn build_router_mode_args(
        models_dir: &str,
        models_max: u32,
        port: u16,
        context_length: u32,
    ) -> Vec<String> {
        vec![
            "--models-dir".to_string(),
            models_dir.to_string(),
            "--models-max".to_string(),
            models_max.max(1).to_string(),
            "--host".to_string(),
            "127.0.0.1".to_string(),
            "--port".to_string(),
            port.to_string(),
            "-c".to_string(),
            context_length.clamp(2048, 262144).to_string(),
            "--cont-batching".to_string(),
        ]
    }

    pub async fn hot_reload_router_mode(
        &self,
        binary: &str,
        models_dir: &str,
        models_max: u32,
        context_length: u32,
        drain_grace: Duration,
        ready_timeout: Option<Duration>,
    ) -> Result<EngineStatus, String> {
        let args = Self::build_router_mode_args(models_dir, models_max, 8080, context_length);
        self.hot_reload_llama_server(
            binary,
            args,
            format!("router:{}", models_dir),
            false,
            drain_grace,
            ready_timeout,
        )
        .await
    }

    pub async fn hot_reload_llama_server(
        &self,
        binary: &str,
        cli_args: Vec<String>,
        model_name: String,
        has_mmproj: bool,
        drain_grace: Duration,
        ready_timeout: Option<Duration>,
    ) -> Result<EngineStatus, String> {
        self.hot_reload_llama_server_with_fallback(
            binary,
            cli_args,
            model_name,
            has_mmproj,
            drain_grace,
            None,
            ready_timeout,
        )
        .await
    }

    // Cohesive supervise-and-spawn parameter set (binary + tuned CLI + model
    // identity + drain/readiness timing + fallback reason); bundling into a
    // struct would obscure the call sites in routes/engine.rs.
    #[allow(clippy::too_many_arguments)]
    pub async fn hot_reload_llama_server_with_fallback(
        &self,
        binary: &str,
        cli_args: Vec<String>,
        model_name: String,
        has_mmproj: bool,
        drain_grace: Duration,
        rpc_fallback_reason: Option<String>,
        ready_timeout: Option<Duration>,
    ) -> Result<EngineStatus, String> {
        // Cancel any sleeping exit/ready waiter before waiting on op_lock so external reloads win cleanly.
        self.generation.fetch_add(1, Ordering::AcqRel);
        let _op_guard = self.op_lock.lock().await;
        self.hot_reload_impl(
            binary,
            cli_args,
            model_name,
            has_mmproj,
            ReloadPolicy {
                drain_grace,
                allow_safe_retry: true,
                allow_master_only: rpc_fallback_reason.is_none(),
                rpc_fallback_reason,
                ready_timeout,
            },
        )
        .await
    }

    async fn hot_reload_impl(
        &self,
        binary: &str,
        cli_args: Vec<String>,
        model_name: String,
        has_mmproj: bool,
        policy: ReloadPolicy,
    ) -> Result<EngineStatus, String> {
        verify_llama_server_version(binary)?;
        validate_stock_llama_cpp_flags(&cli_args)?;
        let engine_port = extract_engine_port(&cli_args);

        // Validate/create --slot-save-path BEFORE draining turns or killing the previous child
        // so a bad path never leaves turns stuck in draining mode or takes down a live engine.
        if let Some(index) = cli_args.iter().position(|arg| arg == "--slot-save-path") {
            if let Some(path) = cli_args.get(index + 1) {
                if !path.is_empty() {
                    fs::create_dir_all(path)
                        .map_err(|e| format!("Cannot create slot save path {}: {}", path, e))?;
                }
            }
        }

        let _resume_guard = ResumeTurnsGuard {
            tracker: &self.turns,
        };
        let _ = self
            .events_tx
            .send("Draining active generation turns at turn boundary...".to_string());
        let drained = self
            .turns
            .drain_until_turn_boundary(policy.drain_grace)
            .await;
        if !drained {
            let _ = self
                .events_tx
                .send("Drain grace timeout reached — proceeding with reload".to_string());
        }

        self.generation.fetch_add(1, Ordering::AcqRel);
        // Terminate previous child process cleanly and allow remote ggml-rpc sockets to close.
        let prev_child = self.child.lock().await.take();
        let had_prev = prev_child.is_some();
        if let Some(prev) = prev_child {
            kill_and_reap_child(prev).await;
        }
        if had_prev {
            tokio::time::sleep(Duration::from_millis(100)).await;
            let release_deadline = std::time::Instant::now() + Duration::from_secs(1);
            let port_addr = std::net::SocketAddr::from(([127, 0, 0, 1], engine_port));
            while std::time::Instant::now() < release_deadline
                && std::net::TcpStream::connect_timeout(&port_addr, Duration::from_millis(50))
                    .is_ok()
            {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }

        let _ = self
            .events_tx
            .send(format!("Spawning {} {}", binary, cli_args.join(" ")));

        if let Ok(mut tail) = self.log_tail.lock() {
            tail.clear();
        }
        if let Ok(mut last) = self.last_output.lock() {
            *last = std::time::Instant::now();
        }
        let log_path = PathBuf::from(".silica-kv-cache/llama-server.log");
        if let Some(parent) = log_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let _ = fs::write(&log_path, b"");
        let mut cmd = Command::new(binary);
        cmd.args(&cli_args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        crate::hardware::apply_no_window(&mut cmd);
        let spawn_result = cmd.spawn();

        drop(_resume_guard);

        match spawn_result {
            Ok(mut child) => {
                #[cfg(target_os = "windows")]
                if let Some(ref job) = *self.job_guard {
                    let _ = job.assign_child(&child);
                }

                if let Some(stdout) = child.stdout.take() {
                    Self::capture_stream(
                        stdout,
                        self.log_tail.clone(),
                        self.last_output.clone(),
                        "[out] ",
                        Some(log_path.clone()),
                    );
                }
                if let Some(stderr) = child.stderr.take() {
                    Self::capture_stream(
                        stderr,
                        self.log_tail.clone(),
                        self.last_output.clone(),
                        "[err] ",
                        Some(log_path.clone()),
                    );
                }

                {
                    let mut bin_guard = self.last_binary.lock().await;
                    *bin_guard = Some(binary.to_string());
                }
                self.compute_fallback_armed.store(
                    policy.allow_master_only && cli_args.iter().any(|a| a == "--rpc"),
                    Ordering::Release,
                );

                let mut guard = self.child.lock().await;
                *guard = Some(child);
                drop(guard);

                let generation = self.generation.fetch_add(1, Ordering::AcqRel) + 1;
                if !nvme_mmap_prefetch_disabled(&cli_args)
                    && std::env::var("SILICA_NVME_PREFETCH").as_deref() != Ok("0")
                {
                    spawn_nvme_mmap_prefetch(&cli_args, Arc::clone(&self.generation), generation);
                }
                let mut st = self.status.lock().await;
                st.running = false;
                st.upstream_url = None;
                st.model_name = Some(model_name.clone());
                st.has_mmproj = has_mmproj;
                st.cli_args = cli_args.clone();
                st.stderr_tail.clear();
                Self::apply_reload_fallback_policy(&mut st, &policy);
                st.last_event =
                    "llama-server v1.0.0 spawned; waiting for /health readiness".to_string();
                let _ = self.events_tx.send(st.last_event.clone());
                drop(st);

                let env_ready_timeout = Duration::from_secs(
                    std::env::var("SILICA_ENGINE_READY_TIMEOUT_SECS")
                        .ok()
                        .and_then(|v| v.parse::<u64>().ok())
                        .unwrap_or(90),
                );
                // Caller-supplied ceiling (RPC worker count / link type aware) may
                // raise — never lower — the env floor.
                let ready_timeout = policy
                    .ready_timeout
                    .map(|t| t.max(env_ready_timeout))
                    .unwrap_or(env_ready_timeout);
                let ready = self
                    .wait_for_engine_ready(generation, ready_timeout, engine_port)
                    .await;

                if !ready {
                    let spawned = self.child.lock().await.take();
                    if let Some(spawned) = spawned {
                        kill_and_reap_child(spawned).await;
                    }
                    self.generation.fetch_add(1, Ordering::AcqRel);
                    let tail = self.read_log_tail();
                    let short_tail: String = tail
                        .chars()
                        .rev()
                        .take(700)
                        .collect::<Vec<_>>()
                        .into_iter()
                        .rev()
                        .collect();
                    let mut st = self.status.lock().await;
                    let prior_event = st.last_event.clone();
                    st.running = false;
                    st.upstream_url = None;
                    st.stderr_tail = tail.clone();
                    st.last_event = if prior_event.starts_with("llama-server exited")
                        || prior_event.starts_with("Engine process monitor failed")
                    {
                        prior_event
                    } else {
                        format!(
                            "llama-server failed to become ready within {}s | {}",
                            ready_timeout.as_secs(),
                            short_tail.replace('\n', " ")
                        )
                    };
                    let error_message = st.last_event.clone();
                    drop(st);

                    if Self::is_vram_oom(&tail) {
                        if let Some(retry_args) = Self::vulkan_ubatch_retry_args(&cli_args) {
                            let _ = self.events_tx.send(
                                "Vulkan compute buffer OOM - retrying with -ub 16 (preserving GPU + RPC offload)"
                                    .to_string(),
                            );
                            return Box::pin(self.hot_reload_impl(
                                binary,
                                retry_args,
                                model_name.clone(),
                                has_mmproj,
                                policy.clone(),
                            ))
                            .await
                            .map_err(|e| format!("Vulkan -ub 16 retry failed: {}", e));
                        }
                        if let Some(retry_args) = Self::cpu_only_retry_args(&cli_args) {
                            let stripped_rpc = cli_args.iter().any(|a| a == "--rpc");
                            let retry_policy = ReloadPolicy {
                                allow_master_only: if stripped_rpc {
                                    false
                                } else {
                                    policy.allow_master_only
                                },
                                rpc_fallback_reason: if stripped_rpc {
                                    Some(format!(
                                        "GPU VRAM exhausted with --rpc; fell back to CPU-only without RPC | {}",
                                        short_tail.replace('\n', " ")
                                    ))
                                } else {
                                    policy.rpc_fallback_reason.clone()
                                },
                                ..policy.clone()
                            };
                            let _ = self.events_tx.send(
                                "GPU VRAM exhausted - retrying with CPU-only inference".to_string(),
                            );
                            return Box::pin(self.hot_reload_impl(
                                binary,
                                retry_args,
                                model_name.clone(),
                                has_mmproj,
                                retry_policy,
                            ))
                            .await
                            .map_err(|e| {
                                format!("GPU offload hit VRAM OOM; CPU-only retry failed: {}", e)
                            });
                        }
                    }
                    // Distributed load failure (worker unreachable, crashed, or RPC protocol
                    // version mismatch): drop `--rpc` and retry master-only so the engine
                    // still comes up. Bounded: master-only itself may still try safe profile.
                    if policy.allow_master_only && Self::is_rpc_failure(&tail) {
                        if let Some(retry_args) = Self::master_only_args(&cli_args) {
                            let rpc_reason = format!(
                                "RPC worker load failed; fell back to master-only | {}",
                                short_tail.replace('\n', " ")
                            );
                            let _ = self.events_tx.send(
                                "Distributed load failed (RPC worker) - retrying master-only without --rpc"
                                    .to_string(),
                            );
                            return Box::pin(self.hot_reload_impl(
                                binary,
                                retry_args,
                                model_name.clone(),
                                has_mmproj,
                                ReloadPolicy {
                                    drain_grace: policy.drain_grace,
                                    allow_safe_retry: true,
                                    allow_master_only: false,
                                    rpc_fallback_reason: Some(rpc_reason),
                                    ready_timeout: policy.ready_timeout,
                                },
                            ))
                            .await
                            .map_err(|e| {
                                format!(
                                    "RPC worker load failed; master-only fallback also failed: {}",
                                    e
                                )
                            });
                        }
                    }
                    // Load stall/timeout (not OOM or fatal model incompatibility): fall back
                    // once to a conservative profile so auto-tuned flags cannot leave the
                    // engine permanently offline.
                    if policy.allow_safe_retry && !Self::is_fatal_model_error(&tail) {
                        if let Some(retry_args) = Self::safe_retry_args(&cli_args) {
                            let _ = self.events_tx.send(
                                "Engine failed to become ready - retrying with safe profile (mmap, f16 KV, -nkvo, ctx<=8192)"
                                    .to_string(),
                            );
                            return Box::pin(self.hot_reload_impl(
                                binary,
                                retry_args,
                                model_name.clone(),
                                has_mmproj,
                                ReloadPolicy {
                                    drain_grace: policy.drain_grace,
                                    allow_safe_retry: false,
                                    allow_master_only: policy.allow_master_only,
                                    rpc_fallback_reason: policy.rpc_fallback_reason.clone(),
                                    ready_timeout: policy.ready_timeout,
                                },
                            ))
                            .await
                            .map_err(|e| format!("Safe-profile retry failed: {}", e));
                        }
                    }
                    let _ = self.events_tx.send(error_message.clone());
                    return Err(error_message);
                }

                let upstream_url = format!("http://127.0.0.1:{}", engine_port);
                let tail = self.read_log_tail();
                let mut st = self.status.lock().await;
                st.running = true;
                st.upstream_url = Some(upstream_url.clone());
                st.stderr_tail = tail;
                Self::apply_reload_fallback_policy(&mut st, &policy);
                st.last_event = if st.rpc_fallback_active {
                    format!(
                        "llama-server v1.0.0 ready on {} (master-only RPC fallback)",
                        upstream_url
                    )
                } else {
                    format!("llama-server v1.0.0 ready on {}", upstream_url)
                };
                let _ = self.events_tx.send(st.last_event.clone());
                let snapshot = st.clone();
                drop(st);
                if let Ok(slot_file) = std::env::var("SILICA_WARM_PREFIX_SLOT") {
                    if !slot_file.trim().is_empty()
                        && !cli_args
                            .windows(2)
                            .any(|w| w[0] == "--cache-ram" && w[1] == "0")
                    {
                        if let Some(ref upstream) = snapshot.upstream_url {
                            let url_clone = upstream.clone();
                            tokio::spawn(async move {
                                let client = reqwest::Client::new();
                                let _ =
                                    warm_prefix_slot_cache(&url_clone, &client, &slot_file).await;
                            });
                        }
                    }
                }
                self.spawn_exit_monitor(generation);
                Ok(snapshot)
            }
            Err(e) => {
                let mut st = self.status.lock().await;
                st.running = false;
                st.upstream_url = None;
                st.cli_args = cli_args;
                st.last_event = format!("Failed to spawn {}: {}", binary, e);
                let _ = self.events_tx.send(st.last_event.clone());
                Err(st.last_event.clone())
            }
        }
    }

    fn apply_reload_fallback_policy(st: &mut EngineStatus, policy: &ReloadPolicy) {
        st.rpc_fallback_active = policy.rpc_fallback_reason.is_some();
        st.rpc_fallback_reason = policy.rpc_fallback_reason.clone();
    }
}

#[derive(Clone)]
struct ReloadPolicy {
    drain_grace: Duration,
    allow_safe_retry: bool,
    allow_master_only: bool,
    rpc_fallback_reason: Option<String>,
    /// Caller-supplied engine readiness ceiling (e.g. scaled by RPC worker count
    /// and link type). Never shortens the `SILICA_ENGINE_READY_TIMEOUT_SECS`
    /// floor; it only raises it for large distributed topologies.
    ready_timeout: Option<Duration>,
}

/// Minimum patched `llama.cpp` sequential build (`v1.1.1` = b12977, fixing CVE-2026-137567 & CVE-2026-137057).
pub const MIN_LLAMA_CPP_BUILD: u64 = 12977;

pub fn parse_llama_server_build_number(version_output: &str) -> Option<u64> {
    let lower = version_output.to_ascii_lowercase();
    for marker in ["(build ", "build ", ": b", " b"] {
        if let Some(pos) = lower.find(marker) {
            let rest = &lower[pos + marker.len()..];
            let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(num) = digits.parse::<u64>() {
                if num > 0 {
                    return Some(num);
                }
            }
        }
    }
    None
}

pub fn is_allowed_llama_binary(binary: &str) -> bool {
    if std::env::var("SILICA_ALLOW_CUSTOM_LLAMA_BIN").as_deref() == Ok("1") {
        return true;
    }
    let candidate = std::path::Path::new(binary);
    let candidate_canon = std::fs::canonicalize(candidate).ok();
    let allowed = [
        std::env::var("SILICA_LLAMA_SERVER_BINARY").ok(),
        Some(crate::hardware::resolve_llama_server_binary(None, None)),
    ];
    for entry in allowed.into_iter().flatten() {
        let trimmed = entry.trim();
        if trimmed.is_empty() {
            continue;
        }
        if binary == trimmed {
            return true;
        }
        if let (Some(c), Ok(a)) = (&candidate_canon, std::fs::canonicalize(trimmed)) {
            if c == &a {
                return true;
            }
        }
    }
    false
}

pub fn verify_llama_server_version(binary: &str) -> Result<(), String> {
    if !is_allowed_llama_binary(binary) {
        return Err(format!(
            "Refusing untrusted llama-server binary path '{}' (set SILICA_ALLOW_CUSTOM_LLAMA_BIN=1 to override)",
            binary
        ));
    }
    if std::env::var("SILICA_ALLOW_UNVERIFIED_LLAMA").as_deref() == Ok("1") {
        return Ok(());
    }
    let mut cmd = Command::new(binary);
    cmd.arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    crate::hardware::apply_no_window(&mut cmd);
    let child = cmd
        .spawn()
        .map_err(|e| format!("Failed to invoke {} --version: {}", binary, e))?;
    let out = crate::hardware::wait_with_timeout(child, Duration::from_secs(5))
        .ok_or_else(|| format!("Timed out invoking {} --version", binary))?;
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let build = parse_llama_server_build_number(&combined).ok_or_else(|| {
        format!(
            "Could not parse llama-server build number from `--version` output (set SILICA_ALLOW_UNVERIFIED_LLAMA=1 to override): {}",
            combined.trim()
        )
    })?;
    if build < MIN_LLAMA_CPP_BUILD {
        return Err(format!(
            "Refusing vulnerable llama-server build {} (< {} / v1.1.1); upgrade llama.cpp to v1.1.1+ or set SILICA_ALLOW_UNVERIFIED_LLAMA=1.",
            build, MIN_LLAMA_CPP_BUILD
        ));
    }
    Ok(())
}

/// Computes strict <= 40% available-RAM NVMe page-cache prefetch cap in bytes.
pub fn nvme_prefetch_budget_bytes(available_ram_mb: f64) -> u64 {
    if !available_ram_mb.is_finite() || available_ram_mb < 512.0 {
        return 0;
    }
    let cap_mb = (available_ram_mb * 0.40).min(12_288.0);
    (cap_mb as u64) * 1024 * 1024
}

fn nvme_mmap_prefetch_disabled(cli_args: &[String]) -> bool {
    cli_args.iter().any(|arg| arg == "--no-mmap")
        || cli_args
            .windows(2)
            .any(|args| args[0] == "-lm" && args[1] == "none")
}

fn nvme_prefetch_files(model_path: &std::path::Path) -> Vec<PathBuf> {
    let mut files = crate::gguf::collect_split_gguf_paths(model_path);
    if let Some((engram_path, _)) = crate::gguf::find_companion_engram(model_path) {
        if !files.contains(&engram_path) {
            files.push(engram_path);
        }
    }
    files
}

fn nvme_prefetch_target_len(file_len: u64, file_index: usize, remaining: u64) -> u64 {
    if file_index == 0 {
        (file_len / 4).max(64 * 1024 * 1024).min(file_len)
    } else {
        file_len
    }
    .min(remaining)
}

fn spawn_nvme_mmap_prefetch(cli_args: &[String], generation: Arc<AtomicU64>, my_gen: u64) {
    let Some(m_idx) = cli_args.iter().position(|a| a == "-m" || a == "--model") else {
        return;
    };
    let Some(model_path_str) = cli_args.get(m_idx + 1).cloned() else {
        return;
    };
    std::thread::spawn(move || {
        use std::io::Read;
        let avail_ram_mb = crate::hardware::query_available_ram_mb();
        let budget = nvme_prefetch_budget_bytes(avail_ram_mb);
        if budget < 64 * 1024 * 1024 {
            return;
        }
        let files_to_warm = nvme_prefetch_files(std::path::Path::new(&model_path_str));
        let file_count = files_to_warm.len();
        let started = std::time::Instant::now();
        let mut bytes_warmed = 0u64;
        let mut remaining = budget;
        let mut chunk_buf = vec![0u8; 1024 * 1024];
        for (idx, path) in files_to_warm.into_iter().enumerate() {
            if remaining == 0 || generation.load(Ordering::Acquire) != my_gen {
                break;
            }
            let Ok(mut file) = fs::File::open(&path) else {
                continue;
            };
            let file_len = file.metadata().map(|m| m.len()).unwrap_or(0);
            let target_len = nvme_prefetch_target_len(file_len, idx, remaining);
            let mut read_total = 0u64;
            let mut iter = 0u64;
            while read_total < target_len && generation.load(Ordering::Acquire) == my_gen {
                let to_read = ((target_len - read_total) as usize).min(chunk_buf.len());
                match file.read(&mut chunk_buf[..to_read]) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        read_total += n as u64;
                        bytes_warmed += n as u64;
                        remaining = remaining.saturating_sub(n as u64);
                    }
                }
                iter += 1;
                if iter.is_multiple_of(16) {
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        }
        tracing::debug!(
            file_count,
            budget_bytes = budget,
            bytes_warmed,
            elapsed_ms = started.elapsed().as_millis(),
            "NVMe mmap prefetch finished"
        );
    });
}

/// Optional `/slots/0?action=save` prefix cache warmup helper for repeated agentic turns.
pub async fn warm_prefix_slot_cache(
    upstream_url: &str,
    client: &reqwest::Client,
    slot_filename: &str,
) -> Result<bool, String> {
    if slot_filename.trim().is_empty() {
        return Ok(false);
    }
    let endpoint = format!("{}/slots/0?action=save", upstream_url.trim_end_matches('/'));
    let resp = client
        .post(&endpoint)
        .timeout(Duration::from_secs(10))
        .json(&serde_json::json!({ "filename": slot_filename }))
        .send()
        .await
        .map_err(|e| format!("slot save request failed: {}", e))?;
    Ok(resp.status().is_success())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn turn_boundary_drain_waits_for_inflight_turn() {
        let tracker = Arc::new(ActiveTurnTracker::new());
        let guard = tracker.try_acquire().expect("should acquire turn");
        assert_eq!(tracker.active_turns(), 1);

        let t2 = tracker.clone();
        let drain_task = tokio::spawn(async move {
            t2.drain_until_turn_boundary(Duration::from_millis(500))
                .await
        });

        tokio::time::sleep(Duration::from_millis(40)).await;
        // New turns blocked while draining
        assert!(tracker.try_acquire().is_none());
        // Release turn at turn boundary
        drop(guard);

        let drained = drain_task.await.unwrap();
        assert!(drained);
        assert_eq!(tracker.active_turns(), 0);
        tracker.resume_accepting();
        assert!(tracker.try_acquire().is_some());
    }

    #[tokio::test]
    async fn drain_releases_promptly_when_turn_ends_during_wait() {
        let tracker = Arc::new(ActiveTurnTracker::new());
        let guard = tracker.try_acquire().expect("should acquire turn");
        let t2 = tracker.clone();
        let started = std::time::Instant::now();
        let drain_task =
            tokio::spawn(async move { t2.drain_until_turn_boundary(Duration::from_secs(5)).await });
        tokio::time::sleep(Duration::from_millis(20)).await;
        drop(guard);
        assert!(drain_task.await.unwrap());
        assert!(started.elapsed() < Duration::from_millis(500));
    }

    #[tokio::test]
    async fn stop_clears_stale_engine_status() {
        let supervisor = EngineSupervisor::new();
        supervisor
            .set_external_upstream(
                Some("http://127.0.0.1:8080".to_string()),
                Some("test".to_string()),
            )
            .await;
        assert!(supervisor.status().await.running);
        supervisor.stop().await.expect("stop should succeed");
        let status = supervisor.status().await;
        assert!(!status.running);
        assert!(status.upstream_url.is_none());
        assert!(status.model_name.is_none());
        assert!(!status.rpc_fallback_active);
        assert!(status.rpc_fallback_reason.is_none());
    }

    fn owned(args: &[&str]) -> Vec<String> {
        args.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn safe_retry_restores_conservative_flags() {
        let args = owned(&[
            "-m",
            "x.gguf",
            "-c",
            "16384",
            "-ctk",
            "q8_0",
            "-ctv",
            "q8_0",
            "-ngl",
            "16",
            "--kv-unified",
            "-lm",
            "none",
        ]);
        let out = EngineSupervisor::safe_retry_args(&args).expect("should change flags");
        assert!(!out.iter().any(|a| a == "-lm"));
        assert!(out.iter().any(|a| a == "-nkvo"));
        let c_pos = out.iter().position(|a| a == "-c").unwrap();
        assert_eq!(out[c_pos + 1], "8192");
        let ctk_pos = out.iter().position(|a| a == "-ctk").unwrap();
        assert_eq!(out[ctk_pos + 1], "f16");
        assert!(validate_stock_llama_cpp_flags(&out).is_ok());
    }

    #[test]
    fn safe_retry_is_noop_when_already_conservative() {
        let args = owned(&[
            "-c",
            "4096",
            "-ctk",
            "f16",
            "-ctv",
            "f16",
            "--kv-unified",
            "-nkvo",
        ]);
        assert!(EngineSupervisor::safe_retry_args(&args).is_none());
    }

    #[test]
    fn safe_retry_keeps_mmap_and_strips_strata_cache_and_spec() {
        let args = owned(&[
            "-c",
            "8192",
            "-ctk",
            "f16",
            "-ctv",
            "f16",
            "--kv-unified",
            "-nkvo",
            "-lm",
            "mmap",
            "-lzm",
            "on",
            "-ncmoe",
            "4",
            "--moe-cache-mib",
            "512",
            "--spec-type",
            "ngram-simple",
            "--spec-draft-n-max",
            "3",
            "--spec-ngram-simple-size-m",
            "8",
            "--spec-ngram-mod-n-max",
            "64",
        ]);
        let out = EngineSupervisor::safe_retry_args(&args).expect("should strip cache/spec");
        assert!(out.windows(2).any(|w| w[0] == "-lm" && w[1] == "mmap"));
        assert!(out.windows(2).any(|w| w[0] == "-lzm" && w[1] == "on"));
        assert!(!out.iter().any(|a| a == "-ncmoe"));
        assert!(!out.iter().any(|a| a == "--moe-cache-mib"));
        assert!(!out.iter().any(|a| a == "--spec-type"));
        assert!(!out.iter().any(|a| a == "--spec-ngram-simple-size-m"));
        assert!(!out.iter().any(|a| a == "--spec-ngram-mod-n-max"));
        assert!(validate_stock_llama_cpp_flags(&out).is_ok());
    }

    #[test]
    fn safe_retry_preserves_lora_adapters_while_stripping_speculation() {
        let args = owned(&[
            "--lora",
            r"C:\models\adapter.gguf",
            "--lora-scaled",
            "models/scaled.gguf:0.5",
            "--spec-type",
            "draft-dflash,ngram-mod",
            "--model-draft",
            "dflash.gguf",
        ]);
        let out = EngineSupervisor::safe_retry_args(&args).expect("should strip speculative flags");
        assert!(out
            .windows(2)
            .any(|w| w[0] == "--lora" && w[1] == r"C:\models\adapter.gguf"));
        assert!(out
            .windows(2)
            .any(|w| w[0] == "--lora-scaled" && w[1] == "models/scaled.gguf:0.5"));
        assert!(!out
            .iter()
            .any(|a| a == "--spec-type" || a == "--model-draft"));
        assert!(validate_stock_llama_cpp_flags(&out).is_ok());
    }

    #[test]
    fn master_only_args_strips_rpc_and_tensor_split() {
        let args = owned(&[
            "-m",
            "x.gguf",
            "-c",
            "8192",
            "-nkvo",
            "--rpc",
            "127.0.0.1:51055,127.0.0.1:51056",
            "--tensor-split",
            "70.0,10.0,20.0",
        ]);
        let out = EngineSupervisor::master_only_args(&args).expect("should strip rpc");
        assert!(!out.iter().any(|a| a == "--rpc"));
        assert!(!out.iter().any(|a| a == "--tensor-split"));
        assert!(!out.iter().any(|a| a.contains("51055")));
        assert!(out.iter().any(|a| a == "-nkvo"));
    }

    #[test]
    fn master_only_args_is_noop_without_rpc() {
        let args = owned(&["-m", "x.gguf", "-c", "4096"]);
        assert!(EngineSupervisor::master_only_args(&args).is_none());
    }

    #[test]
    fn verifies_llama_server_build_number_parsing() {
        assert_eq!(
            parse_llama_server_build_number("version: 1.1.1-dev (build 13159, commit fad91a8ee)"),
            Some(13159)
        );
        assert_eq!(
            parse_llama_server_build_number("version: 12977 (abc123)"),
            None
        );
        assert_eq!(
            parse_llama_server_build_number("version: b12977 (abc123)"),
            Some(12977)
        );
    }

    #[test]
    fn detects_rpc_failures() {
        assert!(EngineSupervisor::is_rpc_failure(
            "ggml-rpc.cpp:696: Remote RPC server crashed or returned malformed response"
        ));
        assert!(EngineSupervisor::is_rpc_failure(
            "ggml-rpc recv returned 0 (peer closed?)"
        ));
        assert!(EngineSupervisor::is_rpc_failure(
            "error while handling argument \"-dev\": invalid device: RPC0"
        ));
        assert!(!EngineSupervisor::is_rpc_failure("loading model tensors"));
    }

    #[test]
    fn cpu_only_retry_args_strips_rpc_and_sets_dev_none() {
        let args = owned(&[
            "-m",
            "x.gguf",
            "-ngl",
            "8",
            "--rpc",
            "127.0.0.1:51055",
            "--tensor-split",
            "85.0,15.0",
        ]);
        let out = EngineSupervisor::cpu_only_retry_args(&args).expect("should build retry");
        assert!(out.windows(2).any(|w| w[0] == "-ngl" && w[1] == "0"));
        assert!(out.windows(2).any(|w| w[0] == "-dev" && w[1] == "none"));
        assert!(!out.iter().any(|a| a == "--rpc" || a == "--tensor-split"));
    }

    #[test]
    fn detects_fatal_model_errors() {
        assert!(EngineSupervisor::is_fatal_model_error(
            "llama_model_load: error loading model: unknown model architecture: 'inkling2_loop'"
        ));
        assert!(!EngineSupervisor::is_fatal_model_error(
            "ggml-rpc recv returned 0"
        ));
        assert!(!EngineSupervisor::is_fatal_model_error(
            "error while handling argument \"-dev\": invalid device: RPC0"
        ));
    }

    #[test]
    fn detects_vram_oom_across_vulkan_and_legacy_cuda() {
        assert!(EngineSupervisor::is_vram_oom(
            "ggml_vulkan: ErrorOutOfDeviceMemory"
        ));
        assert!(EngineSupervisor::is_vram_oom(
            "CUDA error: out of memory at ggml-cuda.cu"
        ));
        assert!(EngineSupervisor::is_vram_oom("cudaMalloc failed"));
        assert!(EngineSupervisor::is_vram_oom(
            "failed to initialize the context: failed to allocate compute pp buffers"
        ));
        assert!(!EngineSupervisor::is_vram_oom("model loaded successfully"));
    }

    #[test]
    fn nvme_prefetch_budget_caps_at_40pct_and_ignores_tight_ram() {
        assert_eq!(nvme_prefetch_budget_bytes(384.0), 0);
        let budget_10g = nvme_prefetch_budget_bytes(10_240.0);
        assert_eq!(budget_10g, 4096 * 1024 * 1024);
        assert_eq!(
            nvme_prefetch_budget_bytes(100_000.0),
            12 * 1024 * 1024 * 1024
        );
    }

    #[test]
    fn nvme_prefetch_respects_no_mmap_and_shares_budget_across_files() {
        assert!(nvme_mmap_prefetch_disabled(&owned(&["-lm", "none"])));
        assert!(nvme_mmap_prefetch_disabled(&owned(&["--no-mmap"])));
        assert!(!nvme_mmap_prefetch_disabled(&owned(&["-lm", "mmap"])));

        let mib = 1024 * 1024;
        let budget = 1_000 * mib;
        let first = nvme_prefetch_target_len(400 * mib, 0, budget);
        let second = nvme_prefetch_target_len(400 * mib, 1, budget - first);
        let engram = nvme_prefetch_target_len(200 * mib, 2, budget - first - second);
        assert_eq!((first, second, engram), (100 * mib, 400 * mib, 200 * mib));
        assert!(first + second + engram <= budget);
        assert_eq!(nvme_prefetch_target_len(400 * mib, 1, 0), 0);
    }

    #[test]
    fn nvme_prefetch_files_include_all_shards_and_only_the_companion_engram() {
        let base = std::env::temp_dir().join(format!(
            "silica-prefetch-files-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let engram_dir = base.join("engram");
        std::fs::create_dir_all(&engram_dir).unwrap();
        let shard1 = base.join("Model-00001-of-00002.gguf");
        let shard2 = base.join("Model-00002-of-00002.gguf");
        let engram = engram_dir.join("model-engram.gguf");
        let unrelated = engram_dir.join("unrelated.gguf");
        for file in [&shard1, &shard2, &engram, &unrelated] {
            std::fs::write(file, b"test").unwrap();
        }

        let files = nvme_prefetch_files(&shard1);
        assert_eq!(files, vec![shard1, shard2, engram]);
        assert!(!files.contains(&unrelated));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn vulkan_ubatch_retry_args_caps_large_ubatch_preserving_rpc() {
        let args = owned(&[
            "-m",
            "x.gguf",
            "-ub",
            "256",
            "--rpc",
            "127.0.0.1:51055",
            "-dev",
            "Vulkan0,RPC0",
            "--tensor-split",
            "60.0,40.0",
        ]);
        let retried = EngineSupervisor::vulkan_ubatch_retry_args(&args)
            .expect("should clamp -ub > 16 on Vulkan OOM");
        assert!(retried.windows(2).any(|w| w[0] == "-ub" && w[1] == "16"));
        assert!(retried
            .windows(2)
            .any(|w| w[0] == "--rpc" && w[1] == "127.0.0.1:51055"));
        assert!(retried
            .windows(2)
            .any(|w| w[0] == "-dev" && w[1] == "Vulkan0,RPC0"));
        assert!(EngineSupervisor::vulkan_ubatch_retry_args(&retried).is_none());
    }

    #[test]
    fn master_only_args_scales_ngl_for_local_gpu_when_stripping_rpc() {
        let args = owned(&[
            "-m",
            "x.gguf",
            "--rpc",
            "127.0.0.1:51055",
            "-dev",
            "Vulkan1,RPC0",
            "-sm",
            "layer",
            "--tensor-split",
            "41.9,58.1",
            "-ngl",
            "31",
        ]);
        let out = EngineSupervisor::master_only_args(&args).expect("should strip rpc");
        assert!(!out.iter().any(|a| a == "--rpc" || a == "--tensor-split"));
        assert!(out.windows(2).any(|w| w[0] == "-dev" && w[1] == "Vulkan1"));
        assert!(out.windows(2).any(|w| w[0] == "-ngl" && w[1] == "13"));
    }

    #[test]
    fn master_only_args_scales_ngl_even_when_ngl_precedes_tensor_split() {
        let args = owned(&[
            "-m",
            "x.gguf",
            "-ngl",
            "31",
            "--rpc",
            "127.0.0.1:51055",
            "-dev",
            "Vulkan1,RPC0",
            "--tensor-split",
            "41.9,58.1",
        ]);
        let out = EngineSupervisor::master_only_args(&args).expect("should strip rpc");
        assert!(out.windows(2).any(|w| w[0] == "-dev" && w[1] == "Vulkan1"));
        assert!(out.windows(2).any(|w| w[0] == "-ngl" && w[1] == "13"));
    }

    #[test]
    fn master_only_args_handles_rpc_only_without_division_by_zero() {
        let args = owned(&[
            "-m",
            "x.gguf",
            "-ngl",
            "18",
            "--rpc",
            "127.0.0.1:51055",
            "-dev",
            "RPC0",
            "--tensor-split",
            "100.0",
        ]);
        let out = EngineSupervisor::master_only_args(&args).expect("should strip rpc");
        assert!(!out.iter().any(|a| a == "--rpc" || a == "--tensor-split"));
        assert!(out.windows(2).any(|w| w[0] == "-dev" && w[1] == "none"));
        assert!(out.windows(2).any(|w| w[0] == "-ngl" && w[1] == "0"));
    }

    #[tokio::test]
    async fn fallback_state_clears_on_stop_external_upstream_and_fresh_reload_policy() {
        let supervisor = EngineSupervisor::new();
        let fallback_policy = ReloadPolicy {
            drain_grace: Duration::from_secs(1),
            allow_safe_retry: true,
            allow_master_only: false,
            rpc_fallback_reason: Some("RPC0 peer closed".to_string()),
            ready_timeout: None,
        };
        {
            let mut st = supervisor.status.lock().await;
            EngineSupervisor::apply_reload_fallback_policy(&mut st, &fallback_policy);
        }
        let active = supervisor.status().await;
        assert!(active.rpc_fallback_active);
        assert_eq!(
            active.rpc_fallback_reason.as_deref(),
            Some("RPC0 peer closed")
        );

        let fresh_policy = ReloadPolicy {
            drain_grace: Duration::from_secs(1),
            allow_safe_retry: true,
            allow_master_only: true,
            rpc_fallback_reason: None,
            ready_timeout: None,
        };
        {
            let mut st = supervisor.status.lock().await;
            EngineSupervisor::apply_reload_fallback_policy(&mut st, &fresh_policy);
        }
        let cleared = supervisor.status().await;
        assert!(!cleared.rpc_fallback_active);
        assert!(cleared.rpc_fallback_reason.is_none());

        {
            let mut st = supervisor.status.lock().await;
            EngineSupervisor::apply_reload_fallback_policy(&mut st, &fallback_policy);
        }
        supervisor
            .set_external_upstream(
                Some("http://127.0.0.1:8080".to_string()),
                Some("ext-model".to_string()),
            )
            .await;
        let ext = supervisor.status().await;
        assert!(ext.running);
        assert!(!ext.rpc_fallback_active);
        assert!(ext.rpc_fallback_reason.is_none());

        {
            let mut st = supervisor.status.lock().await;
            EngineSupervisor::apply_reload_fallback_policy(&mut st, &fallback_policy);
        }
        supervisor.stop().await.expect("stop should succeed");
        let stopped = supervisor.status().await;
        assert!(!stopped.running);
        assert!(!stopped.rpc_fallback_active);
        assert!(stopped.rpc_fallback_reason.is_none());
    }
}
