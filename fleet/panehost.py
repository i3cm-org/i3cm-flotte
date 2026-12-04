# SPDX-License-Identifier: Apache-2.0
"""The pane host: owns the tmux server and the programs in its sessions.

fleetd can run the pane host in its own process (``LocalHost``) or talk to a
pane host in another container over a Unix socket (``RemoteHost``). In the
second layout the programs in the sessions run under another uid, in another
container, without network, and cannot reach the web service's audit log,
password hash or memory.

The pane host API is deliberately small: list sessions, create one from a
named profile, end one, capture a pane, send literal text or one allowed key
to a pane. It never takes a command line from its client, and it checks every
argument again, so a compromised web service cannot make it start arbitrary
programs. It does not authenticate its client: access is the file mode of the
socket (owner and one shared group).
"""

from __future__ import annotations

import http.client
import json
import os
import re
import socket
import socketserver
import sys
import threading
import time
from dataclasses import asdict
from http.server import BaseHTTPRequestHandler
from urllib.parse import parse_qs, quote, unquote, urlsplit

from .tmux import ALLOWED_KEYS, NAME_RE, Session, Tmux, TmuxError, check_text

MAX_SESSIONS = 8
MAX_BODY = 64 * 1024
MAX_CAPTURE_RESPONSE = 512 * 1024
MAX_LIST_RESPONSE = 64 * 1024
MAX_LIST_ENTRIES = 64
MAX_CONNECTIONS = 16
TMUX_TIMEOUT = 3.0            # per tmux call in the pane host; create makes three
CALL_DEADLINE = 12.0          # whole exchange as seen by the client, above the host's worst case
MAX_DESC = 200
PANE_RE = re.compile(r"%[0-9]{1,9}")
SESSION_ID_RE = re.compile(r"\$[0-9]{1,9}")
PID_RE = re.compile(r"[0-9]{1,9}")
UNSAFE_CHARS_RE = re.compile(r"[\x00-\x1f\x7f-\x9f\u200b-\u200f\u202a-\u202e\u2066-\u2069]")

DEFAULT_PROFILES = {
    "shell": {"argv": ["/bin/bash", "--norc", "--noprofile", "-i"],
              "description": "Interactive bash without rc files"},
    "clock": {"argv": ["/bin/sh", "-c", "while :; do date -u +%H:%M:%S; sleep 1; done"],
              "description": "Prints the time every second"},
    "demo-agent": {"argv": [sys.executable, os.path.join(os.path.dirname(os.path.abspath(__file__)), "demo.py")],
                   "description": "Stand-in agent that asks a trust question"},
}


class HostLimit(TmuxError):
    """The pane host already runs the maximum number of sessions."""


class UnknownProfile(TmuxError):
    pass


class HostUnavailable(TmuxError):
    """The pane host cannot be reached, timed out, or answered something unusable.
    The outcome of a changing call is then unknown."""


class HostRejected(TmuxError):
    """The pane host refused an argument."""


def clean_desc(text) -> str:
    """Text from the pane host ends up in responses and the audit log: short and printable."""
    return UNSAFE_CHARS_RE.sub("?", str(text))[:MAX_DESC]


def _pane(pane_id) -> str:
    if not (isinstance(pane_id, str) and PANE_RE.fullmatch(pane_id)):
        raise ValueError("bad pane id")
    return pane_id


class LocalHost:
    def __init__(self, tmux: Tmux, profiles: dict | None = None, work_dir: str | None = None,
                 max_sessions: int = MAX_SESSIONS):
        self.tmux = tmux
        self._profiles = {k: dict(v) for k, v in (profiles or DEFAULT_PROFILES).items()}
        self.work_dir = work_dir
        self.max_sessions = max_sessions
        self._create_lock = threading.Lock()
        tmux.timeout = min(tmux.timeout, TMUX_TIMEOUT)

    def profiles(self) -> dict[str, str]:
        return {k: v["description"] for k, v in self._profiles.items()}

    def list_sessions(self) -> list[Session]:
        return self.tmux.list_sessions()

    def get(self, name: str) -> Session | None:
        return self.tmux.get(name)

    def create(self, name: str, profile: str) -> None:
        Tmux.check_name(name)
        if profile not in self._profiles:
            raise UnknownProfile(f"unknown profile {profile!r}")
        with self._create_lock:
            if len(self.tmux.list_sessions()) >= self.max_sessions:
                raise HostLimit(f"at most {self.max_sessions} sessions")
            self.tmux.new_session(name, list(self._profiles[profile]["argv"]), cwd=self.work_dir)

    def kill(self, name: str) -> None:
        self.tmux.kill_session(name)

    def capture(self, pane_id: str, escapes: bool = True) -> str:
        return self.tmux.capture(_pane(pane_id), escapes=escapes)

    def send_text(self, pane_id: str, text: str) -> None:
        self.tmux.send_text(_pane(pane_id), check_text(text))

    def send_key(self, pane_id: str, key: str) -> None:
        self.tmux.send_key(_pane(pane_id), key)


