#!/usr/bin/env python3
"""Reproducible Stage 3/5 benchmark driver.

The original ad-hoc `bench_harness.py` was never checked in, so the Stage 5
artifacts could not be regenerated. This driver reuses the load/chat/telemetry
plumbing in ``benchmark_local_models.py`` and pins the topology and flags that
Stage 5 is supposed to compare:

  T1  Master only
  T2  Master + primary phone (USB)
  T3  Master + primary + secondary phone (USB)

Usage:
  python scripts/bench_stages.py --stage 5
  python scripts/bench_stages.py --summarize reports/three-node-scaling.json

Stage 5 is intentionally long (loads a 27B and a 14.4 GB MoE several times).
Use ``--dry-run`` to print the exact matrix first.
"""

import argparse
import json
import pathlib
import sys
import time
from datetime import datetime

ROOT = pathlib.Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "scripts"))

import benchmark_local_models as bench  # noqa: E402

DEFAULT_BONSAI = "Ternary-Bonsai-2.5-27B-Q2_0-mtp.gguf"
DEFAULT_INKLING = "Inkling-2-Mini-Uncensored-AD-IQ4_XS.gguf"


def find_model(model_dir, filename):
    path = pathlib.Path(model_dir) / filename
    if not path.exists():
        raise SystemExit(f"model not found: {path}")
    return path


def bonsai_config(name, manual_tensor_split=None):
    config = {
        "name": name,
        "contextLength": 4096,
        "kvCacheQuant": "q8_0",
        "gpuOffloadLayers": None,
        "ubatchSize": 256,
        "reasoningMode": "off",
    }
    if manual_tensor_split:
        config["manualTensorSplit"] = manual_tensor_split
    return config


def inkling_config(name, manual_tensor_split=None):
    config = {
        "name": name,
        "contextLength": 4096,
        "kvCacheQuant": "q8_0",
        "gpuOffloadLayers": None,
        "ubatchSize": 16,
        "moeCpuOffload": True,
        "noKvOffload": True,
        "reasoningMode": "auto",
    }
    if manual_tensor_split:
        config["manualTensorSplit"] = manual_tensor_split
    return config


def build_stage5_matrix():
    """Pure description of the Stage 5 matrix (also used by --dry-run/tests)."""
    return {
        "T1": {
            "label": "Master only",
            "runs": [
                ("bonsai", "bonsai", bonsai_config("t1-bonsai-auto"), 36),
            ],
        },
        "T2": {
            "label": "Master + primary (USB)",
            "runs": [
                ("bonsai", "bonsai", bonsai_config("t2-bonsai-auto"), 36),
                (
                    "inkling_moe",
                    "inkling",
                    inkling_config("t2-inkling-auto", "82,18"),
                    128,
                ),
            ],
        },
        "T3": {
            "label": "Master + primary + secondary (USB)",
            "runs": [
                ("bonsai_auto", "bonsai", bonsai_config("t3-bonsai-auto"), 36),
                (
                    "bonsai_forced_3node",
                    "bonsai",
                    bonsai_config("t3-bonsai-capacity-3node", "70,22,8"),
                    36,
                ),
                (
                    "inkling_forced_3node",
                    "inkling",
                    inkling_config("t3-inkling-capacity-3node", "88,6,6"),
                    128,
                ),
            ],
        },
    }


def run_one(model_path, config, max_gen_tokens, warm_reload):
    print(
        f"  {config['name']} (agentic 512/2048, warm_reload={warm_reload})...",
        flush=True,
    )
    result = bench.benchmark_config(
        model_path,
        config,
        agentic_long_context=True,
        agentic_targets=[512, 2048],
        seed=42,
        max_gen_tokens=max_gen_tokens,
        warm_reload=warm_reload,
        chat_timeout=900,
    )
    return result


