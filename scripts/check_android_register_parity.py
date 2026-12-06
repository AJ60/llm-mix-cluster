#!/usr/bin/env python3
"""Android worker <-> silica-core register DTO parity guard.

The Android app builds its `POST /api/cluster/nodes/register` payload on the
device, and silica-core deserialises it into `WorkerRegisterRequest`, whose
fields are all optional and which ignores unknown keys. A renamed key on either
side therefore fails silently: the master just falls back to a default and the
worker loses that telemetry. The same applies to the reply, which the worker
reads with `optInt(..., -1)` style defaults.

This guard closes that gap without a device:

1. `app/src/test/.../AndroidRegisterPayloadTest.kt` writes the exact payload the
   worker would send (`app/build/parity/android-register-payload.json`), in a
   flagship and a legacy CPU-only variant, plus the reply keys the worker reads.
2. This script parses `WorkerRegisterRequest` from silica-core, boots a real
   `clusterd`, spawns the Python v11 RPC worker used by the QEMU E2E suite, then
   POSTs both variants with that worker's port and asserts the master accepts
   them (HTTP 200 + verified handshake) and replies with every key the worker
   reads.

Any key sent but never read, accepted but never sent, or read from the reply but
missing fails unless `tests/fixtures/android_register_parity_allowlist.json`
documents it as a deliberate, backend-specific difference. The nested `loadState`
object is diffed against silica-core's `WorkerLoadState` and the reply's
`recommendedConfig` against the keys the master's tuning advisor and register
fallback actually emit, so a renamed inner field cannot hide behind `object`.
Patterns may use `*` globs and every entry needs a real reason: a missing or
`"undocumented"` reason fails the guard, so drift cannot be parked by rerunning
`--update`.

Run `./gradlew :app:testDebugUnitTest` first; regenerate patterns with
`--update` after an intentional contract change, then explain each new finding.
"""

import argparse
import fnmatch
import json
import os
import re
import signal
import subprocess
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
PAYLOAD_PATH = ROOT / "app" / "build" / "parity" / "android-register-payload.json"
ALLOWLIST_PATH = ROOT / "tests" / "fixtures" / "android_register_parity_allowlist.json"
RUST_SOURCE = ROOT / "silica-core" / "src" / "discovery.rs"
PLANNER_SOURCE = ROOT / "silica-core" / "src" / "planner.rs"
TUNING_ADVISOR_SOURCE = ROOT / "silica-core" / "src" / "tuning_advisor.rs"
MAIN_SOURCE = ROOT / "silica-core" / "src" / "main.rs"
WORKER_SCRIPT = ROOT / "tests" / "qemu" / "guest_rpc_worker.py"
UNDOCUMENTED = "undocumented"
PAYLOAD_ARTIFACT = "android-register-payload"

OPENER = urllib.request.build_opener(urllib.request.ProxyHandler({}))

RUST_JSON_TYPES = {
    "String": "string",
    "bool": "boolean",
    "f64": "number",
    "f32": "number",
    "u8": "number",
    "u16": "number",
    "u32": "number",
    "u64": "number",
    "i32": "number",
    "i64": "number",
    "WorkerLoadState": "object",
    "WorkerLoadPhase": "string",
}
ALIAS_RE = re.compile(r'alias\s*=\s*"([^"]+)"')
FIELD_RE = re.compile(r"^\s*pub\s+(\w+)\s*:\s*(.+?),?\s*$")
RENAME_RE = re.compile(r'rename_all\s*=\s*"([^"]+)"')


def json_type(value):
    if isinstance(value, bool):
        return "boolean"
    if isinstance(value, (int, float)):
        return "number"
    if isinstance(value, str):
        return "string"
    if isinstance(value, dict):
        return "object"
    if isinstance(value, list):
        return "array"
    return "null"


def base_type(rust_type):
    stripped = rust_type.strip()
    while stripped.startswith("Option<") and stripped.endswith(">"):
        stripped = stripped[len("Option<"):-1].strip()
    return stripped


