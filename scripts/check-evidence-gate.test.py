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
    mod = importlib.util.module_from_spec(spec)
    assert spec.loader is not None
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
        self.assertIn("GATE_CHECK_PASSED", codes)
        passed_checks = {
            e["check"] for e in events if e.get("code") == "GATE_CHECK_PASSED"
        }
        self.assertIn("internal-layer-order", passed_checks)
        self.assertEqual(codes[-1], "GATE_OK")
        self.assertGreaterEqual(events[-1]["passed"], 8)

    def test_internal_layer_order_rejects_upward_and_cyclic_imports(self):
        gate = load_gate_module()
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            lib_rs = root / "maplibre/src/lib.rs"
            lib_rs.parent.mkdir(parents=True, exist_ok=True)
            lib_rs.write_text(
                "\n".join(
                    [
                        "pub use foundation::coords;",
                        "pub use engine::render;",
                        "pub use world::terrain;",
                        "pub use layers::{raster, sdf};",
                        "pub use features::input;",
                        "pub mod map;",
                        "pub mod headless;",
                    ]
                ),
                encoding="utf-8",
            )
            cases = {
                "maplibre/src/foundation/bad.rs": "use crate::render::Renderer;\n",
                "maplibre/src/engine/bad.rs": "use crate::{coords::Zoom, terrain::TerrainFrame};\n",
                "maplibre/src/world/bad.rs": "fn f() { let _ = crate::sdf::provided::DisplayPixelRatio(1.0); }\n",
                "maplibre/src/layers/bad.rs": (
                    '#[cfg(any(test, feature = "headless"))]\n'
                    "fn helper() { let _ = crate::headless::create(); }\n"
                ),
                "maplibre/src/features/bad.rs": "fn g() { crate::map::context_ops::flight::has(); }\n",
            }
            files = ["maplibre/src/lib.rs"]
            for rel, content in cases.items():
                p = root / rel
                p.parent.mkdir(parents=True, exist_ok=True)
                p.write_text(content, encoding="utf-8")
                files.append(rel)

            violations = gate.check_internal_layer_order(root, files, [])
            self.assertEqual(len(violations), len(cases), violations)
            joined = "\n".join(violations)
            self.assertIn("foundation -> engine", joined)
            self.assertIn("engine -> world", joined)
            self.assertIn("world -> layers", joined)
            self.assertIn("layers -> headless", joined)
            self.assertIn("features -> map", joined)

    def test_internal_layer_order_allows_downward_draping_and_cfg_test(self):
        gate = load_gate_module()
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            lib_rs = root / "maplibre/src/lib.rs"
            lib_rs.parent.mkdir(parents=True, exist_ok=True)
            lib_rs.write_text(
                "\n".join(
                    [
                        "pub use foundation::coords;",
                        "pub use engine::render;",
                        "pub use world::terrain;",
                        "pub use layers::{raster, sdf};",
                        "pub use features::input;",
                        "pub mod map;",
                        "pub mod headless;",
                    ]
                ),
                encoding="utf-8",
            )
            cases = {
                "maplibre/src/layers/good.rs": (
                    "use crate::{coords::Zoom, render::Renderer, terrain::TerrainFrame};\n"
                    'const DOC: &str = r#"crate::headless::ignored_in_raw_string"#;\n'
                    "// crate::headless::ignored_in_comment\n"
                    '#[cfg(all(\n    feature = "headless",\n    test\n))]\n'
                    "mod tests {\n"
                    "    use crate::headless::create;\n"
                    "}\n"
                ),
                "maplibre/src/engine/tests.rs": "use crate::headless::create;\n",
                "maplibre/src/world/tests/helper.rs": "use crate::map::Map;\n",
            }
            files = ["maplibre/src/lib.rs"]
            for rel, content in cases.items():
                p = root / rel
                p.parent.mkdir(parents=True, exist_ok=True)
                p.write_text(content, encoding="utf-8")
                files.append(rel)

            violations = gate.check_internal_layer_order(root, files, [])
            self.assertEqual(violations, [])


if __name__ == "__main__":
    unittest.main()
