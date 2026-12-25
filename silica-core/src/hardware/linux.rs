//! Real Linux & ARM64 Edge SBC hardware telemetry:
//! - `/proc/meminfo` (MemTotal / MemAvailable, ignoring swap/zram)
//! - `/sys/class/thermal/thermal_zone*/temp`
//! - CPU big-core detection via `cpuinfo_max_freq`
//! - Raspberry Pi `vcgencmd measure_temp` & `get_throttled`
//! - Real NVIDIA NVML (`nvidia-smi`) or Vulkan (`vulkaninfo`) VRAM query

use super::HostHardwareSnapshot;
use std::fs;
use std::process::{Command, Stdio};
use std::time::Duration;

pub(crate) fn read_proc_meminfo() -> (f64, f64) {
    let Ok(content) = fs::read_to_string("/proc/meminfo") else {
        return (0.0, 0.0);
    };
    let mut total_kb = 0.0f64;
    let mut avail_kb = 0.0f64;
    for line in content.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            total_kb = rest
                .split_whitespace()
                .next()
                .and_then(|s| s.parse::<f64>().ok())
                .unwrap_or(0.0);
        } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
            avail_kb = rest
                .split_whitespace()
                .next()
                .and_then(|s| s.parse::<f64>().ok())
                .unwrap_or(0.0);
        }
    }
    (total_kb / 1024.0, avail_kb / 1024.0)
}

fn read_sys_thermal_c() -> f64 {
    let mut max_c = 0.0f64;
    if let Ok(entries) = fs::read_dir("/sys/class/thermal") {
        for entry in entries.flatten() {
            let name = entry.file_name();
            if !name.to_string_lossy().starts_with("thermal_zone") {
                continue;
            }
            let temp_path = entry.path().join("temp");
            if let Ok(raw) = fs::read_to_string(temp_path) {
                if let Ok(milli_c) = raw.trim().parse::<f64>() {
                    let c = if milli_c > 200.0 {
                        milli_c / 1000.0
                    } else {
                        milli_c
                    };
                    if c > 15.0 && c < 120.0 && c > max_c {
                        max_c = c;
                    }
                }
            }
        }
    }
    max_c
}

fn detect_big_core_count(total_cores: u32) -> u32 {
    let mut freqs = Vec::new();
    for i in 0..total_cores {
        let path = format!("/sys/devices/system/cpu/cpu{}/cpufreq/cpuinfo_max_freq", i);
        if let Ok(raw) = fs::read_to_string(path) {
            if let Ok(khz) = raw.trim().parse::<u64>() {
                freqs.push(khz);
            }
        }
    }
    if freqs.is_empty() {
        return (total_cores / 2).max(1).min(total_cores.max(1));
    }
    let max_freq = *freqs.iter().max().unwrap_or(&0);
    let threshold = (max_freq as f64 * 0.85) as u64;
    let big = freqs.iter().filter(|&&f| f >= threshold).count() as u32;
    big.max(1)
}

