"""Unit tests for the Android register parity guard's parsing and allowlist helpers.

These run without a device, a `clusterd` build or the JVM payload artifact:
they pin the source parsers and the allowlist logic so a refactor of the guard
cannot silently weaken what it compares.

Run: python3 -m unittest tests.test_android_register_parity -v
"""

import importlib.util
import json
import tempfile
import unittest
import unittest.mock
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
_SPEC = importlib.util.spec_from_file_location(
    "check_android_register_parity",
    ROOT / "scripts" / "check_android_register_parity.py",
)
guard = importlib.util.module_from_spec(_SPEC)
_SPEC.loader.exec_module(guard)

# The reply keys the Android worker reads out of `recommendedConfig`; the
# WorkerRecommendedConfig fields it ignores are documented in the fixture.
ANDROID_REPLY_CONFIG_READS = {
    "recommendedThreads",
    "recommendedSafeRamPct",
    "recommendedContextTokens",
    "concurrencyCapped",
    "concurrencyCap",
    "adaptiveLoadFactor",
    "thermalPolicy",
}

# WorkerRecommendedConfig fields the worker does not read, documented in the fixture.
DOCUMENTED_REPLY_CONFIG_GAPS = {
    "allocatedMb",
    "assignedLayers",
    "effectiveTempC",
    "label",
    "layerEnd",
    "layerStart",
    "loadAllocationScale",
    "nodeId",
    "preferGpu",
    "reason",
    "threadPriority",
}

CAMEL_SAMPLE = """\
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[serde(default)]
pub struct Sample {
    pub some_field: u32,
    pub other_thing: Option<String>,
}
"""

ALIAS_SAMPLE = """\
pub struct Aliased {
    #[serde(alias = "wireId", default)]
    pub id: String,
    pub plain: bool,
}
"""

UNSUPPORTED_SAMPLE = """\
#[serde(rename_all = "camelCase")]
pub struct Wide {
    pub samples: Vec<f32>,
}
"""


