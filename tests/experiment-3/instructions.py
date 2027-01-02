"""Print the user-space instructions a process has run, once per line read on stdin.

Reading another process's counter needs CAP_PERFMON, so replay.sh starts this through sudo.
"""
import ctypes
import os
import struct
import sys
from typing import cast

libc = ctypes.CDLL(None, use_errno=True)
# perf_event_attr: PERF_TYPE_HARDWARE, PERF_COUNT_HW_INSTRUCTIONS, exclude_kernel | exclude_hv.
attr = ctypes.create_string_buffer(struct.pack("IIQQQQQ", 0, 112, 1, 0, 0, 0, 1 << 5 | 1 << 6), 112)
fd = cast(int, libc.syscall(298, attr, int(sys.argv[1]), -1, -1, 0))
if fd < 0:
    sys.exit(f"perf_event_open: {os.strerror(ctypes.get_errno())}")
for _ in sys.stdin:
    print(struct.unpack("Q", os.read(fd, 8))[0], flush=True)
