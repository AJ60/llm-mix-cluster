#!/usr/bin/env python3
"""
End-to-end verification of the Silica Android Worker app stack:
1. Compiles and executes the real Android native C++ RPC binary (app/src/main/cpp/rpc_server.cpp)
   and verifies its --probe-vulkan-props hardware output.
2. Launches live compiled C++ Android RPC TCP daemons with RpcService.kt environment variables
   (USB-C flagship + Wi-Fi 5GHz legacy CPU-only worker).
3. Exercises /api/cluster/beacon discovery and POST /api/cluster/nodes/register using the exact
   JSON schema emitted by RpcService.kt, verifying live Master -> C++ TCP GGUF_PROBE_V11
   handshakes, BWPR/BWOK throughput echoes, layer assignment sync (assignmentEpoch,
   assignedLayers, layerStart, layerEnd, allocatedMb), and recommendedConfig.
4. Verifies wrong-secret rejection (HTTP 502) against a mismatched C++ worker secret.
5. Verifies Android thermal scaling & critical layer shedding (>48C throttle, >=52C shed) and
   clean /api/cluster/nodes/unregister lifecycle.
"""

import glob
import json
import os
import shutil
import struct
import subprocess
import tempfile
import time
import unittest
import urllib.error
import urllib.request

MASTER_URL = os.environ.get("CLUSTER_MASTER_URL", "http://127.0.0.1:3000").rstrip("/")
NATIVE_BIN = os.path.join(
    tempfile.gettempdir(),
    "librpc_server_exec.exe" if os.name == "nt" else "librpc_server_exec.so",
)
REPO_ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), ".."))


LOCAL_OPENER = urllib.request.build_opener(urllib.request.ProxyHandler({}))


def http_json(path: str, payload=None, method: str | None = None, timeout: float = 10.0):
    url = f"{MASTER_URL}{path}"
    data = None
    headers = {"Accept": "application/json"}
    if payload is not None:
        data = json.dumps(payload).encode("utf-8")
        headers["Content-Type"] = "application/json"
    req = urllib.request.Request(url, data=data, headers=headers, method=method or ("POST" if data else "GET"))
    try:
        with LOCAL_OPENER.open(req, timeout=timeout) as resp:
            return resp.status, json.loads(resp.read().decode("utf-8"))
    except urllib.error.HTTPError as err:
        try:
            body = err.read().decode("utf-8", errors="replace")
        finally:
            err.close()
        try:
            return err.code, json.loads(body)
        except Exception:
            return err.code, {"raw": body}


def find_host_cxx_compiler() -> str | None:
    """Discovers a host C++17 compiler across Linux, macOS, and Windows (MSYS2/MinGW/LLVM/NDK)."""
    env_cxx = os.environ.get("CXX")
    if env_cxx and shutil.which(env_cxx):
        return shutil.which(env_cxx)
    for name in ("g++", "clang++", "c++"):
        found = shutil.which(name)
        if found:
            return found
    if os.name == "nt":
        win_candidates = [
            r"C:\msys64\ucrt64\bin\g++.exe",
            r"C:\msys64\mingw64\bin\g++.exe",
            r"C:\Program Files\LLVM\bin\clang++.exe",
        ]
        sdk_root = os.environ.get("ANDROID_HOME") or os.environ.get("ANDROID_SDK_ROOT") or os.path.join(
            os.environ.get("LOCALAPPDATA", ""), "Android", "Sdk"
        )
        if sdk_root and os.path.isdir(sdk_root):
            win_candidates.extend(
                sorted(
                    glob.glob(
                        os.path.join(
                            sdk_root, "ndk", "*", "toolchains", "llvm", "prebuilt", "windows-x86_64", "bin", "clang++.exe"
                        )
                    ),
                    reverse=True,
                )
            )
        for candidate in win_candidates:
            if os.path.isfile(candidate):
                return candidate
    return None


