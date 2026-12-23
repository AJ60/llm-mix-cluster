#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tauri::{
    menu::{Menu, MenuItemBuilder},
    tray::TrayIconBuilder,
    Manager,
};

#[cfg(unix)]
use std::os::unix::process::CommandExt;
#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(unix)]
extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}

const MAX_LOG_BYTES: u64 = 5 * 1024 * 1024;
const MAX_HEALTH_RESPONSE_BYTES: usize = 64 * 1024;

/// Owns the spawned `clusterd` sidecar so it is killed when the app exits.
struct Sidecar(Mutex<Option<Child>>);

/// Resolve the sidecar binary explicitly. Prefer `SILICA_CLUSTERD_PATH`, then a
/// sibling of the desktop executable, then the bundled resource directory.
/// Never fall back to an arbitrary binary found on `PATH`.
fn find_clusterd(resource_dir: Option<&Path>) -> Result<PathBuf, String> {
    if let Ok(p) = std::env::var("SILICA_CLUSTERD_PATH") {
        let pb = PathBuf::from(&p);
        if pb.exists() {
            return Ok(pb);
        }
        return Err(format!(
            "SILICA_CLUSTERD_PATH points to a missing file: {}",
            pb.display()
        ));
    }
    let names: &[&str] = if cfg!(windows) {
        &["clusterd.exe", "clusterd"]
    } else {
        &["clusterd"]
    };
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for name in names {
                let cand = dir.join(name);
                if cand.exists() {
                    return Ok(cand);
                }
            }
        }
    }
    if let Some(dir) = resource_dir {
        for name in names {
            let cand = dir.join(name);
            if cand.exists() {
                return Ok(cand);
            }
        }
        let bundled = dir.join("binaries").join(names[0]);
        if bundled.exists() {
            return Ok(bundled);
        }
    }
    Err(
        "clusterd sidecar not found (checked SILICA_CLUSTERD_PATH, executable dir, and resource dir); bundle it with Tauri resources or set SILICA_CLUSTERD_PATH"
            .to_string(),
    )
}

fn parse_health_response(reply: &str) -> bool {
    let status_ok = reply
        .lines()
        .next()
        .map(|line| line.contains(" 200 "))
        .unwrap_or(false);
    status_ok && reply.contains("Silica Cluster")
}

fn resolve_clusterd_port(raw: Option<&str>) -> Result<u16, String> {
    let Some(val) = raw else {
        return Ok(3000);
    };
    let trimmed = val.trim();
    if trimmed.is_empty() {
        return Ok(3000);
    }
    let parsed: u16 = trimmed
        .parse()
        .map_err(|_| format!("invalid SILICA_CLUSTERD_PORT value: {:?}", val))?;
    if parsed == 0 {
        return Err("SILICA_CLUSTERD_PORT=0 is not supported (ephemeral port cannot be pinned for WebView navigation)".to_string());
    }
    Ok(parsed)
}

