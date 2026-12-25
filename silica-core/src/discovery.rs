//! Live-only node discovery & verified worker registry:
//! - UDP `:50050` Master responder (`CLUSTERD_DISCOVER` -> `CLUSTERD_MASTER:port=3000`)
//! - Multi-device ADB `-s <serial>` reverse/forward orchestration
//! - Strict Live-Only invariant: workers appear ONLINE only after verified TCP + 32-byte
//!   GGUF/RPC v11 HMAC-SHA256 handshake AND an active heartbeat (< 75s TTL, < 25s active).

use crate::planner::{LinkTransport, LiveNodeInput, NodeOs, WorkerLoadState};
use crate::protocol::{
    is_default_cluster_secret, is_handshake_debug_enabled, probe_worker_bandwidth,
    probe_worker_handshake, probe_worker_link_quality, DEFAULT_CLUSTER_SECRET,
};
use crate::protocol::{GgufHandshakeFrame, LinkQuality, WorkerHandshakeStatus};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::RwLock;

pub const DISCOVERY_UDP_PORT: u16 = 50050;
pub const WORKER_TTL_SECS: u64 = 75;
pub const WORKER_RECONNECTING_SECS: u64 = 25;
pub const BANDWIDTH_PROBE_INTERVAL_SECS: u64 = 300;

/// Master advertises protocol version 11 via beacon and probes v11 only.
/// Workers registering with an incompatible protocol version are rejected.
pub const SUPPORTED_WORKER_PROTOCOL_VERSION: u32 = 11;

