# SPDX-License-Identifier: Apache-2.0
"""fleetd: HTTP API and web view for the tmux sessions it owns."""

from __future__ import annotations

import argparse
import getpass
import hashlib
import http.cookies
import json
import mimetypes
import os
import re
import sys
import threading
import time
import traceback
from dataclasses import dataclass, field
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import unquote, urlsplit

from . import __version__
from .audit import AuditLog
from .auth import Auth, BadPasswordHash, hash_password
from .state import classify, sanitize_screen, strip_ansi
from .tmux import ALLOWED_KEYS, Tmux, TmuxError, check_text

MAX_BODY = 64 * 1024
MAX_SESSIONS = 8
MAX_CONNECTIONS = 64
REQUEST_TIMEOUT = 15

DEFAULT_PROFILES = {
    "shell": {"argv": ["/bin/bash", "--norc", "--noprofile", "-i"],
              "description": "Interactive bash without rc files"},
    "clock": {"argv": ["/bin/sh", "-c", "while :; do date -u +%H:%M:%S; sleep 1; done"],
              "description": "Prints the time every second"},
    "demo-agent": {"argv": [sys.executable, os.path.join(os.path.dirname(os.path.abspath(__file__)), "demo.py")],
                   "description": "Stand-in agent that asks a trust question"},
}

SESSION_PATH = re.compile(r"/api/sessions/([a-z0-9][a-z0-9-]{0,39})(/screen|/input/prepare|/input/confirm)?")

SECURITY_HEADERS = {
    # xterm.js inserts <style> elements, hence 'unsafe-inline' for styles only.
    "Content-Security-Policy": ("default-src 'self'; style-src 'self' 'unsafe-inline'; "
                                "frame-ancestors 'none'; base-uri 'none'; form-action 'self'"),
    "X-Content-Type-Options": "nosniff",
    "Referrer-Policy": "no-referrer",
    "X-Frame-Options": "DENY",
    "Cache-Control": "no-store",
}


class HttpError(Exception):
    def __init__(self, status: int, error_id: str, description: str, hint: str = ""):
        super().__init__(description)
        self.status, self.error_id, self.description, self.hint = status, error_id, description, hint


@dataclass
class App:
    tmux: Tmux
    auth: Auth
    audit: AuditLog
    static_dir: str
    profiles: dict = field(default_factory=lambda: {k: dict(v) for k, v in DEFAULT_PROFILES.items()})
    work_dir: str | None = None
    secure_cookie: bool = False
    allowed_origins: frozenset = frozenset()
    allowed_hosts: frozenset = frozenset()  # empty: any Host header
    create_lock: threading.Lock = field(default_factory=threading.Lock)

    @property
    def cookie_name(self) -> str:
        # The __Host- prefix pins the cookie to this exact origin; browsers accept it only with Secure.
        return "__Host-fleet_sid" if self.secure_cookie else "fleet_sid"


def normalize_input(body: dict) -> tuple[str, list[str], bool, str]:
    """Return (text, keys, secret, canonical payload). Raises ValueError."""
    text = body.get("text", "")
    keys = body.get("keys", [])
    secret = body.get("secret", False)
    if not isinstance(text, str) or not isinstance(keys, list) or not all(isinstance(k, str) for k in keys):
        raise ValueError("text must be a string and keys a list of strings")
    if not isinstance(secret, bool):
        raise ValueError("secret must be true or false")
    check_text(text)
    if len(keys) > 8:
        raise ValueError("at most 8 keys")
    for key in keys:
        if key not in ALLOWED_KEYS:
            raise ValueError(f"key {key!r} not allowed; allowed: {', '.join(sorted(ALLOWED_KEYS))}")
    if not text and not keys:
        raise ValueError("nothing to send")
    payload = json.dumps({"text": text, "keys": keys, "secret": secret}, ensure_ascii=False, sort_keys=True)
    return text, keys, secret, payload


def text_record(text: str, secret: bool) -> dict:
    """What the audit keeps of a text: in clear, or only length and hash when marked secret."""
    if secret:
        return {"text_sha256": hashlib.sha256(text.encode()).hexdigest(), "text_len": len(text), "secret": True}
    return {"text": text}


