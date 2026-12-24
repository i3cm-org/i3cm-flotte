# SPDX-License-Identifier: Apache-2.0
"""What the black-box tests of the protocol cannot arrange: a process of an agent that the pane host
may not end. The tests load ``asagent.py`` by its path (environment variable ASAGENT) and end only
processes they started themselves."""

import importlib.util
import os
import shutil
import subprocess
import tempfile
import time
import unittest
from unittest import mock

PATH = os.environ.get("ASAGENT", "/opt/i3cm-flotte/panehost/asagent.py")
spec = importlib.util.spec_from_file_location("asagent", PATH)
asagent = importlib.util.module_from_spec(spec)
spec.loader.exec_module(asagent)


class EndProcesses(unittest.TestCase):
    def setUp(self):
        self.home = tempfile.mkdtemp(prefix="home")
        self.addCleanup(shutil.rmtree, self.home, True)
        self.kill = os.kill
        self.foreign = set()

    def sleeper(self, seconds="60") -> subprocess.Popen:
        """A process that stands in the home."""
        p = subprocess.Popen(["sleep", seconds], cwd=self.home, stdin=subprocess.DEVNULL)
        self.addCleanup(p.wait)
        self.addCleanup(p.kill)
        return p

    def end(self, **kw):
        def kill(pid, sig):
            if pid in self.foreign:
                raise PermissionError(1, "Operation not permitted")
            self.kill(pid, sig)

        with mock.patch.object(asagent.os, "kill", kill):
            asagent.AsAgent(self.home).end_processes(**kw)

    def test_a_process_of_another_account_is_waited_for_in_vain(self):
        own, other = self.sleeper(), self.sleeper()
        self.foreign.add(other.pid)
        start = time.monotonic()
        with self.assertRaisesRegex(asagent.AgentFileError, "another account"):
            self.end(timeout=1.0, grace=0.3)
        self.assertLess(time.monotonic() - start, 5, "the wait has an end")
        self.assertIsNotNone(own.wait(5), "the others are ended all the same")
        self.assertIsNone(other.poll())

    def test_it_may_end_by_itself(self):
        other = self.sleeper("0.7")
        self.foreign.add(other.pid)
        self.end(timeout=10.0)
        self.assertIsNotNone(other.wait(5))

    def test_a_shell_in_the_home_is_ended_and_one_beside_it_is_not(self):
        inside = self.sleeper()
        beside = subprocess.Popen(["sleep", "60"], cwd=os.path.dirname(self.home), stdin=subprocess.DEVNULL)
        self.addCleanup(beside.wait)
        self.addCleanup(beside.kill)
        self.end()
        self.assertIsNotNone(inside.wait(5))
        self.assertIsNone(beside.poll())


if __name__ == "__main__":
    unittest.main()
