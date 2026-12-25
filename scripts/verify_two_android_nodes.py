#!/usr/bin/env python3
"""Verify up to N Android workers against a live Rust clusterd master."""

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

from cluster_test_lib import (  # noqa: E402
    pick_free_adb_port,
    probe_tcp_rpc_handshake,
    provision_worker_tokens,
    resolve_adb_hw_serial,
    revoke_devices_by_label,
)

def _find_adb() -> str:
    found = shutil.which("adb")
    if found:
        return found
    candidates = [
        os.path.join(os.environ.get("ANDROID_HOME", ""), "platform-tools", "adb"),
        os.path.join(os.environ.get("ANDROID_SDK_ROOT", ""), "platform-tools", "adb"),
        os.path.expanduser("~/silica-toolchain/android-sdk/platform-tools/adb"),
    ]
    for c in candidates:
        if c and os.path.isfile(c):
            return c
    return "adb"

ADB_BIN = _find_adb()

PACKAGE = "com.aistudio.clusterlab.kxmpzq"
ACTIVITY = f"{PACKAGE}/com.example.service.RpcControlActivity"
SECRET = os.environ.get("CLUSTER_SECRET", "clusterd-default-hmac-key")
PORT_BASE = 50055
MASTER_PORT = 3000
LOCAL_OPENER = urllib.request.build_opener(urllib.request.ProxyHandler({}))


def adb(serial: str, *args: str, check: bool = True) -> str:
    cmd = [ADB_BIN, "-s", serial, *args]
    result = subprocess.run(cmd, capture_output=True, text=True)
    if check and result.returncode != 0:
        raise RuntimeError(f"adb {' '.join(args)} failed on {serial}: {result.stderr.strip()}")
    return result.stdout.strip()


def devices() -> list[str]:
    out = subprocess.run(
        [ADB_BIN, "devices"], capture_output=True, text=True, check=True
    ).stdout
    raw_targets = [
        line.split()[0]
        for line in out.splitlines()[1:]
        if line.strip().endswith("device")
    ]
    # Deduplicate USB + wireless debugging entries for the same device via get-serialno,
    # preferring the wired USB serial whenever both are attached.
    by_hw_serial: dict[str, str] = {}
    for target in raw_targets:
        hw = adb(target, "shell", "getprop", "ro.serialno", check=False).strip() or target
        existing = by_hw_serial.get(hw)
        is_wireless = ":" in target
        if existing is None or (not is_wireless and ":" in existing):
            by_hw_serial[hw] = target
    return list(by_hw_serial.values())


def verify_worker_control_http(
    http_port: int, worker_control_token: str | None = None, timeout_s: float = 10.0
) -> None:
    deadline = time.time() + timeout_s
    url = f"http://127.0.0.1:{http_port}/worker/status"
    last_err: Exception | None = None
    while time.time() < deadline:
        try:
            headers = {}
            if worker_control_token:
                headers["Authorization"] = f"Bearer {worker_control_token}"
            req = urllib.request.Request(url, headers=headers, method="GET")
            with LOCAL_OPENER.open(req, timeout=2.5) as resp:
                data = json.loads(resp.read().decode("utf-8"))
                if data.get("ok"):
                    return
        except Exception as err:
            last_err = err
        time.sleep(0.35)
    raise RuntimeError(
        f"Worker HTTP control probe GET {url} failed (+2000 tunnel unreachable or unauthorized): {last_err}"
    )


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
    base_url: str = f"http://127.0.0.1:{MASTER_PORT}",
    admin_token: str | None = None,
    master_port: int = MASTER_PORT,
    secret: str = SECRET,
    existing_creds: tuple[str, str, str] | None = None,
) -> tuple[str, str, str]:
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
        start_cmd += ["--ez", "extra_native_rpc", "true", "--ez", "extra_force_embedded_rpc", "false"]
    else:
        start_cmd += ["--ez", "extra_force_embedded_rpc", "true"]
    if secret and secret != "clusterd-default-hmac-key":
        start_cmd += ["--es", "extra_cluster_secret", secret]
    # Headless workers authenticate data-plane calls with a per-device token
    # and guard +2000 worker-control with its paired control token; never
    # forward the master admin token to the device.
    if existing_creds is not None:
        device_token, worker_control_token, hmac_key = existing_creds
    else:
        hw_serial = resolve_adb_hw_serial(ADB_BIN, serial)
        worker_label = f"android:{hw_serial}"
        revoke_devices_by_label(base_url, worker_label, admin_token=admin_token)
        if hw_serial != serial:
            revoke_devices_by_label(base_url, f"android:{serial}", admin_token=admin_token)
        device_token, worker_control_token, hmac_key = provision_worker_tokens(
            base_url,
            admin_token=admin_token,
            label=worker_label,
        )
    start_cmd += [
        "--es",
        "extra_api_token",
        device_token,
        "--es",
        "extra_worker_control_token",
        worker_control_token,
    ]
    if hmac_key:
        start_cmd += ["--es", "extra_hmac_key", hmac_key]
    adb(*start_cmd)
    return device_token, worker_control_token, hmac_key


