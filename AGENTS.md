# AGENTS.md — Silica Cluster / ClusterLab

Two masters; know which one you're touching:
- `silica-core/` Rust `clusterd` is canonical: CI, the `npm test` harness, README, the Tauri sidecar, and real-device tests use it. Port 3000, embedded UI from `../dist/`.
- `server.ts` is a Node/Express 5 dev coordinator. `npm run dev`/`npm start` run it; `npm run dev:clusterd` builds the client then runs `bin/silica.ts serve` (Rust). `npm run lint` typechecks it via `tsconfig.server.json`, but `npm test` does not cover it.
- Both default to port 3000; run one at a time.
- Web UI: React 19/Vite in `src/`; `src/domain/starClusterPlanner.ts` and `tuningAdvisor.ts` are legacy test/CLI code, not the runtime planner.
- Android worker: `app/` (Kotlin Compose + CMake/NDK `rpc_server_exec*.so` with v10/BWPR listener; embedded responder fallback).
- Python E2E: `tests/` (namespace/QEMU multi-VM) and `scripts/verify_cluster_environments.py`.

## Commands (source of truth: package.json, ci.yml)
- Install: `npm ci` on Linux/CI. On Windows `npm ci` fails because `package-lock.json` only contains linux-x64 optional binaries (`@esbuild/*`, `@tailwindcss/oxide-*`, `lightningcss-*`); use `npm install` locally.
- `npm run dev` → `tsx server.ts` (Vite middleware, no prebuild). `npm run dev:clusterd` → `npm run build:client && tsx bin/silica.ts serve`. `npm start` → `NODE_ENV=production tsx server.ts` (serves `dist/`; the POSIX env syntax fails in cmd/PowerShell).
- `npm run lint` → `tsc --noEmit && tsc -p tsconfig.server.json --noEmit` (covers `src` and `server.ts`); `bin/silica.ts` is still not typechecked.
- `npm test` → 10 explicit files / 60 tests; needs a built `clusterd` (release preferred, then debug) because `src/__tests__/helpers/clusterdHarness.ts` spawns it. Rebuild the binary you changed first.
- `npm run build` / `build:client` → client only. `rust-embed` embeds `../dist/` at compile time, so build the client before `cargo build`/`cargo test`.
- Rust: `cargo build --manifest-path silica-core/Cargo.toml`; `cargo test --manifest-path silica-core/Cargo.toml`; focused `cargo test <filter>`.
- `cargo fmt --manifest-path silica-core/Cargo.toml -- --check` currently FAILS (`engine.rs`, `hardware/mod.rs`, `main.rs`, `planner.rs`) → CI `rust-verify` fails until `cargo fmt` is run.
- `npm run silica` → `tsx bin/silica.ts` CLI (`serve|run|status|cache|test`).
- Android: `gradlew.bat :app:compileDebugKotlin :app:externalNativeBuildDebug :app:testDebugUnitTest`; APK `:app:assembleDebug`. Needs `ANDROID_HOME`, root `local.properties` (`sdk.dir=...`, gitignored), root `debug.keystore` (gitignored), NDK 26.1.10909125, CMake 3.22.1, arm64-v8a only.
- Install APK: `adb -s <serial> install -r --no-streaming app/build/outputs/apk/debug/app-debug.apk` (plain install has hung on Windows).
- Python: `python -m unittest tests.test_protocol_vectors -v` (CI-safe). Full `tests/` E2E needs a live master on `http://127.0.0.1:3000` and Linux `unshare`.
- `scripts/verify_cluster_environments.py` accepts both masters: tries `modelId` (server.ts) then `model`/`modelPath` (Rust). Auto-starts `clusterd` (release, then debug) if none; on non-Linux it falls back to plain subprocess “VMs”.
- `scripts/preflight_local_hardware.py --base-url http://127.0.0.1:3000 [--api-token T] [--require-workers N]` fails if the master is still in simulation mode or exposes no real GPU/ADB telemetry.
- `scripts/benchmark_local_models.py` auto-starts release `clusterd`, starts `adb` workers, writes `reports/`. Flags: `--model-dir`, `--output-dir`, `--limit`, `--skip-workers`, `--handshake-only`. Reloads use `?wait=true` and retry 409/503 job IDs.
- Fleet deploy: `scripts/deploy_windows_master.ps1 [-Port 3000] [-LanBind] [-BuildOnly] [-SkipTests]`; `scripts/deploy_android_fleet.ps1 [-MasterPort 3000] [-BaseRpcPort 50055] [-SkipBuild] [-HandshakeOnly]` (triple ports `50055+i`/`51055+i`/`52055+i`; native RPC unless `-HandshakeOnly`); `scripts/deploy_linux_worker.sh <master:port> [rpcPort]`; `scripts/setup_android.ps1` for USB tunnels.
- Native C++ probe: `g++ -std=c++17 -Wall -Wextra -Werror app/src/main/cpp/rpc_server_test.cpp -ldl -pthread -o /tmp/rpc_server_test && /tmp/rpc_server_test` (CI runs it; `tests/test_android_app_e2e.py` auto-finds g++/clang++/NDK clang but skips direct Win32 compilation because `rpc_server.cpp` uses POSIX sockets).
- CI gates: frontend (`npm ci` → lint → build → debug clusterd → `npm test`); rust (fmt → clippy → protocol vectors → release build+test); android (Kotlin/native/unit + host `g++`).

