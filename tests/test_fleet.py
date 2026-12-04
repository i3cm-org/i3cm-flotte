# SPDX-License-Identifier: Apache-2.0
"""Tests for fleetd. They start a private tmux server on a socket in a
temporary directory and never touch the default tmux server."""

from __future__ import annotations

import http.client
import json
import os
import shutil
import sys
import tempfile
import threading
import time
import unittest

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from fleet.audit import AuditLog  # noqa: E402
from fleet.auth import Auth, BadPasswordHash, hash_password, verify_password  # noqa: E402
from fleet.server import App, build_server, normalize_input  # noqa: E402
from fleet.state import classify, sanitize_screen, strip_ansi  # noqa: E402
from fleet.panehost import (GuardedHost, HostLimit, HostRejected, HostServer, HostUnavailable, LocalHost,  # noqa: E402
                            RemoteHost, UnknownProfile, _session_from)
from fleet.tmux import Tmux  # noqa: E402

HAS_TMUX = shutil.which("tmux") is not None
PASSWORD = "correct horse battery"
STATIC = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "static")


class FakeClock:
    def __init__(self):
        self.t = 1000.0

    def __call__(self):
        return self.t


class AuthTests(unittest.TestCase):
    def setUp(self):
        self.clock = FakeClock()
        self.auth = Auth(user="admin", password_hash=hash_password(PASSWORD, iterations=1000), clock=self.clock)

    def test_hash_roundtrip(self):
        h = hash_password("x" * 12, iterations=1000)
        self.assertTrue(verify_password("x" * 12, h))
        self.assertFalse(verify_password("y" * 12, h))
        self.assertFalse(verify_password("x", "garbage"))

    def test_login_and_lockout_per_source(self):
        self.assertIsNone(self.auth.login("admin", "wrong", "a"))
        self.assertIsNotNone(self.auth.login("admin", PASSWORD, "a"))
        for _ in range(5):
            self.auth.login("admin", "wrong", "a")
        self.assertIsNone(self.auth.login("admin", PASSWORD, "a"), "locked after 5 failures")
        self.assertIsNotNone(self.auth.login("admin", PASSWORD, "b"), "other source not locked")
        self.clock.t += 61
        self.assertIsNotNone(self.auth.login("admin", PASSWORD, "a"))

    def test_global_lockout(self):
        for i in range(50):
            self.auth.login("admin", "wrong", f"s{i // 4}")
        self.assertIsNone(self.auth.login("admin", PASSWORD, "fresh"))

    def test_parallel_logins_cannot_pass_lockout(self):
        results = []
        threads = [threading.Thread(target=lambda: results.append(self.auth.login("admin", "wrong", "x")))
                   for _ in range(20)]
        for t in threads:
            t.start()
        for t in threads:
            t.join()
        self.assertEqual(len(self.auth._failures["x"]), 5, "verification is serialised, the rest are refused")

    def test_non_ascii_and_bad_hash(self):
        self.assertIsNone(self.auth.login("ä", "\ud800", "z"))
        s = self.auth.login("admin", PASSWORD)
        self.assertFalse(self.auth.check_csrf(s, "ä"))
        with self.assertRaises(BadPasswordHash):
            Auth(user="admin", password_hash="pbkdf2_sha256$x$zz$yy")

    def test_session_expiry(self):
        s = self.auth.login("admin", PASSWORD)
        self.assertIsNotNone(self.auth.session(s.sid))
        self.clock.t += 8 * 3600 + 1
        self.assertIsNone(self.auth.session(s.sid))

    def test_ticket_is_one_time_and_bound(self):
        s = self.auth.login("admin", PASSWORD)
        other = self.auth.login("admin", PASSWORD)
        t = self.auth.issue_ticket(s, "a", "payload")
        self.assertFalse(self.auth.redeem_ticket(other, t, "a", "payload"), "other browser session")
        t = self.auth.issue_ticket(s, "a", "payload")
        self.assertFalse(self.auth.redeem_ticket(s, t, "b", "payload"), "other target")
        t = self.auth.issue_ticket(s, "a", "payload")
        self.assertFalse(self.auth.redeem_ticket(s, t, "a", "changed"), "other payload")
        t = self.auth.issue_ticket(s, "a", "payload")
        self.assertTrue(self.auth.redeem_ticket(s, t, "a", "payload"))
        self.assertFalse(self.auth.redeem_ticket(s, t, "a", "payload"), "second use")
        t = self.auth.issue_ticket(s, "a", "payload")
        self.clock.t += 121
        self.assertFalse(self.auth.redeem_ticket(s, t, "a", "payload"), "expired")

    def test_logout_drops_tickets(self):
        s = self.auth.login("admin", PASSWORD)
        t = self.auth.issue_ticket(s, "a", "p")
        self.auth.logout(s.sid)
        self.assertIsNone(self.auth.session(s.sid))
        self.assertFalse(self.auth.redeem_ticket(s, t, "a", "p"))


