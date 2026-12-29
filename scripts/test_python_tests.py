"""Tests for python_tests.py, run as the check runs it."""
from __future__ import annotations

import os
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path

SCRIPT = Path(__file__).with_name("python_tests.py")
CASE = "import unittest\nclass Case(unittest.TestCase):\n    def test_it(self):\n        {}\n"


class Running(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)

    def write(self, name: str, text: str) -> None:
        path = self.root / name
        path.parent.mkdir(exist_ok=True)
        path.write_text(text)

    def run_script(self, *directories: str, **environment: str) -> subprocess.CompletedProcess:
        return subprocess.run(
            [sys.executable, str(SCRIPT), *directories],
            cwd=self.root,
            capture_output=True,
            text=True,
            env=os.environ | environment,
        )

    def test_every_file_of_every_directory_runs(self):
        self.write("one/test_a.py", CASE.format("open('a', 'w').close()"))
        self.write("one/test_b.py", CASE.format("open('b', 'w').close()"))
        self.write("two/test_a.py", CASE.format("open('c', 'w').close()"))
        done = self.run_script("one", "two")
        self.assertEqual((done.returncode, done.stderr), (0, "python tests: 3 in 3 files, 0 files failed\n"))
        self.assertTrue(all((self.root / name).exists() for name in "abc"))

    def test_a_failure_fails_the_run_and_shows_only_its_own_output(self):
        self.write("one/test_bad.py", CASE.format("self.fail('the reason')"))
        self.write("one/test_good.py", CASE.format("print('quiet')"))
        done = self.run_script("one")
        self.assertEqual(done.returncode, 1)
        self.assertIn("FAIL one/test_bad.py", done.stderr)
        self.assertIn("the reason", done.stderr)
        self.assertNotIn("quiet", done.stderr)

    def test_a_file_that_cannot_load_or_holds_no_test_fails(self):
        self.write("one/test_broken.py", "import nothing_by_this_name\n")
        self.write("two/test_empty.py", "")
        for directory in ("one", "two"):
            self.assertEqual(self.run_script(directory).returncode, 1, directory)

    def test_a_file_that_skips_every_test_passes(self):
        skip = "import unittest\nclass Case(unittest.TestCase):\n    @classmethod\n    def setUpClass(cls):\n        raise unittest.SkipTest('not here')\n    def test_it(self):\n        pass\n"
        self.write("one/test_skip.py", skip)
        done = self.run_script("one")
        self.assertEqual(done.returncode, 0, done.stderr)

    def test_a_stuck_file_is_named_and_hides_no_other_failure(self):
        self.write("one/test_bad.py", CASE.format("self.fail('the reason')"))
        self.write("one/test_stuck.py", CASE.format("__import__('time').sleep(60)"))
        done = self.run_script("one", PYTHON_TESTS_TIMEOUT="2")
        self.assertEqual(done.returncode, 1)
        self.assertIn("the reason", done.stderr)
        self.assertIn("FAIL one/test_stuck.py (still running after 2 s)", done.stderr)

    def test_a_process_a_test_leaves_behind_does_not_hold_up_the_run(self):
        self.write("one/test_leaves.py", CASE.format("__import__('subprocess').Popen(['sleep', '20'])"))
        started = time.monotonic()
        self.assertEqual(self.run_script("one").returncode, 0)
        self.assertLess(time.monotonic() - started, 15)

    def test_a_directory_without_tests_is_refused(self):
        (self.root / "none").mkdir()
        self.assertEqual(self.run_script("none").returncode, 2)


if __name__ == "__main__":
    unittest.main()
