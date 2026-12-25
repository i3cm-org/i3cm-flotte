# SPDX-License-Identifier: Apache-2.0
"""The pane host: one tmux server per agent, sessions only from fixed profiles.

The pane host listens on a Unix socket and speaks HTTP/1.0 with JSON, one
request per connection. Its only client is the fleet's control program; access
is the file mode of the socket (owner and one shared group). It never takes a
command line, a path or an environment from its client, checks every argument
itself, and opens no network connection itself.

Before an agent's program starts, the pane host lets the agent register its
pane with the kernel: it runs ``register.py`` for the agent (in the agent's
home, with the agent's environment), which links the agent's session to the
agent's own account with the agent's own token. The client gives only the
kernel's ids of the session and of the account; the pane host never reads the
token and never gets it in an answer.

``PUT /v1/agents/{agent}/redeem-code`` makes the agent's home and slot as a
start does and runs ``enroll.py`` for the agent with the code on its standard
input only (never in its arguments, environment or a file). ``via`` names the
way the account redeems: ``kernel`` runs the enroller against the configured
kernel; ``gateway`` is refused, as this version has no gateway setting. The
answer is the enroller's exit code, or 124 when it did not end within 30 s
and was killed (then the outcome is open: the code may have been redeemed at
the kernel and the token lost); it never holds the code or the token.

A redemption is carried out only while the client still waits for it. The
request names when the client made it (``issuedAt``) and until when it may
start (``notAfter``), both in milliseconds since the epoch by the clock the
client and the pane host share (they run on one machine). Under the agent's
lock, before anything is made, the pane host refuses a request whose
``notAfter`` has passed (409 ``stale``) and one made before the agent was last
removed (409 ``removed``). Removing an agent takes the same lock and notes the
time first, so a redemption either ends before the removal, which then wipes
its token with the home, or is refused after it: a request left over in the
socket while the pane host was held never puts a token in a removed home.

Every call that touches a pane names the agent and the ``paneRef`` the caller
last saw: ``<server-pid>:<session-id>:<created>:<pane-id>``. If the agent's
pane is no longer that pane (the session was restarted), the call fails with
409 ``pane_changed`` and nothing is typed or read. The check and the action run
under the agent's lock, so they form one step for the pane host.
"""

from __future__ import annotations

import json
import os
import queue
import re
import shutil
import subprocess
import sys
import socketserver
import stat
import threading
import time
from concurrent.futures import ThreadPoolExecutor
from http.server import BaseHTTPRequestHandler
from urllib.parse import parse_qs, unquote, urlsplit

from . import __version__
from .state import classify, sanitize_screen, strip_ansi
from .asagent import AgentFileError, AsAgent
from .tmux import (AGENT_RE, ALLOWED_KEYS, AgentTmux, Pane, TmuxError, check_agent, check_pane, check_ref,
                   check_text)

MAX_BODY = 64 * 1024
MAX_CONNECTIONS = 16
MAX_AGENTS_LIMIT = 20          # a person sponsors at most 20 agent accounts of one module
ID_RE = re.compile(r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}")
SERVER_RE = re.compile(r"https?://[!-~]{1,200}")
TENANT_RE = re.compile(r"[A-Za-z0-9][A-Za-z0-9._-]{0,99}")
REGISTER = os.path.join(os.path.dirname(os.path.abspath(__file__)), "register.py")
REGISTER_TIMEOUT = 10.0        # how long the start of the agent's program waits for the registration
REGISTER_LIVES = 300.0         # it goes on beside the program, while the session is held, for so long
ENROLL = os.path.join(os.path.dirname(os.path.abspath(__file__)), "enroll.py")
ENROLL_TIMEOUT = 30.0
ENROLL_KILLED = 124            # the enroller did not end within its time: the outcome is open, not a refusal
CODE_RE = re.compile(r"[!-~]{1,512}")
REDEEM_WINDOW_MAX_MS = 60_000  # notAfter is at most this long after issuedAt
REMOVED_KEEP_MS = 10 * 60_000  # how long the time of a removal is kept (longer than any window)
VIAS = ("kernel", "gateway")
JOINED_RE = re.compile(r"joined=(true|false)")
REGISTER_REASONS = ("no_token", "unreachable", "refused")
DEFAULT_MAX_AGENTS = 10
REQUEST_TIMEOUT = 10
MAX_PROFILES = 32
MAX_DESC = 200
MAX_DRAIN = 128 * 1024        # a refused body is read and dropped up to this size
REGISTRY_DIR = ".panehost"
REGISTRY_FILE = "slots.json"


