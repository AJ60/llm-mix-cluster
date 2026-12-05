import ast
import http.server
import importlib.util
import json
import os
import pathlib
import sys
import threading
import unittest


REPO_ROOT = pathlib.Path(__file__).resolve().parent.parent

HTTP_MODULES = [
    "scripts/benchmark_local_models.py",
    "scripts/preflight_local_hardware.py",
    "scripts/verify_cluster_environments.py",
    "scripts/verify_two_android_nodes.py",
    "tests/cluster_test_lib.py",
    "tests/test_android_app_e2e.py",
    "tests/qemu/guest_rpc_worker.py",
]

PROXY_ENV_VARS = ("HTTP_PROXY", "http_proxy", "HTTPS_PROXY", "https_proxy")


def _load_module(rel_path: str):
    path = REPO_ROOT / rel_path
    mod_name = "silica_proxy_test_" + rel_path.replace("/", "_").replace(".", "_")
    spec = importlib.util.spec_from_file_location(mod_name, path)
    if spec is None or spec.loader is None:
        raise RuntimeError(f"Could not load spec for {path}")
    module = importlib.util.module_from_spec(spec)
    parent_dir = str(path.parent)
    added_path = False
    if parent_dir not in sys.path:
        sys.path.insert(0, parent_dir)
        added_path = True
    try:
        spec.loader.exec_module(module)
    finally:
        if added_path and parent_dir in sys.path:
            sys.path.remove(parent_dir)
    return module


def _dotted_name(node: ast.AST) -> str:
    if isinstance(node, ast.Name):
        return node.id
    if isinstance(node, ast.Attribute):
        prefix = _dotted_name(node.value)
        return f"{prefix}.{node.attr}" if prefix else node.attr
    return ""


class _OkHealthHandler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):  # noqa: N802
        body = json.dumps({"ok": True}).encode("utf-8")
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, format, *args):  # noqa: A002
        return


