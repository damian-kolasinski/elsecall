#!/usr/bin/env python3
"""Run test processes without the enclosing consumer's Elsecall controls."""
import os
import sys

UI_GOLDENS = {"ELSECALL_UI_SKIP_GOLDENS", "ELSECALL_UI_BLESS"}
# Most tests spend their time waiting for real timers and services, not
# computing: one per core, nextest's default, leaves a 10-core Mac half idle.
TESTS_PER_CORE = 2

environment = {
    k: v
    for k, v in os.environ.items()
    if k in UI_GOLDENS or (k != "ELSECALL" and not k.startswith("ELSECALL_"))
}
# CI's small runners keep nextest's default.
if "CI" not in environment:
    environment.setdefault("NEXTEST_TEST_THREADS", str(TESTS_PER_CORE * (os.cpu_count() or 1)))

os.execvpe(sys.argv[1], sys.argv[1:], environment)
