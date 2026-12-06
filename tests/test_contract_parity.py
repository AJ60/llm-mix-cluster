#!/usr/bin/env python3
"""Contract parity guard.

Asserts that the canonical backend (Rust clusterd) and the Express bridge
expose the same top-level DTO field sets for the endpoints the UI relies on.
Runs in both E2E jobs (Rust + Express) so a drift on either side fails CI.
"""
import unittest

from cluster_test_lib import ClusterVmTestHarness, http_json


class TestContractParity(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.harness = ClusterVmTestHarness()
        cls.harness.start()

    @classmethod
    def tearDownClass(cls):
        cls.harness.stop()

    def test_health_shape(self):
        st, body = http_json(self.harness.master_url, "/health")
        self.assertEqual(st, 200)
        for key in ("service", "status", "runtime"):
            self.assertIn(key, body, f"missing {key} in /health")

    def test_simulate_shape(self):
        st, body = http_json(self.harness.master_url, "/api/cluster/simulate")
        self.assertEqual(st, 200)
        self.assertTrue(body.get("ok"))
        self.assertIn("simulationConfig", body)
        self.assertIn("snapshot", body)
        cfg = body["simulationConfig"]
        for key in ("enabled", "scenarioId", "androidCount", "linuxWorkerCount",
                    "transportMix", "masterGpuProfile"):
            self.assertIn(key, cfg, f"missing {key} in simulationConfig")

    def test_models_activate_error_shape(self):
        st, body = http_json(
            self.harness.master_url, "/api/models/activate",
            {"model": "/definitely/missing.gguf"}, method="POST",
        )
        self.assertFalse(body.get("ok", True))
        self.assertIn("error", body)

    def test_network_audit_shape(self):
        # Audit requires a registered worker to produce node entries; register one.
        self.harness.register_worker(self.harness.worker_1)
        st, body = http_json(self.harness.master_url, "/api/cluster/network-audit")
        # Endpoint may be POST-only on some backends; tolerate 404/405.
        if st in (404, 405):
            st, body = http_json(
                self.harness.master_url, "/api/cluster/network-audit",
                method="POST",
            )
        self.assertIn(st, (200,))
        for key in ("overallGrade", "recommendations"):
            self.assertIn(key, body, f"missing {key} in network audit")


if __name__ == "__main__":
    unittest.main()