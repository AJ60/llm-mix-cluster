#!/usr/bin/env python3
"""Capture a NEON-only tok/s baseline on the reference Android phones.

Wraps scripts/benchmark_local_models.py, keeps only the NEON config
(`cpu-q8-4k`, gpuOffloadLayers=0), and writes a compact per-phone baseline to
reports/neon-baseline.json so the later Vulkan spike has a number to beat.

Usage (on a machine with the two phones attached via adb):
    python3 scripts/capture_neon_baseline.py \\
        --model-dir /path/to/models \\
        --serial RZCT810AMVV --serial ab52c291

The phones must already be paired (see docs/NODE_SETUP_GUIDE.md). Run with
--dry-run to print the resolved command without executing it.
"""
import argparse
import json
import pathlib
import shutil
import subprocess
import sys
from datetime import datetime

ROOT = pathlib.Path(__file__).resolve().parent.parent
BENCHMARK = ROOT / "scripts" / "benchmark_local_models.py"
REPORTS = ROOT / "reports"
REFERENCE_SERIALS = ("RZCT810AMVV", "ab52c291")
NEON_CONFIG = "cpu-q8-4k"


def parse_args():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--model-dir", action="append", default=[], required=False)
    p.add_argument("--output-dir", default=str(REPORTS))
    p.add_argument("--serial", action="append", default=[], help="adb serial to include (repeatable)")
    p.add_argument("--dry-run", action="store_true")
    p.add_argument("--limit", type=int, default=1, help="max models to benchmark (default 1)")
    return p.parse_args()


def main():
    args = parse_args()
    out_dir = pathlib.Path(args.output_dir)
    out_dir.mkdir(parents=True, exist_ok=True)

    serials = args.serial or list(REFERENCE_SERIALS)
    if not args.dry_run and not shutil.which("adb"):
        print("adb not found on PATH; install Android platform tools first.", file=sys.stderr)
        return 2

    cmd = [sys.executable, str(BENCHMARK)]
    for md in args.model_dir:
        cmd += ["--model-dir", md]
    cmd += ["--output-dir", str(out_dir), "--limit", str(args.limit)]

    print("Resolved command:")
    print("  " + " ".join(cmd))
    print(f"  serials: {serials}")
    if args.dry_run:
        return 0

    if not args.model_dir:
        print("--model-dir is required (directory containing .gguf files)", file=sys.stderr)
        return 2

    before = {p.name for p in out_dir.glob("local_model_benchmark_*.json")}
    proc = subprocess.run(cmd, cwd=str(ROOT))
    if proc.returncode != 0:
        print(f"benchmark failed (exit {proc.returncode})", file=sys.stderr)
        return proc.returncode

    new_files = sorted(out_dir.glob("local_model_benchmark_*.json"), key=lambda p: p.stat().st_mtime)
    new_files = [p for p in new_files if p.name not in before]
    if not new_files:
        new_files = sorted(out_dir.glob("local_model_benchmark_*.json"), key=lambda p: p.stat().st_mtime)
    if not new_files:
        print("no benchmark JSON produced", file=sys.stderr)
        return 1
    src = new_files[-1]
    report = json.loads(src.read_text(encoding="utf-8"))

    workers_out = []
    for result in report.get("results", []):
        model = result.get("model", {})
        for item in result.get("configs", []):
            if item.get("config") != NEON_CONFIG:
                continue
            if item.get("error"):
                continue
            plan = item.get("plan", {})
            for node in plan.get("nodes", []):
                if str(node.get("osType", "")).lower() != "android":
                    continue
                workers_out.append({
                    "label": node.get("label"),
                    "tok_per_s": item.get("tokens_per_s"),
                    "estimated_tok_per_s": node.get("estimatedTokPerSec"),
                    "allocated_layers": node.get("allocated_layers"),
                    "model": model.get("name") or pathlib.Path(model.get("path", "")).name,
                })

    baseline = {
        "generated_at": datetime.now().astimezone().isoformat(timespec="seconds"),
        "config": NEON_CONFIG,
        "gpu_offload_layers": 0,
        "source_report": str(src.relative_to(ROOT)),
        "workers": workers_out,
        "reference_serials": list(serials),
    }
    dest = out_dir / "neon-baseline.json"
    dest.write_text(json.dumps(baseline, indent=2), encoding="utf-8")
    print(f"\nBaseline written: {dest}")
    for w in workers_out:
        print(f"  {w['label']}: {w['tok_per_s']} tok/s (measured), ~{w['estimated_tok_per_s']} tok/s (planner)")
    if not workers_out:
        print("  (no Android worker entries found in the report)", file=sys.stderr)
    return 0


if __name__ == "__main__":
    sys.exit(main())
