# Fleet Validation Runbook (Phase 5)

Operational, step-by-step guide to validate a **live** Silica Cluster fleet — physical
Android workers + a desktop Master — end to end. This complements
[BENCHMARKS_AND_TESTS.md](BENCHMARKS_AND_TESTS.md) (which documents CI gates and sanitized
reference profiles); this runbook is the **on-the-hardware procedure** to run before
flipping any default-on flag or shipping a release.

> **Why this exists:** several Phase 3 changes are flag-gated and *cannot* be validated in
> CI (no physical devices, no GPU, no LMK/thermal events). They require a real fleet. Run
> this runbook, capture the artifacts under `reports/`, and only then consider flipping
> `SILICA_SUPERVISOR_RECONNECT` (or any other opt-in) to default-on.

---

## 0. Prerequisites

| Requirement | Check |
| :--- | :--- |
| Desktop Master host | Windows / Linux / macOS, discrete GPU optional but recommended (4 GB+ VRAM for MoE tests) |
| Android devices | 2+ phones (Mali-G78 / Adreno 612 class or newer), USB-C data cables, **USB debugging** enabled |
| `llama-server` binary | Resolvable on the Master (`--version` prints; CUDA build reports CUDA/cuBLAS if testing GPU) |
| GGUF model(s) | At least one small (`~3B q8`) + one large MoE (`~20-35B`) for tiering tests |
| Toolchain | JDK 17, Android SDK + NDK `27.3.13750724`, Rust stable, Node 22, Python 3 |
| Env | `CLUSTER_SECRET` set to a **strong** value (never the default for LAN); `CLUSTER_API_TOKEN` for `--bind 0.0.0.0` |

```bash
# Sanity: devices visible
adb devices -l
# Sanity: toolchain
rustc --version && node --version && java -version
```

---

## 1. Build everything

```bash
# Web bundle (rust-embed needs dist/)
npm ci && npm run build

# Rust master (debug for iteration, release for benchmarking)
cargo build --manifest-path silica-core/Cargo.toml            # debug
cargo build --manifest-path silica-core/Cargo.toml --release  # release

# Android worker APK (arm64-v8a). Add -PsilicaWithVulkan=true for the Vulkan/ggml path.
./gradlew :app:assembleDebug
# Optional supervisor-flag build (Phase 3 validation, section 6):
./gradlew :app:assembleDebug -PsilicaSupervisorReconnect=true
```

**Pass criteria:** all three builds succeed; APK installs on a device
(`adb -s <serial> install -r --no-streaming app/build/outputs/apk/debug/app-debug.apk` —
plain `install` has hung on Windows).

---

## 2. Start the Master

```bash
# Loopback-only (USB-C ADB dev):
./silica-core/target/release/clusterd --port 3000 --bind 127.0.0.1

# LAN-exposed (requires a strong CLUSTER_SECRET + CLUSTER_API_TOKEN):
CLUSTER_SECRET=<strong> CLUSTER_API_TOKEN=<token> \
  ./silica-core/target/release/clusterd --port 3000 --bind 0.0.0.0
```

**Pass criteria:** `curl -fsS http://127.0.0.1:3000/health` returns `ok:true`;
`/api/cluster/beacon` advertises `protocolVersion: 11` and `handshakeVersion: 11`.

---

## 3. Attach + calibrate the fleet

```bash
# USB tunnels for 2 phones (host ports 50055/50056 + ggml 51055/51056 + control 52055/52056):
.\scripts\setup_android.ps1            # Windows (USB tunnels)
# or for 3+ phones:
./scripts/deploy_android_fleet.ps1 -MasterPort 3000          # triple ports 50055+i/51055+i/52055+i

# Strict hardware preflight (rejects simulation mode; requires llama-server, enumerated GPUs,
# nativeRpcReady, USB RTT <= 10ms / 0% loss / >= 80 Mbps):
python scripts/preflight_local_hardware.py --base-url http://127.0.0.1:3000 \
  --api-token <token> --require-workers 2 --strict

# Live link calibration (3x v11 handshake + 256 KB BWPR per worker, then layer redistribution):
curl -s -X POST http://127.0.0.1:3000/api/cluster/calibrate \
  -H "Authorization: Bearer <token>" | python -m json.tool
```

**Pass criteria:** `--strict` preflight exits 0; every worker shows `nativeRpcReady: true`,
`handshakeVerified: true`, and a measured `rttP95Ms` / `bandwidthMbps` in the calibrate reply.

---

## 4. N-node fault-injection + inference smoke

```bash
python scripts/verify_two_android_nodes.py --install \
  --max-devices 3 --native-rpc \
  --execution-topology sharded_rpc_layer \
  --manual-tensor-split "50,16.7,16.7,16.6" \
  --fault-tests --inference-smoke \
  --model /path/to/model.gguf --prompt "Reply with exactly one word." --max-tokens 48
```

**Pass criteria:** 5/5 fault-injection checks; all workers register as `verifiedWorkers`;
every worker reaches `ready/verified` with `residentLayersVerified: true`;
a streaming completion returns tokens from the distributed master (reference run: 3 phones,
12 master / 4-4-4 worker layers). A transient `probe retry` line is benign.

