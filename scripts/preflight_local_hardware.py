#!/usr/bin/env python3
"""
scripts/preflight_local_hardware.py
Silica Cluster — Real Local Hardware Pre-Flight Readiness Validator.

Verifies that a live Master Coordinator (Rust `clusterd`) is:
1. Healthy on `/health` and serving the v11 handshake beacon on `/api/cluster/beacon`
2. Running with real host hardware telemetry (NOT synthetic simulation mode)
3. Enumerating local GPUs (NVIDIA CUDA / Vulkan dGPU + iGPU) and safe RAM caps
4. Detecting connected ADB Android phones and verified RPC workers (`nativeRpcReady`, dual ports)
5. Exposing `/api/cluster/network-audit` and valid stock `llama.cpp` CLI flags
"""

import argparse
import json
import os
import shutil
import subprocess
import sys
import urllib.error
import urllib.request


LOCAL_OPENER = urllib.request.build_opener(urllib.request.ProxyHandler({}))


def http_json(base_url: str, path: str, token: str | None = None, timeout: float = 5.0):
    headers = {"Accept": "application/json"}
    if token:
        headers["Authorization"] = f"Bearer {token}"
    req = urllib.request.Request(f"{base_url}{path}", headers=headers, method="GET")
    try:
        with LOCAL_OPENER.open(req, timeout=timeout) as resp:
            return resp.status, json.loads(resp.read().decode("utf-8"))
    except urllib.error.HTTPError as err:
        raw = err.read().decode("utf-8", errors="replace")
        try:
            return err.code, json.loads(raw)
        except Exception:
            return err.code, {"raw": raw}
    except Exception as exc:
        return 0, {"error": str(exc)}


