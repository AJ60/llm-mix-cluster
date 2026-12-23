# Handover — Silica Cluster / ClusterLab

**Point-in-time handover for whoever resumes this work.** Read this first, then
[`AGENTS.md`](AGENTS.md) (canonical agent memory: commands, gotchas, wire agreements) and
[`CHANGELOG.md`](CHANGELOG.md) (what shipped). Last updated: **2026-12-23**.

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

- **Branch:** `main` at **`936021c`** — **pushed to `origin/main` 2026-12-23** (`7c07f4a..936021c`, 10 commits; working tree clean, in sync). Includes the Phase 0 security pass (per-device pairing tokens + worker-control auth; see below and `docs/TLS_AND_SCOPED_TOKENS.md` §0). All Phase 0–3 audit fixes, P0/P1 hardening, `RpcService.kt` 3-module extraction, and the 4-node hardware E2E verification are committed.
- **Phase 0 security pass (committed `3eab5dd`, 2026-12-23):** `device_tokens.rs` registry (`devices.json`, SHA-256 hashes, `sil_dev_`/`sil_wctl_` tokens, revoke/rotate under admin-gated `/api/pairing/devices*`); claim issues per-device tokens only (global secrets behind `SILICA_PAIRING_LEGACY_SECRETS=1`); registration binds `device_id`→`node_id` and `post_worker_control`/replica calls send only the per-node worker-control token (never the admin bearer); Android keeps `pairedApiToken` + `pairedWorkerControlToken` as separate Keystore-encrypted prefs and its `+2000` listener **fails closed** (escape hatch `-PsilicaRequireWorkerControlAuth=false`); standalone `clusterd worker` reads `SILICA_WORKER_CONTROL_TOKEN` (legacy loopback behind `SILICA_ALLOW_LEGACY_WORKER_CONTROL_AUTH=1`); browser security headers + CSP with `public/theme-init.js`; legacy `?apiToken=` links removed; headless scripts (`deploy_android_fleet.ps1`, `setup_android_node.ps1/.sh`, `verify_two_android_nodes.py`, `benchmark_local_models.py`) provision per-device tokens via `cluster_test_lib.provision_worker_tokens` with 429 backoff. Gates re-run green: Rust `cargo fmt`/`clippy -D warnings`/`test --locked` **161/161** + release/debug builds; `npm run lint` + `npm test` **159/159** + `npm run build`; Python `check_request_dto_parity.py`, `check_planner_parity.py`, `check_android_register_parity.py` OK + CI-safe unittest subset OK; Android `:app:compileDebugKotlin` + `:app:testDebugUnitTest` green. **Fleet hardware validation of the token flow still pending.**
- **Local gates verified (pinned Rust 1.100.0 + Node 24.19.0, 2026-12-22/23):**
  - Rust (`silica-core`): `cargo fmt --check` clean, `cargo clippy --locked --all-targets -- -D warnings` clean, `cargo test --locked` **152/152** (parallel), release & debug builds green.
  - Tauri (`src-tauri`): `cargo fmt` clean, `cargo clippy --locked --all-targets -- -D warnings` clean, `cargo test --locked` **2/2**.
  - Web & CLI: `npm run lint` (`tsc --noEmit && tsc -p tsconfig.cli.json --noEmit`) clean, `npm run build:client` clean (`dist/` **893 KB**, −35%), `npm test` **156/156**.
  - Python: `check_planner_parity.py` OK, `check_request_dto_parity.py` OK, full `python -m unittest discover -s tests -p "test_*.py" -v` **89 tests, OK (1 skipped: Windows-only Android host-compile E2E)**.
  - Android: `:app:compileDebugKotlin` (**0 warnings**), `:app:externalNativeBuildDebug` (NDK 27, arm64-v8a), `:app:assembleDebug`, `:app:testDebugUnitTest` **351/351**.
