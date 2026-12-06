"""Unit tests for the UI <-> backend request DTO payload guard.

These pin the declaration parsers (Rust structs with aliases/rename_all,
TypeScript request interfaces with unions and Partial<>) and the both-direction
finding logic, so a refactor cannot silently weaken what the guard compares.
They also pin the real inspect/reload contracts and the documented allowlist.

Run: python3 -m unittest tests.test_request_dto_parity -v
"""

import importlib.util
import json
import tempfile
import unittest
import unittest.mock
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
_SPEC = importlib.util.spec_from_file_location(
    "check_request_dto_parity",
    ROOT / "scripts" / "check_request_dto_parity.py",
)
guard = importlib.util.module_from_spec(_SPEC)
_SPEC.loader.exec_module(guard)

TS_SAMPLE = """\
export interface Sample {
  required: string;
  optional?: number;
  blob?: GgufModelPreset | Partial<GgufModelPreset> | string;
  links?: ClusterLinkType;
  flag?: boolean;
}
"""

RUST_SAMPLE = """\
#[derive(Deserialize)]
struct Sample {
    #[serde(alias = "model", alias = "modelPath")]
    model_path: serde_json::Value,
    #[serde(alias = "enforceFit", default)]
    enforce_fit: Option<bool>,
}
"""