def summarize_report(path):
    data = json.loads(pathlib.Path(path).read_text(encoding="utf-8"))
    lines = [
        "# Stage 5 — Multi-node scaling summary",
        "",
        f"Source: `{path}`",
        f"Generated: {data.get('generated_at', 'unknown')}",
        "",
    ]
    if data.get("note"):
        lines += [data["note"], ""]

    models = data.get("models") or {}
    t1 = data.get("T1_bonsai_summary")
    if t1:
        t1_model = t1.get("model_name") or models.get("bonsai") or "bonsai"
        lines += [
            f"## T1 - Master only ({t1_model})",
            "",
            "| Load (s) | Prompt tok/s | Decode tok/s |",
            "| ---: | ---: | ---: |",
            f"| {t1.get('load_s')} | {t1.get('prompt_per_s')} | {t1.get('tokens_per_s')} |",
            "",
        ]

    for topology in data.get("topologies", []):
        lines += [f"## {topology.get('id')} — {topology.get('label')}", ""]
        lines += [
            "| Run | Decode tok/s | Prompt tok/s | Load (s) | Warm load (s) | Layers M/P/S | Fallback | Long-context failures |",
            "| --- | ---: | ---: | ---: | ---: | --- | --- | ---: |",
        ]
        for key, run in topology.items():
            if key in ("id", "label") or not isinstance(run, dict):
                continue
            nodes = (run.get("telemetry_snapshot") or {}).get("nodes", [])
            layers = "/".join(
                str(node.get("allocated_layers") or 0) for node in nodes[:3]
            )
            failures = len(run.get("agentic_validation_failures") or [])
            fallback = "yes" if run.get("rpc_fallback_active") else "no"
            lines.append(
                "| {name} | {tok} | {prompt} | {load} | {warm} | {layers} | {fb} | {fail} |".format(
                    name=key,
                    tok=run.get("tokens_per_s"),
                    prompt=run.get("prompt_per_s"),
                    load=run.get("load_s"),
                    warm=run.get("warm_load_s") or "-",
                    layers=layers or "-",
                    fb=fallback,
                    fail=failures,
                )
            )
        lines.append("")

    lines += ["## Findings", ""]
    for finding in derive_findings(data):
        lines.append(f"- {finding}")
    lines.append("")
    return "\n".join(lines)


