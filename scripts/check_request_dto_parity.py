#!/usr/bin/env python3
"""UI <-> backend request payload parity guard for inspect and reload.

`POST /api/models/inspect` and `POST /api/engine/reload` are the two request
bodies the React UI builds itself and sends to *both* backends. silica-core
deserialises them into `InspectRequest` / `ReloadModelRequest`, whose fields are
optional and which ignore unknown keys; the Express bridge types them with
`ModelInspectRequest` / `EngineReloadRequest`. A renamed or dropped key on any
side therefore fails silently — the request still returns 200/400, one backend
just stops honouring that knob (or the UI keeps sending a field nobody reads).

This guard pins the payloads real callers send in
`tests/fixtures/request_dto_payloads.json`, then diffs every key and JSON type
against both consumers:

- `+payload rust:reload.spawnLocalBinary` — sent, but silica-core ignores it.
- `+rust inspect.contextLength` — silica-core accepts it, no caller sends it.
- `+payload typescript:reload.config` — sent, but `EngineReloadRequest` omits it.
- `TYPE rust inspect.path (payload string vs rust number)` — type drift.

Differences fail unless `tests/fixtures/request_dto_parity_allowlist.json`
documents them as deliberate, and every entry needs a real reason: a missing or
`"undocumented"` reason fails the guard, so drift cannot be parked by rerunning
`--update`.

The Android worker's register/heartbeat body is *not* re-checked here: it is
guarded by `check_android_register_parity.py`, which proves it against
`WorkerRegisterRequest` and the register reply from a live `clusterd`.

Run after changing any request DTO:
`python3 scripts/check_request_dto_parity.py [--update]`.
"""

import argparse
import fnmatch
import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(Path(__file__).resolve().parent))

from dto_parity_lib import (  # noqa: E402
    declared_label,
    json_type,
    rust_struct_fields,
    ts_field_types,
    ts_interface_fields,
    type_matches,
)

PAYLOADS_PATH = ROOT / "tests" / "fixtures" / "request_dto_payloads.json"
ALLOWLIST_PATH = ROOT / "tests" / "fixtures" / "request_dto_parity_allowlist.json"
UNDOCUMENTED = "undocumented"
CONSUMERS = ("rust", "typescript")


def load_payloads(path=PAYLOADS_PATH):
    """Load the pinned producer payloads, or fail naming why they are unusable."""
    path = Path(path)
    try:
        raw = json.loads(path.read_text())
    except FileNotFoundError:
        raise RuntimeError(f"missing payload fixture {path}")
    except json.JSONDecodeError as err:
        raise RuntimeError(f"payload fixture {path} is not valid JSON: {err}")
    if not isinstance(raw, dict) or not raw:
        raise RuntimeError(f"{path} must be a JSON object of endpoint -> contract")
    for name, spec in raw.items():
        if not isinstance(spec, dict):
            raise RuntimeError(f"{path} section {name!r} must be an object")
        for key in ("endpoint", "payload", "rust", "typescript"):
            if key not in spec:
                raise RuntimeError(f"{path} section {name!r} is missing {key!r}")
        if not isinstance(spec["endpoint"], str) or not spec["endpoint"].startswith("/"):
            raise RuntimeError(f"{path} section {name!r} endpoint must start with '/'")
        if not isinstance(spec["payload"], dict) or not spec["payload"]:
            raise RuntimeError(f"{path} section {name!r} payload must be a non-empty object")
        for consumer in CONSUMERS:
            decl = spec[consumer]
            if not isinstance(decl, dict) or not {"source", "struct"} <= set(decl):
                raise RuntimeError(
                    f"{path} section {name!r} {consumer} must declare source and struct"
                )
    return raw


def consumer_fields(consumer, spec):
    decl = spec[consumer]
    source = ROOT / decl["source"]
    if consumer == "rust":
        return rust_struct_fields(decl["struct"], source)
    return ts_interface_fields(decl["struct"], source)


def endpoint_findings(name, spec):
    """Keys only one side of the request knows about, plus JSON type mismatches."""
    payload = spec["payload"]
    findings = []
    for consumer in CONSUMERS:
        fields = consumer_fields(consumer, spec)
        owner = {}
        for field, meta in fields.items():
            for accepted in meta["names"]:
                owner[accepted] = field
        reached = set()
        for key, value in sorted(payload.items()):
            if key not in owner:
                findings.append(f"+payload {consumer}:{name}.{key}")
                continue
            field = owner[key]
            reached.add(field)
            actual = json_type(value)
            if actual == "null" and fields[field]["optional"]:
                continue
            if not type_matches(actual, fields[field]["type"]):
                findings.append(
                    f"TYPE {consumer} {name}.{key} "
                    f"(payload {actual} vs {consumer} {declared_label(fields[field]['type'])})"
                )
        for field, meta in fields.items():
            if field not in reached:
                findings.append(f"+{consumer} {name}.{meta['wire']}")
    return sorted(set(findings))


def collect(contracts):
    return {
        name: endpoint_findings(name, spec)
        for name, spec in sorted(contracts.items())
    }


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


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--payloads", type=Path, default=PAYLOADS_PATH,
        help="pinned producer payload fixture",
    )
    parser.add_argument("--update", action="store_true", help="rewrite the allowlist")
    args = parser.parse_args()

    try:
        findings = collect(load_payloads(args.payloads))
    except RuntimeError as err:
        print(f"request DTO parity: {err}", file=sys.stderr)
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
            print("UI <-> backend request DTO drift detected:", file=sys.stderr)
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
        "UI <-> backend request DTOs match "
        f"({total} documented backend-specific differences)"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
