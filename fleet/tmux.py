# SPDX-License-Identifier: Apache-2.0
"""Thin wrapper around a tmux server that fleetd owns.

Every call passes ``-S <socket>``. fleetd never talks to the default tmux
server of the account, where other agents may run.
"""

from __future__ import annotations

import os
import re
import subprocess
from dataclasses import dataclass

NAME_RE = re.compile(r"^[a-z0-9][a-z0-9-]{0,39}$")

# Named keys a human may send. Anything else goes as literal text.
ALLOWED_KEYS = frozenset(
    {"Enter", "Escape", "Tab", "BSpace", "Up", "Down", "Left", "Right", "Space", "C-c", "C-d"}
)

MAX_TEXT = 4096


class TmuxError(Exception):
    pass


@dataclass(frozen=True)
class Session:
    name: str
    width: int
    height: int
    created: int
    activity: int
    pane_dead: bool
    command: str


class Tmux:
    def __init__(self, socket: str, binary: str = "tmux", timeout: float = 5.0):
        if not os.path.isabs(socket):
            raise ValueError("tmux socket must be an absolute path")
        self.socket = socket
        self.binary = binary
        self.timeout = timeout

    def _run(self, *args: str, check: bool = True) -> subprocess.CompletedProcess:
        argv = [self.binary, "-u", "-S", self.socket, *args]
        try:
            proc = subprocess.run(
                argv,
                capture_output=True,
                text=True,
                timeout=self.timeout,
                env={**os.environ, "TMUX": ""},
            )
        except subprocess.TimeoutExpired as exc:
            raise TmuxError(f"tmux timed out: {args[0]}") from exc
        if check and proc.returncode != 0:
            raise TmuxError(proc.stderr.strip() or f"tmux {args[0]} failed")
        return proc

    @staticmethod
    def check_name(name: str) -> str:
        if not NAME_RE.match(name):
            raise ValueError("session name must match [a-z0-9][a-z0-9-]{0,39}")
        return name

    @staticmethod
    def target(name: str) -> str:
        # '=' forces an exact match; ':' addresses the active window.
        return f"={Tmux.check_name(name)}:"

    def list_sessions(self) -> list[Session]:
        fmt = "\t".join(
            [
                "#{session_name}",
                "#{pane_width}",
                "#{pane_height}",
                "#{session_created}",
                "#{session_activity}",
                "#{pane_dead}",
                "#{pane_current_command}",
            ]
        )
        proc = self._run("list-panes", "-a", "-F", fmt, check=False)
        if proc.returncode != 0:
            # No server running yet means no sessions.
            return []
        seen: dict[str, Session] = {}
        for line in proc.stdout.splitlines():
            parts = line.split("\t")
            if len(parts) != 7 or parts[0] in seen:
                continue
            seen[parts[0]] = Session(
                name=parts[0],
                width=int(parts[1]),
                height=int(parts[2]),
                created=int(parts[3]),
                activity=int(parts[4]),
                pane_dead=parts[5] == "1",
                command=parts[6],
            )
        return sorted(seen.values(), key=lambda s: s.name)

    def has_session(self, name: str) -> bool:
        return self._run("has-session", "-t", self.target(name), check=False).returncode == 0

    def new_session(self, name: str, argv: list[str], width: int = 120, height: int = 36,
                    cwd: str | None = None) -> None:
        self.check_name(name)
        if self.has_session(name):
            raise TmuxError(f"session {name} exists")
        args = ["new-session", "-d", "-s", name, "-x", str(width), "-y", str(height)]
        if cwd:
            args += ["-c", cwd]
        args += ["--", *argv]
        self._run(*args)
        # Keep a dead pane visible so its last output can still be read.
        self._run("set-option", "-t", self.target(name), "remain-on-exit", "on", check=False)

    def kill_session(self, name: str) -> None:
        self._run("kill-session", "-t", self.target(name))

    def capture(self, name: str, escapes: bool = True, history: int = 0) -> str:
        args = ["capture-pane", "-p", "-t", self.target(name)]
        if escapes:
            args.append("-e")
        if history > 0:
            args += ["-S", str(-history)]
        return self._run(*args).stdout

    def send_text(self, name: str, text: str) -> None:
        if len(text) > MAX_TEXT:
            raise ValueError(f"text longer than {MAX_TEXT} characters")
        if text:
            self._run("send-keys", "-t", self.target(name), "-l", "--", text)

    def send_key(self, name: str, key: str) -> None:
        if key not in ALLOWED_KEYS:
            raise ValueError(f"key {key!r} not allowed")
        self._run("send-keys", "-t", self.target(name), key)

    def kill_server(self) -> None:
        self._run("kill-server", check=False)
