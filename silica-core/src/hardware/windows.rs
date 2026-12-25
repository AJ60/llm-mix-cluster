//! Real Windows hardware telemetry & Windows Job Object child-process lifecycle guard.
//! Uses `GlobalMemoryStatusEx` for real RAM and `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`
//! so child `llama-server` / `rpc-server` processes never survive crashes or exits.

use super::HostHardwareSnapshot;
use std::mem::{size_of, zeroed};
use std::os::windows::io::AsRawHandle;
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, HANDLE};
use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::GetSystemTimes;

pub struct WindowsJobGuard {
    handle: HANDLE,
}

unsafe impl Send for WindowsJobGuard {}
unsafe impl Sync for WindowsJobGuard {}

impl WindowsJobGuard {
    pub fn new() -> Result<Self, String> {
        unsafe {
            let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if handle.is_null() {
                return Err("CreateJobObjectW failed".to_string());
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const _,
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if ok == 0 {
                CloseHandle(handle);
                return Err("SetInformationJobObject(KILL_ON_JOB_CLOSE) failed".to_string());
            }
            Ok(Self { handle })
        }
    }

    pub fn assign_child(&self, child: &Child) -> Result<(), String> {
        unsafe {
            let proc_handle = child.as_raw_handle() as HANDLE;
            let ok = AssignProcessToJobObject(self.handle, proc_handle);
            if ok == 0 {
                Err("AssignProcessToJobObject failed".to_string())
            } else {
                Ok(())
            }
        }
    }
}

impl Drop for WindowsJobGuard {
    fn drop(&mut self) {
        unsafe {
            if !self.handle.is_null() {
                CloseHandle(self.handle);
            }
        }
    }
}

pub(crate) fn query_windows_ram_mb() -> (f64, f64) {
    unsafe {
        let mut status: MEMORYSTATUSEX = zeroed();
        status.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
        if GlobalMemoryStatusEx(&mut status) != 0 {
            let total_mb = status.ullTotalPhys as f64 / (1024.0 * 1024.0);
            let avail_mb = status.ullAvailPhys as f64 / (1024.0 * 1024.0);
            (total_mb, avail_mb)
        } else {
            (0.0, 0.0)
        }
    }
}

fn probe_nvidia_gpus() -> Vec<(String, f64, f64, f64, f64)> {
    let mut cmd = Command::new("nvidia-smi");
    cmd.args([
        "--query-gpu=name,memory.total,memory.free,temperature.gpu,utilization.gpu",
        "--format=csv,noheader,nounits",
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::null());
    super::apply_no_window(&mut cmd);
    let Some(out) = cmd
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

fn filetime_ticks(value: &FILETIME) -> u64 {
    ((value.dwHighDateTime as u64) << 32) | value.dwLowDateTime as u64
}

fn query_windows_cpu_usage_pct() -> f64 {
    static PREV_SAMPLE: OnceLock<Mutex<Option<(u64, u64, u64)>>> = OnceLock::new();
    let sample = PREV_SAMPLE.get_or_init(|| Mutex::new(None));
    unsafe {
        let mut idle_ft: FILETIME = zeroed();
        let mut kernel_ft: FILETIME = zeroed();
        let mut user_ft: FILETIME = zeroed();
        if GetSystemTimes(&mut idle_ft, &mut kernel_ft, &mut user_ft) == 0 {
            return 0.0;
        }
        let idle_now = filetime_ticks(&idle_ft);
        let kernel_now = filetime_ticks(&kernel_ft);
        let user_now = filetime_ticks(&user_ft);
        let mut guard = sample.lock().unwrap_or_else(|e| e.into_inner());
        let prev = guard.replace((idle_now, kernel_now, user_now));
        drop(guard);
        let Some((idle_prev, kernel_prev, user_prev)) = prev else {
            return 0.0;
        };
        let idle = idle_now.saturating_sub(idle_prev);
        let kernel = kernel_now.saturating_sub(kernel_prev);
        let user = user_now.saturating_sub(user_prev);
        let system = kernel.saturating_add(user);
        if system == 0 {
            return 0.0;
        }
        ((1.0 - idle as f64 / system as f64) * 100.0).clamp(0.0, 100.0)
    }
}

fn query_windows_storage_mb() -> (f64, f64) {
    let root = std::env::current_dir()
        .ok()
        .and_then(|cwd| {
            let s = cwd.to_string_lossy().into_owned();
            if s.len() >= 2 && s.as_bytes()[1] == b':' {
                Some(format!("{}\\", &s[..2]))
            } else {
                None
            }
        })
        .unwrap_or_else(|| {
            let drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".to_string());
            format!("{}\\", drive.trim_end_matches('\\'))
        });
    let wide: Vec<u16> = root.encode_utf16().chain(Some(0)).collect();
    unsafe {
        let mut free_available = 0u64;
        let mut total_bytes = 0u64;
        let mut total_free = 0u64;
        if GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut free_available,
            &mut total_bytes,
            &mut total_free,
        ) == 0
        {
            return (0.0, 0.0);
        }
        let mb = 1024.0 * 1024.0;
        (total_bytes as f64 / mb, free_available as f64 / mb)
    }
}

fn query_windows_cpu_temp_c() -> f64 {
    use std::sync::atomic::{AtomicBool, Ordering};
    static CACHE: OnceLock<Mutex<(Instant, f64)>> = OnceLock::new();
    static REFRESHING: AtomicBool = AtomicBool::new(false);
    let cache = CACHE.get_or_init(|| Mutex::new((Instant::now() - Duration::from_secs(60), 0.0)));
    let (stale, cached_temp) = match cache.lock() {
        Ok(guard) => (guard.0.elapsed() >= Duration::from_secs(10), guard.1),
        Err(poison) => {
            let guard = poison.into_inner();
            (guard.0.elapsed() >= Duration::from_secs(10), guard.1)
        }
    };
    if stale
        && REFRESHING
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    {
        // Refresh thermal zone via PowerShell off the request path so /api/cluster/state
        // and /api/cluster/calibrate never stall 400-800ms on PowerShell startup.
        std::thread::spawn(move || {
            let mut cmd = Command::new("powershell");
            cmd.stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-Command",
                    "(Get-CimInstance -Namespace root/cimv2 -ClassName Win32_PerfFormattedData_Counters_ThermalZoneInformation -ErrorAction SilentlyContinue | Select-Object -First 1).HighPrecisionTemperature",
                ]);
            super::apply_no_window(&mut cmd);
            let output = cmd
                .spawn()
                .ok()
                .and_then(|child| super::wait_with_timeout(child, Duration::from_secs(3)));
            let temp_c = match output {
                Some(out) if out.status.success() => {
                    let text = String::from_utf8_lossy(&out.stdout);
                    text.trim()
                        .parse::<f64>()
                        .ok()
                        .map(|tenths_k| (tenths_k / 10.0) - 273.15)
                        .filter(|c| *c > 0.0 && *c < 130.0)
                        .unwrap_or(0.0)
                }
                _ => 0.0,
            };
            let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
            *guard = (Instant::now(), temp_c);
            REFRESHING.store(false, Ordering::Release);
        });
    }
    cached_temp
}