def verify_ggml_rpc_list_devices(
    rpc_ports: list[int],
    workers: list[dict],
) -> None:
    llama_bin = os.environ.get("SILICA_LLAMA_SERVER_BINARY") or shutil.which("llama-server")
    if not llama_bin:
        print("  [INFO] Skipping llama-server --list-devices RPC check (llama-server binary not found)")
        return
    import re
    endpoints = ",".join(f"127.0.0.1:{p}" for p in rpc_ports)
    env = os.environ.copy()
    env["GGML_RPC_DEBUG"] = "1"
    proc = subprocess.run(
        [llama_bin, "--rpc", endpoints, "--list-devices"],
        capture_output=True,
        text=True,
        timeout=25,
        env=env,
    )
    combined = (proc.stdout or "") + "\n" + (proc.stderr or "")
    rpc_lines = [ln.strip() for ln in combined.splitlines() if re.search(r"\bRPC\d+\s*:", ln)]
    if len(rpc_lines) < len(rpc_ports):
        raise RuntimeError(
            f"llama-server --rpc {endpoints} --list-devices enumerated {len(rpc_lines)}/{len(rpc_ports)} RPC devices:\n{combined.strip()}"
        )
    caps = [
        float(
            w.get("safeCapMb")
            or w.get("safe_cap_mb")
            or w.get("reportedSafeCapMb")
            or w.get("reported_safe_cap_mb")
            or w.get("safeRamMb")
            or 0.0
        )
        for w in workers
    ]
    for idx, line in enumerate(rpc_lines[: len(rpc_ports)]):
        m = re.search(r"\((\d+)\s*MiB,\s*(\d+)\s*MiB free\)", line)
        if not m:
            raise RuntimeError(f"Unparseable RPC device memory in `{line}`")
        total_mib = float(m.group(1))
        free_mib = float(m.group(2))
        if free_mib <= 0.0 or total_mib <= 0.0:
            raise RuntimeError(f"RPC{idx} reported zero memory in `{line}`")
        cap = caps[idx] if idx < len(caps) else 0.0
        print(f"  [PASS] ggml-rpc probe RPC{idx}: {line} (worker safeCapMb={cap:.0f})")