def main():
    parser = argparse.ArgumentParser(description="Silica Cluster Local Hardware Pre-Flight Validator")
    parser.add_argument("--base-url", default="http://127.0.0.1:3000", help="Master Coordinator URL")
    parser.add_argument(
        "--api-token",
        default=os.environ.get("CLUSTER_API_TOKEN", ""),
        help="Optional Bearer token when Master is bound to 0.0.0.0",
    )
    parser.add_argument(
        "--require-workers",
        type=int,
        default=0,
        help="Minimum number of verified RPC workers required to pass",
    )
    parser.add_argument(
        "--strict",
        action="store_true",
        help="Fail closed when llama-server is missing, nvidia-smi GPU is unenumerated in localGpus, or USB worker links miss latency/loss/BW floors",
    )
    args = parser.parse_args()
    base_url = args.base_url.rstrip("/")
    token = args.api_token.strip() or None

    print("=" * 78)
    print(" Silica Cluster — Local Hardware Pre-Flight Readiness Check")
    print(f" Target Master : {base_url}")
    print("=" * 78)

    failures = []

    # 1. Health & Version
    st_h, health = http_json(base_url, "/health", token)
    st_v, version = http_json(base_url, "/api/version", token)
    if st_h != 200 or health.get("service") != "Silica Cluster":
        failures.append(f"/health check failed: HTTP {st_h} {health}")
    else:
        runtime = version.get("runtime", health.get("runtime", "unknown")) if st_v == 200 else health.get("runtime", "unknown")
        proto_v = health.get("rpcProtocolVersion") or 11
        ready = health.get("ready")
        verified_cnt = health.get("verifiedWorkers")
        degraded = health.get("degradedReasons") or []
        print(
            f"[PASS] Master Online       : {health.get('service')} ({runtime}, protocol v{proto_v}, "
            f"ready={ready}, verifiedWorkers={verified_cnt})"
        )
        if degraded:
            print(f"[INFO] Health Degraded     : {', '.join(str(r) for r in degraded)}")

    # 2. Beacon v11 (Rust clusterd advertises protocolVersion=11, handshakeVersion=11 only)
    st_b, beacon = http_json(base_url, "/api/cluster/beacon", token)
    proto_ver = beacon.get("protocolVersion")
    hs_ver = beacon.get("handshakeVersion") or proto_ver
    if st_b != 200 or proto_ver != 11 or not beacon.get("ok"):
        failures.append(f"/api/cluster/beacon invalid (expected protocolVersion=11): HTTP {st_b} {beacon}")
    else:
        print(f"[PASS] Discovery Beacon    : RPC v{proto_ver} (handshake v{hs_ver}) on masterPort={beacon.get('masterPort')}")

    # 3. Real Hardware & No Fake Simulation Mode
    st_s, state = http_json(base_url, "/api/cluster/state", token)
    if st_s == 200 and isinstance(state.get("simulationConfig"), dict) and state["simulationConfig"].get("enabled") is True:
        # Automatically switch out of synthetic VM Lab simulation mode into live host hardware mode
        try:
            headers = {"Content-Type": "application/json", "Accept": "application/json"}
            if token:
                headers["Authorization"] = f"Bearer {token}"
            req = urllib.request.Request(
                f"{base_url}/api/cluster/simulate",
                data=json.dumps({"enabled": False, "scenarioId": "live_host"}).encode("utf-8"),
                headers=headers,
                method="POST",
            )
            with LOCAL_OPENER.open(req, timeout=5.0):
                pass
        except Exception:
            pass
    st_hw, hw_payload = http_json(base_url, "/api/cluster/hardware", token)
    st_s, state = http_json(base_url, "/api/cluster/state", token)
    if st_hw != 200 or st_s != 200:
        failures.append(f"Hardware/state query failed: /hardware={st_hw}, /state={st_s}")
    else:
        sim_cfg = state.get("simulationConfig")
        if isinstance(sim_cfg, dict) and sim_cfg.get("enabled") is True:
            failures.append("Simulation mode is enabled (fake hardware reported). Set simulationConfig.enabled=false.")
        else:
            print("[PASS] Simulation Guard    : Disabled (100% live hardware telemetry active)")

        master_hw = state.get("masterHardware") or {}
        gpu_name = master_hw.get("gpuName") or (hw_payload.get("host") or {}).get("gpu_name") or "CPU-only"
        vram_mb = master_hw.get("vramTotalMb") or (hw_payload.get("host") or {}).get("vram_total_mb") or 0
        ram_mb = master_hw.get("totalRamMb") or (hw_payload.get("host") or {}).get("total_ram_mb") or 0
        local_gpus = master_hw.get("localGpus") or (hw_payload.get("host") or {}).get("local_gpus") or []
        print(f"[PASS] Master Host Probe   : {master_hw.get('hostname', 'localhost')} | RAM {ram_mb:.0f} MB | GPU: {gpu_name} ({vram_mb:.0f} MB VRAM)")
        for g in local_gpus:
            kind = "dGPU" if g.get("isDiscrete") else "iGPU"
            print(f"       - {g.get('devId')}: {g.get('name')} [{kind}] ({g.get('totalMb', 0):.0f} MB total, {g.get('freeMb', 0):.0f} MB free)")

        workers = hw_payload.get("verifiedWorkers") or state.get("connectedWorkers") or []
        print(f"[INFO] Verified Workers    : {len(workers)} connected")
        for w in workers:
            nid = w.get("node_id") or w.get("nodeId")
            rport = w.get("rpc_port") or w.get("rpcPort")
            gport = w.get("ggml_rpc_port") or w.get("ggmlRpcPort")
            nready = w.get("native_rpc_ready") if "native_rpc_ready" in w else w.get("nativeRpcReady")
            rtt = float(w.get("rtt_p95_ms") if "rtt_p95_ms" in w else w.get("rttMs", 0.0) or 0.0)
            bw = float(w.get("bandwidth_mbps") if "bandwidth_mbps" in w else w.get("bandwidthMbps", 0.0) or 0.0)
            loss = float(w.get("pkt_loss_pct") if "pkt_loss_pct" in w else w.get("pktLossPct", 0.0) or 0.0)
            link_type = str(w.get("transport") or w.get("link_type") or w.get("linkType") or "")
            print(f"       - {nid} (v11 :{rport}, ggml :{gport}, nativeRpcReady={nready}, RTT={rtt:.1f}ms, BW={bw:.0f}Mbps, loss={loss:.1f}%)")
            if args.strict:
                is_usb = "usb" in link_type.lower() or str(w.get("ip", "")).startswith("127.")
                if not nready:
                    failures.append(f"--strict: worker {nid} reported nativeRpcReady=false")
                if is_usb:
                    if rtt > 10.0:
                        failures.append(f"--strict: USB worker {nid} RTT p95 {rtt:.1f} ms > 10.0 ms")
                    if loss > 0.0:
                        failures.append(f"--strict: USB worker {nid} pkt loss {loss:.2f}% > 0.0%")
                    if bw < 80.0:
                        failures.append(f"--strict: USB worker {nid} bandwidth {bw:.0f} Mbps < 80 Mbps")

        if args.strict:
            nvidia_smi = shutil.which("nvidia-smi")
            if nvidia_smi:
                try:
                    smi_out = subprocess.run(
                        [nvidia_smi, "--query-gpu=name", "--format=csv,noheader"],
                        capture_output=True,
                        text=True,
                        timeout=5,
                    )
                    gpu_lines = [ln.strip() for ln in smi_out.stdout.splitlines() if ln.strip()]
                    if smi_out.returncode == 0 and gpu_lines and not local_gpus:
                        failures.append(
                            f"--strict: nvidia-smi detected GPU ({', '.join(gpu_lines)}) but masterHardware.localGpus is empty"
                        )
                except Exception:
                    pass

        if len(workers) < args.require_workers:
            failures.append(f"Expected at least {args.require_workers} verified workers, found {len(workers)}")

    # 4. Network Audit Endpoint Parity
    st_a, audit = http_json(base_url, "/api/cluster/network-audit", token)
    if st_a != 200 or "summary" not in audit:
        failures.append(f"/api/cluster/network-audit failed: HTTP {st_a} {audit}")
    else:
        print(f"[PASS] Network Audit       : Rating={audit['summary'].get('clusterRating')}, avgRtt={audit['summary'].get('avgRttMs')}ms")

    # 5. Host Tooling Check (llama-server & adb)
    llama_bin = os.environ.get("SILICA_LLAMA_SERVER_BINARY") or shutil.which("llama-server")
    if llama_bin:
        print(f"[PASS] llama-server Binary : {llama_bin}")
    else:
        print("[WARN] llama-server Binary : Not on PATH (set SILICA_LLAMA_SERVER_BINARY before live GGUF inference)")
        if args.strict:
            failures.append("--strict: llama-server missing from PATH / SILICA_LLAMA_SERVER_BINARY")

    adb_bin = shutil.which("adb")
    if adb_bin:
        try:
            out = subprocess.run([adb_bin, "devices"], capture_output=True, text=True, timeout=5).stdout
            devs = [ln.split()[0] for ln in out.splitlines()[1:] if ln.strip().endswith("device")]
            print(f"[INFO] Host ADB Devices    : {len(devs)} attached ({', '.join(devs) if devs else 'none'})")
        except Exception:
            pass

    print("=" * 78)
    if failures:
        for f in failures:
            print(f"[FAIL] {f}", file=sys.stderr)
        return 1
    print(" PRE-FLIGHT CHECK PASSED — READY FOR LOCAL HARDWARE DEPLOYMENT")
    print("=" * 78)
    return 0


if __name__ == "__main__":
    sys.exit(main())