class GuardTest(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.tmp = Path(self._tmp.name)

    def tearDown(self):
        self._tmp.cleanup()

    def write(self, source, name="sample.rs"):
        path = self.tmp / name
        path.write_text(source)
        return path


class StructParsingTests(GuardTest):
    def test_rename_all_is_read_from_the_whole_attribute_block(self):
        # The last attribute has no rename_all; a "last attribute only" parser
        # would fall back to snake_case wire names here.
        fields = guard.rust_struct_fields("Sample", self.write(CAMEL_SAMPLE))
        self.assertEqual(fields["some_field"]["wire"], "someField")
        self.assertEqual(fields["other_thing"]["wire"], "otherThing")
        self.assertFalse(fields["some_field"]["optional"])
        self.assertTrue(fields["other_thing"]["optional"])

    def test_alias_becomes_the_wire_name_and_stays_accepted(self):
        fields = guard.rust_struct_fields("Aliased", self.write(ALIAS_SAMPLE))
        self.assertEqual(fields["id"]["wire"], "wireId")
        self.assertEqual(fields["id"]["names"], {"id", "wireId"})
        self.assertEqual(fields["plain"]["wire"], "plain")

    def test_unknown_rust_type_fails_instead_of_mapping_to_object(self):
        with self.assertRaises(RuntimeError) as ctx:
            guard.rust_struct_fields("Wide", self.write(UNSUPPORTED_SAMPLE))
        self.assertIn("Vec<f32>", str(ctx.exception))

    def test_missing_struct_reports_the_source(self):
        with self.assertRaises(RuntimeError) as ctx:
            guard.rust_struct_fields("Nope", self.write(CAMEL_SAMPLE))
        self.assertIn("Nope", str(ctx.exception))

    def test_json_type_mapping(self):
        self.assertEqual(guard.rust_json_type("u32"), "number")
        self.assertEqual(guard.rust_json_type("Option<bool>"), "boolean")
        self.assertEqual(guard.rust_json_type("WorkerLoadPhase"), "string")

    def test_wire_name_conversion(self):
        self.assertEqual(guard.wire_name_for("load_state", "camelCase"), "loadState")
        self.assertEqual(guard.wire_name_for("plain", None), "plain")
        self.assertEqual(guard.wire_name_for("plain", "snake_case"), "plain")
        with self.assertRaises(RuntimeError):
            guard.wire_name_for("plain", "SCREAMING_SNAKE_CASE")


class RealContractTests(unittest.TestCase):
    """The parsing of the real silica-core sources, not fixtures."""

    def test_register_request_wires(self):
        fields = guard.rust_request_fields()
        self.assertEqual(len(fields), 43)
        self.assertEqual(fields["disk_read_seq_mbps"]["wire"], "diskReadSeqMbps")
        self.assertEqual(fields["disk_read_rnd_mbps"]["wire"], "diskReadRndMbps")
        self.assertEqual(fields["worker_vm_swap_mb"]["wire"], "workerVmSwapMb")
        self.assertEqual(fields["recent_lmk_kill"]["wire"], "recentLmkKill")
        self.assertEqual(fields["id"]["wire"], "workerId")
        self.assertEqual(fields["rpc_port"]["wire"], "rpcPort")
        self.assertEqual(fields["load_state"]["wire"], "loadState")
        self.assertEqual(fields["load_state"]["type"], "object")
        self.assertTrue(fields["load_state"]["optional"])
        self.assertFalse(fields["id"]["optional"])

    def test_worker_load_state_wires(self):
        fields = guard.rust_struct_fields("WorkerLoadState", guard.PLANNER_SOURCE)
        self.assertEqual(len(fields), 18)
        self.assertEqual(fields["assignment_epoch"]["wire"], "assignmentEpoch")
        self.assertEqual(fields["verification_status"]["wire"], "verificationStatus")
        self.assertEqual(fields["phase"]["type"], "string")
        self.assertTrue(fields["compute_checksum"]["optional"])
        self.assertFalse(fields["updated_at_ms"]["optional"])

    def test_recommended_config_is_the_emit_contract(self):
        fields = guard.rust_struct_fields(
            "WorkerRecommendedConfig", guard.TUNING_ADVISOR_SOURCE
        )
        self.assertEqual(len(fields), 18)
        self.assertEqual(fields["recommended_threads"]["wire"], "recommendedThreads")
        self.assertEqual(fields["thread_priority"]["wire"], "threadPriority")
        self.assertEqual(fields["thread_priority"]["type"], "string")
        self.assertFalse(fields["recommended_threads"]["optional"])
        self.assertTrue(fields["reason"]["optional"])

    def test_reply_config_gap_matches_the_documented_allowlist(self):
        emitted = guard.rust_reply_config_keys()
        self.assertEqual(len(emitted), 18)
        self.assertEqual(emitted - ANDROID_REPLY_CONFIG_READS, DOCUMENTED_REPLY_CONFIG_GAPS)
        allowed = guard.load_allowlist()["reply"]
        self.assertEqual(
            set(allowed),
            {f"+rust replyConfig.{key}" for key in DOCUMENTED_REPLY_CONFIG_GAPS},
        )
        for reason in allowed.values():
            self.assertNotEqual(reason.strip().lower(), guard.UNDOCUMENTED)

    def test_reply_config_flags_a_read_the_master_never_emits(self):
        emitted = guard.rust_reply_config_keys()
        reads = sorted(emitted - {"thermalPolicy"}) + ["thermalProfile"]
        self.assertIn(
            "+android replyConfig.thermalProfile",
            guard.reply_config_findings({"recommendedConfig": reads}),
        )


class FindingTests(GuardTest):
    def rust_fields(self, source, name):
        return guard.rust_struct_fields(name, self.write(source))

    def test_request_findings_report_both_directions_and_types(self):
        fields = self.rust_fields(ALIAS_SAMPLE, "Aliased")
        variants = {"only": {"wireId": "w", "extra": 1, "plain": "yes"}}
        self.assertEqual(
            guard.request_findings(variants, fields),
            [
                "+android extra",
                "TYPE plain (android string vs rust boolean)",
            ],
        )

    def test_nested_keys_types_and_optional_nulls(self):
        fields = self.rust_fields(CAMEL_SAMPLE, "Sample")
        clean = {"v": {"loadState": {"someField": 1, "otherThing": None}}}
        self.assertEqual(guard.load_state_findings(clean, fields), [])

        extra = {"v": {"loadState": {"someField": 1, "thermalScore": 0.5}}}
        self.assertEqual(
            guard.load_state_findings(extra, fields),
            ["+android loadState.thermalScore", "+rust loadState.otherThing"],
        )

        wrong_type = {"v": {"loadState": {"someField": "1", "otherThing": None}}}
        self.assertEqual(
            guard.load_state_findings(wrong_type, fields),
            ["TYPE loadState.someField (android string vs rust number)"],
        )

    def test_nested_key_sent_by_any_variant_counts(self):
        fields = self.rust_fields(CAMEL_SAMPLE, "Sample")
        variants = {
            "a": {"loadState": {"someField": 1}},
            "b": {"loadState": {"someField": 2, "otherThing": "x"}},
        }
        self.assertEqual(guard.load_state_findings(variants, fields), [])

    def test_non_object_load_state_is_reported(self):
        fields = self.rust_fields(CAMEL_SAMPLE, "Sample")
        self.assertEqual(
            guard.load_state_findings({"a": {"loadState": None}}, fields),
            [
                "+android loadState (a sends null)",
                "+rust loadState.otherThing",
                "+rust loadState.someField",
            ],
        )


class HeartbeatTests(GuardTest):
    def test_heartbeat_matching_register_keys_is_clean(self):
        variants = {
            "flagship": {"id": "w", "tempC": 34.5, "loadState": {"phase": "ready"}},
            "heartbeat": {"id": "w", "tempC": 34.5, "loadState": {"phase": "ready"}},
        }
        self.assertEqual(guard.heartbeat_findings(variants), [])

    def test_thinner_heartbeat_and_heartbeat_only_keys_are_reported(self):
        variants = {
            "flagship": {"id": "w", "tempC": 34.5, "loadState": {}},
            "heartbeat": {"id": "w", "tempC": 34.5, "heartbeatSeq": 9},
        }
        self.assertEqual(
            guard.heartbeat_findings(variants),
            ["+heartbeat dropped loadState", "+heartbeat-only heartbeatSeq"],
        )

    def test_missing_heartbeat_variant_is_reported(self):
        findings = guard.heartbeat_findings({"flagship": {"id": "w"}})
        self.assertEqual(len(findings), 1)
        self.assertIn("missing heartbeat variant", findings[0])


class AllowlistTests(GuardTest):
    def test_glob_and_exact_patterns_match(self):
        allowed = {
            "register": {
                "+bridge /processes/*": "per-worker documents",
                "+android addr": "bridge compatibility",
            }
        }
        self.assertEqual(
            guard.matching_reason(allowed, "register", "+bridge /processes/3"),
            "per-worker documents",
        )
        self.assertEqual(
            guard.matching_reason(allowed, "register", "+android addr"),
            "bridge compatibility",
        )
        self.assertIsNone(guard.matching_reason(allowed, "register", "+android label"))
        self.assertIsNone(guard.matching_reason(allowed, "reply", "+android addr"))

    def test_load_allowlist_normalises_list_entries_as_undocumented(self):
        path = self.tmp / "allowlist.json"
        path.write_text(json.dumps({"register": ["+android addr"], "reply": {}}))
        with unittest.mock.patch.object(guard, "ALLOWLIST_PATH", path):
            allowed = guard.load_allowlist()
        self.assertEqual(allowed["register"], {"+android addr": guard.UNDOCUMENTED})
        self.assertEqual(allowed["reply"], {})

    def test_load_allowlist_rejects_a_non_object_fixture(self):
        path = self.tmp / "allowlist.json"
        path.write_text(json.dumps(["+android addr"]))
        with unittest.mock.patch.object(guard, "ALLOWLIST_PATH", path):
            with self.assertRaises(RuntimeError):
                guard.load_allowlist()

    def test_missing_allowlist_loads_as_empty(self):
        with unittest.mock.patch.object(guard, "ALLOWLIST_PATH", self.tmp / "absent.json"):
            self.assertEqual(guard.load_allowlist(), {})


class PayloadContractTests(GuardTest):
    def valid_contract(self):
        return {
            "generatedBy": "test",
            "variants": {"flagship": {"id": "w"}},
            "replyReads": {"topLevel": ["assignmentEpoch"], "recommendedConfig": []},
        }

    def test_valid_contract_loads(self):
        path = self.tmp / "payload.json"
        path.write_text(json.dumps(self.valid_contract()))
        variants, reads = guard.load_contract(path)
        self.assertEqual(variants, {"flagship": {"id": "w"}})
        self.assertEqual(reads["topLevel"], ["assignmentEpoch"])

    def test_missing_artifact_names_the_ci_handoff(self):
        with self.assertRaises(RuntimeError) as ctx:
            guard.load_contract(self.tmp / "absent.json")
        message = str(ctx.exception)
        self.assertIn("missing payload artifact", message)
        self.assertIn(guard.PAYLOAD_ARTIFACT, message)
        self.assertIn("./gradlew :app:testDebugUnitTest", message)

    def test_empty_and_malformed_artifacts_fail_clearly(self):
        empty = self.tmp / "empty.json"
        empty.write_text("")
        with self.assertRaises(RuntimeError) as ctx:
            guard.load_contract(empty)
        self.assertIn("is empty", str(ctx.exception))

        bad = self.tmp / "bad.json"
        bad.write_text("{not json")
        with self.assertRaises(RuntimeError) as ctx:
            guard.load_contract(bad)
        self.assertIn("not valid JSON", str(ctx.exception))

    def test_wrong_shape_artifacts_fail_clearly(self):
        cases = {
            "no-variants": {"replyReads": {"topLevel": []}},
            "empty-variants": {"variants": {}, "replyReads": {"topLevel": []}},
            "empty-variant": {
                "variants": {"flagship": {}},
                "replyReads": {"topLevel": []},
            },
            "no-reply-reads": {"variants": {"flagship": {"id": "w"}}},
        }
        for name, payload in cases.items():
            path = self.tmp / f"{name}.json"
            path.write_text(json.dumps(payload))
            with self.assertRaises(RuntimeError, msg=name):
                guard.load_contract(path)


if __name__ == "__main__":
    unittest.main()
