# SPDX-License-Identifier: Apache-2.0
"""One tmux server per agent.

Every call names the agent's own socket with ``-S`` and the pane host's own
configuration with ``-f``. The pane host never talks to the default tmux
server of its account and never reads a ``~/.tmux.conf``. The environment of
every tmux call is built here from scratch: nothing is inherited from the pane
host, in particular no ``TMUX*`` variable.

The output of tmux is not trusted: a program in a session can replace its own
server. Identifiers are accepted only in their expected form, outputs are
size-limited and every call has a deadline.
"""

from __future__ import annotations

import os
import re
import subprocess
from dataclasses import dataclass

from .asagent import STATE_DIR, AsAgent

CONF = os.path.join(os.path.dirname(os.path.abspath(__file__)), "tmux.conf")

AGENT_RE = re.compile(r"[a-z0-9][a-z0-9-]{0,39}")
PANE_RE = re.compile(r"%[0-9]{1,9}")
SESSION_ID_RE = re.compile(r"\$[0-9]{1,9}")
PID_RE = re.compile(r"[0-9]{1,9}")
TIME_RE = re.compile(r"[0-9]{1,12}")
PANE_REF_RE = re.compile(r"([0-9]{1,9}):(\$[0-9]{1,9}):([0-9]{1,12}):(%[0-9]{1,9})")

# Named keys the client may send. Text may not contain control characters;
# those go only through this list.
ALLOWED_KEYS = frozenset(
    {"Enter", "Escape", "Tab", "BSpace", "Up", "Down", "Left", "Right", "Space", "C-c", "C-d"}
)

MAX_TEXT = 1024
CONTROL_RE = re.compile(r"[\x00-\x1f\x7f-\x9f]")

TMUX_TIMEOUT = 3.0
MAX_OUTPUT = 512 * 1024
FIXED_PATH = "/usr/local/bin:/usr/bin:/bin"
SOCKET_NAME = "tmux.sock"


class TmuxError(Exception):
    pass


@dataclass(frozen=True)
class Pane:
    """The one pane of an agent's session, as seen right now."""

    server_pid: str
    session_id: str
    created: str
    pane_id: str
    dead: bool
    command: str

    @property
    def ref(self) -> str:
        return f"{self.server_pid}:{self.session_id}:{self.created}:{self.pane_id}"


def check_agent(name) -> str:
    if not (isinstance(name, str) and AGENT_RE.fullmatch(name)):
        raise ValueError("agent name must match [a-z0-9][a-z0-9-]{0,39}")
    return name


def check_pane(pane_id) -> str:
    if not (isinstance(pane_id, str) and PANE_RE.fullmatch(pane_id)):
        raise ValueError("bad pane id")
    return pane_id


def check_ref(ref) -> str:
    if not (isinstance(ref, str) and PANE_REF_RE.fullmatch(ref)):
        raise ValueError("paneRef must be <server-pid>:<session-id>:<created>:<pane-id>")
    return ref


def check_text(text) -> str:
    if not isinstance(text, str):
        raise ValueError("text must be a string")
    if len(text) > MAX_TEXT:
        raise ValueError(f"text longer than {MAX_TEXT} characters")
    if CONTROL_RE.search(text):
        raise ValueError("text must not contain control characters; use the key call")
    return text