def derive_findings(data):
    """Build findings from measured data instead of assuming which topology wins."""
    findings = []
    t1 = data.get("T1_bonsai_summary") or {}
    t1_tps = t1.get("tokens_per_s")
    topologies = {
        item.get("id"): item
        for item in data.get("topologies", [])
        if isinstance(item, dict)
    }
    t2_bonsai = (topologies.get("T2") or {}).get("bonsai") or {}
    if t1_tps is not None and t2_bonsai.get("tokens_per_s") is not None:
        delta = float(t2_bonsai["tokens_per_s"]) - float(t1_tps)
        if delta < 0:
            findings.append(
                f"T1 master-only measured {t1_tps} tok/s vs {t2_bonsai['tokens_per_s']} tok/s on T2 "
                f"({delta:+.2f}); USB RPC adds latency without a throughput win on this model."
            )
        else:
            findings.append(
                f"T2 measured {t2_bonsai['tokens_per_s']} tok/s vs {t1_tps} tok/s master-only ({delta:+.2f})."
            )
    for key, run in (topologies.get("T3") or {}).items():
        if key in ("id", "label") or not isinstance(run, dict):
            continue
        nodes = (run.get("telemetry_snapshot") or {}).get("nodes", [])
        worker_layers = sum(
            int(node.get("allocated_layers") or 0) for node in nodes[1:3]
        )
        if key.startswith("bonsai_auto"):
            if worker_layers == 0:
                findings.append(
                    "T3 auto kept both phones on standby (0 worker layers); the master fast-tier fit the model."
                )
            else:
                findings.append(
                    f"T3 auto assigned {worker_layers} worker layer(s) and measured {run.get('tokens_per_s')} tok/s."
                )
        elif "forced" in key:
            findings.append(
                f"{key} forced split measured {run.get('tokens_per_s')} tok/s; forced multi-node splits are "
                "capacity experiments, not throughput wins, and must stay opt-in."
            )
    failures = sum(
        len(run.get("agentic_validation_failures") or [])
        for topology in data.get("topologies", [])
        for key, run in topology.items()
        if key not in ("id", "label") and isinstance(run, dict)
    )
    if failures:
        findings.append(f"{failures} long-context run(s) failed validation and are reported as failures.")
    else:
        findings.append("No long-context validation failures were recorded.")
    return findings


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--stage", type=int, choices=[3, 5], default=5)
    parser.add_argument("--model-dir", default=str(pathlib.Path.home() / "Downloads"))
    parser.add_argument("--bonsai", default=DEFAULT_BONSAI)
    parser.add_argument("--inkling", default=DEFAULT_INKLING)
    parser.add_argument("--primary", default="", help="adb serial for T2/T3 primary")
    parser.add_argument("--secondary", default="", help="adb serial for T3 secondary")
    parser.add_argument("--output", default=str(ROOT / "reports" / "stage5-rerun.json"))
    parser.add_argument("--summarize", default="", help="Summarize an existing JSON and exit")
    parser.add_argument("--dry-run", action="store_true")
    args = parser.parse_args()

    if args.summarize:
        text = summarize_report(args.summarize)
        out = ROOT / "reports" / "stage5-summary.md"
        out.write_text(text, encoding="utf-8")
        print(text)
        print(f"\nWrote {out}")
        return 0

    matrix = build_stage5_matrix()
    if args.dry_run:
        print(json.dumps(matrix, indent=2))
        return 0
    if args.stage == 3:
        raise SystemExit(
            "Stage 3 is served by scripts/capture_neon_baseline.py; run --stage 5 here."
        )

    bonsai = find_model(args.model_dir, args.bonsai)
    inkling = find_model(args.model_dir, args.inkling)

    serials = bench.adb_devices()
    if len(serials) < 2:
        raise SystemExit(f"Stage 5 needs two attached phones, found: {serials}")
    primary = args.primary or serials[0]
    secondary = args.secondary or serials[1]
    if primary not in serials or secondary not in serials:
        raise SystemExit(f"unknown serial(s): {primary}, {secondary} (attached {serials})")

    models = {"bonsai": bonsai, "inkling": inkling}
    validation_failures = []

    def check(run, label):
        issues = list(run.get("load_validation_errors") or [])
        issues += [
            str(item)
            for item in (run.get("agentic_validation_failures") or [])
        ]
        if issues:
            validation_failures.append({"run": label, "issues": issues})

    master_process = None
    report = {
        "generated_at": datetime.now().astimezone().isoformat(timespec="seconds"),
        "note": (
            "Generated by scripts/bench_stages.py; T1/T2/T3 share seed 42 and "
            "4096 ctx, with agentic 512/2048 prompts; short-prompt decode rates are medians of repeated "
            "requests with cache_prompt=false."
        ),
        "topologies": [],
    }
    try:
        if not bench.healthy():
            master_process = bench.start_master()
        bench.wait_engine_stopped(timeout=30)

        # T1: master only.
        print("[T1] Master only", flush=True)
        bench.stop_workers(serials)
        deadline = 0
        while bench.worker_count()[0] > 0 and deadline < 30:
            time.sleep(1)
            deadline += 1
        bench.wait_engine_stopped(timeout=30)
        t1 = matrix["T1"]
        results = {}
        for key, model_key, config, max_tokens in t1["runs"]:
            results[key] = run_one(models[model_key], config, max_tokens, False)
            check(results[key], f"T1/{key}")
        report["models"] = {
            "bonsai": bonsai.name,
            "inkling": inkling.name,
        }
        report["T1_bonsai_summary"] = {
            "model_name": bonsai.name,
            "load_s": results["bonsai"].get("load_s"),
            "prompt_per_s": results["bonsai"].get("prompt_per_s"),
            "tokens_per_s": results["bonsai"].get("tokens_per_s"),
            "decode_stats": results["bonsai"].get("decode_stats"),
            "greedy_text_prefix": ((results["bonsai"].get("stream") or {}).get("text_preview") or "")[:160],
        }

        # T2: master + primary.
        print("[T2] Master + primary", flush=True)
        bench.start_workers(serials=[primary])
        bench.wait_workers(1)
        t2 = {"id": "T2", "label": matrix["T2"]["label"]}
        for key, model_key, config, max_tokens in matrix["T2"]["runs"]:
            t2[key] = run_one(models[model_key], config, max_tokens, key == "bonsai")
            check(t2[key], f"T2/{key}")
        report["topologies"].append(t2)

        # T3: master + primary + secondary.
        print("[T3] Master + primary + secondary", flush=True)
        bench.start_workers(serials=[primary, secondary])
        bench.wait_workers(2)
        t3 = {"id": "T3", "label": matrix["T3"]["label"]}
        for key, model_key, config, max_tokens in matrix["T3"]["runs"]:
            t3[key] = run_one(
                models[model_key],
                config,
                max_tokens,
                key == "bonsai_forced_3node",
            )
            check(t3[key], f"T3/{key}")
        report["topologies"].append(t3)
    finally:
        if master_process is not None:
            master_process.terminate()

    report["validation_failures"] = validation_failures
    output = pathlib.Path(args.output)
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text(json.dumps(report, indent=2), encoding="utf-8")
    print(f"JSON: {output}")
    summary = ROOT / "reports" / "stage5-summary.md"
    summary.write_text(summarize_report(output), encoding="utf-8")
    print(f"Summary: {summary}")
    if validation_failures:
        print(
            f"FAILED validation: {json.dumps(validation_failures)}", file=sys.stderr
        )
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
