# Handover — Silica Cluster / ClusterLab

**Point-in-time handover for whoever resumes this work.** Read this first, then
[`AGENTS.md`](AGENTS.md) (canonical agent memory: commands, gotchas, wire agreements) and
[`CHANGELOG.md`](CHANGELOG.md) (what shipped). Last updated: **2026-12-20**.

---

## 1. What this project is

A **symmetric multi-OS LLM cluster**: a Rust master (`clusterd`, port 3000) orchestrates
desktop + Android workers running `llama.cpp` via ggml-RPC, with a data-driven planner that
shards model layers across heterogeneous hardware under hard zero-OOM / safe-RAM caps.

| Layer | Where | Notes |
| :--- | :--- | :--- |
| **Master server** | `silica-core/` (Rust) | `clusterd` is the **sole** canonical master (the old `server.ts` is retired). Embeds the web UI from `../dist/` via `rust-embed`. |
| **Android worker** | `app/` (Kotlin + Compose + CMake/NDK) | `librpc_server_exec.so` (v11/v10/BWPR listener). New connection-driven UI shell in `ui/silica/newui/`. |
| **Web UI** | `src/` (React 19 + Vite + TS) | `src/domain/starClusterPlanner.ts` is **legacy test/CLI code**, not the runtime planner. |
| **Desktop shell** | `src-tauri/` | Tauri 2 tray app wrapping `clusterd` as a loopback sidecar. |
| **Python E2E / tooling** | `tests/`, `scripts/` | Parity guards, benchmark harnesses, fleet deploy. |

---

## 2. State at handover

- **Branch:** `main`, tracking `origin/main`. **Working tree clean.** ~9 unpushed commits
  (remote is behind) — **pushing is a pending user decision**, not done.
- **All gates green** (verified this effort):
  - Rust: `cargo test` **148/148**, `clippy -D warnings` clean, `cargo fmt` clean, `cargo audit` clean (198 deps).
  - Web: `npm test` **157/157**.
  - Python: **26/26** (`test_protocol_vectors`, `test_loopback_proxy_bypass`, `test_benchmark_helpers`) + `check_planner_parity.py` (10 vectors) + `check_request_dto_parity.py` (4 documented diffs).
  - Android: `:app:testDebugUnitTest` **338/338** (run twice consecutively, incl. a forced `--rerun-tasks`), `:app:compileDebugKotlin` clean.
- **Not validated on hardware:** the Phase 3 supervisor reconnect path (flag-gated, default off) and any CUDA/Vulkan device-selection behavior. See §5.

### This effort's commits (newest first)
```
1292e35 docs: Phase 5 fleet-validation runbook incl. supervisor-flag validation procedure
3261949 test(android): idle main looper in AutoConnect endpoint-sync wait to fix load-induced flake
9887613 feat(android): supervisor crash-recovery handoff at watchdog budget exhaustion (flag-gated)
3e570cd feat(android): WorkerRuntimeSupervisor reconnect seam behind SILICA_SUPERVISOR_RECONNECT flag
06a1a4b ci+docs: supply-chain audit gates, planner-parity gate, beacon-v11 test, phase changelog
814e286 feat(android): connection-driven UI shell, RpcService runtime hardening, test isolation
2933919 feat(cluster): AppState decomposition, planner modularization + pool seam, engine hardening
```
Prior baseline (already present at handover start): `2dbd52d`, `1545093`, `d4e19c8`.

---

## 3. Architecture map (what changed & where)

### 3.1 `AppState` decomposition — `silica-core/src/state.rs`
`AppState` went **34 → 17 fields**, grouped into five owned service structs. Address fields as
`state.<group>.*`. Free functions keep their `&AppState` signatures (call sites untouched).

| Group struct | Fields | Notes |
| :--- | :--- | :--- |
| `caches: CacheStore` | hw / adb / snapshot TTL slots | `invalidate_hardware` / `set_adb_tunnels` / `invalidate_snapshot` |
| `reload: ReloadState` | jobs / active_job / job_seq / event_seq / assignment_epoch / in_progress / baseline RAM-VRAM | `new()` keeps seq/epoch **start-at-1** |
| `routing: RoutingState` | upstream_pool / registered_replicas / auto_deployed_replicas / failover_url | `Default` |
| `models: ModelState` | active_card / load_config / indexed_model_blobs / blob_sha256_cache | `Default` |
| `learning: LearningState` | history / last_history_save_epoch_s / chat_sessions / benchmarks | startup uses `with_stores(history, chat_sessions)`; tests use `default()` |

Remaining flat fields: `registry`, `engine`, `webgpu_queue`, `cluster_mode`, `http_client`,
`stream_http_client`, `api_token`, `pairing_codes`, `cluster_secret`, `boot_id`, `bind_host`, `port`.

**Extraction pattern (proven 8×):** scripted pure code motion, boundary-checked line ranges,
`pub(super)` visibility, **owned output structs** (a borrowed output pins the input lifetime and
causes E0502). Path rewrites use **trailing-dot-safe** patterns so same-named fields on other
structs (e.g. `WorkerLoadState.assignment_epoch` in `worker.rs`/`engine.rs` verify) are never hit.