/// True for loopback, RFC1918 private, CGNAT (100.64/10), and link-local
/// addresses that the master is willing to probe during worker registration.
pub fn is_probe_safe_worker_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || (o[0] == 100 && (o[1] & 0xc0) == 64)
        }
        IpAddr::V6(v6) => {
            let segs = v6.segments();
            v6.is_loopback() || (segs[0] & 0xfe00) == 0xfc00 || (segs[0] & 0xffc0) == 0xfe80
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AdbTunnelMapping {
    pub serial: String,
    pub control_port: u16,
    pub rpc_port: u16,
}

fn adb_port_triple(control_port: u16) -> Option<(u16, u16, u16)> {
    let ggml_port = control_port.checked_add(1000)?;
    let http_port = control_port.checked_add(2000)?;
    Some((control_port, ggml_port, http_port))
}

#[cfg(test)]
fn adb_tunnel_ports(base_port: u16, index: usize) -> (u16, u16) {
    let control_port = base_port.saturating_add(index as u16);
    (control_port, control_port.saturating_add(1000))
}

/// The Android app serves its HTTP worker-control API (`/worker/prepare`, `/worker/load`, ...)
/// on `rpcPort + 2000`. The USB tunnel must forward that third port or distributed reloads
/// fail with "prepare unreachable" and silently fall back to master-only inference.
#[cfg(test)]
fn adb_http_control_port(control_port: u16) -> u16 {
    control_port.saturating_add(2000)
}

fn sanitize_f64(value: f64, min: f64, max: f64, default: f64) -> f64 {
    if value.is_finite() {
        value.clamp(min, max)
    } else {
        default
    }
}

fn is_verification_rejection(err: &str) -> bool {
    let upper = err.to_ascii_uppercase();
    upper.contains("REJECTED_")
        || upper.contains("INVALID OR REPLAYED")
        || upper.contains("MAC")
        || upper.contains("NONCE")
        || upper.contains("VERSION")
        || upper.contains("BAD MAGIC")
        || upper.contains("BAD STATUS")
}

fn compute_native_rpc_ready(
    req: &WorkerRegisterRequest,
    browser_worker: bool,
    os: NodeOs,
) -> (bool, Option<u16>) {
    let opcode_ready = req.ggml_rpc_opcode_ready.unwrap_or_else(|| {
        req.native_rpc_ready
            .unwrap_or(!browser_worker && os != NodeOs::Android)
    });
    let ggml_port = req.ggml_rpc_port.filter(|port| *port > 0);
    // An Android node may only be advertised as native-RPC-ready when it also
    // reports the ggml RPC port. Otherwise the planner would fall back to the
    // control port and hand llama-server an endpoint that cannot serve tensors.
    let native_rpc_ready = if os == NodeOs::Android {
        opcode_ready && req.ggml_rpc_opcode_ready.unwrap_or(false) && ggml_port.is_some()
    } else if browser_worker {
        opcode_ready && req.ggml_rpc_opcode_ready.unwrap_or(false)
    } else {
        opcode_ready
    };
    (native_rpc_ready, ggml_port)
}

fn is_loopback(ip: &str) -> bool {
    ip.parse::<IpAddr>()
        .map(|addr| addr.is_loopback())
        .unwrap_or(false)
}

/// Rejects trusting a non-loopback worker while the cluster still uses the public default
/// HMAC secret. Loopback (`adb reverse`) development stays allowed.
fn enforce_non_loopback_secret_policy(addr: SocketAddr, secret: &str) -> Result<(), String> {
    if addr.ip().is_loopback() || !is_default_cluster_secret(secret) {
        return Ok(());
    }
    Err(format!(
        "Refusing to register non-loopback worker {} while CLUSTER_SECRET is empty or the default; set a strong CLUSTER_SECRET.",
        addr
    ))
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WorkerRegisterRequest {
    #[serde(alias = "workerId")]
    pub id: String,
    pub label: String,
    #[serde(alias = "osType")]
    pub os_type: String,
    pub ip: String,
    #[serde(alias = "rpcPort")]
    pub rpc_port: Option<u16>,
    #[serde(alias = "linkType")]
    pub link_type: String,
    #[serde(alias = "totalRamMb", default)]
    pub total_ram_mb: f64,
    #[serde(alias = "availableRamMb", default)]
    pub available_ram_mb: f64,
    #[serde(alias = "vramTotalMb")]
    pub vram_total_mb: Option<f64>,
    #[serde(alias = "vramFreeMb")]
    pub vram_free_mb: Option<f64>,
    #[serde(alias = "bigCores")]
    pub big_cores: Option<u32>,
    #[serde(alias = "memBwGbps")]
    pub mem_bw_gbps: Option<f64>,
    #[serde(alias = "tempC")]
    pub temp_c: Option<f64>,
    #[serde(alias = "thermalHeadroom")]
    pub thermal_headroom: Option<f64>,
    #[serde(alias = "cpuUsagePct", default)]
    pub cpu_usage_pct: Option<f64>,
    #[serde(alias = "gpuUsagePct", default)]
    pub gpu_usage_pct: Option<f64>,
    #[serde(alias = "computeTflops", default)]
    pub compute_tflops: Option<f64>,
    #[serde(alias = "storageTotalMb", default)]
    pub storage_total_mb: Option<f64>,
    #[serde(alias = "storageFreeMb", default)]
    pub storage_free_mb: Option<f64>,
    #[serde(alias = "diskReadSeqMbps", default)]
    pub disk_read_seq_mbps: Option<f64>,
    #[serde(alias = "diskReadRndMbps", default)]
    pub disk_read_rnd_mbps: Option<f64>,
    #[serde(alias = "linkBandwidthMbps", default)]
    pub link_bandwidth_mbps: Option<f64>,
    #[serde(alias = "pktLossPct", default)]
    pub pkt_loss_pct: Option<f64>,
    #[serde(alias = "workerKind", default)]
    pub worker_kind: Option<String>,
    #[serde(alias = "rttMs", default)]
    pub rtt_ms: Option<f64>,
    #[serde(alias = "safeCapMb", default)]
    pub safe_cap_mb: Option<f64>,
    #[serde(alias = "nativeRpcReady", default)]
    pub native_rpc_ready: Option<bool>,
    #[serde(alias = "ggmlRpcOpcodeReady", default)]
    pub ggml_rpc_opcode_ready: Option<bool>,
    #[serde(alias = "ggmlRpcPort", default)]
    pub ggml_rpc_port: Option<u16>,
    #[serde(alias = "calibrationScore", default)]
    pub calibration_score: Option<u32>,
    #[serde(alias = "backendType", default)]
    pub backend_type: Option<String>,
    #[serde(alias = "swapTotalMb", default)]
    pub swap_total_mb: Option<f64>,
    #[serde(alias = "swapFreeMb", default)]
    pub swap_free_mb: Option<f64>,
    #[serde(alias = "ramBoostBonusMb", default)]
    pub ram_boost_bonus_mb: Option<f64>,
    #[serde(alias = "ramBoostEnabled", default)]
    pub ram_boost_enabled: Option<bool>,
    #[serde(alias = "ramBoostTier", default)]
    pub ram_boost_tier: Option<String>,
    #[serde(alias = "secondaryCpuRpcPort", default)]
    pub secondary_cpu_rpc_port: Option<u16>,
    #[serde(alias = "secondaryCpuSafeCapMb", default)]
    pub secondary_cpu_safe_cap_mb: Option<f64>,
    #[serde(alias = "controlPort", default)]
    pub control_port: Option<u16>,
    #[serde(alias = "loadState", default)]
    pub load_state: Option<WorkerLoadState>,
    /// Android physical-RAM ceiling percent chosen on the device; clamped to 25..=50 here.
    #[serde(alias = "safeRamPercentOverride", default)]
    pub safe_ram_percent_override: Option<u32>,
    #[serde(alias = "workerVmSwapMb", default)]
    pub worker_vm_swap_mb: Option<f64>,
    #[serde(alias = "recentLmkKill", default)]
    pub recent_lmk_kill: Option<bool>,
    /// Worker's RPC handshake protocol version. Master advertises v11 via beacon
    /// and probes v11 only; workers must declare a compatible version. Missing
    /// (old clients) is accepted for backward compatibility but should be phased
    /// out once all fleet phones run the v11-enabled build.
    #[serde(alias = "protocolVersion", default)]
    pub protocol_version: Option<u32>,
}

#[derive(Debug, Clone)]
pub struct VerifiedWorkerRecord {
    pub node: LiveNodeInput,
    pub backend_type: Option<String>,
    pub last_seen: Instant,
    pub last_bw_probe: Instant,
    /// Per-device HMAC key for v11 handshake authentication, or None when the
    /// worker uses the shared CLUSTER_SECRET (legacy).
    pub hmac_key: Option<String>,
}

#[derive(Clone)]
pub struct WorkerRegistry {
    inner: Arc<RwLock<BTreeMap<String, VerifiedWorkerRecord>>>,
    cluster_secret: String,
}

impl WorkerRegistry {
    pub fn new(cluster_secret: String) -> Self {
        Self {
            inner: Arc::new(RwLock::new(BTreeMap::new())),
            cluster_secret,
        }
    }

    /// Registers or refreshes a worker ONLY after verifying its 32-byte GGUF/RPC v11 handshake.
    /// When `hmac_key` is provided (per-device key from pairing), it is used instead of the
    /// shared `CLUSTER_SECRET` for handshake authentication.
    pub async fn register_and_verify(
        &self,
        req: WorkerRegisterRequest,
        hmac_key: Option<String>,
    ) -> Result<LiveNodeInput, String> {
        let worker_id = req.id.trim();
        if worker_id.is_empty() {
            return Err("Worker id must not be empty".to_string());
        }
        // Fail fast on unsupported protocol versions before any probe work.
        if let Some(ver) = req.protocol_version {
            if ver != SUPPORTED_WORKER_PROTOCOL_VERSION {
                return Err(format!(
                    "Unsupported worker protocol version {}; master supports v{}",
                    ver, SUPPORTED_WORKER_PROTOCOL_VERSION
                ));
            }
        }
        let port = req.rpc_port.unwrap_or(50052);
        let ip: IpAddr = req
            .ip
            .parse()
            .map_err(|_| format!("Invalid worker IP address: {}", req.ip))?;
        // Worker registration probes `req.ip` (handshake, bandwidth, link quality).
        // Restrict the probe target to local/private/link-local addresses by default so
        // an authenticated client cannot turn the master into a probe for arbitrary hosts.
        // Set SILICA_ALLOW_PUBLIC_WORKER_PROBE=1 to opt into public worker IPs.
        let allow_public_probe =
            std::env::var("SILICA_ALLOW_PUBLIC_WORKER_PROBE").as_deref() == Ok("1");
        if !allow_public_probe && !is_probe_safe_worker_ip(ip) {
            return Err(format!(
                "Refusing to probe non-local worker IP {}; use a private/loopback/link-local address or set SILICA_ALLOW_PUBLIC_WORKER_PROBE=1",
                ip
            ));
        }
        let sock_addr = SocketAddr::new(ip, port);
        // Use per-device HMAC key when available, fall back to shared CLUSTER_SECRET.
        let probe_secret = hmac_key
            .clone()
            .unwrap_or_else(|| self.cluster_secret.clone());
        enforce_non_loopback_secret_policy(sock_addr, &probe_secret)?;

        let browser_worker = req.worker_kind.as_deref() == Some("browser")
            || req.os_type.eq_ignore_ascii_case("webgpu");
        let existing_bw = {
            let map = self.inner.read().await;
            map.get(req.id.trim()).and_then(|rec| {
                if rec.node.ip == req.ip && rec.node.rpc_port == port {
                    let stale =
                        rec.last_bw_probe.elapsed().as_secs() >= BANDWIDTH_PROBE_INTERVAL_SECS;
                    Some((rec.node.bandwidth_mbps, rec.last_bw_probe, stale))
                } else {
                    None
                }
            })
        };

        let reported_rtt_ms = req
            .rtt_ms
            .filter(|v| v.is_finite() && *v >= 0.0)
            .map(|v| v.clamp(0.0, 60_000.0))
            .unwrap_or(0.0);
        let reported_loss_pct = req
            .pkt_loss_pct
            .filter(|v| v.is_finite() && *v >= 0.0)
            .map(|v| v.clamp(0.0, 100.0))
            .unwrap_or(0.0);
        let os = match req.os_type.to_ascii_lowercase().as_str() {
            "windows" | "win32" => NodeOs::Windows,
            "linux" | "macos" | "darwin" | "freebsd" | "openbsd" | "netbsd" => NodeOs::Linux,
            "edge-arm" | "rpi" | "sbc" => NodeOs::EdgeArm,
            "webgpu" => NodeOs::WebGPU,
            _ => NodeOs::Android,
        };
        let (native_rpc_ready, ggml_port) = compute_native_rpc_ready(&req, browser_worker, os);

        let is_loopback_probe = sock_addr.ip().is_loopback();
        let probe_timeout = if is_loopback_probe {
            Duration::from_millis(900)
        } else {
            Duration::from_millis(1800)
        };

        let (frame, link, bw_probe_ts) = if browser_worker {
            (
                GgufHandshakeFrame {
                    rpc_version: 0,
                    version_tag: "WebGPU".to_string(),
                    safe_cap_mb: req.total_ram_mb.min(u32::MAX as f64) as u32,
                    big_cores: req.big_cores.unwrap_or(4).min(255),
                    flags: 0,
                    status: WorkerHandshakeStatus::Ready,
                },
                LinkQuality {
                    rtt_ms: reported_rtt_ms,
                    rtt_p95_ms: reported_rtt_ms,
                    bandwidth_mbps: req.link_bandwidth_mbps.unwrap_or(0.0),
                    pkt_loss_pct: reported_loss_pct,
                },
                Instant::now(),
            )
        } else if let Some((cached_bw_mbps, prev_bw_ts, bw_stale)) = existing_bw {
            if bw_stale {
                // Trigger heavy 256 KB bandwidth refresh asynchronously so worker heartbeats stay lightweight.
                let bg_registry = self.clone();
                let bg_worker_id = req.id.trim().to_string();
                let bg_ip = req.ip.clone();
                let bg_secret = probe_secret.clone();
                tokio::spawn(async move {
                    if let Ok(Ok(measured_mbps)) = tokio::task::spawn_blocking(move || {
                        probe_worker_bandwidth(sock_addr, &bg_secret, probe_timeout)
                    })
                    .await
                    {
                        if measured_mbps.is_finite() && measured_mbps > 0.0 {
                            let mut map = bg_registry.inner.write().await;
                            if let Some(rec) = map.get_mut(&bg_worker_id) {
                                if rec.node.ip == bg_ip && rec.node.rpc_port == port {
                                    rec.node.bandwidth_mbps = measured_mbps;
                                    rec.node.bandwidth_measured = true;
                                    rec.last_bw_probe = Instant::now();
                                }
                            }
                        }
                    }
                });
            }
            let secret = probe_secret.clone();
            let probe_res = tokio::task::spawn_blocking(move || {
                probe_worker_handshake(sock_addr, &secret, probe_timeout).or_else(|_| {
                    std::thread::sleep(Duration::from_millis(120));
                    probe_worker_handshake(sock_addr, &secret, probe_timeout)
                })
            })
            .await
            .map_err(|e| format!("Handshake task panicked: {}", e))?;
            match probe_res {
                Ok((frame, rtt_ms)) => (
                    frame,
                    LinkQuality {
                        rtt_ms,
                        rtt_p95_ms: rtt_ms,
                        bandwidth_mbps: cached_bw_mbps,
                        pkt_loss_pct: 0.0,
                    },
                    prev_bw_ts,
                ),
                Err(err) => {
                    crate::metrics::handshake_failures_total_inc();
                    // Never fall back to cached verification on auth/protocol mismatch; only
                    // tolerate transient transport errors (timeout/reset/refused/wouldblock).
                    if is_verification_rejection(&err) {
                        return Err(err);
                    }
                    // An already-verified worker sent a valid HTTP heartbeat while its reverse
                    // TCP probe was transiently busy (e.g. Wi-Fi DTIM sleep or brief RPC restart).
                    // Refresh last_seen so it does not flicker out of the cluster, provided the
                    // endpoint and authentication key match.
                    let mut map = self.inner.write().await;
                    if let Some(rec) = map.get_mut(worker_id) {
                        if rec.node.ip == req.ip
                            && rec.node.rpc_port == port
                            && rec.hmac_key == hmac_key
                        {
                            rec.last_seen = Instant::now();
                            rec.node.heartbeat_age_s = 0;
                            if req.available_ram_mb.is_finite() && req.available_ram_mb > 0.0 {
                                let total = rec.node.total_ram_mb.max(1.0);
                                rec.node.available_ram_mb = req.available_ram_mb.clamp(1.0, total);
                            }
                            if let Some(vram_free) = req.vram_free_mb.filter(|v| v.is_finite()) {
                                rec.node.vram_free_mb = vram_free.clamp(0.0, 1_048_576.0);
                            }
                            if let Some(temp_c) = req.temp_c.filter(|v| v.is_finite()) {
                                rec.node.temp_c = temp_c.clamp(-20.0, 150.0);
                            }
                            if let Some(cpu_pct) = req.cpu_usage_pct.filter(|v| v.is_finite()) {
                                rec.node.cpu_usage_pct = cpu_pct.clamp(0.0, 100.0);
                            }
                            if let Some(gpu_pct) = req.gpu_usage_pct.filter(|v| v.is_finite()) {
                                rec.node.gpu_usage_pct = gpu_pct.clamp(0.0, 100.0);
                            }
                            if req.pkt_loss_pct.is_some() {
                                rec.node.pkt_loss_pct = reported_loss_pct;
                            }
                            if reported_rtt_ms > 0.0 {
                                rec.node.rtt_p95_ms = reported_rtt_ms;
                            }
                            if req.native_rpc_ready.is_some()
                                || req.ggml_rpc_opcode_ready.is_some()
                                || req.ggml_rpc_port.is_some()
                            {
                                rec.node.native_rpc_ready = native_rpc_ready;
                                rec.node.ggml_rpc_port =
                                    if native_rpc_ready { ggml_port } else { None };
                                if !native_rpc_ready {
                                    if let Some(ref mut ls) = rec.node.load_state {
                                        ls.native_rpc_ready = false;
                                        ls.resident_layers_verified = false;
                                        if ls.phase == crate::planner::WorkerLoadPhase::Ready
                                            || ls.phase
                                                == crate::planner::WorkerLoadPhase::Verifying
                                        {
                                            ls.phase = crate::planner::WorkerLoadPhase::Failed;
                                            ls.verification_status = Some("failed".to_string());
                                        }
                                    }
                                }
                            }
                            if let Some(lmk) = req.recent_lmk_kill {
                                rec.node.recent_lmk_kill = lmk;
                            }
                            if let Some(safe_cap) =
                                req.safe_cap_mb.filter(|v| v.is_finite() && *v >= 0.0)
                            {
                                rec.node.reported_safe_cap_mb = safe_cap.clamp(0.0, 16_777_216.0);
                            }
                            if let Some(backend) =
                                req.backend_type.clone().filter(|s| !s.trim().is_empty())
                            {
                                rec.node.backend_type = Some(backend.clone());
                                rec.backend_type = Some(backend);
                            }
                            if let Some(score) = req.calibration_score {
                                rec.node.calibration_score = Some(score);
                            }
                            return Ok(rec.node.clone());
                        }
                    }
                    return Err("Worker handshake probe timed out".to_string());
                }
            }
        } else {
            let secret = probe_secret.clone();
            match tokio::task::spawn_blocking(move || {
                probe_worker_link_quality(sock_addr, &secret, probe_timeout)
            })
            .await
            .map_err(|e| format!("Handshake task panicked: {}", e))?
            {
                Ok((frame, link)) => (frame, link, Instant::now()),
                Err(err) => {
                    crate::metrics::handshake_failures_total_inc();
                    return Err(err);
                }
            }
        };

        let transport = if browser_worker {
            LinkTransport::WebGPU
        } else {
            parse_link_transport_label(&req.link_type)
        };

        let req_is_loopback = is_loopback(&req.ip);
        let handshake_verified = !browser_worker;
        let measured_rtt = link.rtt_p95_ms.max(reported_rtt_ms);
        let effective_rtt_p95_ms = if measured_rtt > 0.0 || browser_worker {
            measured_rtt
        } else {
            default_transport_rtt_ms(&transport)
        };
        if is_handshake_debug_enabled() {
            eprintln!(
                "[silica-v10-handshake-debug] register node_id={} endpoint={}:{} \
                 browser_worker={} handshakeVerified={} safe_cap_mb={} rtt_p95_ms={:.2} \
                 bw_mbps={:.2} status={:?}",
                req.id,
                req.ip,
                port,
                browser_worker,
                handshake_verified,
                frame.safe_cap_mb,
                effective_rtt_p95_ms,
                link.bandwidth_mbps,
                frame.status,
            );
        }
        let safe_total_ram_mb = sanitize_f64(req.total_ram_mb, 0.0, 16_777_216.0, 0.0);
        let safe_available_ram_mb = sanitize_f64(req.available_ram_mb, 0.0, 16_777_216.0, 0.0);
        let safe_reported_cap_mb = req
            .safe_cap_mb
            .filter(|v| v.is_finite() && *v >= 0.0)
            .map(|v| v.clamp(0.0, 16_777_216.0));
        let node = LiveNodeInput {
            node_id: worker_id.to_string(),
            label: req.label,
            is_master: false,
            os,
            ip: req.ip,
            rpc_port: port,
            transport,
            total_ram_mb: if safe_total_ram_mb > 0.0 {
                safe_total_ram_mb
            } else {
                frame.safe_cap_mb as f64 * 2.0
            },
            available_ram_mb: {
                let reported_safe = safe_reported_cap_mb
                    .unwrap_or(frame.safe_cap_mb as f64)
                    .max(1.0);
                let total = if safe_total_ram_mb > 0.0 {
                    safe_total_ram_mb
                } else {
                    reported_safe * 2.0
                };
                let reported_avail = if safe_available_ram_mb > 0.0 {
                    safe_available_ram_mb
                } else {
                    reported_safe
                };
                reported_avail.min(total).max(1.0)
            },
            vram_total_mb: sanitize_f64(req.vram_total_mb.unwrap_or(0.0), 0.0, 1_048_576.0, 0.0),
            vram_free_mb: sanitize_f64(req.vram_free_mb.unwrap_or(0.0), 0.0, 1_048_576.0, 0.0),
            mem_bw_gbps: sanitize_f64(req.mem_bw_gbps.unwrap_or(28.0), 0.1, 100_000.0, 28.0),
            big_cores: req.big_cores.unwrap_or(frame.big_cores).max(1),
            rtt_p95_ms: effective_rtt_p95_ms,
            bandwidth_mbps: if link.bandwidth_mbps > 0.0 {
                link.bandwidth_mbps
            } else {
                sanitize_f64(
                    req.link_bandwidth_mbps.unwrap_or(match transport {
                        LinkTransport::Thunderbolt4 => 20000.0,
                        LinkTransport::Ethernet10G => 9400.0,
                        LinkTransport::Ethernet25G => 2350.0,
                        LinkTransport::Ethernet1G => 940.0,
                        LinkTransport::UsbC32 => 3200.0,
                        LinkTransport::UsbC | LinkTransport::UsbRndis => 480.0,
                        LinkTransport::Wifi5G => 420.0,
                        LinkTransport::Wifi24G => 55.0,
                        _ => 220.0,
                    }),
                    0.0,
                    1_000_000.0,
                    220.0,
                )
            },
            bandwidth_measured: browser_worker || link.bandwidth_mbps > 0.0,
            pkt_loss_pct: sanitize_f64(link.pkt_loss_pct.max(reported_loss_pct), 0.0, 100.0, 0.0),
            temp_c: sanitize_f64(req.temp_c.unwrap_or(34.0), -20.0, 150.0, 34.0),
            thermal_headroom: sanitize_f64(req.thermal_headroom.unwrap_or(0.25), 0.0, 1.0, 0.25),
            cpu_usage_pct: sanitize_f64(req.cpu_usage_pct.unwrap_or(0.0), 0.0, 100.0, 0.0),
            gpu_usage_pct: sanitize_f64(req.gpu_usage_pct.unwrap_or(0.0), 0.0, 100.0, 0.0),
            storage_total_mb: sanitize_f64(
                req.storage_total_mb.unwrap_or(0.0),
                0.0,
                1_000_000_000.0,
                0.0,
            ),
            storage_free_mb: sanitize_f64(
                req.storage_free_mb.unwrap_or(0.0),
                0.0,
                1_000_000_000.0,
                0.0,
            ),
            disk_read_seq_mbps: req
                .disk_read_seq_mbps
                .filter(|value| value.is_finite() && *value > 0.0 && *value <= 1_000_000.0),
            disk_read_rnd_mbps: req
                .disk_read_rnd_mbps
                .filter(|value| value.is_finite() && *value > 0.0 && *value <= 1_000_000.0),
            compute_tflops: req.compute_tflops.unwrap_or_else(|| {
                let calibration = req.calibration_score.unwrap_or(50) as f64 / 100.0;
                (calibration * 6.0).round() / 10.0
            }),
            handshake_verified,
            native_rpc_ready,
            ggml_rpc_port: if native_rpc_ready { ggml_port } else { None },
            heartbeat_age_s: 0,
            local_gpus: Vec::new(),
            hardware_warnings: Vec::new(),
            swap_total_mb: req.swap_total_mb.unwrap_or(0.0).max(0.0),
            swap_free_mb: req.swap_free_mb.unwrap_or(0.0).max(0.0),
            ram_boost_bonus_mb: req.ram_boost_bonus_mb.unwrap_or(0.0).max(0.0),
            ram_boost_enabled: req.ram_boost_enabled.unwrap_or(false),
            ram_boost_tier: req.ram_boost_tier.filter(|s| !s.trim().is_empty()),
            secondary_cpu_rpc_port: if native_rpc_ready && !req_is_loopback {
                req.secondary_cpu_rpc_port.filter(|&p| p > 0)
            } else {
                None
            },
            secondary_cpu_safe_cap_mb: req.secondary_cpu_safe_cap_mb.unwrap_or(0.0).max(0.0),
            negotiated_protocol: Some(
                if browser_worker {
                    "webgpu"
                } else {
                    frame.negotiated_protocol()
                }
                .to_string(),
            ),
            control_port: req.control_port.filter(|&p| p > 0),
            load_state: req.load_state.clone(),
            safe_ram_percent_override: req
                .safe_ram_percent_override
                .map(crate::planner::clamp_safe_ram_percent),
            worker_vm_swap_mb: req.worker_vm_swap_mb.unwrap_or(0.0).max(0.0),
            recent_lmk_kill: req.recent_lmk_kill.unwrap_or(false),
            reported_safe_cap_mb: safe_reported_cap_mb.unwrap_or(0.0),
            backend_type: req.backend_type.clone().filter(|s| !s.trim().is_empty()),
            handshake_flags: if browser_worker { 0 } else { frame.flags },
            calibration_score: req.calibration_score,
            vram_shared_ram: os == NodeOs::Android && req.vram_total_mb.unwrap_or(0.0) > 0.0,
            cpu_compute_tflops: None,
        };

        let mut map = self.inner.write().await;
        if let Some(existing) = map.get(worker_id) {
            let same_endpoint =
                existing.node.ip == node.ip && existing.node.rpc_port == node.rpc_port;
            // ADB devices share 127.0.0.1 and can move ports on re-provision, and a
            // LAN worker restarting with a fallback port shares the same IP; accept
            // same-host port moves while rejecting cross-host id reuse (spoofing).
            let same_host_move = existing.node.ip == node.ip
                || (is_loopback(&existing.node.ip) && is_loopback(&node.ip));
            if !same_endpoint && !same_host_move {
                return Err(format!(
                    "Worker id {} is already registered from {}:{}",
                    worker_id, existing.node.ip, existing.node.rpc_port
                ));
            }
        }
        let mut stored_node = node;
        if stored_node.load_state.is_none() {
            stored_node.load_state = map
                .get(worker_id)
                .and_then(|rec| rec.node.load_state.clone());
        }
        if let Some(ref mut ls) = stored_node.load_state {
            if !stored_node.native_rpc_ready {
                ls.native_rpc_ready = false;
                ls.resident_layers_verified = false;
                if ls.phase == crate::planner::WorkerLoadPhase::Ready
                    || ls.phase == crate::planner::WorkerLoadPhase::Verifying
                {
                    ls.phase = crate::planner::WorkerLoadPhase::Failed;
                    ls.verification_status = Some("failed".to_string());
                }
            } else if ls.phase == crate::planner::WorkerLoadPhase::Ready
                && (!ls.resident_layers_verified
                    || ls.verification_status.as_deref() != Some("verified"))
            {
                ls.phase = crate::planner::WorkerLoadPhase::Verifying;
                ls.resident_layers_verified = false;
                ls.verification_status = Some("unverified".to_string());
            }
        }
        map.insert(
            worker_id.to_string(),
            VerifiedWorkerRecord {
                node: stored_node.clone(),
                backend_type: req.backend_type.filter(|s| !s.trim().is_empty()),
                last_seen: Instant::now(),
                last_bw_probe: bw_probe_ts,
                hmac_key: hmac_key.clone(),
            },
        );
        Ok(stored_node)
    }

    /// Immediately removes a worker (invoked by Android onDestroy/onTaskRemoved or Linux/Win SIGTERM).
    pub async fn unregister(&self, node_id: &str) -> bool {
        let mut map = self.inner.write().await;
        let removed = map.remove(node_id).is_some();
        if removed {
            crate::metrics::workers_total_set(map.len() as i64);
        }
        removed
    }

    pub async fn get_worker(&self, node_id: &str) -> Option<LiveNodeInput> {
        let map = self.inner.read().await;
        map.get(node_id).map(|rec| rec.node.clone())
    }

    pub async fn set_worker_load_state(&self, node_id: &str, load_state: WorkerLoadState) -> bool {
        let mut map = self.inner.write().await;
        if let Some(rec) = map.get_mut(node_id) {
            rec.node.load_state = Some(load_state);
            true
        } else {
            false
        }
    }

    /// Returns verified workers whose heartbeat age < WORKER_TTL_SECS (75s), evicting stale entries,
    /// along with the total registered count after eviction from the same lock acquisition.
    pub async fn active_verified_workers_and_total(&self) -> (Vec<LiveNodeInput>, usize) {
        let (items, total) = self.active_verified_workers_with_meta_and_total().await;
        (items.into_iter().map(|(n, _)| n).collect(), total)
    }

    /// Returns verified workers whose heartbeat age < WORKER_TTL_SECS (75s), evicting stale entries.
    pub async fn active_verified_workers(&self) -> Vec<LiveNodeInput> {
        self.active_verified_workers_with_meta()
            .await
            .into_iter()
            .map(|(n, _)| n)
            .collect()
    }

    /// Returns verified workers together with optional backend_type metadata.
    pub async fn active_verified_workers_with_meta(&self) -> Vec<(LiveNodeInput, Option<String>)> {
        self.active_verified_workers_with_meta_and_total().await.0
    }

    async fn active_verified_workers_with_meta_and_total(
        &self,
    ) -> (Vec<(LiveNodeInput, Option<String>)>, usize) {
        let now = Instant::now();
        let collect = |map: &BTreeMap<String, VerifiedWorkerRecord>| {
            map.values()
                .map(|rec| {
                    let mut n = rec.node.clone();
                    n.heartbeat_age_s = now.duration_since(rec.last_seen).as_secs();
                    (n, rec.backend_type.clone())
                })
                .collect::<Vec<_>>()
        };
        {
            let map = self.inner.read().await;
            if map
                .values()
                .all(|rec| now.duration_since(rec.last_seen).as_secs() < WORKER_TTL_SECS)
            {
                return (collect(&map), map.len());
            }
        }
        let mut map = self.inner.write().await;
        let before = map.len();
        map.retain(|_, rec| now.duration_since(rec.last_seen).as_secs() < WORKER_TTL_SECS);
        if map.len() != before {
            crate::metrics::workers_total_set(map.len() as i64);
        }
        (collect(&map), map.len())
    }

    /// Re-runs active link-quality & 256 KB BWPR throughput calibration across all
    /// verified TCP workers and updates `WorkerRegistry` in place.
    pub async fn calibrate_workers(&self) -> Vec<serde_json::Value> {
        let now = Instant::now();
        let targets: Vec<(String, SocketAddr, String, f64, f64, f64, bool)> = {
            let mut map = self.inner.write().await;
            let before = map.len();
            map.retain(|_, rec| now.duration_since(rec.last_seen).as_secs() < WORKER_TTL_SECS);
            if map.len() != before {
                crate::metrics::workers_total_set(map.len() as i64);
            }
            map.values()
                .filter_map(|rec| {
                    let ip: IpAddr = rec.node.ip.parse().ok()?;
                    let addr = SocketAddr::new(ip, rec.node.rpc_port);
                    Some((
                        rec.node.node_id.clone(),
                        addr,
                        rec.hmac_key
                            .clone()
                            .unwrap_or_else(|| self.cluster_secret.clone()),
                        rec.node.compute_tflops,
                        rec.node.mem_bw_gbps,
                        rec.node.rtt_p95_ms,
                        rec.node.os == NodeOs::WebGPU,
                    ))
                })
                .collect()
        };

        let mut results = Vec::with_capacity(targets.len());
        for (node_id, addr, secret, compute_tflops, mem_bw_gbps, prev_rtt, is_browser) in targets {
            if is_browser {
                results.push(serde_json::json!({
                    "nodeId": node_id,
                    "ok": true,
                    "transport": "webgpu",
                    "rttP95Ms": prev_rtt,
                    "computeTflops": compute_tflops,
                    "memBwGbps": mem_bw_gbps,
                }));
                continue;
            }
            let timeout = if addr.ip().is_loopback() {
                Duration::from_millis(1200)
            } else {
                Duration::from_millis(2000)
            };
            let probe = tokio::task::spawn_blocking(move || {
                probe_worker_link_quality(addr, &secret, timeout)
            })
            .await;
            match probe {
                Ok(Ok((frame, link))) => {
                    let mut map = self.inner.write().await;
                    if let Some(rec) = map.get_mut(&node_id) {
                        if link.rtt_p95_ms.is_finite() && link.rtt_p95_ms > 0.0 {
                            rec.node.rtt_p95_ms = link.rtt_p95_ms;
                        }
                        if link.bandwidth_mbps.is_finite() && link.bandwidth_mbps > 0.0 {
                            rec.node.bandwidth_mbps = link.bandwidth_mbps;
                            rec.node.bandwidth_measured = true;
                            rec.last_bw_probe = Instant::now();
                        }
                        rec.node.pkt_loss_pct = link.pkt_loss_pct;
                        rec.node.big_cores = rec.node.big_cores.max(frame.big_cores);
                        rec.node.handshake_flags = frame.flags;
                    }
                    results.push(serde_json::json!({
                        "nodeId": node_id,
                        "ok": true,
                        "protocol": frame.version_tag,
                        "rttP95Ms": link.rtt_p95_ms,
                        "bandwidthMbps": link.bandwidth_mbps,
                        "pktLossPct": link.pkt_loss_pct,
                        "computeTflops": compute_tflops,
                        "memBwGbps": mem_bw_gbps,
                    }));
                }
                Ok(Err(err)) => {
                    crate::metrics::handshake_failures_total_inc();
                    results.push(serde_json::json!({
                        "nodeId": node_id,
                        "ok": false,
                        "error": err,
                        "rttP95Ms": prev_rtt,
                        "computeTflops": compute_tflops,
                        "memBwGbps": mem_bw_gbps,
                    }));
                }
                Err(err) => {
                    results.push(serde_json::json!({
                        "nodeId": node_id,
                        "ok": false,
                        "error": format!("Calibration task panicked: {}", err),
                    }));
                }
            }
        }
        results
    }
}

/// Spawns the non-blocking UDP `:50050` Master discovery beacon listener.
/// When `bind_host` is loopback-only, bind only `127.0.0.1` so LAN broadcasts
/// cannot steer Wi-Fi devices toward an unreachable local-only HTTP server.
pub fn spawn_udp_discovery_responder(http_port: u16, bind_host: &str) {
    let is_loopback = bind_host
        .parse::<IpAddr>()
        .map(|ip| ip.is_loopback())
        .unwrap_or_else(|_| bind_host.eq_ignore_ascii_case("localhost"));
    let udp_bind_ip = if is_loopback { "127.0.0.1" } else { "0.0.0.0" };
    tokio::task::spawn_blocking(move || {
        let Ok(sock) = UdpSocket::bind((udp_bind_ip, DISCOVERY_UDP_PORT)) else {
            tracing::warn!(
                "UDP {}:{} busy; discovery responder skipped",
                udp_bind_ip,
                DISCOVERY_UDP_PORT
            );
            return;
        };
        let _ = sock.set_broadcast(true);
        let mut buf = [0u8; 512];
        loop {
            let Ok((len, peer)) = sock.recv_from(&mut buf) else {
                continue;
            };
            let msg = String::from_utf8_lossy(&buf[..len]).trim().to_string();
            if msg == "CLUSTERD_DISCOVER" {
                let reply = format!("CLUSTERD_MASTER:port={}", http_port);
                let _ = sock.send_to(reply.as_bytes(), peer);
            }
        }
    });
}

/// Probes LAN/loopback on UDP `:50050` for an existing Master (used by `clusterd worker` & `--auto`).
pub fn discover_master_udp(timeout_ms: u64) -> Option<(String, u16, String)> {
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    let _ = sock.set_broadcast(true);
    let _ = sock.set_read_timeout(Some(Duration::from_millis(timeout_ms)));
    let payload = b"CLUSTERD_DISCOVER";
    for target in ["255.255.255.255", "127.0.0.1"] {
        let _ = sock.send_to(payload, format!("{}:{}", target, DISCOVERY_UDP_PORT));
    }
    let mut buf = [0u8; 512];
    let (len, peer) = sock.recv_from(&mut buf).ok()?;
    let reply = String::from_utf8_lossy(&buf[..len]);
    if !reply.starts_with("CLUSTERD_MASTER:") {
        return None;
    }
    let mut port = 3000u16;
    let mut secret = DEFAULT_CLUSTER_SECRET.to_string();
    for kv in reply.trim_start_matches("CLUSTERD_MASTER:").split(';') {
        if let Some((k, v)) = kv.split_once('=') {
            match k.trim() {
                "port" | "master_port" => {
                    if let Ok(p) = v.trim().parse::<u16>() {
                        port = p;
                    }
                }
                "secret" => secret = v.trim().to_string(),
                _ => {}
            }
        }
    }
    Some((peer.ip().to_string(), port, secret))
}

const DEFAULT_ADB_RPC_BASE_PORT: u16 = 50055;
const FALLBACK_ANDROID_PACKAGE: &str = "com.aistudio.clusterlab.kxmpzq";
const RPC_CONTROL_ACTIVITY: &str = "com.example.service.RpcControlActivity";

fn adb_base_port() -> u16 {
    std::env::var("CLUSTER_ADB_RPC_PORT")
        .ok()
        .and_then(|value| value.parse::<u16>().ok())
        .filter(|port| *port > 0)
        .unwrap_or(DEFAULT_ADB_RPC_BASE_PORT)
}

/// Deduplicates ADB transport IDs (e.g., `DEV_SERIAL_1` USB vs `192.0.2.20:5555` Wi-Fi)
/// using a hardware serial resolver, always preferring wired USB over `<ip>:<port>`.
fn deduplicate_adb_targets<F>(raw_targets: Vec<String>, mut resolve_hw_serial: F) -> Vec<String>
where
    F: FnMut(&str) -> Option<String>,
{
    if !raw_targets.iter().any(|t| t.contains(':')) {
        return raw_targets;
    }
    let mut order: Vec<String> = Vec::with_capacity(raw_targets.len());
    let mut by_hw: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    for target in raw_targets {
        let hw = resolve_hw_serial(&target)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| target.clone());
        match by_hw.get_mut(&hw) {
            None => {
                order.push(hw.clone());
                by_hw.insert(hw, target);
            }
            Some(existing) => {
                if !target.contains(':') && existing.contains(':') {
                    *existing = target;
                }
            }
        }
    }
    order
        .into_iter()
        .filter_map(|hw| by_hw.remove(&hw))
        .collect()
}

const ADB_CMD_TIMEOUT: Duration = Duration::from_secs(5);

fn adb_command() -> Command {
    let mut cmd = Command::new("adb");
    crate::hardware::apply_no_window(&mut cmd);
    cmd
}

/// Runs an `adb` command with drained stdout/stderr pipes and a wall-clock timeout
/// so a stalled ADB daemon can never block a worker thread or deadlock on full pipes.
fn adb_output_with_timeout(cmd: &mut Command, timeout: Duration) -> Option<std::process::Output> {
    use std::io::Read;
    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;
    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();
    let stdout_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut r) = stdout_pipe.take() {
            let _ = r.read_to_end(&mut buf);
        }
        buf
    });
    let stderr_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut r) = stderr_pipe.take() {
            let _ = r.read_to_end(&mut buf);
        }
        buf
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let stdout = stdout_handle.join().unwrap_or_default();
    let stderr = stderr_handle.join().unwrap_or_default();
    status.map(|status| std::process::Output {
        status,
        stdout,
        stderr,
    })
}

