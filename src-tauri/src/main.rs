#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tauri::{Manager, menu::{Menu, MenuItemBuilder}, tray::TrayIconBuilder};

/// Owns the spawned `clusterd` sidecar so it is killed when the app exits.
struct Sidecar(Mutex<Option<Child>>);

fn find_clusterd() -> PathBuf {
    if let Ok(p) = std::env::var("SILICA_CLUSTERD_PATH") {
        let pb = PathBuf::from(&p);
        if pb.exists() {
            return pb;
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for name in ["clusterd.exe", "clusterd"] {
                let cand = dir.join(name);
                if cand.exists() {
                    return cand;
                }
            }
        }
    }
    PathBuf::from(if cfg!(windows) { "clusterd.exe" } else { "clusterd" })
}

fn wait_healthy(child: &mut Option<Child>, port: u16, timeout: Duration) -> bool {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if let Some(c) = child.as_mut() {
            if matches!(c.try_wait(), Ok(Some(_))) {
                return false;
            }
        } else {
            return false;
        }
        if let Ok(mut stream) = TcpStream::connect(("127.0.0.1", port)) {
            let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
            let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));
            if stream
                .write_all(b"GET /health HTTP/1.0\r\nHost: 127.0.0.1\r\n\r\n")
                .is_ok()
            {
                let mut buf = [0u8; 512];
                if let Ok(n) = stream.read(&mut buf) {
                    let reply = String::from_utf8_lossy(&buf[..n]);
                    if reply.contains("200 OK") && reply.contains("Silica Cluster") {
                        return true;
                    }
                }
            }
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    false
}

fn main() {
    let port: u16 = std::env::var("SILICA_CLUSTERD_PORT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(3000);

    let bin = find_clusterd();
    let mut cmd = Command::new(&bin);
    cmd.arg("--port")
        .arg(port.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let spawned = cmd.spawn();

    let mut child = match spawned {
        Ok(c) => {
            eprintln!("[silica-desktop] spawned clusterd at {} --port {}", bin.display(), port);
            Some(c)
        }
        Err(e) => {
            eprintln!("[silica-desktop] failed to spawn clusterd ({}): {}", bin.display(), e);
            None
        }
    };

    let healthy = wait_healthy(&mut child, port, Duration::from_secs(15));
    if child.is_some() && !healthy {
        eprintln!("[silica-desktop] warning: clusterd did not open 127.0.0.1:{} within 15s", port);
    }

    tauri::Builder::default()
        .manage(Sidecar(Mutex::new(child)))
        .setup(move |app| {
            if healthy {
                if let Some(w) = app.get_webview_window("main") {
                    if let Ok(url) = format!("http://127.0.0.1:{}", port).parse::<tauri::Url>() {
                        let _ = w.navigate(url);
                    }
                }
            }
            let status_label = if healthy {
                format!("Engine online · 127.0.0.1:{}", port)
            } else {
                "Engine offline".to_string()
            };
            let open = MenuItemBuilder::with_id("open", "Open Silica Cluster").build(app)?;
            let status = MenuItemBuilder::with_id("status", status_label).enabled(false).build(app)?;
            let quit = MenuItemBuilder::with_id("quit", "Quit").build(app)?;
            let menu = Menu::with_items(app, &[&open, &status, &quit])?;
            let _tray = TrayIconBuilder::new()
                .icon(app.default_window_icon().unwrap().clone())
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
                })
                .build(app)?;
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("failed to build tauri app")
        .run(|app, event| {
            if let tauri::RunEvent::ExitRequested { .. } = event {
                let state = app.state::<Sidecar>();
                let mut guard = state.0.lock().unwrap();
                if let Some(mut child) = guard.take() {
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
        });
}
