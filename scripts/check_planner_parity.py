#!/usr/bin/env python3
"""Cross-language parity guard for the Android safe-RAM-cap policy.

The Android physical-RAM spawn gate is implemented three times and every
implementation must stay in lockstep, or the Master planner and the phone
disagree about how much tensor RAM a worker may host (LMK kills mid-load,
or shards silently rejected by `/worker/prepare`):

- Rust:   `silica-core/src/memory_policy.rs`  :: `android_safe_ram_cap_mb`
          (planner caps, standalone worker spawn gate)
- Kotlin: `app/.../service/DynamicLoadBalancer.kt` :: `androidSpawnSafeCapMb`
          (Android `SILICA_SAFE_CAP_MB` spawn gate)
- TS:     `src/domain/starClusterPlanner.ts` :: `computeAndroidSafeCap`
          (legacy Web planner preview)

Behavioural parity is already pinned per language by
`tests/fixtures/android_safe_cap_vectors.json` (each suite asserts against the
shared vectors). What the vectors do NOT catch is drift in constants the
vectors never exercise — e.g. `SAFE_RAM_PERCENT_DEFAULT` (vectors always pass
an explicit percent) — or formula reshapes that happen to agree on the pinned
inputs.

This guard therefore does NOT reimplement the formula (a fourth implementation
would itself drift). It checks, via source extraction:

1. Shared constants are identical across all three languages:
   percent bounds (25/50), default percent (45), the 768 MB minimum-available
   cutoff, the 512 MB post-load headroom floor, the 256 MB reserve cap, the
   15% availability reserve, and the 80% availability factor.
2. The formula *shape* survives: each implementation still computes the
   min-of-three-caps structure (pct-of-total, 80%-avail-minus-reserve,
   avail-minus-floor).
3. The parity fixture is wired into all three test suites.
4. The fixture itself satisfies the documented invariants (non-empty, complete
   fields, >=512 MB post-load headroom whenever cap > 0, hard <=50% ceiling).

Run after touching any safe-cap implementation or the vectors:
`python3 scripts/check_planner_parity.py`.
"""

import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]

RUST_SRC = ROOT / "crates" / "silica-policy" / "src" / "lib.rs"
KOTLIN_SRC = (
    ROOT / "app" / "src" / "main" / "java" / "com" / "example" / "service"
    / "DynamicLoadBalancer.kt"
)
TS_SRC = ROOT / "src" / "domain" / "starClusterPlanner.ts"

RUST_TEST = ROOT / "silica-core" / "src" / "memory_policy.rs"  # vectors pinned via include_str!
TS_TEST = ROOT / "src" / "domain" / "__tests__" / "starClusterPlanner.test.ts"
KOTLIN_TEST = (
    ROOT / "app" / "src" / "test" / "java" / "com" / "example" / "service"
    / "RpcServiceWorkerTest.kt"
)
VECTORS = ROOT / "tests" / "fixtures" / "android_safe_cap_vectors.json"

# Documented policy constants (memory_policy.rs header + DynamicLoadBalancer docs).
EXPECTED = {
    "percent_min": 25,
    "percent_max": 50,
    "percent_default": 45,
    "min_available_mb": 768,
    "headroom_floor_mb": 512,
    "reserve_cap_mb": 256,
    "reserve_pct": 15,      # percent form; Rust/TS use the 0.15 fraction
    "availability_pct": 80,  # percent form; Rust/TS use the 0.80 fraction
}


def fail(errors, msg):
    errors.append(msg)


def extract(text, pattern, label, errors):
    match = re.search(pattern, text)
    if not match:
        fail(errors, f"{label}: pattern not found — implementation was reshaped: {pattern}")
        return None
    return match


def num(value):
    """Normalise '768', '768.0', '0.15' -> float for comparison."""
    return float(value)


