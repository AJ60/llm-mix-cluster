# Changelog

All notable changes to **ClusterLab** are documented in this file.

## [1.0.0] - 2026-12-17

### Release Readiness & Universal Hardware
- **Universal OS Hardware Telemetry:** Implemented `silica-core/src/hardware/unix.rs` for real macOS (`sysctl` / `vm_stat` / Apple Metal UMA / `perflevel0`) and BSD/Unix hardware probing, plus Linux AMD ROCm/DRM sysfs GPU telemetry and cross-platform `llama-server` discovery across Windows, Linux, macOS (Homebrew), and Termux.
- **Master Calibration & Layer Distribution:** Extracted shared CPU FLOPS & memory bandwidth calibration into `hardware/mod.rs` (eliminating Master hardcoded TFLOPS stubs), added `POST /api/cluster/calibrate` for live multi-worker RTT/loss/`BWPR` calibration and layer redistribution, and aligned macOS/Apple Silicon desktop memory classification (`NodeOs::Linux`).
- **Release Cleanup & CI Pipeline Hardening:** Removed tracked `.aistudio/` artifacts and unused `bin/android-arm64/` binary blobs, sanitized hardware baseline docs, hardened `.github/workflows/ci.yml` (strict `-D warnings` Clippy, Windows & macOS cross-OS verification matrix, eliminated duplicate/flaky PR CI steps), and added [docs/SETUP_GUIDE.md](docs/SETUP_GUIDE.md) and [docs/BENCHMARKS_AND_TESTS.md](docs/BENCHMARKS_AND_TESTS.md).

### Security & Upstream
- **Upstream `llama.cpp v1.1.1` lockstep pin:** Pinned `app/src/main/cpp/CMakeLists.txt` (`SHA256=fc070bab744397dba8bff7caf1b14346ff6305418da6a456ac5b74e293e4ed7b`), `scripts/setup_linux.sh`, `scripts/setup_termux_android.sh`, and runtime version verification in `silica-core/src/engine.rs` (mitigating CVE-2026-137567 and CVE-2026-137057).
- **Android & Rust surface hardening:** `android:allowBackup="false"`, `RpcControlActivity` gated with `android:permission="android.permission.DUMP"` + fail-closed `launchedUid` check, non-loopback `+0/+1000/+2000` secret/token fail-closed guards + native `-A <peer_ip>` ACL in `rpc_server.cpp`, and atomic DNS-pinned streaming `fetch_url_handler` in `silica-core/src/tools.rs` & `routes/chat.rs`.

### Performance & Architecture
- **Android NDK r27 (`27.3.13750724`) & Multi-ISA CPU dispatch:** Built `GGML_BACKEND_DL=ON` + `GGML_CPU_ALL_VARIANTS=ON` + `GGML_CPU_KLEIDIAI=ON` with explicit preference loading (`armv8.6_1 -> armv8.2_2 -> armv8.2_1 -> armv8.0_1`, excluding SVE2 `armv9.0_1`), removed dead `libomp.so`, and added native `sched_setaffinity` big-core pinning and `libsilica_standalone_jni.so` for `StandaloneInferenceEngine`.
- **Planner & Topologies:** Replaced `-sm mtp/ngram` with `--spec-type`, recalibrated `planner.rs` to additive sequential pipeline latency with an Auto-Prune gate for small models, added `ExecutionTopology::ReplicaPool` and `UpstreamPool` failover, and wired streaming `/v1/chat/completions` EMA telemetry into `history.rs`.
- **Monolith Modularization & Safe Room Migration:** Split `silica-core/src/main.rs` (`dto`, `state`, `auth`, `routes/*`) and `RpcService.kt` (`service/rpc/*`) with full parity-guard preservation; replaced destructive Room migration with `MIGRATION_2_3`.

### Verified (Physical Hardware — 2026-12-17)
- **Physical NEON baseline & Vulkan honesty gate:** Reference ARMv8.2 devices (Mali-G78 and Adreno 612 class) dynamically load `libggml-cpu-android_armv8.2_2.so` (`ggml_rpc_device_type=CPU`), pass `llama-server --list-devices` over `ggml-rpc` v11.0.0, and remain on `SILICA_VULKAN_RPC=false` (Vulkan 1.1 devices rejected by the Vulkan 1.2 gate). `capture_neon_baseline.py` captures generic device NEON baselines (`cpu-q8-4k`).
- **USB-C ADB & Wi-Fi LAN:** Verified 5/5 two-phone fault-injection checks, USB-C `preflight_local_hardware.py --strict`, live 2-phone USB-C streaming completion (`48 tokens`), simultaneous USB+Wireless ADB `ro.serialno` deduplication, and pure Wi-Fi LAN `--bind 0.0.0.0` cluster execution with `+2000` Bearer 401 enforcement and live LAN streaming completion.

