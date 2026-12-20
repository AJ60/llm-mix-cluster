"""Unit tests for the pure helpers in ``scripts/benchmark_local_models.py``.

These run without a master, llama-server, or attached phones; they guard the
reporting logic that previously recorded empty long-context runs as `0 tok/s`.
"""

import importlib.util
import json
import pathlib
import tempfile
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "scripts" / "benchmark_local_models.py"


def load_bench_module():
    spec = importlib.util.spec_from_file_location("benchmark_local_models", SCRIPT)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


bench = load_bench_module()


STAGES_SCRIPT = ROOT / "scripts" / "bench_stages.py"


def load_stages_module():
    spec = importlib.util.spec_from_file_location("bench_stages", STAGES_SCRIPT)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


stages = load_stages_module()


class AgenticValidationTests(unittest.TestCase):
    def test_accepts_completed_long_context_run(self):
        run = {
            "completion_tokens": 192,
            "prompt_n": 579,
            "ttft_s": 41.1,
        }
        self.assertEqual(bench.validate_agentic_run(run, 512), [])

    def test_flags_empty_stream(self):
        run = {
            "completion_tokens": 0,
            "prompt_n": 0,
            "ttft_s": None,
        }
        issues = bench.validate_agentic_run(run, 2048)
        self.assertIn("no completion tokens", issues)
        self.assertTrue(any("prompt_n 0" in issue for issue in issues))

    def test_flags_prompt_shorter_than_half_target(self):
        run = {
            "completion_tokens": 64,
            "prompt_n": 200,
            "ttft_s": 1.0,
        }
        issues = bench.validate_agentic_run(run, 2048)
        self.assertEqual(len(issues), 1)
        self.assertIn("below half of target 2048", issues[0])

    def test_accepts_prompt_at_half_target_boundary(self):
        run = {
            "completion_tokens": 10,
            "prompt_n": 1024,
            "ttft_s": 1.0,
        }
        self.assertEqual(bench.validate_agentic_run(run, 2048), [])

    def test_flags_sse_stream_error_even_if_tokens_started(self):
        run = {
            "completion_tokens": 12,
            "prompt_n": 1024,
            "ttft_s": 5.0,
            "error": "UPSTREAM_STREAM_ABORTED: Upstream stream ended unexpectedly",
        }
        issues = bench.validate_agentic_run(run, 1024)
        self.assertTrue(any("stream error:" in issue for issue in issues))


class WorkerReadinessTests(unittest.TestCase):
    def test_flags_missing_worker(self):
        error = bench.validate_workers_ready(
            2, [{"node_id": "s21", "native_rpc_ready": True}]
        )
        self.assertEqual(error, "only 1/2 workers registered")

    def test_flags_non_native_worker(self):
        error = bench.validate_workers_ready(
            1, [{"node_id": "s21", "native_rpc_ready": False}]
        )
        self.assertIn("not native RPC ready: s21", error)

    def test_accepts_fully_ready_cluster(self):
        workers = [
            {"node_id": "s21", "native_rpc_ready": True},
            {"node_id": "redmi", "nativeRpcReady": True},
        ]
        self.assertIsNone(bench.validate_workers_ready(2, workers))

    def test_handshake_only_skips_native_requirement(self):
        workers = [{"node_id": "s21", "native_rpc_ready": False}]
        self.assertIsNone(
            bench.validate_workers_ready(1, workers, require_native=False)
        )


class RpcConsistencyTests(unittest.TestCase):
    def test_flags_silent_master_only_fallback(self):
        issues = bench.validate_rpc_consistency(
            35, ["-m", "model.gguf", "-dev", "Vulkan1"], False
        )
        self.assertEqual(len(issues), 1)
        self.assertIn("no --rpc", issues[0])

    def test_accepts_explicit_fallback(self):
        self.assertEqual(
            bench.validate_rpc_consistency(
                35, ["-m", "model.gguf", "-dev", "Vulkan1"], True
            ),
            [],
        )

    def test_accepts_distributed_cli(self):
        self.assertEqual(
            bench.validate_rpc_consistency(
                35,
                ["--rpc", "127.0.0.1:51055", "-dev", "Vulkan1,RPC0"],
                False,
            ),
            [],
        )

    def test_flags_rpc_without_planned_worker_layers(self):
        issues = bench.validate_rpc_consistency(
            0, ["--rpc", "127.0.0.1:51055"], False
        )
        self.assertEqual(len(issues), 1)
        self.assertIn("assigns no worker layers", issues[0])


class PromptBuilderTests(unittest.TestCase):
    def test_long_prompt_is_at_least_requested_size(self):
        prompt = bench.build_agentic_long_prompt(512)
        self.assertGreaterEqual(len(prompt), 512)

    def test_long_prompt_keeps_task_footer(self):
        prompt = bench.build_agentic_long_prompt(2048)
        self.assertIn("Task: Identify the top two concrete root causes", prompt)
        self.assertLess(len(prompt), 2048 * 4)