class GuardTest(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.tmp = Path(self._tmp.name)

    def tearDown(self):
        self._tmp.cleanup()

    def write(self, source, name="sample.txt"):
        path = self.tmp / name
        path.write_text(source)
        return path


class TypeScriptParsingTests(GuardTest):
    def test_interface_fields_keep_optionality_and_unions(self):
        fields = guard.ts_interface_fields("Sample", self.write(TS_SAMPLE, "t.ts"))
        self.assertEqual(set(fields), {"required", "optional", "blob", "links", "flag"})
        self.assertEqual(fields["required"]["type"], frozenset({"string"}))
        self.assertFalse(fields["required"]["optional"])
        self.assertTrue(fields["optional"]["optional"])
        self.assertEqual(fields["blob"]["type"], frozenset({"object", "string"}))
        self.assertEqual(fields["links"]["type"], frozenset({"string"}))

    def test_unknown_named_type_fails_instead_of_widening(self):
        source = self.write(
            "export interface Wide {\n  samples: VectorFloat;\n}\n", "t2.ts"
        )
        with self.assertRaises(RuntimeError) as ctx:
            guard.ts_interface_fields("Wide", source)
        self.assertIn("VectorFloat", str(ctx.exception))

    def test_missing_interface_reports_the_source(self):
        with self.assertRaises(RuntimeError) as ctx:
            guard.ts_interface_fields("Nope", self.write(TS_SAMPLE, "t3.ts"))
        self.assertIn("Nope", str(ctx.exception))

    def test_type_expressions(self):
        self.assertEqual(guard.ts_field_types("string | undefined"), {"string"})
        self.assertEqual(guard.ts_field_types("Record<string, number>"), {"object"})
        self.assertEqual(guard.ts_field_types("'a' | 'b'"), {"string"})
        self.assertEqual(guard.ts_field_types("unknown"), {"any"})
        with self.assertRaises(RuntimeError):
            guard.ts_field_types("SomeAlias")


class RustParsingTests(GuardTest):
    def test_multiple_aliases_on_one_field_and_non_pub_struct(self):
        fields = guard.rust_struct_fields("Sample", self.write(RUST_SAMPLE, "r.rs"))
        self.assertEqual(fields["model_path"]["type"], "any")
        self.assertEqual(
            fields["model_path"]["names"], {"model_path", "model", "modelPath"}
        )
        self.assertTrue(fields["enforce_fit"]["optional"])


class FindingTests(GuardTest):
    def spec(self, payload, rust_source, ts_source):
        return {
            "endpoint": "/api/x",
            "payload": payload,
            "rust": {"source": rust_source, "struct": "Sample"},
            "typescript": {"source": ts_source, "struct": "Sample"},
        }

    def test_reports_send_only_consumer_only_and_type_drift(self):
        rust_source = self.write(RUST_SAMPLE, "r.rs")
        ts_source = self.write(TS_SAMPLE, "t.ts")
        spec = self.spec(
            {"model": "m", "modelPath": "m", "enforceFit": "yes", "flag": True, "gone": 1},
            rust_source,
            ts_source,
        )
        findings = guard.endpoint_findings("x", spec)
        self.assertIn("+payload rust:x.flag", findings)
        self.assertIn("+payload rust:x.gone", findings)
        self.assertIn("TYPE rust x.enforceFit (payload string vs rust boolean)", findings)
        self.assertIn("+payload typescript:x.gone", findings)
        self.assertIn("+typescript x.required", findings)
        self.assertIn("+typescript x.optional", findings)
        self.assertIn("+typescript x.blob", findings)
        self.assertIn("+typescript x.links", findings)
        self.assertNotIn("+payload typescript:x.flag", findings)

    def test_optional_null_is_not_a_type_mismatch(self):
        rust_source = self.write(RUST_SAMPLE, "r.rs")
        ts_source = self.write(TS_SAMPLE, "t.ts")
        spec = self.spec({"enforceFit": None}, rust_source, ts_source)
        findings = guard.endpoint_findings("x", spec)
        self.assertNotIn(
            "TYPE rust x.enforceFit (payload null vs rust boolean)", findings
        )


class PayloadFixtureTests(GuardTest):
    def valid(self):
        return {
            "inspect": {
                "endpoint": "/api/models/inspect",
                "payload": {"path": "m.gguf"},
                "rust": {"source": "silica-core/src/main.rs", "struct": "InspectRequest"},
                "typescript": {
                    "source": "src/types/starCluster.ts",
                    "struct": "ModelInspectRequest",
                },
            }
        }

    def test_valid_fixture_loads(self):
        path = self.tmp / "payloads.json"
        path.write_text(json.dumps(self.valid()))
        self.assertEqual(guard.load_payloads(path), self.valid())

    def test_missing_and_malformed_fixtures_fail_clearly(self):
        with self.assertRaises(RuntimeError) as ctx:
            guard.load_payloads(self.tmp / "absent.json")
        self.assertIn("missing payload fixture", str(ctx.exception))

        bad = self.tmp / "bad.json"
        bad.write_text("{not json")
        with self.assertRaises(RuntimeError) as ctx:
            guard.load_payloads(bad)
        self.assertIn("not valid JSON", str(ctx.exception))

    def test_wrong_shape_fixtures_fail_clearly(self):
        cases = {
            "not-object": [],
            "empty": {},
            "section-not-object": {"inspect": []},
            "no-endpoint": {"inspect": {**self.valid()["inspect"], "endpoint": "x"}},
            "empty-payload": {"inspect": {**self.valid()["inspect"], "payload": {}}},
            "no-consumer": {
                "inspect": {
                    k: v for k, v in self.valid()["inspect"].items() if k != "rust"
                }
            },
            "no-struct": {
                "inspect": {
                    **self.valid()["inspect"],
                    "typescript": {"source": "src/types/starCluster.ts"},
                }
            },
        }
        for name, payload in cases.items():
            path = self.tmp / f"{name}.json"
            path.write_text(json.dumps(payload))
            with self.assertRaises(RuntimeError, msg=name):
                guard.load_payloads(path)


class AllowlistTests(GuardTest):
    def test_glob_and_exact_patterns_match(self):
        allowed = {"reload": {"+payload rust:reload.*": "bridge-only", "+rust reload.x": "optional"}}
        self.assertEqual(
            guard.matching_reason(allowed, "reload", "+payload rust:reload.spawnLocalBinary"),
            "bridge-only",
        )
        self.assertEqual(guard.matching_reason(allowed, "reload", "+rust reload.x"), "optional")
        self.assertIsNone(guard.matching_reason(allowed, "inspect", "+rust reload.x"))
        self.assertIsNone(guard.matching_reason(allowed, "reload", "+rust reload.y"))

    def test_load_allowlist_normalises_list_entries_as_undocumented(self):
        path = self.tmp / "allowlist.json"
        path.write_text(json.dumps({"reload": ["+rust reload.x"], "inspect": {}}))
        with unittest.mock.patch.object(guard, "ALLOWLIST_PATH", path):
            allowed = guard.load_allowlist()
        self.assertEqual(allowed["reload"], {"+rust reload.x": guard.UNDOCUMENTED})

    def test_non_object_allowlist_is_rejected(self):
        path = self.tmp / "allowlist.json"
        path.write_text(json.dumps(["+rust reload.x"]))
        with unittest.mock.patch.object(guard, "ALLOWLIST_PATH", path):
            with self.assertRaises(RuntimeError):
                guard.load_allowlist()

    def test_missing_allowlist_loads_as_empty(self):
        with unittest.mock.patch.object(guard, "ALLOWLIST_PATH", self.tmp / "absent.json"):
            self.assertEqual(guard.load_allowlist(), {})


class RealContractTests(unittest.TestCase):
    """The guard against the real silica-core and starCluster.ts sources."""

    def test_inspect_consumer_contracts(self):
        rust = guard.consumer_fields(
            "rust", guard.load_payloads()["inspect"]
        )
        self.assertEqual(set(rust), {"path", "context_length", "kv_cache_quant"})
        self.assertIn("filePath", rust["path"]["names"])
        self.assertIn("contextLength", rust["context_length"]["names"])
        self.assertEqual(rust["context_length"]["type"], "number")
        ts = guard.consumer_fields("typescript", guard.load_payloads()["inspect"])
        self.assertEqual(set(ts), {"path", "filePath"})

    def test_reload_consumer_contracts(self):
        rust = guard.consumer_fields("rust", guard.load_payloads()["reload"])
        self.assertEqual(set(rust), {"model_path", "config", "enforce_fit"})
        self.assertIn("modelPath", rust["model_path"]["names"])
        self.assertIn("tuningConfig", rust["config"]["names"])
        self.assertNotIn("spawnLocalBinary", rust["enforce_fit"]["names"])
        ts = guard.consumer_fields("typescript", guard.load_payloads()["reload"])
        self.assertEqual(
            set(ts), {"model", "modelPath", "tuningConfig", "spawnLocalBinary", "enforceFit"}
        )

    def test_findings_are_exactly_the_documented_allowlist(self):
        findings = guard.collect(guard.load_payloads())
        expected = {
            "inspect": [
                "+payload typescript:inspect.contextLength",
                "+payload typescript:inspect.kvCacheQuant",
            ],
            "reload": [
                "+payload rust:reload.spawnLocalBinary",
                "+payload typescript:reload.config",
            ],
        }
        self.assertEqual(findings, expected)
        allowed = guard.load_allowlist()
        for section, entries in findings.items():
            self.assertEqual(set(allowed[section]), set(entries), section)
            for reason in allowed[section].values():
                self.assertNotEqual(reason.strip().lower(), guard.UNDOCUMENTED)


if __name__ == "__main__":
    unittest.main()