class UnitTests(unittest.TestCase):
    def test_classify(self):
        self.assertEqual(classify("❯ 1. Yes, I trust this folder", False), "trust_prompt")
        self.assertEqual(classify("Sign in with ChatGPT", False), "auth_prompt")
        self.assertEqual(classify("hello", False), "running")
        self.assertEqual(classify("Yes, I trust this folder", True), "exited")
        answered = "Do you trust this folder? [y/N]\ny\nTrusted. Type a line\n> \n\n"
        self.assertEqual(classify(answered, False), "running")
        claude = " Quick safety check\n\n ❯ 1. Yes, I trust this folder\n   2. No, exit\n\n Enter to confirm · Esc to exit\n"
        self.assertEqual(classify(claude, False), "trust_prompt")

    def test_sanitize_screen_keeps_only_sgr(self):
        raw = "\x1b[31mred\x1b[0m \x1b]8;;http://evil.example/\x1b\\link\x1b]8;;\x1b\\ \x1b]52;c;Zm9v\x07x\x1bcz\x07"
        out = sanitize_screen(raw)
        self.assertEqual(out, "\x1b[31mred\x1b[0m link xcz")
        self.assertNotIn("evil", out)

    def test_strip_ansi(self):
        self.assertEqual(strip_ansi("\x1b[31mred\x1b[0m \x1b]0;title\x07x"), "red x")

    def test_normalize_input(self):
        self.assertEqual(normalize_input({"text": "y", "keys": ["Enter"]})[:3], ("y", ["Enter"], False))
        for bad in ({}, {"text": 1}, {"keys": ["F13"]}, {"text": "x" * 5000}, {"keys": "Enter"},
                    {"text": "a\nb"}, {"text": "\x03"}, {"text": "\x1b[2J"}, {"text": "y", "secret": "yes"}):
            with self.assertRaises(ValueError):
                normalize_input(bad)

    def test_tmux_requires_absolute_socket(self):
        with self.assertRaises(ValueError):
            Tmux("relative.sock")

    def test_session_names(self):
        for bad in ("", "A", "-x", "a b", "a;b", "a" * 41, "x:y", "=x", "a\n", None, ["a"]):
            with self.assertRaises(ValueError):
                Tmux.check_name(bad)
        self.assertEqual(Tmux.check_name("demo-1"), "demo-1")

    def test_audit_append_only(self):
        with tempfile.TemporaryDirectory() as d:
            log = AuditLog(os.path.join(d, "a", "audit.jsonl"))
            log.write("one", x=1)
            log.write("two", text="ä")
            rows = log.tail()
            self.assertEqual([r["event"] for r in rows], ["one", "two"])
            self.assertEqual(os.stat(log.path).st_mode & 0o777, 0o600)