def run_fault_tests(
    base_url: str,
    serials: list[str],
    port_base: int,
    native_rpc: bool,
    secret: str,
    baseline_state: dict,
    api_token: str | None = None,
    assigned_ports: list[int] | None = None,
    worker_creds: dict[str, tuple[str, str, str]] | None = None,
) -> None:
    print("\nRunning two-Android fault-injection & parity suite...")
    baseline_workers = baseline_state.get("verifiedWorkers", [])
    baseline_count = len(baseline_workers)
    if baseline_count < len(serials):
        raise RuntimeError(
            f"fault-tests blocked: expected >= {len(serials)} verified workers, got {baseline_count}: {baseline_state}"
        )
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

    # 3. ADB port reassignment recovery on device 0 (skip OS-reserved/excluded ports)
    reserved_ports: set[int] = set()
    for p in list(assigned_ports or []) + [port_base]:
        reserved_ports.update((p, p + 1000, p + 2000))
    reassigned_port = pick_free_adb_port(
        ADB_BIN, serials[0], port_base + 10, reserved_ports
    )
    adb(serials[0], "forward", "--remove", f"tcp:{port_base}", check=False)
    adb(serials[0], "forward", "--remove", f"tcp:{port_base + 2000}", check=False)
    if native_rpc:
        adb(serials[0], "forward", "--remove", f"tcp:{port_base + 1000}", check=False)
    _, _, reassigned_hmac = launch_android_worker(
        serials[0],
        reassigned_port,
        native_rpc,
        base_url=base_url,
        admin_token=api_token,
        secret=secret,
        existing_creds=(worker_creds or {}).get(serials[0]),
    )
    wait_handshake_ok(reassigned_port, reassigned_hmac or secret)
    wait_workers(base_url, len(serials), api_token=api_token)
    move_deadline = time.time() + 25.0
    while True:
        _, move_hw = api_json(f"{base_url}/api/cluster/hardware", api_token=api_token)
        ports_seen = {
            int(w.get("rpcPort") or w.get("rpc_port") or 0)
            for w in move_hw.get("verifiedWorkers", [])
            if not (w.get("is_master") or w.get("isMaster"))
        }
        if reassigned_port in ports_seen:
            break
        if time.time() > move_deadline:
            raise RuntimeError(
                f"fault-test 3 failed: reassigned port {reassigned_port} never registered in {ports_seen}"
            )
        time.sleep(1.0)
    print(f"  [PASS] 3/5 ADB port reassignment recovery ({serials[0]} -> {reassigned_port})")

    # 4. Transient disconnect & reconnect recovery on device 1
    dev1_port = assigned_ports[1] if assigned_ports and len(assigned_ports) > 1 else port_base + 1
    adb(serials[1], "shell", "am", "force-stop", PACKAGE)
    wait_tcp_closed(dev1_port, timeout=8.0)
    _, _, dev1_hmac = launch_android_worker(
        serials[1],
        dev1_port,
        native_rpc,
        base_url=base_url,
        admin_token=api_token,
        secret=secret,
        existing_creds=(worker_creds or {}).get(serials[1]),
    )
    wait_handshake_ok(dev1_port, dev1_hmac or secret)
    recovered_hw = wait_workers(base_url, len(serials), api_token=api_token)
    if len(recovered_hw.get("verifiedWorkers", [])) < len(serials):
        raise RuntimeError(f"fault-test 4 failed: worker count did not recover: {recovered_hw}")
    print(
        f"  [PASS] 4/5 Disconnect & reconnect recovery ({len(recovered_hw['verifiedWorkers'])} workers active)"
    )

    # 5. Planned vs. loaded backend, native RPC enumeration & layer placement recovery check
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
    android_plan_nodes = [
        n for n in plan["nodes"] if str(n.get("osType", "")).lower() == "android"
    ]
    if len(android_plan_nodes) < len(serials):
        raise RuntimeError(
            f"fault-test 5 failed: expected {len(serials)} Android nodes in plan, got {android_plan_nodes}"
        )
    unpruned_android = [n for n in android_plan_nodes if not n.get("pruned")]
    if native_rpc and len(unpruned_android) < len(serials):
        raise RuntimeError(
            f"fault-test 5 failed: native RPC nodes pruned unexpectedly after recovery: {android_plan_nodes}"
        )
    if native_rpc:
        rpc_ports = [
            int(w.get("ggmlRpcPort") or w.get("ggml_rpc_port") or 0)
            for w in recovered_hw.get("verifiedWorkers", [])
            if not (w.get("is_master") or w.get("isMaster"))
        ]
        rpc_ports = [p for p in rpc_ports if p > 0]
        if len(rpc_ports) < len(serials):
            raise RuntimeError(f"fault-test 5 failed: missing ggmlRpcPort in {recovered_hw}")
        verify_ggml_rpc_list_devices(rpc_ports, recovered_hw.get("verifiedWorkers", []))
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


def ensure_model_loaded(
    base_url: str,
    model_path: str,
    api_token: str | None = None,
    execution_topology: str = "auto",
    manual_tensor_split: str = "",
) -> None:
    """Reload and start llama-server on the master so /v1/chat/completions is live."""
    tuning_config: dict[str, object] = {"executionTopology": execution_topology}
    if manual_tensor_split.strip():
        tuning_config["manualTensorSplit"] = manual_tensor_split.strip()
    payload = {"modelPath": model_path, "tuningConfig": tuning_config}
    status, body = api_json(
        f"{base_url}/api/engine/reload?wait=true",
        method="POST",
        payload=payload,
        api_token=api_token,
        timeout=180.0,
    )
    if status >= 400 or body.get("ok") is False:
        raise RuntimeError(f"model reload failed (HTTP {status}): {body}")
    deadline = time.time() + 60.0
    while time.time() < deadline:
        try:
            status, state = api_json(f"{base_url}/api/cluster/state", api_token=api_token, timeout=5.0)
            engine = state.get("engineStatus") or {}
            if status == 200 and state.get("activeModel") and engine.get("running"):
                return
        except Exception:
            pass
        time.sleep(1.0)
    raise RuntimeError("engine did not become live after model reload")