def rust_json_type(rust_type):
    base = base_type(rust_type)
    if base not in RUST_JSON_TYPES:
        raise RuntimeError(
            f"unsupported Rust field type {base!r}; add it to RUST_JSON_TYPES, and "
            "diff its keys like loadState if it is a struct"
        )
    return RUST_JSON_TYPES[base]


def wire_name_for(field, rename_all):
    if rename_all in (None, "snake_case"):
        return field
    if rename_all == "camelCase":
        head, *rest = field.split("_")
        return head + "".join(part[:1].upper() + part[1:] for part in rest)
    raise RuntimeError(f"unsupported serde rename_all {rename_all!r} for {field}")


def serde_rename_all(text, struct_start):
    """`rename_all` from the attribute block attached directly above the struct."""
    above = text[:struct_start].rstrip().splitlines()
    attrs = []
    while above and above[-1].lstrip().startswith("#["):
        attrs.append(above.pop())
    for attr in attrs:
        rename = RENAME_RE.search(attr)
        if rename:
            return rename.group(1)
    return None


def rust_struct_fields(struct_name, source):
    """Struct fields -> {accepted serde names, wire name, JSON type, optional}.

    serde accepts the Rust field name and every `alias`, so both spellings are
    part of one field's contract; `rename_all` adds the camelCase wire spelling
    the Android app sends. A field counts as reachable when any spelling is on
    the wire.
    """
    try:
        text = source.read_text()
    except FileNotFoundError:
        raise RuntimeError(f"missing {source}")
    match = re.search(rf"pub struct {struct_name}\s*\{{(.*?)\n\}}", text, re.S)
    if not match:
        raise RuntimeError(f"could not find {struct_name} in {source}")
    rename_all = serde_rename_all(text, match.start())

    fields = {}
    pending_alias = None
    for line in match.group(1).splitlines():
        alias = ALIAS_RE.search(line)
        if alias:
            pending_alias = alias.group(1)
            continue
        field = FIELD_RE.match(line)
        if not field:
            continue
        name, rust_type = field.group(1), field.group(2)
        wire = wire_name_for(name, rename_all)
        meta = {
            "names": {name, wire},
            "wire": wire,
            "type": rust_json_type(rust_type),
            "optional": base_type(rust_type) != rust_type.strip(),
        }
        if pending_alias:
            meta["names"].add(pending_alias)
            meta["wire"] = pending_alias
        fields[name] = meta
        pending_alias = None
    if not fields:
        raise RuntimeError(f"no fields parsed from {struct_name} in {source}")
    return fields


def rust_request_fields():
    return rust_struct_fields("WorkerRegisterRequest", RUST_SOURCE)


def load_state_findings(variants, fields):
    """Diff each variant's nested `loadState` against `WorkerLoadState`."""
    owner = {}
    for field, meta in fields.items():
        for name in meta["names"]:
            owner[name] = field

    findings = set()
    seen = set()
    for variant, payload in sorted(variants.items()):
        state = payload.get("loadState")
        if not isinstance(state, dict):
            findings.add(f"+android loadState ({variant} sends {json_type(state)})")
            continue
        for key, value in sorted(state.items()):
            if key not in owner:
                findings.add(f"+android loadState.{key}")
                continue
            field = owner[key]
            seen.add(field)
            meta = fields[field]
            actual = json_type(value)
            if actual == "null" and meta["optional"]:
                continue
            if actual != meta["type"]:
                findings.add(
                    f"TYPE loadState.{key} (android {actual} vs rust {meta['type']})"
                )
    for field, meta in fields.items():
        if field not in seen:
            findings.add(f"+rust loadState.{meta['wire']}")
    return sorted(findings)