/// Lists attached ADB serials in `adb devices` order (only fully `device` rows),
/// deduplicating simultaneous USB + Wireless ADB entries for the same device.
pub fn list_adb_serials() -> Vec<String> {
    let Some(out) = adb_output_with_timeout(adb_command().args(["devices", "-l"]), ADB_CMD_TIMEOUT)
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    let raw_targets: Vec<String> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| {
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() >= 2 && parts[1] == "device" {
                Some(parts[0].to_string())
            } else {
                None
            }
        })
        .collect();
    deduplicate_adb_targets(raw_targets, |target| {
        adb_output_with_timeout(
            adb_command().args(["-s", target, "shell", "getprop", "ro.serialno"]),
            ADB_CMD_TIMEOUT,
        )
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
    })
}

static ADB_ASSIGNED_PORTS: std::sync::OnceLock<std::sync::Mutex<BTreeMap<String, u16>>> =
    std::sync::OnceLock::new();

fn adb_assigned_ports_cache() -> &'static std::sync::Mutex<BTreeMap<String, u16>> {
    ADB_ASSIGNED_PORTS.get_or_init(|| std::sync::Mutex::new(BTreeMap::new()))
}

/// Parses `/proc/net/tcp` and `/proc/net/tcp6` output to find all listening TCP ports
/// owned by *other* UIDs (for example Qualcomm system/RIL `uid 1001` holding `50055..50061`).
/// Supports both standard `0A` (`TCP_LISTEN`) and Android kernel `8A` (`0x80 | 0x0A`) states.
pub fn parse_proc_net_tcp_busy_ports(
    proc_net_text: &str,
    app_uid: Option<u32>,
) -> std::collections::HashSet<u16> {
    let mut busy = std::collections::HashSet::new();
    for line in proc_net_text.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 8 || parts[0] == "sl" {
            continue;
        }
        let Ok(st_byte) = u8::from_str_radix(parts[3], 16) else {
            continue;
        };
        if (st_byte & 0x0F) != 0x0A {
            continue;
        }
        let Some((_, port_hex)) = parts[1].rsplit_once(':') else {
            continue;
        };
        let Ok(port) = u16::from_str_radix(port_hex, 16) else {
            continue;
        };
        if port == 0 {
            continue;
        }
        let uid_opt = parts[7].parse::<u32>().ok();
        let owned_by_our_app = app_uid.is_some() && uid_opt == app_uid;
        if !owned_by_our_app {
            busy.insert(port);
        }
    }
    busy
}

