#!/usr/bin/env python3
"""Direct Rust clusterd <-> Express bridge DTO shape parity guard.

Boots both backends, activates the same synthetic GGUF on each, then compares
the recursive JSON shapes of the endpoints the UI consumes. Any field that
exists on only one backend (or has a different JSON type) fails unless
tests/fixtures/dto_parity_allowlist.json documents it as a deliberate,
backend-specific capability difference.

`/api/models/inspect` and `/api/engine/reload` are included so the request
bodies the UI sends are answered with the same reply shape by both backends
(the bodies themselves are pinned against the Rust structs and TypeScript
interfaces by `check_request_dto_parity.py`).

The allowlist maps endpoint -> {finding pattern: reason}. Patterns may use `*`
glob wildcards (e.g. "+bridge /processes/*"). Every entry needs a real reason:
a missing or "undocumented" reason fails the guard, so drift cannot be hidden
just by rerunning --update.

Regenerate patterns with --update after an intentional DTO change; existing
reasons are preserved and new findings are parked as "undocumented" until a
human explains them.
"""

import argparse
import fnmatch
import json
import os
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tests"))

from cluster_test_lib import build_synthetic_gguf_v3, http_json  # noqa: E402

ALLOWLIST_PATH = ROOT / "tests" / "fixtures" / "dto_parity_allowlist.json"
UNDOCUMENTED = "undocumented"

# (method, path, payload) pairs compared across both backends.
ENDPOINTS = [
    ("GET", "/health", None),
    ("GET", "/api/cluster/state", None),
    ("GET", "/api/cluster/simulate", None),
    ("GET", "/api/cluster/network-audit", None),
    ("GET", "/api/cluster/vm-lab/status", None),
    ("POST", "/api/models/activate", {"model": "/nonexistent/parity-probe.gguf"}),
]


def shape(value):
    """Recursive type/shape signature: dict keys, merged list element keys."""
    if isinstance(value, dict):
        return {k: shape(v) for k, v in value.items()}
    if isinstance(value, list):
        merged = {}
        for item in value:
            if isinstance(item, dict):
                for key, sub in shape(item).items():
                    merged.setdefault(key, sub)
        return merged
    return type(value).__name__


def json_type(value):
    """JSON only has one number type; Python distinguishes int and float."""
    if isinstance(value, bool):
        return "bool"
    if isinstance(value, (int, float)):
        return "number"
    return type(value).__name__


def diff_shapes(rust, bridge, path=""):
    """Return sorted '+rust <path>' / '+bridge <path>' / 'TYPE <path>' entries.

    Operates on the raw payloads (not pre-shaped signatures) so value-type
    mismatches such as `null` vs `""` are reported instead of collapsing into
    two identical signature strings.
    """
    out = []
    if isinstance(rust, dict) and isinstance(bridge, dict):
        for key in sorted(set(rust) | set(bridge)):
            child = f"{path}/{key}"
            if key not in rust:
                out.append(f"+bridge {child}")
            elif key not in bridge:
                out.append(f"+rust {child}")
            else:
                out.extend(diff_shapes(rust[key], bridge[key], child))
    elif isinstance(rust, list) and isinstance(bridge, list):
        out.extend(diff_shapes(shape(rust), shape(bridge), f"{path}[]"))
    elif json_type(rust) != json_type(bridge):
        out.append(f"TYPE {path} ({json_type(rust)} vs {json_type(bridge)})")
    return out


def wait_health(base_url, proc, timeout=60.0):
    deadline = time.time() + timeout
    while time.time() < deadline:
        if proc.poll() is not None:
            raise RuntimeError(f"backend exited early with {proc.returncode}")
        try:
            status, _ = http_json(base_url, "/health", timeout=2.0)
            if status == 200:
                return
        except Exception:
            pass
        time.sleep(0.25)
    raise RuntimeError(f"{base_url}/health did not become ready")


def start_backends(rust_port, bridge_port):
    secret = os.environ.get("CLUSTER_SECRET", "clusterd-default-hmac-key")
    common = {
        **os.environ,
        "CLUSTER_SECRET": secret,
        "SILICA_DISABLE_ADB_AUTO_CONNECT": "1",
    }
    clusterd = ROOT / "silica-core" / "target" / "debug" / "clusterd"
    if not clusterd.exists():
        raise RuntimeError(f"missing {clusterd}; build it with cargo build first")

    rust = subprocess.Popen(
        [str(clusterd), "--port", str(rust_port), "--bind", "127.0.0.1"],
        cwd=ROOT, env=common, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE,
        text=True, start_new_session=True,
    )
    tsx = ROOT / "node_modules" / ".bin" / "tsx"
    bridge_cmd = [str(tsx), "server.ts"] if tsx.exists() else ["npx", "tsx", "server.ts"]
    bridge = subprocess.Popen(
        bridge_cmd,
        cwd=ROOT,
        env={**common, "PORT": str(bridge_port), "NODE_ENV": "production"},
        stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True,
        start_new_session=True,
    )
    return rust, bridge


def stop(proc):
    if proc is None or proc.poll() is not None:
        return
    try:
        os.killpg(os.getpgid(proc.pid), signal.SIGTERM)
    except Exception:
        proc.terminate()
    try:
        proc.wait(timeout=5)
    except subprocess.TimeoutExpired:
        try:
            os.killpg(os.getpgid(proc.pid), signal.SIGKILL)
        except Exception:
            proc.kill()


