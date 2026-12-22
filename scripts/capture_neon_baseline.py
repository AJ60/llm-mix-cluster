#!/usr/bin/env python3
"""Capture a NEON-only tok/s baseline on the reference Android phones.

Wraps scripts/benchmark_local_models.py, keeps only the NEON config
(`cpu-q8-4k`, gpuOffloadLayers=0), and writes a compact per-phone baseline to
reports/neon-baseline.json so the later Vulkan spike has a number to beat.

Usage (on a machine with Android phones attached via adb):
    python3 scripts/capture_neon_baseline.py \
        --model-dir /path/to/models \
        --serial <ANDROID_SERIAL_1> --serial <ANDROID_SERIAL_2>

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
NEON_CONFIG = "cpu-q8-4k"


def parse_args():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--model", action="append", default=[], help="Explicit GGUF model path (repeatable)")
    p.add_argument("--model-dir", action="append", default=[], required=False)
    p.add_argument("--output-dir", default=str(REPORTS))
    p.add_argument("--serial", action="append", default=[], help="adb serial to include (repeatable)")
    p.add_argument("--base-url", default="", help="Reuse running clusterd master URL")
    p.add_argument("--skip-workers", action="store_true", help="Do not start/stop ADB workers (use running workers)")
    p.add_argument("--config", default=NEON_CONFIG, help="Benchmark config name (default cpu-q8-4k)")
    p.add_argument("--context-length", type=int, default=4096)
    p.add_argument("--short-prompt-tokens", type=int, default=0)
    p.add_argument("--max-gen-tokens", type=int, default=128)
    p.add_argument("--seed", type=int, default=42)
    p.add_argument("--dry-run", action="store_true")
    p.add_argument("--limit", type=int, default=1, help="max models to benchmark (default 1)")
    return p.parse_args()


def main():
    args = parse_args()
    out_dir = pathlib.Path(args.output_dir)
    if not out_dir.is_absolute():
        out_dir = (ROOT / out_dir).resolve()
    out_dir.mkdir(parents=True, exist_ok=True)

    serials = args.serial or []
    if not args.dry_run and not shutil.which("adb"):
        print("adb not found on PATH; install Android platform tools first.", file=sys.stderr)
        return 2

    cmd = [sys.executable, str(BENCHMARK)]
    for m in args.model:
        cmd += ["--model", m]
    for md in args.model_dir:
        cmd += ["--model-dir", md]
    if args.base_url:
        cmd += ["--base-url", args.base_url]
    if args.skip_workers:
        cmd += ["--skip-workers"]
    if args.config:
        cmd += ["--config", args.config]
    cmd += [
        "--output-dir", str(out_dir),
        "--limit", str(args.limit),
        "--context-length", str(args.context_length),
        "--max-gen-tokens", str(args.max_gen_tokens),
        "--seed", str(args.seed),
    ]
    if args.short_prompt_tokens > 0:
        cmd += ["--short-prompt-tokens", str(args.short_prompt_tokens)]

    print("Resolved command:")
    print("  " + " ".join(cmd))
    print(f"  serials: {serials}")
    if args.dry_run:
        return 0

    if not args.model and not args.model_dir:
        print("--model or --model-dir is required (GGUF file or directory)", file=sys.stderr)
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
            if item.get("config") != args.config:
                continue
            if item.get("error"):
                continue
            plan = item.get("plan", {})
            for node in plan.get("nodes", []):
                os_type = str(node.get("osType") or node.get("os_type") or "").lower()
                if os_type != "android":
                    continue
                allocated_layers = int(node.get("allocated_layers") or node.get("allocatedLayers") or 0)
                if allocated_layers <= 0:
                    print(
                        f"Skipping {node.get('label') or node.get('node_id')}: "
                        "allocated_layers == 0 (run measured master CPU, not this phone)",
                        file=sys.stderr,
                    )
                    continue
                workers_out.append({
                    "node_id": node.get("node_id"),
                    "label": node.get("label"),
                    "tok_per_s": item.get("tokens_per_s"),
                    "prompt_per_s": item.get("prompt_per_s"),
                    "estimated_tok_per_s": node.get("estimatedTokPerSec") or node.get("estimated_tok_per_s"),
                    "allocated_layers": allocated_layers,
                    "safe_ram_mb": node.get("safe_ram_mb"),
                    "allocated_mb": node.get("allocated_mb"),
                    "model": model.get("name") or pathlib.Path(model.get("path", "")).name,
                })

    if not workers_out:
        print(
            "ERROR: Refusing to write neon-baseline.json — no Android worker had allocated_layers > 0. "
            "Force a single-phone allocation or run a standalone on-device benchmark.",
            file=sys.stderr,
        )
        return 1

    baseline = {
        "generated_at": datetime.now().astimezone().isoformat(timespec="seconds"),
        "config": args.config,
        "gpu_offload_layers": 0,
        "source_report": str(src.resolve().relative_to(ROOT)) if src.resolve().is_relative_to(ROOT) else str(src),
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