/// Picks the lowest control port `c >= base_port` whose triple `(c, c+1000, c+2000)` does not
/// collide with already-allocated worker triples, non-Silica device listeners, or host listeners.
pub fn pick_free_adb_triple(
    base_port: u16,
    used_ports: &std::collections::HashSet<u16>,
    device_busy_ports: &std::collections::HashSet<u16>,
    host_busy_ports: &std::collections::HashSet<u16>,
) -> u16 {
    for candidate in base_port..=base_port.saturating_add(80) {
        let Some(ggml) = candidate.checked_add(1000) else {
            continue;
        };
        let Some(ctrl) = candidate.checked_add(2000) else {
            continue;
        };
        let collision = [candidate, ggml, ctrl].iter().any(|p| {
            used_ports.contains(p) || device_busy_ports.contains(p) || host_busy_ports.contains(p)
        });
        if !collision {
            return candidate;
        }
    }
    base_port
}

fn query_device_app_uid(serial: &str, package: &str) -> Option<u32> {
    let out = adb_output_with_timeout(
        adb_command().args(["-s", serial, "shell", "dumpsys", "package", package]),
        ADB_CMD_TIMEOUT,
    )?;
    if !out.status.success() {
        return None;
    }
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed
            .strip_prefix("userId=")
            .or_else(|| trimmed.strip_prefix("appId="))
        {
            if let Ok(uid) = rest.split_whitespace().next().unwrap_or("").parse::<u32>() {
                return Some(uid);
            }
        }
    }
    None
}