class LoopbackProxyBypassTests(unittest.TestCase):
    def test_no_raw_urllib_urlopen_calls_in_scripts_or_tests(self):
        self_path = pathlib.Path(__file__).resolve()
        violations = []

        for root_name in ("scripts", "tests"):
            root = REPO_ROOT / root_name
            for py_file in sorted(root.rglob("*.py")):
                if py_file.resolve() == self_path or "__pycache__" in py_file.parts:
                    continue
                tree = ast.parse(py_file.read_text(encoding="utf-8"), filename=str(py_file))
                direct_urlopen_aliases = set()
                request_aliases = {"urllib.request"}

                for node in ast.walk(tree):
                    if isinstance(node, ast.ImportFrom) and node.module == "urllib.request":
                        for alias in node.names:
                            if alias.name == "urlopen":
                                direct_urlopen_aliases.add(alias.asname or alias.name)
                    elif isinstance(node, ast.ImportFrom) and node.module == "urllib":
                        for alias in node.names:
                            if alias.name == "request":
                                request_aliases.add(alias.asname or alias.name)
                    elif isinstance(node, ast.Import):
                        for alias in node.names:
                            if alias.name == "urllib.request" and alias.asname:
                                request_aliases.add(alias.asname)

                for node in ast.walk(tree):
                    if not isinstance(node, ast.Call):
                        continue
                    callee = _dotted_name(node.func)
                    if callee in direct_urlopen_aliases or any(
                        callee == f"{prefix}.urlopen" for prefix in request_aliases
                    ):
                        rel = py_file.relative_to(REPO_ROOT).as_posix()
                        violations.append(f"{rel}:{node.lineno}: {callee}()")

        self.assertEqual(
            violations,
            [],
            "Found raw urllib.request.urlopen calls that break under host HTTP proxies:\n"
            + "\n".join(violations),
        )

    def test_all_local_openers_bypass_poisoned_proxy_env(self):
        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), _OkHealthHandler)
        port = server.server_address[1]
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()

        saved_env = {key: os.environ.get(key) for key in PROXY_ENV_VARS}
        try:
            for key in PROXY_ENV_VARS:
                os.environ[key] = "http://127.0.0.1:1"

            url = f"http://127.0.0.1:{port}/health"
            for rel_path in HTTP_MODULES:
                with self.subTest(module=rel_path):
                    module = _load_module(rel_path)
                    self.assertTrue(
                        hasattr(module, "LOCAL_OPENER"),
                        f"{rel_path} must define LOCAL_OPENER",
                    )
                    with module.LOCAL_OPENER.open(url, timeout=2) as resp:
                        self.assertEqual(resp.status, 200)
                        payload = json.loads(resp.read().decode("utf-8"))
                        self.assertEqual(payload, {"ok": True})
        finally:
            for key, prev in saved_env.items():
                if prev is None:
                    os.environ.pop(key, None)
                else:
                    os.environ[key] = prev
            server.shutdown()
            server.server_close()
            thread.join(timeout=2)

    def test_benchmark_markdown_report_renders_rpc_fallback_metadata(self):
        bench = _load_module("scripts/benchmark_local_models.py")
        model = {
            "path": "/models/test.gguf",
            "name": "Test-Model",
            "size_mb": 4096.0,
            "arch_mode": "Dense",
            "architecture": "qwen3",
            "params_b": 7.0,
            "layers": 28,
            "native_context": 32768,
            "mmproj": None,
        }
        base_plan = {
            "cli_args": ["-m", "/models/test.gguf", "-c", "4096", "-dev", "Vulkan1", "-ngl", "12"],
            "effective_context": 4096,
            "estimated_tok_per_s": 24.5,
            "tier": "hybrid",
            "coverage_pct": 100.0,
            "estimated_handoff_ms": 0.0,
            "kv_cache_total_mb": 256.0,
            "total_safe_pool_mb": 16000.0,
            "needed_mb": 4500.0,
            "nodes": [
                {
                    "label": "Master",
                    "role": "master",
                    "layer_start": 0,
                    "layer_end": 27,
                    "allocated_layers": 28,
                    "share_pct": 100.0,
                    "kv_cache_mb": 256.0,
                    "rtt_ms": 0.2,
                    "bandwidth_mbps": 10000.0,
                    "pkt_loss_pct": 0.0,
                    "placement_score": 95.0,
                    "handoff_count": 0,
                }
            ],
        }
        report = {
            "generated_at": "2026-12-05T00:00:00Z",
            "environment": {
                "platform": "Windows-11",
                "machine": "AMD64",
                "processor": "Ryzen",
                "cores": 16,
                "ram_total_mb": 32093.0,
                "ram_available_mb": 20000.0,
                "gpu_name": "RTX 3050",
                "vram_total_mb": 4096.0,
                "llama_server": "llama-server.exe",
            },
            "workers": [],
            "models": [model],
            "results": [
                {
                    "model": model,
                    "configs": [
                        {
                            "config": "fallback-cfg",
                            "settings": {"kvCacheQuant": "q8_0"},
                            "actual_cli_args": base_plan["cli_args"],
                            "rpc_fallback_active": True,
                            "rpc_fallback_reason": "RPC0 peer closed",
                            "load_s": 12.3,
                            "tokens_per_s": 18.4,
                            "measured": [{"tok_s": 18.4}],
                            "stream": {"ttft_s": 0.4},
                            "plan": base_plan,
                        },
                        {
                            "config": "normal-cfg",
                            "settings": {"kvCacheQuant": "q8_0"},
                            "actual_cli_args": base_plan["cli_args"],
                            "rpc_fallback_active": False,
                            "rpc_fallback_reason": None,
                            "load_s": 11.1,
                            "tokens_per_s": 21.0,
                            "measured": [{"tok_s": 21.0}],
                            "stream": {"ttft_s": 0.3},
                            "plan": base_plan,
                        },
                    ],
                }
            ],
        }

        rendered = bench.markdown_report(report)
        fallback_section = rendered.split("### fallback-cfg", 1)[1].split("### normal-cfg", 1)[0]
        normal_section = rendered.split("### normal-cfg", 1)[1]

        self.assertIn("- RPC fallback: active (RPC0 peer closed)", fallback_section)
        self.assertNotIn("- RPC fallback:", normal_section)


if __name__ == "__main__":
    unittest.main()