class Handler(BaseHTTPRequestHandler):
    server_version = f"fleetd/{__version__}"
    sys_version = ""
    protocol_version = "HTTP/1.0"
    timeout = REQUEST_TIMEOUT
    app: App  # set on the subclass

    # ---- plumbing -------------------------------------------------------

    def log_message(self, fmt, *args):
        sys.stderr.write("%s %s\n" % (self.address_string(), fmt % args))

    @property
    def source(self) -> str:
        return self.client_address[0]

    def _send(self, status: int, body: bytes, ctype: str, extra: dict | None = None):
        self.send_response(status)
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(len(body)))
        for k, v in SECURITY_HEADERS.items():
            self.send_header(k, v)
        for k, v in (extra or {}).items():
            self.send_header(k, v)
        self.end_headers()
        if self.command != "HEAD":
            self.wfile.write(body)

    def json(self, status: int, data, extra: dict | None = None):
        self._send(status, json.dumps(data, ensure_ascii=False).encode(), "application/json; charset=utf-8", extra)

    def error(self, status: int, error_id: str, description: str, hint: str = ""):
        self.json(status, {"error": error_id, "description": description, "hint": hint})

    def _dispatch(self, route):
        try:
            if not self._host_ok() and urlsplit(self.path).path != "/healthz":
                raise HttpError(421, "request.host", "Host not served here")
            route()
        except HttpError as exc:
            self.error(exc.status, exc.error_id, exc.description, exc.hint)
        except (BrokenPipeError, ConnectionResetError, TimeoutError):
            pass
        except Exception:  # noqa: BLE001 - last line of defence: answer, log, keep serving
            traceback.print_exc()
            try:
                self.error(500, "server.internal", "Internal error", "See the service log.")
            except OSError:
                pass

    def do_GET(self):
        self._dispatch(self.route_get)

    def do_HEAD(self):
        self._dispatch(self.route_get)

    def do_POST(self):
        self._dispatch(self.route_post)

    def do_DELETE(self):
        self._dispatch(self.route_delete)

    def _host_ok(self) -> bool:
        if not self.app.allowed_hosts:
            return True
        return self.headers.get("Host", "") in self.app.allowed_hosts

    def _body(self) -> dict:
        ctype = self.headers.get("Content-Type", "")
        if not ctype.startswith("application/json"):
            raise HttpError(415, "request.content_type", "JSON body required", "Send Content-Type: application/json.")
        raw_len = self.headers.get("Content-Length", "0")
        if not raw_len.isdigit():
            raise HttpError(400, "request.length", "Content-Length must be a non-negative integer")
        length = int(raw_len)
        if length > MAX_BODY:
            raise HttpError(413, "request.too_large", f"Body larger than {MAX_BODY} bytes")
        raw = self.rfile.read(length) if length else b"{}"
        try:
            data = json.loads(raw.decode("utf-8"))
        except (UnicodeDecodeError, json.JSONDecodeError):
            raise HttpError(400, "request.bad_json", "Body is not valid UTF-8 JSON") from None
        if not isinstance(data, dict):
            raise HttpError(400, "request.bad_json", "Body must be a JSON object")
        return data

    def _sid(self) -> str | None:
        raw = self.headers.get("Cookie")
        if not raw:
            return None
        jar = http.cookies.SimpleCookie()
        try:
            jar.load(raw)
        except http.cookies.CookieError:
            return None
        morsel = jar.get(self.app.cookie_name)
        return morsel.value if morsel else None

    def _origin_ok(self) -> bool:
        origin = self.headers.get("Origin")
        if origin is None:
            # Non-browser clients send no Origin; they still need cookie + CSRF.
            return True
        if origin in self.app.allowed_origins:
            return True
        parsed = urlsplit(origin)
        return parsed.netloc == self.headers.get("Host", "") and parsed.scheme in ("http", "https")

    def _session(self, mutating: bool):
        sess = self.app.auth.session(self._sid())
        if sess is None:
            raise HttpError(401, "auth.required", "Not signed in", "Sign in on the start page.")
        if mutating:
            if not self._origin_ok():
                self.app.audit.write("request.rejected", user=sess.user, reason="origin", source=self.source,
                                     path=self.path[:200])
                raise HttpError(403, "auth.origin", "Origin not allowed")
            if not self.app.auth.check_csrf(sess, self.headers.get("X-CSRF-Token")):
                self.app.audit.write("request.rejected", user=sess.user, reason="csrf", source=self.source,
                                     path=self.path[:200])
                raise HttpError(403, "auth.csrf", "CSRF token missing or wrong", "Reload the page.")
        return sess

    def _cookie(self, value: str, max_age: int) -> str:
        parts = [f"{self.app.cookie_name}={value}", "Path=/", "HttpOnly", "SameSite=Strict", f"Max-Age={max_age}"]
        if self.app.secure_cookie:
            parts.append("Secure")
        return "; ".join(parts)

    # ---- routes ---------------------------------------------------------

    def route_get(self):
        path = urlsplit(self.path).path
        if path == "/healthz":
            return self.json(200, {"ok": True, "version": __version__})
        if path == "/api/me":
            sess = self.app.auth.session(self._sid())
            if sess is None:
                raise HttpError(401, "auth.required", "Not signed in")
            return self.json(200, {"user": sess.user, "csrf": sess.csrf, "version": __version__})
        if path.startswith("/api/"):
            self._session(mutating=False)
            if path == "/api/profiles":
                return self.json(200, {k: v["description"] for k, v in self.app.profiles.items()})
            if path == "/api/sessions":
                return self.list_sessions()
            if path == "/api/audit":
                return self.json(200, self.app.audit.tail(100))
            m = SESSION_PATH.fullmatch(path)
            if m and m.group(2) == "/screen":
                return self.screen(m.group(1))
            raise HttpError(404, "route.unknown", "No such endpoint")
        return self.static(path)

    def route_post(self):
        path = urlsplit(self.path).path
        if path == "/api/login":
            return self.login()
        sess = self._session(mutating=True)
        if path == "/api/logout":
            self.app.auth.logout(sess.sid)
            self.app.audit.write("logout", user=sess.user, source=self.source)
            return self.json(200, {"ok": True}, {"Set-Cookie": self._cookie("", 0)})
        if path == "/api/sessions":
            return self.create_session(sess)
        m = SESSION_PATH.fullmatch(path)
        if m and m.group(2) == "/input/prepare":
            return self.prepare(sess, m.group(1))
        if m and m.group(2) == "/input/confirm":
            return self.confirm(sess, m.group(1))
        raise HttpError(404, "route.unknown", "No such endpoint")

    def route_delete(self):
        path = urlsplit(self.path).path
        sess = self._session(mutating=True)
        m = SESSION_PATH.fullmatch(path)
        if not m or m.group(2):
            raise HttpError(404, "route.unknown", "No such endpoint")
        name = m.group(1)
        if self.app.tmux.get(name) is None:
            raise HttpError(404, "session.not_found", f"No session {name}")
        try:
            self.app.tmux.kill_session(name)
        except TmuxError as exc:
            raise HttpError(500, "session.kill_failed", str(exc)) from None
        self.app.audit.write("session.killed", user=sess.user, session=name, source=self.source)
        return self.json(200, {"ok": True})

    # ---- handlers -------------------------------------------------------

    def login(self):
        if not self._origin_ok():
            raise HttpError(403, "auth.origin", "Origin not allowed")
        body = self._body()
        user, password = body.get("user", ""), body.get("password", "")
        if not isinstance(user, str) or not isinstance(password, str):
            raise HttpError(400, "auth.bad_request", "user and password must be strings")
        was_locked = self.app.auth.locked(self.source)
        sess = self.app.auth.login(user, password, source=self.source)
        if sess is None:
            if not was_locked:  # do not let a locked-out flood fill the log
                self.app.audit.write("login.failed", source=self.source)
            time.sleep(0.5)
            raise HttpError(401, "auth.failed", "Wrong user or password, or too many attempts",
                            "After 5 failed attempts wait a minute.")
        self.app.audit.write("login", user=sess.user, source=self.source)
        return self.json(200, {"user": sess.user, "csrf": sess.csrf},
                         {"Set-Cookie": self._cookie(sess.sid, 8 * 3600)})

    def list_sessions(self):
        out = []
        for s in self.app.tmux.list_sessions():
            try:
                plain = self.app.tmux.capture(s.pane_id, escapes=False)
            except TmuxError:
                plain = ""
            lines = plain.rstrip("\n").split("\n")
            out.append({
                "name": s.name, "width": s.width, "height": s.height,
                "created": s.created, "activity": s.activity, "command": s.command,
                "state": classify(plain, s.pane_dead),
                "preview": sanitize_screen("\n".join(lines[-8:])),
            })
        return self.json(200, out)

    def screen(self, name: str):
        s = self.app.tmux.get(name)
        if s is None:
            raise HttpError(404, "session.not_found", f"No session {name}")
        try:
            content = self.app.tmux.capture(s.pane_id, escapes=True)
        except TmuxError as exc:
            raise HttpError(503, "session.capture_failed", str(exc)) from None
        return self.json(200, {
            "name": name, "width": s.width, "height": s.height,
            "state": classify(strip_ansi(content), s.pane_dead),
            "content": sanitize_screen(content),
        })

    def create_session(self, sess):
        body = self._body()
        name, profile = body.get("name", ""), body.get("profile", "")
        if not isinstance(profile, str) or profile not in self.app.profiles:
            raise HttpError(400, "session.profile_unknown", f"Unknown profile {profile!r}",
                            f"Use one of: {', '.join(sorted(self.app.profiles))}.")
        if not Tmux.valid_name(name):
            raise HttpError(400, "session.bad_name", "session name must match [a-z0-9][a-z0-9-]{0,39}")
        with self.app.create_lock:
            if len(self.app.tmux.list_sessions()) >= MAX_SESSIONS:
                raise HttpError(409, "session.limit", f"At most {MAX_SESSIONS} sessions", "End a session first.")
            try:
                self.app.tmux.new_session(name, list(self.app.profiles[profile]["argv"]), cwd=self.app.work_dir)
            except TmuxError as exc:
                raise HttpError(409, "session.create_failed", str(exc)) from None
        self.app.audit.write("session.created", user=sess.user, session=name, profile=profile, source=self.source)
        return self.json(201, {"name": name})

    def _live_pane(self, name: str):
        s = self.app.tmux.get(name)
        if s is None:
            raise HttpError(404, "session.not_found", f"No session {name}")
        if s.pane_dead:
            raise HttpError(409, "session.exited", f"The process in {name} has ended",
                            "End the session and start a new one.")
        return s

    @staticmethod
    def _target(s) -> str:
        # Bound to server, session and pane: a session recreated under the same name is another target,
        # also when the tmux server was restarted in between and its ids start again.
        return f"{s.name}/{s.server_pid}/{s.session_id}/{s.created}/{s.pane_id}"

    def prepare(self, sess, name: str):
        body = self._body()
        s = self._live_pane(name)
        try:
            text, keys, secret, payload = normalize_input(body)
        except ValueError as exc:
            raise HttpError(400, "input.invalid", str(exc)) from None
        ticket = self.app.auth.issue_ticket(sess, self._target(s), payload)
        return self.json(200, {"ticket": ticket, "session": name, "pane": s.pane_id, "text": text,
                               "keys": keys, "secret": secret, "expires_in": 120})

    def confirm(self, sess, name: str):
        body = self._body()
        try:
            text, keys, secret, payload = normalize_input(body)
        except ValueError as exc:
            raise HttpError(400, "input.invalid", str(exc)) from None
        s = self.app.tmux.get(name)
        target = self._target(s) if s else f"{name}/-/-"
        ticket = body.get("ticket", "")
        if not isinstance(ticket, str) or not self.app.auth.redeem_ticket(sess, ticket, target, payload):
            self.app.audit.write("input.rejected", user=sess.user, session=name, source=self.source,
                                 reason="ticket")
            raise HttpError(403, "input.ticket",
                            "Approval ticket missing, used, expired, or for other input or another pane",
                            "Prepare the input again and confirm it.")
        if s.pane_dead:
            self.app.audit.write("input.rejected", user=sess.user, session=name, source=self.source,
                                 reason="exited")
            raise HttpError(409, "session.exited", f"The process in {name} has ended")
        before = self.app.tmux.capture(s.pane_id, escapes=False)
        record = dict(user=sess.user, session=name, pane=s.pane_id, source=self.source, keys=keys,
                      before_sha256=hashlib.sha256(before.encode()).hexdigest(), **text_record(text, secret))
        # Log the intent first: if the log cannot be written, nothing is sent.
        try:
            self.app.audit.write("input.attempt", **record)
        except OSError as exc:
            raise HttpError(503, "audit.unavailable", f"Audit log not writable: {exc.strerror}",
                            "Nothing was sent. Fix the audit volume.") from None
        sent_keys = []
        try:
            self.app.tmux.send_text(s.pane_id, text)
            for key in keys:
                self.app.tmux.send_key(s.pane_id, key)
                sent_keys.append(key)
        except (TmuxError, ValueError) as exc:
            self.app.audit.write("input.failed", **record, error=str(exc), keys_sent=sent_keys)
            raise HttpError(500, "input.failed", str(exc), "Part of the input may have reached the pane.") from None
        time.sleep(0.3)
        try:
            after = self.app.tmux.capture(s.pane_id, escapes=False)
        except TmuxError:
            after = ""
        self.app.audit.write("input.sent", **record, after_sha256=hashlib.sha256(after.encode()).hexdigest())
        return self.json(200, {"ok": True})

    def static(self, path: str):
        path = unquote(path)
        if path in ("", "/"):
            path = "/index.html"
        if "\0" in path:
            raise HttpError(404, "static.not_found", "Not found")
        root = os.path.realpath(self.app.static_dir)
        full = os.path.realpath(os.path.join(root, path.lstrip("/")))
        if not full.startswith(root + os.sep) or not os.path.isfile(full):
            raise HttpError(404, "static.not_found", "Not found")
        ctype = mimetypes.guess_type(full)[0] or "application/octet-stream"
        if ctype.startswith("text/") or ctype == "application/javascript":
            ctype += "; charset=utf-8"
        with open(full, "rb") as fh:
            self._send(200, fh.read(), ctype)