fn query_device_busy_ports(serial: &str, app_uid: Option<u32>) -> std::collections::HashSet<u16> {
    let Some(out) = adb_output_with_timeout(
        adb_command().args(["-s", serial, "shell", "cat /proc/net/tcp /proc/net/tcp6"]),
        ADB_CMD_TIMEOUT,
    ) else {
        return std::collections::HashSet::new();
    };
    if !out.status.success() {
        return std::collections::HashSet::new();
    }
    parse_proc_net_tcp_busy_ports(&String::from_utf8_lossy(&out.stdout), app_uid)
}

fn is_host_loopback_port_free(port: u16) -> bool {
    std::net::TcpListener::bind(("127.0.0.1", port)).is_ok()
}

/// Pure read of the expected per-device tunnels. Never mutates ADB state, so it is
/// safe to call from the hot `/api/cluster/hardware` path.
pub fn read_adb_tunnels() -> Vec<AdbTunnelMapping> {
    let base_port = adb_base_port();
    let serials = list_adb_serials();
    let cached = adb_assigned_ports_cache()
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default();
    let mut used = std::collections::HashSet::new();
    for s in &serials {
        if let Some(&p) = cached.get(s) {
            if let Some((c, g, h)) = adb_port_triple(p) {
                used.insert(c);
                used.insert(g);
                used.insert(h);
            }
        }
    }
    serials
        .into_iter()
        .enumerate()
        .filter_map(|(index, serial)| {
            let control_port = if let Some(&p) = cached.get(&serial) {
                p
            } else {
                let default_c = base_port.checked_add(index as u16)?;
                if used.contains(&default_c) || adb_port_triple(default_c).is_none() {
                    pick_free_adb_triple(
                        base_port,
                        &used,
                        &std::collections::HashSet::new(),
                        &std::collections::HashSet::new(),
                    )
                } else {
                    if let Some((c, g, h)) = adb_port_triple(default_c) {
                        used.insert(c);
                        used.insert(g);
                        used.insert(h);
                    }
                    default_c
                }
            };
            let (c, rpc_port, _) = adb_port_triple(control_port)?;
            Some(AdbTunnelMapping {
                serial,
                control_port: c,
                rpc_port,
            })
        })
        .collect()
}