def _say(line: dict) -> None:
    """Write one line of the log. Not with ``print``: a request's thread that writes as the pane host
    ends would hold the lock of ``sys.stdout``, and Python then aborts instead of ending."""
    data = (json.dumps(line) + "\n").encode()
    while data:
        data = data[os.write(1, data):]


def _now() -> str:
    return time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())


def _now_ms() -> int:
    return int(time.time() * 1000)


def _is_int(value) -> bool:
    return isinstance(value, int) and not isinstance(value, bool)


class Rejected(Exception):
    """A refused call: HTTP status, error code, description."""

    def __init__(self, status: int, error: str, description: str):
        super().__init__(description)
        self.status = status
        self.error = error
        self.description = description


def load_profiles(path: str) -> dict[str, dict]:
    """Profiles are fixed when the pane host starts; no call can add or change one.

    ``{pkgdir}`` in an argument stands for the directory of this package."""
    with open(path, encoding="utf-8") as fh:
        raw = json.load(fh)
    if not isinstance(raw, dict) or not raw or len(raw) > MAX_PROFILES:
        raise ValueError(f"profiles: an object with 1 to {MAX_PROFILES} entries")
    pkgdir = os.path.dirname(os.path.abspath(__file__))
    out = {}
    for name, prof in raw.items():
        check_agent(name)
        argv = prof.get("argv") if isinstance(prof, dict) else None
        desc = prof.get("description", "") if isinstance(prof, dict) else None
        if not (isinstance(argv, list) and argv and all(isinstance(a, str) for a in argv)):
            raise ValueError(f"profile {name}: argv must be a non-empty list of strings")
        if not isinstance(desc, str):
            raise ValueError(f"profile {name}: description must be a string")
        argv = [a.replace("{pkgdir}", pkgdir) for a in argv]
        if not os.path.isabs(argv[0]):
            raise ValueError(f"profile {name}: the program must be an absolute path")
        out[name] = {"argv": argv, "description": desc[:MAX_DESC]}
    return out