### 3.2 Planner modularization — `silica-core/src/planner.rs` + `silica-core/src/planner/`
`planner.rs` root is the module hub (core DTOs, fingerprints, `compute_cluster_plan` ~620 lines).
**12 submodules** (`caps`, `compat`, `config`, `estimate`, `finalize`, `flags`, `partition`,
`pool`, `targeting`, `tiers`, `tuning`, `tests`). Cross-module helpers are `pub(super)`; keep new
planner code in the matching submodule, don't re-grow the root.

- **`pool.rs`** (newest): the pool-assessment seam — live-node filtering, safe-cap eval,
  fast-tier pool, first-pass context, pruning loop → owned `PoolAssessment<'a>` behind
  `assess_pool(nodes_input, card, cfg)`. `evaluated` carries the input-slice lifetime; the
  first-pass context / `fast_tier_fits` stay module-local. `total_model_need_mb` is returned
  because the **targeting** stage reads the first-pass value before the DP section recomputes it.

### 3.3 Android worker reconnect — `app/.../service/`
- **`rpc/WorkerRuntimeSupervisor.kt`**: transactional reconnect engine
  (quiesce → teardown → bind → register → heartbeat), bounded backoff, defer handling, honest
  `SupervisorPhase` stream. Driven via the **`WorkerRuntimeOps`** seam (RpcService implements it).
- **`RpcService.kt`**: implements `WorkerRuntimeOps` (7 methods delegating to existing primitives:
  `stopWorkerAndFreeRam`, `startWorkerPipeline`, `notifyMasterViaUdpOrHttp`,
  `startMasterHeartbeatLoop`, mem/thermal/LMK defer, `nativeProcess?.isAlive`).
- **Flag:** `BuildConfig.SILICA_SUPERVISOR_RECONNECT` (**default off**; build with
  `-PsilicaSupervisorReconnect=true`). Wired paths (flag-on only):
  1. **Manual-reconnect CTA** (`requestManualReconnect`) → `supervisor.manualReconnect`.
  2. **Crash-recovery handoff** at watchdog budget exhaustion (`restartAttempt >= 5`) →
     `supervisor.handleUnexpectedStop`, **phase-guarded** to fire only while the supervisor is
     `Idle`/`Degraded` (prevents reconnect loops; after handoff it's `Running` and later
     exhaustion falls through to legacy Degraded+manual).
- **Flag-off = byte-for-byte legacy behavior** (verified: 338/338 with flag off).

### 3.4 Cross-language parity (keep in sync)
- **Android safe-RAM cap:** Rust `memory_policy.rs` ↔ Kotlin `DynamicLoadBalancer.androidSpawnSafeCapMb`
  ↔ TS `starClusterPlanner.computeAndroidSafeCap`. Drift gate: `scripts/check_planner_parity.py`
  (wired into CI `python-e2e`). It extracts constants/shape/fixture-wiring — it does **not**
  reimplement the formula (a 4th impl would itself drift).
- **Wire DTOs:** camelCase register/inspect/reload (43-field register DTO via
  `tests/test_android_register_parity.py`); v10 bytes + golden vectors; beacon advertises
  **protocolVersion 11 / handshakeVersion 11**.

---

## 4. How to run the gates

```bash
# Rust (build client first - rust-embed needs dist/)
npm run build:client
cargo build --manifest-path silica-core/Cargo.toml          # debug (npm test rejects stale binaries)
cargo test  --manifest-path silica-core/Cargo.toml
cargo clippy --manifest-path silica-core/Cargo.toml --all-targets -- -D warnings
cargo fmt --manifest-path silica-core/Cargo.toml -- --check
cargo audit                                                  # run in silica-core/

# Web
npm run lint && npm test

# Python parity + E2E-safe suites
python scripts/check_planner_parity.py
python scripts/check_request_dto_parity.py
python -m unittest tests.test_protocol_vectors tests.test_loopback_proxy_bypass tests.test_benchmark_helpers -v

# Android (set ANDROID_HOME; NDK 27.3.13750724, CMake 3.22.1, arm64-v8a)
./gradlew :app:compileDebugKotlin :app:testDebugUnitTest
# APK: ./gradlew :app:assembleDebug   (add -PsilicaWithVulkan=true / -PsilicaSupervisorReconnect=true as needed)
# Install on Windows: adb -s <serial> install -r --no-streaming app/build/outputs/apk/debug/app-debug.apk
```

---

## 5. Remaining work (resume context)

### Blocked on physical hardware (your fleet)
1. **Phase 5 fleet validation** — execute [`docs/FLEET_VALIDATION_RUNBOOK.md`](FLEET_VALIDATION_RUNBOOK.md)
   on 2+ real Android phones + master (+ dGPU for MoE/GPU tests). This is the **gate** for §5.3.
