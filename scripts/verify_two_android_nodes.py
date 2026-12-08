#!/usr/bin/env python3
"""Verify two Android workers simultaneously against a live Rust clusterd master."""

import argparse
import json
import os
import pathlib
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request

ROOT = pathlib.Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "tests"))

from cluster_test_lib import probe_tcp_rpc_handshake  # noqa: E402

PACKAGE = "com.aistudio.clusterlab.kxmpzq"
ACTIVITY = f"{PACKAGE}/com.example.service.RpcControlActivity"
SECRET = os.environ.get("CLUSTER_SECRET", "clusterd-default-hmac-key")
PORT_BASE = 50055
MASTER_PORT = 3000
LOCAL_OPENER = urllib.request.build_opener(urllib.request.ProxyHandler({}))


def adb(serial: str, *args: str, check: bool = True) -> str:
    cmd = [shutil.which("adb") or "adb", "-s", serial, *args]
    result = subprocess.run(cmd, capture_output=True, text=True)
    if check and result.returncode != 0:
        raise RuntimeError(f"adb {' '.join(args)} failed on {serial}: {result.stderr.strip()}")
    return result.stdout.strip()


def devices() -> list[str]:
    out = subprocess.run(
        [shutil.which("adb") or "adb", "devices"], capture_output=True, text=True, check=True
    ).stdout
    return [
        line.split()[0]
        for line in out.splitlines()[1:]
        if line.strip().endswith("device")
    ]


def api_json(
    url: str,
    method: str = "GET",
    payload: dict | None = None,
    api_token: str | None = None,
    timeout: float = 5.0,
) -> tuple[int, dict]:
    headers = {}
    body = None
    if payload is not None:
        body = json.dumps(payload).encode("utf-8")
        headers["Content-Type"] = "application/json"
    if api_token:
        headers["Authorization"] = f"Bearer {api_token}"
    req = urllib.request.Request(url, data=body, headers=headers, method=method)
    try:
        with LOCAL_OPENER.open(req, timeout=timeout) as response:
            raw = response.read().decode("utf-8")
            return response.status, (json.loads(raw) if raw.strip() else {})
    except urllib.error.HTTPError as exc:
        raw = exc.read().decode("utf-8", errors="replace")
        try:
            parsed = json.loads(raw) if raw.strip() else {}
        except ValueError:
            parsed = {"raw": raw}
        return exc.code, parsed


def wait_health(base_url: str, timeout: float = 15.0) -> None:
    deadline = time.time() + timeout
    while time.time() < deadline:
        try:
            with LOCAL_OPENER.open(f"{base_url}/health", timeout=1) as response:
                if response.status == 200:
                    return
        except Exception:
            time.sleep(0.2)
    raise RuntimeError(f"master at {base_url} not healthy")


def build_synthetic_gguf(arch: str = "qwen2", blocks: int = 28) -> bytes:
    """Minimal valid GGUF card so the planner has an active model on a clean master."""
    parts = [b"GGUF", struct.pack("<I", 3), struct.pack("<Q", 0), struct.pack("<Q", 5)]

    def push_str(value: str) -> None:
        encoded = value.encode("utf-8")
        parts.append(struct.pack("<Q", len(encoded)))
        parts.append(encoded)

    push_str("general.architecture")
    parts.append(struct.pack("<I", 8))
    push_str(arch)
    push_str("general.name")
    parts.append(struct.pack("<I", 8))
    push_str("silica-two-node-synthetic")
    push_str(f"{arch}.block_count")
    parts.append(struct.pack("<I", 4))
    parts.append(struct.pack("<I", blocks))
    push_str(f"{arch}.context_length")
    parts.append(struct.pack("<I", 4))
    parts.append(struct.pack("<I", 32768))
    push_str("tokenizer.chat_template")
    parts.append(struct.pack("<I", 8))
    push_str("{% for m in messages %}{{ m.content }}{% endfor %}")
    return b"".join(parts)


