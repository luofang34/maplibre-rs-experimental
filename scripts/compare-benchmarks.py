#!/usr/bin/env python3
"""Warn about benchmarks that the new code makes clearly slower.

Reads the estimates criterion saved for the baselines `base`, `head`, `base-again` and
`head-again`, run in that order on one machine. What differs between two runs of the same code
is the machine: a benchmark is reported only when both head runs are slower than both base runs.
Slowdowns and results that are gone are warnings. Unreadable results fail, and so does a head
run without any.
"""

from __future__ import annotations

import argparse
import json
from pathlib import Path
import sys
from typing import NamedTuple

BASE_RUNS = ("base", "base-again")
HEAD_RUNS = ("head", "head-again")
# Head medians at least this many times the base medians are a slowdown.
SLOWDOWN = 1.15


class Median(NamedTuple):
    """A median time and its confidence interval, in nanoseconds."""

    time: float
    lower: float
    upper: float


def read_medians(criterion: Path, run: str) -> dict[str, Median]:
    """The median of every benchmark saved as baseline `run`, by benchmark directory."""
    medians = {}
    for path in sorted(criterion.glob(f"**/{run}/estimates.json")):
        median = json.loads(path.read_text(encoding="utf-8"))["median"]
        interval = median["confidence_interval"]
        medians[path.parent.parent.relative_to(criterion).as_posix()] = Median(
            median["point_estimate"], interval["lower_bound"], interval["upper_bound"]
        )
    return medians


def is_slower(head: Median, base: Median) -> bool:
    return head.time >= SLOWDOWN * base.time and head.lower > base.upper


def show_time(nanoseconds: float) -> str:
    for unit, size in (("s", 1e9), ("ms", 1e6), ("µs", 1e3)):
        if nanoseconds >= size:
            return f"{nanoseconds / size:.4g} {unit}"
    return f"{nanoseconds:.4g} ns"


def warning(title: str, message: str) -> str:
    """A GitHub Actions warning; the runner decodes these three characters again."""
    escaped = message.replace("%", "%25").replace("\r", "%0D").replace("\n", "%0A")
    return f"::warning title={title}::{escaped}"


def show_times(medians: list[Median]) -> str:
    return " and ".join(show_time(median.time) for median in medians)


def compare(criterion: Path) -> list[str]:
    """One line for each benchmark that slowed down or cannot be compared, then a count."""
    base_runs, head_runs = (
        [read_medians(criterion, run) for run in runs] for runs in (BASE_RUNS, HEAD_RUNS)
    )
    for run, medians in zip(HEAD_RUNS, head_runs):
        if not medians:
            raise ValueError(f"no results of a run saved as '{run}' in {criterion}")
    lines = []
    compared = slower = 0
    for name in sorted(set().union(*base_runs, *head_runs)):
        bases = [run[name] for run in base_runs if name in run]
        heads = [run[name] for run in head_runs if name in run]
        if len(heads) < len(HEAD_RUNS):
            lines.append(
                warning("Missing benchmark", f"{name} was removed or gave no result in the new code")
            )
        elif not bases:
            lines.append(f"new: {name}, {show_times(heads)}")
        elif len(bases) < len(BASE_RUNS):
            lines.append(f"not compared, a base run has no result: {name}")
        else:
            compared += 1
            if all(is_slower(head, base) for head in heads for base in bases):
                slower += 1
                fastest_head = min(head.time for head in heads)
                percent = (fastest_head / max(base.time for base in bases) - 1) * 100
                lines.append(
                    warning(
                        "Slower benchmark",
                        f"{name} takes at least {percent:.0f}% longer: {show_times(heads)}, "
                        f"was {show_times(bases)}",
                    )
                )
    lines.append(f"benchmarks compared: {compared}, slower: {slower}")
    return lines


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("criterion", type=Path, help="Directory criterion saved its results in")
    args = parser.parse_args(argv)
    # Windows would otherwise print in a code page that lacks some of the characters.
    sys.stdout.reconfigure(encoding="utf-8")
    try:
        lines = compare(args.criterion)
    except (KeyError, OSError, ValueError) as error:
        sys.stderr.write(f"FAIL: {error!r}\n")
        return 1
    print("\n".join(lines))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
