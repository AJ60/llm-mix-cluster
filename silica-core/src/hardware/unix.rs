//! Real macOS (`darwin`) and BSD/Unix hardware telemetry (zero hardcoded RAM stubs).
//! - macOS: `sysctl`, `vm_stat`, `scutil`, `ps`, and `system_profiler SPDisplaysDataType -json`
//!   plus `llama-server --list-devices` (Metal / Vulkan) and unified-memory UMA fallback.
//! - Other BSD/Unix: `sysctl`, `hostname`, `df -kP .`, and `llama-server --list-devices`.

use super::{
    apply_uma_vram_fallback, probe_llama_local_devices, query_unix_storage_mb, wait_with_timeout,
    HostHardwareSnapshot,
};
use std::process::{Command, Stdio};
use std::time::Duration;

fn run_trimmed(cmd: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(cmd)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()
        .and_then(|child| wait_with_timeout(child, Duration::from_secs(3)))?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

pub(crate) fn query_unix_available_ram_mb() -> f64 {
    if cfg!(target_os = "macos") {
        let total_ram_mb = run_trimmed("sysctl", &["-n", "hw.memsize"])
            .and_then(|s| s.parse::<u64>().ok())
            .map(|b| b as f64 / (1024.0 * 1024.0))
            .unwrap_or(0.0);
        run_trimmed("vm_stat", &[])
            .map(|out| parse_macos_vm_stat_available_mb(&out, total_ram_mb))
            .filter(|v| *v > 0.0)
            .unwrap_or_else(|| (total_ram_mb * 0.5).max(0.0))
    } else {
        let total_ram_mb = run_trimmed("sysctl", &["-n", "hw.physmem"])
            .and_then(|s| s.parse::<u64>().ok())
            .map(|b| b as f64 / (1024.0 * 1024.0))
            .unwrap_or(0.0);
        run_trimmed("sysctl", &["-n", "hw.usermem"])
            .and_then(|s| s.parse::<u64>().ok())
            .map(|b| {
                let avail = b as f64 / (1024.0 * 1024.0);
                if total_ram_mb > 0.0 {
                    avail.clamp(0.0, total_ram_mb)
                } else {
                    avail.max(0.0)
                }
            })
            .unwrap_or_else(|| (total_ram_mb * 0.5).max(0.0))
    }
}

pub fn parse_macos_vm_stat_available_mb(output: &str, total_ram_mb: f64) -> f64 {
    let mut page_size_bytes: f64 = 4096.0;
    let mut free_pages: f64 = 0.0;
    let mut inactive_pages: f64 = 0.0;
    let mut speculative_pages: f64 = 0.0;
    let mut purgeable_pages: f64 = 0.0;

    for raw in output.lines() {
        let line = raw.trim();
        if let Some(rest) = line.strip_prefix("Mach Virtual Memory Statistics:") {
            if let Some(idx) = rest.find("page size of ") {
                let tail = &rest[idx + "page size of ".len()..];
                if let Some(num) = tail
                    .split_whitespace()
                    .next()
                    .and_then(|s| s.parse::<f64>().ok())
                {
                    if num >= 4096.0 {
                        page_size_bytes = num;
                    }
                }
            }
            continue;
        }
        let Some((key, val)) = line.split_once(':') else {
            continue;
        };
        let pages = val
            .trim()
            .trim_end_matches('.')
            .parse::<f64>()
            .unwrap_or(0.0);
        match key.trim() {
            "Pages free" => free_pages = pages,
            "Pages inactive" => inactive_pages = pages,
            "Pages speculative" => speculative_pages = pages,
            "Pages purgeable" => purgeable_pages = pages,
            _ => {}
        }
    }

    let avail_mb = ((free_pages + inactive_pages + speculative_pages + purgeable_pages)
        * page_size_bytes)
        / (1024.0 * 1024.0);
    if total_ram_mb > 0.0 {
        avail_mb.clamp(0.0, total_ram_mb)
    } else {
        avail_mb.max(0.0)
    }
}

pub fn parse_macos_spdisplays_json(json_str: &str) -> Option<(String, f64)> {
    let root: serde_json::Value = serde_json::from_str(json_str).ok()?;
    let displays = root.get("SPDisplaysDataType")?.as_array()?;
    let mut fallback_gpu: Option<(String, f64)> = None;
    for entry in displays {
        let name = entry
            .get("sppci_model")
            .or_else(|| entry.get("_name"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)?;
        let vram_raw = entry
            .get("spdisplays_vram")
            .or_else(|| entry.get("spdisplays_vram_shared"))
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        let vram_mb = parse_mem_mb_label(vram_raw);
        let lower = name.to_ascii_lowercase();
        let metal_supported = entry
            .get("spdisplays_mtlgpufamilysupport")
            .or_else(|| entry.get("spdisplays_metal"))
            .is_some()
            || lower.contains("apple")
            || lower.contains("radeon")
            || lower.contains("intel");
        if metal_supported {
            return Some((name, vram_mb));
        }
        if fallback_gpu.is_none() {
            fallback_gpu = Some((name, vram_mb));
        }
    }
    fallback_gpu
}

fn parse_mem_mb_label(raw: &str) -> f64 {
    let mut parts = raw.split_whitespace();
    let Some(num_str) = parts.next() else {
        return 0.0;
    };
    let Ok(val) = num_str.parse::<f64>() else {
        return 0.0;
    };
    let unit = parts.next().unwrap_or_default().to_ascii_lowercase();
    if unit.starts_with("gb") {
        val * 1024.0
    } else if unit.starts_with("mb") {
        val
    } else {
        0.0
    }
}

fn probe_macos_cpu_usage_pct(cores: u32) -> f64 {
    let Some(raw) = run_trimmed("ps", &["-A", "-o", "%cpu="]) else {
        return 0.0;
    };
    let sum: f64 = raw
        .lines()
        .filter_map(|line| line.trim().parse::<f64>().ok())
        .sum();
    (sum / cores.max(1) as f64).clamp(0.0, 100.0)
}

pub fn probe_unix_hardware() -> HostHardwareSnapshot {
    let cpu_cores = std::thread::available_parallelism()
        .map(|n| n.get() as u32)
        .or_else(|_| {
            run_trimmed("sysctl", &["-n", "hw.physicalcpu"])
                .and_then(|s| s.parse::<u32>().ok())
                .ok_or(())
        })
        .unwrap_or(4);

    if cfg!(target_os = "macos") {
        let total_ram_mb = run_trimmed("sysctl", &["-n", "hw.memsize"])
            .and_then(|s| s.parse::<u64>().ok())
            .map(|b| b as f64 / (1024.0 * 1024.0))
            .unwrap_or(0.0);
        let available_ram_mb = run_trimmed("vm_stat", &[])
            .map(|out| parse_macos_vm_stat_available_mb(&out, total_ram_mb))
            .filter(|v| *v > 0.0)
            .unwrap_or_else(|| (total_ram_mb * 0.5).max(0.0));
        let big_cores = run_trimmed("sysctl", &["-n", "hw.perflevel0.physicalcpu"])
            .and_then(|s| s.parse::<u32>().ok())
            .or_else(|| {
                run_trimmed("sysctl", &["-n", "hw.physicalcpu"]).and_then(|s| s.parse::<u32>().ok())
            })
            .unwrap_or_else(|| (cpu_cores / 2).max(1))
            .min(cpu_cores.max(1));
        let hostname = run_trimmed("scutil", &["--get", "LocalHostName"])
            .or_else(|| run_trimmed("hostname", &[]))
            .or_else(|| std::env::var("HOSTNAME").ok())
            .unwrap_or_else(|| "macos-node".to_string());
        let (storage_total_mb, storage_free_mb) = query_unix_storage_mb();
        let cpu_usage_pct = probe_macos_cpu_usage_pct(cpu_cores);

        let local_gpus = probe_llama_local_devices(None, total_ram_mb);
        let (gpu_name, raw_vram_total, raw_vram_free) = if let Some(dev) = local_gpus.first() {
            (Some(dev.name.clone()), dev.total_mb, dev.free_mb)
        } else if let Some((name, vram_mb)) =
            run_trimmed("system_profiler", &["SPDisplaysDataType", "-json"])
                .and_then(|json| parse_macos_spdisplays_json(&json))
        {
            (Some(name), vram_mb, vram_mb * 0.85)
        } else {
            (None, 0.0, 0.0)
        };
        let (vram_total_mb, vram_free_mb) = apply_uma_vram_fallback(
            gpu_name.as_deref(),
            raw_vram_total,
            raw_vram_free,
            total_ram_mb,
            available_ram_mb,
        );

        return HostHardwareSnapshot {
            os_name: "macos".to_string(),
            arch: std::env::consts::ARCH.to_string(),
            hostname,
            total_ram_mb,
            available_ram_mb,
            vram_total_mb,
            vram_free_mb,
            gpu_name: gpu_name.clone(),
            local_gpus,
            hardware_warnings: if gpu_name.is_none() {
                vec!["No Metal/GPU device reported; using CPU path".to_string()]
            } else {
                Vec::new()
            },
            cpu_cores,
            big_cores,
            cpu_temp_c: 0.0,
            gpu_temp_c: 0.0,
            cpu_usage_pct,
            gpu_usage_pct: 0.0,
            storage_total_mb,
            storage_free_mb,
            is_raspberry_pi: false,
            rpi_throttled_hex: None,
        };
    }

    // Generic BSD / POSIX Unix fallback via sysctl + df
    let total_ram_mb = run_trimmed("sysctl", &["-n", "hw.physmem"])
        .and_then(|s| s.parse::<u64>().ok())
        .map(|b| b as f64 / (1024.0 * 1024.0))
        .unwrap_or(0.0);
    let available_ram_mb = run_trimmed("sysctl", &["-n", "hw.usermem"])
        .and_then(|s| s.parse::<u64>().ok())
        .map(|b| {
            let avail = b as f64 / (1024.0 * 1024.0);
            if total_ram_mb > 0.0 {
                avail.clamp(0.0, total_ram_mb)
            } else {
                avail.max(0.0)
            }
        })
        .unwrap_or_else(|| (total_ram_mb * 0.5).max(0.0));
    let hostname = run_trimmed("hostname", &[])
        .or_else(|| std::env::var("HOSTNAME").ok())
        .unwrap_or_else(|| format!("{}-node", std::env::consts::OS));
    let (storage_total_mb, storage_free_mb) = query_unix_storage_mb();
    let local_gpus = probe_llama_local_devices(None, total_ram_mb);
    let (gpu_name, raw_vram_total, raw_vram_free) = match local_gpus.first() {
        Some(dev) => (Some(dev.name.clone()), dev.total_mb, dev.free_mb),
        None => (None, 0.0, 0.0),
    };
    let (vram_total_mb, vram_free_mb) = apply_uma_vram_fallback(
        gpu_name.as_deref(),
        raw_vram_total,
        raw_vram_free,
        total_ram_mb,
        available_ram_mb,
    );

    HostHardwareSnapshot {
        os_name: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
        hostname,
        total_ram_mb,
        available_ram_mb,
        vram_total_mb,
        vram_free_mb,
        gpu_name: gpu_name.clone(),
        local_gpus,
        hardware_warnings: if gpu_name.is_none() {
            vec!["No GPU devices enumerated; running CPU-only path".to_string()]
        } else {
            Vec::new()
        },
        cpu_cores,
        big_cores: (cpu_cores / 2).max(1).min(cpu_cores.max(1)),
        cpu_temp_c: 0.0,
        gpu_temp_c: 0.0,
        cpu_usage_pct: 0.0,
        gpu_usage_pct: 0.0,
        storage_total_mb,
        storage_free_mb,
        is_raspberry_pi: false,
        rpi_throttled_hex: None,
    }
}