def stream_chat_completion(
    base_url: str,
    prompt: str,
    max_tokens: int = 32,
    api_token: str | None = None,
    timeout: float = 180.0,
) -> tuple[str, int]:
    """POST /v1/chat/completions (stream) and return (accumulated_text, token_count)."""
    payload = {
        "model": "local",
        "messages": [{"role": "user", "content": prompt}],
        "max_tokens": max_tokens,
        "temperature": 0,
        "stream": True,
    }
    headers = {"Content-Type": "application/json", "Accept": "text/event-stream"}
    if api_token:
        headers["Authorization"] = f"Bearer {api_token}"
    req = urllib.request.Request(
        f"{base_url}/v1/chat/completions",
        data=json.dumps(payload).encode("utf-8"),
        headers=headers,
        method="POST",
    )
    text_parts: list[str] = []
    token_count = 0
    with LOCAL_OPENER.open(req, timeout=timeout) as response:
        for raw_line in response:
            line = raw_line.decode("utf-8", errors="replace").strip()
            if not line.startswith("data:"):
                continue
            data = line[5:].strip()
            if data == "[DONE]":
                break
            try:
                chunk = json.loads(data)
            except json.JSONDecodeError:
                continue
            choices = chunk.get("choices") or []
            if choices:
                delta = choices[0].get("delta") or {}
                content = delta.get("content") or delta.get("reasoning_content")
                if content:
                    text_parts.append(content)
            usage = chunk.get("usage") or {}
            if usage.get("completion_tokens"):
                token_count = int(usage["completion_tokens"])
    if token_count == 0:
        token_count = len(text_parts)
    return "".join(text_parts), token_count


def worker_pids(serial: str) -> set[str]:
    """Return set of PIDs for the app process on a device (empty if none)."""
    out = adb(serial, "shell", "pidof", PACKAGE, check=False)
    return set(out.split())