def collect(rust_url, bridge_url, gguf_path):
    for base in (rust_url, bridge_url):
        status, body = http_json(base, "/api/models/activate", {"model": str(gguf_path)}, method="POST")
        if status != 200 or not body.get("ok", True):
            raise RuntimeError(f"activation failed on {base}: HTTP {status} {body}")

    # Payloads that need the synthetic GGUF: inspect must succeed identically on
    # both backends, and a missing model makes reload deterministically fail on
    # both without spawning an engine.
    endpoints = ENDPOINTS + [
        ("POST", "/api/models/inspect", {"path": str(gguf_path)}),
        (
            "POST",
            "/api/engine/reload?wait=true",
            {"modelPath": "/nonexistent/parity-probe.gguf"},
        ),
    ]

    results = {}
    for method, path, payload in endpoints:
        rust_status, rust_body = http_json(rust_url, path, payload, method=method)
        bridge_status, bridge_body = http_json(bridge_url, path, payload, method=method)
        if rust_status != bridge_status:
            results[path] = [f"STATUS {rust_status} vs {bridge_status}"]
        else:
            findings = diff_shapes(rust_body, bridge_body)
            if findings:
                results[path] = findings
    return results


def load_allowlist():
    try:
        raw = json.loads(ALLOWLIST_PATH.read_text())
    except FileNotFoundError:
        return {}
    if not isinstance(raw, dict):
        raise RuntimeError(f"{ALLOWLIST_PATH} must be a JSON object of endpoint -> patterns")
    allow = {}
    for endpoint, entries in raw.items():
        if isinstance(entries, dict):
            allow[endpoint] = dict(entries)
        else:  # legacy list format
            allow[endpoint] = {entry: UNDOCUMENTED for entry in entries}
    return allow


def matching_reason(allowed, endpoint, finding):
    for pattern, reason in allowed.get(endpoint, {}).items():
        if pattern == finding or fnmatch.fnmatchcase(finding, pattern):
            return reason
    return None


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--rust-port", type=int, default=3211)
    parser.add_argument("--bridge-port", type=int, default=3212)
    parser.add_argument("--update", action="store_true", help="rewrite the allowlist from current shapes")
    args = parser.parse_args()

    gguf = Path(tempfile.gettempdir()) / f"silica-dto-parity-{os.getpid()}.gguf"
    gguf.write_bytes(build_synthetic_gguf_v3("qwen2", "dto-parity", 28, 8192))
    rust = bridge = None
    try:
        rust, bridge = start_backends(args.rust_port, args.bridge_port)
        wait_health(f"http://127.0.0.1:{args.rust_port}", rust)
        wait_health(f"http://127.0.0.1:{args.bridge_port}", bridge)
        findings = collect(
            f"http://127.0.0.1:{args.rust_port}",
            f"http://127.0.0.1:{args.bridge_port}",
            gguf,
        )
    finally:
        stop(rust)
        stop(bridge)
        gguf.unlink(missing_ok=True)

    if args.update:
        previous = load_allowlist()
        updated = {}
        undocumented = []
        for endpoint, entries in sorted(findings.items()):
            documented = {}
            # Keep existing patterns (including globs) that still describe a
            # current finding, so rerunning --update does not expand them into
            # one entry per occurrence.
            remaining = list(entries)
            for pattern, reason in previous.get(endpoint, {}).items():
                if any(fnmatch.fnmatchcase(entry, pattern) for entry in remaining):
                    documented[pattern] = reason
                    remaining = [
                        entry for entry in remaining
                        if not fnmatch.fnmatchcase(entry, pattern)
                    ]
            for entry in remaining:
                documented[entry] = UNDOCUMENTED
                undocumented.append(f"{endpoint}: {entry}")
            updated[endpoint] = documented
        ALLOWLIST_PATH.parent.mkdir(parents=True, exist_ok=True)
        ALLOWLIST_PATH.write_text(json.dumps(updated, indent=2, sort_keys=True) + "\n")
        total = sum(len(v) for v in updated.values())
        print(f"Wrote {ALLOWLIST_PATH} ({total} backend-specific differences)")
        if undocumented:
            print(
                f"{len(undocumented)} finding(s) need a documented reason:",
                file=sys.stderr,
            )
            for line in undocumented:
                print(f"  {line}", file=sys.stderr)
            return 1
        return 0

    allowed = load_allowlist()

    unexpected = {}
    undocumented = {}
    for path, entries in findings.items():
        for entry in entries:
            reason = matching_reason(allowed, path, entry)
            if reason is None:
                unexpected.setdefault(path, []).append(entry)
            elif not reason.strip() or reason.strip().lower() == UNDOCUMENTED:
                undocumented.setdefault(path, []).append(entry)

    if unexpected or undocumented:
        if unexpected:
            print("Rust <-> Express DTO drift detected:", file=sys.stderr)
            for path, entries in unexpected.items():
                print(f"\n{path}", file=sys.stderr)
                for entry in entries:
                    print(f"  {entry}", file=sys.stderr)
        if undocumented:
            print("\nAllowlisted differences without a documented reason:", file=sys.stderr)
            for path, entries in undocumented.items():
                for entry in entries:
                    print(f"  {path}: {entry}", file=sys.stderr)
        print(
            "\nFix the drift, or run with --update and document each new exception.",
            file=sys.stderr,
        )
        return 1

    total = sum(len(v) for v in findings.values())
    print(f"Rust <-> Express DTO shapes match ({total} documented backend-specific differences)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
