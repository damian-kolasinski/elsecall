"""Place a check on a named Mac, resolving the caller's refs before dispatch."""
from __future__ import annotations

import argparse
import os
import subprocess
import sys
from pathlib import Path

import changed_paths


def main() -> int:
    ec, task = sys.argv[1:3]
    parser = argparse.ArgumentParser(prog=f"mise run {task} --", description=__doc__, allow_abbrev=False)
    parser.add_argument("--member", required=True, action="append", help="run on this fleet member")
    if task == "check:affected":
        parser.add_argument("--base", action="append", help="compare with this revision on the caller")
        parser.add_argument("--dry-run", action="store_true", help="print the plan without building")
    args = parser.parse_args(sys.argv[3:])
    if len(args.member) != 1 or not args.member[0] or args.member[0].startswith("-"):
        parser.error("expected exactly one member name")
    member = args.member[0]
    base = None
    if task == "check:affected" and args.base is not None:
        if len(args.base) != 1 or not args.base[0] or args.base[0].startswith("-"):
            parser.error("expected exactly one base revision")
        base = args.base[0]
    if not os.access(ec, os.X_OK) or os.environ.get("ELSECALL_ADMISSION"):
        print(f"{task}: choose a member from the master with Elsecall installed, outside an existing run", file=sys.stderr)
        return 1

    # A copy carries HEAD and its upstream. Other local refs may be missing
    # or refer to different commits there. Send the actual common ancestor.
    root = Path.cwd()
    if subprocess.run(["git", "rev-parse", "--show-toplevel"], stdout=subprocess.DEVNULL).returncode:
        return 1
    has_review = subprocess.run(
        ["git", "rev-parse", "--quiet", "--verify", "mergegate/main"], stdout=subprocess.DEVNULL
    ).returncode == 0
    command = [task]
    label = "elsecall check"
    try:
        review = changed_paths.merge_base(root, "mergegate/main") if has_review else ""
        if task == "check:affected":
            command += ["--", "--base", changed_paths.merge_base(root, base)]
            label = "elsecall check affected"
            if args.dry_run:
                label = "elsecall check plan"
                command.append("--dry-run")
    except changed_paths.NoBase as error:
        print(f"{task}: no merge base for {error} on the caller. Check the revision before dispatch.", file=sys.stderr)
        return 1

    os.execv(ec, [
        ec, "run", "--label", label, f"--member={member}", "--",
        "/bin/sh", "scripts/check-member.sh", member, review, *command,
    ])


if __name__ == "__main__":
    sys.exit(main())
