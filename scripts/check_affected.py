"""Run the checks a branch's changes can affect, a faster loop than the full check.

Formatting, Clippy, module_shape.py and crate_graph.py cover the whole workspace.
Run only the tests that can observe the changes. When the selection is everything,
run the submission gate itself so an unchanged tree needs only one full run.

Usage: check_affected.py [--base REF] [--dry-run]
"""
from __future__ import annotations

import argparse
import shlex
import subprocess
import sys
from pathlib import Path

import changed_paths
import check_selection

ROOT = Path(__file__).resolve().parent.parent
FULL_CHECK = ["mise", "run", "check"]


# Run on every change, whatever it selects.
ALWAYS = [
    ["cargo", "fmt", "--all", "--", "--check"],
    ["python3", "scripts/module_shape.py"],
    ["python3", "scripts/crate_graph.py"],
    ["cargo", "clippy", "--workspace", "--locked", "--all-targets", "--", "-D", "warnings"],
]


def plan(selection: check_selection.Selection) -> list[list[str]]:
    if selection.everything:
        return [FULL_CHECK]
    commands = [list(command) for command in ALWAYS]
    for suite in sorted(selection.targets.python):
        commands.append(["python3", "-m", "unittest", "discover", "-s", suite, "-p", "test_*.py"])
    if filterset := selection.nextest_filter():
        tests = ["python3", "scripts/test-environment.py", "cargo", "nextest", "run", "--workspace", "--locked"]
        if target := selection.cargo_test_target():
            tests.append(f"--test={target}")
        commands.append(tests + ["-E", filterset])
    return commands


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--base", help="compare with this revision's merge base (default: mergegate/main, origin/main or main)")
    parser.add_argument("--dry-run", action="store_true", help="print the selection and commands without running them")
    arguments = parser.parse_args()
    try:
        since, paths = changed_paths.changed(ROOT, arguments.base)
    except changed_paths.NoBase as error:
        print(f"No base revision ({error}); running every test.", file=sys.stderr)
        since, paths = None, []
        selection = check_selection.Selection(check_selection.Everything("no base revision"), check_selection.Targets(), [])
    else:
        selection = check_selection.select(ROOT, paths)
    if since:
        print(f"Changes since {since[:12]}: {len(paths)} path(s).")
    for path, reason in selection.reasons:
        print(f"  {path}: {reason}")
    commands = plan(selection)
    if selection.everything:
        print(f"Running every test: {selection.everything.reason}.")
    elif len(commands) == len(ALWAYS):
        print("No test can observe these changes. Running the workspace checks only.")
    elif not arguments.dry_run and selection.nextest_filter():
        if subprocess.run(["cargo", "nextest", "--version"], cwd=ROOT, capture_output=True).returncode:
            print("check:affected: cargo-nextest is missing. Run 'mise install'.", file=sys.stderr)
            return 1
    for command in commands:
        print("+ " + shlex.join(command), flush=True)
        if arguments.dry_run:
            continue
        status = subprocess.run(command, cwd=ROOT).returncode
        if status != 0:
            print(f"Failed: {shlex.join(command)}", file=sys.stderr)
            return status
    if not arguments.dry_run:
        if selection.everything:
            print("Full `mise run check` passed. Repeat only if the tree changes.")
        else:
            print("Affected checks passed. Run `mise run check` before submitting.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