@unittest.skipUnless(HAS_TMUX, "tmux not installed")
class ServerTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.dir = tempfile.mkdtemp(prefix="fleet-test-")
        cls.tmux = Tmux(os.path.join(cls.dir, "tmux.sock"))
        cls.audit = AuditLog(os.path.join(cls.dir, "audit.jsonl"))
        app = App(hosts={"local": cls.make_host()}, auth=Auth(user="admin", password_hash=hash_password(PASSWORD, iterations=1000)),
                  audit=cls.audit, static_dir=STATIC)
        cls.server = build_server(app, "127.0.0.1", 0)
        cls.port = cls.server.server_address[1]
        threading.Thread(target=cls.server.serve_forever, daemon=True).start()

    @classmethod
    def make_host(cls):
        return LocalHost(cls.tmux, work_dir=cls.dir)

    @classmethod
    def tearDownClass(cls):
        cls.server.shutdown()
        if getattr(cls, "host_server", None):
            cls.host_server.shutdown()
            cls.host_server.server_close()
        cls.tmux.kill_server()
        shutil.rmtree(cls.dir, ignore_errors=True)

    def req(self, method, path, body=None, cookie=None, csrf=None, origin=None, ctype="application/json",
            headers=None):
        conn = http.client.HTTPConnection("127.0.0.1", self.port, timeout=10)
        headers = dict(headers or {})
        if cookie:
            headers["Cookie"] = f"fleet_sid={cookie}"
        if csrf:
            headers["X-CSRF-Token"] = csrf
        if origin:
            headers["Origin"] = origin
        data = None
        if body is not None:
            data = json.dumps(body).encode() if ctype == "application/json" and not isinstance(body, bytes) else body
            headers["Content-Type"] = ctype
        conn.request(method, path, body=data, headers=headers)
        res = conn.getresponse()
        raw = res.read()
        out = json.loads(raw) if raw and res.getheader("Content-Type", "").startswith("application/json") else raw
        return res.status, out, res

    def login(self):
        status, body, res = self.req("POST", "/api/login", {"user": "admin", "password": PASSWORD})
        self.assertEqual(status, 200)
        cookie = res.getheader("Set-Cookie")
        self.assertIn("HttpOnly", cookie)
        self.assertIn("SameSite=Strict", cookie)
        return cookie.split(";")[0].split("=", 1)[1], body["csrf"]

    def wait_for(self, name, needle, timeout=5.0):
        end = time.time() + timeout
        while time.time() < end:
            if needle in self.tmux.capture(name, escapes=False):
                return True
            time.sleep(0.1)
        self.fail(f"{needle!r} not seen in {name}: {self.tmux.capture(name, escapes=False)!r}")

    def test_static_and_headers(self):
        status, body, res = self.req("GET", "/")
        self.assertEqual(status, 200)
        self.assertIn(b"<title>Fleet</title>", body)
        self.assertIn("frame-ancestors 'none'", res.getheader("Content-Security-Policy"))
        status, _, _ = self.req("GET", "/../fleet/server.py")
        self.assertEqual(status, 404)

    def test_bad_bodies_get_json_errors(self):
        for length, body in (("-1", b"{}"), ("abc", b"{}")):
            conn = http.client.HTTPConnection("127.0.0.1", self.port, timeout=5)
            conn.putrequest("POST", "/api/login")
            conn.putheader("Content-Type", "application/json")
            conn.putheader("Content-Length", length)
            conn.endheaders(body)
            res = conn.getresponse()
            self.assertEqual((res.status, json.loads(res.read())["error"]), (400, "request.length"))
        status, body, _ = self.req("POST", "/api/login", b"\xff\xfe", ctype="application/json")
        self.assertEqual((status, body["error"]), (400, "request.bad_json"))
        status, body, _ = self.req("POST", "/api/login", {"user": "\u00e4", "password": "x"})
        self.assertEqual(status, 401)
        status, _, _ = self.req("GET", "/%00x")
        self.assertEqual(status, 404)
        status, _, _ = self.req("GET", "/%2e%2e/fleet/server.py")
        self.assertEqual(status, 404)

    def test_profile_must_be_string(self):
        cookie, csrf = self.login()
        status, body, _ = self.req("POST", "/api/sessions", {"name": "p", "profile": ["shell"]}, cookie=cookie,
                                   csrf=csrf)
        self.assertEqual((status, body["error"]), (400, "session.profile_unknown"))

    def test_foreign_session_names_do_not_break_listing(self):
        cookie, _ = self.login()
        self.tmux._run("new-session", "-d", "-s", "Bad Name", "--", "/bin/sh", "-c", "sleep 30")
        try:
            status, listing, _ = self.req("GET", "/api/sessions", cookie=cookie)
            sessions = listing["sessions"] if isinstance(listing, dict) else listing
            self.assertEqual(status, 200)
            self.assertNotIn("Bad Name", [s["name"] for s in sessions])
        finally:
            self.tmux._run("kill-session", "-t", "=Bad Name", check=False)

    def test_trailing_semicolon_is_sent_exactly(self):
        self.tmux.new_session("semi", ["/bin/sh", "-c", "read l; echo \"got:$l\"; sleep 5"])
        pane = self.tmux.get("semi").pane_id
        self.tmux.send_text(pane, "ls;")
        self.tmux.send_key(pane, "Enter")
        self.wait_for("semi", "got:ls;")
        self.tmux.kill_session("semi")

    def test_ticket_bound_to_pane_not_name(self):
        cookie, csrf = self.login()
        self.req("POST", "/api/sessions", {"name": "re", "profile": "clock"}, cookie=cookie, csrf=csrf)
        status, prep, _ = self.req("POST", "/api/hosts/local/sessions/re/input/prepare", {"text": "x"}, cookie=cookie, csrf=csrf)
        self.assertEqual(status, 200)
        self.req("DELETE", "/api/hosts/local/sessions/re", cookie=cookie, csrf=csrf)
        self.req("POST", "/api/sessions", {"name": "re", "profile": "clock"}, cookie=cookie, csrf=csrf)
        status, body, _ = self.req("POST", "/api/hosts/local/sessions/re/input/confirm", {"ticket": prep["ticket"], "text": "x"},
                                   cookie=cookie, csrf=csrf)
        self.assertEqual((status, body["error"]), (403, "input.ticket"))
        self.req("DELETE", "/api/hosts/local/sessions/re", cookie=cookie, csrf=csrf)

    def test_secret_input_is_not_logged_in_clear(self):
        cookie, csrf = self.login()
        self.req("POST", "/api/sessions", {"name": "sec", "profile": "shell"}, cookie=cookie, csrf=csrf)
        body = {"text": "hunter2-token", "keys": [], "secret": True}
        _, prep, _ = self.req("POST", "/api/hosts/local/sessions/sec/input/prepare", body, cookie=cookie, csrf=csrf)
        status, _, _ = self.req("POST", "/api/hosts/local/sessions/sec/input/confirm", {**body, "ticket": prep["ticket"]},
                                cookie=cookie, csrf=csrf)
        self.assertEqual(status, 200)
        with open(self.audit.path, encoding="utf-8") as fh:
            self.assertNotIn("hunter2-token", fh.read())
        events = [r["event"] for r in self.audit.tail() if r.get("session") == "sec"]
        self.assertEqual(events[-2:], ["input.attempt", "input.sent"])
        self.req("DELETE", "/api/hosts/local/sessions/sec", cookie=cookie, csrf=csrf)

    def test_nothing_sent_when_audit_fails(self):
        cookie, csrf = self.login()
        self.req("POST", "/api/sessions", {"name": "nolog", "profile": "demo-agent"}, cookie=cookie, csrf=csrf)
        self.wait_for("nolog", "Do you trust")
        _, prep, _ = self.req("POST", "/api/hosts/local/sessions/nolog/input/prepare", {"text": "y", "keys": ["Enter"]},
                              cookie=cookie, csrf=csrf)
        orig = self.audit.write

        def broken(event, **fields):
            if event == "input.attempt":
                raise OSError(28, "No space left on device")
            return orig(event, **fields)

        self.audit.write = broken
        try:
            status, body, _ = self.req("POST", "/api/hosts/local/sessions/nolog/input/confirm",
                                       {"ticket": prep["ticket"], "text": "y", "keys": ["Enter"]},
                                       cookie=cookie, csrf=csrf)
        finally:
            self.audit.write = orig
        self.assertEqual((status, body["error"]), (503, "audit.unavailable"))
        time.sleep(0.3)
        self.assertNotIn("Trusted.", self.tmux.capture("nolog", escapes=False))
        self.req("DELETE", "/api/hosts/local/sessions/nolog", cookie=cookie, csrf=csrf)

    def test_delete_and_logout_need_csrf(self):
        cookie, csrf = self.login()
        status, body, _ = self.req("DELETE", "/api/hosts/local/sessions/none", cookie=cookie)
        self.assertEqual((status, body["error"]), (403, "auth.csrf"))
        status, body, _ = self.req("POST", "/api/logout", cookie=cookie, csrf="wrong", body={})
        self.assertEqual((status, body["error"]), (403, "auth.csrf"))
        status, _, _ = self.req("POST", "/api/logout", cookie=cookie, csrf=csrf, body={})
        self.assertEqual(status, 200)
        status, _, _ = self.req("GET", "/api/sessions", cookie=cookie)
        self.assertEqual(status, 401)

    def test_requires_login(self):
        for method, path in (("GET", "/api/sessions"), ("GET", "/api/audit"), ("POST", "/api/sessions")):
            status, body, _ = self.req(method, path, {} if method == "POST" else None)
            self.assertEqual(status, 401, path)
        status, _, _ = self.req("POST", "/api/login", {"user": "admin", "password": "nope"})
        self.assertEqual(status, 401)

    def test_bearer_token_is_not_accepted(self):
        cookie, csrf = self.login()
        conn = http.client.HTTPConnection("127.0.0.1", self.port, timeout=10)
        conn.request("GET", "/api/sessions", headers={"Authorization": f"Bearer {cookie}"})
        self.assertEqual(conn.getresponse().status, 401)

    def test_mutations_need_csrf_origin_and_json(self):
        cookie, csrf = self.login()
        status, body, _ = self.req("POST", "/api/sessions", {"name": "x1", "profile": "clock"}, cookie=cookie)
        self.assertEqual((status, body["error"]), (403, "auth.csrf"))
        status, body, _ = self.req("POST", "/api/sessions", {"name": "x1", "profile": "clock"}, cookie=cookie,
                                   csrf=csrf, origin="http://evil.example")
        self.assertEqual((status, body["error"]), (403, "auth.origin"))
        status, body, _ = self.req("POST", "/api/sessions", b"name=x1", cookie=cookie, csrf=csrf,
                                   ctype="application/x-www-form-urlencoded")
        self.assertEqual(status, 415)
        status, body, _ = self.req("POST", "/api/sessions", {"name": "x1", "profile": "rm-rf"}, cookie=cookie,
                                   csrf=csrf)
        self.assertEqual((status, body["error"]), (400, "session.profile_unknown"))

    def test_session_lifecycle_and_confirmed_write(self):
        cookie, csrf = self.login()
        origin = f"http://127.0.0.1:{self.port}"
        status, _, _ = self.req("POST", "/api/sessions", {"name": "demo", "profile": "demo-agent"},
                                cookie=cookie, csrf=csrf, origin=origin)
        self.assertEqual(status, 201)
        self.wait_for("demo", "Do you trust this folder?")

        status, listing, _ = self.req("GET", "/api/sessions", cookie=cookie)
        sessions = listing["sessions"] if isinstance(listing, dict) else listing
        demo = next(s for s in sessions if s["name"] == "demo")
        self.assertEqual(demo["state"], "trust_prompt")

        status, screen, _ = self.req("GET", "/api/hosts/local/sessions/demo/screen", cookie=cookie)
        self.assertEqual(status, 200)
        self.assertEqual((screen["width"], screen["height"]), (120, 36))

        # Prepare alone writes nothing.
        status, prep, _ = self.req("POST", "/api/hosts/local/sessions/demo/input/prepare", {"text": "y", "keys": ["Enter"]},
                                   cookie=cookie, csrf=csrf)
        self.assertEqual(status, 200)
        time.sleep(0.3)
        self.assertNotIn("Trusted.", self.tmux.capture("demo", escapes=False))

        # A ticket for other input is refused and consumed.
        status, body, _ = self.req("POST", "/api/hosts/local/sessions/demo/input/confirm",
                                   {"ticket": prep["ticket"], "text": "n", "keys": ["Enter"]},
                                   cookie=cookie, csrf=csrf)
        self.assertEqual((status, body["error"]), (403, "input.ticket"))
        status, _, _ = self.req("POST", "/api/hosts/local/sessions/demo/input/confirm",
                                {"ticket": prep["ticket"], "text": "y", "keys": ["Enter"]},
                                cookie=cookie, csrf=csrf)
        self.assertEqual(status, 403, "ticket was consumed by the failed attempt")

        status, prep, _ = self.req("POST", "/api/hosts/local/sessions/demo/input/prepare", {"text": "y", "keys": ["Enter"]},
                                   cookie=cookie, csrf=csrf)
        status, _, _ = self.req("POST", "/api/hosts/local/sessions/demo/input/confirm",
                                {"ticket": prep["ticket"], "text": "y", "keys": ["Enter"]},
                                cookie=cookie, csrf=csrf)
        self.assertEqual(status, 200)
        self.wait_for("demo", "Trusted.")
        status, screen, _ = self.req("GET", "/api/hosts/local/sessions/demo/screen", cookie=cookie)
        self.assertEqual(screen["state"], "running")

        events = [r["event"] for r in self.audit.tail()]
        self.assertIn("input.sent", events)
        self.assertIn("input.rejected", events)
        sent = [r for r in self.audit.tail() if r["event"] == "input.sent" and r["session"] == "demo"][-1]
        self.assertEqual((sent["user"], sent["session"], sent["text"], sent["keys"]), ("admin", "demo", "y", ["Enter"]))

        status, _, _ = self.req("DELETE", "/api/hosts/local/sessions/demo", cookie=cookie, csrf=csrf)
        self.assertEqual(status, 200)
        self.assertFalse(self.tmux.has_session("demo"))

    def test_no_input_to_exited_pane(self):
        cookie, csrf = self.login()
        self.req("POST", "/api/sessions", {"name": "short", "profile": "demo-agent"}, cookie=cookie, csrf=csrf)
        self.tmux._run("send-keys", "-t", "=short:", "C-d")
        end = time.time() + 5
        while time.time() < end and not any(s.pane_dead for s in self.tmux.list_sessions() if s.name == "short"):
            time.sleep(0.1)
        status, body, _ = self.req("POST", "/api/hosts/local/sessions/short/input/prepare", {"text": "y"},
                                   cookie=cookie, csrf=csrf)
        self.assertEqual((status, body["error"]), (409, "session.exited"))
        self.req("DELETE", "/api/hosts/local/sessions/short", cookie=cookie, csrf=csrf)

    def test_uses_own_socket_and_config_only(self):
        # The default server of the account and ~/.tmux.conf must never be used.
        import subprocess
        real = subprocess.run
        seen = []

        def capture_run(argv, **kw):
            seen.append((argv, kw.get("env", {})))
            return real(argv, **kw)

        subprocess.run = capture_run
        try:
            self.tmux.new_session("sock", ["/bin/sh", "-c", "sleep 5"])
            pane = self.tmux.get("sock").pane_id
            self.tmux.capture("sock")
            self.tmux.send_text(pane, "x")
            self.tmux.send_key(pane, "Enter")
            self.tmux.kill_session("sock")
        finally:
            subprocess.run = real
        self.assertTrue(seen)
        for argv, env in seen:
            self.assertEqual(argv[2:6], ["-S", self.tmux.socket, "-f", self.tmux.conf])
            self.assertFalse([k for k in env if k.startswith("TMUX")])



