"""Signal-free tests of bounded owned process-group cleanup."""

import signal
import unittest
from unittest.mock import Mock, call, patch

import process_group


class ProcessGroupTests(unittest.TestCase):
    def setUp(self):
        self.process = Mock(pid=12345)
        self.clock = 0.0
        self.signals = []
        self.probes = []

    def sleep(self, seconds):
        self.clock += seconds

    def killpg(self, pgid, sig):
        self.assertEqual(pgid, self.process.pid)
        self.signals.append(sig)
        if sig == 0 and not self.probes.pop(0):
            raise ProcessLookupError

    def shutdown(self, probes, **kwargs):
        self.probes = list(probes)
        with (
            patch.object(process_group.os, "getpgrp", return_value=99),
            patch.object(process_group.os, "killpg", side_effect=self.killpg),
            patch.object(
                process_group.time, "monotonic", side_effect=lambda: self.clock
            ),
            patch.object(process_group.time, "sleep", side_effect=self.sleep),
        ):
            process_group.shutdown_process_group(self.process, **kwargs)

    def test_surviving_descendant_is_killed_and_disappearance_checked(self):
        self.process.poll.return_value = 0
        self.shutdown([True, False], term_timeout=0, kill_timeout=1)
        self.assertEqual(self.signals, [signal.SIGTERM, 0, signal.SIGKILL, 0])

    def test_persistent_group_raises_after_both_deadlines(self):
        with self.assertRaises(TimeoutError):
            self.shutdown([True, True], term_timeout=0, kill_timeout=0)
        self.assertEqual(self.signals, [signal.SIGTERM, 0, signal.SIGKILL, 0])

    def test_rejects_caller_group(self):
        with (
            patch.object(process_group.os, "getpgrp", return_value=self.process.pid),
            patch.object(process_group.os, "killpg") as kill,
            self.assertRaises(ValueError),
        ):
            process_group.shutdown_process_group(self.process)
        kill.assert_not_called()

if __name__ == "__main__":
    unittest.main()