def run_inference_smoke(
    base_url: str,
    serials: list[str],
    model_path: str | None,
    prompt: str,
    max_tokens: int,
    api_token: str | None = None,
    execution_topology: str = "auto",
    manual_tensor_split: str = "",
) -> None:
    print("\nRunning two-Android inference smoke test (star topology)...")
    if not model_path or not pathlib.Path(model_path).is_file():
        raise RuntimeError(
            "inference smoke test blocked: no GGUF model. "
            "Pass --model <path> or set SILICA_TEST_MODEL."
        )
    print(f"  activating model: {model_path}")
    ensure_model_loaded(
        base_url,
        model_path,
        api_token=api_token,
        execution_topology=execution_topology,
        manual_tensor_split=manual_tensor_split,
    )

    # Baseline: workers present and alive before inference
    before_pids = {s: worker_pids(s) for s in serials}
    _, before_state = api_json(f"{base_url}/api/cluster/hardware", api_token=api_token)
    before_count = len((before_state or {}).get("verifiedWorkers", []))
    if before_count < len(serials):
        raise RuntimeError(
            f"inference smoke test blocked: only {before_count}/{len(serials)} workers verified"
        )

    print(f"  sending chat completion (prompt={prompt!r}, max_tokens={max_tokens})")
    text, tokens = stream_chat_completion(
        base_url, prompt, max_tokens=max_tokens, api_token=api_token
    )
    print(f"  received {tokens} tokens, {len(text)} chars")
    if not text.strip():
        raise RuntimeError("inference smoke test failed: streamed content was empty")

    # Post-inference: workers still verified and alive (no crash)
    _, after_state = api_json(f"{base_url}/api/cluster/hardware", api_token=api_token)
    after_count = len((after_state or {}).get("verifiedWorkers", []))
    if after_count < before_count:
        raise RuntimeError(
            f"inference smoke test failed: worker count dropped {before_count} -> {after_count} (crash?)"
        )
    for s in serials:
        if before_pids[s] and not worker_pids(s):
            raise RuntimeError(f"inference smoke test failed: worker process died on {s}")
    print("  [PASS] inference smoke: non-empty tokens + no worker crash")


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
    parser.add_argument(
        "--inference-smoke",
        action="store_true",
        help="drive a real chat completion across both workers and assert tokens + no crash",
    )
    parser.add_argument("--model", default=None, help="path to a GGUF model to activate for inference")
    parser.add_argument("--prompt", default="Say hello in one short sentence.", help="prompt for inference smoke test")
    parser.add_argument("--max-tokens", type=int, default=32, help="max tokens for inference smoke test")
    parser.add_argument("--max-devices", type=int, default=3, help="maximum number of Android devices to provision (default: 3)")
    parser.add_argument("--execution-topology", default="auto", choices=["auto", "solo_master", "sharded_rpc_layer", "replica_pool"], help="execution topology used for the inference smoke reload (default: auto)")
    parser.add_argument("--manual-tensor-split", default="", help="optional CSV weights to force layer distribution across nodes (e.g. '50,16.7,16.7,16.6')")
    args = parser.parse_args()
    port_base = args.port_base
    api_token = os.environ.get("CLUSTER_API_TOKEN")

    serials = devices()
    if len(serials) < 2:
        print(f"Need at least two attached devices, found {serials}", file=sys.stderr)
        return 1
    serials = serials[: args.max_devices]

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
    assigned_ports: list[int] = []
    worker_control_tokens: dict[int, str] = {}
    worker_hmac_keys: dict[int, str] = {}
    worker_creds: dict[str, tuple[str, str, str]] = {}

    try:
        active_model_tmp = ensure_active_model(args.master_url, api_token=api_token)
        used_ports: set[int] = set()
        for serial in serials:
            host_port = pick_free_adb_port(ADB_BIN, serial, port_base, used_ports, PACKAGE)
            assigned_ports.append(host_port)
            print(
                f"[{serial}] reverse :{MASTER_PORT}, forward {host_port}/{host_port + 1000}/{host_port + 2000}"
            )
            if args.install:
                adb(serial, "install", "-r", "--no-streaming", args.apk)
            device_token, worker_control_token, hmac_key = launch_android_worker(
                serial,
                host_port,
                args.native_rpc,
                base_url=args.master_url,
                admin_token=api_token,
                secret=SECRET,
            )
            worker_control_tokens[host_port] = worker_control_token
            worker_hmac_keys[host_port] = hmac_key
            worker_creds[serial] = (device_token, worker_control_token, hmac_key)

        time.sleep(1.5)
        for host_port in assigned_ports:
            wait_handshake_ok(host_port, worker_hmac_keys.get(host_port) or SECRET)
            verify_worker_control_http(
                host_port + 2000,
                worker_control_token=worker_control_tokens[host_port],
            )

        state = wait_workers(args.master_url, len(serials), api_token=api_token)
        if args.native_rpc:
            state = wait_native_ready(args.master_url, len(serials), api_token=api_token)
            rpc_ports = [
                int(w.get("ggmlRpcPort") or w.get("ggml_rpc_port") or (assigned_ports[i] + 1000))
                for i, w in enumerate(state.get("verifiedWorkers", []))
            ]
            verify_ggml_rpc_list_devices(rpc_ports, state.get("verifiedWorkers", []))
        print(f"master verified {len(state['verifiedWorkers'])} workers:")
        for worker in state["verifiedWorkers"]:
            node_id = worker.get("nodeId") or worker.get("node_id")
            rpc_port = worker.get("rpcPort") or worker.get("rpc_port")
            print(f"  {node_id} @ {worker.get('ip')}:{rpc_port}")

        if args.fault_tests:
            run_fault_tests(
                args.master_url,
                serials,
                assigned_ports[0],
                args.native_rpc,
                SECRET,
                state,
                api_token=api_token,
                assigned_ports=assigned_ports,
                worker_creds=worker_creds,
            )

        model_path = args.model or os.environ.get("SILICA_TEST_MODEL")
        if args.inference_smoke or model_path:
            run_inference_smoke(
                args.master_url,
                serials,
                model_path,
                args.prompt,
                args.max_tokens,
                api_token=api_token,
                execution_topology=args.execution_topology,
                manual_tensor_split=args.manual_tensor_split,
            )
        return 0
    finally:
        for index, serial in enumerate(serials):
            adb(serial, "shell", "am", "force-stop", PACKAGE, check=False)
            # pick_free_adb_port can shift a worker off port_base+index; always remove
            # the triple that was actually forwarded (plus the legacy fallback ports).
            cleanup_ports = {port_base + index, port_base + 10}
            if index < len(assigned_ports):
                cleanup_ports.add(assigned_ports[index])
            for p in cleanup_ports:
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