@unittest.skipUnless(HAS_TMUX, "tmux not installed")
class RemoteServerTests(ServerTests):
    """The same tests with the sessions in a separate pane host behind a Unix socket."""

    @classmethod
    def make_host(cls):
        path = os.path.join(cls.dir, "host.sock")
        cls.host_server = HostServer(path, LocalHost(cls.tmux, work_dir=cls.dir))
        threading.Thread(target=cls.host_server.serve_forever, daemon=True).start()
        return RemoteHost(path)

    def test_pane_host_socket_mode(self):
        self.assertEqual(os.stat(self.host_server.path).st_mode & 0o777, 0o660)

    def test_pane_host_checks_again(self):
        remote = self.app_host()
        with self.assertRaises(HostRejected):
            remote._call("POST", "/v1/sessions", {"name": "x", "profile": ["/bin/sh"]})
        with self.assertRaises(HostRejected):
            remote._call("POST", "/v1/sessions", {"name": "Bad Name", "profile": "shell"})
        with self.assertRaises(UnknownProfile):
            remote._call("POST", "/v1/sessions", {"name": "x", "profile": "nope", "argv": ["/bin/sh"]})
        with self.assertRaises(HostRejected):
            remote._call("POST", "/v1/panes/%251/key", {"key": "C-z"})
        with self.assertRaises(HostRejected):
            remote._call("POST", "/v1/panes/%251/text", {"text": "a\x1b[31m"})
        with self.assertRaises(HostRejected):
            remote._call("GET", "/v1/panes/1/capture")
        self.assertIsNone(self.tmux.get("x"))

    def test_pane_host_unreachable(self):
        cookie, csrf = self.login()
        broken = RemoteHost(os.path.join(self.dir, "missing.sock"))
        app = self.server.RequestHandlerClass.app
        saved, app.hosts = app.hosts, {"local": GuardedHost(broken)}
        try:
            status, body, _ = self.req("GET", "/api/sessions", cookie=cookie)
            self.assertEqual((status, body), (200, {"sessions": [], "hosts": {"local": "down"}}))
            status, hosts, _ = self.req("GET", "/api/hosts", cookie=cookie)
            self.assertEqual(hosts[0]["reachable"], False)
            status, body, _ = self.req("GET", "/api/hosts/local/sessions/x/screen", cookie=cookie)
        finally:
            app.hosts = saved
        self.assertEqual(status, 503)
        self.assertEqual(body["error"], "host.unavailable")

    def test_session_limit_over_socket(self):
        remote = self.app_host()
        local = self.host_server.RequestHandlerClass.host
        saved, local.max_sessions = local.max_sessions, len(self.tmux.list_sessions())
        try:
            with self.assertRaises(HostLimit):
                remote.create("over", "clock")
        finally:
            local.max_sessions = saved
        self.assertIsNone(self.tmux.get("over"))

    def test_long_non_ascii_input(self):
        remote = self.app_host()
        remote.create("wide", "clock")
        try:
            remote.send_text(remote.get("wide").pane_id, "ä" * 4096)
        finally:
            remote.kill("wide")

    def app_host(self):
        return self.server.RequestHandlerClass.app.hosts["local"].inner


