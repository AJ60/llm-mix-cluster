# Contributing to Silica Cluster

Thank you for your interest in contributing! Silica Cluster is a symmetric multi-OS LLM cluster orchestrating desktop and Android workers.

## How to Contribute

### 1. Fork and Clone

```bash
git clone https://github.com/AJ60/llm-mix-cluster.git
cd llm-mix-cluster
```

### 2. Set Up the Development Environment

**Rust toolchain** (pinned to 1.100.0 via `rust-toolchain.toml`):
```bash
rustup toolchain install 1.100.0
rustup default 1.100.0
```

**Node.js** (v24 recommended):
```bash
npm ci
```

**Android** (optional, for worker development):
- Set `ANDROID_HOME`
- Install NDK 27.3.13750724 and CMake 3.22.1
- Enable USB debugging on your Android device

### 3. Build Order

The Rust master embeds the web UI at compile time via `rust-embed`. Build order matters:

```bash
# 1. Build the web client first
npm run build:client

# 2. Build the Rust master
cargo build --locked --manifest-path silica-core/Cargo.toml --release

# 3. Run gates
npm run lint          # TypeScript typecheck
npm test              # Web test suite (159 tests)
cargo test --locked   # Rust test suite (167 tests)
cargo clippy --locked --manifest-path silica-core/Cargo.toml --all-targets -- -D warnings
cargo fmt --manifest-path silica-core/Cargo.toml -- --check
```

### 4. Running Tests

```bash
# Web tests
npm test

# Rust tests
cargo test --locked --manifest-path silica-core/Cargo.toml

# Python CI-safe tests
python -m unittest tests.test_protocol_vectors tests.test_loopback_proxy_bypass tests.test_benchmark_helpers -v

# Python parity guards
python scripts/check_request_dto_parity.py
python scripts/check_planner_parity.py
python scripts/check_android_register_parity.py --payload app/build/parity/android-register-payload.json

# Android tests (requires ANDROID_HOME)
./gradlew :app:compileDebugKotlin :app:testDebugUnitTest
```

### 5. Pull Request Workflow

1. Create a feature branch from `main`
2. Make your changes
3. Run all gates above
4. Open a pull request against `main`
5. Ensure CI passes (GitHub Actions runs frontend, Rust, Android, and Python suites)

### 6. Security

If you find a security vulnerability, please see [SECURITY.md](SECURITY.md) for responsible disclosure instructions. Do **not** create a public issue for security problems.

### 7. Code Style

- Rust: `cargo fmt`, `cargo clippy -D warnings`
- TypeScript: `npm run lint` (uses `tsc --noEmit`)
- Kotlin: `fbt lint_all` / `fbt format_all`
- Python: Follow existing style in `scripts/` and `tests/`

### 8. Documentation

- `AGENTS.md` — agent memory (commands, gotchas, wire agreements)
- `HANDOVER.md` — point-in-time project state, remaining work, resume order
- `CHANGELOG.md` — notable changes per release
- `docs/TLS_AND_SCOPED_TOKENS.md` — security design doc

Update these when your change affects them.
