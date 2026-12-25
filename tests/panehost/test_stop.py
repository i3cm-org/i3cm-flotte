# SPDX-License-Identifier: Apache-2.0
"""What the black-box tests of the protocol meet only by chance: SIGTERM or SIGINT at a moment at which an
exception from its handler would be swallowed. The tests run the pane host's own command line in a
program that sends itself the signal at that moment. The package is taken from the directory in the
environment variable PANEHOST_DIR."""

import array
import fcntl
import os
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import termios
import threading
import time
import unittest
from unittest import mock

DIR = os.environ.get("PANEHOST_DIR", "/opt/i3cm-flotte")
sys.path.insert(0, DIR)
from panehost import panehost  # noqa: E402


def waiting_in(pipe) -> int:
    """How many bytes lie in a pipe unread."""
    n = array.array("i", [0])
    fcntl.ioctl(pipe, termios.FIONREAD, n)
    return n[0]


START = f"""
import os, signal, sys, threading, time
sys.path.insert(0, {DIR!r})
from panehost import panehost
from panehost.__main__ import main

def end():
    os.kill(os.getpid(), signal.Signals[os.environ["END_WITH"]])
    time.sleep(0.05)
"""

# The object is cleaned up in the main thread: Python prints and drops an exception from there.
IN_A_FINALIZER = START + """
class Cleaned:
    def __del__(self):
        end()

def verify_request(self, request, client_address):
    Cleaned()
    return True

panehost.Server.verify_request = verify_request
sys.exit(main())
"""

# The request is answered and its slot is free before the main thread is back from starting its thread.
AFTER_THE_THREAD = START + """
start = threading.Thread.start

def start_and_end(self):
    start(self)
    self.join()
    if threading.current_thread() is threading.main_thread():
        end()

threading.Thread.start = start_and_end
sys.exit(main())
"""

# A thread writes to the log without end, once the pane host listens.
WHILE_LOGGING = START + """
def init(self, *args, _init=panehost.PaneHost.__init__, **kwargs):
    _init(self, *args, **kwargs)
    def write():
        while not os.path.exists(sys.argv[2]):
            time.sleep(0.01)
        while True:
            self.log("x" * 100)
    threading.Thread(target=write, daemon=True).start()

panehost.PaneHost.__init__ = init
sys.exit(main())
"""


class Ending(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.mkdtemp(prefix="stop")
        self.addCleanup(shutil.rmtree, self.tmp, True)
        self.path = os.path.join(self.tmp, "ph.sock")

    def ends(self, program):
        for name in ("SIGTERM", "SIGINT"):
            with self.subTest(signal=name):
                self.ends_with(name, program)

    def ends_with(self, name, program):
        homes = os.path.join(self.tmp, "homes")
        os.makedirs(homes, 0o700, exist_ok=True)
        with open(os.path.join(self.tmp, "log"), "w+", encoding="utf-8") as log:
            p = subprocess.Popen([sys.executable, "-I", "-B", "-c", program, "--socket", self.path,
                                  "--homes", homes], stdout=log, stderr=subprocess.STDOUT,
                                 env={**os.environ, "END_WITH": name})
            self.addCleanup(p.wait)
            self.addCleanup(p.kill)
            until = time.monotonic() + 8
            while True:
                try:
                    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as s:
                        s.settimeout(5)
                        s.connect(self.path)
                        s.sendall(b"GET /v1/health HTTP/1.0\r\n\r\n")
                        s.recv(1024)
                    break
                except (FileNotFoundError, ConnectionRefusedError):
                    self.assertLess(time.monotonic(), until, "the pane host did not come up")
                    time.sleep(0.05)
            try:
                code = p.wait(5)
            except subprocess.TimeoutExpired:
                code = "runs on"
            log.seek(0)
            printed = log.read()
        self.assertEqual(code, 0, printed)
        self.assertNotIn("Traceback", printed)

    def test_a_signal_in_a_finalizer(self):
        self.ends(IN_A_FINALIZER)

    def test_a_signal_after_the_thread_of_a_request_ended(self):
        self.ends(AFTER_THE_THREAD)

    def test_a_signal_while_a_thread_is_writing_to_the_log(self):
        # nobody reads the log: once the pipe is full the thread is in the middle of a line for good
        homes = os.path.join(self.tmp, "homes")
        os.makedirs(homes, 0o700)
        with subprocess.Popen([sys.executable, "-I", "-B", "-c", WHILE_LOGGING, "--socket", self.path, "--homes", homes],
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE) as p:
            self.addCleanup(p.kill)
            until, before, now = time.monotonic() + 8, -1, 0
            while not (os.path.exists(self.path) and now == before > 4096):
                self.assertLess(time.monotonic(), until, "the pipe did not fill")
                time.sleep(0.3)
                before, now = now, waiting_in(p.stdout)
            p.send_signal(signal.SIGTERM)
            try:
                code = p.wait(5)
            except subprocess.TimeoutExpired:
                p.kill()
                code = "runs on"
            self.assertEqual(code, 0, p.stderr.read())


class Slots(unittest.TestCase):
    """The number of connections served at a time stays right when starting a thread fails."""

    def setUp(self):
        tmp = tempfile.mkdtemp(prefix="slots")
        self.addCleanup(shutil.rmtree, tmp, True)
        self.server = panehost.Server(os.path.join(tmp, "ph.sock"), None, max_connections=1)
        self.addCleanup(self.server.server_close)
        self.request, other = socket.socketpair()
        self.addCleanup(self.request.close)
        other.close()

    def free(self) -> bool:
        return self.server._slots.acquire(blocking=False)

    def test_a_thread_that_does_not_start_gives_its_slot_back(self):
        with mock.patch.object(threading.Thread, "start", side_effect=RuntimeError("can't start new thread")):
            with self.assertRaisesRegex(RuntimeError, "new thread"):
                self.server.process_request(self.request, "")
        self.assertTrue(self.free())

    def test_an_interrupt_after_the_thread_ended_stays_an_interrupt(self):
        start = threading.Thread.start

        def interrupted(thread):
            start(thread)
            thread.join()
            raise KeyboardInterrupt

        with mock.patch.object(threading.Thread, "start", interrupted):
            with self.assertRaises(KeyboardInterrupt):
                self.server.process_request(self.request, "")
        self.assertTrue(self.free())
        self.assertFalse(self.free(), "released once")


if __name__ == "__main__":
    unittest.main()