class PaneHostRecordTests(unittest.TestCase):
    def test_client_drops_malformed_records(self):
        good = {"name": "a", "session_id": "$1", "pane_id": "%3", "server_pid": "9", "width": 80,
                "height": 24, "created": 1, "activity": 2, "pane_dead": False, "command": "sh"}
        self.assertIsNotNone(_session_from(good))
        self.assertIsNone(_session_from({**good, "name": "Bad\nName"}))
        self.assertIsNone(_session_from({**good, "pane_id": "%3;kill-server"}))
        self.assertIsNone(_session_from({**good, "width": "wide"}))
        self.assertIsNone(_session_from({k: v for k, v in good.items() if k != "pane_id"}))


class HostileHostTests(unittest.TestCase):
    """The pane host shares its uid with the session programs and may be replaced
    by one of them. Whatever it answers, the client must fail cleanly."""

    def serve(self, payload: bytes, delay: float = 0.0):
        import socket as _socket
        d = tempfile.mkdtemp(prefix="fleet-hostile-")
        self.addCleanup(shutil.rmtree, d, True)
        path = os.path.join(d, "host.sock")
        srv = _socket.socket(_socket.AF_UNIX)
        srv.bind(path)
        srv.listen(4)
        self.addCleanup(srv.close)

        def run():
            while True:
                try:
                    conn, _ = srv.accept()
                except OSError:
                    return
                try:
                    conn.recv(65536)
                    if delay:
                        for b in payload:
                            conn.sendall(bytes([b]))
                            time.sleep(delay)
                    else:
                        conn.sendall(payload)
                except OSError:
                    pass
                finally:
                    conn.close()
        threading.Thread(target=run, daemon=True).start()
        return RemoteHost(path, timeout=1.0, deadline=1.5)

    def answer(self, body: bytes, status: str = "200 OK") -> bytes:
        return (f"HTTP/1.0 {status}\r\nContent-Type: application/json\r\n"
                f"Content-Length: {len(body)}\r\n\r\n").encode() + body

    def test_garbage_status_line(self):
        with self.assertRaises(HostUnavailable):
            self.serve(b"NOT HTTP AT ALL\r\n\r\n").list_sessions()

    def test_not_json(self):
        with self.assertRaises(HostUnavailable):
            self.serve(self.answer(b"<html>")).list_sessions()

    def test_deep_json(self):
        with self.assertRaises(HostUnavailable):
            self.serve(self.answer(b"[" * 100000 + b"]" * 100000)).list_sessions()

    def test_too_large(self):
        with self.assertRaises(HostUnavailable):
            self.serve(self.answer(b'"' + b"x" * (70 * 1024) + b'"')).list_sessions()

    def test_infinity_and_bad_ids_dropped(self):
        rec = {"name": "a", "session_id": "$1", "pane_id": "%3", "server_pid": "9", "width": 80,
               "height": 24, "created": 1, "activity": 2, "pane_dead": False, "command": "sh"}
        body = json.dumps([rec, {**rec, "name": "b", "server_pid": "9" * 5000}]).replace(
            "]", ', {"name": "c", "session_id": "$2", "pane_id": "%4", "server_pid": "9", "width": Infinity, '
                 '"height": 24, "created": 1, "activity": 2, "pane_dead": false, "command": "sh"}]')
        self.assertEqual([s.name for s in self.serve(self.answer(body.encode())).list_sessions()], ["a"])

    def test_long_error_description_is_cut(self):
        body = json.dumps({"error": "tmux", "description": "\x1b[31m" + "y" * 100000}).encode()
        host = self.serve(self.answer(body, "502 Bad Gateway"))
        with self.assertRaises(Exception) as ctx:
            host.kill("a")
        self.assertLessEqual(len(str(ctx.exception)), 200)
        self.assertNotIn("\x1b", str(ctx.exception))

    def test_invalid_on_read_is_not_value_error(self):
        body = json.dumps({"error": "invalid", "description": "no"}).encode()
        with self.assertRaises(HostRejected):
            self.serve(self.answer(body, "400 Bad Request")).list_sessions()

    def test_trickle_hits_deadline(self):
        start = time.monotonic()
        with self.assertRaises(HostUnavailable):
            self.serve(self.answer(b"[]" + b" " * 200), delay=0.05).list_sessions()
        self.assertLess(time.monotonic() - start, 4)


