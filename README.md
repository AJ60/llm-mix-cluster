# Silica Cluster / ClusterLab

**Silica Cluster** is a decentralized local AI cluster coordinator designed to pool heterogeneous GPUs, CPUs, unified-memory workstations, and Android smartphones into a single OpenAI-compatible inference engine (`/v1/chat/completions`).

A pure-Rust coordinator (`silica-core` / `clusterd`) automatically discovers devices over USB-C ADB and LAN UDP, calibrates compute throughput and link latency/bandwidth, enforces OS-specific physical-memory and thermal safety limits, and places model layers across **Master GPU/iGPU/CPU** and **verified workers** using **Strata** VRAM pinning and **NVMe Lazy Engram** streaming.

---

## Key Capabilities

- **Symmetric Multi-OS Runtime (`clusterd`):** Single Rust binary supporting `master`, `worker`, and `--auto` (auto-joins LAN masters on UDP `:50050` or promotes to master) across **Windows**, **Linux**, **macOS**, **BSD/Unix**, and **ARM64 SBCs**.
- **Universal Hardware Discovery (No Stubs):**
  - **Windows:** WDDM physical RAM, disk headroom, NVIDIA CUDA (`nvidia-smi`), and `llama-server --list-devices` GPU/iGPU enumeration with automatic Vulkan/CUDA binary discovery.
  - **Linux & ARM64 SBCs:** `/proc/meminfo`, `cpufreq` big-core classification, NVIDIA CUDA (`nvidia-smi`), AMD ROCm/DRM kernel sysfs VRAM & thermals, Raspberry Pi `vcgencmd`, and Vulkan/CPU enumeration.
  - **macOS & Unix:** `sysctl` physical RAM & Apple Silicon P-core topology, `vm_stat` pressure, `system_profiler` / Metal unified memory (UMA), and BSD `sysctl`/`df` telemetry.
- **Master Auto-Detect, Calibration & Layer Distribution:**
  - Automatically opens triple-port ADB tunnels (`50055+i` v11 HMAC handshake, `51055+i` native ggml-rpc, `52055+i` worker HTTP control) for attached Android nodes and responds to LAN UDP `:50050` worker broadcasts.
  - Live `POST /api/cluster/calibrate` and join-time probing measure link RTT p95, packet loss, and 256 KB `BWPR` bandwidth alongside CPU FLOPS and memory bandwidth to score nodes accurately without corrupting Master GPU baselines.
  - **Additive Sequential Pipeline Physics & Anti-Slowdown Gate:** Models per-node bandwidth, thermal headroom, and RPC handoff overhead; automatically prunes slower remote RPC hops for compact models in `Auto` mode or switches to `ReplicaPool` for multi-client throughput.
- **Strata Tiering & NVMe Lazy Engram Offload:** Keeps attention, KV, and hot active weights pinned in GPU VRAM while mmap-streaming sparse MoE / conditional embedding tables (`engram/`) directly from NVMe storage.
- **Android Companion APK (`app/`) & Standalone Mode:**
  - NDK r27+ (`27.3.13750724`) dynamic backend loader (`GGML_BACKEND_DL` + `GGML_CPU_ALL_VARIANTS` + KleidiAI) with explicit ARMv8.6/v8.2/v8.0 dispatch, 16 KB ELF page alignment (Android 15/16), native `sched_setaffinity` big-core pinning, LMK swap/exit-info backoff, and Vulkan 1.2+ capability honesty gating.
  - In-process `libsilica_standalone_jni.so` offline inference retaining KV context between turns.
- **Security Hardening:** Non-loopback binds (`--bind 0.0.0.0`) fail closed without both `CLUSTER_API_TOKEN` (constant-time Bearer auth) and a non-default `CLUSTER_SECRET` (RFC 2104 HMAC-SHA256 handshake v11). Paired Android devices authenticate with **per-device tokens** issued by single-use pairing QR codes (SHA-256-hashed in `devices.json`; revoke/rotate via the admin-gated `/api/pairing/devices` API) instead of the shared token, and the worker `+2000` control API **fails closed** without its paired control token — even on loopback. Worker RPC supports native peer-IP allowlisting (`-A`), Android disables app backups (`allowBackup=false`), and URL tools block SSRF ranges (including IPv4-mapped/NAT64/0.0.0.0/8) with single-lookup DNS pinning. Details and rollout flags: [`docs/TLS_AND_SCOPED_TOKENS.md`](docs/TLS_AND_SCOPED_TOKENS.md).

---

## Architecture Overview