## [Unreleased] - 2026-12-01

### Added
- **Android Vulkan backend unblocked:** `app/src/main/cpp/CMakeLists.txt` now links the real ggml targets (`ggml` → `ggml-base`/`ggml-cpu`/`ggml-rpc`/`ggml-vulkan`) instead of broken imported shims; SPIRV-Headers fetched under a hyphen-free name with a config shim; host shader-gen toolchain (MSYS2 gcc/g++ + Ninja, static-linked `vulkan-shaders-gen`, `glslc` wrapper) so `-PsilicaWithVulkan=true` builds `librpc_server_exec.so` against `libggml-vulkan.so`.
- **WebGPU honesty badge:** diagnostics now show a WebGPU capability badge that only advertises WebGPU when an adapter is actually obtainable.
- **Honest web telemetry:** device temperature is no longer fabricated; diagnostics report it as unavailable when no browser thermal API exists, while memory pressure uses real `performance.memory`/`navigator.deviceMemory` signals.
- **Web Settings page:** new `Settings` tab (`src/components/SettingsPage.tsx`, `src/domain/settings.ts`) with theme, update channel, engine defaults (GPU assist, context, agent tools), and session prefs; versioned `localStorage` with legacy theme-key migration + banner.
- **Tauri desktop MVP:** `src-tauri/` shell that spawns `clusterd` as a loopback sidecar (`--port`, default 3000), health-checks it, and serves `dist/`; killed on app exit.
- **Engine-side settings endpoint:** `GET/PUT /api/settings` (`silica-core/src/settings_store.rs`) persisting a JSON blob to `%APPDATA%\silica\settings.json` / `~/.config/silica/settings.json` (override `SILICA_SETTINGS_PATH`).
- **E2E coverage:** `src/__tests__/clusterdE2e.test.ts` — async reload-job lifecycle, sync reload 400, settings endpoint round-trip, chat-session persistence across a clusterd restart, and synthetic two-worker v11 registration.

### Fixed
- **Android GPU honesty:** worker no longer advertises Vulkan/VRAM unless a GPU device is actually serving (`BuildConfig.SILICA_VULKAN_RPC && nativeGpuDeviceActive && probePassed && has16BitStorage && !legacy && !fallback`, failing closed on spawn/exit); native `ggml_rpc_device_type=GPU|CPU|none` is the single source of truth for `v10` flags; Kotlin probe threshold aligned to 1.2; served backend shown in UI (`servedBackendLabel`).
- **Android master auth:** `streamChatCompletion` sent the cluster HMAC secret as a bearer token (401 on any master with `CLUSTER_API_TOKEN`), and every `SilicaMasterApiClient` call also leaked it via `X-Cluster-Secret`. All master API calls (`probeHealth`, `fetchModels`, `fetchClusterState`, `activateModelOnMaster`, chat) now authenticate with the paired API token only; the unused `secret` parameters were removed from those APIs and `syncWithMaster`.
- **Handshake v11 only:** the master beacon reports handshake 11 and worker probes/bandwidth checks negotiate v11 HMAC-SHA256 with no v10 fallback; v10 remains decode-only for golden vectors. The default/empty `CLUSTER_SECRET` is rejected for non-loopback worker registration and `clusterd worker` joins.
- Android ggml/Vulkan CMake configure+link failures (FetchContent subdir skipping, `add_dependencies` on subproject targets, SPIRV-Headers package discovery, host Ninja/glslc/DLL/PATH issues, missing `vulkan.hpp`/`spirv.hpp` in NDK sysroot).

### Verified
- **Two-device live verification (2026-12-01):** `scripts/verify_two_android_nodes.py --install` verified dual-phone USB ADB tunneling (`:50055` and `:50056`) passing the nonce-bound handshake and registering as `verifiedWorkers` on the master. Native logs (`SilicaRpcNative`) confirm Vulkan 1.1 rejection and clean ARM NEON fallback on both Mali-G78 and Adreno 612 devices.