@unittest.skipUnless(HAS_TMUX, "tmux not installed")
class MultiHostTests(unittest.TestCase):
    """Two pane hosts behind one web service: same session name on both."""

    @classmethod
    def setUpClass(cls):
        cls.dir = tempfile.mkdtemp(prefix="fleet-multi-")
        cls.tmuxes, cls.host_servers, hosts = {}, [], {}
        for hn in ("alpha", "beta"):
            t = Tmux(os.path.join(cls.dir, f"{hn}-tmux.sock"))
            srv = HostServer(os.path.join(cls.dir, f"{hn}.sock"), LocalHost(t, work_dir=cls.dir))
            threading.Thread(target=srv.serve_forever, daemon=True).start()
            cls.tmuxes[hn], hosts[hn] = t, RemoteHost(srv.path)
            cls.host_servers.append(srv)
        hosts["gone"] = RemoteHost(os.path.join(cls.dir, "gone.sock"))
        # A pane host that accepts and then trickles: it must not delay or hide the others.
        import socket as _socket
        slow_path = os.path.join(cls.dir, "slow.sock")
        cls.slow = _socket.socket(_socket.AF_UNIX)
        cls.slow.bind(slow_path)
        cls.slow.listen(16)

        def trickle():
            while True:
                try:
                    conn, _ = cls.slow.accept()
                except OSError:
                    return

                def drip(c=conn):
                    try:
                        c.recv(65536)
                        for b in b"HTTP/1.0 200 OK\r\nContent-Type: application/json\r\n\r\n[]":
                            c.sendall(bytes([b]))
                            time.sleep(1)
                    except OSError:
                        pass
                    finally:
                        c.close()
                threading.Thread(target=drip, daemon=True).start()
        threading.Thread(target=trickle, daemon=True).start()
        hosts["slow"] = RemoteHost(slow_path)
        cls.audit = AuditLog(os.path.join(cls.dir, "audit.jsonl"))
        app = App(hosts=hosts, auth=Auth(user="admin", password_hash=hash_password(PASSWORD, iterations=1000)),
                  audit=cls.audit, static_dir=STATIC)
        cls.server = build_server(app, "127.0.0.1", 0)
        cls.port = cls.server.server_address[1]
        threading.Thread(target=cls.server.serve_forever, daemon=True).start()

    @classmethod
    def tearDownClass(cls):
        cls.server.shutdown()
        cls.slow.close()
        for srv in cls.host_servers:
            srv.shutdown()
            srv.server_close()
        for t in cls.tmuxes.values():
            t.kill_server()
        shutil.rmtree(cls.dir, ignore_errors=True)

    req = ServerTests.req
    login = ServerTests.login

    def wait_for(self, hn, name, needle, timeout=5.0):
        end = time.time() + timeout
        while time.time() < end:
            if needle in self.tmuxes[hn].capture(name, escapes=False):
                return
            time.sleep(0.1)
        self.fail(f"{needle!r} not seen in {hn}/{name}")

    def test_hosts_listed_with_state(self):
        cookie, _ = self.login()
        status, hosts, _ = self.req("GET", "/api/hosts", cookie=cookie)
        self.assertEqual(status, 200)
        self.assertEqual([(h["name"], h["state"]) for h in hosts],
                         [("alpha", "ok"), ("beta", "ok"), ("gone", "down"), ("slow", "slow")])
        self.assertIn("demo-agent", hosts[0]["profiles"])

    def test_create_needs_host_when_several(self):
        cookie, csrf = self.login()
        status, body, _ = self.req("POST", "/api/sessions", {"name": "q", "profile": "clock"},
                                   cookie=cookie, csrf=csrf)
        self.assertEqual((status, body["error"]), (400, "host.required"))
        status, body, _ = self.req("POST", "/api/sessions", {"host": "nope", "name": "q", "profile": "clock"},
                                   cookie=cookie, csrf=csrf)
        self.assertEqual((status, body["error"]), (404, "host.not_found"))
        status, body, _ = self.req("GET", "/api/hosts/nope/sessions/q/screen", cookie=cookie)
        self.assertEqual((status, body["error"]), (404, "host.not_found"))
        for bad in (["alpha"], "x" * 5000, 7):
            status, body, _ = self.req("POST", "/api/sessions", {"host": bad, "name": "q", "profile": "clock"},
                                       cookie=cookie, csrf=csrf)
            self.assertIn(status, (400, 404))
            self.assertLess(len(json.dumps(body)), 400)

    def test_same_name_on_two_hosts(self):
        cookie, csrf = self.login()
        for hn in ("alpha", "beta"):
            status, body, _ = self.req("POST", "/api/sessions", {"host": hn, "name": "twin", "profile": "demo-agent"},
                                       cookie=cookie, csrf=csrf)
            self.assertEqual((status, body), (201, {"host": hn, "name": "twin"}))
            self.wait_for(hn, "twin", "Do you trust this folder?")
        status, listing, _ = self.req("GET", "/api/sessions", cookie=cookie)
        sessions = listing["sessions"] if isinstance(listing, dict) else listing
        start = time.monotonic()
        status, listing, _ = self.req("GET", "/api/sessions", cookie=cookie)
        self.assertLess(time.monotonic() - start, 5)  # the slow pane host costs at most the list budget
        self.assertEqual(sorted((s["host"], s["name"]) for s in listing["sessions"]),
                         [("alpha", "twin"), ("beta", "twin")])
        self.assertEqual(listing["hosts"]["alpha"], "ok")
        self.assertEqual(listing["hosts"]["gone"], "down")
        self.assertIn(listing["hosts"]["slow"], ("slow", "down"))

        body = {"text": "y", "keys": ["Enter"]}
        _, prep, _ = self.req("POST", "/api/hosts/alpha/sessions/twin/input/prepare", body, cookie=cookie, csrf=csrf)
        self.assertEqual(prep["host"], "alpha")
        # A ticket for alpha/twin is no ticket for beta/twin.
        status, _, _ = self.req("POST", "/api/hosts/beta/sessions/twin/input/confirm", {**body, "ticket": prep["ticket"]},
                                cookie=cookie, csrf=csrf)
        self.assertEqual(status, 403)
        _, prep, _ = self.req("POST", "/api/hosts/alpha/sessions/twin/input/prepare", body, cookie=cookie, csrf=csrf)
        status, _, _ = self.req("POST", "/api/hosts/alpha/sessions/twin/input/confirm",
                                {**body, "ticket": prep["ticket"]}, cookie=cookie, csrf=csrf)
        self.assertEqual(status, 200)
        self.wait_for("alpha", "twin", "Trusted.")
        self.assertNotIn("Trusted.", self.tmuxes["beta"].capture("twin", escapes=False))
        sent = [r for r in self.audit.tail(50) if r["event"] == "input.sent"]
        self.assertEqual((sent[-1]["host"], sent[-1]["session"]), ("alpha", "twin"))

        status, _, _ = self.req("GET", "/api/hosts/gone/sessions/twin/screen", cookie=cookie)
        self.assertEqual(status, 503)
        for hn in ("alpha", "beta"):
            status, _, _ = self.req("DELETE", f"/api/hosts/{hn}/sessions/twin", cookie=cookie, csrf=csrf)
            self.assertEqual(status, 200)
        killed = [r["host"] for r in self.audit.tail(50) if r["event"] == "session.killed"]
        self.assertEqual(killed[-2:], ["alpha", "beta"])