fn adb_forward_present(existing: &str, serial: &str, port: u16) -> bool {
    let needle = format!("tcp:{} tcp:{}", port, port);
    existing
        .lines()
        .any(|line| line.split_whitespace().next() == Some(serial) && line.contains(&needle))
}

fn ensure_forward(existing: &str, serial: &str, port: u16) {
    if !adb_forward_present(existing, serial, port) {
        let _ = adb_output_with_timeout(
            adb_command().args([
                "-s",
                serial,
                "forward",
                &format!("tcp:{}", port),
                &format!("tcp:{}", port),
            ]),
            ADB_CMD_TIMEOUT,
        );
    }
}

fn detect_cluster_package(serial: &str) -> String {
    if let Some(out) = adb_output_with_timeout(
        adb_command().args(["-s", serial, "shell", "pm", "list", "packages"]),
        ADB_CMD_TIMEOUT,
    ) {
        let stdout = String::from_utf8_lossy(&out.stdout);
        for line in stdout.lines() {
            let pkg = line.trim().strip_prefix("package:").unwrap_or("").trim();
            if pkg.contains("clusterlab") || pkg.contains("clusterd") {
                return pkg.to_string();
            }
        }
    }
    FALLBACK_ANDROID_PACKAGE.to_string()
}

/// Recreates the device→master reverse unconditionally. `adb reverse --list` can
/// report entries whose transport went stale (master restart, device/adb reconnect),
/// and trusting the list leaves the app unable to reach the master while the entry
/// still "looks present".
fn ensure_adb_reverse(serial: &str, master_port: u16) {
    let _ = adb_output_with_timeout(
        adb_command().args(["-s", serial, "reverse", "--remove", "tcp:3000"]),
        ADB_CMD_TIMEOUT,
    );
    let _ = adb_output_with_timeout(
        adb_command().args([
            "-s",
            serial,
            "reverse",
            "tcp:3000",
            &format!("tcp:{}", master_port),
        ]),
        ADB_CMD_TIMEOUT,
    );
}

/// Ensures `adb reverse` and `adb forward` tunnels exist for all attached devices
/// without restarting already-running worker processes, dynamically skipping device
/// or host port collisions (e.g. RIL/system daemons holding `50056..50061`).
pub fn ensure_adb_tunnels_only(master_port: u16) -> Vec<AdbTunnelMapping> {
    let serials = list_adb_serials();
    if serials.is_empty() {
        return Vec::new();
    }
    let base_port = adb_base_port();
    let existing =
        adb_output_with_timeout(adb_command().args(["forward", "--list"]), ADB_CMD_TIMEOUT)
            .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
            .unwrap_or_default();
    let mut used_ports: std::collections::HashSet<u16> = std::collections::HashSet::new();
    let mut mappings = Vec::with_capacity(serials.len());
    let mut new_cache: BTreeMap<String, u16> = BTreeMap::new();
    for serial in &serials {
        let package = detect_cluster_package(serial);
        let app_uid = query_device_app_uid(serial, &package);
        let device_busy = query_device_busy_ports(serial, app_uid);
        let mut host_busy = std::collections::HashSet::new();
        for p in base_port..=base_port.saturating_add(80) {
            let Some((c, g, h)) = adb_port_triple(p) else {
                continue;
            };
            for port in [c, g, h] {
                let already_forwarded_to_self = adb_forward_present(&existing, serial, port);
                if !already_forwarded_to_self && !is_host_loopback_port_free(port) {
                    host_busy.insert(port);
                }
            }
        }
        let candidate = pick_free_adb_triple(base_port, &used_ports, &device_busy, &host_busy);
        let Some((control_port, rpc_port, http_port)) = adb_port_triple(candidate) else {
            tracing::warn!(
                serial,
                candidate,
                "Skipping ADB tunnel setup: port triple overflows u16"
            );
            continue;
        };
        used_ports.insert(control_port);
        used_ports.insert(rpc_port);
        used_ports.insert(http_port);
        new_cache.insert(serial.clone(), control_port);
        ensure_adb_reverse(serial, master_port);
        ensure_forward(&existing, serial, control_port);
        ensure_forward(&existing, serial, rpc_port);
        ensure_forward(&existing, serial, http_port);
        mappings.push(AdbTunnelMapping {
            serial: serial.clone(),
            control_port,
            rpc_port,
        });
    }
    if let Ok(mut guard) = adb_assigned_ports_cache().lock() {
        *guard = new_cache;
    }
    mappings
}

/// Launches (or restarts) the Android worker activity bound to `control_port` in native RPC mode.
fn is_safe_adb_extra_value(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 256
        && value.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'+' | b':' | b'=' | b'/')
        })
}

pub fn launch_adb_worker(serial: &str, control_port: u16, cluster_secret: &str) {
    let package = detect_cluster_package(serial);
    let component = format!("{}/{}", package, RPC_CONTROL_ACTIVITY);
    let _ = adb_output_with_timeout(
        adb_command().args(["-s", serial, "shell", "am", "force-stop", &package]),
        ADB_CMD_TIMEOUT,
    );
    let mut start_args = vec![
        "-s".to_string(),
        serial.to_string(),
        "shell".to_string(),
        "am".to_string(),
        "start".to_string(),
        "-n".to_string(),
        component,
        "--ei".to_string(),
        "extra_rpc_port".to_string(),
        control_port.to_string(),
        "--ez".to_string(),
        "extra_native_rpc".to_string(),
        "true".to_string(),
    ];
    // `adb shell` joins arguments into a remote /system/bin/sh string on Android.
    // Refuse shell metacharacters instead of allowing remote command injection.
    if !is_default_cluster_secret(cluster_secret) {
        if is_safe_adb_extra_value(cluster_secret) {
            start_args.push("--es".to_string());
            start_args.push("extra_cluster_secret".to_string());
            start_args.push(cluster_secret.to_string());
        } else {
            tracing::warn!(
                serial,
                "Skipping extra_cluster_secret in adb shell launch: value contains unsafe characters; pair via QR/code instead"
            );
        }
    }
    // Never forward the master's CLUSTER_API_TOKEN to a worker via ADB intent;
    // worker-control auth uses the per-device workerControlToken from pairing.
    let _ = adb_output_with_timeout(adb_command().args(&start_args), ADB_CMD_TIMEOUT);
}

pub fn ensure_adb_connect_on_port(master_port: u16, cluster_secret: &str) -> Vec<AdbTunnelMapping> {
    let mappings = ensure_adb_tunnels_only(master_port);
    for mapping in &mappings {
        launch_adb_worker(&mapping.serial, mapping.control_port, cluster_secret);
    }
    mappings
}

pub fn parse_link_transport_label(link_type: &str) -> LinkTransport {
    match link_type.to_ascii_lowercase().as_str() {
        s if s.contains("thunderbolt") || s.contains("usb4") => LinkTransport::Thunderbolt4,
        s if s.contains("10g") => LinkTransport::Ethernet10G,
        s if s.contains("2.5g") => LinkTransport::Ethernet25G,
        s if s.contains("1g") || s.contains("switch") || s.contains("eth") => {
            LinkTransport::Ethernet1G
        }
        // Check rndis/ncm BEFORE generic "usb" so "USB RNDIS" / "rndis" / "ncm" aren't swallowed as UsbC.
        s if s.contains("rndis") || s.contains("ncm") => LinkTransport::UsbRndis,
        s if s.contains("usb") && (s.contains("3.2") || s.contains("superspeed")) => {
            LinkTransport::UsbC32
        }
        s if s.contains("usb") => LinkTransport::UsbC,
        s if s.contains("2.4") => LinkTransport::Wifi24G,
        s if s.contains("5g") || s.contains("direct") => LinkTransport::Wifi5G,
        _ => LinkTransport::WifiLan,
    }
}