## [2.1.0] - 2026-11-22

**Author:** AJ60

### Added & Enhanced (Multi-VM End-to-End Simulation & Network Resilience)
- **Multi-VM End-to-End Verification Suite (`scripts/verify_cluster_environments.py`):**
  - Added a 9-stage automated integration test suite that spawns isolated virtual nodes with distinct loopback IPs simulating real-world network links.
  - **Ethernet 2.5G (Linux Workstation VM):** Evaluated at $2{,}500\text{ Mbps}$, $0.35\text{ ms}$ RTT for heavy layer compute.
  - **USB-C ADB Reverse Tunnel (Android Mobile VM):** Evaluated at $480\text{ Mbps}$, $0.52\text{ ms}$ RTT with strict $\le 50\%$ safe RAM cap and critical thermal shedding at $49.5^\circ\text{C}$ to $0\text{L}$.
  - **Wi-Fi 5 802.11ac (Windows Worker VM):** Evaluated at $866\text{ Mbps}$, $14.8\text{ ms}$ with dynamic jitter/loss auto-pruning ($>40\text{ ms}$ RTT / $>1.5\%$ packet loss).
  - **32-Byte Keyed RPC v9 Handshake (`GGUF_PROBE_V9`):** Live TCP handshake verification rejecting rogue nodes with HTTP 502.
  - **Auto-Boot & Graceful Teardown:** Automatically detects if the Master server is running on `:3000` and boots/shuts down a production instance cleanly.
- **Cross-Platform Test Command Support:**
  - Removed shell-specific environment variable prefixes in `package.json` for seamless cross-platform execution on Windows, Linux, and macOS.
- **Android App Updates (`app/`):**
  - Updated Robolectric SDK compatibility and theme adaptivity for light/dark modes.

---

## [2.0.0] - 2026-11-19

**Author:** AJ60

### Changed & Added (React + TypeScript + Vite Rewrite & 1-Hop Star Simplification)
- **Simplified 1-Hop Star GGUF Cluster Home Dashboard (`StarClusterDashboard`):**
  - Replaced the complex 2D graph landing screen with a user-friendly **1-Hop Star GGUF Cluster** dashboard aligned with `AJ60/clustering`.
  - Added 4 quantized GGUF model presets (`Qwen3-30B-A3B MoE`, `BitNet b1.58 Ternary`, `Qwen2.5-32B Dense`, `Llama-3.3-70B Dense`) and a `This Device` vs `4-Node Cluster Test` segmented switch.
  - Implemented cap-bounded layer allocation (`computeAndroidSafeCap` `<= 50%`, `computeDesktopSafeCap`, `computeVramSafeCap`), proportional node scoring, fit verdicts (`Fast`, `Best Fit`, `Streaming`), interactive SVG Star Topology, and clickable allocation table (`src/domain/starClusterPlanner.ts`).
  - Integrated **Thermal Guard** (`COOL`, `WARN`, `SHED_25`, `EMERGENCY_OFFLOAD`) with anti-flapping hysteresis.
- **3-Card Streamlined Default Layout:** Organized everyday controls into **Connect** (Auto-Connect, 21×21 QR scanner, Start/Stop Sharing), **Health** (calibrated speed, Safe RAM Cap, WebGL/WASM backend, battery/thermal check, Re-Tune Speed), and **Troubleshooter** (6-check Auto-Diagnosis with 1-click auto-fixes).
- **Developer Mode Gate (`2D Lab (Dev)`):** Moved the entire interactive 2D K-Means & DBSCAN Lab (canvas, Voronoi/trails, 6 presets, Session History, Batch Queue, CSV Manager, Vector PDF 1.4 export, and Coach-Mark tour) plus USB/LAN bind switches, thermal/memory stress buttons, and raw event logs behind **Developer Mode** in Settings.
- **Cross-Platform Web Stack:** Built on React 19, TypeScript 5.8 (`strict`, `noUnusedLocals`, `noUnusedParameters`), Vite 6, Tailwind CSS v4, and `Plus Jakarta Sans` + `JetBrains Mono` typography.

---

## [1.0.0] - 2026-11-19 (Prior Native Release)

**Author:** AJ60

### Added
- Original Android Jetpack Compose + Material 3 2D Clustering Lab, Room/DataStore persistence, vector PDF export, `clusterd` Rust orchestrator, `clusterd_ruby` zero-config daemon, and legacy hardware survival safeguards.