fn probe_nvidia_gpus() -> Vec<(String, f64, f64, f64, f64)> {
    let Some(out) = Command::new("nvidia-smi")
        .args([
            "--query-gpu=name,memory.total,memory.free,temperature.gpu,utilization.gpu",
            "--format=csv,noheader,nounits",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()
        .and_then(|child| super::wait_with_timeout(child, Duration::from_secs(3)))
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    let mut gpus = Vec::new();
    for raw in String::from_utf8_lossy(&out.stdout).lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let parts: Vec<&str> = line.split(',').map(|s| s.trim()).collect();
        if parts.len() < 5 {
            continue;
        }
        let (Ok(total_mb), Ok(free_mb)) = (parts[1].parse::<f64>(), parts[2].parse::<f64>()) else {
            continue;
        };
        gpus.push((
            parts[0].to_string(),
            total_mb,
            free_mb,
            parts[3].parse::<f64>().unwrap_or(0.0),
            parts[4].parse::<f64>().unwrap_or(0.0),
        ));
    }
    gpus
}

fn probe_rpi_vcgencmd() -> (bool, Option<f64>, Option<String>) {
    let model = fs::read_to_string("/proc/device-tree/model").unwrap_or_default();
    let is_pi = model.to_ascii_lowercase().contains("raspberry pi");
    if !is_pi {
        return (false, None, None);
    }
    let temp = Command::new("vcgencmd")
        .arg("measure_temp")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()
        .and_then(|child| super::wait_with_timeout(child, Duration::from_secs(2)))
        .filter(|o| o.status.success())
        .and_then(|o| {
            let s = String::from_utf8_lossy(&o.stdout);
            s.split('=')
                .nth(1)?
                .split('\'')
                .next()?
                .trim()
                .parse::<f64>()
                .ok()
        });
    let throttled = Command::new("vcgencmd")
        .arg("get_throttled")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()
        .and_then(|child| super::wait_with_timeout(child, Duration::from_secs(2)))
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
    (true, temp, throttled)
}

fn query_linux_cpu_usage_pct() -> f64 {
    static PREV_SAMPLE: std::sync::OnceLock<std::sync::Mutex<Option<(u64, u64)>>> =
        std::sync::OnceLock::new();
    fn sample() -> Option<(u64, u64)> {
        let content = fs::read_to_string("/proc/stat").ok()?;
        let line = content.lines().find(|line| line.starts_with("cpu "))?;
        let values: Vec<u64> = line[4..]
            .split_whitespace()
            .filter_map(|v| v.parse::<u64>().ok())
            .collect();
        if values.len() < 5 {
            return None;
        }
        let total = values.iter().sum();
        let idle = values[3] + values[4];
        Some((total, idle))
    }
    let Some((total_now, idle_now)) = sample() else {
        return 0.0;
    };
    let slot = PREV_SAMPLE.get_or_init(|| std::sync::Mutex::new(None));
    let mut guard = slot.lock().unwrap_or_else(|e| e.into_inner());
    let prev = guard.replace((total_now, idle_now));
    drop(guard);
    let Some((total_prev, idle_prev)) = prev else {
        return 0.0;
    };
    let total = total_now.saturating_sub(total_prev);
    let idle = idle_now.saturating_sub(idle_prev);
    if total == 0 {
        return 0.0;
    }
    ((1.0 - idle as f64 / total as f64) * 100.0).clamp(0.0, 100.0)
}

fn read_hwmon_temp_in_dir(dir: &std::path::Path) -> f64 {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0.0;
    };
    let mut best = 0.0f64;
    for entry in entries.flatten() {
        let path = entry.path().join("hwmon");
        let Ok(hwmons) = fs::read_dir(path) else {
            continue;
        };
        for hw in hwmons.flatten() {
            for idx in 1..=3 {
                let tfile = hw.path().join(format!("temp{}_input", idx));
                if let Ok(raw) = fs::read_to_string(tfile) {
                    if let Ok(milli) = raw.trim().parse::<f64>() {
                        let c = if milli > 200.0 { milli / 1000.0 } else { milli };
                        if c > 10.0 && c < 125.0 && c > best {
                            best = c;
                        }
                    }
                }
            }
        }
    }
    best
}

