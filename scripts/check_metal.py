"""Stop a full macOS check early when the UI tests cannot render."""
from __future__ import annotations

import os
import sys
from typing import Callable, Mapping


def device_count() -> int:
    """Use the same Metal enumeration as the golden tests, without a build."""
    import ctypes

    metal = ctypes.CDLL("/System/Library/Frameworks/Metal.framework/Metal")
    cf = ctypes.CDLL("/System/Library/Frameworks/CoreFoundation.framework/CoreFoundation")
    metal.MTLCopyAllDevices.restype = ctypes.c_void_p
    cf.CFArrayGetCount.argtypes = [ctypes.c_void_p]
    cf.CFArrayGetCount.restype = ctypes.c_long
    cf.CFRelease.argtypes = [ctypes.c_void_p]
    cf.CFRelease.restype = None
    devices = metal.MTLCopyAllDevices()
    if not devices:
        return 0
    try:
        return cf.CFArrayGetCount(devices)
    finally:
        cf.CFRelease(devices)


def missing_metal(platform: str, environ: Mapping[str, str], count: Callable[[], int]) -> bool:
    if platform != "darwin" or ("ELSECALL_UI_SKIP_GOLDENS" in environ and "ELSECALL_UI_BLESS" not in environ):
        return False
    try:
        return count() == 0
    except (ImportError, OSError, AttributeError):
        # If Python cannot query Metal, leave the decision to the tests.
        return False


if __name__ == "__main__" and missing_metal(sys.platform, os.environ, device_count):
    sys.exit(
        "check: Metal reported no devices in this session. Run in a desktop terminal with Metal, "
        "or from the fleet master use 'mise run check -- --member NAME' with a trusted Mac that has Metal."
    )