# ---- pane host service ----------------------------------------------------

class _HostHandler(BaseHTTPRequestHandler):
    host: LocalHost
    protocol_version = "HTTP/1.0"
    server_version = "fleet-panehost"
    sys_version = ""
    timeout = 15

    def address_string(self) -> str:
        return "unix"

    def log_message(self, fmt, *args):  # requests are audited by the web service
        pass

    def _reply(self, status: int, body) -> None:
        data = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def send_response(self, code, message=None):
        # The web service audits; this is the pane host's own trace of changing calls.
        if self.command != "GET":
            print(json.dumps({"ts": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
                              "method": self.command, "path": self.path[:120], "status": code}), flush=True)
        super().send_response(code, message)

    def _body(self) -> dict:
        raw_len = self.headers.get("Content-Length", "0")
        if not raw_len.isdigit() or int(raw_len) > MAX_BODY:
            raise ValueError("bad Content-Length")
        body = json.loads(self.rfile.read(int(raw_len)).decode("utf-8") or "{}")
        if not isinstance(body, dict):
            raise ValueError("body must be an object")
        return body

    def _handle(self, method: str) -> None:
        try:
            self._reply(200, self._route(method))
        except HostLimit as exc:
            self._reply(409, {"error": "limit", "description": str(exc)})
        except UnknownProfile as exc:
            self._reply(400, {"error": "profile", "description": str(exc)})
        except (ValueError, UnicodeDecodeError) as exc:
            self._reply(400, {"error": "invalid", "description": str(exc)})
        except LookupError as exc:
            self._reply(404, {"error": "not_found", "description": str(exc)})
        except TmuxError as exc:
            self._reply(502, {"error": "tmux", "description": str(exc)})
        except Exception:  # noqa: BLE001 - never leak a traceback to the client
            self._reply(500, {"error": "internal", "description": "internal error"})

    def _route(self, method: str):
        url = urlsplit(self.path)
        parts = [unquote(p) for p in url.path.split("/") if p]
        h = self.host
        if parts[:1] != ["v1"]:
            raise LookupError("no such endpoint")
        parts = parts[1:]
        if method == "GET" and parts == ["profiles"]:
            return h.profiles()
        if method == "GET" and parts == ["sessions"]:
            return [asdict(s) for s in h.list_sessions()]
        if method == "POST" and parts == ["sessions"]:
            body = self._body()
            name, profile = body.get("name"), body.get("profile")
            if not isinstance(profile, str):
                raise ValueError("profile must be a string")
            h.create(Tmux.check_name(name), profile)
            return {"ok": True}
        if method == "DELETE" and len(parts) == 2 and parts[0] == "sessions":
            name = Tmux.check_name(parts[1])
            if h.get(name) is None:
                raise LookupError(f"no session {name}")
            h.kill(name)
            return {"ok": True}
        if len(parts) == 3 and parts[0] == "panes":
            pane = _pane(parts[1])
            if method == "GET" and parts[2] == "capture":
                escapes = parse_qs(url.query).get("escapes", ["1"])[0] == "1"
                return {"content": h.capture(pane, escapes=escapes)}
            if method == "POST" and parts[2] == "text":
                text = self._body().get("text")
                if not isinstance(text, str):
                    raise ValueError("text must be a string")
                h.send_text(pane, text)
                return {"ok": True}
            if method == "POST" and parts[2] == "key":
                key = self._body().get("key")
                if key not in ALLOWED_KEYS:
                    raise ValueError("key not allowed")
                h.send_key(pane, key)
                return {"ok": True}
        raise LookupError("no such endpoint")

    def do_GET(self):
        self._handle("GET")

    def do_POST(self):
        self._handle("POST")

    def do_DELETE(self):
        self._handle("DELETE")