fn probe_amd_drm_gpu(fallback_name: Option<&str>) -> Option<(String, f64, f64, f64, f64)> {
    let entries = fs::read_dir("/sys/class/drm").ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if !name_str.starts_with("card") || name_str.contains('-') {
            continue;
        }
        let dev_dir = entry.path().join("device");
        let Ok(tot_raw) = fs::read_to_string(dev_dir.join("mem_info_vram_total")) else {
            continue;
        };
        let Ok(total_bytes) = tot_raw.trim().parse::<u64>() else {
            continue;
        };
        if total_bytes == 0 {
            continue;
        }
        let used_bytes = fs::read_to_string(dev_dir.join("mem_info_vram_used"))
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(0);
        let busy_pct = fs::read_to_string(dev_dir.join("gpu_busy_percent"))
            .ok()
            .and_then(|s| s.trim().parse::<f64>().ok())
            .unwrap_or(0.0);
        let temp_c = read_hwmon_temp_in_dir(&dev_dir);
        let total_mb = total_bytes as f64 / (1024.0 * 1024.0);
        let free_mb = total_bytes.saturating_sub(used_bytes) as f64 / (1024.0 * 1024.0);
        let gpu_label = fallback_name
            .filter(|s| !s.trim().is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| "AMD Radeon / ROCm GPU".to_string());
        return Some((gpu_label, total_mb, free_mb, temp_c, busy_pct));
    }
    None
}

fn query_linux_storage_mb() -> (f64, f64) {
    super::query_unix_storage_mb()
}

pub fn probe_linux_hardware() -> HostHardwareSnapshot {
    let (total_ram_mb, available_ram_mb) = read_proc_meminfo();
    let cpu_cores = std::thread::available_parallelism()
        .map(|n| n.get() as u32)
        .unwrap_or(4);
    let big_cores = detect_big_core_count(cpu_cores);
    let (is_pi, pi_temp, pi_throttled) = probe_rpi_vcgencmd();
    let cpu_temp_c = pi_temp.unwrap_or_else(read_sys_thermal_c);
    let cpu_usage_pct = query_linux_cpu_usage_pct();
    let (storage_total_mb, storage_free_mb) = query_linux_storage_mb();
    let hostname = fs::read_to_string("/etc/hostname")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            std::env::var("HOSTNAME")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| "linux-node".to_string());

    let mut local_gpus = super::probe_llama_local_devices(None, total_ram_mb);
    let nvidia_gpus = probe_nvidia_gpus();
    if local_gpus.is_empty() && !nvidia_gpus.is_empty() {
        local_gpus = nvidia_gpus
            .iter()
            .enumerate()
            .map(|(i, (name, tot, free, _, _))| super::LocalGpuDevice {
                dev_id: format!("CUDA{}", i),
                name: name.clone(),
                is_discrete: true,
                total_mb: *tot,
                free_mb: *free,
            })
            .collect();
    }
    let best_nvidia = nvidia_gpus.iter().max_by(|a, b| {
        a.2.partial_cmp(&b.2)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
    });
    let first_dev_name = local_gpus.first().map(|d| d.name.as_str());
    let (gpu_name, vram_total_mb, vram_free_mb, gpu_temp_c, gpu_usage_pct) = match best_nvidia {
        Some((name, tot, free, temp, util)) => (Some(name.clone()), *tot, *free, *temp, *util),
        None => match probe_amd_drm_gpu(first_dev_name) {
            Some((name, tot, free, temp, util)) => (Some(name), tot, free, temp, util),
            None => match local_gpus.first() {
                Some(dev) => (Some(dev.name.clone()), dev.total_mb, dev.free_mb, 0.0, 0.0),
                None => (None, 0.0, 0.0, 0.0, 0.0),
            },
        },
    };
    // UMA/APU devices (e.g. AMD Radeon 780M) share system memory and often report 0 dedicated
    // VRAM. Fall back to a fraction of system RAM so the planner treats them as GPU workers
    // instead of silently degrading them to the CPU/NEON path.
    let (vram_total_mb, vram_free_mb) = super::apply_uma_vram_fallback(
        gpu_name.as_deref(),
        vram_total_mb,
        vram_free_mb,
        total_ram_mb,
        available_ram_mb,
    );

    HostHardwareSnapshot {
        os_name: "linux".to_string(),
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
        big_cores,
        cpu_temp_c,
        gpu_temp_c,
        cpu_usage_pct,
        gpu_usage_pct,
        storage_total_mb,
        storage_free_mb,
        is_raspberry_pi: is_pi,
        rpi_throttled_hex: pi_throttled,
    }
}