def ensure_native_binary():
    if os.path.exists(NATIVE_BIN):
        return
    cxx = find_host_cxx_compiler()
    if not cxx:
        raise unittest.SkipTest(
            "No host C++17 compiler (g++/clang++) found on PATH; skipping host C++ binary compilation. "
            "On Windows, install MSYS2 MinGW-w64 (`winget install MSYS2.MSYS2`) or LLVM (`winget install LLVM.LLVM`)."
        )
    if os.name == "nt":
        raise unittest.SkipTest(
            "app/src/main/cpp/rpc_server.cpp uses POSIX sockets (<sys/socket.h>) for Android/Linux NDK targets; "
            "skipping direct Win32 host compilation."
        )
    src = os.path.join(REPO_ROOT, "app", "src", "main", "cpp", "rpc_server.cpp")
    subprocess.run(
        [cxx, "-std=c++17", "-Wall", "-Wextra", "-Werror", src, "-ldl", "-pthread", "-o", NATIVE_BIN],
        check=True,
    )


def build_synthetic_gguf(arch: str = "qwen2", name: str = "Qwen2.5-7B-Instruct", blocks: int = 28) -> bytes:
    parts = [b"GGUF", struct.pack("<I", 3), struct.pack("<Q", 0), struct.pack("<Q", 6)]

    def push_str(s: str):
        b = s.encode("utf-8")
        parts.append(struct.pack("<Q", len(b)))
        parts.append(b)

    push_str("general.architecture")
    parts.append(struct.pack("<I", 8))
    push_str(arch)
    push_str("general.name")
    parts.append(struct.pack("<I", 8))
    push_str(name)
    push_str(f"{arch}.block_count")
    parts.append(struct.pack("<I", 4))
    parts.append(struct.pack("<I", blocks))
    push_str(f"{arch}.context_length")
    parts.append(struct.pack("<I", 4))
    parts.append(struct.pack("<I", 32768))
    push_str("tokenizer.chat_template")
    parts.append(struct.pack("<I", 8))
    push_str("{% for m in messages %}{{ m.content }}{% endfor %}")
    push_str("tokenizer.ggml.tokens")
    parts.append(struct.pack("<IIQ", 9, 8, 3))
    for tok in ("<bos>", "silica", "cluster"):
        push_str(tok)
    return b"".join(parts)


def spawn_android_cpp_worker(port: int, threads: int, safe_cap_mb: int, secret: str, thermal_tier: str = "boost"):
    env = os.environ.copy()
    env["SILICA_CLUSTER_SECRET"] = secret
    env["SILICA_SAFE_CAP_MB"] = str(safe_cap_mb)
    env["SILICA_THERMAL_TIER"] = thermal_tier
    env["SILICA_ARM_NEON_FASTPATH"] = "1"
    proc = subprocess.Popen(
        [NATIVE_BIN, "-H", "127.0.0.1", "-p", str(port), "-t", str(threads), "-s", secret],
        env=env,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
    )
    time.sleep(0.35)
    if proc.poll() is not None:
        out = proc.stdout.read() if proc.stdout else ""
        raise RuntimeError(f"Native C++ Android worker exited early on port {port}: {out}")
    return proc


class AndroidAppEndToEndTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        ensure_native_binary()

    def setUp(self):
        self.procs = []
        self.registered_ids = []
        self.tmp_gguf = None
        # Ensure Master has an active model loaded (Rust clusterd boots with activeModel=None until inspected/activated)
        code, state = http_json("/api/cluster/state")
        if code == 200 and not state.get("activeModel"):
            fd, path = tempfile.mkstemp(prefix="silica-e2e-", suffix=".gguf")
            os.close(fd)
            with open(path, "wb") as f:
                f.write(build_synthetic_gguf())
            self.tmp_gguf = path
            http_json("/api/models/activate", {"model": path, "filePath": path, "path": path})

    def tearDown(self):
        for wid in self.registered_ids:
            try:
                http_json("/api/cluster/nodes/unregister", {"id": wid})
            except Exception:
                pass
        for p in self.procs:
            try:
                p.terminate()
                p.wait(timeout=2)
            except Exception:
                try:
                    p.kill()
                except Exception:
                    pass
            if p.stdout is not None:
                try:
                    p.stdout.close()
                except Exception:
                    pass
        if self.tmp_gguf and os.path.exists(self.tmp_gguf):
            try:
                os.remove(self.tmp_gguf)
            except Exception:
                pass

    def test_1_native_cpp_probe_output_matches_android_parser(self):
        proc = subprocess.run(
            [NATIVE_BIN, "--probe-vulkan-props"],
            capture_output=True,
            text=True,
            check=True,
        )
        out = proc.stdout
        self.assertIn("ggml_vulkan:", out)
        self.assertIn("rpc_backend_gpu_enabled=", out)
        self.assertIn("rpc_backend_zero_fallback_cpu=", out)
        self.assertIn("rpc_backend_device=", out)
        self.assertIn("rpc_backend_cpu_isa=ARMv8.0-A NEON", out)
        self.assertIn("rpc_backend_threads=", out)

    def test_2_android_beacon_registration_v11_bwpr_and_layer_sync(self):
        # 1. Beacon discovery (matches RpcService.probeLoopbackMaster)
        code, beacon = http_json("/api/cluster/beacon")
        self.assertEqual(code, 200)
        self.assertTrue(beacon.get("ok"))
        self.assertIn(beacon.get("protocolVersion"), (9, 10))
        self.assertEqual(beacon.get("masterPort"), 3000)

        # 2. Launch 2 real compiled Android C++ RPC daemons
        p_flagship = spawn_android_cpp_worker(
            port=50071, threads=6, safe_cap_mb=4096, secret="clusterd-default-hmac-key", thermal_tier="boost"
        )
        p_legacy = spawn_android_cpp_worker(
            port=50072, threads=4, safe_cap_mb=2048, secret="clusterd-default-hmac-key", thermal_tier="balanced"
        )
        self.procs.extend([p_flagship, p_legacy])

        # 3. Register Flagship Android worker using exact RpcService.kt JSON fields
        flagship_id = "android-samsung-sm-g990e-e2e001"
        self.registered_ids.append(flagship_id)
        code1, reg1 = http_json(
            "/api/cluster/nodes/register",
            {
                "id": flagship_id,
                "label": "SM-G990E · e2e001",
                "platform": "Android",
                "osType": "android",
                "addr": "127.0.0.1:50071",
                "ip": "127.0.0.1",
                "rpcPort": 50071,
                "ggmlRpcPort": 51071,
                "nativeRpcReady": True,
                "ggmlRpcOpcodeReady": True,
                "totalRamMb": 8192,
                "availableRamMb": 6144,
                "safeCapMb": 4096,
                "bigCores": 6,
                "targetThreads": 6,
                "tempC": 34.5,
                "batteryTempC": 33.0,
                "internalTempC": 34.5,
                "thermalTier": "boost",
                "shedLayers": False,
                "computeTflops": 3.4,
                "memBwGbps": 51.2,
                "storageTotalMb": 128000,
                "storageFreeMb": 64000,
                "cpuUsagePct": 14.0,
                "gpuUsagePct": 0.0,
                "backendType": "ARMv8.2-A NEON + ASIMDDP (CPU Fallback)",
                "activeBackend": "ARMv8.2-A NEON + ASIMDDP",
                "vramTotalMb": 0.0,
                "vramFreeMb": 0.0,
                "linkType": "USB-C Tunnel",
                "vulkanSupported": False,
                "allowHttpRegistration": True,
            },
        )
        self.assertEqual(code1, 200, f"Flagship registration failed: {reg1}")
        self.assertTrue(reg1.get("ok"))
        self.assertTrue(reg1.get("handshakeVerified"))
        self.assertGreater(reg1.get("probeBwMbps", 0), 0)
        self.assertGreater(reg1.get("assignmentEpoch", 0), 0)
        self.assertGreater(reg1.get("assignedLayers", 0), 0)
        self.assertGreaterEqual(reg1.get("layerStart", -1), 0)
        self.assertGreaterEqual(reg1.get("layerEnd", -1), reg1.get("layerStart", 0))
        self.assertGreater(reg1.get("allocatedMb", 0), 0)
        self.assertIsNotNone(reg1.get("recommendedConfig"))

        # 4. Register Legacy Android worker (Redmi Note 7 Pro, Adreno 612 -> ARMv8.0-A NEON CPU)
        legacy_id = "android-xiaomi-redmi-note7pro-e2e002"
        self.registered_ids.append(legacy_id)
        code2, reg2 = http_json(
            "/api/cluster/nodes/register",
            {
                "id": legacy_id,
                "label": "Redmi Note 7 Pro · e2e002",
                "platform": "Android",
                "osType": "android",
                "addr": "127.0.0.1:50072",
                "ip": "127.0.0.1",
                "rpcPort": 50072,
                "ggmlRpcPort": 51072,
                "nativeRpcReady": True,
                "ggmlRpcOpcodeReady": True,
                "totalRamMb": 4096,
                "availableRamMb": 2600,
                "safeCapMb": 2048,
                "bigCores": 4,
                "targetThreads": 4,
                "tempC": 37.0,
                "thermalTier": "balanced",
                "shedLayers": False,
                "computeTflops": 1.4,
                "memBwGbps": 24.0,
                "backendType": "ARMv8.0-A NEON (CPU Fallback)",
                "linkType": "Wi-Fi 5GHz",
                "vulkanSupported": False,
            },
        )
        self.assertEqual(code2, 200, f"Legacy Android registration failed: {reg2}")
        self.assertTrue(reg2.get("handshakeVerified"))
        self.assertGreater(reg2.get("probeBwMbps", 0), 0)
        self.assertIsNotNone(reg2.get("recommendedConfig"))

        # 5. Verify both live native Android nodes appear in /api/cluster/state
        code_s, state = http_json("/api/cluster/state")
        self.assertEqual(code_s, 200)
        nodes_by_id = {n["nodeId"]: n for n in state["plan"]["nodes"]}
        self.assertIn(flagship_id, nodes_by_id)
        self.assertIn(legacy_id, nodes_by_id)
        self.assertTrue(nodes_by_id[flagship_id]["handshakeVerified"])
        self.assertEqual(nodes_by_id[flagship_id]["platform"], "Android")
        self.assertEqual(nodes_by_id[legacy_id]["platform"], "Android")

        # 6. Thermal Escalation (>48C throttle -> >=52C critical shed) on Legacy Android node
        code_hot, reg_hot = http_json(
            "/api/cluster/nodes/register",
            {
                "id": legacy_id,
                "label": "Redmi Note 7 Pro · e2e002",
                "platform": "Android",
                "osType": "android",
                "ip": "127.0.0.1",
                "rpcPort": 50072,
                "ggmlRpcPort": 51072,
                "nativeRpcReady": True,
                "ggmlRpcOpcodeReady": True,
                "totalRamMb": 4096,
                "availableRamMb": 2600,
                "safeCapMb": 2048,
                "bigCores": 4,
                "tempC": 53.5,
                "thermalTier": "shed_layers",
                "shedLayers": True,
                "backendType": "ARMv8.0-A NEON (CPU Fallback)",
                "linkType": "Wi-Fi 5GHz",
                "vulkanSupported": False,
            },
        )
        self.assertEqual(code_hot, 200)
        self.assertEqual(reg_hot.get("assignedLayers"), 0, "Critical >=52C Android node must shed all layers")

        # 7. Clean unregister
        code_unreg, unreg = http_json("/api/cluster/nodes/unregister", {"id": legacy_id})
        self.assertEqual(code_unreg, 200)
        self.assertTrue(unreg.get("removed"))
        self.registered_ids.remove(legacy_id)

    def test_3_wrong_secret_native_cpp_worker_is_rejected(self):
        p_bad = spawn_android_cpp_worker(
            port=50073, threads=4, safe_cap_mb=2048, secret="unauthorized-rogue-secret", thermal_tier="boost"
        )
        self.procs.append(p_bad)
        code, resp = http_json(
            "/api/cluster/nodes/register",
            {
                "id": "android-rogue-e2e003",
                "label": "Rogue Phone",
                "platform": "Android",
                "osType": "android",
                "ip": "127.0.0.1",
                "rpcPort": 50073,
                "totalRamMb": 6144,
                "availableRamMb": 4096,
                "linkType": "Wi-Fi 5GHz",
            },
        )
        self.assertEqual(code, 502, f"Expected HTTP 502 for wrong-secret Android worker, got {code}: {resp}")
        self.assertFalse(resp.get("ok", True))


if __name__ == "__main__":
    unittest.main(verbosity=2)