def check_constants(errors):
    rust = RUST_SRC.read_text(encoding="utf-8")
    kotlin = KOTLIN_SRC.read_text(encoding="utf-8")
    ts = TS_SRC.read_text(encoding="utf-8")

    found = {}

    # ---- Rust ----
    for key, pattern in [
        ("percent_min", r"SAFE_RAM_PERCENT_MIN:\s*u32\s*=\s*([\d.]+)"),
        ("percent_max", r"SAFE_RAM_PERCENT_MAX:\s*u32\s*=\s*([\d.]+)"),
        ("percent_default", r"SAFE_RAM_PERCENT_DEFAULT:\s*u32\s*=\s*([\d.]+)"),
        ("min_available_mb", r"ANDROID_MIN_ALLOC_AVAILABLE_MB:\s*f64\s*=\s*([\d.]+)"),
        ("headroom_floor_mb", r"ANDROID_HARD_OS_RESERVE_MB:\s*f64\s*=\s*([\d.]+)"),
        ("reserve_cap_mb", r"([\d.]+)_f64\.min\(available_ram_mb \* ([\d.]+)\)"),
    ]:
        m = extract(rust, pattern, f"rust:{key}", errors)
        if m is None:
            continue
        if key == "reserve_cap_mb":
            found.setdefault("rust", {})["reserve_cap_mb"] = num(m.group(1))
            found["rust"]["reserve_pct"] = num(m.group(2)) * 100.0
        else:
            found.setdefault("rust", {})[key] = num(m.group(1))
    m = extract(rust, r"available_ram_mb \* ([\d.]+) - reserve", "rust:availability_pct", errors)
    if m:
        found["rust"]["availability_pct"] = num(m.group(1)) * 100.0

    # ---- Kotlin ----
    for key, pattern in [
        ("percent_min", r"SAFE_RAM_PERCENT_MIN\s*=\s*(\d+)"),
        ("percent_max", r"SAFE_RAM_PERCENT_MAX\s*=\s*(\d+)"),
        ("percent_default", r"SAFE_RAM_PERCENT_DEFAULT\s*=\s*(\d+)"),
        ("min_available_mb", r"availableRamMb\s*<=\s*(\d+)L"),
        ("headroom_floor_mb", r"availableRamMb\s*-\s*(\d+)L"),
        ("reserve_cap_mb", r"min\((\d+)L, \(availableRamMb \* (\d+)L\) / 100L\)"),
    ]:
        m = extract(kotlin, pattern, f"kotlin:{key}", errors)
        if m is None:
            continue
        if key == "reserve_cap_mb":
            found.setdefault("kotlin", {})["reserve_cap_mb"] = num(m.group(1))
            found["kotlin"]["reserve_pct"] = num(m.group(2))
        else:
            found.setdefault("kotlin", {})[key] = num(m.group(1))
    m = extract(kotlin, r"\(availableRamMb \* (\d+)L\) / 100L - reserve", "kotlin:availability_pct", errors)
    if m:
        found["kotlin"]["availability_pct"] = num(m.group(1))

    # ---- TypeScript ----
    for key, pattern in [
        ("percent_default", r"capPct\s*=\s*(\d+)"),
        ("headroom_floor_mb", r"reserveMb\s*=\s*(\d+)"),
        ("min_available_mb", r"availMb\s*<=\s*(\d+)"),
    ]:
        m = extract(ts, pattern, f"ts:{key}", errors)
        if m:
            found.setdefault("ts", {})[key] = num(m.group(1))
    m = extract(ts, r"Math\.min\((\d+), Math\.max\((\d+), capPct\)\)", "ts:percent bounds", errors)
    if m:
        found.setdefault("ts", {})["percent_max"] = num(m.group(1))
        found["ts"]["percent_min"] = num(m.group(2))
    m = extract(ts, r"Math\.min\((\d+), Math\.floor\(availMb \* ([\d.]+)\)\)", "ts:reserve", errors)
    if m:
        found["ts"]["reserve_cap_mb"] = num(m.group(1))
        found["ts"]["reserve_pct"] = num(m.group(2)) * 100.0
    m = extract(ts, r"Math\.floor\(availMb \* ([\d.]+)\) - reserve", "ts:availability_pct", errors)
    if m:
        found["ts"]["availability_pct"] = num(m.group(1)) * 100.0

    # ---- Cross-language equality ----
    for lang in ("rust", "kotlin", "ts"):
        if lang not in found:
            fail(errors, f"{lang}: no constants could be extracted — source layout changed")
            continue
        for key, expected in EXPECTED.items():
            if key not in found[lang]:
                continue  # already reported by the extraction step
            got = found[lang][key]
            if abs(got - expected) > 1e-9:
                fail(
                    errors,
                    f"{lang}.{key} = {got:g} but documented policy says {expected:g} "
                    f"(memory_policy.rs header / DynamicLoadBalancer docs)",
                )
            for other in ("rust", "kotlin", "ts"):
                if other == lang or other not in found or key not in found[other]:
                    continue
                if abs(found[other][key] - got) > 1e-9:
                    fail(
                        errors,
                        f"cross-language drift: {lang}.{key}={got:g} vs {other}.{key}={found[other][key]:g}",
                    )
    return found


