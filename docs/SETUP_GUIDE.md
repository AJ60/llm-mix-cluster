# Silica Cluster — Platform Setup & Operations Guide

Step-by-step installation, toolchain, networking, and calibration instructions for **Windows**, **Linux & Unix (x86_64 / ARM64 SBCs)**, **macOS (Apple Silicon & Intel)**, and **Android**.

---

## 1. Prerequisites Matrix

| Platform | Required Tools | Recommended Inference Backend |
| :--- | :--- | :--- |
| **Windows 10 / 11** | Node.js 22+, Rust stable (MSVC toolchain), Python 3.10+, PowerShell 5.1+ / 7, `llama-server.exe` (`-DGGML_RPC=ON`) | NVIDIA CUDA 12.x, Vulkan, or AVX2/AVX-512 CPU |
| **Linux / Unix** | Node.js 22+, Rust stable, GCC/Clang, CMake, Ninja, `libopenblas-dev`, `numactl`, `llama-server` (`-DGGML_RPC=ON`) | NVIDIA CUDA 12.x, AMD ROCm 6.x, Vulkan, or OpenBLAS CPU |
| **macOS** | Xcode Command Line Tools (`xcode-select --install`), Homebrew, Node.js 22+, Rust stable, `llama.cpp` (`-DGGML_RPC=ON`) | Apple Metal Unified Memory (`MTL0`) or Apple CPU |
| **Android (APK / Termux)** | Android 10+ (API 29–36, `arm64-v8a`), JDK 17, Android NDK `27.3.13750724`, CMake `3.22.1`, ADB | Dynamic multi-ISA ARMv8.2/v8.6 + KleidiAI CPU (`GGML_BACKEND_DL`), optional Vulkan 1.2+ |

> **Upstream llama.cpp compatibility:** Silica Cluster targets **llama.cpp `v1.1.1+`** (ggml v1.2.0 / RPC protocol `11.0.0`) so master and workers align on patched RPC framing (CVE-2026-137567 and CVE-2026-137057). Set `SILICA_LLAMA_SERVER_BINARY` to override binary discovery, or `SILICA_ALLOW_UNVERIFIED_LLAMA=1` solely for synthetic CI stubs.

---

## 2. Windows 10 / 11 Setup

### Automated Master Build & Launch

Use `npm install` on Windows (instead of `npm ci`, whose lockfile pins Linux optional binaries), build the client UI so `rust-embed` packs `dist/`, and use the deployment script:

```powershell
# 1. Install frontend dependencies
npm install

# 2. One-step build, test, firewall provisioning, USB ADB attach & launch:
.\scripts\deploy_windows_master.ps1
```

Optional flags for `deploy_windows_master.ps1`:
- `-Port 3000`: Master HTTP/WebUI port (default `3000`)
- `-LanBind`: Bind `0.0.0.0` instead of `127.0.0.1` and auto-generate strong `CLUSTER_API_TOKEN` + `CLUSTER_SECRET`
- `-BuildOnly`: Compile UI + `clusterd.exe` release binary without starting the server
- `-LlamaServerPath "C:\path\to\llama-server.exe"`: Pin a specific `llama-server.exe` binary

### Windows Firewall & USB Phone Forwarding Only

```powershell
.\scripts\setup_windows.ps1
.\scripts\setup_android.ps1
```

### Launching as a Windows Worker Node

To add a second Windows PC to an existing LAN Master (with shared `CLUSTER_API_TOKEN` and `CLUSTER_SECRET`):

```powershell
$env:CLUSTER_API_TOKEN = "<SHARED_TOKEN>"
$env:CLUSTER_SECRET = "<SHARED_SECRET>"
.\silica-core\target\release\clusterd.exe worker --master <MASTER_IP>:3000 --bind 0.0.0.0
```

---

## 3. Linux, BSD & ARM64 SBC Setup

### Automated Dependency + `llama.cpp` Build

```bash
chmod +x ./scripts/setup_linux.sh
./scripts/setup_linux.sh master
```

This installs build dependencies (`cmake`, `ninja-build`, `libopenblas-dev`, `numactl`), configures Transparent HugePages (`madvise`), and compiles **llama.cpp `v1.1.1`** with `-DGGML_RPC=ON -DLLAMA_BUILD_UI=OFF` into `~/.clusterlab/bin/`.

For **NVIDIA CUDA** or **AMD ROCm**, rebuild `~/.clusterlab/llama.cpp` with `-DGGML_CUDA=ON` or `-DGGML_HIP=ON`.

