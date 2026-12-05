# ClusterLab — Rust `clusterd` GGUF Cluster (React + TypeScript + Vite)

ClusterLab is a simplified **1-Hop Star GGUF Cluster** coordinator, Hugging Face GGUF browser, live OpenAI-compatible inference server, and node-brain inspector built with React 19/TypeScript on a pure-Rust `clusterd` engine, Vite, and Tailwind CSS v4.

The default interface centers on clean cluster orchestration, Windows/Linux backend tuning, model compatibility cards, chat + active-parameter inspection, and 1-step agent harness setup. Advanced 2D machine learning visualization (**2D K-Means & DBSCAN Lab**) remains gated behind **Developer Mode**.

---

## Core Features

### 1. 1-Hop Star GGUF Cluster & Tuned Windows / Linux Backends (`Cluster`)
- **Model-Aware Backend Tuning (`src/domain/backendTuner.ts`):**
  - **Windows 10/11:** Supports `CUDA 12.6`, `Vulkan 1.3`, `DirectML`, and `CPU AVX2 / BitNet LUT`; reserves WDDM compositor VRAM (`-450 MB` safety floor on `<= 8 GB` GPUs), sets `HIGH_PRIORITY_CLASS`, configures `OMP_WAIT_POLICY=PASSIVE` & `GGML_CUDA_NO_PINNED`, provisions Windows Firewall rules (`:8080`, `:50052`, UDP `:50050`), and exports `run-cluster-win.ps1`.
  - **Linux Kernel / NUMA:** Supports `CUDA 12.6`, `ROCm 6.3`, `Vulkan 1.3`, and `CPU OpenBLAS`; enforces `MemAvailable - 1024 MB`, disables silent PCIe unified-memory thrashing (`GGML_CUDA_ENABLE_UNIFIED_MEMORY=0`), configures Transparent HugePages (`madvise`), `--mlock`, `numactl --interleave=all`, and exports `run-cluster-linux.sh`.
  - **Architecture-Adaptive Flags:** Enables `-ot ".ffn_.*_exps.=CPU"` (`--cpu-moe`) for sparse MoE models, `q8_0`/`q4_0` KV cache quantization, `--flash-attn on`, contiguous `--tensor-split`, and `--n-gpu-layers`.
- **1-Hop Star Topology & Three Operational Cards:** Interactive Star SVG + node table alongside **Connect Device** (Auto-Connect, scannable ISO/IEC 18004 QR pairing with 5-minute single-use claim codes, Start/Stop Sharing), **Device Health**, and **Troubleshooter** (6-check Auto-Diagnosis with 1-click fixes).

### 2. Models & Hugging Face GGUF Browser (`Models`)
- Syncs live with Hugging Face Hub (`GET /api/hf/models` -> `https://huggingface.co/api/models?filter=gguf`) with curated offline fallback (`src/data/hfModelsCatalog.ts`).
- Ranks and scores every model card against your active nodes' Safe RAM + VRAM pool (`Fast`, `Best Fit`, `Streaming`, `Too Large`), shows `activeParamsB / totalParamsB` and estimated `tok/s`, supports quantization selection (`IQ4_XS`, `Q4_K_M`, `Q5_K_M`, `Q8_0`, `TQ1_0`), and loads models directly into the Cluster & Chat views.

### 3. Chat Window & Cluster Brain Inspector (`Chat & Brain`)
- Streaming SSE chat UI wired to `POST /v1/chat/completions` (supporting optional live forwarding to any local `llama-server` / `clusterd` OpenAI URL).
- Side-by-side **Cluster Brain & Active Parameters** panel showing active parameters per token (e.g., `3.3B active / 30.5B total`), KV cache size, per-node layer spans (`L0–L23`), active parameter distribution, GPU vs CPU layers, thermal guard state, and live tuning flags.

