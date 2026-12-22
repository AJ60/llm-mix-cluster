#!/usr/bin/env python3
"""Verify allowlisted llama.cpp CLI flags in silica-core/src/planner/flags.rs against `llama-server --help`."""

import pathlib
import re
import shutil
import subprocess
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[1]
PLANNER_FLAGS_RS = ROOT / "silica-core" / "src" / "planner" / "flags.rs"


def extract_allowlisted_flags(source: str) -> list[str]:
    m = re.search(
        r"pub fn validate_stock_llama_cpp_flags.*?let allowed:\s*HashSet<&'static str>\s*=\s*\[(.*?)\]\s*\.into_iter\(\)",
        source,
        re.S,
    )
    if not m:
        raise RuntimeError("Could not locate allowlist in planner/flags.rs")
    return re.findall(r'"(-[^"]+)"', m.group(1))


class LlamaCliFlagsTest(unittest.TestCase):
    def test_allowlist_source_is_parseable_without_llama_server(self):
        flags = extract_allowlisted_flags(PLANNER_FLAGS_RS.read_text(encoding="utf-8"))
        self.assertTrue(flags, "allowlist must not be empty")
        self.assertIn("--rpc", flags)

    def test_allowlisted_flags_supported_by_installed_llama_server(self):
        llama_bin = shutil.which("llama-server")
        if not llama_bin:
            self.skipTest("llama-server not installed on PATH")
        proc = subprocess.run(
            [llama_bin, "--help"],
            capture_output=True,
            text=True,
            timeout=10,
            check=False,
        )
        help_text = proc.stdout + "\n" + proc.stderr
        flags = extract_allowlisted_flags(PLANNER_FLAGS_RS.read_text(encoding="utf-8"))
        self.assertTrue(flags, "allowlist must not be empty")
        missing = [
            f
            for f in flags
            if not re.search(rf"(?:^|[\s,/]){re.escape(f)}(?:$|[\s,=])", help_text, re.M)
        ]
        self.assertEqual(
            missing,
            [],
            f"Allowlisted flags missing from {llama_bin} --help: {missing}",
        )


if __name__ == "__main__":
    unittest.main()