---

## 5. Stage benchmarks + NEON baseline

```bash
# 3-node and 5-node scaling stages:
python scripts/bench_stages.py --stage 3 --model-dir /path/to/models --primary <SERIAL_1> --secondary <SERIAL_2> --output reports/stage3.json
python scripts/bench_stages.py --stage 5 --model-dir /path/to/models --output reports/stage5.json

# Physical ARM64 NEON baseline (cpu-q8-4k, gpuOffloadLayers=0):
python scripts/capture_neon_baseline.py --model-dir /path/to/models --serial <SERIAL_1> --serial <SERIAL_2>
```

**Pass criteria:** `reports/stage*.json` + `reports/neon-baseline.json` produced; sustained
decode/prefill numbers are stable across repeats (no thermal-shed oscillation). Record the
measured `tok/s` against the reference profiles in BENCHMARKS_AND_TESTS.md section 3.

---

## 6. Phase 3 supervisor-flag validation (NEW — requires this runbook)

The `WorkerRuntimeSupervisor` reconnect engine is gated behind
`SILICA_SUPERVISOR_RECONNECT` (**default ON** since hardware validation; roll back with
`-PsilicaSupervisorReconnect=false`). CI cannot exercise it (no real crashes,
LMK, or thermal events). Re-validate it on the fleet after reconnect changes.

### 6a. Build + install the supervisor-enabled APK
```bash
./gradlew :app:assembleDebug -PsilicaSupervisorReconnect=true
adb -s <SERIAL> install -r --no-streaming app/build/outputs/apk/debug/app-debug.apk
```

### 6b. Manual-reconnect CTA (transactional reconnect)
1. Start sharing a phone; confirm it registers and serves layers.
2. Force the worker into `Degraded` (e.g. repeatedly kill the native RPC process, or
   `adb shell am crash <pkg>` until the watchdog budget of 5 exhausts).
3. Tap the Home **Reconnect** CTA.
   - **Expect (logcat `SilicaRpcService`):** `Manual worker reconnect requested (supervisor)`
     followed by the supervisor transaction phases, and the worker returning to
     `Connected+sharing` once the process logs `Starting RPC server`.
   - **Pass:** the CTA recovers the worker without an app restart; no duplicate worker
     processes (single-runtime guard).

### 6c. Crash-recovery handoff (defer-aware)
1. With the supervisor APK installed and sharing on, trigger a **persistent** crash
   (e.g. a model that OOM-kills the native child on every launch) so the watchdog exhausts
   its 5 restarts.
2. **Expect (logcat):** `[watchdog] Restart budget exhausted (5 attempts) - handing off to
   the supervisor for a defer-aware transactional reconnect` — and **exactly one** handoff.
3. While an LMK/thermal event is active, the supervisor should **defer** (log a deferred
   reason: `low memory` / `memory shedding active` / `thermal throttled` / `LMK backoff`)
   rather than reconnect into pressure, then recover once the pressure clears (or reach
   `Degraded` after the 120 s defer patience).
4. **Pass:** no reconnect loop (the handoff fires at most once per episode — after it, the
   supervisor is `Running` and further budget exhaustion falls through to the legacy
   Degraded + manual path). The coordinator's honest `Degraded` badge is never contradicted
   by a stale "connected" view.

### 6d. Flag-off regression (default build)
```bash
./gradlew :app:assembleDebug            # default: SILICA_SUPERVISOR_RECONNECT=false
```
Repeat 6b/6c with the **default** APK and confirm the **legacy** watchdog behavior is
unchanged (`staying Degraded; a manual reconnect is required`, no supervisor handoff log).
This proves the flag-off path is byte-for-byte the prior behavior.

**Capture:** `adb logcat -d -s SilicaRpcService > reports/supervisor-<scenario>.log` for each
scenario, plus the `reports/` benchmark artifacts. Only after 6a–6d all pass on real
hardware should `SILICA_SUPERVISOR_RECONNECT` be considered for default-on.

---

## 7. Teardown

```bash
# Stop workers + master; remove USB tunnels.
adb forward --remove-all   # tear down the USB triple-port tunnels
# Kill the master (Ctrl-C in its terminal, or):
#   Windows: Stop-Process -Name clusterd
#   Unix:    pkill clusterd
```

---

## 8. Artifact checklist

- [ ] `reports/stage3.json`, `reports/stage5.json`, `reports/neon-baseline.json`
- [ ] `reports/supervisor-manual-reconnect.log`, `reports/supervisor-crash-handoff.log`,
      `reports/supervisor-defer.log`, `reports/supervisor-flagoff-regression.log`
- [ ] Preflight `--strict` output (exit 0) + calibrate JSON
- [ ] Two-node fault-injection result (5/5) + streaming completion token count
- [ ] Measured `tok/s` recorded against BENCHMARKS_AND_TESTS.md reference profiles

If any supervisor scenario (6b–6d) fails, **do not** flip the flag; file the logcat capture
and the reproduction steps before changing the reconnect engine.