### 4. OpenAI-Compatible Endpoints & 1-Step Harness Connect (`API & Harness`)
- Rust master (`clusterd`) exposing `GET /health`, `GET /v1/models`, `POST /v1/chat/completions` (JSON + SSE `chat.completion.chunk`), `GET/POST /api/cluster/state`, `GET /api/hf/models`, and `GET /api/backends/script`. Node API tests spawn the `clusterd` binary directly.
- **1-Step Connect** commands and downloadable configs for **Hermes Agent**, **OpenCode**, **Claude Code Bridge**, **Codex CLI**, **Cline / Roo Code**, **Continue.dev**, **Aider**, and **Python OpenAI SDK / cURL**, plus a live `/v1` endpoint tester.

### 5. Developer Mode (`2D Lab (Dev)`)
- Toggling **Developer Mode** ON in Settings unlocks the interactive 2D K-Means++ & DBSCAN clustering workbench (10-run Session History, Batch Queue, CSV Manager, Vector PDF 1.4 export) plus thermal/memory stress simulators and raw node logs.

---

## Development & Testing

```bash
# 1. Install dependencies
npm install

# 2. Local UI / Express development bridge (mounts Vite middleware on port 3000; HMR disabled)
npm run dev          # runs `tsx server.ts` on http://localhost:3000 (dev/preview bridge)

# 3. Canonical Rust coordinator (`clusterd` — production engine with embedded dist/)
npm run dev:clusterd # builds client then runs Rust `clusterd` on http://localhost:3000

# 4. Run static type checking
npm run lint         # tsc --noEmit

# 5. Run automated test suite (Node.js test runner)
npm test             # planners, tuners, SSE parser, settings, catalogs & live clusterd API/E2E

# 6. Build client bundle (`dist/`, embedded into Rust `clusterd` at compile time)
npm run build

# 7. Run production Rust release server (or Express bridge via `npm start`)
npm run start:clusterd  # builds client and runs `clusterd --release` on port 3000
npm start               # runs the TypeScript/Express bridge (`NODE_ENV=production tsx server.ts`)

# 8. Run End-to-End Multi-VM Verification Suite
python3 scripts/verify_cluster_environments.py
# Simulates live Windows Master, Linux Workstation (Ethernet 2.5G), Android (USB-C ADB), and Windows (Wi-Fi 5)
```

---

## Canonical engine (`clusterd`)

`silica-core` (`clusterd`) is the canonical production master/worker engine, while `server.ts`
(`npm run dev` / `npm start`) is the local TypeScript/Express development and preview bridge.
`clusterd` serves the embedded web UI via `rust-embed`, so build the client before compiling Rust:

```bash
npm run build:client
cd silica-core && cargo build --release && cargo test
./target/release/clusterd --port 3000
```

Bind is loopback-only by default; non-loopback LAN exposure (`--bind 0.0.0.0`) requires both `CLUSTER_API_TOKEN` (API routes require `Authorization: Bearer <token>`) and a non-default `CLUSTER_SECRET` (refusing startup with exit code 2 if `CLUSTER_SECRET` is unset or equals `clusterd-default-hmac-key`).
Worker probing negotiates the **v11 RFC 2104 HMAC-SHA256** (`N11C`) handshake with constant-time MAC verification and falls back explicitly to **v10** (`NONC`) only for legacy workers.
For handshake troubleshooting, set `SILICA_HANDSHAKE_DEBUG=1` (on Rust `clusterd` or Android native `librpc_server_exec.so`, or pass `--debug-handshake` to the native C++ worker) to emit structured packet/MAC verification dumps to `stderr` / Android logcat without logging `CLUSTER_SECRET`.
The Android worker's Vulkan probe libraries are built by Gradle/CMake (`librpc_server_probe.so`
and `librpc_server_exec.so` for `arm64-v8a`); devices without a verified Vulkan 1.2+
`VK_KHR_16bit_storage` driver fall back to ARM NEON, with DOTPROD/i8mm kept enabled when the
CPU advertises them.

