"""When a full check can rule out a working Metal session."""
import unittest

from check_metal import missing_metal


class MetalReadiness(unittest.TestCase):
    def test_only_a_confirmed_empty_device_list_blocks_the_gate(self):
        self.assertTrue(missing_metal("darwin", {}, lambda: 0))
        self.assertFalse(missing_metal("darwin", {}, lambda: 2))

        def unavailable():
            raise OSError("framework unavailable")

        self.assertFalse(missing_metal("darwin", {}, unavailable))

    def test_only_query_when_ui_tests_require_a_device(self):
        def unexpected():
            self.fail("unexpected Metal probe")

        self.assertFalse(missing_metal("linux", {}, unexpected))
        env = {"ELSECALL_UI_SKIP_GOLDENS": ""}
        self.assertFalse(missing_metal("darwin", env, unexpected))
        env["ELSECALL_UI_BLESS"] = "1"
        self.assertTrue(missing_metal("darwin", env, lambda: 0))