def check_formula_shape(errors):
    rust = RUST_SRC.read_text(encoding="utf-8")
    kotlin = KOTLIN_SRC.read_text(encoding="utf-8")
    ts = TS_SRC.read_text(encoding="utf-8")

    if "avail_80.min(avail_floor).min(total_cap)" not in rust:
        fail(errors, "rust: min-of-three-caps shape missing from android_safe_ram_cap_mb")
    if "minOf(totalCap, avail80, availFloor)" not in kotlin:
        fail(errors, "kotlin: min-of-three-caps shape missing from androidSpawnSafeCapMb")
    if "Math.min(pctCap, availGuard, headroomCap)" not in ts:
        fail(errors, "ts: min-of-three-caps shape missing from computeAndroidSafeCap")


def check_fixture_wiring(errors):
    for label, path, needle in [
        ("rust", RUST_TEST, "android_safe_cap_vectors.json"),
        ("kotlin", KOTLIN_TEST, "android_safe_cap_vectors.json"),
        ("ts", TS_TEST, "android_safe_cap_vectors.json"),
    ]:
        if not path.is_file():
            fail(errors, f"{label}: test file missing: {path}")
            continue
        if needle not in path.read_text(encoding="utf-8"):
            fail(errors, f"{label}: test suite no longer references the parity vectors ({needle})")


def check_vectors(errors):
    if not VECTORS.is_file():
        fail(errors, f"parity vectors missing: {VECTORS}")
        return
    vectors = json.loads(VECTORS.read_text(encoding="utf-8"))
    if not isinstance(vectors, list) or not vectors:
        fail(errors, "parity vectors must be a non-empty JSON array")
        return
    required = {"name", "totalRamMb", "availableRamMb", "safeRamPercent", "expectedCapMb"}
    for i, v in enumerate(vectors):
        missing = required - set(v)
        if missing:
            fail(errors, f"vector #{i} missing fields: {sorted(missing)}")
            continue
        cap = float(v["expectedCapMb"])
        avail = float(v["availableRamMb"])
        total = float(v["totalRamMb"])
        if cap > 0:
            headroom = avail - cap
            if headroom < 512.0 - 1e-6:
                fail(
                    errors,
                    f"vector '{v['name']}' leaves only {headroom:.0f} MB post-load "
                    f"(< 512 MB reserve; risks the 400 MB shed loop)",
                )
        if cap > total * 0.50 + 1e-6:
            fail(errors, f"vector '{v['name']}' exceeds the hard 50% physical-RAM ceiling")


def main():
    errors = []
    check_constants(errors)
    check_formula_shape(errors)
    check_fixture_wiring(errors)
    check_vectors(errors)

    if errors:
        print("Planner safe-cap parity DRIFT detected:", file=sys.stderr)
        for e in errors:
            print(f"  - {e}", file=sys.stderr)
        return 1
    print(
        "Android safe-RAM-cap policy parity OK "
        f"(rust/kotlin/ts constants, formula shape, fixture wiring, {len(json.loads(VECTORS.read_text(encoding='utf-8')))} vectors)"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())