class Server(ThreadingHTTPServer):
    """Threading server with a cap on concurrent connections."""

    daemon_threads = True

    def __init__(self, addr, handler, max_connections: int = MAX_CONNECTIONS):
        super().__init__(addr, handler)
        self._slots = threading.BoundedSemaphore(max_connections)

    def process_request(self, request, client_address):
        if not self._slots.acquire(blocking=False):
            try:
                request.sendall(b"HTTP/1.0 503 Service Unavailable\r\nContent-Length: 0\r\n\r\n")
            except OSError:
                pass
            self.shutdown_request(request)
            return
        super().process_request(request, client_address)

    def process_request_thread(self, request, client_address):
        try:
            super().process_request_thread(request, client_address)
        finally:
            self._slots.release()


def build_server(app: App, host: str, port: int) -> Server:
    handler = type("BoundHandler", (Handler,), {"app": app})
    return Server((host, port), handler)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(prog="python3 -m fleet", description="Fleet manager for agent tmux sessions")
    sub = parser.add_subparsers(dest="cmd")
    sub.add_parser("hash-password", help="read a password and print its hash for the password file")
    serve = sub.add_parser("serve", help="run the web service")
    env = os.environ.get
    serve.add_argument("--host", default=env("FLEET_HOST", "127.0.0.1"))
    serve.add_argument("--port", type=int, default=int(env("FLEET_PORT", "18820")))
    serve.add_argument("--socket", default=env("FLEET_TMUX_SOCKET", "/run/fleet/tmux.sock"))
    serve.add_argument("--user", default=env("FLEET_USER", "admin"))
    serve.add_argument("--password-file", default=env("FLEET_PASSWORD_FILE", "/etc/fleet/password"))
    serve.add_argument("--audit", default=env("FLEET_AUDIT", "/var/lib/fleet/audit.jsonl"))
    serve.add_argument("--work-dir", default=env("FLEET_WORK_DIR"))
    serve.add_argument("--static", default=env(
        "FLEET_STATIC", os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "static")))
    serve.add_argument("--secure-cookie", action=argparse.BooleanOptionalAction,
                       default=env("FLEET_SECURE_COOKIE") == "1")
    serve.add_argument("--allowed-origin", action="append",
                       default=[o for o in env("FLEET_ALLOWED_ORIGINS", "").split(",") if o])
    serve.add_argument("--allowed-host", action="append",
                       default=[h for h in env("FLEET_ALLOWED_HOSTS", "").split(",") if h])
    args = parser.parse_args(argv)

    if args.cmd == "hash-password":
        pw = getpass.getpass("Password: ") if sys.stdin.isatty() else sys.stdin.readline().rstrip("\n")
        if len(pw) < 12:
            print("fleet: password must have at least 12 characters", file=sys.stderr)
            return 2
        print(hash_password(pw))
        return 0
    if args.cmd != "serve":
        parser.print_help()
        return 2

    if not os.path.isabs(args.socket):
        print("fleet: --socket must be an absolute path", file=sys.stderr)
        return 2
    try:
        with open(args.password_file, encoding="utf-8") as fh:
            password_hash = fh.read().strip()
        auth = Auth(user=args.user, password_hash=password_hash)
    except OSError as exc:
        print(f"fleet: cannot read password file {args.password_file}: {exc.strerror}. "
              "Create it with 'python3 -m fleet hash-password'.", file=sys.stderr)
        return 2
    except BadPasswordHash as exc:
        print(f"fleet: {args.password_file}: {exc}", file=sys.stderr)
        return 2
    os.makedirs(os.path.dirname(args.socket), mode=0o700, exist_ok=True)
    app = App(
        tmux=Tmux(args.socket), auth=auth, audit=AuditLog(args.audit), static_dir=args.static,
        work_dir=args.work_dir, secure_cookie=args.secure_cookie,
        allowed_origins=frozenset(args.allowed_origin), allowed_hosts=frozenset(args.allowed_host),
    )
    server = build_server(app, args.host, args.port)
    print(f"fleetd {__version__} listening on {args.host}:{args.port}, tmux socket {args.socket}", flush=True)
    try:
        server.serve_forever()
    except KeyboardInterrupt:
        pass
    return 0


if __name__ == "__main__":
    sys.exit(main())
