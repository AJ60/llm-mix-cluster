# Silica Cluster — Step-by-Step Deployment Guide

This guide covers deploying the **Silica Cluster Hybrid Trinity** (Master Coordinator, Android ARM64 RPC Worker + Standalone Offline Mode, Wi-Fi Direct P2P Mesh, and Zero-Install WebGPU Browser Workers).

---

## 1. Prerequisites

| Component | Requirement |
| :--- | :--- |
| **Master Host (Windows / Linux / macOS)** | Node.js 22+, Rust stable (for `silica-core` `clusterd`), `llama-server` `v1.1.1+` (built with `-DGGML_RPC=ON`) |
| **Android Worker** | Android 10+ (API 29+, ARM64-v8a), Android NDK `27.3.13750724` + CMake `3.22.1`, ADB |
| **Browser Worker (`/join`)** | Chrome 113+, Edge 113+, Safari 18+, or any modern browser (automatic Float32 fallback if WebGPU is absent) |

---

## 2. Building & Launching the Master Coordinator

1. **Install dependencies & build the application**:
   ```bash
   npm install
   npm run build
   ```
2. **Place local `.gguf` models** in `./models/` (or scan standard OS download/cache folders or custom directories from the **Models** tab). Companion `*mmproj*.gguf` vision projectors and `engram/` companion weights in the same folder are automatically discovered.
3. **Ensure `llama-server` (`v1.1.1+` with RPC support) is on `PATH` or configured in Load Config**:
   ```bash
   cmake -B build -DGGML_RPC=ON -DGGML_VULKAN=ON -DLLAMA_BUILD_UI=OFF  # or -DGGML_CUDA=ON / -DGGML_METAL=ON
   cmake --build build --target llama-server rpc-server -j
   ```
4. **Build `clusterd` and start the coordinator on port `3000`** (`npm run build:client` must precede Cargo because `rust-embed` packs `../dist/`):
   ```bash
   npm run build:client
   cargo build --manifest-path silica-core/Cargo.toml --release
   npm run dev:clusterd   # builds client + launches clusterd on port 3000
   ```
5. **Run the built-in 6-Check Diagnostic Sentinel & Cluster Calibration**:
   - Open `http://localhost:3000` -> **Connect** tab -> **Run 6-Check Sentinel**, query `GET /api/diagnostics/sentinel`, or calibrate connected workers via `POST /api/cluster/calibrate`.

> For full OS-by-OS walkthroughs (Windows, Linux/Unix, macOS, ARM SBCs, and Android), see [docs/SETUP_GUIDE.md](docs/SETUP_GUIDE.md).

---

## 3. Building & Deploying the Android Worker (16KB Page-Aligned)

1. **Cross-compile `rpc-server` for `arm64-v8a` with 16KB ELF alignment (Android 15+ compliant)**:
   ```bash
   cmake -B build-android \
     -DCMAKE_TOOLCHAIN_FILE=$ANDROID_NDK_HOME/build/cmake/android.toolchain.cmake \
     -DANDROID_ABI=arm64-v8a \
     -DANDROID_PLATFORM=android-29 \
     -DGGML_RPC=ON \
     -DCMAKE_SHARED_LINKER_FLAGS="-Wl,-z,max-page-size=16384" \
     -DCMAKE_EXE_LINKER_FLAGS="-Wl,-z,max-page-size=16384"
   cmake --build build-android --target rpc-server -j
   ```
2. **Build and install the APK** (use `--no-streaming` on Windows ADB):
   ```bash
   ./gradlew :app:assembleDebug -PsilicaWithGgml=true
   adb -s <serial> install -r --no-streaming app/build/outputs/apk/debug/app-debug.apk
   ```
3. **Pair over USB-C ADB Tunnel (lowest latency — Priority Tier 1)**:
   Android workers bind the v11 handshake (`50055+i`), native ggml RPC (`51055+i`), and HTTP worker-control API (`52055+i`). Forward all three:
   ```bash
   adb reverse tcp:3000 tcp:3000
   adb forward tcp:50055 tcp:50055
   adb forward tcp:51055 tcp:51055
   adb forward tcp:52055 tcp:52055
   ```
   Or run the bundled setup/fleet scripts (`./scripts/setup_android.ps1` / `./scripts/deploy_android_fleet.ps1` on Windows, or `./scripts/deploy_linux_worker.sh <master:port>` for Linux workers).
4. **Zero-OOM Memory Guard**:
   - `silica-core/src/memory_policy.rs` and `DynamicLoadBalancer.kt` enforce the shared physical-RAM policy (zRAM / OEM RAM-Boost is telemetry only):
     - Default **45%** (clamped `25–50%`) of physical `MemTotal`, `<= 80% MemAvailable - reserve`, and `<= MemAvailable - 512 MB` (returning `0` when `MemAvailable <= 768 MB` to prevent the `<400 MB` emergency shed loop).
     - Automatic 5% LMK backoff steps (down to `25%`) on exit-137 or `ApplicationExitInfo.REASON_LOW_MEMORY`, plus active child `VmSwap >= 64 MB` watchdog shedding.

---

## 4. Pairing via 5GHz Wi-Fi Direct P2P (Router-Free Offline Mode)

1. Open the **Connect** tab on Master to view the **21×21 CRC-8 Pairing Matrix** (`SILICA_P2P_V1` payload).
2. On the Android companion app, enable **Wi-Fi Direct Mesh** (`WifiDirectMeshManager.kt`), which starts an autonomous Group Owner on link-local `192.168.49.1:50052`.
3. Scan or verify the payload — CRC-8 integrity and 32-byte HMAC-SHA256 authentication are checked before accepting the link.

---

## 5. Scaling with Zero-Install WebGPU Browser Workers (`/join`)

1. From any laptop, tablet, or secondary desktop on the same network, open:
   ```
   http://<MASTER_LAN_IP>:3000/join
   ```
2. Click **Run Integrity Benchmark** to verify WGSL `GEMV`, `RMSNorm`, and `RoPE` numerical parity ($\text{max error} \le 10^{-5}$).
3. Adjust the **Safe Browser Shard Budget** slider (`0.5 GB – 8.0 GB`) and click **Join Star Cluster**. The browser automatically registers and sends heartbeats to the Master pool.

---

## 6. Standalone Private Mobile Mode (Offline 1B–3B GGUF)

- On Android, switch to **Standalone Mode** (`StandaloneInferenceEngine.kt`) to run local 1B–3B GGUF models directly in app-private storage with zero network sockets, LMKD RAM protection, and local SQLite chat history.

---

## 7. Running Full Verification Suites

```bash
npm run lint
npm run build
npm test
cargo test --manifest-path silica-core/Cargo.toml
python3 -m unittest tests.test_protocol_vectors tests.test_loopback_proxy_bypass tests.test_benchmark_helpers -v
```