def ensure_active_model(base_url: str, api_token: str | None = None) -> str | None:
    """Fault test 5 needs a plan; activate a synthetic card when the master has no model."""
    status, state = api_json(f"{base_url}/api/cluster/state", api_token=api_token)
    if status == 200 and state.get("activeModel"):
        return None
    fd, path = tempfile.mkstemp(prefix="silica-two-node-", suffix=".gguf")
    os.close(fd)
    with open(path, "wb") as handle:
        handle.write(build_synthetic_gguf())
    code, body = api_json(
        f"{base_url}/api/models/activate",
        method="POST",
        payload={"model": path, "filePath": path, "path": path},
        api_token=api_token,
    )
    if code >= 400:
        raise RuntimeError(f"failed to activate synthetic model: HTTP {code} {body}")
    return path


def wait_tcp_port(port: int, timeout: float = 15.0) -> None:
    deadline = time.time() + timeout
    while time.time() < deadline:
        try:
            with socket.create_connection(("127.0.0.1", port), timeout=0.5):
                return
        except OSError:
            time.sleep(0.2)
    raise RuntimeError(f"port {port} never started listening")


def wait_tcp_closed(port: int, timeout: float = 10.0) -> None:
    deadline = time.time() + timeout
    while time.time() < deadline:
        try:
            with socket.create_connection(("127.0.0.1", port), timeout=0.4):
                time.sleep(0.2)
        except OSError:
            return


def wait_workers(
    base_url: str, expected: int, timeout: float = 90.0, api_token: str | None = None
) -> dict:
    deadline = time.time() + timeout
    last = {}
    while time.time() < deadline:
        try:
            status, parsed = api_json(
                f"{base_url}/api/cluster/hardware", api_token=api_token, timeout=2.0
            )
            if status == 200:
                last = parsed
                if len(last.get("verifiedWorkers", [])) >= expected:
                    return last
        except Exception:
            pass
        time.sleep(1.0)
    raise RuntimeError(f"only {len(last.get('verifiedWorkers', []))} workers verified: {last}")


def wait_native_ready(
    base_url: str, expected: int, timeout: float = 60.0, api_token: str | None = None
) -> dict:
    """Wait for the workers' heartbeats to report native RPC readiness.

    The v11 handshake is answered by the embedded responder as soon as the
    service starts, but the native server is launched asynchronously and the
    worker's heartbeat reports `native_rpc_ready` a few seconds later.
    """
    deadline = time.time() + timeout
    last = {}
    while time.time() < deadline:
        try:
            status, parsed = api_json(
                f"{base_url}/api/cluster/hardware", api_token=api_token, timeout=2.0
            )
            if status == 200:
                last = parsed
                workers = [
                    worker
                    for worker in last.get("verifiedWorkers", [])
                    if not (worker.get("is_master") or worker.get("isMaster"))
                ]
                if len(workers) >= expected and all(
                    worker.get("native_rpc_ready") or worker.get("nativeRpcReady")
                    for worker in workers
                ):
                    return last
        except Exception:
            pass
        time.sleep(0.5)
    return last


def wait_handshake_ok(host_port: int, secret: str, timeout: float = 60.0) -> tuple[dict, float]:
    wait_tcp_port(host_port)
    deadline = time.time() + timeout
    while True:
        try:
            ok, frame, rtt = probe_tcp_rpc_handshake("127.0.0.1", host_port, secret, timeout=4.0)
        except (OSError, TimeoutError) as exc:
            ok, frame, rtt = False, None, 0.0
            print(f"port {host_port}: probe retry ({exc})")
        if ok and frame is not None:
            ver = frame.get("rpc_version", 11)
            print(
                f"port {host_port}: v{ver} handshake OK ({rtt:.1f}ms, cap={frame['safe_cap_mb']}MB)"
            )
            return frame, rtt
        if time.time() > deadline:
            raise RuntimeError(f"port {host_port} never answered v11 handshake")
        time.sleep(1.0)


