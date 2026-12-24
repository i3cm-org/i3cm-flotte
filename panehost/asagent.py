# SPDX-License-Identifier: Apache-2.0
"""Everything the pane host does with an agent's things goes through here.

That is every tmux call for the agent, and every file access inside the
agent's home: preparing it, the wake file, deleting its content. The pane
host itself only creates the empty home and removes the empty directory
afterwards.

In this version all of it runs in the pane host's own process, under its own
uid. When agents get uids of their own, this is the one place that runs these
steps in a child process under the agent's uid and gid instead.
"""

from __future__ import annotations

import os
import shutil
import signal
import stat
import subprocess
import time

STATE_DIR = ".i3cm-flotte"
WAKE_FILE = "wake"


class AgentFileError(Exception):
    pass


class AsAgent:
    def __init__(self, home: str):
        if not os.path.isabs(home):
            raise ValueError("home must be an absolute path")
        self.home = home

    def run(self, argv: list[str], env: dict[str, str], timeout: float,
            input: bytes | None = None) -> subprocess.CompletedProcess:
        """Run a program for the agent, in its home, with exactly ``env``; ``input`` (a secret such
        as a code) goes only to its standard input, never to its arguments, environment or a file.
        After ``timeout`` the program is killed."""
        if input is None:
            return subprocess.run(argv, capture_output=True, timeout=timeout, env=env, cwd=self.home,
                                  stdin=subprocess.DEVNULL)
        return subprocess.run(argv, capture_output=True, timeout=timeout, env=env, cwd=self.home,
                              input=input)

    def prepare(self) -> None:
        """The pane host's directory in the home, with a private temporary directory."""
        for path in (os.path.join(self.home, STATE_DIR), os.path.join(self.home, STATE_DIR, "tmp")):
            try:
                os.mkdir(path, 0o700)
            except FileExistsError:
                if not stat.S_ISDIR(os.lstat(path).st_mode):
                    raise AgentFileError(f"{os.path.basename(path)} in the home is not a directory") from None

    def touch_wake(self) -> None:
        """Create the wake file; never follow a link, never block on a FIFO."""
        try:
            dirfd = os.open(os.path.join(self.home, STATE_DIR), os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
        except OSError:
            raise AgentFileError("no state directory in the home") from None
        try:
            fd = os.open(WAKE_FILE, os.O_WRONLY | os.O_CREAT | os.O_NOFOLLOW | os.O_NONBLOCK, 0o600,
                         dir_fd=dirfd)
            try:
                if not stat.S_ISREG(os.fstat(fd).st_mode):
                    raise AgentFileError("the wake file is not a regular file")
            finally:
                os.close(fd)
        except OSError:
            raise AgentFileError("the wake file cannot be created") from None
        finally:
            os.close(dirfd)

    def _processes(self) -> set[int]:
        """The agent's processes: ``HOME`` is its home, or they stand in it, or one of these started
        them. This also finds them once the home is deleted."""
        home = os.fsencode(os.path.realpath(self.home))
        homes = {b"HOME=" + os.fsencode(self.home), b"HOME=" + home}
        found, children = set(), {}
        for name in os.listdir("/proc"):
            if not name.isdigit() or int(name) == os.getpid():
                continue
            try:
                with open(f"/proc/{name}/stat", "rb") as fh:
                    # the name in parentheses may hold anything; the state and the parent follow it
                    state, parent = fh.read().rpartition(b")")[2].split()[:2]
                if state in (b"Z", b"X"):
                    continue
                children.setdefault(int(parent), set()).add(int(name))
                with open(f"/proc/{name}/environ", "rb") as fh:
                    environ = fh.read().split(b"\0")
                cwd = os.readlink(os.fsencode(f"/proc/{name}/cwd"))
            except (FileNotFoundError, ProcessLookupError, PermissionError):
                continue  # ended meanwhile, or not of this account
            if homes.intersection(environ) or (cwd + b"/").startswith(home + b"/") or cwd == home + b" (deleted)":
                found.add(int(name))
        more = list(found)
        while more:
            new = children.get(more.pop(), set()) - found
            found |= new
            more.extend(new)
        return found

    def end_processes(self, timeout: float = 5.0, grace: float = 1.0) -> None:
        """End whatever still runs for the agent: asked first, killed after ``grace`` seconds. One
        that runs under another account cannot be ended from here: it counts as still running, and
        the others are ended all the same."""
        start = time.monotonic()
        foreign = False
        while pids := self._processes():
            passed = time.monotonic() - start
            if passed > timeout:
                raise AgentFileError("a process of the agent runs under another account and did not end"
                                     if foreign else "a process of the agent did not end")
            foreign = False
            for pid in pids:
                try:
                    os.kill(pid, signal.SIGTERM if passed < grace else signal.SIGKILL)
                except ProcessLookupError:
                    pass
                except PermissionError:
                    foreign = True
            time.sleep(0.1)

    def wipe(self) -> None:
        """Delete everything inside the home, never following links out of it."""
        with os.scandir(self.home) as entries:
            for entry in entries:
                if entry.is_dir(follow_symlinks=False):
                    shutil.rmtree(entry.path)
                else:
                    os.unlink(entry.path)