class PaneHost:
    def __init__(self, homes: str, profiles: dict[str, dict], tmux: str, max_agents: int = DEFAULT_MAX_AGENTS,
                 log=None, kernel: str = "", tenant: str = ""):
        if not (1 <= max_agents <= MAX_AGENTS_LIMIT):
            raise ValueError(f"max agents must be 1 to {MAX_AGENTS_LIMIT}")
        if not os.path.isabs(homes):
            raise ValueError("homes must be an absolute path")
        kernel = kernel.rstrip("/")
        if kernel and not SERVER_RE.fullmatch(kernel):
            raise ValueError("kernel must be an http(s) address")
        if tenant and not TENANT_RE.fullmatch(tenant):
            raise ValueError("tenant must be a plain name")
        self.kernel = kernel
        self.tenant = tenant
        self.homes = homes
        self.profiles = profiles
        self.tmux = tmux
        self.max_agents = max_agents
        self.log = log or (lambda msg: _say({"ts": _now(), "event": msg}))
        self._lock = threading.Lock()                 # guards the registry
        self._agent_locks: dict[str, threading.Lock] = {}
        self._slots: dict[str, int] = {}              # agent -> slot
        self._leftovers: set[str] = set()             # homes without a slot
        self._removed: dict[str, int] = {}            # agent -> when it was last removed (ms)
        self._registry = os.path.join(homes, REGISTRY_DIR, REGISTRY_FILE)
        self._load()

    # -- registry ----------------------------------------------------------
    #
    # The slots live in the pane host's own file next to the homes, never in a
    # home: an agent must not be able to claim another slot. The directory
    # name starts with a dot, so it can never be an agent's name.

    def _home(self, agent: str) -> str:
        return os.path.join(self.homes, check_agent(agent))

    def _load(self) -> None:
        os.makedirs(os.path.dirname(self._registry), mode=0o700, exist_ok=True)
        try:
            with open(self._registry, encoding="utf-8") as fh:
                raw = json.load(fh)
        except FileNotFoundError:
            raw = {}
        except (OSError, ValueError):
            raise ValueError(f"slot registry {self._registry} is unreadable") from None
        if not isinstance(raw, dict):
            raise ValueError(f"slot registry {self._registry} is not an object")
        homes = set()
        for name in os.listdir(self.homes):
            if AGENT_RE.fullmatch(name) and stat.S_ISDIR(os.lstat(os.path.join(self.homes, name)).st_mode):
                homes.add(name)
        for name, slot in raw.items():
            valid = (isinstance(name, str) and AGENT_RE.fullmatch(name) and isinstance(slot, int)
                     and not isinstance(slot, bool) and 0 <= slot < self.max_agents
                     and slot not in self._slots.values())
            if valid and name in homes:
                self._slots[name] = slot
            else:
                self.log(f"slot entry dropped: {str(name)[:40]}")
        self._leftovers = homes - set(self._slots)
        for name in sorted(self._leftovers):
            self.log(f"home without a slot: {name}; remove it with DELETE /v1/agents/{name}")
        self._save()

    def _save(self) -> None:
        """Write the registry atomically; call with the registry lock held or at start."""
        tmp = self._registry + ".tmp"
        fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC | os.O_NOFOLLOW, 0o600)
        with os.fdopen(fd, "w", encoding="utf-8") as fh:
            json.dump(dict(sorted(self._slots.items())), fh)
            fh.flush()
            os.fsync(fh.fileno())
        os.replace(tmp, self._registry)

    def _agent_lock(self, agent: str) -> threading.Lock:
        with self._lock:
            return self._agent_locks.setdefault(agent, threading.Lock())

    def _kernel_env(self, home: str) -> dict[str, str]:
        """What the agent's programs learn about the kernel: address, tenant, path of the token file."""
        env = {"I3CM_TOKEN_FILE": os.path.join(home, ".config", "i3cm", "token")}
        if self.kernel:
            env["I3CM_SERVER"] = self.kernel
        if self.tenant:
            env["I3CM_TENANT"] = self.tenant
        return env

    def _register(self, tm: AgentTmux, session, account) -> tuple[bool, str | None]:
        """Let the agent register its pane (see ``register.py``). Never raises; never sees the token.
        A registration that has to wait longer than the start may, because someone holds the session,
        is ``pending``: it goes on by itself, and ends with the agent."""
        if session is None or account is None:
            return False, "no_account"
        if not self.kernel:
            return False, "unreachable"
        argv = [sys.executable, "-I", "-B", REGISTER, "--session", session, "--account", account]
        answers: queue.SimpleQueue = queue.SimpleQueue()

        def run():
            try:
                answers.put(self._registered(tm.agent.run(argv, tm.env(), REGISTER_LIVES).stdout))
            except (subprocess.TimeoutExpired, OSError):
                answers.put((False, "unreachable"))

        threading.Thread(target=run, daemon=True).start()
        try:
            return answers.get(timeout=REGISTER_TIMEOUT)
        except queue.Empty:
            return False, "pending"

    @staticmethod
    def _registered(printed: bytes) -> tuple[bool, str | None]:
        """What ``register.py`` printed."""
        try:
            answer = json.loads(printed.decode("utf-8", "replace").strip().splitlines()[-1])
        except (ValueError, IndexError):
            return False, "unreachable"
        if not isinstance(answer, dict):
            return False, "unreachable"
        if answer.get("registered") is True:
            return True, None
        reason = answer.get("reason")
        return False, reason if reason in REGISTER_REASONS else "refused"

    def _tmux(self, agent: str) -> AgentTmux:
        home = self._home(agent)
        return AgentTmux(self.tmux, home, agent, extra_env=self._kernel_env(home))

    def _known(self, agent: str) -> None:
        with self._lock:
            if agent not in self._slots:
                raise Rejected(404, "not_found", f"no agent {agent}")

    # -- calls ---------------------------------------------------------------

    def health(self) -> dict:
        records = self.sessions()
        return {"version": __version__, "sessions": sum(1 for r in records if r["paneRef"]),
                "agents": sum(1 for r in records if r["slot"] is not None), "maxAgents": self.max_agents}

    def profile_list(self) -> dict[str, str]:
        return {k: v["description"] for k, v in self.profiles.items()}

    def _session(self, agent: str, slot: int | None) -> dict:
        """One record per agent; a failing tmux of one agent affects only its own record."""
        record = {"agent": agent, "slot": slot, "paneRef": None, "state": "stopped", "dead": False}
        if slot is None:
            record["state"] = "leftover"
            return record
        try:
            pane = self._tmux(agent).pane()
            if pane is None:
                return record
            record.update(paneRef=pane.ref, dead=pane.dead)
            if pane.dead:
                record["state"] = "exited"
            else:
                plain = strip_ansi(self._tmux(agent).capture(pane.pane_id, escapes=False))
                record["state"] = classify(plain, False)
        except TmuxError:
            record["state"] = "unknown"
        return record

    def sessions(self) -> list[dict]:
        with self._lock:
            agents = sorted(self._slots.items()) + [(name, None) for name in sorted(self._leftovers)]
        if not agents:
            return []
        with ThreadPoolExecutor(max_workers=min(8, len(agents))) as pool:
            return sorted(pool.map(lambda item: self._session(*item), agents), key=lambda r: r["agent"])

    def create(self, agent: str, slot: int, profile: str, session=None, account=None) -> dict:
        check_agent(agent)
        if (session is None) != (account is None):
            raise Rejected(400, "invalid", "session and account come together")
        for value in (session, account):
            if value is not None and not (isinstance(value, str) and ID_RE.fullmatch(value)):
                raise Rejected(400, "invalid", "session and account must be ids")
        self._check_slot(slot)
        if not isinstance(profile, str) or profile not in self.profiles:
            raise Rejected(400, "profile", "unknown profile")
        with self._agent_lock(agent):
            self._take_slot(agent, slot)
            tm = self._tmux(agent)
            if tm.pane() is not None:
                raise Rejected(409, "exists", f"agent {agent} has a session")
            tm.kill_server()  # a leftover server without our session
            if tm.alive():
                raise TmuxError("an old tmux server of the agent does not end")
            registered, reason = self._register(tm, session, account)
            tm.start(list(self.profiles[profile]["argv"]))
            pane = tm.pane()
            if pane is None:
                raise TmuxError("session did not start")
            answer = {"agent": agent, "slot": slot, "paneRef": pane.ref, "registered": registered}
            if reason:
                answer["reason"] = reason
            return answer

    def _check_slot(self, slot) -> None:
        if isinstance(slot, bool) or not isinstance(slot, int) or not (0 <= slot < MAX_AGENTS_LIMIT):
            raise Rejected(400, "invalid", f"slot must be an integer from 0 to {MAX_AGENTS_LIMIT - 1}")
        if slot >= self.max_agents:
            raise Rejected(409, "limit", f"slot must be below {self.max_agents} (max agents)")

    def _take_slot(self, agent: str, slot: int) -> None:
        """The agent's home and slot: made if new, else checked; call under the agent's lock."""
        with self._lock:
            if agent in self._leftovers:
                raise Rejected(409, "leftover", f"a home of {agent} without a slot remains; remove the agent first")
            if agent in self._slots:
                if self._slots[agent] != slot:
                    raise Rejected(409, "slot_mismatch", f"agent {agent} has slot {self._slots[agent]}")
            else:
                if len(self._slots) >= self.max_agents:
                    raise Rejected(409, "limit", f"at most {self.max_agents} agents")
                if slot in self._slots.values():
                    raise Rejected(409, "slot_taken", f"slot {slot} is taken")
                self._new_home(agent, slot)

    def _note_removal(self, agent: str) -> None:
        """Note that the agent is being removed now; call under the agent's lock."""
        now = _now_ms()
        with self._lock:
            for name in [n for n, t in self._removed.items() if now - t > REMOVED_KEEP_MS]:
                del self._removed[name]
            self._removed[agent] = now

    def _check_current(self, agent: str, issued_at: int, not_after: int) -> None:
        """Refuse a redemption the client no longer waits for, or one made before the agent was
        last removed; call under the agent's lock, before anything is made."""
        if _now_ms() > not_after:
            raise Rejected(409, "stale", "the request ran out of time before it could be carried out")
        with self._lock:
            removed = self._removed.get(agent)
        if removed is not None and issued_at <= removed:
            raise Rejected(409, "removed", "the agent was removed after the request was made")

    def redeem_code(self, agent: str, slot, account, code, via, issued_at=None, not_after=None) -> dict:
        """Redeem an agent's code: home and slot as for a start, then the enroller under the
        agent's uid, the code on its standard input only. Answers the enroller's exit code (and
        ``joined`` when it says so); never the code, never the token. Only while the request is
        current (see the module's description)."""
        check_agent(agent)
        if via not in VIAS:
            raise Rejected(400, "invalid", "via must be kernel or gateway")
        if via == "gateway":
            raise Rejected(409, "no_gateway", "no a2a gateway is configured")
        self._check_slot(slot)
        if not (isinstance(account, str) and ID_RE.fullmatch(account)):
            raise Rejected(400, "invalid", "account must be an id")
        if not (isinstance(code, str) and CODE_RE.fullmatch(code)):
            raise Rejected(400, "invalid", "code must be 1 to 512 printable characters without spaces")
        if not (_is_int(issued_at) and _is_int(not_after)
                and 0 < not_after - issued_at <= REDEEM_WINDOW_MAX_MS):
            raise Rejected(400, "invalid",
                           f"issuedAt and notAfter must be milliseconds, notAfter at most "
                           f"{REDEEM_WINDOW_MAX_MS // 1000} s after issuedAt")
        if not self.kernel:
            raise Rejected(409, "no_kernel", "no kernel address is configured")
        with self._agent_lock(agent):
            self._check_current(agent, issued_at, not_after)
            self._take_slot(agent, slot)
            tm = self._tmux(agent)
            argv = [sys.executable, "-I", "-B", ENROLL, "--agent", agent, "--account", account,
                    "--kernel", self.kernel, "--homes", self.homes]
            data = (code + "\n").encode("ascii")
            code = ""
            try:
                proc = tm.agent.run(argv, tm.env(), ENROLL_TIMEOUT, input=data)
            except subprocess.TimeoutExpired:
                self.log(f"redeem-code {agent}: the enroller did not end within {ENROLL_TIMEOUT:.0f} s")
                return {"exit": ENROLL_KILLED}
            except OSError:
                raise Rejected(500, "internal", "the enroller could not be started") from None
            finally:
                data = b""
        answer = {"exit": proc.returncode}
        for line in proc.stdout.decode("utf-8", "replace").splitlines():
            m = JOINED_RE.fullmatch(line.strip())
            if m:
                answer["joined"] = m.group(1) == "true"
        self.log(f"redeem-code {agent}: exit {proc.returncode}")
        return answer

    def _new_home(self, agent: str, slot: int) -> None:
        """Create the home and record the slot; call with the registry lock held. Undone on failure."""
        home = self._home(agent)
        os.mkdir(home, 0o700)
        try:
            AsAgent(home).prepare()
            self._slots[agent] = slot
            self._save()
        except BaseException:
            self._slots.pop(agent, None)
            shutil.rmtree(home, ignore_errors=True)
            raise

    def _end_server(self, tm: AgentTmux) -> None:
        """End the agent's tmux server and check that it is gone."""
        tm.kill_server()
        if tm.alive():
            raise TmuxError("the agent's tmux server did not end")

    def stop(self, agent: str) -> dict:
        check_agent(agent)
        self._known(agent)
        with self._agent_lock(agent):
            tm = self._tmux(agent)
            had = os.path.lexists(tm.socket) and tm.alive()
            self._end_server(tm)
            if not had:
                raise Rejected(404, "not_found", f"no session for {agent}")
        return {"ok": True}

    def remove(self, agent: str) -> dict:
        """Remove the agent: its tmux server, home and slot. Under the agent's lock, so it never
        overlaps a redemption; the time is noted first, also for an agent without a home, so a
        redemption made earlier is refused afterwards. A home that somebody deleted beside the pane
        host is no obstacle: tmux cannot be asked then (it runs in the home), so the agent's
        processes are looked up and ended before the slot is free."""
        check_agent(agent)
        with self._agent_lock(agent):
            self._note_removal(agent)
            with self._lock:
                if agent not in self._slots and agent not in self._leftovers:
                    raise Rejected(404, "not_found", f"no agent {agent}")
            home = self._home(agent)
            there = os.path.lexists(home)
            if there:
                self._end_server(self._tmux(agent))
            try:
                AsAgent(home).end_processes()
            except AgentFileError as exc:
                raise TmuxError(f"{exc}; the slot stays taken") from None
            except OSError:
                raise TmuxError("the agent's processes could not be looked up; the slot stays taken") from None
            try:
                if there:
                    AsAgent(home).wipe()
                    os.rmdir(home)
            except OSError:
                raise TmuxError("the home could not be removed; the slot stays taken") from None
            with self._lock:
                self._slots.pop(agent, None)
                self._leftovers.discard(agent)
                self._save()
        return {"ok": True}

    def _bound(self, agent: str, pane_id: str, ref: str) -> AgentTmux:
        """The agent's tmux, if its current pane is exactly ``ref``; call under the agent's lock."""
        tm = self._tmux(agent)
        pane: Pane | None = tm.pane()
        if pane is None or pane.ref != ref or pane.pane_id != pane_id:
            raise Rejected(409, "pane_changed", "the pane is not the one named by paneRef")
        if pane.dead:
            raise Rejected(409, "pane_dead", "the program in the pane has ended")
        return tm

    def capture(self, agent: str, pane_id: str, ref: str, escapes: bool) -> dict:
        check_agent(agent), check_pane(pane_id), check_ref(ref)
        self._known(agent)
        with self._agent_lock(agent):
            tm = self._tmux(agent)
            pane = tm.pane()
            if pane is None or pane.ref != ref or pane.pane_id != pane_id:
                raise Rejected(409, "pane_changed", "the pane is not the one named by paneRef")
            raw = tm.capture(pane_id, escapes=escapes)
        content = sanitize_screen(raw) if escapes else strip_ansi(raw)
        return {"content": content, "paneRef": ref,
                "state": classify(strip_ansi(raw), pane.dead), "dead": pane.dead}

    def send_text(self, agent: str, pane_id: str, ref: str, text: str) -> dict:
        check_agent(agent), check_pane(pane_id), check_ref(ref), check_text(text)
        self._known(agent)
        with self._agent_lock(agent):
            self._bound(agent, pane_id, ref).send_text(pane_id, text)
        return {"ok": True}

    def send_key(self, agent: str, pane_id: str, ref: str, key: str) -> dict:
        check_agent(agent), check_pane(pane_id), check_ref(ref)
        if key not in ALLOWED_KEYS:
            raise ValueError("key not allowed")
        self._known(agent)
        with self._agent_lock(agent):
            self._bound(agent, pane_id, ref).send_key(pane_id, key)
        return {"ok": True}

    def wake(self, agent: str) -> dict:
        check_agent(agent)
        self._known(agent)
        with self._agent_lock(agent):
            try:
                AsAgent(self._home(agent)).touch_wake()
            except AgentFileError as exc:
                raise Rejected(409, "wake_failed", str(exc)) from None
        return {"ok": True}


