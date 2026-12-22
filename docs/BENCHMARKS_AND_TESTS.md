# Benchmarks, Verification Gates & Generic Test Results

This document describes Silica Cluster's automated CI verification gates, reproducible local preflight/benchmark harnesses, and sanitized reference hardware-class results.

---

## 1. Automated Verification Matrix

Every release build is gated across all four language stacks (TypeScript/React, Rust `clusterd`, Android Kotlin + C++17 NDK, and Python E2E/parity suites):

| Suite | Command | What It Verifies |
| :--- | :--- | :--- |
| **TypeScript Lint & UI Build** | `npm run lint && npm run build:client` | Strict `tsc --noEmit` + Vite production bundle for `rust-embed` |
| **Frontend & API Tests** | `npm test` | All 22 `*.test.ts` suites via `tsx --test` (planner, auth, QR/CRC-8, SSE parser, scanner, API/E2E against `clusterd`) |
| **Rust Format & Strict Clippy** | `cargo fmt --manifest-path silica-core/Cargo.toml -- --check && cargo clippy --manifest-path silica-core/Cargo.toml --all-targets -- -D warnings` | Zero warnings/lints across Linux, Windows, and macOS |
| **Rust Core Unit Suite** | `cargo test --manifest-path silica-core/Cargo.toml` | GGUF parsing, Strata/NVMe planning, additive latency physics, calibration endpoint, v11 HMAC & BWPR protocol, SSRF DNS-pinning guard, REPLICA pool failover |
| **Android Kotlin, NDK & Unit Gate** | `./gradlew :app:compileDebugKotlin :app:externalNativeBuildDebug :app:testDebugUnitTest` | Multi-ISA NDK `27.3.13750724` native build, 16 KB ELF `LOAD` alignment (`0x4000`), Room `MIGRATION_2_3`, fail-closed `RpcControlActivity`, `StandaloneInferenceEngine` JNI error bounds, and live parity JSON emission |
| **Native C++ Vulkan Gate Tests** | `g++ -std=c++17 -Wall -Wextra -Werror app/src/main/cpp/rpc_server_test.cpp -ldl -pthread -o rpc_server_test` | Hardware probe gates (`VK_KHR_16bit_storage`, API 1.2 minimum, NEON fallback) and default loopback binding checks |
| **Cross-Language Parity Guards** | `python3 scripts/check_request_dto_parity.py` & `python3 scripts/check_android_register_parity.py` | 1:1 wire parity across TypeScript UI, Rust DTOs/handlers, and Kotlin Android registration payload |
| **Python E2E & Safety Suite** | `python3 -m unittest discover -s tests -p "test_*.py" -v` | Multi-node RPC v11 handshakes, thermal shedding escalation, loopback proxy bypass invariants, benchmark helpers, CLI flag validation |

---

## 2. Reproducible Hardware Profiling Scripts

All hardware and performance scripts reject simulation mode cleanly when evaluating physical nodes:

### Preflight Hardware Check (Strict Mode)
```bash
python3 scripts/preflight_local_hardware.py --base-url http://127.0.0.1:3000 --strict
```
Verifies live `llama-server`, discrete GPU enumeration, verified native ggml-rpc device readiness, USB tunnel RTT <= 10 ms / 0% loss, and >= 80 Mbps `BWPR` throughput.

### Physical ARM64 NEON Baseline
```bash
python3 scripts/capture_neon_baseline.py \
  --model-dir /path/to/models \
  --serial <ANDROID_SERIAL_1> --serial <ANDROID_SERIAL_2>
```
Captures sustained decode (`tokens_per_s`) and prompt prefill (`prompt_per_s`) using `cpu-q8-4k` (`gpuOffloadLayers = 0`) into `reports/neon-baseline.json`.

### Multi-Model & Multi-Stage Harness
```bash
python3 scripts/benchmark_local_models.py --model-dir /path/to/models
python3 scripts/bench_stages.py --stage 5 --model-dir /path/to/models
```

Benchmark methodology: each config is warmed once, then measured over `--runs` (default 3) low-temperature requests with `cache_prompt=false` so prompt-processing speed is not inflated by llama-server's prompt cache. The report uses the **median** decode/prompt rate and records `min`/`max`/`stdev` in `decode_stats`/`prompt_stats`/`wall_stats`; TTFT comes from a separate streaming request. Long-context and topology validation failures are reported explicitly instead of being averaged away. Stage 5 summaries derive their model label and findings from the recorded JSON rather than assuming the original 27B model names.

### Calibration Smoke Check
```bash
curl -s -X POST http://127.0.0.1:3000/api/cluster/calibrate \
  -H "Authorization: Bearer $CLUSTER_API_TOKEN"
```
Measures host memory bandwidth, host CPU FLOPS, and runs 3x v11 handshake + 256 KB `BWPR` link calibration against every connected worker before redistributing layers in `plan`.

---

## 3. Generic Reference Hardware Behavior & Architectural Findings

Below are sanitized behavior profiles across representative device classes (physical device serials and host identifiers omitted; use the commands in Section 2 to measure exact `tok/s` on your specific silicon).

### A. Multi-Class Heterogeneous Cluster Compatibility