pub fn probe_windows_hardware() -> HostHardwareSnapshot {
    let (total_ram_mb, available_ram_mb) = query_windows_ram_mb();
    let cpu_cores = std::thread::available_parallelism()
        .map(|n| n.get() as u32)
        .unwrap_or(4);
    let hostname = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "windows-node".to_string());
    let (storage_total_mb, storage_free_mb) = query_windows_storage_mb();
    let cpu_usage_pct = query_windows_cpu_usage_pct();
    let cpu_temp_c = query_windows_cpu_temp_c();
    let (mut local_gpus, nvidia_gpus) = std::thread::scope(|scope| {
        let dev_handle = scope.spawn(|| super::probe_llama_local_devices(None, total_ram_mb));
        let nv_handle = scope.spawn(probe_nvidia_gpus);
        (
            dev_handle.join().unwrap_or_default(),
            nv_handle.join().unwrap_or_default(),
        )
    });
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
    let (gpu_name, vram_total_mb, vram_free_mb, gpu_temp_c, gpu_usage_pct) = match best_nvidia {
        Some((name, tot, free, temp, util)) => (Some(name.clone()), *tot, *free, *temp, *util),
        None => match local_gpus.first() {
            Some(dev) => (Some(dev.name.clone()), dev.total_mb, dev.free_mb, 0.0, 0.0),
            None => (None, 0.0, 0.0, 0.0, 0.0),
        },
    };
    // UMA/APU devices share system memory and often report 0 dedicated VRAM. Fall back to a
    // fraction of system RAM so the planner treats them as GPU workers.
    let (vram_total_mb, vram_free_mb) = super::apply_uma_vram_fallback(
        gpu_name.as_deref(),
        vram_total_mb,
        vram_free_mb,
        total_ram_mb,
        available_ram_mb,
    );

    HostHardwareSnapshot {
        os_name: "windows".to_string(),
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
        cpu_temp_c,
        gpu_temp_c,
        cpu_usage_pct,
        gpu_usage_pct,
        storage_total_mb,
        storage_free_mb,
        is_raspberry_pi: false,
        rpi_throttled_hex: None,
    }
}