- **4-node live hardware E2E (2026-12-22/23, RTX 3050 PC + Unsloth `llama-server.exe` v1.1.1-dev build 13171 CUDA0 + 3 USB Android devices):**
  - `<PHONE_A>` (`SM-G990E`): `v11` OK (3.5 ms), `RPC0: 127.0.0.1:51056` (`7299 MiB`, `safeCapMb=2900`).
  - `<TABLET_A>` (`SM-X216B`): `v11` OK (17.6 ms), `RPC1: 127.0.0.1:51055` (`7400 MiB`, `safeCapMb=2737`).
  - `<PHONE_B>` (`Redmi Note 7 Pro`): `v11` OK (7.0 ms), `RPC2: 127.0.0.1:51057` (`3548 MiB`, `safeCapMb=1049`).
  - Fault-injection suite: **5/5 PASS** (incl. Windows-reserved port avoidance `<TABLET_A> -> 50066`).
  - Distributed inference smoke (`qwen2.5-0.5b-instruct-q4_k_m.gguf`, `--manual-tensor-split "40,20,20,20"`): **48 tokens / 236 chars**, zero worker crashes, zero false-positive CUDA warnings.
- **P0/P1 + Phase 0–3 audit fixes (committed `c5c1e5f`, `929957c`, `feffad6`, `2428823`):** Rust 1.100 pin (`rust-toolchain.toml`, CI `@1.100.0`, `--locked`); UTF-8 log-tail truncation; `binaryPath` allowlist; SSRF/URL guards & no `Authorization` forwarding to non-loopback; `adb shell` extra sanitization; snapshot-cache hysteresis; `min_layers_per_worker` ordering; loopback `Host` header check; fail-closed nonce; raw-byte SSE buffering; atomic JSON writes; single-flight `HW_PROBE_LOCK`; quant-aware MoE estimate; `record_worker_control_failure()` dedup; `worker.rs` stderr drain, fresh `safe_cap_mb`, and v11 experimental warning; dynamic `ggml-cuda.*` CUDA detection; Android Option B teardown session guard, encrypted pairing prefs, capped `DynamicLoadBalancer.evaluate()`, `waitFor()` before nulling child, `@Volatile` runtime fields, fixed 200-entry `eventLogs` ring buffer, port cap `63535`, ProGuard `onToken` keep, `shared_ptr` telemetry flag, UTF-8 JNI string conversion, zero Kotlin warnings, and `RpcService.kt` extraction (`5,592 → 4,269` lines into `WorkerLoadController.kt`, `ThermalScalingPolicy.kt`, `HardwareProbe.kt`); masked API token snippets; `bin/silica.ts` fixes + `tsconfig.cli.json`; Tauri health/log/tray/unit tests; fail-closed release signing + Rust cache + flag-off Android CI matrix; removed ~443 KB unused `public/` assets, `bun.lock`, `dto_parity_allowlist.json`, and `qrEncoder.ts`; split React vendor chunk; added `docs/TLS_AND_SCOPED_TOKENS.md`.
- **Performance pass (committed `1d497e2`, 2026-12-20):** snapshot entry cache (`Arc<Value>` + pre-serialized body + ETag, 3s TTL, conditional GET/304, register reuse up to 10s now invalidated on plan-relevant telemetry changes), no duplicate plan builds in learned-profile lookup/chat EMA, history saves moved off the async runtime under an epoch guard + save lock, Android conditional state polling, `clearLmkBackoff` auto-clear after 10 min stable serving, event-driven supervisor bind wait + `[supervisor]` logcat transitions, adaptive ADB tunnel refresh, and median/`cache_prompt=false` benchmark methodology with data-derived Stage 5 summaries. Details in `CHANGELOG.md`.
- **Hardware validation (2026-12-20, 2-phone USB fleet + RTX 3050 master):** runbook §1–6
  executed. Supervisor flag-on: §6b manual reconnect (`Manual worker reconnect requested (supervisor)`
  → teardown → respawn → register) and §6c SIGABRT crash handoff (exactly one handoff; supervisor
  teardown → respawn → register; no native process left during handoff) passed; §6d flag-off
  regression stayed on legacy Degraded (no supervisor handoff). Stage 5 completed with substituted
  local models (original Bonsai 27B / Inkling files absent); `preflight --strict` fails only the
  RTT p95 ≤10 ms threshold (measured 10.6–15.2 ms). See §5 for artifacts and open gaps.