def json_literal_keys(path, anchor=None, hint=None):
    """Top-level keys of the rustfmt-formatted `json!({...})` map near a marker.

    `anchor` is a line the literal follows; `hint` is a line inside it. Both
    producers write one `"key": value,` per line, and the values are Rust
    expressions rather than JSON, so only the key lines are read.
    """
    text = path.read_text()
    marker = anchor or hint
    start = text.find(marker)
    if start < 0:
        raise RuntimeError(f"could not find {marker!r} in {path}")
    literal = text.find("json!({", start) if anchor else text.rfind("json!({", 0, start)
    if literal < 0:
        raise RuntimeError(f"could not find a json! object near {marker!r} in {path}")
    keys = set()
    for line in text[literal:].splitlines()[1:]:
        stripped = line.strip()
        if stripped.startswith("})"):
            break
        key = re.match(r'"(\w+)"\s*:', stripped)
        if key:
            keys.add(key.group(1))
    if not keys:
        raise RuntimeError(f"no keys found in the json! object near {marker!r} in {path}")
    return keys


def rust_reply_config_keys():
    """Keys the master puts in the register reply's `recommendedConfig`.

    Two producers, both `serde_json` literals rather than one struct: the tuning
    advisor's per-node `workerConfigs` map and the fallback object in
    `build_register_worker_payload` for a node the advisor has no config for.
    """
    return json_literal_keys(
        TUNING_ADVISOR_SOURCE, anchor="worker_configs.insert("
    ) | json_literal_keys(
        MAIN_SOURCE, hint='"recommendedThreads": node.big_cores'
    )


def reply_config_findings(reply_reads):
    """Diff the keys the worker reads from `recommendedConfig` against the emit set."""
    emitted = rust_reply_config_keys()
    read = set(reply_reads.get("recommendedConfig") or [])
    findings = {f"+android replyConfig.{key}" for key in read - emitted}
    findings |= {f"+rust replyConfig.{key}" for key in emitted - read}
    return sorted(findings)


def wire_name(meta):
    return meta.get("wire") or ""



def load_contract(path):
    """Load the JVM-written payload artifact, or fail naming why it is unusable."""
    path = Path(path)
    if not path.exists():
        raise RuntimeError(
            f"missing payload artifact {path}\n"
            "  locally: run `./gradlew :app:testDebugUnitTest` to write "
            f"{PAYLOAD_PATH}\n"
            f"  CI: `python-e2e` must download the `{PAYLOAD_ARTIFACT}` artifact "
            f"from `android-verify` into {PAYLOAD_PATH.parent} (step "
            "`Download Android register payload contract`)"
        )
    if not path.is_file():
        raise RuntimeError(f"payload artifact {path} is not a file")
    if path.stat().st_size == 0:
        raise RuntimeError(f"payload artifact {path} is empty")
    try:
        raw = json.loads(path.read_text())
    except json.JSONDecodeError as err:
        raise RuntimeError(f"payload artifact {path} is not valid JSON: {err}")
    if not isinstance(raw, dict):
        raise RuntimeError(f"payload artifact {path} must be a JSON object")
    variants = raw.get("variants") or {}
    reply_reads = raw.get("replyReads") or {}
    if not isinstance(variants, dict) or not variants:
        raise RuntimeError(
            f"{path} has no 'variants' object; was it written by "
            "AndroidRegisterPayloadTest?"
        )
    if not isinstance(reply_reads, dict) or not reply_reads:
        raise RuntimeError(
            f"{path} has no 'replyReads' object; was it written by "
            "AndroidRegisterPayloadTest?"
        )
    for name, payload in variants.items():
        if not isinstance(payload, dict) or not payload:
            raise RuntimeError(f"{path} variant {name!r} is not a non-empty object")
    return variants, reply_reads


def request_findings(variants, rust_fields):
    """Keys only one side knows about, plus JSON type mismatches."""
    sent = {}
    for variant, payload in sorted(variants.items()):
        for key, value in payload.items():
            sent.setdefault(key, (variant, value))

    owner = {}
    for field, meta in rust_fields.items():
        for name in meta["names"]:
            owner[name] = field

    findings = []
    reached = set()
    for key in sorted(sent):
        variant, value = sent[key]
        if key not in owner:
            findings.append(f"+android {key}")
            continue
        field = owner[key]
        reached.add(field)
        android_type = json_type(value)
        rust_type = rust_fields[field]["type"]
        if android_type != rust_type:
            findings.append(
                f"TYPE {key} (android {android_type} vs rust {rust_type})"
            )
    for field in sorted(rust_fields):
        if field not in reached:
            findings.append(f"+rust {wire_name(rust_fields[field])}")
    return findings