pub fn default_transport_rtt_ms(transport: &LinkTransport) -> f64 {
    match transport {
        LinkTransport::Local => 0.2,
        LinkTransport::Thunderbolt4 => 0.4,
        LinkTransport::Ethernet10G | LinkTransport::Ethernet25G | LinkTransport::Ethernet1G => 0.8,
        LinkTransport::UsbRndis => 1.5,
        LinkTransport::UsbC | LinkTransport::UsbC32 => 12.0,
        LinkTransport::Wifi5G => 5.0,
        LinkTransport::WifiLan => 12.0,
        LinkTransport::Wifi24G => 25.0,
        LinkTransport::WebGPU => 0.5,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn browser_request(id: &str, port: u16) -> WorkerRegisterRequest {
        WorkerRegisterRequest {
            id: id.to_string(),
            label: format!("Worker {}", id),
            os_type: "webgpu".to_string(),
            ip: "127.0.0.1".to_string(),
            rpc_port: Some(port),
            link_type: "WebGPU Browser".to_string(),
            total_ram_mb: 4096.0,
            available_ram_mb: 4096.0,
            worker_kind: Some("browser".to_string()),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn rejects_duplicate_worker_id_from_a_different_host() {
        let registry = WorkerRegistry::new("secret".to_string());
        let mut first = browser_request("worker-a", 50055);
        first.ip = "10.0.0.5".to_string();
        assert!(registry.register_and_verify(first, None).await.is_ok());
        let mut second = browser_request("worker-a", 50055);
        second.ip = "10.0.0.6".to_string();
        let error = registry
            .register_and_verify(second, None)
            .await
            .unwrap_err();
        assert!(error.contains("already registered"));
    }

    #[tokio::test]
    async fn allows_loopback_endpoint_move_for_same_worker_id() {
        let registry = WorkerRegistry::new("secret".to_string());
        assert!(registry
            .register_and_verify(browser_request("adb-worker", 50055), None)
            .await
            .is_ok());
        assert!(registry
            .register_and_verify(browser_request("adb-worker", 50056), None)
            .await
            .is_ok());
        let nodes = registry.active_verified_workers().await;
        let node = nodes
            .iter()
            .find(|n| n.node_id == "adb-worker")
            .expect("worker present");
        assert_eq!(node.rpc_port, 50056);
    }

    #[tokio::test]
    async fn allows_same_lan_ip_port_move_for_same_worker_id() {
        let registry = WorkerRegistry::new("secret".to_string());
        let mut first = browser_request("lan-worker", 50058);
        first.ip = "192.168.1.12".to_string();
        assert!(registry.register_and_verify(first, None).await.is_ok());

        let mut moved = browser_request("lan-worker", 50056);
        moved.ip = "192.168.1.12".to_string();
        assert!(registry.register_and_verify(moved, None).await.is_ok());

        let nodes = registry.active_verified_workers().await;
        let node = nodes
            .iter()
            .find(|n| n.node_id == "lan-worker")
            .expect("worker present");
        assert_eq!(node.rpc_port, 50056);
    }

    #[tokio::test]
    async fn android_native_ready_requires_ggml_port() {
        let registry = WorkerRegistry::new("secret".to_string());

        let mut missing = browser_request("android-no-ggml", 50055);
        missing.os_type = "android".to_string();
        missing.native_rpc_ready = Some(true);
        missing.ggml_rpc_opcode_ready = Some(true);
        missing.ggml_rpc_port = None;
        let node = registry.register_and_verify(missing, None).await.unwrap();
        assert!(!node.native_rpc_ready);
        assert_eq!(node.ggml_rpc_port, None);

        let mut ready = browser_request("android-ggml", 50056);
        ready.os_type = "android".to_string();
        ready.native_rpc_ready = Some(true);
        ready.ggml_rpc_opcode_ready = Some(true);
        ready.ggml_rpc_port = Some(51056);
        let node = registry.register_and_verify(ready, None).await.unwrap();
        assert!(node.native_rpc_ready);
        assert_eq!(node.ggml_rpc_port, Some(51056));
    }

    #[tokio::test]
    async fn handshake_only_claim_cannot_mark_browser_worker_rpc_ready() {
        let registry = WorkerRegistry::new("secret".to_string());
        let mut req = browser_request("browser-handshake", 50057);
        req.native_rpc_ready = Some(true);
        let node = registry
            .register_and_verify(req, None)
            .await
            .expect("registration should succeed");
        assert!(!node.native_rpc_ready);
    }

    #[tokio::test]
    async fn active_workers_are_sorted_by_node_id() {
        let registry = WorkerRegistry::new("secret".to_string());
        for id in ["worker-z", "worker-a", "worker-m"] {
            assert!(registry
                .register_and_verify(browser_request(id, 50055), None)
                .await
                .is_ok());
        }
        let ids: Vec<String> = registry
            .active_verified_workers()
            .await
            .into_iter()
            .map(|node| node.node_id)
            .collect();
        assert_eq!(ids, vec!["worker-a", "worker-m", "worker-z"]);
    }

    #[test]
    fn adb_tunnel_ports_include_ggml_rpc_offset() {
        assert_eq!(adb_tunnel_ports(50055, 0), (50055, 51055));
        assert_eq!(adb_tunnel_ports(50055, 1), (50056, 51056));
        assert_eq!(adb_http_control_port(50055), 52055);
        assert_eq!(adb_http_control_port(50056), 52056);
    }

    #[test]
    fn deduplicate_adb_targets_prefers_usb_over_wireless_same_device() {
        let raw = vec![
            "192.0.2.20:5555".to_string(),
            "DEV_SERIAL_A".to_string(),
            "DEV_SERIAL_B".to_string(),
            "192.0.2.22:5556".to_string(),
        ];
        let dedup = deduplicate_adb_targets(raw, |t| match t {
            "192.0.2.20:5555" | "DEV_SERIAL_B" => Some("DEV_SERIAL_B".to_string()),
            "192.0.2.22:5556" | "DEV_SERIAL_A" => Some("DEV_SERIAL_A".to_string()),
            _ => None,
        });
        assert_eq!(dedup, vec!["DEV_SERIAL_B", "DEV_SERIAL_A"]);
    }

    #[tokio::test]
    async fn preserves_worst_case_reported_rtt_and_loss_on_tcp_registration() {
        use crate::protocol::{decode_v11_request, encode_v11_reply, WorkerHandshakeStatus};
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let secret = "test-secret-v10";
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind listener");
        let port = listener.local_addr().expect("local addr").port();
        let server_secret = secret.to_string();
        let server = std::thread::spawn(move || {
            for _ in 0..32 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
                let mut buf = [0u8; 32];
                if stream.read_exact(&mut buf).is_err() {
                    continue;
                }
                if let Some(req) = decode_v11_request(&server_secret, &buf) {
                    let reply = encode_v11_reply(
                        &server_secret,
                        &req.nonce,
                        4096,
                        6,
                        0,
                        WorkerHandshakeStatus::Ready,
                    );
                    let _ = stream.write_all(&reply);
                }
            }
        });

        let registry = WorkerRegistry::new(secret.to_string());
        let mut req = WorkerRegisterRequest {
            id: "vm-wifi5-degraded".to_string(),
            label: "Windows Wi-Fi 5".to_string(),
            os_type: "windows".to_string(),
            ip: "127.0.0.1".to_string(),
            rpc_port: Some(port),
            link_type: "Wi-Fi LAN".to_string(),
            total_ram_mb: 12288.0,
            available_ram_mb: 8192.0,
            rtt_ms: Some(48.0),
            pkt_loss_pct: Some(2.5),
            native_rpc_ready: Some(true),
            ggml_rpc_opcode_ready: Some(true),
            ggml_rpc_port: Some(port),
            ..Default::default()
        };
        let node = registry
            .register_and_verify(req.clone(), None)
            .await
            .expect("verified registration");
        assert!(node.rtt_p95_ms >= 48.0, "got rtt {}", node.rtt_p95_ms);
        assert!(node.pkt_loss_pct >= 2.5, "got loss {}", node.pkt_loss_pct);

        // Lower spoofed RTT cannot undercut measured probe RTT (> 0).
        req.rtt_ms = Some(0.0);
        req.pkt_loss_pct = Some(0.0);
        let recovered = registry
            .register_and_verify(req, None)
            .await
            .expect("recovered registration");
        assert!(recovered.rtt_p95_ms > 0.0);
        assert_eq!(recovered.pkt_loss_pct, 0.0);
        drop(server);
    }

    #[tokio::test]
    async fn v11_handshake_flags_backend_and_calibration_are_captured() {
        use crate::protocol::{
            decode_v11_request, encode_v11_reply, WorkerHandshakeStatus, FLAG_ARM_DOTPROD,
            FLAG_ELF_16KB_ALIGNED, FLAG_VULKAN_FP16,
        };
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let secret = "test-secret-v11-flags";
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind listener");
        let port = listener.local_addr().expect("local addr").port();
        let server_secret = secret.to_string();
        let flags = (FLAG_VULKAN_FP16 | FLAG_ARM_DOTPROD | FLAG_ELF_16KB_ALIGNED) as u16;
        let server = std::thread::spawn(move || {
            for _ in 0..8 {
                let Ok((mut stream, _)) = listener.accept() else {
                    break;
                };
                let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
                let mut buf = [0u8; 32];
                if stream.read_exact(&mut buf).is_err() {
                    continue;
                }
                if let Some(req) = decode_v11_request(&server_secret, &buf) {
                    let reply = encode_v11_reply(
                        &server_secret,
                        &req.nonce,
                        6144,
                        6,
                        flags,
                        WorkerHandshakeStatus::Ready,
                    );
                    let _ = stream.write_all(&reply);
                }
            }
        });

        let registry = WorkerRegistry::new(secret.to_string());
        let req = WorkerRegisterRequest {
            id: "android-flags".to_string(),
            label: "Flags Phone".to_string(),
            os_type: "android".to_string(),
            ip: "127.0.0.1".to_string(),
            rpc_port: Some(port),
            link_type: "USB-C ADB".to_string(),
            total_ram_mb: 8192.0,
            available_ram_mb: 5000.0,
            vram_total_mb: Some(6144.0),
            vram_free_mb: Some(4096.0),
            mem_bw_gbps: Some(28.0),
            backend_type: Some("Vulkan0 (CPU)".to_string()),
            calibration_score: Some(77),
            native_rpc_ready: Some(true),
            ggml_rpc_opcode_ready: Some(true),
            ggml_rpc_port: Some(51055),
            ..Default::default()
        };
        let node = registry
            .register_and_verify(req, None)
            .await
            .expect("verified registration");
        assert_eq!(node.handshake_flags, flags as u32);
        assert_eq!(node.backend_type.as_deref(), Some("Vulkan0 (CPU)"));
        assert_eq!(node.calibration_score, Some(77));
        assert!(node.vram_shared_ram);
        let meta = registry.active_verified_workers_with_meta().await;
        assert_eq!(meta.len(), 1);
        assert_eq!(meta[0].1.as_deref(), Some("Vulkan0 (CPU)"));
        let fetched = registry.get_worker("android-flags").await.unwrap();
        assert_eq!(fetched.handshake_flags, flags as u32);
        drop(server);
    }

    #[tokio::test]
    async fn busy_probe_heartbeat_fallback_refreshes_clamps_and_rejects_mismatch() {
        use crate::protocol::{decode_v11_request, encode_v11_reply};
        use std::io::{Read, Write};
        use std::net::{TcpListener, TcpStream};
        use std::sync::atomic::{AtomicBool, Ordering};

        let secret = "test-secret-busy-probe";
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind listener");
        let port = listener.local_addr().expect("local addr").port();
        let unused_listener = TcpListener::bind("127.0.0.1:0").expect("bind unused listener");
        let unused_port = unused_listener.local_addr().expect("unused addr").port();
        drop(unused_listener);

        let stop = Arc::new(AtomicBool::new(false));
        let server_stop = stop.clone();
        let server_secret = secret.to_string();
        let server = std::thread::spawn(move || {
            for stream in listener.incoming() {
                if server_stop.load(Ordering::Relaxed) {
                    break;
                }
                let Ok(mut stream) = stream else {
                    break;
                };
                let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
                let mut buf = [0u8; 32];
                if stream.read_exact(&mut buf).is_err() {
                    continue;
                }
                if let Some(req) = decode_v11_request(&server_secret, &buf) {
                    let reply = encode_v11_reply(
                        &server_secret,
                        &req.nonce,
                        4096,
                        6,
                        0,
                        WorkerHandshakeStatus::Ready,
                    );
                    let _ = stream.write_all(&reply);
                }
            }
        });

        let registry = WorkerRegistry::new(secret.to_string());
        let base_req = WorkerRegisterRequest {
            id: "worker-busy".to_string(),
            label: "Busy Worker".to_string(),
            os_type: "android".to_string(),
            ip: "127.0.0.1".to_string(),
            rpc_port: Some(port),
            link_type: "USB-C ADB".to_string(),
            total_ram_mb: 12288.0,
            available_ram_mb: 8192.0,
            vram_free_mb: Some(1024.0),
            temp_c: Some(32.0),
            cpu_usage_pct: Some(15.0),
            gpu_usage_pct: Some(5.0),
            rtt_ms: Some(4.0),
            pkt_loss_pct: Some(0.0),
            native_rpc_ready: Some(true),
            ggml_rpc_opcode_ready: Some(true),
            ggml_rpc_port: Some(port.saturating_add(1000)),
            ..Default::default()
        };

        let initial = registry
            .register_and_verify(base_req.clone(), None)
            .await
            .expect("initial verified registration");
        assert!(initial.bandwidth_mbps > 0.0);

        // Shut down the mock listener so subsequent reverse TCP probes fail immediately.
        stop.store(true, Ordering::Relaxed);
        let _ = TcpStream::connect(("127.0.0.1", port));
        server.join().expect("mock listener thread exited");

        // Heartbeat with updated telemetry triggers busy-probe fallback and refreshes fields.
        let mut updated_req = base_req.clone();
        updated_req.available_ram_mb = 6000.0;
        updated_req.vram_free_mb = Some(2048.0);
        updated_req.temp_c = Some(41.5);
        updated_req.cpu_usage_pct = Some(62.0);
        updated_req.gpu_usage_pct = Some(35.0);
        updated_req.pkt_loss_pct = Some(1.8);
        updated_req.rtt_ms = Some(19.5);
        updated_req.backend_type = Some("CPU (KleidiAI)".to_string());
        updated_req.calibration_score = Some(88);
        let refreshed = registry
            .register_and_verify(updated_req, None)
            .await
            .expect("busy-probe heartbeat fallback should succeed");
        assert_eq!(refreshed.available_ram_mb, 6000.0);
        assert_eq!(refreshed.vram_free_mb, 2048.0);
        assert_eq!(refreshed.temp_c, 41.5);
        assert_eq!(refreshed.cpu_usage_pct, 62.0);
        assert_eq!(refreshed.gpu_usage_pct, 35.0);
        assert_eq!(refreshed.pkt_loss_pct, 1.8);
        assert_eq!(refreshed.rtt_p95_ms, 19.5);
        assert_eq!(refreshed.backend_type.as_deref(), Some("CPU (KleidiAI)"));
        assert_eq!(refreshed.calibration_score, Some(88));
        let meta = registry.active_verified_workers_with_meta().await;
        assert_eq!(
            meta[0].1.as_deref(),
            Some("CPU (KleidiAI)"),
            "backend metadata must survive heartbeat fallback"
        );
        assert_eq!(refreshed.bandwidth_mbps, initial.bandwidth_mbps);
        assert_eq!(refreshed.heartbeat_age_s, 0);

        // Out-of-range available_ram_mb clamps to [1.0, total_ram_mb].
        let mut overflow_req = base_req.clone();
        overflow_req.available_ram_mb = 99_999.0;
        let clamped_hi = registry
            .register_and_verify(overflow_req, None)
            .await
            .expect("overflow heartbeat should clamp");
        assert_eq!(clamped_hi.available_ram_mb, 12288.0);

        let mut underflow_req = base_req.clone();
        underflow_req.safe_cap_mb = Some(2048.0);
        underflow_req.available_ram_mb = 256.0;
        let clamped_safe = registry
            .register_and_verify(underflow_req, None)
            .await
            .expect("underflow heartbeat should clamp to positive available RAM");
        assert_eq!(clamped_safe.available_ram_mb, 256.0);

        let mut zero_req = base_req.clone();
        zero_req.available_ram_mb = 0.0;
        let preserved_non_zero = registry
            .register_and_verify(zero_req, None)
            .await
            .expect("zero available_ram_mb should not drop to 0");
        assert_eq!(preserved_non_zero.available_ram_mb, 256.0);

        // Mismatched port or unverified worker ID must still fail instead of using fallback.
        let mut wrong_port = base_req.clone();
        wrong_port.rpc_port = Some(unused_port);
        assert!(registry
            .register_and_verify(wrong_port, None)
            .await
            .is_err());

        let mut unknown = base_req;
        unknown.id = "unverified-worker".to_string();
        assert!(registry.register_and_verify(unknown, None).await.is_err());
    }

    #[test]
    fn default_secret_is_rejected_for_non_loopback_workers() {
        let lan: SocketAddr = "192.168.1.50:50052".parse().expect("lan addr");
        let loopback: SocketAddr = "127.0.0.1:50052".parse().expect("loopback addr");
        assert!(enforce_non_loopback_secret_policy(lan, DEFAULT_CLUSTER_SECRET).is_err());
        assert!(enforce_non_loopback_secret_policy(lan, "").is_err());
        assert!(enforce_non_loopback_secret_policy(lan, "strong-lan-secret").is_ok());
        assert!(enforce_non_loopback_secret_policy(loopback, DEFAULT_CLUSTER_SECRET).is_ok());
    }

    #[test]
    fn transport_label_prioritizes_rndis_and_ncm_over_usb_and_sets_realistic_rtts() {
        assert_eq!(
            parse_link_transport_label("USB RNDIS"),
            LinkTransport::UsbRndis
        );
        assert_eq!(parse_link_transport_label("ncm0"), LinkTransport::UsbRndis);
        assert_eq!(
            parse_link_transport_label("USB-C Tunnel"),
            LinkTransport::UsbC
        );
        assert_eq!(
            parse_link_transport_label("Ethernet 1G"),
            LinkTransport::Ethernet1G
        );
        assert!((default_transport_rtt_ms(&LinkTransport::UsbC) - 12.0).abs() < 1e-6);
        assert!((default_transport_rtt_ms(&LinkTransport::Ethernet1G) - 0.8).abs() < 1e-6);
    }

    #[test]
    fn skips_system_uid_listening_ports_when_picking_adb_triple() {
        let sample = "\
  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n\
  29: 00000000000000000000000000000000:C388 00000000000000000000000000000000:0000 8A 00000000:00000000 00:00000000 00000000  1001 0 1 0 0 0\n\
  30: 00000000000000000000000000000000:C389 00000000000000000000000000000000:0000 8A 00000000:00000000 00:00000000 00000000  1001 0 1 0 0 0\n\
  31: 0100007F:C387 00000000:0000 0A 00000000:00000000 00:00000000 00000000 10163 0 1 0 0 0\n";
        let busy = parse_proc_net_tcp_busy_ports(sample, Some(10163));
        assert!(busy.contains(&50056));
        assert!(busy.contains(&50057));
        assert!(!busy.contains(&50055));

        let mut used = std::collections::HashSet::new();
        used.insert(50055);
        used.insert(51055);
        used.insert(52055);
        let picked = pick_free_adb_triple(50055, &used, &busy, &std::collections::HashSet::new());
        assert_eq!(picked, 50058);
    }

    #[tokio::test]
    async fn rejects_unsupported_worker_protocol_version() {
        let registry = WorkerRegistry::new("secret".to_string());

        // v10 is too old; master speaks v11 only.
        let mut old_req = browser_request("old-worker", 50055);
        old_req.protocol_version = Some(10);
        let err = registry
            .register_and_verify(old_req, None)
            .await
            .unwrap_err();
        assert!(err.contains("Unsupported worker protocol version 10"));

        // v12 is too new; master does not support it yet.
        let mut new_req = browser_request("new-worker", 50056);
        new_req.protocol_version = Some(12);
        let err = registry
            .register_and_verify(new_req, None)
            .await
            .unwrap_err();
        assert!(err.contains("Unsupported worker protocol version 12"));
    }

    #[tokio::test]
    async fn accepts_supported_worker_protocol_version() {
        let registry = WorkerRegistry::new("secret".to_string());

        let mut v11_req = browser_request("v11-worker", 50055);
        v11_req.protocol_version = Some(11);
        assert!(registry.register_and_verify(v11_req, None).await.is_ok());
    }

    #[tokio::test]
    async fn accepts_missing_protocol_version_for_backward_compat() {
        let registry = WorkerRegistry::new("secret".to_string());

        // Old clients that do not declare a protocol version are still accepted.
        let mut no_ver = browser_request("legacy-worker", 50055);
        no_ver.protocol_version = None;
        assert!(registry.register_and_verify(no_ver, None).await.is_ok());
    }
}