### Android & Legacy Hardware Compatibility Matrix

| Tier / Target | Minimum Requirements | GPU / Compute Backend | Automatic Fallback | Transport & Pairing |
| :--- | :--- | :--- | :--- | :--- |
| **Android Flagship / Mid-range** | Android 10+ (`minSdk = 29`), `arm64-v8a` | Vulkan 1.2+ with `VK_KHR_16bit_storage` | ARMv8.0-A NEON (DOTPROD / i8mm auto-detected) | USB-C ADB (`reverse`/`forward`) or 5 GHz Wi-Fi via 5-min single-use QR (`POST /api/pairing/claim`) |
| **Android Legacy Vulkan 1.1** (e.g., Adreno 612, Mali-G78 on Vulkan 1.1) | Android 10+ (`minSdk = 29`), `arm64-v8a` | CPU NEON execution (`rpc_backend_zero_fallback_cpu=1`) | Bypass broken/incomplete Vulkan 16-bit storage | USB-C ADB (`reverse`/`forward`) or Wi-Fi LAN |
| **Desktop / Workstation Master & Workers** | Windows 10/11 or Linux x86_64/ARM64 | CUDA 12.6 / ROCm 6.3 / Vulkan 1.3 | DirectML / AVX2 / OpenBLAS CPU offload | 2.5G/1G Ethernet or Wi-Fi LAN (Wi-Fi Direct reports `driverAvailable: false` on unsupported OS/drivers) |

## Local hardware verification (2026-12-01)

Verified with an RTX 3050 Windows host, a Samsung SM-G990E (`RZCT810AMVV`, Mali-G78, Vulkan 1.1), and a Xiaomi Redmi Note 7 Pro (`ab52c291`, Adreno 612, Vulkan 1.1):
`npm run build:client && cargo build --release --manifest-path silica-core/Cargo.toml`, then run `python scripts/verify_two_android_nodes.py --install --native-rpc --fault-tests` — it assigns host ports `50055/51055` and `50056/51056`, sets per-device `adb reverse/forward`, launches `RpcControlActivity` with `--ez extra_native_rpc true`, verifies both workers register on `/api/cluster/hardware`, and runs duplicate/stale-port/ADB-reassignment/reconnect/backend-parity fault checks. Both Vulkan 1.1 devices cleanly fall back to ARMv8.0-A NEON CPU execution (`rpc_backend_zero_fallback_cpu=1`).

Desktop packaging (`src-tauri/`) wraps `clusterd` as a loopback sidecar and navigates to `http://127.0.0.1:3000` once `/health` is ready.

For LAN mode, start `clusterd --bind 0.0.0.0` with non-default `CLUSTER_SECRET` and `CLUSTER_API_TOKEN` set, open the UI with `?apiToken=<token>` (never embedded inside QR pairing codes — scanners claim a short-lived single-use `code` via `POST /api/pairing/claim`), and configure workers with the same `CLUSTER_SECRET`.

## Multi-VM Verification Suite & Real-World Network Scenarios

ClusterLab includes an end-to-end multi-VM simulation and fault-injection verification suite (`scripts/verify_cluster_environments.py` and `scripts/vm_cluster_test.sh`). It spawns isolated subprocess or Linux namespace VMs on distinct virtual loopback IPs with live TCP sockets, verifying:

1. **Ethernet 2.5G / 1G (Linux Workstation VM)**:
   - Tests heavy compute and layer offloading over high-bandwidth ($2{,}500\text{ Mbps}$), ultra-low latency ($0.35\text{ ms}$ RTT, $0\%$ packet loss) wired infrastructure.