def reply_findings(reply, reply_reads):
    findings = []
    for key in reply_reads.get("topLevel", []):
        if key not in reply:
            findings.append(f"+reply {key}")
    config = reply.get("recommendedConfig")
    if not isinstance(config, dict):
        findings.append("TYPE recommendedConfig (worker reads an object)")
        return findings
    for key in reply_reads.get("recommendedConfig", []):
        if key not in config:
            findings.append(f"+replyConfig {key}")
    return findings


def http_json(base_url, path, payload=None, method=None, timeout=10.0):
    data = None
    headers = {"Accept": "application/json"}
    if payload is not None:
        data = json.dumps(payload).encode("utf-8")
        headers["Content-Type"] = "application/json"
    request = urllib.request.Request(
        f"{base_url}{path}", data=data, headers=headers,
        method=method or ("POST" if data else "GET"),
    )
    try:
        with OPENER.open(request, timeout=timeout) as response:
            return response.status, json.loads(response.read().decode("utf-8"))
    except urllib.error.HTTPError as err:
        raw = err.read().decode("utf-8", errors="replace")
        err.close()
        try:
            return err.code, json.loads(raw)
        except json.JSONDecodeError:
            return err.code, {"raw": raw}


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


def start_clusterd(port, secret):
    binary = ROOT / "silica-core" / "target" / "debug" / "clusterd"
    if not binary.exists():
        raise RuntimeError(f"missing {binary}; build it with cargo build first")
    return subprocess.Popen(
        [str(binary), "--port", str(port), "--bind", "127.0.0.1"],
        cwd=ROOT,
        env={
            **os.environ,
            "CLUSTER_SECRET": secret,
            "SILICA_DISABLE_ADB_AUTO_CONNECT": "1",
        },
        stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True,
        start_new_session=True,
    )


def start_worker(port, secret, timeout=15.0):
    """Python v11 RPC responder from the QEMU E2E suite; no master heartbeat."""
    proc = subprocess.Popen(
        [
            sys.executable, "-u", str(WORKER_SCRIPT),
            "--bind", "127.0.0.1", "--ip", "127.0.0.1",
            "--rpc-port", str(port),
            "--id", "android-register-parity-worker",
            "--label", "Parity Worker",
            "--platform", "Android", "--os-type", "android",
            "--link-type", "USB-C Tunnel",
            "--secret", secret,
            "--heartbeat-sec", "0",
            "--total-ram-mb", "8192", "--available-ram-mb", "6144",
            "--big-cores", "6", "--temp-c", "34.5",
        ],
        cwd=ROOT, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
        start_new_session=True,
    )
    deadline = time.time() + timeout
    while time.time() < deadline:
        line = proc.stdout.readline().strip() if proc.stdout else ""
        if line.startswith("READY "):
            return proc
        if proc.poll() is not None:
            err = proc.stderr.read() if proc.stderr else ""
            raise RuntimeError(f"parity worker exited early ({proc.returncode}): {err}")
        if not line:
            time.sleep(0.05)
    stop(proc)
    raise RuntimeError(f"parity worker did not become READY on 127.0.0.1:{port}")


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


def register_variants(base_url, variants, worker_port):
    """POST each Android payload as-is and return {variant: reply}."""
    replies = {}
    for variant, payload in sorted(variants.items()):
        body = dict(payload)
        body["id"] = f"{payload['id']}-{variant.lower()}-parity"
        body["ip"] = "127.0.0.1"
        body["rpcPort"] = worker_port
        body["addr"] = f"127.0.0.1:{worker_port}"
        status, reply = http_json(base_url, "/api/cluster/nodes/register", body)
        if status != 200 or not reply.get("ok"):
            raise RuntimeError(f"{variant} registration rejected: HTTP {status} {reply}")
        if not reply.get("handshakeVerified"):
            raise RuntimeError(f"{variant} registered without a verified v11 handshake")
        if reply.get("nodeId") != body["id"]:
            raise RuntimeError(
                f"{variant} reply nodeId {reply.get('nodeId')!r} != {body['id']!r}"
            )
        replies[variant] = reply
    return replies


