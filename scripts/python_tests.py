#!/usr/bin/env python3
"""Run the Python unit tests of the directories given, a process per test file,
several at once.

The slow files wait on git and on scripts they start, not on each other, so
together they take about as long as the slowest. A file's output shows only
when it fails, as soon as it does and apart from the others'. A file that
neither runs nor skips a test fails: discovery would otherwise pass over a
broken one. So does a file still running after five minutes.

Usage: python_tests.py DIRECTORY...
"""
from __future__ import annotations

import os
import re
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor, as_completed
from dataclasses import dataclass
from pathlib import Path

# Enough for the slowest file to decide the time, and few enough to share the
# machine with the work admitted beside this check.
AT_ONCE = min(4, os.cpu_count() or 1)
# The slowest file takes seconds: one still running after this is stuck.
TIMEOUT = float(os.environ.get("PYTHON_TESTS_TIMEOUT", "300"))
RAN = re.compile(r"^Ran (\d+) tests? in ", re.M)
SKIPPED = re.compile(r"^OK \(.*skipped=", re.M)


@dataclass(frozen=True)
class Result:
    file: Path
    tests: int
    failure: str | None
    output: str


def run(file: Path) -> Result:
    command = [sys.executable, "-m", "unittest", "discover", "-s", str(file.parent), "-p", file.name]
    # A file, not a pipe: a process a test leaves behind would hold a pipe open.
    with tempfile.TemporaryFile() as log:
        try:
            code = subprocess.run(command, stdout=log, stderr=subprocess.STDOUT, timeout=TIMEOUT).returncode
        except subprocess.TimeoutExpired:
            code = None
        log.seek(0)
        output = log.read().decode(errors="replace")
    ran = RAN.search(output)
    tests = int(ran.group(1)) if ran else 0
    if code is None:
        failure = f"still running after {TIMEOUT:g} s"
    elif code != 0:
        failure = f"exit {code}"
    elif tests == 0 and not SKIPPED.search(output):
        failure = "ran no tests"
    else:
        failure = None
    return Result(file, tests, failure, output)


def main(directories: list[str]) -> int:
    if not directories:
        print("usage: python_tests.py DIRECTORY...", file=sys.stderr)
        return 2
    files = []
    for directory in directories:
        found = sorted(Path(directory).glob("test_*.py"))
        if not found:
            print(f"python tests: no test_*.py in {directory}", file=sys.stderr)
            return 2
        files += found
    with ThreadPoolExecutor(AT_ONCE) as pool:
        results = []
        for finished in as_completed([pool.submit(run, file) for file in files]):
            result = finished.result()
            results.append(result)
            if result.failure:
                # On stderr, as unittest reports.
                print(f"FAIL {result.file} ({result.failure})\n{result.output}", file=sys.stderr, flush=True)
    failed = sum(result.failure is not None for result in results)
    print(f"python tests: {sum(r.tests for r in results)} in {len(files)} files, {failed} files failed", file=sys.stderr)
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