### Building & Running the Master Coordinator

```bash
npm ci
npm run build:client
cargo build --manifest-path silica-core/Cargo.toml --release

# Local loopback:
./silica-core/target/release/clusterd master --bind 127.0.0.1 --port 3000

# LAN mode (requires strong secrets):
export CLUSTER_API_TOKEN="<STRONG_HEX_TOKEN>"
export CLUSTER_SECRET="<STRONG_HMAC_SECRET>"
./silica-core/target/release/clusterd master --bind 0.0.0.0 --port 3000
```

### Turnkey Linux / Raspberry Pi / SBC Worker Join

```bash
export CLUSTER_API_TOKEN="<SHARED_TOKEN>"
export CLUSTER_SECRET="<SHARED_SECRET>"
./scripts/deploy_linux_worker.sh <MASTER_IP>:3000
```

Or run `clusterd --auto --bind 0.0.0.0` — it probes UDP `:50050` for an active LAN Master and joins as a calibrated worker automatically.

---

## 4. macOS (Apple Silicon & Intel) Setup

`clusterd` natively probes macOS via `sysctl` (`hw.memsize`, `hw.perflevel0.physicalcpu`), `vm_stat`, `system_profiler`, `df`, and `llama-server --list-devices` (Metal unified memory):

```bash
# 1. Build or install llama.cpp with RPC + Metal enabled
git clone --depth 1 --branch v1.1.1 https://github.com/ggml-org/llama.cpp.git ~/.clusterlab/llama.cpp
cmake -S ~/.clusterlab/llama.cpp -B ~/.clusterlab/llama.cpp/build -G Ninja \
  -DCMAKE_BUILD_TYPE=Release -DGGML_RPC=ON -DGGML_METAL=ON -DLLAMA_BUILD_UI=OFF
cmake --build ~/.clusterlab/llama.cpp/build --target llama-server rpc-server -j"$(sysctl -n hw.ncpu)"
mkdir -p ~/.clusterlab/bin
cp ~/.clusterlab/llama.cpp/build/bin/llama-server ~/.clusterlab/llama.cpp/build/bin/rpc-server ~/.clusterlab/bin/

# 2. Build clusterd (Node.js 22+ & Rust stable installed)
npm ci && npm run build:client
cargo build --manifest-path silica-core/Cargo.toml --release

# 3. Start as Master or Worker
./silica-core/target/release/clusterd master --bind 127.0.0.1 --port 3000
# Or join a Linux/Windows Master over LAN:
CLUSTER_API_TOKEN="<TOKEN>" CLUSTER_SECRET="<SECRET>" \
  ./silica-core/target/release/clusterd worker --master <MASTER_IP>:3000 --bind 0.0.0.0
```

> **Apple Silicon classification:** Unified-memory Macs (`os_name = "macos"`, `arch = "aarch64"`) follow the full Desktop memory headroom policy rather than Android/Edge-SBC caps.

---

## 5. Android Worker Setup (APK or Termux)

### Method A: Official Native Android Companion APK (Recommended)

1. **Build the APK** (or open root directory in Android Studio):
   ```bash
   # Ensure debug.keystore exists (`cp ~/.android/debug.keystore ./debug.keystore` or generate with keytool)
   ./gradlew :app:assembleDebug -PsilicaWithGgml=true
   ```
   > **16 KB ELF Page Compliance:** All ARMv8.x native shared libraries (`libggml-cpu-android_armv8.0_1.so`, `v8.2_1`, `v8.2_2`, `v8.6_1`, `librpc_server_exec.so`, `libsilica_standalone_jni.so`) link with `max-page-size=16384`. Android 9 (`armv9`) SVE2 dispatch libraries are intentionally excluded from packaging to avoid mobile SVE2 prefill regressions.

2. **Install on Device:**
   ```bash
   # Always pass --no-streaming on Windows ADB to avoid stall bugs:
   adb -s <DEVICE_SERIAL> install -r --no-streaming app/build/outputs/apk/debug/app-debug.apk
   ```

3. **Pair via USB-C ADB (Automatic or Manual):**
   - When `clusterd master` starts (without `SILICA_DISABLE_ADB_AUTO_CONNECT=1`), it scans attached ADB devices every 5 seconds, sets `adb reverse tcp:3000 tcp:3000`, assigns non-colliding triple ports (`50055+i` control, `51055+i` native ggml-rpc, `52055+i` HTTP worker control), and starts `RpcControlActivity` (`android.permission.DUMP`-gated).
   - Manual fleet provisioning helper:
     ```powershell
     .\scripts\deploy_android_fleet.ps1 -MasterPort 3000
     ```
     Or POSIX shell:
     ```bash
     ./scripts/setup_android_node.sh
     ```

