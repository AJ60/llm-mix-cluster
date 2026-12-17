# Silica Cluster — QEMU / Alpine Linux VM Test Suite

This directory provides reproducible multi-VM integration tests for Silica Cluster's **32-byte keyed `GGUF` / RPC v11 handshake protocol** and **binary GGUF v3 + companion `mmproj` model loading** against headless **QEMU/Alpine Linux 3.21 virtual machines**.

## Files
- `docker-compose.yaml` — Orchestrates `silica-master` (`172.29.0.10`), two verified QEMU/Alpine Linux worker VMs (`172.29.0.21`, `172.29.0.22`), one rogue unauthenticated QEMU/Alpine VM (`172.29.0.29`), and the Python `test-runner` container on an isolated bridge subnet (`172.29.0.0/24`).
- `qemu/Dockerfile.qemu-alpine` & `qemu/boot_alpine_vm.sh` — Builds and boots a minimal headless `qemu-system-x86_64` Alpine Linux 3.21 VM (automatically using KVM when `/dev/kvm` is present, or TCG software virtualization otherwise).
- `qemu/guest_rpc_worker.py` — Runs inside the Alpine Linux QEMU guest VM, implementing the bit-exact 32-byte `GGUF` / RPC v11 TCP handshake server (v11 only), periodic HTTP heartbeat loop, and clean shutdown unregister.
- `test_cluster_node.py` — Unified test entry point + end-to-end multi-VM cluster lifecycle checks.
- `test_rpc_heartbeat.py` — Verifies the beacon, 32-byte keyed v11 TCP handshakes, periodic heartbeats, rogue VM rejection (`HTTP 502`), thermal overload shedding (`49.5°C` -> `0` layers), and immediate zero-ghost-node unregister.
- `test_gguf_model_loading.py` — Verifies binary GGUF v3 header parsing (Dense & MoE), companion `*mmproj*.gguf` auto-pairing, corrupt/missing file rejection, Zero-OOM sharding + stock `llama.cpp` CLI flags, draft vocab-hash mismatch rejection, and honest `HTTP 503 ENGINE_OFFLINE`.
- `test_protocol_vectors.py` — CI-safe golden-vector verification for 32-byte keyed v10/v11 handshakes and `BWPR`/`BWOK` frames.
- `test_loopback_proxy_bypass.py` — Verifies loopback requests bypass HTTP proxy env vars.
- `test_android_register_parity.py` & `test_request_dto_parity.py` — Guards Rust ↔ Kotlin register DTO parity (41 fields) and UI ↔ `clusterd` inspect/reload DTO parity.
- `test_benchmark_helpers.py` — Unit tests for `scripts/benchmark_local_models.py` readiness, RPC consistency, and agentic long-context validation helpers.
- `test_android_app_e2e.py` — End-to-end Android companion worker verification over ADB.

## Running With QEMU / Alpine VMs (Docker Compose)
```bash
docker compose -f tests/docker-compose.yaml up --build --abort-on-container-exit
docker compose -f tests/docker-compose.yaml down -v
```

To enable hardware KVM acceleration inside the QEMU worker containers on a Linux KVM host, mount `/dev/kvm` into `qemu-alpine-worker-*` via a Compose override (`devices: ["/dev/kvm:/dev/kvm"]`). Without `/dev/kvm`, QEMU falls back cleanly to multi-threaded TCG.

## Running Locally Without Docker (Isolated Linux Namespaces)
When `CLUSTER_TEST_MODE=local` (the default), `cluster_test_lib.py` boots `qemu/guest_rpc_worker.py` inside isolated Linux namespaces (`unshare --uts --ipc --pid --fork`) with distinct per-node virtual IPs against a running Silica Master on `http://127.0.0.1:3000`:

```bash
# CI-safe unit & vector tests (work on Windows/Linux/macOS without a live server):
python3 -m unittest tests.test_protocol_vectors tests.test_loopback_proxy_bypass tests.test_benchmark_helpers -v

# Full local namespace E2E (Linux only):
python3 tests/test_cluster_node.py -v
```