# ---- HTTP over the Unix socket ---------------------------------------------

def _known_path(parts: list[str]) -> bool:
    """Whether the path names an endpoint, whatever the method."""
    if parts in (["health"], ["profiles"], ["sessions"]):
        return True
    if len(parts) == 2 and parts[0] in ("sessions", "agents"):
        return True
    if len(parts) == 3 and parts[0] == "panes" and parts[2] in ("capture", "text", "key"):
        return True
    return len(parts) == 3 and parts[0] == "agents" and parts[2] in ("wake", "redeem-code")


# A client that closed its end, or stopped reading, before it got its answer.
CLIENT_GONE = (BrokenPipeError, ConnectionResetError, TimeoutError)


class _ClientGone(Exception):
    """The client closed the connection while its body was read."""


class _Handler(BaseHTTPRequestHandler):
    host: PaneHost
    protocol_version = "HTTP/1.0"
    server_version = "i3cm-flotte-panehost"
    sys_version = ""
    timeout = REQUEST_TIMEOUT

    def address_string(self) -> str:
        return "unix"

    def log_message(self, fmt, *args):
        pass

    def handle(self) -> None:
        try:
            super().handle()
        except CLIENT_GONE:
            # The client closed the connection while its request was read: one line, no traceback.
            self.close_connection = True
            self._trace({"event": "client gone"})

    def _trace(self, line: dict) -> None:
        """Write one trace line: method, path, status and error code; never a body, never a description."""
        out = {"ts": _now(), **{k: v for k, v in line.items() if k == "event"}}
        command = getattr(self, "command", None)
        if command:
            out["method"] = command
            out["path"] = urlsplit(getattr(self, "path", "")).path[:120]
        out.update({k: v for k, v in line.items() if k != "event"})
        _say(out)

    def send_error(self, code, message=None, explain=None):
        # Malformed request lines and headers: a JSON error like every other one.
        self.close_connection = True
        self.request_version = "HTTP/1.0"  # always send a status line, even for a broken request line
        error = "not_implemented" if code == 501 else "bad_request"
        try:
            self._reply(code, {"error": error, "description": "malformed or unsupported request"})
        except OSError:
            pass

    def _reply(self, status: int, body) -> None:
        data = json.dumps(body, ensure_ascii=False).encode("utf-8")
        line: dict = {"status": status}
        if isinstance(body, dict) and isinstance(body.get("error"), str):
            line["error"] = body["error"][:40]
        # The pane host's own trace of changing calls, written before the answer; GET calls are not traced.
        if getattr(self, "command", None) not in ("GET", None, ""):
            self._trace(line)
        try:
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)
        except CLIENT_GONE:
            # The client gave up before the answer: nothing to send it, one line, no traceback.
            self.close_connection = True
            self._trace({"event": "client gone", **line})

    def _body(self) -> dict:
        if self.headers.get("Transfer-Encoding"):
            raise Rejected(400, "invalid", "Transfer-Encoding is not supported")
        raw_len = self.headers.get("Content-Length", "0").strip()
        if not raw_len.isdigit():
            raise Rejected(400, "invalid", "bad Content-Length")
        if int(raw_len) > MAX_BODY:
            self._drain(min(int(raw_len), MAX_DRAIN))
            raise Rejected(413, "too_large", f"body larger than {MAX_BODY} bytes")
        try:
            data = self.rfile.read(int(raw_len))
        except (BrokenPipeError, ConnectionResetError):
            raise _ClientGone() from None
        if len(data) != int(raw_len):
            raise Rejected(400, "invalid", "body shorter than Content-Length")
        body = json.loads(data.decode("utf-8") or "{}")
        if not isinstance(body, dict):
            raise Rejected(400, "invalid", "body must be a JSON object")
        return body

    def _drain(self, size: int) -> None:
        """Read and drop a refused body, so the client can read the answer; one second at most."""
        deadline = time.monotonic() + 1.0
        try:
            self.connection.settimeout(0.2)
            while size > 0 and time.monotonic() < deadline:
                try:
                    chunk = self.rfile.read1(min(size, 65536))
                except TimeoutError:
                    continue
                if not chunk:
                    break
                size -= len(chunk)
        except OSError:
            pass

    @staticmethod
    def _only(body: dict, *fields: str) -> list:
        extra = sorted(set(body) - set(fields))
        if extra:
            raise Rejected(400, "invalid", "unknown field: " + ", ".join(extra)[:100])
        return [body.get(f) for f in fields]

    def _handle(self, method: str) -> None:
        try:
            self._reply(200, self._route(method))
        except Rejected as exc:
            self.close_connection = True
            self._reply(exc.status, {"error": exc.error, "description": exc.description})
        except (ValueError, UnicodeDecodeError, RecursionError) as exc:
            self._reply(400, {"error": "invalid", "description": str(exc)[:200]})
        except TmuxError as exc:
            self._reply(502, {"error": "tmux", "description": str(exc)[:200]})
        except _ClientGone:
            # The client closed while its body was read: no one to answer.
            self.close_connection = True
            self._trace({"event": "client gone"})
        except Exception:  # noqa: BLE001 - never leak a traceback to the client
            self._reply(500, {"error": "internal", "description": "internal error"})

    def _route(self, method: str):
        url = urlsplit(self.path)
        parts = [unquote(p) for p in url.path.split("/") if p]
        h = self.host
        if parts[:1] != ["v1"]:
            raise Rejected(404, "not_found", "no such endpoint")
        parts = parts[1:]
        if method == "GET" and parts == ["health"]:
            return h.health()
        if method == "GET" and parts == ["profiles"]:
            return h.profile_list()
        if parts == ["sessions"]:
            if method == "GET":
                return h.sessions()
            if method == "POST":
                agent, slot, profile, session, account = self._only(
                    self._body(), "agent", "slot", "profile", "session", "account")
                return h.create(agent, slot, profile, session, account)
        if method == "DELETE" and len(parts) == 2 and parts[0] == "sessions":
            return h.stop(check_agent(parts[1]))
        if len(parts) == 3 and parts[0] == "panes":
            pane = check_pane(parts[1])
            if method == "GET" and parts[2] == "capture":
                q = parse_qs(url.query)
                agent = q.get("agent", [None])[0]
                ref = q.get("ref", [None])[0]
                escapes = q.get("escapes", ["1"])[0] == "1"
                return h.capture(check_agent(agent), pane, check_ref(ref), escapes)
            if method == "POST" and parts[2] == "text":
                agent, text, ref = self._only(self._body(), "agent", "text", "paneRef")
                return h.send_text(check_agent(agent), pane, check_ref(ref), check_text(text))
            if method == "POST" and parts[2] == "key":
                agent, key, ref = self._only(self._body(), "agent", "key", "paneRef")
                return h.send_key(check_agent(agent), pane, check_ref(ref), key)
        if len(parts) >= 2 and parts[0] == "agents":
            agent = check_agent(parts[1])
            if method == "DELETE" and len(parts) == 2:
                return h.remove(agent)
            if method == "POST" and parts[2:] == ["wake"]:
                return h.wake(agent)
            if method == "PUT" and parts[2:] == ["redeem-code"]:
                slot, account, code, via, issued_at, not_after = self._only(
                    self._body(), "slot", "account", "code", "via", "issuedAt", "notAfter")
                return h.redeem_code(agent, slot, account, code, via, issued_at, not_after)
        if _known_path(parts):
            raise Rejected(405, "method_not_allowed", "method not allowed for this endpoint")
        raise Rejected(404, "not_found", "no such endpoint")

    def do_GET(self):
        self._handle("GET")

    def do_POST(self):
        self._handle("POST")

    def do_PUT(self):
        self._handle("PUT")

    def do_DELETE(self):
        self._handle("DELETE")