class StageHarnessTests(unittest.TestCase):
    def test_matrix_pins_manual_splits_for_forced_runs(self):
        matrix = stages.build_stage5_matrix()
        forced = {
            key: config
            for key, model, config, _ in matrix["T3"]["runs"]
        }
        self.assertEqual(
            forced["bonsai_forced_3node"]["manualTensorSplit"], "70,22,8"
        )
        self.assertEqual(
            forced["inkling_forced_3node"]["manualTensorSplit"], "88,6,6"
        )
        self.assertTrue(forced["inkling_forced_3node"]["moeCpuOffload"])
        self.assertEqual(
            forced["bonsai_auto"].get("manualTensorSplit"), None
        )

    def test_summary_reports_empty_long_context_as_failure(self):
        report = {
            "generated_at": "2026-12-09T22:17:43+05:30",
            "topologies": [
                {
                    "id": "T2",
                    "label": "Master + primary",
                    "bonsai": {
                        "name": "t2-bonsai-auto",
                        "tokens_per_s": 1.68,
                        "prompt_per_s": 2.27,
                        "load_s": 39.46,
                        "warm_load_s": 38.72,
                        "rpc_fallback_active": False,
                        "agentic_validation_failures": [
                            {"target_prompt_tokens": 2048, "issues": ["no completion tokens"]}
                        ],
                        "telemetry_snapshot": {
                            "nodes": [
                                {"allocated_layers": 57},
                                {"allocated_layers": 8},
                            ]
                        },
                    },
                }
            ],
        }
        with tempfile.TemporaryDirectory() as tmp:
            path = pathlib.Path(tmp) / "stage5.json"
            path.write_text(json.dumps(report), encoding="utf-8")
            text = stages.summarize_report(path)
        self.assertIn("## T2", text)
        self.assertIn("| 1.68 | 2.27 | 39.46 | 38.72 | 57/8 | no | 1 |", text)


class SampleStatisticsTests(unittest.TestCase):
    def test_reports_median_and_dispersion(self):
        stats = bench.summarize_samples([4.0, 6.0, 5.0])
        self.assertEqual(stats["n"], 3)
        self.assertEqual(stats["median"], 5.0)
        self.assertEqual(stats["min"], 4.0)
        self.assertEqual(stats["max"], 6.0)
        self.assertEqual(stats["stdev"], 0.82)

    def test_empty_samples_are_safe(self):
        stats = bench.summarize_samples([None, 0])
        self.assertEqual(stats["n"], 1)
        self.assertEqual(stats["median"], 0.0)
        self.assertIsNone(bench.summarize_samples([])["median"])


class StageSummaryTests(unittest.TestCase):
    def test_summary_uses_recorded_model_name_and_derives_findings(self):
        report = {
            "generated_at": "2026-12-20T00:00:00+05:30",
            "models": {"bonsai": "Nanbeige4.3-3B-AD-IQ3_XXS.gguf", "inkling": "Qwen.gguf"},
            "T1_bonsai_summary": {"load_s": 1.0, "prompt_per_s": 10.0, "tokens_per_s": 8.0},
            "topologies": [
                {
                    "id": "T2",
                    "label": "Master + primary",
                    "bonsai": {
                        "tokens_per_s": 6.0,
                        "prompt_per_s": 9.0,
                        "load_s": 2.0,
                        "telemetry_snapshot": {"nodes": [{"allocated_layers": 10}]},
                    },
                }
            ],
        }
        with tempfile.TemporaryDirectory() as tmp:
            path = pathlib.Path(tmp) / "stage5.json"
            path.write_text(json.dumps(report), encoding="utf-8")
            text = stages.summarize_report(path)
        self.assertIn("## T1 - Master only (Nanbeige4.3-3B-AD-IQ3_XXS.gguf)", text)
        self.assertIn("USB RPC adds latency", text)


class CliArgTests(unittest.TestCase):
    def test_extract_cli_flag(self):
        args = ["-m", "model.gguf", "-c", "4096", "--rpc", "127.0.0.1:51055"]
        self.assertEqual(bench.extract_cli_flag(args, "-c"), "4096")
        self.assertEqual(
            bench.extract_cli_flag(args, "--rpc"), "127.0.0.1:51055"
        )
        self.assertIsNone(bench.extract_cli_flag(args, "-ngl"))

    def test_parse_proc_net_tcp_busy_ports_skips_system_uid_listeners(self):
        import cluster_test_lib as ctl

        sample = (
            "  sl local_address rem_address st tx rx tr tm retrnsmt uid timeout inode\n"
            "  29: 00000000000000000000000000000000:C388 0000:0000 8A 0:0 0:0 0 1001 0 1\n"
            "  30: 0100007F:C387 0000:0000 0A 0:0 0:0 0 10163 0 1\n"
        )
        busy = ctl.parse_proc_net_tcp_busy_ports(sample, app_uid=10163)
        self.assertIn(50056, busy)
        self.assertNotIn(50055, busy)


if __name__ == "__main__":
    unittest.main()