class GuardTests(unittest.TestCase):
    def test_cooldown_and_inflight_cap(self):
        now = [100.0]
        calls = []

        class Flaky:
            def profiles(self):
                calls.append(1)
                raise HostUnavailable("down")

        g = GuardedHost(Flaky(), cooldown=10, clock=lambda: now[0])
        with self.assertRaises(HostUnavailable):
            g.profiles()
        with self.assertRaises(HostUnavailable):
            g.profiles()
        self.assertEqual(len(calls), 1)  # second call did not reach the pane host
        now[0] += 11
        with self.assertRaises(HostUnavailable):
            g.profiles()
        self.assertEqual(len(calls), 2)

        gate = threading.Event()

        class Slow:
            def profiles(self):
                gate.wait(5)
                return {}

        g = GuardedHost(Slow(), max_inflight=1)
        t = threading.Thread(target=g.profiles)
        t.start()
        time.sleep(0.1)
        with self.assertRaises(HostUnavailable):
            g.profiles()  # busy: fails at once instead of queueing
        gate.set()
        t.join()
        self.assertFalse(g.down)  # busy is not a failure


class PaneHostSpecTests(unittest.TestCase):
    def test_old_variable_refused(self):
        from unittest import mock
        from fleet.server import main
        env = {k: v for k, v in os.environ.items() if not k.startswith("FLEET_")}
        env["FLEET_PANE_HOST"] = "/run/fleet-host/host.sock"
        with mock.patch.dict(os.environ, env, clear=True), mock.patch("sys.stderr"):
            self.assertEqual(main(["serve"]), 2)

    def test_parse(self):
        from fleet.server import parse_pane_hosts
        hosts = parse_pane_hosts(["a=/run/a.sock", "b=/run/b.sock"])
        self.assertEqual({k: v.path for k, v in hosts.items()}, {"a": "/run/a.sock", "b": "/run/b.sock"})
        for bad in (["A=/x"], ["a=rel.sock"], ["a=/x", "a=/y"], ["bad name=/x"], ["/run/x.sock"],
                    ["a=/run/x.sock", "b=/run/x.sock"], ["a=/run/../run/x.sock", "b=/run/x.sock"]):
            with self.assertRaises(ValueError):
                parse_pane_hosts(bad)


if __name__ == "__main__":
    unittest.main()