_BUSY_BODY = b'{"error": "busy", "description": "too many connections"}'
BUSY = (b"HTTP/1.0 503 Service Unavailable\r\nContent-Type: application/json\r\n"
        b"Content-Length: " + str(len(_BUSY_BODY)).encode() + b"\r\nConnection: close\r\n\r\n" + _BUSY_BODY)


POLL = 0.1  # seconds until an idle server sees that a stop was asked for


class Stop:
    """The handler of SIGTERM and SIGINT. It only takes a note, and the server ends after the
    connection it is just accepting. Requests still being carried out are cut off then.

    An exception from a signal handler comes up wherever the main thread happens to be, also in
    code that swallows it: the signal would be lost and the pane host would run on. The note is a
    plain attribute, not a ``threading.Event``, whose lock a second signal could find taken.
    """

    asked = False

    def __call__(self, *_signal) -> None:
        self.asked = True


class _Stopped(Exception):
    """Leaves ``serve_forever`` after a stop was asked for."""


class Server(socketserver.ThreadingMixIn, socketserver.UnixStreamServer):
    daemon_threads = True
    request_queue_size = 64  # a burst of connections is accepted and answered, not refused by the kernel

    def __init__(self, path: str, host: PaneHost, mode: int = 0o660, max_connections: int = MAX_CONNECTIONS,
                 stop: Stop | None = None):
        self._stop = stop or Stop()
        self._slots = threading.BoundedSemaphore(max_connections)
        handler = type("BoundHandler", (_Handler,), {"host": host})
        if os.path.lexists(path):
            if not stat.S_ISSOCK(os.lstat(path).st_mode):
                raise ValueError(f"{path} exists and is not a socket")
            os.unlink(path)
        old = os.umask(0o177)
        try:
            super().__init__(path, handler)
        finally:
            os.umask(old)
        os.chmod(path, mode)
        self.path = path

    def service_actions(self):
        # After every request, and at least every POLL seconds.
        if self._stop.asked:
            raise _Stopped

    def process_request(self, request, client_address):
        if not self._slots.acquire(blocking=False):
            # Over the limit: answer at once and close, never queue.
            try:
                request.settimeout(0.5)
                request.sendall(BUSY)
            except OSError:
                pass
            self.shutdown_request(request)
            return
        try:
            super().process_request(request, client_address)
        except Exception:
            # The thread did not start. Anything else (an interrupt) can come after its start, and
            # then the thread itself releases the slot.
            self._slots.release()
            raise

    def process_request_thread(self, request, client_address):
        try:
            super().process_request_thread(request, client_address)
        finally:
            self._slots.release()


def serve(path: str, host: PaneHost, mode: int = 0o660, stop: Stop | None = None) -> None:
    srv = Server(path, host, mode=mode, stop=stop)
    try:
        srv.serve_forever(poll_interval=POLL)
    except _Stopped:
        pass
    finally:
        srv.server_close()
        try:
            os.unlink(path)
        except OSError:
            pass


__all__ = ["PaneHost", "Rejected", "Server", "Stop", "load_profiles", "serve"]
