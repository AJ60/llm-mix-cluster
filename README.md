# Silica Cluster / ClusterLab

ClusterLab is a decentralized local AI cluster console. It coordinates distributed GGUF inference across a Rust/axum master (`clusterd`) and Android/browser workers, with an OpenAI-compatible chat endpoint, live topology, and hardware-probed scheduling.

## Work areas

- **Canonical engine:** `silica-core/` builds `clusterd` (Rust/axum master + worker, port 3000, embedded UI from `../dist/`).
- **Web UI:** React 19/Vite in `src/`, consumed by `clusterd` via `rust-embed`.
- **Android worker:** `app/` (Kotlin Compose service + CMake/NDK RPC worker).
- **Python E2E:** `tests/` (namespace/QEMU multi-VM verification).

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
python3 -m unittest tests.test_protocol_vectors -v
```

## Notes

- `clusterd` binds `127.0.0.1` by default; exposing it requires `CLUSTER_API_TOKEN`.
- `CLUSTER_SECRET` drives the nonce-bound v11 handshake. The default/empty secret is refused for non-loopback binds and worker registration.
- `rust-embed` compiles `../dist/` at build time, so build the client before `cargo build`.
- `README.md` and `tests/README.md` previously contained stale pre-v2 notes; trust `package.json`, `ci.yml`, and `protocol.rs` for current contracts.

## License

MIT License
EOF