## server.ts gotchas
- Express 5 rejects `app.get('*')`; the SPA fallback must be an `app.use` (current code also skips `/api/` and `/v1/`).
- Binds `0.0.0.0:3000` by default (`BIND_HOST`, `PORT`); bearer auth is enforced only when `CLUSTER_API_TOKEN` is set.
- Simulation is opt-in via `SILICA_SIMULATION_MODE=1`; default is live host probing. `POST /api/cluster/simulate` still toggles the fleet simulator.
- Uses `modelId` DTOs; Rust uses `model` (path/preset) for activate/reload.
- BWPR is optional: a worker that closes right after the v10 reply (ECONNRESET/EPIPE on the BWPR write) still registers, with bandwidth estimated from transport.

## Gotchas
- `vite.config.ts`: `hmr:false`, `ws:false`, `strictPort:true` → restart after editing `src/`; ignore `ws://127.0.0.1:24678` refused.
- `clusterd` binds `127.0.0.1` by default; `--bind 0.0.0.0` refuses to start without `CLUSTER_API_TOKEN`. The harness sets `SILICA_DISABLE_ADB_AUTO_CONNECT=1`; `CLUSTER_ADB_AUTOCONNECT` is opt-in.
- `CLUSTER_SECRET` defaults to `clusterd-default-hmac-key`; nonce-bound 32-byte `GGUF_PROBE_V10` (`NONC`+u64 nonce+20-byte MAC). Golden vectors: `tests/fixtures/handshake_v10_vectors.json`. Do not broadcast the secret (beacon/UDP) or enable permissive CORS.
- Link quality: 3 v10 samples (RTT p95/loss) plus a separate `BWPR`/`BWOK` echo (256 KB in Rust, 64 KB in `server.ts`). The 32-byte frames are unchanged.
- Context: stock llama.cpp cannot shard context; KV is per-layer and charged to the owning node. `effectiveContext` comes from the fast-tier pool; do not call it a split context window.
- Runtime writes `cluster_history.json`, `cluster_state.json`, `chat_sessions.json`, and `.silica-kv-cache/` (all gitignored).
- Android `app/build.gradle.kts` signing/keystore comments are “do not remove/modify”; `.env` feeds the Secrets plugin and empty keys must be in its `ignoreList`.
- Android worker ports: the app binds v10 handshake on `rpcPort`, native ggml RPC on `rpcPort+1000`, and the HTTP worker-control API (`/worker/prepare`, `/worker/load`) on `rpcPort+2000`. All three must be `adb forward`ed; a missing `+2000` forward makes distributed reloads fail with `prepare unreachable` and silently fall back to master-only inference.
- ADB start: exported `com.example.service.RpcControlActivity` (package `com.aistudio.clusterlab.kxmpzq`); extras `extra_rpc_port`, `extra_native_rpc`, `extra_force_embedded_rpc` (Kotlin `EXTRA_RPC_PORT`, `EXTRA_NATIVE_RPC`, `EXTRA_FORCE_EMBEDDED_RPC`). `RpcService` is not exported. The embedded responder is handshake-only; real inference needs native RPC.
- UI bearer token: `?apiToken=<token>` → `sessionStorage`; fetches go through `src/service/apiAuth.ts`.
- Two-device check: `python scripts/verify_two_android_nodes.py --install`; host ports 50055/50056 (plus ggml 51055/51056 and HTTP control 52055/52056); verified serials `RZCT810AMVV`/`ab52c291`; a transient `probe retry` is benign. For >2 phones use `scripts/deploy_android_fleet.ps1`.
- Verified locally (2026-11-27 / 2026-12-03): RTX 3050 + Samsung SM-G990E (Mali-G78) + Redmi Note 7 Pro (Adreno 612) register over `adb reverse/forward`; the Vulkan 16-bit path falls back to ARM NEON.
- Wire agreements: camelCase register/inspect/reload DTOs; v10 bytes/golden vectors; `SpeculativeMode` snake_case; GGUF preset fields from `GgufModelCard`; register fields `storageTotalMb`, `storageFreeMb`, `cpuUsagePct`, `gpuUsagePct`, `computeTflops`, `linkBandwidthMbps`, `pktLossPct`; `/api/cluster/state` carries `plan` (`effectiveContext`, `kvCacheTotalMb`, `placementScore`, `handoffCount`, `estimatedHandoffMs`) and `tuningAdvice`; the register reply carries `recommendedConfig`.
- Trust `package.json`, `ci.yml`, and `protocol.rs` over prose. `README.md`/`tests/README.md` still claim `npm run dev`/`npm start` use clusterd and “59 tests / 8 suites”; `DEPLOYMENT_GUIDE.md` and `docs/` are stale.