4. **Pair via Wi-Fi / QR Code / Wi-Fi Direct:**
   - Start Master with `--bind 0.0.0.0`, `CLUSTER_API_TOKEN`, and `CLUSTER_SECRET`.
   - Open `http://127.0.0.1:3000/#apiToken=<TOKEN>` -> **Connect** tab -> scan the `clusterd://pair?...` QR code inside the Android companion app (`CameraQrScannerDialog`).

### Method B: Non-Root Termux Worker

```bash
pkg install -y git
git clone https://github.com/AJ60/llm-mix-cluster.git
cd llm-mix-cluster
chmod +x ./scripts/setup_termux_android.sh
./scripts/setup_termux_android.sh
```
Set `BIND_HOST=0.0.0.0` only when connecting over trusted LAN networks; default is safe loopback `127.0.0.1` for USB ADB tunneling.

---

## 6. Auto-Detect, Calibration & Layer Distribution

1. **Discovery & Auto-Connect:**
   - `clusterd master` responds to `CLUSTERD_DISCOVER` UDP datagrams on `:50050` (loopback-only unless `--bind 0.0.0.0`).
   - USB-C ADB devices auto-attach unless `SILICA_DISABLE_ADB_AUTO_CONNECT=1` is exported (used by automated CI suites).
   - Concurrent USB + Wireless ADB connections to the same phone are deduplicated via `ro.serialno` in favor of wired USB.
2. **Automatic & On-Demand Node Calibration (`POST /api/cluster/calibrate`):**
   - **Master:** Runs `calibrate_cpu_compute_tflops` (FP32 FMA micro-kernel), `measure_host_mem_bw_gbps`, and GPU VRAM enumeration.
   - **Workers:** Measured on registration and on `POST /api/cluster/calibrate` via 3x HMAC-v11 handshake RTT (`p95`), packet-loss checks, and a 256 KB `BWPR`/`BWOK` throughput probe.
3. **Layer & Memory Placement (`planner.rs`):**
   - **Physical RAM Invariant (Android):** Hard cap of `<= 45%` default (`25–50%` range) of physical `MemTotal` minus 512 MB post-load reserve (returns `0` if `MemAvailable <= 768 MB`). zRAM/OEM RAM-Boost is telemetry only and never used for tensor sizing.
   - **Strata + NVMe Engram:** On sparse MoE / conditional embedding models (with optional `<modelDir>/engram/` companions), hot attention and active projections pin inside fast Master VRAM/worker caps while cold experts stream on demand via mmap.
   - **Topology Selection:** `Auto` keeps fast single-device fits on Master GPU/CPU instead of adding slower USB-C hops; switch to `ShardedRpcLayer` to force cross-device sharding or `ReplicaPool` for concurrent independent request throughput.

---

## 7. Security & LAN Checklist

- Never expose `--bind 0.0.0.0` without setting **both** `CLUSTER_API_TOKEN` and `CLUSTER_SECRET`.
- Android embedded HTTP control (`+2000`) **fails closed**: it rejects every request lacking the paired per-device worker-control token (issued by `/api/pairing/claim` as `workerControlToken`, passed headlessly via `--es extra_worker_control_token <token>`), even from loopback. One-release rollout escape hatch: build the APK with `-PsilicaRequireWorkerControlAuth=false` (allows blank-token loopback only). Standalone `clusterd worker` reads `SILICA_WORKER_CONTROL_TOKEN` (legacy fallback behind `SILICA_ALLOW_LEGACY_WORKER_CONTROL_AUTH=1`).
- Paired devices authenticate with per-device tokens (`sil_dev_…` data plane, `sil_wctl_…` worker control) instead of the shared `CLUSTER_API_TOKEN`; manage them via `/api/pairing/devices` (revoke/rotate, admin token required). `/api/pairing/claim` returns only the new per-device tokens unless `SILICA_PAIRING_LEGACY_SECRETS=1` is set on the master.
- Native `librpc_server_exec.so` supports peer IP allowlisting (`-A <MASTER_IP>`) and defaults to `127.0.0.1` unless explicitly configured.
- All UI requests carry `Authorization: Bearer <token>` stored via `#apiToken=<token>` (never sent in the HTTP request line) into `sessionStorage`; legacy `?apiToken=<token>` query links are no longer accepted.