class AgentTmux:
    """The tmux server of one agent, on a socket in the agent's home."""

    def __init__(self, binary: str, home: str, name: str, conf: str = CONF, timeout: float = TMUX_TIMEOUT,
                 extra_env: dict[str, str] | None = None):
        if not os.path.isabs(binary):
            raise ValueError("tmux must be given with an absolute path")
        if not os.path.isabs(home):
            raise ValueError("home must be an absolute path")
        self.binary = binary
        self.home = home
        self.name = check_agent(name)
        self.conf = conf
        self.timeout = timeout
        self.socket = os.path.join(home, STATE_DIR, SOCKET_NAME)
        self.agent = AsAgent(home)
        self.extra_env = dict(extra_env or {})

    def env(self) -> dict[str, str]:
        """The complete environment of tmux and of the session program (with the kernel's address,
        tenant and the path of the token file, when the pane host knows them)."""
        return {
            "PATH": FIXED_PATH,
            "HOME": self.home,
            "TMPDIR": os.path.join(self.home, STATE_DIR, "tmp"),
            "TMUX_TMPDIR": os.path.join(self.home, STATE_DIR),
            "LANG": "C.UTF-8",
            **self.extra_env,
        }

    def _run(self, *args: str, check: bool = True) -> subprocess.CompletedProcess:
        argv = [self.binary, "-u", "-S", self.socket, "-f", self.conf, *args]
        try:
            proc = self.agent.run(argv, self.env(), self.timeout)
        except subprocess.TimeoutExpired:
            raise TmuxError(f"tmux timed out: {args[0]}") from None
        except OSError as exc:
            raise TmuxError(f"tmux not started: {exc.strerror}") from None
        if len(proc.stdout) > MAX_OUTPUT:
            raise TmuxError("tmux output too large")
        if check and proc.returncode != 0:
            raise TmuxError(f"tmux {args[0]} failed")
        return proc

    def pane(self) -> Pane | None:
        """The active pane of the agent's session, or None if no server runs."""
        fmt = "\t".join(["#{pid}", "#{session_id}", "#{session_created}", "#{pane_id}",
                         "#{pane_dead}", "#{pane_current_command}", "#{session_name}",
                         "#{window_active}", "#{pane_active}"])
        if not os.path.lexists(self.socket):
            return None
        proc = self._run("list-panes", "-a", "-F", fmt, check=False)
        if proc.returncode != 0:
            return None
        found = None
        for line in proc.stdout.decode("utf-8", "replace").splitlines():
            parts = line.split("\t")
            if len(parts) != 9 or parts[6] != self.name or parts[7] != "1" or parts[8] != "1":
                continue
            pid, sid, created, pane_id, dead, command = parts[:6]
            if not (PID_RE.fullmatch(pid) and SESSION_ID_RE.fullmatch(sid) and TIME_RE.fullmatch(created)
                    and PANE_RE.fullmatch(pane_id) and dead in ("0", "1")):
                continue
            if found is not None:
                return None  # more than one candidate: not a server this pane host set up
            command = re.sub(r"[^\x20-\x7e]", "?", command)[:64]
            found = Pane(pid, sid, created, pane_id, dead == "1", command)
        return found

    def alive(self) -> bool:
        """Whether a tmux server answers on the agent's socket."""
        if not os.path.lexists(self.socket):
            return False
        return self._run("list-sessions", check=False).returncode == 0

    def start(self, argv: list[str], width: int = 120, height: int = 36) -> None:
        self.agent.prepare()
        self._run("new-session", "-d", "-s", self.name, "-x", str(width), "-y", str(height),
                  "-c", self.home, "--", *argv)

    def kill_server(self) -> None:
        self._run("kill-server", check=False)

    def capture(self, pane_id: str, escapes: bool = True) -> str:
        args = ["capture-pane", "-p", "-t", check_pane(pane_id)]
        if escapes:
            args.append("-e")
        return self._run(*args).stdout.decode("utf-8", "replace")

    def send_text(self, pane_id: str, text: str) -> None:
        check_text(text)
        if not text:
            return
        # tmux reads a trailing ';' of an argument as a command separator;
        # escaped like this, the ';' arrives in the pane as typed.
        if text.endswith(";"):
            text = text[:-1] + "\\;"
        self._run("send-keys", "-t", check_pane(pane_id), "-l", "--", text)

    def send_key(self, pane_id: str, key: str) -> None:
        if key not in ALLOWED_KEYS:
            raise ValueError("key not allowed")
        self._run("send-keys", "-t", check_pane(pane_id), key)
