#!/usr/bin/env python3
import argparse
import csv
import json
import os
import pathlib
import shutil
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.request
from datetime import datetime

ROOT = pathlib.Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "tests"))
from cluster_test_lib import (  # noqa: E402
    pick_free_adb_port,
    provision_worker_tokens,
    resolve_adb_hw_serial,
    revoke_devices_by_label,
)
MASTER_PORT = 3000
BASE_URL = f"http://127.0.0.1:{MASTER_PORT}"
API_TOKEN = os.environ.get("CLUSTER_API_TOKEN", "").strip()
PACKAGE = "com.aistudio.clusterlab.kxmpzq"
ACTIVITY = f"{PACKAGE}/com.example.service.RpcControlActivity"
PROMPT = "Explain in one short sentence why distributed inference is useful."
LOCAL_OPENER = urllib.request.build_opener(urllib.request.ProxyHandler({}))


def build_agentic_long_prompt(target_tokens):
    """Build a deterministic multi-file agentic code-review & tool-planning prompt."""
    header = (
        "You are an autonomous systems engineer debugging a distributed LLM cluster.\n"
        "Analyze the following cluster telemetry logs, planner invariants, and Rust/Kotlin "
        "code excerpts, then return a concise JSON tool-call plan (`tool`, `file`, `reason`) "
        "to fix any bottlenecks.\n\n"
    )
    footer = (
        "\n\nTask: Identify the top two concrete root causes across the trace above and output "
        "a JSON array of at most 3 tool calls (`read_file`, `edit_file`, `run_command`) with exact paths."
    )
    block = (
        "[trace] node=master-host gpu=Vulkan1 vram_safe=3450MB kv_per_layer=7.08MB "
        "worker_0=samsung_usb rtt=4.1ms bw=144Mbps nativeRpcReady=true "
        "worker_1=samsung_usb_2 rtt=4.3ms bw=145Mbps nativeRpcReady=true "
        "worker_2=redmi_wifi rtt=8.5ms bw=62Mbps nativeRpcReady=true\n"
        "[code] fn allocate_layers(nodes: &[Node], layers: &[LayerCost], ctx: u32) -> Result<Plan, String> { "
        "let kv_total = layers.iter().map(|l| l.kv_mb(ctx)).sum::<f64>(); "
        "if pool_mb < model_need_mb { return Err(\"insufficient fast-tier pool\".into()); } "
        "Ok(Plan { effective_context: ctx, handoff_count: active_workers }) }\n"
    )
    target_chars = max(512, int(target_tokens * 3.4) - len(header) - len(footer))
    repeats = max(1, target_chars // len(block))
    body = "".join(f"--- snippet {idx:03d} ---\n{block}" for idx in range(repeats))
    return header + body[:target_chars] + footer
def build_configs_for_model(info, context_length=4096):
    arch = str(info.get("architecture") or "").lower()
    is_moe = str(info.get("arch_mode") or "").lower() == "moe" or "moe" in arch
    ubatch = 16 if is_moe else 256
    # inkling2_loop emits broken <|content_thinking|> token loops when --reasoning-budget 0 is passed.
    off_or_auto = "auto" if "inkling2" in arch else "off"
    return [
        {
            "name": "auto-default",
            "use_server_defaults": True,
            "contextLength": context_length,
            "kvCacheQuant": "q8_0",
            "gpuOffloadLayers": None,
        },
        {
            "name": "auto-thinking-off-q8",
            "contextLength": context_length,
            "kvCacheQuant": "q8_0",
            "gpuOffloadLayers": None,
            "threads": 8,
            "batchSize": 512,
            "enableFlashAttn": True,
            "reasoningMode": off_or_auto,
        },
        {
            "name": "auto-thinking-off-q4",
            "contextLength": context_length,
            "kvCacheQuant": "q4_0",
            "gpuOffloadLayers": None,
            "threads": 8,
            "batchSize": 512,
            "enableFlashAttn": True,
            "reasoningMode": off_or_auto,
        },
        {
            "name": "cpu-q8-4k",
            "contextLength": min(context_length, 4096),
            "kvCacheQuant": "q8_0",
            "gpuOffloadLayers": 0,
            "threads": 8,
            "batchSize": 512,
            "ubatchSize": ubatch,
            "enableFlashAttn": False,
            "reasoningMode": off_or_auto,
        },
    ]


def auth_headers(extra=None):
    headers = dict(extra or {})
    if API_TOKEN:
        headers["Authorization"] = f"Bearer {API_TOKEN}"
    return headers


def http_json(path, data=None, method=None, timeout=30):
    body = None
    headers = auth_headers({"Accept": "application/json"})
    if data is not None:
        body = json.dumps(data).encode("utf-8")
        headers["Content-Type"] = "application/json"
    request = urllib.request.Request(BASE_URL + path, data=body, headers=headers, method=method)
    try:
        with LOCAL_OPENER.open(request, timeout=timeout) as response:
            raw = response.read().decode("utf-8")
            return response.status, json.loads(raw) if raw else {}
    except urllib.error.HTTPError as exc:
        raw = exc.read().decode("utf-8", errors="replace")
        try:
            return exc.code, json.loads(raw)
        except json.JSONDecodeError:
            return exc.code, {"raw": raw}
    except Exception as exc:
        return 0, {"error": str(exc)}


def healthy():
    status, _ = http_json("/health", timeout=2)
    return status == 200


def wait_master(timeout=20):
    deadline = time.time() + timeout
    while time.time() < deadline:
        if healthy():
            return True
        time.sleep(0.25)
    return False


def start_master():
    binary = ROOT / "silica-core" / "target" / "release" / ("clusterd.exe" if os.name == "nt" else "clusterd")
    if not binary.exists():
        binary = ROOT / "silica-core" / "target" / "debug" / ("clusterd.exe" if os.name == "nt" else "clusterd")
    if not binary.exists():
        raise RuntimeError(f"clusterd not built: {binary}")
    env = os.environ.copy()
    env.setdefault("SILICA_DISABLE_ADB_AUTO_CONNECT", "1")
    if not env.get("SILICA_LLAMA_SERVER_BINARY"):
        found = shutil.which("llama-server")
        if found:
            env["SILICA_LLAMA_SERVER_BINARY"] = found
    flags = getattr(subprocess, "CREATE_NEW_PROCESS_GROUP", 0) if os.name == "nt" else 0
    process = subprocess.Popen(
        [str(binary), "--port", str(MASTER_PORT), "--bind", "127.0.0.1"],
        cwd=str(ROOT),
        env=env,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        creationflags=flags,
    )
    if not wait_master():
        process.terminate()
        raise RuntimeError("clusterd did not become healthy")
    return process


def adb_devices():
    try:
        output = subprocess.run(["adb", "devices"], capture_output=True, text=True, check=True).stdout
    except Exception:
        return []
    raw_targets = [
        line.split()[0]
        for line in output.splitlines()[1:]
        if line.strip().endswith("device")
    ]
    by_hw = {}
    for target in raw_targets:
        res = subprocess.run(["adb", "-s", target, "shell", "getprop", "ro.serialno"], capture_output=True, text=True)
        hw = res.stdout.strip() if res.returncode == 0 and res.stdout.strip() else target
        existing = by_hw.get(hw)
        if existing is None or (":" not in target and ":" in existing):
            by_hw[hw] = target
    return list(by_hw.values())


def adb(serial, *args, check=True):
    result = subprocess.run(["adb", "-s", serial, *args], capture_output=True, text=True)
    if check and result.returncode != 0:
        raise RuntimeError(f"adb {' '.join(args)} failed on {serial}: {result.stderr.strip()}")
    return result.stdout.strip()


def _forward_reassigned_port_if_needed(serial, expected_port, used_ports, timeout=6.0):
    """Detect if RpcService hopped off expected_port (e.g. EADDRINUSE) and forward the new triple."""
    deadline = time.time() + timeout
    while time.time() < deadline:
        out = adb(serial, "logcat", "-d", "-t", "120", check=False)
        for line in reversed(out.splitlines()):
            if "switching RPC listener to free port " in line:
                tail = line.split("switching RPC listener to free port ", 1)[1].rstrip(". ")
                if tail.isdigit():
                    new_port = int(tail)
                    if new_port != expected_port and 1 <= new_port <= 63535:
                        print(f"[adb] {serial}: forwarding reassigned port triple {new_port}/{new_port + 1000}/{new_port + 2000}", flush=True)
                        adb(serial, "forward", f"tcp:{new_port}", f"tcp:{new_port}")
                        adb(serial, "forward", f"tcp:{new_port + 1000}", f"tcp:{new_port + 1000}")
                        adb(serial, "forward", f"tcp:{new_port + 2000}", f"tcp:{new_port + 2000}")
                        used_ports.add(new_port)
                        return new_port
            if f"Spawned librpc_server_exec.so on " in line and f":{expected_port} " in line:
                return expected_port
        time.sleep(0.5)
    return expected_port


def start_workers(handshake_only=False, serials=None):
    serials = (serials if serials is not None else adb_devices())[:10]
    base_port = int(os.environ.get("SILICA_BASE_RPC_PORT", "50055"))
    used_ports = set()
    for serial in serials:
        control_port = pick_free_adb_port("adb", serial, base_port, used_ports, PACKAGE)
        ggml_rpc_port = control_port + 1000
        adb(serial, "reverse", f"tcp:{MASTER_PORT}", f"tcp:{MASTER_PORT}")
        adb(serial, "forward", f"tcp:{control_port}", f"tcp:{control_port}")
        adb(serial, "forward", f"tcp:{ggml_rpc_port}", f"tcp:{ggml_rpc_port}")
        # HTTP worker-control API (/worker/prepare, /worker/load) lives at rpcPort + 2000.
        adb(serial, "forward", f"tcp:{control_port + 2000}", f"tcp:{control_port + 2000}")
        adb(serial, "shell", "am", "force-stop", PACKAGE)
        extra_auth = []
        cluster_secret = os.environ.get("CLUSTER_SECRET", "").strip()
        if cluster_secret and cluster_secret != "clusterd-default-hmac-key":
            extra_auth += ["--es", "extra_cluster_secret", cluster_secret]
        # Headless workers authenticate data-plane calls with a per-device token
        # and guard +2000 worker-control with its paired control token; never
        # forward the master admin token to the device.
        hw_serial = resolve_adb_hw_serial("adb", serial)
        worker_label = f"android:{hw_serial}"
        revoke_devices_by_label(BASE_URL, worker_label, admin_token=API_TOKEN or None)
        if hw_serial != serial:
            revoke_devices_by_label(BASE_URL, f"android:{serial}", admin_token=API_TOKEN or None)
        device_token, worker_control_token, hmac_key = provision_worker_tokens(
            BASE_URL,
            admin_token=API_TOKEN or None,
            label=worker_label,
        )
        extra_auth += [
            "--es",
            "extra_api_token",
            device_token,
            "--es",
            "extra_worker_control_token",
            worker_control_token,
        ]
        if hmac_key:
            extra_auth += ["--es", "extra_hmac_key", hmac_key]
        if handshake_only:
            adb(
                serial,
                "shell",
                "am",
                "start",
                "-n",
                ACTIVITY,
                "--ei",
                "extra_rpc_port",
                str(control_port),
                "--ez",
                "extra_force_embedded_rpc",
                "true",
                *extra_auth,
            )
        else:
            adb(
                serial,
                "shell",
                "am",
                "start",
                "-n",
                ACTIVITY,
                "--ei",
                "extra_rpc_port",
                str(control_port),
                "--ez",
                "extra_native_rpc",
                "true",
                "--ez",
                "extra_force_embedded_rpc",
                "false",
                *extra_auth,
            )
        _forward_reassigned_port_if_needed(serial, control_port, used_ports)
    return serials


def stop_workers(serials):
    for serial in serials:
        adb(serial, "shell", "am", "force-stop", PACKAGE, check=False)


def worker_count():
    status, payload = http_json("/api/cluster/hardware", timeout=5)
    if status != 200:
        return 0, []
    workers = payload.get("verifiedWorkers", [])
    return len(workers), [
        {
            "node_id": worker.get("node_id"),
            "rpc_port": worker.get("rpc_port"),
            "ggml_rpc_port": worker.get("ggml_rpc_port"),
            "native_rpc_ready": worker.get("native_rpc_ready"),
            "rtt_p95_ms": worker.get("rtt_p95_ms"),
            "bandwidth_mbps": worker.get("bandwidth_mbps"),
            "pkt_loss_pct": worker.get("pkt_loss_pct"),
        }
        for worker in workers
    ]


EXCLUDED_SCAN_DIRS = {".cxx", "target", "node_modules", ".git", "dist", "build", "__pycache__"}


def _is_excluded_path(path):
    for part in path.parts:
        low = part.lower()
        if low in EXCLUDED_SCAN_DIRS or low.startswith("llama.cpp-"):
            return True
    return False


def wait_workers(expected, timeout=90, settle_timeout=12, require_native=True):
    deadline = time.time() + timeout
    workers = []
    while time.time() < deadline:
        count, workers = worker_count()
        native_ready = all(w.get("native_rpc_ready") for w in workers)
        if count >= expected and (not require_native or native_ready):
            break
        time.sleep(1)
    if expected <= 0 or len(workers) < expected:
        return workers

    # Wait for at least two clean follow-up heartbeats so startup ADB bursts
    # (e.g. transient packet loss or uncalibrated bandwidth) settle before snapshotting.
    settle_deadline = time.time() + settle_timeout
    clean_polls = 0
    while time.time() < settle_deadline:
        time.sleep(1.5)
        count, current = worker_count()
        native_ready = all(w.get("native_rpc_ready") for w in current)
        if count >= expected and (not require_native or native_ready):
            workers = current
            if all((w.get("pkt_loss_pct") or 0.0) <= 0.1 for w in workers):
                clean_polls += 1
                if clean_polls >= 2:
                    break
            else:
                clean_polls = 0
    return workers


def discover_models(extra_dirs):
    directories = [ROOT / "models", pathlib.Path.home() / "Downloads", pathlib.Path.home() / "Models"]
    directories.extend(pathlib.Path(path) for path in extra_dirs)
    models = []
    seen = set()
    for directory in directories:
        if not directory.exists():
            continue
        for root_dir, dirnames, filenames in os.walk(directory):
            dirnames[:] = [
                d
                for d in dirnames
                if d.lower() not in EXCLUDED_SCAN_DIRS and not d.lower().startswith("llama.cpp-")
            ]
            root_path = pathlib.Path(root_dir)
            if _is_excluded_path(root_path):
                continue
            for filename in filenames:
                low_name = filename.lower()
                if not low_name.endswith(".gguf"):
                    continue
                if low_name.startswith("ggml-vocab-") or "mmproj" in low_name:
                    continue
                path = root_path / filename
                key = str(path.resolve()).lower()
                if key in seen:
                    continue
                seen.add(key)
                models.append(path)
    return sorted(models, key=lambda path: path.stat().st_mtime, reverse=True)


def wait_engine_stopped(timeout=30):
    http_json("/api/engine/stop", {}, method="POST", timeout=timeout)
    deadline = time.time() + timeout
    while time.time() < deadline:
        status, health = http_json("/health", timeout=3)
        if status == 200 and not health.get("engineRunning") and not health.get("draining"):
            return True
        time.sleep(0.35)
    return False


def wait_reload_job(job_id, timeout=240):
    deadline = time.time() + timeout
    last_job = {}
    while time.time() < deadline:
        status, payload = http_json(f"/api/engine/jobs/{job_id}", timeout=5)
        if status == 200 and payload.get("ok"):
            last_job = payload.get("job") or {}
            job_status = last_job.get("status", "")
            if job_status in ("ok", "completed"):
                return True, last_job
            if job_status in ("error", "failed"):
                return False, last_job
        elif status == 404:
            break
        time.sleep(0.5)
    return False, last_job or {"error": f"Reload job {job_id} timed out after {timeout}s"}


def wait_upstream(timeout=120):
    deadline = time.time() + timeout
    last_error = ""
    while time.time() < deadline:
        try:
            with LOCAL_OPENER.open("http://127.0.0.1:8080/health", timeout=2) as response:
                if response.status == 200:
                    return True
        except Exception as exc:
            last_error = str(exc)
        time.sleep(0.5)
    raise RuntimeError(f"llama-server did not become healthy: {last_error}")


def chat_once(prompt, max_tokens=64, timeout=300, seed=42, cache_prompt=True):
    payload = {
        "model": "local",
        "messages": [{"role": "user", "content": prompt}],
        "max_tokens": max_tokens,
        "temperature": 0,
        "seed": seed,
        "cache_prompt": cache_prompt,
    }
    request = urllib.request.Request(
        BASE_URL + "/v1/chat/completions",
        data=json.dumps(payload).encode("utf-8"),
        headers=auth_headers({"Content-Type": "application/json", "Accept": "application/json"}),
        method="POST",
    )
    start = time.perf_counter()
    with LOCAL_OPENER.open(request, timeout=timeout) as response:
        result = json.loads(response.read().decode("utf-8"))
    elapsed = time.perf_counter() - start
    usage = result.get("usage") or {}
    timings = result.get("timings") or {}
    completion_tokens = int(usage.get("completion_tokens", 0))
    prompt_tokens = int(usage.get("prompt_tokens", 0))
    msg = (result.get("choices") or [{}])[0].get("message") or {}
    predicted_tps = timings.get("predicted_per_second")
    prompt_tps = timings.get("prompt_per_second")
    prompt_n = int(timings.get("prompt_n") or prompt_tokens)
    predicted_n = int(timings.get("predicted_n") or completion_tokens)
    return {
        "elapsed_s": round(elapsed, 3),
        "completion_tokens": completion_tokens,
        "prompt_tokens": prompt_tokens,
        "prompt_n": prompt_n,
        "prompt_ms": round(float(timings["prompt_ms"]), 2) if timings.get("prompt_ms") is not None else None,
        "predicted_n": predicted_n,
        "predicted_ms": round(float(timings["predicted_ms"]), 2) if timings.get("predicted_ms") is not None else None,
        "cache_n": int(timings["cache_n"]) if timings.get("cache_n") is not None else None,
        "tokens_per_s": round(float(predicted_tps), 2)
        if predicted_tps
        else (round(completion_tokens / elapsed, 2) if elapsed > 0 else 0.0),
        "wall_tokens_per_s": round(completion_tokens / elapsed, 2) if elapsed > 0 else 0.0,
        "prompt_per_s": round(float(prompt_tps), 2) if prompt_tps else None,
        "text": msg.get("content") or "",
        "reasoning": msg.get("reasoning_content") or "",
    }


def validate_workers_ready(expected, workers, require_native=True):
    """Return an error when the benchmark would otherwise proceed under-provisioned.

    Reloading with fewer than the requested workers silently produces a master-only
    plan, which is not the topology being measured.
    """
    if expected <= 0:
        return None
    if len(workers) < expected:
        return f"only {len(workers)}/{expected} workers registered"
    if require_native:
        pending = [
            str(w.get("node_id") or w.get("nodeId") or "unknown")
            for w in workers
            if not w.get("native_rpc_ready") and not w.get("nativeRpcReady")
        ]
        if pending:
            return f"workers not native RPC ready: {', '.join(pending)}"
    return None


def validate_rpc_consistency(planned_worker_layers, cli_args, fallback_active):
    """Return reasons a distributed plan was silently loaded master-only.

    `/api/cluster/plan` is a preview. If a worker prepare/verify step fails, the
    master can reload a master-only fallback plan while the preview still lists
    worker layers. Without a fallback flag the report looks like a successful
    distributed run; require the loaded CLI and the flag to agree.
    """
    issues = []
    has_rpc = "--rpc" in cli_args
    if planned_worker_layers > 0 and not has_rpc and not fallback_active:
        issues.append(
            f"plan assigns {planned_worker_layers} worker layers but loaded CLI has no --rpc "
            "and rpcFallbackActive is false"
        )
    if has_rpc and planned_worker_layers == 0:
        issues.append("loaded CLI has --rpc but the plan assigns no worker layers")
    return issues


def validate_agentic_run(run, target_prompt_tokens):
    """Return human-readable reasons a long-context run did not actually execute.

    llama-server can return HTTP 200 with an empty stream (e.g. prompt rejected by the
    cache/KV path) or an inline SSE error event before `[DONE]`, which previously
    landed in the report as `0 tok/s` instead of a failure. Treat stream errors and
    missing usage/prompt accounting as stage failures.
    """
    issues = []
    stream_error = run.get("error")
    if stream_error:
        issues.append(f"stream error: {stream_error}")
    completion = int(run.get("completion_tokens") or 0)
    prompt_n = int(run.get("prompt_n") or 0)
    if completion <= 0:
        issues.append("no completion tokens")
    minimum_prompt = max(1, int(target_prompt_tokens * 0.5))
    if prompt_n < minimum_prompt:
        issues.append(
            f"prompt_n {prompt_n} below half of target {target_prompt_tokens}"
        )
    if completion > 0 and run.get("ttft_s") is None:
        issues.append("no TTFT reported")
    return issues


def chat_stream(prompt, max_tokens=64, timeout=300, seed=42, cache_prompt=True):
    payload = {
        "model": "local",
        "messages": [{"role": "user", "content": prompt}],
        "max_tokens": max_tokens,
        "temperature": 0,
        "seed": seed,
        "stream": True,
        "stream_options": {"include_usage": True},
        "cache_prompt": cache_prompt,
    }
    request = urllib.request.Request(
        BASE_URL + "/v1/chat/completions",
        data=json.dumps(payload).encode("utf-8"),
        headers=auth_headers({"Content-Type": "application/json", "Accept": "text/event-stream"}),
        method="POST",
    )
    start = time.perf_counter()
    first_token_s = None
    completion_tokens = 0
    prompt_tokens = 0
    predicted_tps = None
    prompt_tps = None
    prompt_ms = None
    predicted_ms = None
    prompt_n = None
    predicted_n = None
    cache_n = None
    stream_error = None
    text_parts = []
    with LOCAL_OPENER.open(request, timeout=timeout) as response:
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
            err_obj = chunk.get("error")
            if err_obj:
                if isinstance(err_obj, dict):
                    code = err_obj.get("code")
                    msg = err_obj.get("message") or json.dumps(err_obj)
                    stream_error = f"{code}: {msg}" if code else str(msg)
                else:
                    stream_error = str(err_obj)
            choices = chunk.get("choices") or []
            if choices:
                delta = choices[0].get("delta") or {}
                piece = delta.get("content") or ""
                if piece:
                    text_parts.append(piece)
                if first_token_s is None and (piece or delta.get("reasoning_content")):
                    first_token_s = time.perf_counter() - start
            usage = chunk.get("usage") or {}
            completion_tokens = max(completion_tokens, int(usage.get("completion_tokens", 0)))
            prompt_tokens = max(prompt_tokens, int(usage.get("prompt_tokens", 0)))
            timings = chunk.get("timings") or {}
            if timings.get("predicted_per_second"):
                predicted_tps = float(timings["predicted_per_second"])
            if timings.get("prompt_per_second"):
                prompt_tps = float(timings["prompt_per_second"])
            if timings.get("prompt_ms") is not None:
                prompt_ms = float(timings["prompt_ms"])
            if timings.get("predicted_ms") is not None:
                predicted_ms = float(timings["predicted_ms"])
            if timings.get("prompt_n") is not None:
                prompt_n = int(timings["prompt_n"])
            if timings.get("predicted_n") is not None:
                predicted_n = int(timings["predicted_n"])
            if timings.get("cache_n") is not None:
                cache_n = int(timings["cache_n"])
    total_s = time.perf_counter() - start
    usage_source = "timings" if predicted_n else ("usage" if completion_tokens else "missing")
    if completion_tokens <= 0 and text_parts:
        # Some llama-server builds omit the final usage/timings chunk on long streams.
        # Count streamed content chunks so a real generation is not reported as zero,
        # and label the estimate explicitly instead of silently trusting it.
        completion_tokens = len(text_parts)
        usage_source = "stream_chunks"
    return {
        "ttft_s": round(first_token_s, 3) if first_token_s is not None else None,
        "total_s": round(total_s, 3),
        "completion_tokens": completion_tokens,
        "prompt_tokens": prompt_tokens,
        "prompt_n": prompt_n if prompt_n is not None else prompt_tokens,
        "prompt_ms": round(prompt_ms, 2) if prompt_ms is not None else None,
        "predicted_n": predicted_n if predicted_n is not None else completion_tokens,
        "predicted_ms": round(predicted_ms, 2) if predicted_ms is not None else None,
        "cache_n": cache_n,
        "tokens_per_s": round(predicted_tps, 2)
        if predicted_tps
        else (round(completion_tokens / total_s, 2) if total_s > 0 else 0.0),
        "wall_tokens_per_s": round(completion_tokens / total_s, 2) if total_s > 0 else 0.0,
        "prompt_per_s": round(prompt_tps, 2) if prompt_tps else None,
        "usage_source": usage_source,
        "error": stream_error,
        "text_preview": "".join(text_parts)[:240],
    }


def inspect_model(path):
    status, payload = http_json(
        "/api/models/inspect",
        {"filePath": str(path), "contextLength": 4096, "kvCacheQuant": "q8_0"},
        method="POST",
        timeout=60,
    )
    if status != 200:
        return {"error": payload}
    card = payload.get("modelCard") or payload.get("model") or {}
    return {
        "path": str(path),
        "size_mb": round(path.stat().st_size / (1024 * 1024), 1),
        "name": card.get("name"),
        "architecture": card.get("architecture"),
        "arch_mode": card.get("arch_mode") or card.get("architecture"),
        "quant": card.get("quant_label") or card.get("quant"),
        "layers": card.get("block_count") or card.get("layers"),
        "params_b": card.get("estimated_params_b") or card.get("totalParamsB") or 0.0,
        "active_params_b": card.get("active_params_b") or card.get("activeParamsB") or 0.0,
        "native_context": card.get("context_length") or card.get("contextLengthDefault"),
        "mmproj": bool(card.get("mmproj_path") or card.get("mmprojPath")),
    }


def capture_cluster_telemetry():
    _, state = http_json("/api/cluster/state", timeout=8)
    _, hardware = http_json("/api/cluster/hardware", timeout=8)
    state = state if isinstance(state, dict) else {}
    hardware = hardware if isinstance(hardware, dict) else {}
    workers_by_id = {
        w.get("node_id"): w for w in (hardware.get("verifiedWorkers") or []) if w.get("node_id")
    }
    plan = state.get("plan") or {}
    engine_status = state.get("engineStatus") or {}
    nodes = []
    for node in plan.get("nodes", []):
        nid = node.get("nodeId")
        hw = workers_by_id.get(nid, {})
        nodes.append(
            {
                "node_id": nid,
                "label": node.get("label"),
                "os_type": node.get("osType"),
                "temp_c": node.get("tempC") if node.get("tempC") is not None else hw.get("temp_c"),
                "thermal_status": node.get("thermalStatus"),
                "available_ram_mb": node.get("availableRamMb")
                if node.get("availableRamMb") is not None
                else hw.get("available_ram_mb"),
                "swap_free_mb": hw.get("swap_free_mb"),
                "worker_vm_swap_mb": hw.get("worker_vm_swap_mb"),
                "allocated_layers": node.get("allocatedLayers"),
                "allocated_mb": node.get("allocatedMb"),
                "recent_lmk_kill": hw.get("recent_lmk_kill"),
            }
        )
    return {
        "rpc_fallback_active": bool(engine_status.get("rpcFallbackActive")),
        "nodes": nodes,
    }


def reload_and_wait(payload, config_name):
    started = time.perf_counter()
    meta = {}
    status, reload_result = http_json("/api/engine/reload?wait=true", payload, method="POST", timeout=300)

    if status in (409, 503) and isinstance(reload_result, dict) and reload_result.get("jobId"):
        wait_reload_job(reload_result["jobId"], timeout=120)
        wait_engine_stopped(timeout=20)
        started = time.perf_counter()
        status, reload_result = http_json("/api/engine/reload?wait=true", payload, method="POST", timeout=300)

    if status == 200 and isinstance(reload_result, dict) and reload_result.get("status") == "running" and reload_result.get("jobId"):
        ok, job = wait_reload_job(reload_result["jobId"], timeout=240)
        if not ok:
            return None, {"config": config_name, "error": job}, {}

    if status != 200 or not reload_result.get("ok"):
        return None, {"config": config_name, "error": reload_result}, {}
    if isinstance(reload_result, dict):
        meta = {
            "degraded_fallback": bool(reload_result.get("degradedFallback")),
            "degraded_reason": reload_result.get("degradedReason"),
            "rolled_back": bool(reload_result.get("rolledBack")),
            "reload_cli_args": reload_result.get("cliArgs") or [],
        }
    try:
        wait_upstream()
    except Exception as exc:
        return None, {"config": config_name, "error": str(exc)}, meta
    return round(time.perf_counter() - started, 2), None, meta


def run_thermal_soak(soak_minutes, interval_secs, max_gen_tokens, seed, csv_path):
    csv_path.parent.mkdir(parents=True, exist_ok=True)
    rows = []
    lock = threading.Lock()
    stop_event = threading.Event()
    started = time.perf_counter()
    deadline = started + soak_minutes * 60.0
    turn_state = {"idx": 0, "tok_per_s": 0.0, "prompt_per_s": 0.0}

    def sample_once():
        snap = capture_cluster_telemetry()
        now_iso = datetime.now().astimezone().isoformat(timespec="seconds")
        elapsed_s = round(time.perf_counter() - started, 1)
        with lock:
            t_idx = turn_state["idx"]
            t_tps = turn_state["tok_per_s"]
            t_ptps = turn_state["prompt_per_s"]
            for node in snap["nodes"]:
                rows.append(
                    {
                        "timestamp": now_iso,
                        "elapsed_s": elapsed_s,
                        "node_id": node.get("node_id"),
                        "label": node.get("label"),
                        "os_type": node.get("os_type"),
                        "temp_c": node.get("temp_c"),
                        "thermal_status": node.get("thermal_status"),
                        "available_ram_mb": node.get("available_ram_mb"),
                        "swap_free_mb": node.get("swap_free_mb"),
                        "worker_vm_swap_mb": node.get("worker_vm_swap_mb"),
                        "allocated_layers": node.get("allocated_layers"),
                        "turn_idx": t_idx,
                        "tok_per_s": t_tps,
                        "prompt_per_s": t_ptps,
                        "rpc_fallback_active": snap["rpc_fallback_active"],
                    }
                )

    def sampler_loop():
        while not stop_event.is_set() and time.perf_counter() < deadline:
            try:
                sample_once()
            except Exception:
                pass
            stop_event.wait(max(1.0, interval_secs))

    sampler = threading.Thread(target=sampler_loop, daemon=True)
    sampler.start()
    soak_turns = []
    try:
        while time.perf_counter() < deadline:
            res = chat_once(PROMPT, max_tokens=max_gen_tokens, timeout=300, seed=seed)
            with lock:
                turn_state["idx"] += 1
                turn_state["tok_per_s"] = res.get("tokens_per_s") or 0.0
                turn_state["prompt_per_s"] = res.get("prompt_per_s") or 0.0
            soak_turns.append(
                {
                    "turn": turn_state["idx"],
                    "tokens_per_s": res.get("tokens_per_s"),
                    "prompt_per_s": res.get("prompt_per_s"),
                    "completion_tokens": res.get("completion_tokens"),
                }
            )
    finally:
        stop_event.set()
        sampler.join(timeout=5)
        try:
            sample_once()
        except Exception:
            pass

    fieldnames = [
        "timestamp",
        "elapsed_s",
        "node_id",
        "label",
        "os_type",
        "temp_c",
        "thermal_status",
        "available_ram_mb",
        "swap_free_mb",
        "worker_vm_swap_mb",
        "allocated_layers",
        "turn_idx",
        "tok_per_s",
        "prompt_per_s",
        "rpc_fallback_active",
    ]
    with csv_path.open("w", newline="", encoding="utf-8") as handle:
        writer = csv.DictWriter(handle, fieldnames=fieldnames)
        writer.writeheader()
        writer.writerows(rows)
    return {"csv": str(csv_path), "samples": len(rows), "turns": len(soak_turns), "turn_metrics": soak_turns}


def summarize_samples(values):
    """Return robust statistics for repeated measurements.

    Benchmarks report the median alongside min/max/mean/stdev so a single slow
    request cannot masquerade as the steady-state rate.
    """
    samples = sorted(float(v) for v in values if v is not None)
    if not samples:
        return {"n": 0, "median": None, "mean": None, "min": None, "max": None, "stdev": None}
    n = len(samples)
    mean = sum(samples) / n
    variance = sum((x - mean) ** 2 for x in samples) / n if n > 0 else 0.0
    mid = n // 2
    median = samples[mid] if n % 2 == 1 else (samples[mid - 1] + samples[mid]) / 2.0
    return {
        "n": n,
        "median": round(median, 2),
        "mean": round(mean, 2),
        "min": round(samples[0], 2),
        "max": round(samples[-1], 2),
        "stdev": round(variance ** 0.5, 2),
    }


def benchmark_config(
    model_path,
    config,
    agentic_long_context=False,
    agentic_targets=None,
    seed=42,
    max_gen_tokens=128,
    short_prompt_tokens=0,
    warm_reload=False,
    soak_minutes=0.0,
    soak_interval_secs=5.0,
    soak_csv=None,
    chat_timeout=600,
    runs=3,
):
    wait_engine_stopped(timeout=30)
    if config.get("use_server_defaults"):
        payload = {"model": str(model_path)}
        if config.get("contextLength") and config["contextLength"] != 4096:
            payload["config"] = {"contextLength": config["contextLength"]}
    else:
        payload = {"model": str(model_path), "config": config}
    load_s, err, load_meta = reload_and_wait(payload, config["name"])
    if err is not None:
        return err
    warm_load_s = None
    warm_load_meta = {}
    if warm_reload:
        wait_engine_stopped(timeout=30)
        warm_load_s, warm_err, warm_load_meta = reload_and_wait(payload, config["name"])
        if warm_err is not None:
            return warm_err
    _, state = http_json("/api/cluster/state", timeout=10)
    plan = state.get("plan") or {}
    engine_status = state.get("engineStatus") or {}
    planned_cli_args = plan.get("cliArgs") or []
    actual_cli_args = engine_status.get("cliArgs") or planned_cli_args
    planned_worker_layers = sum(
        int(n.get("allocatedLayers") or n.get("allocated_layers") or 0)
        for n in plan.get("nodes", [])
        if not n.get("isMaster") and n.get("role") != "Master"
    )
    load_validation_errors = validate_rpc_consistency(
        planned_worker_layers,
        actual_cli_args,
        bool(engine_status.get("rpcFallbackActive")),
    )
    if load_meta.get("degraded_fallback"):
        load_validation_errors.append(
            "reload degraded to master-only: "
            + str(load_meta.get("degraded_reason") or "no reason returned")
        )
    actual_ctx = extract_cli_flag(actual_cli_args, "-c")
    effective_ctx = int(actual_ctx or plan.get("effectiveContext") or config.get("contextLength") or 4096)
    short_prompt = (
        build_agentic_long_prompt(short_prompt_tokens)
        if short_prompt_tokens and short_prompt_tokens > 0
        else PROMPT
    )
    agentic_runs = []
    agentic_failures = []
    soak_summary = None
    try:
        chat_once(short_prompt, max_tokens=min(32, max_gen_tokens), timeout=chat_timeout, seed=seed)
        measured = [
            chat_once(
                short_prompt,
                max_tokens=max_gen_tokens,
                timeout=chat_timeout,
                seed=seed,
                cache_prompt=False,
            )
            for _ in range(max(1, int(runs)))
        ]
        streamed = chat_stream(
            short_prompt,
            max_tokens=max_gen_tokens,
            timeout=chat_timeout,
            seed=seed,
            cache_prompt=False,
        )
        if agentic_long_context:
            if agentic_targets:
                targets = sorted({
                    t for t in agentic_targets
                    if 256 <= t <= max(256, effective_ctx - 256)
                })
            else:
                targets = sorted({
                    t for t in (
                        min(2048, max(512, effective_ctx // 4)),
                        min(4096, max(1024, effective_ctx // 2)),
                        max(1024, effective_ctx - 512),
                    )
                    if 512 <= t <= max(512, effective_ctx - 256)
                })
            for target_tok in targets:
                print(f"    agentic ~{target_tok} tok (eff_ctx={effective_ctx})...", flush=True)
                long_prompt = build_agentic_long_prompt(target_tok)
                res = chat_stream(
                    long_prompt,
                    max_tokens=max(max_gen_tokens, 192),
                    timeout=900,
                    seed=seed,
                    cache_prompt=False,
                )
                res["target_prompt_tokens"] = target_tok
                issues = validate_agentic_run(res, target_tok)
                res["validation_errors"] = issues
                if issues:
                    agentic_failures.append({"target_prompt_tokens": target_tok, "issues": issues})
                agentic_runs.append(res)
        if soak_minutes and soak_minutes > 0 and soak_csv is not None:
            print(f"    thermal soak {soak_minutes:.1f} min -> {soak_csv.name}...", flush=True)
            soak_summary = run_thermal_soak(
                soak_minutes,
                soak_interval_secs,
                max_gen_tokens,
                seed,
                soak_csv,
            )
        error = None
    except Exception as exc:
        measured = []
        streamed = {}
        error = str(exc)
    telemetry_snapshot = capture_cluster_telemetry()
    total_completion = sum(item["completion_tokens"] for item in measured)
    total_elapsed = sum(item["elapsed_s"] for item in measured)
    prompt_speeds = [item["prompt_per_s"] for item in measured if item.get("prompt_per_s")]
    predicted_speeds = [item["tokens_per_s"] for item in measured if item.get("tokens_per_s")]
    decode_stats = summarize_samples(predicted_speeds)
    prompt_stats = summarize_samples(prompt_speeds)
    wall_stats = summarize_samples([item.get("wall_tokens_per_s") for item in measured])
    sample_validation_errors = [
        {
            "sample": idx,
            "issues": ["no completion tokens"]
            if int(item.get("completion_tokens") or 0) <= 0
            else [],
        }
        for idx, item in enumerate(measured)
    ]
    sample_validation_errors = [item for item in sample_validation_errors if item["issues"]]
    return {
        "config": config["name"],
        "settings": config,
        "seed": seed,
        "load_s": load_s,
        "warm_load_s": warm_load_s,
        "load_meta": load_meta,
        "warm_load_meta": warm_load_meta,
        "measured": measured,
        "stream": streamed,
        "agentic_long_context": agentic_runs,
        "agentic_validation_failures": agentic_failures,
        "soak": soak_summary,
        "telemetry_snapshot": telemetry_snapshot,
        "runs": max(1, int(runs)),
        "decode_stats": decode_stats,
        "prompt_stats": prompt_stats,
        "wall_stats": wall_stats,
        "sample_validation_errors": sample_validation_errors,
        "prompt_per_s": prompt_stats["median"]
        if prompt_stats["median"] is not None
        else (streamed.get("prompt_per_s") or 0.0),
        "tokens_per_s": decode_stats["median"]
        if decode_stats["median"] is not None
        else (round(total_completion / total_elapsed, 2) if total_elapsed > 0 else 0.0),
        "wall_tokens_per_s": wall_stats["median"]
        if wall_stats["median"] is not None
        else (round(total_completion / total_elapsed, 2) if total_elapsed > 0 else 0.0),
        "error": error,
        "actual_cli_args": actual_cli_args,
        "load_validation_errors": load_validation_errors,
        "rpc_fallback_active": bool(engine_status.get("rpcFallbackActive")),
        "rpc_fallback_reason": engine_status.get("rpcFallbackReason"),
        "plan": {
            "tier": plan.get("tierCode"),
            "fit": plan.get("fitVerdict"),
            "coverage_pct": plan.get("coveragePct"),
            "effective_context": plan.get("effectiveContext"),
            "kv_cache_total_mb": plan.get("kvCacheTotalMb"),
            "total_safe_pool_mb": plan.get("totalSafePoolMb"),
            "needed_mb": plan.get("neededMb"),
            "estimated_tok_per_s": plan.get("estimatedClusterTokPerSec"),
            "estimated_handoff_ms": plan.get("estimatedHandoffMs"),
            "use_no_mmap": plan.get("useNoMmap"),
            "cli_args": planned_cli_args,
            "tier_allocations": plan.get("tierAllocations", []),
            "nodes": [
                {
                    "node_id": node.get("nodeId"),
                    "label": node.get("label"),
                    "role": node.get("role"),
                    "osType": node.get("osType"),
                    "os_type": node.get("osType"),
                    "allocated_layers": node.get("allocatedLayers"),
                    "layer_start": node.get("layerStart"),
                    "layer_end": node.get("layerEnd"),
                    "share_pct": node.get("sharePct"),
                    "safe_ram_mb": node.get("safeRamMb"),
                    "allocated_mb": node.get("allocatedMb"),
                    "kv_cache_mb": node.get("kvCacheMb"),
                    "estimatedTokPerSec": node.get("estimatedTokPerSec"),
                    "estimated_tok_per_s": node.get("estimatedTokPerSec"),
                    "pruned": node.get("pruned"),
                    "rtt_ms": node.get("rttMs"),
                    "bandwidth_mbps": node.get("bandwidthMbps"),
                    "pkt_loss_pct": node.get("pktLossPct"),
                    "placement_score": node.get("placementScore"),
                    "handoff_count": node.get("handoffCount"),
                    "rpc_native_ready": node.get("rpcNativeReady"),
                }
                for node in plan.get("nodes", [])
            ],
        },
    }


def extract_cli_flag(cli_args, flag):
    if not cli_args:
        return None
    for idx in range(len(cli_args) - 1):
        if cli_args[idx] == flag:
            return cli_args[idx + 1]
    return None


def markdown_report(report):
    lines = []
    lines.append("# Local GGUF Cluster Performance Report")
    lines.append("")
    lines.append(f"Generated: {report['generated_at']}")
    lines.append("")
    lines.append("## Environment")
    lines.append("")
    lines.append(f"- Host: {report['environment']['platform']} {report['environment']['machine']}")
    lines.append(f"- CPU: {report['environment']['processor']} ({report['environment']['cores']} logical cores)")
    lines.append(f"- RAM: {report['environment']['ram_total_mb']:.0f} MB total / {report['environment']['ram_available_mb']:.0f} MB available")
    lines.append(f"- GPU: {report['environment']['gpu_name']} ({report['environment']['vram_total_mb']:.0f} MB VRAM)")
    lines.append(f"- llama-server: {report['environment']['llama_server']}")
    lines.append(f"- Registered workers: {len(report['workers'])}")
    for worker in report["workers"]:
        lines.append(
            f"  - {worker['node_id']} @ :{worker['rpc_port']} (ggml :{worker.get('ggml_rpc_port')}, "
            f"nativeRpcReady={worker.get('native_rpc_ready')}) — RTT {worker['rtt_p95_ms']:.1f} ms, "
            f"{worker['bandwidth_mbps']:.0f} Mb/s, loss {worker['pkt_loss_pct']:.1f}%"
        )
    lines.append("")
    lines.append("## Models discovered")
    lines.append("")
    lines.append("| Model | Size (MB) | Arch | Params (B) | Layers | Context | KV quant | mmproj |")
    lines.append("| --- | ---: | --- | ---: | ---: | ---: | --- | --- |")
    for model in report["models"]:
        for result in report["results"]:
            if result["model"]["path"] == model["path"]:
                first_cfg = next((cfg for cfg in result["configs"] if not cfg.get("error")), None)
                first_cli = (
                    (first_cfg.get("actual_cli_args") or first_cfg.get("plan", {}).get("cli_args") or [])
                    if first_cfg
                    else []
                )
                first_settings = first_cfg.get("settings", {}) if first_cfg else {}
                discovered_kv = extract_cli_flag(first_cli, "-ctk") or (
                    "f16" if first_cli else first_settings.get("kvCacheQuant", "-")
                )
                lines.append(
                    f"| {model['name'] or pathlib.Path(model['path']).name} | {model['size_mb']:.0f} | "
                    f"{model['arch_mode']}/{model['architecture']} | {model['params_b']:.2f} | {model['layers']} | "
                    f"{model['native_context']} | {discovered_kv} | {'yes' if model['mmproj'] else 'no'} |"
                )
                break
    lines.append("")
    for result in report["results"]:
        model = result["model"]
        lines.append(f"## {model['name'] or pathlib.Path(model['path']).name}")
        lines.append("")
        lines.append(f"Path: `{model['path']}`")
        lines.append("")
        lines.append("| Config | Context | KV | Devices | NGL | Load (s) | TTFT (s) | Prompt tok/s | Gen tok/s | Est. tok/s | Tier | Coverage | Handoff (ms) |")
        lines.append("| --- | ---: | --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | --- | ---: | ---: |")
        for item in result["configs"]:
            if item.get("error"):
                lines.append(f"| {item['config']} | - | - | - | - | - | - | - | ERROR | - | - | - | - |")
                continue
            settings = item.get("settings", {})
            stream = item.get("stream") or {}
            actual_cli = item.get("actual_cli_args") or item["plan"].get("cli_args") or []
            ctx_label = extract_cli_flag(actual_cli, "-c") or item["plan"]["effective_context"]
            kv_label = extract_cli_flag(actual_cli, "-ctk") or (
                "f16" if actual_cli else settings.get("kvCacheQuant", "-")
            )
            dev_label = extract_cli_flag(actual_cli, "-dev") or "auto"
            ngl_actual = extract_cli_flag(actual_cli, "-ngl")
            ngl_label = ngl_actual if ngl_actual is not None else ("auto" if settings.get("gpuOffloadLayers") is None else settings.get("gpuOffloadLayers"))
            prompt_tps_label = item.get("prompt_per_s") or stream.get("prompt_per_s") or "-"
            lines.append(
                f"| {item['config']} | {ctx_label} | {kv_label} | "
                f"{dev_label} | {ngl_label} | {item['load_s']} | {stream.get('ttft_s', '-')} | "
                f"{prompt_tps_label} | {item['tokens_per_s']} | {item['plan']['estimated_tok_per_s']:.1f} | {item['plan']['tier']} | "
                f"{item['plan']['coverage_pct']:.1f}% | {item['plan']['estimated_handoff_ms']:.1f} |"
            )
        lines.append("")
        for item in result["configs"]:
            lines.append(f"### {item['config']}")
            lines.append("")
            if item.get("error"):
                lines.append(f"FAILED: {item['error']}")
                lines.append("")
                continue
            actual_cli = item.get("actual_cli_args") or item["plan"].get("cli_args") or []
            planned_cli = item["plan"].get("cli_args") or []
            lines.append(f"- Actual CLI: `{' '.join(actual_cli)}`")
            if planned_cli and planned_cli != actual_cli:
                lines.append(f"- Planned CLI: `{' '.join(planned_cli)}`")
            if item.get("rpc_fallback_active"):
                reason = item.get("rpc_fallback_reason") or "master-only fallback"
                lines.append(f"- RPC fallback: active ({reason})")
            for error in item.get("load_validation_errors") or []:
                lines.append(f"- LOAD VALIDATION FAILURE: {error}")
            lines.append(f"- KV cache total: {item['plan']['kv_cache_total_mb']:.1f} MB; safe pool: {item['plan']['total_safe_pool_mb']:.0f} MB; model need: {item['plan']['needed_mb']:.0f} MB")
            lines.append(f"- Measured runs: {json.dumps(item['measured'])}")
            lines.append(f"- Stream: {json.dumps(item['stream'])}")
            if item.get("agentic_long_context"):
                lines.append("- Agentic long-context benchmarks:")
                lines.append("")
                lines.append("  | Target tok | Actual prompt tok | Completion tok | TTFT (s) | Prompt tok/s | Gen tok/s | Total (s) |")
                lines.append("  | ---: | ---: | ---: | ---: | ---: | ---: | ---: |")
                for run in item["agentic_long_context"]:
                    lines.append(
                        f"  | {run.get('target_prompt_tokens', '-')} | {run.get('prompt_n', run.get('prompt_tokens', '-'))} | "
                        f"{run.get('completion_tokens', '-')} | {run.get('ttft_s', '-')} | "
                        f"{run.get('prompt_per_s', '-')} | {run.get('tokens_per_s', '-')} | {run.get('total_s', '-')} |"
                    )
                lines.append("")
            lines.append("- Layer placement:")
            for node in item["plan"]["nodes"]:
                lines.append(
                    f"  - {node['label']} ({node['role']}): L{node['layer_start']}–L{node['layer_end']} "
                    f"({node['allocated_layers']}L, {node['share_pct']:.1f}%, KV {node['kv_cache_mb']:.1f} MB, "
                    f"RTT {node['rtt_ms']:.1f} ms, {node['bandwidth_mbps']:.0f} Mb/s, loss {node['pkt_loss_pct']:.1f}%, "
                    f"score {node['placement_score']:.1f}, handoffs {node['handoff_count']})"
                )
            lines.append("")
    lines.append("## Notes")
    lines.append("")
    lines.append("- Android workers forward the v10 control port (`50055+i`), the ggml tensor RPC port (`51055+i`), and the HTTP worker-control port (`52055+i`) and launch in native RPC mode (`extra_native_rpc=true`) by default.")
    lines.append("- Context is not split into independent windows. Stock llama.cpp keeps one KV context; KV cache is resident on the node owning each layer and the planner sizes `-c` from the safe memory pool.")
    lines.append(
        f"- Tokens/s and prompt tok/s are the median of {report.get('runs', 'multiple')} repeated low-temperature "
        "prompts per config after one warmup, with `cache_prompt=false` so prompt-processing speed is not inflated "
        "by the server prompt cache; min/max/stdev are in the JSON (`decode_stats`/`prompt_stats`). TTFT comes from a separate streaming run."
    )
    lines.append("")
    return "\n".join(lines)


def main():
    global BASE_URL, API_TOKEN
    parser = argparse.ArgumentParser()
    parser.add_argument("--base-url", default=BASE_URL)
    parser.add_argument("--api-token", default=API_TOKEN)
    parser.add_argument("--model", action="append", default=[], help="Explicit GGUF model file path (repeatable)")
    parser.add_argument("--model-dir", action="append", default=[])
    parser.add_argument("--output-dir", default=str(ROOT / "reports"))
    parser.add_argument("--skip-workers", action="store_true")
    parser.add_argument("--keep-workers", action="store_true", help="Do not stop running Android workers on exit")
    parser.add_argument("--handshake-only", action="store_true", help="Launch Android workers in embedded handshake-only mode")
    parser.add_argument("--context-length", type=int, default=4096)
    parser.add_argument("--config", action="append", default=[], help="Config name filter (repeatable)")
    parser.add_argument("--agentic-long-context", action="store_true", help="Run long-context agentic prompt benchmarks")
    parser.add_argument("--agentic-targets", default="", help="Comma-separated prompt token targets (e.g. 2048,4096,8192)")
    parser.add_argument("--seed", type=int, default=42, help="Deterministic sampler seed (default 42)")
    parser.add_argument("--max-gen-tokens", type=int, default=128, help="Generated tokens per measured prompt (default 128)")
    parser.add_argument("--runs", type=int, default=3, help="Measured samples per config (median is reported; default 3)")
    parser.add_argument("--short-prompt-tokens", type=int, default=0, help="If >0, build a synthetic prompt of N target tokens instead of the 1-line prompt")
    parser.add_argument("--chat-timeout", type=int, default=600, help="Per-request HTTP chat timeout in seconds (default 600)")
    parser.add_argument("--warm-reload", action="store_true", help="Reload each config twice to compare cold vs warm (-c) load times")
    parser.add_argument("--soak-minutes", type=float, default=0.0, help="Run continuous thermal/memory soak after benchmark suite")
    parser.add_argument("--soak-interval-secs", type=float, default=5.0, help="Soak CSV telemetry poll interval (default 5s)")
    parser.add_argument("--soak-csv", default="", help="Optional CSV path for soak samples (default reports/soak-thermal-memory.csv)")
    parser.add_argument("--limit", type=int, default=0)
    args = parser.parse_args()
    BASE_URL = args.base_url.rstrip("/")
    API_TOKEN = args.api_token.strip()
    agentic_targets = [
        int(x.strip()) for x in args.agentic_targets.split(",") if x.strip().isdigit()
    ]
    soak_csv_path = (
        pathlib.Path(args.soak_csv)
        if args.soak_csv.strip()
        else (pathlib.Path(args.output_dir) / "soak-thermal-memory.csv")
    )

    output_dir = pathlib.Path(args.output_dir)
    output_dir.mkdir(parents=True, exist_ok=True)

    master_process = None
    serials = []
    try:
        if not wait_master(timeout=2):
            master_process = start_master()
        wait_engine_stopped(timeout=30)
        if not args.skip_workers:
            serials = start_workers(handshake_only=args.handshake_only)
            ready_workers = wait_workers(
                len(serials), require_native=not args.handshake_only
            )
            worker_error = validate_workers_ready(
                len(serials), ready_workers, require_native=not args.handshake_only
            )
            if worker_error:
                print(f"Worker startup failed: {worker_error}", file=sys.stderr)
                return 1

        hardware_snapshot = http_json("/api/cluster/hardware", timeout=10)[1]
        initial_workers = hardware_snapshot.get("verifiedWorkers", [])
        if args.model:
            models = [pathlib.Path(p) for p in args.model]
            missing = [str(p) for p in models if not p.exists()]
            if missing:
                print(f"Missing explicit model file(s): {', '.join(missing)}", file=sys.stderr)
                return 1
        else:
            models = discover_models(args.model_dir)
        if args.limit > 0:
            models = models[:args.limit]
        if not models:
            print("No loadable local GGUF models found", file=sys.stderr)
            return 1
        results = []
        for index, model_path in enumerate(models):
            print(f"[{index + 1}/{len(models)}] {model_path.name}", flush=True)
            info = inspect_model(model_path)
            configs = []
            for config in build_configs_for_model(info, context_length=args.context_length):
                if args.config and config["name"] not in args.config:
                    continue
                print(f"  {config['name']}...", flush=True)
                try:
                    configs.append(
                        benchmark_config(
                            model_path,
                            config,
                            agentic_long_context=args.agentic_long_context,
                            agentic_targets=agentic_targets or None,
                            seed=args.seed,
                            max_gen_tokens=args.max_gen_tokens,
                            short_prompt_tokens=args.short_prompt_tokens,
                            warm_reload=args.warm_reload,
                            soak_minutes=args.soak_minutes,
                            soak_interval_secs=args.soak_interval_secs,
                            soak_csv=soak_csv_path if (args.soak_minutes > 0 and index == 0) else None,
                            chat_timeout=args.chat_timeout,
                            runs=args.runs,
                        )
                    )
                except Exception as exc:
                    configs.append({"config": config["name"], "error": str(exc)})
            results.append({"model": info, "configs": configs})

        hardware = hardware_snapshot
        host = hardware.get("host") or {}
        uname = os.uname() if hasattr(os, "uname") else None
        report = {
            "generated_at": datetime.now().astimezone().isoformat(timespec="seconds"),
            "runs": args.runs,
            "environment": {
                "platform": sys.platform,
                "machine": os.environ.get("COMPUTERNAME") or (uname.nodename if uname else "unknown"),
                "processor": os.environ.get("PROCESSOR_IDENTIFIER") or "unknown",
                "cores": os.cpu_count() or 0,
                "ram_total_mb": host.get("total_ram_mb", 0),
                "ram_available_mb": host.get("available_ram_mb", 0),
                "gpu_name": host.get("gpu_name") or "none",
                "vram_total_mb": host.get("vram_total_mb", 0),
                "llama_server": shutil.which("llama-server") or os.environ.get("SILICA_LLAMA_SERVER_BINARY") or "unknown",
            },
            "workers": initial_workers,
            "models": [result["model"] for result in results],
            "results": results,
        }
        stamp = datetime.now().strftime("%Y%m%d_%H%M%S")
        json_path = output_dir / f"local_model_benchmark_{stamp}.json"
        md_path = output_dir / f"local_model_benchmark_{stamp}.md"
        json_path.write_text(json.dumps(report, indent=2), encoding="utf-8")
        md_path.write_text(markdown_report(report), encoding="utf-8")
        print(f"JSON: {json_path}")
        print(f"Markdown: {md_path}")
        return 0
    finally:
        wait_engine_stopped(timeout=15)
        if not args.keep_workers:
            stop_workers(serials)
        if master_process is not None:
            master_process.terminate()
            try:
                master_process.wait(timeout=5)
            except subprocess.TimeoutExpired:
                master_process.kill()


if __name__ == "__main__":
    sys.exit(main())