- **Not validated on hardware:** CUDA/Vulkan device-selection behavior; and the **Option B share
  flow** (non-blocking `startWorker` + `markShareStartFailed`) — unit-tested at the coordinator/
  supervisor level but not yet fleet-soaked. The supervisor `[supervisor]` logging, crash handoff,
  and 10-min LMK auto-clear **were** hardware-validated (2026-12-20/21 follow-ups). See §5.

### Recent commits (newest first — in sync with `origin/main`, pushed 2026-12-23)
```
936021c docs: reconcile AGENTS.md with current codebase (stale counts, npm ci note, test-harness stale-binary guard)
ef6e1e2 docs: correct HANDOVER commit references after amend
3eab5dd feat(security): per-device pairing tokens + fail-closed worker-control auth
7c65aac Merge branch 'main' of https://github.com/AJ60/llm-mix-cluster
d94e07c chore: redact device serials from tracked docs and remove AI Studio boilerplate
397caa3 docs: refresh HANDOVER, AGENTS, and CHANGELOG for Phase 0-3 and 4-node E2E
2428823 fix(e2e): detect dynamic ggml-cuda backend, skip WinNAT-reserved ADB ports, fix safeCapMb log
feffad6 refactor(android,web,docs): extract 3 modules from RpcService.kt, drop dead qrEncoder, add TLS design doc
929957c refactor(core,android): single-flight hw cache, quant-aware MoE, reload dedup, 0 warnings
c5c1e5f fix: P0/P1 hardening, Phase 0-2 bug/security fixes, CI & bundle slim-down
4fa1a66 docs: refresh HANDOVER for Option B share-lifecycle, new-UI logs, deferred P2/P3, fleet-soak gate
0685eb3 fix(android): non-blocking share start (Option B) + complete new-UI logs screen
7050a6c feat(android): wire share-lifecycle to supervisor + add logs view to new UI
00b4342 feat(android): default SILICA_SUPERVISOR_RECONNECT on after hardware validation
```
Earlier baseline: `1292e35` (fleet runbook), `3261949`, `9887613`, `3e570cd` (supervisor seam),
`06a1a4b`, `814e286`, `2933919` (AppState/planner), `2dbd52d`, `1545093`, `d4e19c8`.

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
| `learning: LearningState` | history / last_history_save_epoch_s / chat_sessions / benchmarks / history_save_lock | startup uses `with_stores(history, chat_sessions)`; tests use `default()` |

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
- **Flag:** `BuildConfig.SILICA_SUPERVISOR_RECONNECT` (**default ON** since hardware validation;
  roll back with `-PsilicaSupervisorReconnect=false`). Wired paths:
  1. **Share lifecycle (Option B, non-blocking):** `WorkerController.startWorker` fires
     `supervisor.startShared` on `serviceScope` and returns `Started` immediately (the coordinator
     mutex is never held across the ~90s bind); a failed start reconciles async via
     `MasterConnectionCoordinator.markShareStartFailed` → `Connected(sharing=false)`, same-master
     guarded. `stopWorker` → `supervisor.stopShared`.
  2. **Manual-reconnect CTA** (`requestManualReconnect`) → `supervisor.manualReconnect`.
  3. **Crash-recovery handoff** at watchdog budget exhaustion (`restartAttempt >= 5`) →
     `supervisor.handleUnexpectedStop`, **phase-guarded** to fire only while the supervisor is
     `Idle`/`Degraded` (prevents reconnect loops; after handoff it's `Running` and later
     exhaustion falls through to legacy Degraded+manual).
- **Flag-off (rollback) = byte-for-byte legacy behavior**; the default-on path is hardware-validated
  (crash handoff, manual reconnect, LMK auto-clear) and unit-tested (348/348). The Option B share
  flow itself is still pending a fleet soak.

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
1. **Option B share-flow fleet soak (PENDING — the immediate next hardware step).** The non-blocking
   `startWorker` + `markShareStartFailed` share lifecycle is unit-tested at the coordinator/supervisor
   level but has **no fleet soak and no automated glue test** (a real integration test needs a
   supervisor-injection seam). On the fleet: build the current APK (supervisor default ON), share from
   a phone, confirm the worker registers and Home shows `Connected · Sharing`; optionally force a bind
   failure to watch `markShareStartFailed` drop to `Connected` (not sharing).