2. **USB-C Tunnel / ADB Reverse (Android Mobile VM)**:
   - Tests mobile worker layer sharding over high-speed USB ($480\text{ Mbps}$, $0.52\text{ ms}$ RTT).
   - **Zero-LMK Safe RAM Cap:** Enforces strict allocation bounds ($\le 50\%$ of physical RAM) to prevent Android Low Memory Killer (LMK) aborts.
   - **Thermal Emergency Offload:** When battery/SoC temperature reaches critical thresholds ($49.5^\circ\text{C}$), the mobile node sheds all layers to $0\text{L}$, which are absorbed dynamically by desktop/workstation nodes without cluster downtime.
3. **Wi-Fi 5 / 802.11ac (Windows / Edge Worker VM)**:
   - Tests wireless edge nodes with realistic latency ($14.8\text{ ms}$) and jitter.
   - **Dynamic Jitter Auto-Pruning:** When Wi-Fi links experience interference ($>40\text{ ms}$ RTT or $>1.5\%$ packet loss), the cluster auto-planner automatically prunes the slow wireless node and consolidates layers onto the low-latency Ethernet and USB tiers to protect generation throughput.
4. **Keyed 32-Byte RPC v11 / v10 Handshake (`GGUF_PROBE_V11` HMAC-SHA256 / `V10`)**:
   - Master and workers authenticate over raw TCP using 32-byte keyed auth frames (preferring v11 `N11C` HMAC-SHA256 with v10 `NONC` fallback). Rogue or unauthenticated nodes are rejected with `HTTP 502 Bad Gateway`.
5. **SSRF Guard & Internal IP Isolation**:
   - Strict SSRF guards on `/api/tools/fetch-url` reject loopback, RFC1918 private subnets, and cloud metadata IPs (`169.254.169.254`).

```bash
# Run the verification suite directly
python scripts/verify_cluster_environments.py

# Or run with host hypervisor / container auto-detection (Multipass, Docker, Podman, Namespaces)
bash scripts/vm_cluster_test.sh auto
```

---

## Deployment & Production

### 1. Container Test Topology

There is no root production `Dockerfile`; container images live under `tests/` and are for verification only:

```bash
docker compose -f tests/docker-compose.yaml up --build --abort-on-container-exit
docker compose -f tests/docker-compose.yaml down -v
```

### 2. Cloud Platforms (Google Cloud Run / Railway / Render / Heroku)

ClusterLab is fully compliant with 12-factor cloud deployment:
- **Port Binding:** Reads `PORT`, defaulting to `3000` (`silica-core/src/main.rs`).
- **Health Check:** `GET /health` reports service status for container probes.
- **Shutdown:** Stop the master process to terminate active streams; no explicit SIGTERM drain handler is installed.

### 3. Environment Variables

| Variable | Description | Default |
| :--- | :--- | :--- |
| `PORT` | HTTP port to bind the server | `3000` |
| `NODE_ENV` | Environment mode (`development`, `production`, `test`) | `production` |
| `UPSTREAM_LLAMA_URL` | Optional upstream `llama-server` / `clusterd` OpenAI endpoint | `""` |
| `VITE_APP_NAME` | Public client application title | `ClusterLab` |
| `CLUSTER_SECRET` | v11 HMAC-SHA256 / v10 handshake secret (must be non-default on `--bind 0.0.0.0`) | `clusterd-default-hmac-key` (loopback only) |
| `CLUSTER_API_TOKEN` | Bearer token required for non-loopback binds | unset |

---

## OpenAI-Compatible API Endpoints

ClusterLab exposes standard OpenAI `/v1` endpoints:

- `GET /health` — Service status, active model, and node telemetry
- `GET /v1/models` — List active model and available GGUF presets with cluster fit metadata
- `POST /v1/chat/completions` — Streaming (`stream: true`) SSE & JSON chat completions with per-node `x_cluster_trace`
- `GET /api/cluster/state` — Live telemetry and layer allocation plan
- `GET /api/hf/models?q=<search>` — Hugging Face Hub GGUF model explorer
- `GET /api/backends/script?os=windows|linux` — Downloadable tuned hardware runner script