def load_allowlist():
    try:
        raw = json.loads(ALLOWLIST_PATH.read_text())
    except FileNotFoundError:
        return {}
    if not isinstance(raw, dict):
        raise RuntimeError(f"{ALLOWLIST_PATH} must be a JSON object")
    allow = {}
    for section, entries in raw.items():
        if isinstance(entries, dict):
            allow[section] = dict(entries)
        else:
            allow[section] = {entry: UNDOCUMENTED for entry in entries}
    return allow


def matching_reason(allowed, section, finding):
    for pattern, reason in allowed.get(section, {}).items():
        if pattern == finding or fnmatch.fnmatchcase(finding, pattern):
            return reason
    return None


def collect(port, secret, worker_port, variants, reply_reads):
    rust = start_clusterd(port, secret)
    worker = None
    try:
        base_url = f"http://127.0.0.1:{port}"
        wait_health(base_url, rust)
        worker = start_worker(worker_port, secret)
        replies = register_variants(base_url, variants, worker_port)
    finally:
        stop(worker)
        stop(rust)

    register = request_findings(variants, rust_request_fields())
    register += load_state_findings(
        variants, rust_struct_fields("WorkerLoadState", PLANNER_SOURCE)
    )
    findings = {"register": sorted(set(register))}
    reply = reply_config_findings(reply_reads)
    for variant, body in sorted(replies.items()):
        reply.extend(reply_findings(body, reply_reads))
    findings["reply"] = sorted(set(reply))
    return findings


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--port", type=int, default=3213, help="clusterd port for the guard")
    parser.add_argument("--worker-port", type=int, default=51055)
    parser.add_argument(
        "--payload", type=Path, default=PAYLOAD_PATH,
        help=f"JVM-written payload artifact (CI: the '{PAYLOAD_ARTIFACT}' artifact)",
    )
    parser.add_argument("--update", action="store_true", help="rewrite the allowlist")
    args = parser.parse_args()

    try:
        variants, reply_reads = load_contract(args.payload)
        secret = os.environ.get("CLUSTER_SECRET", "clusterd-default-hmac-key")
        findings = collect(args.port, secret, args.worker_port, variants, reply_reads)
    except RuntimeError as err:
        print(f"android register parity: {err}", file=sys.stderr)
        return 1

    if args.update:
        previous = load_allowlist()
        updated = {}
        undocumented = []
        for section, entries in sorted(findings.items()):
            documented = {}
            remaining = list(entries)
            for pattern, reason in previous.get(section, {}).items():
                if any(fnmatch.fnmatchcase(entry, pattern) for entry in remaining):
                    documented[pattern] = reason
                    remaining = [
                        entry for entry in remaining
                        if not fnmatch.fnmatchcase(entry, pattern)
                    ]
            for entry in remaining:
                documented[entry] = UNDOCUMENTED
                undocumented.append(f"{section}: {entry}")
            updated[section] = documented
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
    total = 0
    for section, entries in sorted(findings.items()):
        for entry in entries:
            total += 1
            reason = matching_reason(allowed, section, entry)
            if reason is None:
                unexpected.setdefault(section, []).append(entry)
            elif not reason.strip() or reason.strip().lower() == UNDOCUMENTED:
                undocumented.setdefault(section, []).append(entry)

    if unexpected or undocumented:
        if unexpected:
            print("Android <-> silica-core register DTO drift detected:", file=sys.stderr)
            for section, entries in unexpected.items():
                print(f"\n[{section}]", file=sys.stderr)
                for entry in entries:
                    print(f"  {entry}", file=sys.stderr)
        if undocumented:
            print("\nAllowlisted differences without a documented reason:", file=sys.stderr)
            for section, entries in undocumented.items():
                for entry in entries:
                    print(f"  [{section}] {entry}", file=sys.stderr)
        print(
            "\nFix the drift, or run with --update and document each new exception.",
            file=sys.stderr,
        )
        return 1

    print(
        "Android <-> silica-core register DTOs match "
        f"({total} documented backend-specific differences)"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