| Node Class | Probed OS / Arch | Runtime Backend & Memory Policy | Role & Layer Behavior |
| :--- | :--- | :--- | :--- |
| **Desktop Workstation (Discrete GPU 4–24 GB VRAM)** | Windows 10/11 / Linux `x86_64` | CUDA (`nvidia-smi`), ROCm DRM sysfs, or Vulkan + AVX2 CPU | Master Coordinator; anchors attention/KV & pinned layers with Strata 12% WDDM / 8% Linux VRAM safety reserve |
| **Apple Silicon Workstation (Unified Memory)** | macOS `aarch64` (`darwin`) | Apple Metal (`MTL0`) unified memory UMA fallback + P-core `perflevel0` pinning | Master or LAN Desktop Worker (`NodeOs::Linux` policy); never penalized as Edge-ARM or mobile RAM |
| **Modern ARMv8.2+ Mobile Node (e.g., Exynos / Snapdragon Flagship)** | Android 12–16 (`arm64-v8a`) | Dynamic `libggml-cpu-android_armv8.2_2.so` / `v8.6_1` (+dotprod/fp16/i8mm + KleidiAI), 45% physical RAM cap | USB-C triple-port ADB or 5 GHz LAN shard worker; Vulkan 1.1 drivers safely rejected by 1.2 honesty gate to ARM NEON |
| **Budget / Legacy ARMv8 Mobile Node** | Android 10–13 (`arm64-v8a`) | Dynamic `armv8.2_1` or `armv8.0_1` baseline NEON, automatic 5% LMK backoff | Secondary shard worker or `ReplicaPool` peer; zero-allocation guard (`0 MB`) below 768 MB `MemAvailable` |
| **Edge ARM64 SBC (e.g., Raspberry Pi)** | Linux `aarch64` (`edge-arm`) | `vcgencmd` thermal/throttle probes + OpenBLAS / NEON | Lightweight worker with thermal shed (`>=45 C`) and auto-prune if Master + wired links fit comfortably |

### B. Measured Optimization & Physics Takeaways (Reference Profiles)

1. **Multi-ISA ARMv8.2/v8.6 Dispatch vs ARMv8.0 Baseline & SVE2 Trap:**
   - Compiling `GGML_BACKEND_DL=ON` + `GGML_CPU_ALL_VARIANTS=ON` with explicit preference order (`armv8.6_1` -> `armv8.2_2` -> `armv8.2_1` -> `armv8.0_1`) eliminates silent baseline fallback while intentionally excluding `armv9.0_1` SVE2 libraries (avoiding 128-bit vector-length prefill regressions observed upstream in `llama.cpp`).
   - Reference ARMv8.2 Android devices dynamically load `libggml-cpu-android_armv8.2_2.so` and register clean ggml-rpc `CPU` buffers over USB-C ADB (`v11.0.0`). *(Note: earlier `neon-baseline.json` runs reported 7.64–8.18 tok/s with `allocated_layers: 0` on the phones — those measured the desktop master CPU, not Android NEON. Re-capture after forcing phone layers or running standalone on-device.)*
2. **Strata VRAM Tiering + NVMe Lazy Engram Offload:**
   - On sparse MoE / large conditional-embedding models (~20–35B total parameters, ~3B active parameters), pinning attention, KV cache, and shared projections inside Master VRAM while streaming cold routed experts and `engram/` companion weights via `mmap` lets low-VRAM hosts (e.g., 4–8 GB VRAM desktop GPUs) run large sparse models smoothly without thrashing PCIe or over-committing slow USB RPC hops in `Auto` mode.
3. **Sequential Pipeline vs Parallel `ReplicaPool`:**
   - Because single-stream pipeline parallelism (`-sm layer`) adds per-node compute + RPC RTT across network boundaries, `Auto` mode keeps compact 1B–7B models local when Master fits weights + context (`>= 115%` headroom), while `ReplicaPool` (`UpstreamPool` turn-weighted routing) scales concurrent multi-client throughput linearly across independent workers.
4. **USB-C vs Wi-Fi Transport Tiering & Stability:**
   - USB-C triple-port ADB (`50055+i / 51055+i / 52055+i`) and wired Ethernet deliver sub-10 ms RTT and consistent `BWPR` bandwidth with HTTP `+2000` worker lifecycle coordination and automatic `ro.serialno` deduplication when both USB and Wireless Debugging are enabled.
   - `2.4 GHz` Wi-Fi links automatically trigger CSMA/CA airtime micro-batch clamping (`-ub 64`) or auto-pruning when packet loss (`>1.5%`) or jitter (`>40 ms` p95 RTT) exceeds safe thresholds.

---

## 4. Generating Your Own Clean Report

To test end-to-end on clean local hardware without modifying tracked files (`reports/` is gitignored):

```bash
# 1. Start release Master
./silica-core/target/release/clusterd master --bind 127.0.0.1 --port 3000

# 2. Verify connected hardware & calibrate links
python3 scripts/preflight_local_hardware.py --base-url http://127.0.0.1:3000
curl -s -X POST http://127.0.0.1:3000/api/cluster/calibrate | python3 -m json.tool

# 3. Run reproducible benchmark into ignored ./reports/
python3 scripts/benchmark_local_models.py --model /path/to/model.gguf --output-dir reports/
```
