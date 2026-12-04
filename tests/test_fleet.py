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
from fleet.auth import Auth, hash_password, verify_password  # noqa: E402
from fleet.server import App, build_server, normalize_input  # noqa: E402
from fleet.state import classify, strip_ansi  # noqa: E402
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

    def test_login_and_lockout(self):
        self.assertIsNone(self.auth.login("admin", "wrong"))
        self.assertIsNotNone(self.auth.login("admin", PASSWORD))
        for _ in range(5):
            self.auth.login("admin", "wrong")
        self.assertIsNone(self.auth.login("admin", PASSWORD), "locked after 5 failures")
        self.clock.t += 61
        self.assertIsNotNone(self.auth.login("admin", PASSWORD))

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

    def test_strip_ansi(self):
        self.assertEqual(strip_ansi("\x1b[31mred\x1b[0m \x1b]0;title\x07x"), "red x")

    def test_normalize_input(self):
        self.assertEqual(normalize_input({"text": "y", "keys": ["Enter"]})[:2], ("y", ["Enter"]))
        for bad in ({}, {"text": 1}, {"keys": ["F13"]}, {"text": "x" * 5000}, {"keys": "Enter"}):
            with self.assertRaises(ValueError):
                normalize_input(bad)

    def test_tmux_requires_absolute_socket(self):
        with self.assertRaises(ValueError):
            Tmux("relative.sock")

    def test_session_names(self):
        for bad in ("", "A", "-x", "a b", "a;b", "a" * 41, "x:y", "=x"):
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
        app = App(tmux=cls.tmux, auth=Auth(user="admin", password_hash=hash_password(PASSWORD, iterations=1000)),
                  audit=cls.audit, static_dir=STATIC, work_dir=cls.dir)
        cls.server = build_server(app, "127.0.0.1", 0)
        cls.port = cls.server.server_address[1]
        threading.Thread(target=cls.server.serve_forever, daemon=True).start()

    @classmethod
    def tearDownClass(cls):
        cls.server.shutdown()
        cls.tmux.kill_server()
        shutil.rmtree(cls.dir, ignore_errors=True)

    def req(self, method, path, body=None, cookie=None, csrf=None, origin=None, ctype="application/json"):
        conn = http.client.HTTPConnection("127.0.0.1", self.port, timeout=10)
        headers = {}
        if cookie:
            headers["Cookie"] = f"fleet_sid={cookie}"
        if csrf:
            headers["X-CSRF-Token"] = csrf
        if origin:
            headers["Origin"] = origin
        data = None
        if body is not None:
            data = json.dumps(body).encode() if ctype == "application/json" else body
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

        status, sessions, _ = self.req("GET", "/api/sessions", cookie=cookie)
        demo = next(s for s in sessions if s["name"] == "demo")
        self.assertEqual(demo["state"], "trust_prompt")

        status, screen, _ = self.req("GET", "/api/sessions/demo/screen", cookie=cookie)
        self.assertEqual(status, 200)
        self.assertEqual((screen["width"], screen["height"]), (120, 36))

        # Prepare alone writes nothing.
        status, prep, _ = self.req("POST", "/api/sessions/demo/input/prepare", {"text": "y", "keys": ["Enter"]},
                                   cookie=cookie, csrf=csrf)
        self.assertEqual(status, 200)
        time.sleep(0.3)
        self.assertNotIn("Trusted.", self.tmux.capture("demo", escapes=False))

        # A ticket for other input is refused and consumed.
        status, body, _ = self.req("POST", "/api/sessions/demo/input/confirm",
                                   {"ticket": prep["ticket"], "text": "n", "keys": ["Enter"]},
                                   cookie=cookie, csrf=csrf)
        self.assertEqual((status, body["error"]), (403, "input.ticket"))
        status, _, _ = self.req("POST", "/api/sessions/demo/input/confirm",
                                {"ticket": prep["ticket"], "text": "y", "keys": ["Enter"]},
                                cookie=cookie, csrf=csrf)
        self.assertEqual(status, 403, "ticket was consumed by the failed attempt")

        status, prep, _ = self.req("POST", "/api/sessions/demo/input/prepare", {"text": "y", "keys": ["Enter"]},
                                   cookie=cookie, csrf=csrf)
        status, _, _ = self.req("POST", "/api/sessions/demo/input/confirm",
                                {"ticket": prep["ticket"], "text": "y", "keys": ["Enter"]},
                                cookie=cookie, csrf=csrf)
        self.assertEqual(status, 200)
        self.wait_for("demo", "Trusted.")

        events = [r["event"] for r in self.audit.tail()]
        self.assertIn("input.sent", events)
        self.assertIn("input.rejected", events)
        sent = [r for r in self.audit.tail() if r["event"] == "input.sent"][-1]
        self.assertEqual((sent["user"], sent["session"], sent["text"], sent["keys"]), ("admin", "demo", "y", ["Enter"]))

        status, _, _ = self.req("DELETE", "/api/sessions/demo", cookie=cookie, csrf=csrf)
        self.assertEqual(status, 200)
        self.assertFalse(self.tmux.has_session("demo"))

    def test_no_input_to_exited_pane(self):
        cookie, csrf = self.login()
        self.req("POST", "/api/sessions", {"name": "short", "profile": "demo-agent"}, cookie=cookie, csrf=csrf)
        self.tmux._run("send-keys", "-t", "=short:", "C-d")
        end = time.time() + 5
        while time.time() < end and not any(s.pane_dead for s in self.tmux.list_sessions() if s.name == "short"):
            time.sleep(0.1)
        status, body, _ = self.req("POST", "/api/sessions/short/input/prepare", {"text": "y"},
                                   cookie=cookie, csrf=csrf)
        self.assertEqual((status, body["error"]), (409, "session.exited"))
        self.req("DELETE", "/api/sessions/short", cookie=cookie, csrf=csrf)

    def test_uses_own_socket_only(self):
        # The default server of the account must not be touched: every argv carries -S.
        calls = []
        orig = self.tmux._run

        def spy(*args, check=True):
            calls.append(args)
            return orig(*args, check=check)

        self.tmux._run = spy
        try:
            self.tmux.list_sessions()
        finally:
            self.tmux._run = orig
        self.assertTrue(calls)
        import subprocess
        real = subprocess.run
        seen = []

        def capture_run(argv, **kw):
            seen.append(argv)
            return real(argv, **kw)

        subprocess.run = capture_run
        try:
            self.tmux.list_sessions()
        finally:
            subprocess.run = real
        self.assertTrue(all(a[2] == "-S" and a[3] == self.tmux.socket for a in seen))


if __name__ == "__main__":
    unittest.main()
