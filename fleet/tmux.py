# SPDX-License-Identifier: Apache-2.0
"""Thin wrapper around a tmux server that fleetd owns.

Every call passes ``-S <socket>`` and ``-f <own config>``. fleetd never talks
to the default tmux server of the account, where other agents may run, and
never reads the account's ~/.tmux.conf.
"""

from __future__ import annotations

import os
import re
import subprocess
from dataclasses import dataclass

NAME_RE = re.compile(r"[a-z0-9][a-z0-9-]{0,39}")
CONF = os.path.join(os.path.dirname(os.path.abspath(__file__)), "tmux.conf")

# Named keys a human may send. Text may not contain control characters;
# those go only through this list.
ALLOWED_KEYS = frozenset(
    {"Enter", "Escape", "Tab", "BSpace", "Up", "Down", "Left", "Right", "Space", "C-c", "C-d"}
)

MAX_TEXT = 4096
CONTROL_RE = re.compile(r"[\x00-\x1f\x7f-\x9f]")


class TmuxError(Exception):
    pass


@dataclass(frozen=True)
class Session:
    name: str
    session_id: str
    pane_id: str
    server_pid: str
    width: int
    height: int
    created: int
    activity: int
    pane_dead: bool
    command: str


def check_text(text: str) -> str:
    if len(text) > MAX_TEXT:
        raise ValueError(f"text longer than {MAX_TEXT} characters")
    if CONTROL_RE.search(text):
        raise ValueError("text must not contain control characters; use the keys list")
    return text


class Tmux:
    def __init__(self, socket: str, binary: str = "tmux", timeout: float = 5.0, conf: str = CONF):
        if not os.path.isabs(socket):
            raise ValueError("tmux socket must be an absolute path")
        self.socket = socket
        self.binary = binary
        self.timeout = timeout
        self.conf = conf

    def _run(self, *args: str, check: bool = True) -> subprocess.CompletedProcess:
        argv = [self.binary, "-u", "-S", self.socket, "-f", self.conf, *args]
        env = {k: v for k, v in os.environ.items() if not k.startswith("TMUX")}
        try:
            proc = subprocess.run(argv, capture_output=True, text=True, timeout=self.timeout, env=env)
        except subprocess.TimeoutExpired as exc:
            raise TmuxError(f"tmux timed out: {args[0]}") from exc
        if check and proc.returncode != 0:
            raise TmuxError(proc.stderr.strip() or f"tmux {args[0]} failed")
        return proc

    @staticmethod
    def valid_name(name) -> bool:
        return isinstance(name, str) and NAME_RE.fullmatch(name) is not None

    @staticmethod
    def check_name(name: str) -> str:
        if not Tmux.valid_name(name):
            raise ValueError("session name must match [a-z0-9][a-z0-9-]{0,39}")
        return name

    @staticmethod
    def target(name: str) -> str:
        # '=' forces an exact match; ':' addresses the active window.
        return f"={Tmux.check_name(name)}:"

    def list_sessions(self) -> list[Session]:
        """One entry per session: its active pane in its active window.

        Sessions whose names fleetd would not create are left out."""
        fmt = "\t".join(
            [
                "#{session_name}", "#{session_id}", "#{pane_id}", "#{pane_width}", "#{pane_height}",
                "#{session_created}", "#{session_activity}", "#{pane_dead}", "#{pane_current_command}",
                "#{window_active}", "#{pane_active}", "#{pid}",
            ]
        )
        proc = self._run("list-panes", "-a", "-F", fmt, check=False)
        if proc.returncode != 0:
            return []  # no server running yet
        out: dict[str, Session] = {}
        for line in proc.stdout.splitlines():
            parts = line.split("\t")
            if len(parts) != 12 or parts[9] != "1" or parts[10] != "1" or not self.valid_name(parts[0]):
                continue
            try:
                out[parts[0]] = Session(
                    name=parts[0], session_id=parts[1], pane_id=parts[2], server_pid=parts[11],
                    width=int(parts[3]), height=int(parts[4]), created=int(parts[5]),
                    activity=int(parts[6]), pane_dead=parts[7] == "1", command=parts[8],
                )
            except ValueError:
                continue
        return sorted(out.values(), key=lambda s: s.name)

    def get(self, name: str) -> Session | None:
        return next((s for s in self.list_sessions() if s.name == name), None)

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

    def kill_session(self, name: str) -> None:
        self._run("kill-session", "-t", self.target(name))

    def capture(self, target: str, escapes: bool = True) -> str:
        """target: a session name or a pane id (%N)."""
        if not (target.startswith("%") and target[1:].isdigit()):
            target = self.target(target)
        args = ["capture-pane", "-p", "-t", target]
        if escapes:
            args.append("-e")
        return self._run(*args).stdout

    def send_text(self, pane_id: str, text: str) -> None:
        check_text(text)
        if not text:
            return
        # tmux treats a trailing ';' in an argument as a command separator.
        if text.endswith(";"):
            text = text[:-1] + "\\;"
        self._run("send-keys", "-t", self._pane(pane_id), "-l", "--", text)

    def send_key(self, pane_id: str, key: str) -> None:
        if key not in ALLOWED_KEYS:
            raise ValueError(f"key {key!r} not allowed")
        self._run("send-keys", "-t", self._pane(pane_id), key)

    @staticmethod
    def _pane(pane_id: str) -> str:
        if not (isinstance(pane_id, str) and pane_id.startswith("%") and pane_id[1:].isdigit()):
            raise ValueError("bad pane id")
        return pane_id

    def kill_server(self) -> None:
        self._run("kill-server", check=False)
