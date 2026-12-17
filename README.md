# Silica Cluster / ClusterLab

ClusterLab is a decentralized local AI cluster console. It coordinates distributed GGUF inference across a Rust/axum master (`clusterd`) and Android/browser workers, with an OpenAI-compatible chat endpoint, live topology, and hardware-probed scheduling.

## Work areas

- **Canonical engine:** `silica-core/` builds `clusterd` (Rust/axum master + worker, port 3000, embedded UI from `../dist/`).
- **Web UI:** React 19/Vite in `src/`, consumed by `clusterd` via `rust-embed`.
- **Desktop shell:** `src-tauri/` (`silica-desktop` Tauri 2 tray app wrapping `clusterd` as a loopback sidecar).
- **Android worker:** `app/` (Kotlin Compose service + CMake/NDK RPC worker).
- **Python E2E & benchmarks:** `tests/` (namespace/QEMU multi-VM verification, DTO parity, protocol vectors) and `scripts/` (`bench_stages.py`, `benchmark_local_models.py`, `preflight_local_hardware.py`).

## Development

```bash
npm install
npm run dev            # builds client + runs clusterd (Rust master, port 3000)
npm run dev:clusterd   # build client, then run clusterd on port 3000
npm run lint           # tsc --noEmit
npm test               # tsx --test over the listed test files
npm run build          # client only (tsc -b && vite build)
```

Rust:

```bash
npm run build:client
cd silica-core && cargo build --release && cargo test
```

Android (requires `ANDROID_HOME`):

```bash
./gradlew :app:compileDebugKotlin :app:externalNativeBuildDebug :app:testDebugUnitTest
```

Python (CI-safe):

```bash
python3 -m unittest tests.test_protocol_vectors tests.test_loopback_proxy_bypass tests.test_benchmark_helpers -v
```

## Notes

- `clusterd` binds `127.0.0.1` by default; exposing it requires `CLUSTER_API_TOKEN`.
- `CLUSTER_SECRET` drives the nonce-bound v11 handshake. The default/empty secret is refused for non-loopback binds and worker registration.
- `rust-embed` compiles `../dist/` at build time, so build the client before `cargo build`.
- Trust `package.json`, `.github/workflows/ci.yml`, `silica-core/src/protocol.rs`, `silica-core/src/memory_policy.rs`, and `AGENTS.md` for current contracts and workflow details.

## License

MIT License
EOF