class HostServer(socketserver.ThreadingMixIn, socketserver.UnixStreamServer):
    daemon_threads = True

    def __init__(self, path: str, host: LocalHost, mode: int = 0o660, max_connections: int = MAX_CONNECTIONS):
        self._slots = threading.BoundedSemaphore(max_connections)
        handler = type("BoundHostHandler", (_HostHandler,), {"host": host})
        if os.path.exists(path) or os.path.islink(path):
            os.unlink(path)
        old = os.umask(0o177)
        try:
            super().__init__(path, handler)
        finally:
            os.umask(old)
        os.chmod(path, mode)
        self.path = path

    def process_request(self, request, client_address):
        if not self._slots.acquire(blocking=False):
            self.shutdown_request(request)
            return
        try:
            super().process_request(request, client_address)
        except BaseException:
            self._slots.release()
            raise

    def process_request_thread(self, request, client_address):
        try:
            super().process_request_thread(request, client_address)
        finally:
            self._slots.release()


# ---- client ---------------------------------------------------------------

def _q(pane_id: str) -> str:
    return quote(_pane(pane_id), safe="")


class _UnixConnection(http.client.HTTPConnection):
    def __init__(self, path: str, timeout: float):
        super().__init__("panehost", timeout=timeout)
        self.unix_path = path

    def connect(self):
        sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        sock.settimeout(self.timeout)
        try:
            sock.connect(self.unix_path)
        except OSError:
            sock.close()
            raise
        self.sock = sock


def _session_from(d) -> Session | None:
    """Accept only well-formed records from the pane host."""
    try:
        s = Session(
            name=d["name"], session_id=str(d["session_id"]), pane_id=d["pane_id"],
            server_pid=str(d["server_pid"]), width=int(d["width"]), height=int(d["height"]),
            created=int(d["created"]), activity=int(d["activity"]), pane_dead=bool(d["pane_dead"]),
            command=clean_desc(d["command"])[:64],
        )
    except (KeyError, TypeError, ValueError, OverflowError):
        return None
    if not (SESSION_ID_RE.fullmatch(s.session_id) and PID_RE.fullmatch(s.server_pid)):
        return None
    if not (0 < s.width <= 1000 and 0 < s.height <= 1000 and 0 <= s.created < 2**40 and 0 <= s.activity < 2**40):
        return None
    if not (isinstance(s.name, str) and NAME_RE.fullmatch(s.name)):
        return None
    if not (isinstance(s.pane_id, str) and PANE_RE.fullmatch(s.pane_id)):
        return None
    return s


def _shutdown(sock) -> None:
    try:
        sock.shutdown(socket.SHUT_RDWR)
    except OSError:
        pass


