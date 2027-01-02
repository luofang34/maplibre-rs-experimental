#!/usr/bin/env python3
"""Warn about benchmarks that the new code makes clearly slower.

Reads the estimates criterion saved for the baselines `base`, `head` and `base-again`, run in
that order on one machine. The two base runs are the same code, so what differs between them is
the machine: a benchmark is reported only when `head` is slower than both. Slowdowns are
warnings; only missing or unreadable results fail.
"""

from __future__ import annotations

import argparse
import json
from pathlib import Path
import sys
from typing import NamedTuple

BASE_RUNS = ("base", "base-again")
HEAD_RUN = "head"
# A head median at least this many times both base medians is a slowdown.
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


def warning(message: str) -> str:
    """A GitHub Actions warning; the runner decodes these three characters again."""
    escaped = message.replace("%", "%25").replace("\r", "%0D").replace("\n", "%0A")
    return f"::warning title=Slower benchmark::{escaped}"


def compare(criterion: Path) -> list[str]:
    """One line for each benchmark that slowed down or cannot be compared, then a count."""
    head_run = read_medians(criterion, HEAD_RUN)
    if not head_run:
        raise ValueError(f"no results of a run saved as '{HEAD_RUN}' in {criterion}")
    base_runs = [read_medians(criterion, run) for run in BASE_RUNS]
    lines = []
    compared = slower = 0
    for name in sorted(set(head_run).union(*base_runs)):
        head = head_run.get(name)
        bases = [run[name] for run in base_runs if name in run]
        if head is None:
            lines.append(f"removed: {name}")
        elif not bases:
            lines.append(f"new: {name}, {show_time(head.time)}")
        elif len(bases) < len(BASE_RUNS):
            lines.append(f"not compared, a base run has no result: {name}")
        else:
            compared += 1
            if all(is_slower(head, base) for base in bases):
                slower += 1
                percent = (head.time / max(base.time for base in bases) - 1) * 100
                before = " and ".join(show_time(base.time) for base in bases)
                lines.append(
                    warning(
                        f"{name} takes at least {percent:.0f}% longer: "
                        f"{show_time(head.time)}, was {before} in the two base runs"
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
