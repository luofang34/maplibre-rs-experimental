#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"

exec python3 - "$ROOT_DIR" "$@" <<'PY'
import argparse
import json
import shutil
import subprocess
import sys
from pathlib import Path


def parse_args(argv):
    p = argparse.ArgumentParser(
        prog="prepare-phase-audit.sh",
        description="Assemble a compact read-only phase-boundary audit bundle.",
    )
    p.add_argument("--prev", default="origin/main", help="Previous commit/ref (default: origin/main)")
    p.add_argument("--head", default="HEAD", help="Target ref or WORKTREE (default: HEAD)")
    p.add_argument("--verify-json", default="", help="Path to verify-phase.sh JSON output")
    p.add_argument("--arena-dir", default="/Users/fangluo/maplibre-rs-arena", help="Path to maplibre-rs-arena")
    p.add_argument("--out-dir", default="/tmp/phase-audit-bundle", help="Directory to write bundle")
    return p.parse_args(argv)


def git(root: Path, *args: str) -> str:
    return subprocess.check_output(
        ["git", "--no-optional-locks", "-C", str(root), *args],
        text=True,
        stderr=subprocess.DEVNULL,
    )


def line_count(text: str) -> int:
    if not text:
        return 0
    return len(text.split("\n")) - (1 if text.endswith("\n") else 0)


def main() -> int:
    root = Path(sys.argv[1]).resolve()
    args = parse_args(sys.argv[2:])
    out_dir = Path(args.out_dir).resolve()
    out_dir.mkdir(parents=True, exist_ok=True)

    if args.head == "WORKTREE":
        diff_patch = git(root, "diff", "--no-renames", args.prev)
        changed_raw = git(root, "diff", "--no-renames", "--name-only", "--diff-filter=AM", "-z", args.prev, "--")
        untracked = git(root, "ls-files", "--others", "--exclude-standard", "-z").split("\0")
        paths = [p for p in (changed_raw.split("\0") + untracked) if p]
    else:
        diff_patch = git(root, "diff", "--no-renames", f"{args.prev}..{args.head}")
        changed_raw = git(
            root, "diff", "--no-renames", "--name-only", "--diff-filter=AM", "-z", f"{args.prev}..{args.head}", "--"
        )
        paths = [p for p in changed_raw.split("\0") if p]

    # Deduplicate preserving order
    paths = list(dict.fromkeys(paths))
    (out_dir / "diff.patch").write_text(diff_patch, encoding="utf-8")

    margins = []
    mod_rs_violations = []
    for rel in sorted(paths):
        if Path(rel).name == "mod.rs":
            mod_rs_violations.append(rel)
        if not rel.endswith(".rs"):
            continue
        if args.head == "WORKTREE":
            p = root / rel
            if not p.is_file():
                continue
            lines = line_count(p.read_text(encoding="utf-8", errors="replace"))
        else:
            try:
                content = git(root, "show", f"{args.head}:{rel}")
                lines = line_count(content)
            except subprocess.CalledProcessError:
                continue
        try:
            prev_content = git(root, "show", f"{args.prev}:{rel}")
            prev_lines = line_count(prev_content)
        except subprocess.CalledProcessError:
            prev_lines = None
        margins.append(
            {
                "path": rel,
                "prevLines": prev_lines,
                "lines": lines,
                "marginTo500": 500 - lines,
                "ok": lines <= 500 or (prev_lines is not None and lines <= prev_lines),
            }
        )

    margins.sort(key=lambda x: x["marginTo500"])
    file_margin_report = {
        "prevRef": args.prev,
        "headRef": args.head,
        "rustFilesChanged": len(margins),
        "modRsViolations": mod_rs_violations,
        "overLimitOrGrownOver500": [m for m in margins if not m["ok"]],
        "tightestMargins": margins[:25],
    }
    (out_dir / "file_length_margins.json").write_text(
        json.dumps(file_margin_report, indent=2) + "\n", encoding="utf-8"
    )

    if args.verify_json and Path(args.verify_json).is_file():
        shutil.copy2(args.verify_json, out_dir / "verify_phase.json")

    arena_reports = Path(args.arena_dir) / "reports"
    copied = []
    for src_name, dst_name in [
        ("latest-web-parity.json", "arena_parity_web.json"),
        ("latest-native-parity.json", "arena_parity_native.json"),
        ("latest-web-abba.md", "arena_web_abba.md"),
        ("latest-matrix.md", "arena_native_matrix.md"),
    ]:
        src = arena_reports / src_name
        if src.is_file():
            shutil.copy2(src, out_dir / dst_name)
            copied.append(dst_name)

    prompt = f"""# Phase-Boundary Read-Only Audit

You are a read-only phase-boundary auditor.
Inspect **ONLY** the files inside `{out_dir}`:
- `diff.patch`
- `file_length_margins.json`
- `verify_phase.json` (if present)
- `arena_parity_web.json`, `arena_parity_native.json`, `arena_web_abba.md`, `arena_native_matrix.md` (copied: {", ".join(copied) or "none"})

Do NOT read unrelated workspace source files unless explicitly checking a line cited in `diff.patch`.
Verify all four criteria and return ONLY a single fenced JSON object matching:
```json
{{
  "approved": true,
  "fileLengthMargins": {{ "ok": true, "tightestFiles": [], "modRsCount": 0, "notes": "" }},
  "panicSafety": {{ "ok": true, "panicSites": 0, "panicLimit": 0, "diffHasUnwrapExpectPanic": false, "notes": "" }},
  "parityGate": {{ "webPassed": true, "nativePassed": true, "failures": [], "notes": "" }},
  "speedupVerification": {{ "genuineSpeedup": true, "regressions": [], "notes": "" }},
  "blockers": []
}}
```
"""
    (out_dir / "AUDIT_PROMPT.md").write_text(prompt, encoding="utf-8")
    print(json.dumps({"outDir": str(out_dir), "rustFilesChanged": len(margins), "copiedReports": copied}))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
PY