2. **Phase 5 fleet validation — completed 2026-12-20 (historical record).** Runbook §1–6 executed
   with two USB phones (`<PHONE_A>` Samsung SM-G990E, `<PHONE_B>` Redmi Note 7 Pro) + RTX 3050
   master, with substituted local models. Results and artifacts:
   - **Gates:** all software gates green (see §2).
   - **Two-device verify / fleet deploy / calibration:** 5/5 fault-injection + inference smoke
     (48 tokens) PASS (`reports/two-node-verify.log`); 2 workers registered with
     `native_rpc_ready=True` (`reports/fleet-deploy.log`); `POST /api/cluster/calibrate` → RTT p95
     5.8–18.4 ms, BW 114–143 Mbps, 0% loss (`reports/calibrate.json`).
   - **Preflight `--strict`:** all checks pass except RTT p95 ≤10 ms (10.6–15.2 ms measured;
     `reports/preflight-strict.log`). Beacon check fixed for protocol v11.
   - **NEON baseline (invalid — retracted 2026-12-22):** `reports/neon-baseline.json` (7.64 tok/s) and `.prev.json` (8.18 tok/s) had `allocated_layers: 0` on both phones — they recorded the desktop master CPU speed, not Android ARM NEON. `scripts/capture_neon_baseline.py` now refuses to emit baselines when `allocated_layers == 0`.
   - **Stage 5 scaling (`reports/stage5.json`, `reports/stage5-summary.md`,
     `reports/stage5-run.log`):** completed with local substitutes (Nanbeige4.3-3B-AD-IQ3_XXS,
     Qwen4-35B-A3B-UD-IQ4_XS split, qwen2.5-0.5b); no validation failures. Summary header still
     says "Ternary-Bonsai 27B" (hardcoded in `scripts/bench_stages.py:149`) — note when reading.
   - **Supervisor flag-on (`-PsilicaSupervisorReconnect=true`):**
     - §6c SIGABRT: 5 kills → exactly one `[watchdog] Restart budget exhausted (5 attempts) -
       handing off to the supervisor for a defer-aware transactional reconnect`; supervisor
       teardown → spawn → `Starting RPC server`; single native process; master shows
       `native_rpc_ready=True`; second budget exhaustion while supervisor `Running` fell back to
       legacy `staying Degraded` (at-most-once handoff verified).
     - §6b manual CTA: tapped "Reconnect worker" in Home → `Manual worker reconnect requested
       (supervisor) - restarting RPC runtime` → `Worker stopped & RAM freed (supervisor teardown
       (attempt 1))` → new native child → registered; master `native_rpc_ready=True`.
     - Evidence: `reports/supervisor-crash-handoff.log`,
       `reports/supervisor-manual-reconnect.log`.
   - **Supervisor flag-off (default APK) & §6d regression:** rebuilt `:app:assembleDebug` without
     `-PsilicaSupervisorReconnect`; 5× SIGABRT → legacy
     `[watchdog] Restart budget exhausted (5 attempts) - staying Degraded; a manual reconnect is
     required`, **no** handoff line. Evidence: `reports/supervisor-flag-off-crash.log`,
     `reports/fleet-deploy-flagoff.log`.
   - **Known gaps / decisions:** at validation time `clearLmkBackoff` was never called and
     `WorkerRuntimeSupervisor` had no logcat logging; both are addressed in the performance pass
     (`LMK_BACKOFF_STABLE_RESET_MS = 10 min` auto-clear, `[supervisor]` transition logs). A 2026-12-20
     USB follow-up (SM-G990E + SM-X216B) re-validated the handoff and `[supervisor]` transition logs
      plus the no-second-handoff Degraded path (`reports/supervisor-single-phone-*.log`). The
      10-minute LMK auto-clear was then exercised on hardware (SIGKILL -> exit-137 latch -> 30s
      cooldown respawn -> +10 min `[lmk-backoff] ... clearing LMK backoff`, `recent_lmk_kill` clearing
      to false; `reports/lmk-autoclear-revalidation.log`);
      manual runbook models absent; worker fault-injection requires
     `SILICA_DISABLE_ADB_AUTO_CONNECT=1` on `clusterd` (discovery auto-connect otherwise force-stops
     and relaunches the worker, masking the crash test).