```
                    +-------------------------------------------+
                    |     Master Coordinator (clusterd :3000)   |
                    |  Embedded React 19 UI + OpenAI API (/v1)  |
                    |  Planner • Calibration • Strata • Discovery|
                    +---------------------+---------------------+
                                          |
        +---------------------------------+---------------------------------+
        | Local CUDA / Metal / Vulkan     | USB-C ADB (50055/51055/52055)   | LAN / Ethernet / Wi-Fi (UDP :50050)
        v                                 v                                 v
+---------------+               +-------------------+             +-----------------------+
|  Master GPU   |               |  Android Worker   |             | Win/Linux/macOS/SBC   |
| (llama-server)|               | (librpc_server +  |             |  (`clusterd worker`   |
|               |               |  Kotlin Control)  |             |   or `clusterd --auto`)
+---------------+               +-------------------+             +-----------------------+
```

---

## Quick Start

### 1. Build the Web UI & Master Coordinator

Requires **Node.js 22+** and **Rust stable**. (`rust-embed` packs `dist/` into `clusterd`, so build the frontend before compiling Rust.)

```bash
# Install JS dependencies (use `npm install` on Windows; `npm ci` on Linux/macOS)
npm install
npm run build:client

# Compile and run the pure-Rust Master
cargo build --manifest-path silica-core/Cargo.toml --release
npm run dev:clusterd
```

Open `http://127.0.0.1:3000` in your browser.

### 2. Attach Workers

- **Android (USB-C):** Enable Developer Options + USB Debugging, install the APK (`./gradlew :app:assembleDebug -PsilicaWithGgml=true` -> `adb install -r --no-streaming app/build/outputs/apk/debug/app-debug.apk`), or plug in while `clusterd` is running for automatic triple-port ADB provisioning.
- **Windows / Linux / macOS LAN Nodes:** Launch `clusterd --auto --bind 0.0.0.0` (with shared `CLUSTER_API_TOKEN` and `CLUSTER_SECRET`) to auto-discover and join the Master over UDP `:50050`.
- **Calibrate & Distribute:** Call `POST /api/cluster/calibrate` (or load any `.gguf` in the UI **Models** tab) to measure live link RTT/bandwidth and distribute model layers across Master and workers.

---

## Documentation Index

| Document | Scope |
| :--- | :--- |
| [docs/SETUP_GUIDE.md](docs/SETUP_GUIDE.md) | Complete step-by-step installation & setup for **Windows**, **Linux/Unix**, **macOS**, **ARM SBCs**, and **Android** |
| [DEPLOYMENT_GUIDE.md](DEPLOYMENT_GUIDE.md) | Production deployment topologies, LAN security, triple-port forwarding, and P2P QR pairing |
| [docs/NODE_SETUP_GUIDE.md](docs/NODE_SETUP_GUIDE.md) | Platform-specific worker tuning (WDDM, HugePages/NUMA, macOS Metal, Termux, APK checklist) |
| [docs/BENCHMARKS_AND_TESTS.md](docs/BENCHMARKS_AND_TESTS.md) | Test suites, CI verification gates, generic hardware-class benchmarks, and preflight scripts |
| [docs/NEON_BASELINE.md](docs/NEON_BASELINE.md) | Reproducible ARM64 NEON baseline capture procedure |
| [docs/VULKAN_SPIKE.md](docs/VULKAN_SPIKE.md) | Evidence-gated mobile Vulkan 1.2+ evaluation criteria |
| [CHANGELOG.md](CHANGELOG.md) | Release changelog |

---

## Development & Verification

```bash
# TypeScript & Frontend tests
npm run lint
npm test

# Rust checks (with dist/ built first)
npm run build:client
cargo fmt --manifest-path silica-core/Cargo.toml -- --check
cargo clippy --manifest-path silica-core/Cargo.toml --all-targets -- -D warnings
cargo test --manifest-path silica-core/Cargo.toml

# Android unit tests + parity JSON generation (requires ANDROID_HOME & NDK 27.3.13750724)
./gradlew :app:compileDebugKotlin :app:externalNativeBuildDebug :app:testDebugUnitTest

# Python protocol, parity, and safety suites
python3 -m unittest tests.test_protocol_vectors tests.test_loopback_proxy_bypass tests.test_benchmark_helpers tests.test_request_dto_parity -v
python3 scripts/check_request_dto_parity.py
```

See [docs/BENCHMARKS_AND_TESTS.md](docs/BENCHMARKS_AND_TESTS.md) for live E2E multi-node verification (`verify_two_android_nodes.py`, `vm_cluster_test.sh`, `preflight_local_hardware.py`).

## License

MIT License — see [LICENSE](LICENSE).