2. **Phase 4: CUDA/Vulkan device selection** (`planner/tiers.rs`) — beyond the current advisory
   warning (`hardware::binary_has_cuda_support`); needs a dGPU to validate.
3. **Phase 4: slow model load/reload** — needs profiling on real hardware; don't optimize blind.

### Blocked on a user decision
4. **Task 2 — share-lifecycle wiring** (`supervisor.startShared/stopShared`): **deferred on
   purpose.** `WorkerController.startWorker` is fire-and-forget (returns `Started` immediately);
   `supervisor.startShared` is wait-for-ready (blocks up to 90s). Routing one through the other
   changes the coordinator's connect-flow timing and risks double-control. Needs a design call +
   hardware validation. **Do not force it.**
5. **Terminal logs in the new UI** — CHANGELOG records logs/diagnostics as "legacy-only **by
   decision**"; reversing is a product call.
6. **Flip `SILICA_SUPERVISOR_RECONNECT` default-on** — only after the runbook's §6 supervisor
   scenarios pass on hardware.
7. **Push commits / trigger CI** — ~9 unpushed commits; pushing is the user's call.

### Known flake (fixed, watch for regression)
- `SilicaViewModelAutoConnectTest > telemetry endpoint sync…` used to time out under full-suite
  load (Robolectric PAUSED looper never idled the `Dispatchers.Main` sync collector). Fixed by
  idling the looper in the poll loop (commit `3261949`). If it re-flakes, check that idling is
  still in the wait loop.

---

## 6. Hard-won gotchas (read before editing)

- **PowerShell:** `&&` chaining **breaks variable assignment** — use `;`. Run gradle via
  `cmd /c "gradlew.bat <task> --console=plain --offline > $env:TEMP\log 2>&1"` then read the log
  (direct piping gets the child killed on slow runs). A `--rerun-tasks` run can outlast the tool
  timeout but still finish — check the log/exit code.
- **Stale binary:** `npm test` harness **rejects** a `clusterd` binary older than the Rust source —
  always `cargo build` before `npm test` (or set `SILICA_ALLOW_STALE_CLUSTERD=1`).
- **Line endings:** `core.autocrlf=true`; source files are **LF**. `LF will be replaced by CRLF`
  warnings on `git add` are benign. Keep new files LF.
- **rust-embed:** compiles `../dist/` at build time — `npm run build:client` before `cargo build`/`cargo test`.
- **Secrets:** default `clusterd-default-hmac-key` is refused for non-loopback binds/registration;
  loopback dev works with a loud startup warning. Don't broadcast the secret; keep CORS permissive-free.
- **Android worker ports:** triple ports `50055+i` (handshake) / `51055+i` (ggml RPC) / `52055+i`
  (HTTP control). All three must be `adb forward`ed; a missing `+2000` forward breaks distributed reloads.
- **Native spawn:** via `RpcInitializationPlan.argv` direct `ProcessBuilder` — **no** `/system/bin/sh -c`
  (injection surface removed). Don't reintroduce shell strings.
- **Planner context:** stock llama.cpp can't shard context; KV is per-layer charged to the owning
  node. Distributed `--rpc` plans emit `--cache-ram 0` and omit `--cache-reuse` (upstream issue #26128).

---

## 7. Key file locations

| Concern | File |
| :--- | :--- |
| AppState + groups | `silica-core/src/state.rs` |
| Planner root + seams | `silica-core/src/planner.rs`, `silica-core/src/planner/*.rs` |
| Safe-RAM policy (parity source of truth) | `silica-core/src/memory_policy.rs` |
| Engine supervisor / reload | `silica-core/src/engine.rs`, `silica-core/src/routes/engine.rs` |
| Supervisor reconnect engine | `app/src/main/java/com/example/service/rpc/WorkerRuntimeSupervisor.kt` |
| Worker runtime + ops adapter | `app/src/main/java/com/example/service/RpcService.kt` |
| Connection coordinator | `app/src/main/java/com/example/service/connect/MasterConnectionCoordinator.kt` |
| New UI shell | `app/src/main/java/com/example/ui/silica/newui/` |
| Fleet runbook | `docs/FLEET_VALIDATION_RUNBOOK.md` |
| CI gates | `.github/workflows/ci.yml` |
| Parity guards | `scripts/check_planner_parity.py`, `scripts/check_request_dto_parity.py`, `scripts/check_android_register_parity.py` |

---

## 8. Suggested resume order

1. **Fleet session** (hardware): run `docs/FLEET_VALIDATION_RUNBOOK.md` §1–5, then §6 supervisor
   validation. Capture `reports/` artifacts.
2. If §6 passes → decide on flipping `SILICA_SUPERVISOR_RECONNECT` default-on (§5.6).
3. Design call on share-lifecycle wiring (§5.4) if you want the supervisor to own share start/stop.
4. Phase 4 debt (CUDA selection, load profiling) once hardware data is in hand.
5. Push the accumulated commits + watch CI (§5.7).

*Nothing in this repo is committed-on-your-behalf beyond the listed commits; the tree was clean
at handover.*