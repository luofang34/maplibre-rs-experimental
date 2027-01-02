#!/usr/bin/env python3
"""Unit tests for scripts/compare-benchmarks.py."""

from __future__ import annotations

import importlib.util
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

SCRIPT_PATH = Path(__file__).with_name("compare-benchmarks.py")
SPEC = importlib.util.spec_from_file_location("compare_benchmarks", SCRIPT_PATH)
assert SPEC is not None and SPEC.loader is not None
MODULE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MODULE)


def estimate(time: float, spread: float) -> dict:
    return {
        "confidence_interval": {
            "confidence_level": 0.95,
            "lower_bound": time - spread,
            "upper_bound": time + spread,
        },
        "point_estimate": time,
        "standard_error": spread / 2,
    }


class CompareBenchmarksTests(unittest.TestCase):
    def setUp(self) -> None:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.criterion = Path(directory.name)

    def save(self, name: str, run: str, time: float, spread: float = 1.0) -> None:
        """Saves one result as criterion does; only the median may decide, so the mean is far off."""
        directory = self.criterion / name / run
        directory.mkdir(parents=True)
        estimates = {
            "mean": estimate(time * 10, spread),
            "median": estimate(time, spread),
            "median_abs_dev": estimate(spread, spread / 10),
            "slope": None,
            "std_dev": estimate(spread, spread / 10),
        }
        (directory / "estimates.json").write_text(json.dumps(estimates), encoding="utf-8")

    def save_runs(
        self, name: str, base: float, head: float, base_again: float, spread: float = 1.0
    ) -> None:
        self.save(name, "base", base, spread)
        self.save(name, "head", head, spread)
        self.save(name, "base-again", base_again, spread)

    def test_clear_slowdown_warns_and_names_the_benchmark(self) -> None:
        self.save_runs("map_scene/settled_pan", 100.0, 130.0, 104.0)
        self.assertEqual(
            MODULE.compare(self.criterion),
            [
                "::warning title=Slower benchmark::map_scene/settled_pan takes at least 25%25 "
                "longer: 130 ns, was 100 ns and 104 ns in the two base runs",
                "benchmarks compared: 1, slower: 1",
            ],
        )

    def test_fifteen_percent_is_the_limit(self) -> None:
        self.save_runs("at", 100.0, 115.0, 100.0)
        self.save_runs("below", 100.0, 114.9, 100.0)
        warning, count = MODULE.compare(self.criterion)
        self.assertIn("::at takes", warning)
        self.assertEqual(count, "benchmarks compared: 2, slower: 1")

    def test_noise_does_not_warn(self) -> None:
        self.save_runs("overlapping_intervals", 100.0, 130.0, 100.0, spread=16.0)
        self.save_runs("faster", 100.0, 50.0, 100.0)
        self.assertEqual(
            MODULE.compare(self.criterion), ["benchmarks compared: 2, slower: 0"]
        )

    def test_drift_between_the_base_runs_does_not_warn(self) -> None:
        self.save_runs("machine_slowed_down", 100.0, 130.0, 128.0)
        self.save_runs("machine_sped_up", 128.0, 130.0, 100.0)
        self.assertEqual(
            MODULE.compare(self.criterion), ["benchmarks compared: 2, slower: 0"]
        )

    def test_new_and_removed_benchmarks_are_named_and_do_not_warn(self) -> None:
        self.save("new", "head", 2_500_000.0)
        self.save("removed", "base", 100.0)
        self.save("removed", "base-again", 100.0)
        self.save("stopped_early", "base", 100.0)
        self.save("stopped_early", "head", 200.0)
        self.assertEqual(
            MODULE.compare(self.criterion),
            [
                "new: new, 2.5 ms",
                "removed: removed",
                "not compared, a base run has no result: stopped_early",
                "benchmarks compared: 0, slower: 0",
            ],
        )

    def run_script(self) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            [sys.executable, str(SCRIPT_PATH), str(self.criterion)],
            capture_output=True,
            encoding="utf-8",
            check=False,
        )

    def test_a_slowdown_does_not_fail_the_job(self) -> None:
        self.save_runs("slow", 100.0, 200.0, 100.0)
        result = self.run_script()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue(result.stdout.startswith("::warning title="), result.stdout)

    def test_missing_results_fail_instead_of_passing_as_unchanged(self) -> None:
        self.save("only_base", "base", 100.0)
        result = self.run_script()
        self.assertEqual(result.returncode, 1)
        self.assertIn("no results of a run saved as 'head'", result.stderr)


if __name__ == "__main__":
    unittest.main()