fn wait_healthy<F>(port: u16, timeout: Duration, mut child_exited: F) -> bool
where
    F: FnMut() -> Option<std::process::ExitStatus>,
{
    let start = Instant::now();
    while start.elapsed() < timeout {
        if let Some(status) = child_exited() {
            eprintln!(
                "[silica-desktop] clusterd exited early with status {} before becoming healthy on 127.0.0.1:{}",
                status, port
            );
            return false;
        }
        if let Ok(mut stream) = TcpStream::connect(("127.0.0.1", port)) {
            let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
            let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));
            if stream
                .write_all(b"GET /health HTTP/1.0\r\nHost: 127.0.0.1\r\n\r\n")
                .is_ok()
            {
                let mut buf = Vec::with_capacity(1024);
                let mut chunk = [0u8; 1024];
                while buf.len() < MAX_HEALTH_RESPONSE_BYTES {
                    match stream.read(&mut chunk) {
                        Ok(0) => break,
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                        Err(_) => break,
                    }
                }
                // Re-check child liveness so a pre-existing server cannot mask a failed spawn.
                if let Some(status) = child_exited() {
                    eprintln!(
                        "[silica-desktop] clusterd exited early with status {} while probing 127.0.0.1:{}",
                        status, port
                    );
                    return false;
                }
                let reply = String::from_utf8_lossy(&buf);
                if parse_health_response(&reply) {
                    return true;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    false
}

fn resolve_log_path(log_dir: Option<PathBuf>) -> PathBuf {
    let dir = log_dir.unwrap_or_else(|| std::env::temp_dir().join("silica-desktop"));
    let _ = std::fs::create_dir_all(&dir);
    dir.join("clusterd.log")
}

fn sidecar_log_file(log_path: &Path) -> Option<std::fs::File> {
    if let Ok(meta) = std::fs::metadata(log_path) {
        if meta.len() >= MAX_LOG_BYTES {
            let rotated = log_path.with_extension("log.prev");
            let _ = std::fs::rename(log_path, rotated);
        }
    }
    OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)
        .ok()
}

fn spawn_clusterd(
    resource_dir: Option<&Path>,
    log_path: &Path,
    port: u16,
) -> Result<Child, String> {
    let bin = find_clusterd(resource_dir)?;
    let mut cmd = Command::new(&bin);
    cmd.arg("--bind")
        .arg("127.0.0.1")
        .arg("--port")
        .arg(port.to_string())
        .stdin(Stdio::null());
    #[cfg(unix)]
    {
        // Put clusterd in its own process group so shutdown can signal llama-server grandchildren too.
        cmd.process_group(0);
    }
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    if let Some(log) = sidecar_log_file(log_path) {
        if let (Ok(out), Ok(err)) = (log.try_clone(), log.try_clone()) {
            cmd.stdout(Stdio::from(out)).stderr(Stdio::from(err));
        } else {
            cmd.stdout(Stdio::null()).stderr(Stdio::null());
        }
    } else {
        cmd.stdout(Stdio::null()).stderr(Stdio::null());
    }
    cmd.spawn()
        .map_err(|e| format!("failed to spawn clusterd ({}): {}", bin.display(), e))
}

fn terminate_sidecar(child: &mut Child) {
    #[cfg(unix)]
    {
        let pgid = -(child.id() as i32);
        unsafe {
            // SIGTERM the whole process group first so clusterd and llama-server exit gracefully.
            let _ = kill(pgid, 15);
        }
        let deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < deadline {
            if matches!(child.try_wait(), Ok(Some(_))) {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        unsafe {
            // SIGKILL fallback if any process in the group ignored SIGTERM.
            let _ = kill(pgid, 9);
        }
        let _ = child.wait();
        return;
    }
    #[cfg(windows)]
    {
        // `Child::kill` only terminates clusterd; any llama-server grandchild
        // would survive. taskkill /T walks the whole process tree.
        let pid = child.id().to_string();
        let _ = Command::new("taskkill")
            .args(["/PID", &pid, "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(not(unix))]
    {
        let _ = child.kill();
        let _ = child.wait();
    }
}

fn main() {
    // Single-instance guard: hold a loopback listener for the lifetime of the app.
    // A second launch fails to bind and exits before spawning a duplicate sidecar.
    let _instance_guard = match TcpListener::bind(("127.0.0.1", 39123)) {
        Ok(listener) => listener,
        Err(err) => {
            eprintln!(
                "[silica-desktop] could not bind single-instance lock on 127.0.0.1:39123 ({}); \
                 another Silica Cluster desktop instance may already be running or another process holds port 39123",
                err
            );
            return;
        }
    };

    let raw_port = std::env::var("SILICA_CLUSTERD_PORT").ok();
    let port = match resolve_clusterd_port(raw_port.as_deref()) {
        Ok(p) => p,
        Err(err) => {
            eprintln!("[silica-desktop] {}", err);
            std::process::exit(1);
        }
    };

    tauri::Builder::default()
        .setup(move |app| {
            let resource_dir = app.path().resource_dir().ok();
            let log_path = resolve_log_path(app.path().app_log_dir().ok());
            let open = MenuItemBuilder::with_id("open", "Open Silica Cluster").build(app)?;
            let status = MenuItemBuilder::with_id(
                "status",
                format!("Engine starting — 127.0.0.1:{}", port),
            )
            .enabled(false)
            .build(app)?;
            let quit = MenuItemBuilder::with_id("quit", "Quit").build(app)?;
            let menu = Menu::with_items(app, &[&open, &status, &quit])?;
            let mut tray_builder = TrayIconBuilder::new()
                .menu(&menu)
                .tooltip("Silica Cluster")
                .on_menu_event(move |app, event| match event.id().as_ref() {
                    "open" => {
                        if let Some(w) = app.get_webview_window("main") {
                            let _ = w.show();
                            let _ = w.set_focus();
                        }
                    }
                    "quit" => app.exit(0),
                    _ => {}
                });
            if let Some(icon) = app.default_window_icon() {
                tray_builder = tray_builder.icon(icon.clone());
            }
            let _tray = tray_builder.build(app)?;

            let spawn_result = spawn_clusterd(resource_dir.as_deref(), &log_path, port);
            let child = match spawn_result {
                Ok(child) => Some(child),
                Err(err) => {
                    eprintln!("[silica-desktop] {}", err);
                    let _ = status.set_text("Engine failed to start — see logs");
                    None
                }
            };
            let spawned = child.is_some();
            app.manage(Sidecar(Mutex::new(child)));

            if spawned {
                let handle = app.handle().clone();
                let status_item = status.clone();
                let log_display = log_path.display().to_string();
                // Wait for the engine off the main thread so the window/tray paint immediately.
                std::thread::spawn(move || {
                    let probe_handle = handle.clone();
                    let healthy = wait_healthy(port, Duration::from_secs(20), || {
                        let state = probe_handle.state::<Sidecar>();
                        let mut guard = state.0.lock().unwrap_or_else(|e| e.into_inner());
                        guard.as_mut().and_then(|c| c.try_wait().ok().flatten())
                    });
                    if !healthy {
                        let _ = status_item.set_text(format!(
                            "Engine unhealthy — 127.0.0.1:{}",
                            port
                        ));
                        eprintln!(
                            "[silica-desktop] warning: clusterd did not open 127.0.0.1:{} within 20s (see {} for logs)",
                            port, log_display
                        );
                        return;
                    }
                    let _ = status_item.set_text(format!("Engine ready — 127.0.0.1:{}", port));
                    if let Some(w) = handle.get_webview_window("main") {
                        if let Ok(url) =
                            format!("http://127.0.0.1:{}", port).parse::<tauri::Url>()
                        {
                            let _ = w.navigate(url);
                        }
                    }
                });
            }
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("failed to build tauri app")
        .run(|app, event| {
            if matches!(
                event,
                tauri::RunEvent::ExitRequested { .. } | tauri::RunEvent::Exit
            ) {
                let state = app.state::<Sidecar>();
                let mut guard = state.0.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(mut child) = guard.take() {
                    terminate_sidecar(&mut child);
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_health_response_handles_long_headers_and_rejects_errors() {
        let padding = "X-Pad: ".to_string() + &"a".repeat(700) + "\r\n";
        let ok = format!(
            "HTTP/1.0 200 OK\r\n{}Content-Type: text/plain\r\n\r\nSilica Cluster OK",
            padding
        );
        assert!(parse_health_response(&ok));
        assert!(!parse_health_response(
            "HTTP/1.0 503 Service Unavailable\r\n\r\nSilica Cluster"
        ));
        assert!(!parse_health_response(
            "HTTP/1.0 200 OK\r\n\r\nOther Server"
        ));
    }

    #[test]
    fn find_clusterd_errors_when_missing_from_all_locations() {
        let dir = std::env::temp_dir().join(format!("silica-tauri-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let res = find_clusterd(Some(&dir));
        // Only assert failure when no override or sibling clusterd binary exists.
        if std::env::var("SILICA_CLUSTERD_PATH").is_err() {
            assert!(res.is_err());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_clusterd_port_rejects_zero_and_invalid_values() {
        assert_eq!(resolve_clusterd_port(None).unwrap(), 3000);
        assert_eq!(resolve_clusterd_port(Some("")).unwrap(), 3000);
        assert_eq!(resolve_clusterd_port(Some("4321")).unwrap(), 4321);
        assert!(resolve_clusterd_port(Some("0")).is_err());
        assert!(resolve_clusterd_port(Some("not-a-port")).is_err());
    }
}