3. **Phase 4: CUDA/Vulkan device selection** (`planner/tiers.rs`) — beyond the current advisory
   warning (`hardware::binary_has_cuda_support`); needs a dGPU to validate.
4. **Phase 4: slow model load/reload** — needs profiling on real hardware; don't optimize blind.

### Resolved this cycle (were user decisions — all DONE)
1. **Task 2 — share-lifecycle wiring** (`supervisor.startShared/stopShared`): **DONE (Option B,
   non-blocking).** User approved wiring. `WorkerController.startWorker` fires
   `supervisor.startShared` on `serviceScope` and returns `Started` immediately, so the
   coordinator mutex is never held across the ~90s bind; a failed start is reconciled async via
   the new `MasterConnectionCoordinator.markShareStartFailed`, dropping to `Connected(sharing=false)`
   (same-master guarded so it can't clobber a newer start). `stopWorker` → `supervisor.stopShared`
   (quiesces heartbeat + settles SupervisorState to Idle). Legacy fire-and-forget path preserved
   when flag is off. Headless `ACTION_AUTO_DETECT_MASTER`/`ACTION_START_WORKER` provisioning still
   binds directly. Coordinator reconciliation tests added; Android suite 348/348. **Hardware
   validation of the share flow still pending.**
2. **Terminal logs in the new UI** — **DONE.** User approved. `SilicaLogsScreen` (Logs tab, list
   icon) ports the legacy Command-screen terminal: color-coded severity, All/Net/Guard/RPC filter
   chips, copy, clear, and follow-the-tail auto-scroll over `RpcService.telemetry.eventLogs`. The
   filter is a tested pure function (`filterLogs`). Reverses the "legacy-only" decision.
3. **Flip `SILICA_SUPERVISOR_RECONNECT` default-on** — **DONE.** Runbook §6 supervisor scenarios
   passed on hardware and the follow-ups (`clearLmkBackoff` auto-clear, `[supervisor]` logging) are
   hardware-validated; the build default is now `true` (rollback `-PsilicaSupervisorReconnect=false`).
    Android suite 348/348 with the flag on.
4. ~~Push commits / trigger CI~~ — **Done (2026-12-23):** `7c07f4a..936021c` (10 commits) pushed to `origin/main`; CI runs remotely.

### Remaining / deferred (P2/P3)
- **Further `RpcService.kt` decomposition** — reduced from `5,592 → 4,269` lines (`WorkerLoadController.kt`, `ThermalScalingPolicy.kt`, `HardwareProbe.kt` extracted); remaining candidates are `WorkerControlServer` and `MasterRegistrationClient`.
- **TLS + per-device scoped tokens** — Milestone A (per-device tokens, `devices.json` registry, revoke/rotate, fail-closed `+2000` worker-control auth, per-node control-token forwarding, script provisioning) is **implemented (`3eab5dd`)**; see `docs/TLS_AND_SCOPED_TOKENS.md` §0 for the shipped surface and rollout flags. Milestones B–D (TLS/SPKI pinning, v12 per-device HMAC, strict cleartext) remain proposed. **Hardware validation of the token flow on the fleet is pending** (pair → register → reload with `sil_wctl_` auth, plus one revocation round-trip).
- **True per-phone NEON baseline & value-prop benchmarks** — re-capture NEON with `allocated_layers > 0` (now enforced by `capture_neon_baseline.py`), and benchmark a model exceeding master RAM + `ReplicaPool` multi-client throughput.
- **Legacy Android UI retirement** — keep behind `-PsilicaNewUi=false` until diagnostics/role/calibration are ported into `newui/`.
- ~~Push commits / trigger CI~~ — **Done (2026-12-23, pushed `7c07f4a..936021c`).**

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
- **Compose Material icons are extension properties:** `Icons.Filled.X` will NOT compile without
  `import androidx.compose.material.icons.filled.X` (the icons live in `material-icons-extended`,
  already a dependency). Prefer the non-deprecated `Icons.AutoMirrored.Filled.X` for directional
  icons (e.g. `List`). Likewise `FontFamily` is `androidx.compose.ui.text.font.FontFamily` (not
  `androidx.compose.ui.text.FontFamily`).
- **Share start must stay non-blocking:** `RpcService.startWorker` fires `supervisor.startShared` on
  `serviceScope` and returns `Started` immediately. Do NOT await it inline — `setShareEnabled` holds
  the coordinator `Mutex` across `startWorkerFor`, and `startShared`→`bind()` waits up to
  `WORKER_BIND_TIMEOUT_MS` (90 s); blocking there stalls every coordinator operation. A failed start
  reconciles via `markShareStartFailed` (same-master guarded).
- **Fixed `eventLogs` ring buffer:** `RpcService.appendLog` now uses a fixed 200-entry ring buffer and a `ThreadLocal<SimpleDateFormat>` (the old 50/200 truncation quirk is gone).

---

## 7. Key file locations

| Concern | File |
| :--- | :--- |
| AppState + groups | `silica-core/src/state.rs` |
| Per-device/worker-control token registry | `silica-core/src/device_tokens.rs` |
| Planner root + seams | `silica-core/src/planner.rs`, `silica-core/src/planner/*.rs` |
| Safe-RAM policy (parity source of truth) | `silica-core/src/memory_policy.rs` |
| Engine supervisor / reload | `silica-core/src/engine.rs`, `silica-core/src/routes/engine.rs` |
| Supervisor reconnect engine | `app/src/main/java/com/example/service/rpc/WorkerRuntimeSupervisor.kt` |
| Worker runtime + ops adapter | `app/src/main/java/com/example/service/RpcService.kt` |
| Connection coordinator | `app/src/main/java/com/example/service/connect/MasterConnectionCoordinator.kt` |
| New UI shell | `app/src/main/java/com/example/ui/silica/newui/` |
| New-UI logs screen + filter | `app/src/main/java/com/example/ui/silica/newui/SilicaLogsScreen.kt` |
| Fleet runbook | `docs/FLEET_VALIDATION_RUNBOOK.md` |
| CI gates | `.github/workflows/ci.yml` |
| Parity guards | `scripts/check_planner_parity.py`, `scripts/check_request_dto_parity.py`, `scripts/check_android_register_parity.py` |

---

## 8. Suggested resume order

1. **Phase 0 token-flow fleet validation** (§5 deferred TLS item) — the immediate next hardware step:
   pair a phone via the QR/claim flow, confirm it registers with its per-device token, run a reload so
   the master drives `+2000` with the node's `sil_wctl_` control token, then revoke the device and
   confirm the node leaves the pool. One `deploy_android_fleet.ps1` run exercises the whole
   provisioning path end-to-end.
2. **Option B share-flow fleet soak** (§5 hardware item 1) — build the current APK (supervisor
   default ON), share from a phone, confirm register + `Connected · Sharing`; optionally force a
   bind failure to see `markShareStartFailed` drop to not-sharing.
3. **Phase 4 debt** (CUDA/Vulkan selection, slow load/reload profiling) once hardware data is in hand.
4. **Deferred P2/P3** (§5): RpcService decomposition, planner `pool.rs` seam, value-prop benchmark,
   CI flag-off matrix, build warnings, docs quickstart.
5. ~~Fleet validation runbook §1–6~~ **Done (2026-12-20).** ~~Supervisor default-on~~ **Done.**
   ~~Share-lifecycle wiring~~ **Done (Option B).** ~~Push~~ **Done (2026-12-23, `7c07f4a..936021c`).**

*Working tree is clean on `main` at `936021c`, in sync with `origin/main` (pushed 2026-12-23). The 4-node hardware E2E and all software gates passed; next steps are the Phase 0 token-flow fleet validation above, the Option B UI share-flow soak, and testing `Qwen4-35B-A3B-UD-IQ4_XS` (30.5 GB split) across the 4-node fleet. TLS Milestones B–D remain proposed (`docs/TLS_AND_SCOPED_TOKENS.md`).*