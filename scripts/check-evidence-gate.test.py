import importlib.util
import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / "scripts" / "check-evidence-gate.py"


def load_gate_module():
    spec = importlib.util.spec_from_file_location("check_evidence_gate", SCRIPT)
    assert spec is not None and spec.loader is not None
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


class EvidenceGateTests(unittest.TestCase):
    def test_gate_passes_and_emits_valid_jsonl(self):
        res = subprocess.run(
            [sys.executable, str(SCRIPT), "--format=jsonl", "--skip-dep-closures"],
            cwd=str(ROOT),
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
        events = [json.loads(line) for line in res.stdout.splitlines() if line.strip()]
        codes = [e["code"] for e in events]
        passed_checks = [e.get("check") for e in events if e["code"] == "GATE_CHECK_PASSED"]
        self.assertIn("GATE_CHECK_PASSED", codes)
        self.assertIn("wgsl-file-size", passed_checks)
        self.assertEqual(codes[-1], "GATE_OK")
        self.assertGreaterEqual(events[-1]["passed"], 8)

    def test_wgsl_file_size_check_enforces_limit_and_exclusions(self):
        gate = load_gate_module()
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            cases = {
                "shaders/ok.wgsl": 500,
                "shaders/too_big.wgsl": 501,
                "shaders/too_big.wgsl.part": 505,
                "target/generated.wgsl": 600,
                "web/demo/node_modules/pkg/huge.wgsl": 600,
                "apple/visionos/MapLibreVision/IndicateOverlay/vendor/huge.wgsl": 600,
            }
            for rel, nlines in cases.items():
                p = root / rel
                p.parent.mkdir(parents=True, exist_ok=True)
                p.write_text("// line\n" * nlines, encoding="utf-8")

            violations = gate.check_wgsl_file_size(root, list(cases.keys()), [])
            self.assertEqual(len(violations), 2, violations)
            self.assertTrue(any("shaders/too_big.wgsl: 501" in v for v in violations))
            self.assertTrue(any("shaders/too_big.wgsl.part: 505" in v for v in violations))


if __name__ == "__main__":
    unittest.main()