class RemoteHost:
    """Client for a pane host listening on a Unix socket.

    Everything the pane host says is treated as untrusted: the programs in its
    sessions share its uid and could have replaced it."""

    def __init__(self, path: str, timeout: float = 5.0, deadline: float = CALL_DEADLINE):
        if not os.path.isabs(path):
            raise ValueError("pane host socket must be an absolute path")
        self.path = path
        self.timeout = timeout
        self.deadline = deadline

    def _call(self, method: str, path: str, body: dict | None = None, limit: int = MAX_LIST_RESPONSE):
        conn = _UnixConnection(self.path, self.timeout)
        watchdog = None
        try:
            conn.connect()
            # One deadline for the whole exchange: a host that trickles bytes cannot hold a thread.
            watchdog = threading.Timer(self.deadline, _shutdown, (conn.sock,))
            watchdog.daemon = True
            watchdog.start()
            data = json.dumps(body, ensure_ascii=False).encode("utf-8") if body is not None else None
            headers = {"Content-Type": "application/json"} if data is not None else {}
            conn.request(method, path, body=data, headers=headers)
            res = conn.getresponse()
            raw = res.read(limit + 1)
        except (OSError, http.client.HTTPException) as exc:
            reason = getattr(exc, "strerror", None) or type(exc).__name__
            raise HostUnavailable(f"pane host unreachable: {clean_desc(reason)}") from None
        finally:
            if watchdog:
                watchdog.cancel()
            conn.close()
        if len(raw) > limit:
            raise HostUnavailable("pane host response too large")
        try:
            out = json.loads(raw.decode("utf-8"))
        except (UnicodeDecodeError, ValueError, RecursionError):
            raise HostUnavailable("pane host sent no JSON") from None
        if res.status == 200:
            return out
        desc = clean_desc(out.get("description", "")) if isinstance(out, dict) else ""
        err = out.get("error") if isinstance(out, dict) else None
        if err == "limit":
            raise HostLimit(desc)
        if err == "profile":
            raise UnknownProfile(desc)
        if err == "invalid":
            raise HostRejected(desc)
        if err in ("tmux", "not_found"):
            raise TmuxError(desc or "pane host: tmux failed")
        raise HostUnavailable(desc or "pane host failed")

    def profiles(self) -> dict[str, str]:
        out = self._call("GET", "/v1/profiles")
        if not isinstance(out, dict):
            raise HostUnavailable("bad profile list")
        return {k: clean_desc(v) for k, v in list(out.items())[:32] if isinstance(k, str) and NAME_RE.fullmatch(k)}

    def list_sessions(self) -> list[Session]:
        out = self._call("GET", "/v1/sessions")
        if not isinstance(out, list):
            raise HostUnavailable("bad session list")
        return [s for s in (_session_from(d) for d in out[:MAX_LIST_ENTRIES] if isinstance(d, dict))
                if s is not None]

    def get(self, name: str) -> Session | None:
        return next((s for s in self.list_sessions() if s.name == name), None)

    def create(self, name: str, profile: str) -> None:
        self._call("POST", "/v1/sessions", {"name": Tmux.check_name(name), "profile": profile})

    def kill(self, name: str) -> None:
        self._call("DELETE", f"/v1/sessions/{Tmux.check_name(name)}")

    def capture(self, pane_id: str, escapes: bool = True) -> str:
        out = self._call("GET", f"/v1/panes/{_q(pane_id)}/capture?escapes={1 if escapes else 0}",
                         limit=MAX_CAPTURE_RESPONSE)
        content = out.get("content") if isinstance(out, dict) else None
        if not isinstance(content, str):
            raise HostUnavailable("bad capture")
        return content

    def send_text(self, pane_id: str, text: str) -> None:
        self._call("POST", f"/v1/panes/{_q(pane_id)}/text", {"text": check_text(text)})

    def send_key(self, pane_id: str, key: str) -> None:
        if key not in ALLOWED_KEYS:
            raise ValueError(f"key {key!r} not allowed")
        self._call("POST", f"/v1/panes/{_q(pane_id)}/key", {"key": key})


# ---- guard per pane host in the web service --------------------------------

class GuardedHost:
    """Wraps one pane host so that a slow or failing one cannot tie up the web service.

    - At most ``max_inflight`` calls to this pane host run at once; more fail at once.
    - After a call fails as unavailable, the pane host counts as down for
      ``cooldown`` seconds and calls fail at once instead of waiting again.
    """

    def __init__(self, inner, max_inflight: int = 4, cooldown: float = 15.0, clock=time.monotonic):
        self.inner = inner
        self.cooldown = cooldown
        self.clock = clock
        self._slots = threading.BoundedSemaphore(max_inflight)
        self._down_until = 0.0
        self._lock = threading.Lock()

    @property
    def down(self) -> bool:
        with self._lock:
            return self.clock() < self._down_until

    def _call(self, fn, *args, **kwargs):
        if self.down:
            raise HostUnavailable("pane host marked down after a failure; retried shortly")
        if not self._slots.acquire(blocking=False):
            raise HostUnavailable("pane host busy")
        try:
            return fn(*args, **kwargs)
        except HostUnavailable:
            with self._lock:
                self._down_until = self.clock() + self.cooldown
            raise
        finally:
            self._slots.release()

    def profiles(self):
        return self._call(self.inner.profiles)

    def list_sessions(self):
        return self._call(self.inner.list_sessions)[:MAX_SESSIONS * 2]

    def get(self, name):
        return next((s for s in self.list_sessions() if s.name == name), None)

    def create(self, name, profile):
        return self._call(self.inner.create, name, profile)

    def kill(self, name):
        return self._call(self.inner.kill, name)

    def capture(self, pane_id, escapes=True):
        return self._call(self.inner.capture, pane_id, escapes=escapes)

    def send_text(self, pane_id, text):
        return self._call(self.inner.send_text, pane_id, text)

    def send_key(self, pane_id, key):
        return self._call(self.inner.send_key, pane_id, key)