def launch_android_worker(
    serial: str,
    host_port: int,
    native_rpc: bool,
    master_port: int = MASTER_PORT,
) -> None:
    adb(serial, "reverse", f"tcp:{master_port}", f"tcp:{master_port}")
    adb(serial, "forward", f"tcp:{host_port}", f"tcp:{host_port}")
    # HTTP worker-control API (/worker/prepare, /worker/load) lives at rpcPort + 2000.
    adb(serial, "forward", f"tcp:{host_port + 2000}", f"tcp:{host_port + 2000}")
    if native_rpc:
        ggml_port = host_port + 1000
        adb(serial, "forward", f"tcp:{ggml_port}", f"tcp:{ggml_port}")
    adb(serial, "shell", "am", "force-stop", PACKAGE)
    start_cmd = [
        serial,
        "shell",
        "am",
        "start",
        "-n",
        ACTIVITY,
        "--ei",
        "extra_rpc_port",
        str(host_port),
    ]
    if native_rpc:
        start_cmd += ["--ez", "extra_native_rpc", "true"]
    else:
        start_cmd += ["--ez", "extra_force_embedded_rpc", "true"]
    adb(*start_cmd)


def run_fault_tests(
    base_url: str,
    serials: list[str],
    port_base: int,
    native_rpc: bool,
    secret: str,
    baseline_state: dict,
    api_token: str | None = None,
) -> None:
    print("\nRunning two-Android fault-injection & parity suite...")
    baseline_workers = baseline_state.get("verifiedWorkers", [])
    baseline_count = len(baseline_workers)
    first = baseline_workers[0]

    # 1. Duplicate registration idempotency
    dup_id = first.get("nodeId") or first.get("node_id") or first.get("id")
    dup_payload = {
        "id": dup_id,
        "nodeId": dup_id,
        "label": first.get("label") or "Android Duplicate Check",
        "ip": first.get("ip") or first.get("ipAddress") or "127.0.0.1",
        "rpcPort": first.get("rpcPort") or first.get("rpc_port") or port_base,
        "platform": first.get("platform", "Android"),
        "osType": "android",
        "linkType": first.get("linkType") or first.get("link_type") or "USB-C ADB",
        "totalRamMb": first.get("totalRamMb") or first.get("total_ram_mb") or 0,
        "availableRamMb": first.get("availableRamMb") or first.get("available_ram_mb") or 0,
        "safeCapMb": first.get("safeCapMb") or first.get("safe_cap_mb") or 2048,
        "safeRamMb": first.get("safeRamMb") or 2048,
        "safeVramMb": 0,
    }
    status, _ = api_json(
        f"{base_url}/api/cluster/nodes/register",
        method="POST",
        payload=dup_payload,
        api_token=api_token,
        timeout=30.0,
    )
    if status >= 400:
        raise RuntimeError(f"fault-test 1 duplicate re-register failed with HTTP {status}")
    _, after_dup = api_json(f"{base_url}/api/cluster/hardware", api_token=api_token)
    if len(after_dup.get("verifiedWorkers", [])) != baseline_count:
        raise RuntimeError(
            f"fault-test 1 failed: duplicate worker created ghost entry: {after_dup}"
        )
    print(f"  [PASS] 1/5 Duplicate registration is idempotent ({baseline_count} workers)")

    # 2. Stale / unreachable loopback port rejection
    stale_port = port_base + 77
    stale_status, stale_body = api_json(
        f"{base_url}/api/cluster/nodes/register",
        method="POST",
        payload={
            "id": "stale-unreachable-probe",
            "nodeId": "stale-unreachable-probe",
            "label": "Stale Unreachable Worker",
            "ip": "127.0.0.1",
            "rpcPort": stale_port,
            "platform": "Android",
            "osType": "android",
            "linkType": "USB-C ADB",
            "safeCapMb": 2048,
            "safeRamMb": 2048,
            "safeVramMb": 0,
        },
        api_token=api_token,
        timeout=30.0,
    )
    if stale_status < 400:
        raise RuntimeError(
            f"fault-test 2 failed: unreachable port {stale_port} unexpectedly accepted: {stale_body}"
        )
    _, after_stale = api_json(f"{base_url}/api/cluster/hardware", api_token=api_token)
    if len(after_stale.get("verifiedWorkers", [])) != baseline_count:
        raise RuntimeError("fault-test 2 failed: unreachable probe mutated verifiedWorkers")
    print(f"  [PASS] 2/5 Stale unreachable worker rejected (HTTP {stale_status})")

    # 3. ADB port reassignment recovery on device 0
    reassigned_port = port_base + 10
    adb(serials[0], "forward", "--remove", f"tcp:{port_base}", check=False)
    adb(serials[0], "forward", "--remove", f"tcp:{port_base + 2000}", check=False)
    if native_rpc:
        adb(serials[0], "forward", "--remove", f"tcp:{port_base + 1000}", check=False)
    launch_android_worker(serials[0], reassigned_port, native_rpc)
    wait_handshake_ok(reassigned_port, secret)
    wait_workers(base_url, len(serials), api_token=api_token)
    print(f"  [PASS] 3/5 ADB port reassignment recovery ({serials[0]} -> {reassigned_port})")

    # 4. Transient disconnect & reconnect recovery on device 1
    adb(serials[1], "shell", "am", "force-stop", PACKAGE)
    wait_tcp_closed(port_base + 1, timeout=8.0)
    launch_android_worker(serials[1], port_base + 1, native_rpc)
    wait_handshake_ok(port_base + 1, secret)
    recovered_hw = wait_workers(base_url, len(serials), api_token=api_token)
    print(
        f"  [PASS] 4/5 Disconnect & reconnect recovery ({len(recovered_hw['verifiedWorkers'])} workers active)"
    )

    # 5. Planned vs. loaded backend & handshake parity check
    if native_rpc:
        recovered_hw = wait_native_ready(
            base_url, len(serials), api_token=api_token
        )
    state_status, cluster_state = api_json(f"{base_url}/api/cluster/state", api_token=api_token)
    if state_status != 200:
        raise RuntimeError(f"fault-test 5 failed: /api/cluster/state returned HTTP {state_status}")
    plan = cluster_state.get("plan") or {}
    if not plan.get("nodes") or int(plan.get("effectiveContext", 0)) <= 0:
        raise RuntimeError(f"fault-test 5 failed: invalid cluster plan telemetry: {plan}")
    for worker in recovered_hw.get("verifiedWorkers", []):
        verified = worker.get("handshakeVerified")
        if verified is None:
            verified = worker.get("handshake_verified")
        if not verified:
            raise RuntimeError(f"fault-test 5 failed: unverified worker in state: {worker}")
        if native_rpc:
            rpc_ready = worker.get("nativeRpcReady") or worker.get("native_rpc_ready")
            if not rpc_ready:
                raise RuntimeError(
                    f"fault-test 5 failed: native RPC requested but worker reported {worker}"
                )
    print(
        f"  [PASS] 5/5 Backend & handshake parity verified (effectiveContext={plan.get('effectiveContext')})"
    )


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--install", action="store_true", help="install debug APK on both devices")
    parser.add_argument("--apk", default=str(ROOT / "app/build/outputs/apk/debug/app-debug.apk"))
    parser.add_argument("--master-url", default=f"http://127.0.0.1:{MASTER_PORT}")
    parser.add_argument("--port-base", type=int, default=PORT_BASE)
    parser.add_argument(
        "--native-rpc",
        action="store_true",
        help="start workers with native ggml RPC opcode dispatch instead of handshake-only mode",
    )
    parser.add_argument(
        "--fault-tests",
        action="store_true",
        help="run duplicate, stale-port, ADB reassignment, reconnect, and parity fault checks",
    )
    args = parser.parse_args()
    port_base = args.port_base
    api_token = os.environ.get("CLUSTER_API_TOKEN")

    serials = devices()
    if len(serials) < 2:
        print(f"Need two attached devices, found {serials}", file=sys.stderr)
        return 1
    serials = serials[:2]

    master_proc = None
    if not pathlib.Path(args.apk).exists():
        print(f"APK not found: {args.apk}", file=sys.stderr)
        return 1

    try:
        LOCAL_OPENER.open(f"{args.master_url}/health", timeout=1)
        print(f"Using existing master at {args.master_url}")
    except Exception:
        binary = next(
            (
                p
                for p in (
                    ROOT / "silica-core/target/release/clusterd.exe",
                    ROOT / "silica-core/target/debug/clusterd.exe",
                    ROOT / "silica-core/target/release/clusterd",
                    ROOT / "silica-core/target/debug/clusterd",
                )
                if p.exists()
            ),
            None,
        )
        if binary is None:
            print(
                "Build clusterd first: cargo build --manifest-path silica-core/Cargo.toml",
                file=sys.stderr,
            )
            return 1
        cwd = tempfile.mkdtemp(prefix="silica-two-node-")
        env = os.environ.copy()
        env["CLUSTER_SECRET"] = SECRET
        # Fault test 3 rebinds a worker port; the auto-connect loop would relaunch it on 50055.
        env["SILICA_DISABLE_ADB_AUTO_CONNECT"] = "1"
        master_proc = subprocess.Popen(
            [str(binary), "--port", str(MASTER_PORT), "--bind", "127.0.0.1"],
            cwd=cwd,
            env=env,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        time.sleep(1.0)
    wait_health(args.master_url)
    active_model_tmp = None

    try:
        active_model_tmp = ensure_active_model(args.master_url, api_token=api_token)
        for index, serial in enumerate(serials):
            host_port = port_base + index
            print(
                f"[{serial}] reverse :{MASTER_PORT}, forward {host_port}/{host_port + 1000}/{host_port + 2000}"
            )
            if args.install:
                adb(serial, "install", "-r", args.apk)
            launch_android_worker(serial, host_port, args.native_rpc)

        time.sleep(1.5)
        for index in range(len(serials)):
            wait_handshake_ok(port_base + index, SECRET)

        state = wait_workers(args.master_url, len(serials), api_token=api_token)
        print(f"master verified {len(state['verifiedWorkers'])} workers:")
        for worker in state["verifiedWorkers"]:
            node_id = worker.get("nodeId") or worker.get("node_id")
            rpc_port = worker.get("rpcPort") or worker.get("rpc_port")
            print(f"  {node_id} @ {worker.get('ip')}:{rpc_port}")

        if args.fault_tests:
            run_fault_tests(
                args.master_url,
                serials,
                port_base,
                args.native_rpc,
                SECRET,
                state,
                api_token=api_token,
            )
        return 0
    finally:
        for index, serial in enumerate(serials):
            adb(serial, "shell", "am", "force-stop", PACKAGE, check=False)
            for p in (port_base + index, port_base + 10):
                adb(serial, "forward", "--remove", f"tcp:{p}", check=False)
                adb(serial, "forward", "--remove", f"tcp:{p + 2000}", check=False)
                if args.native_rpc:
                    adb(serial, "forward", "--remove", f"tcp:{p + 1000}", check=False)
            adb(serial, "reverse", "--remove", f"tcp:{MASTER_PORT}", check=False)
        if active_model_tmp and os.path.exists(active_model_tmp):
            try:
                os.remove(active_model_tmp)
            except OSError:
                pass
        if master_proc is not None:
            master_proc.terminate()
            try:
                master_proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                master_proc.kill()


if __name__ == "__main__":
    sys.exit(main())
