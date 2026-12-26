# SPDX-License-Identifier: Apache-2.0
"""Integration tests: the drone's control part between the kernel mock and a real pane host.

Each test starts the kernel mock (``MOCK_KERNEL``, default ``flotte-mock-kernel``), a pane host
(``PANEHOST``, default ``i3cm-flotte-panehost``) with real tmux, and the drone (``DRONE``, default
``i3cm-flotte-drone``), each as its own program in a temporary directory. The tests act as the
people of the tenant through the mock's HTTP API only. The agent registers its pane with its own
token (``POST /v1/orders``), as the pane host's helper does before the program starts; the
enrolment tool (``ENROLL``, default ``i3cm-flotte-enroll``) leaves that token in the agent's home.
Codes delivered sealed for the drone's key are sealed with the helper ``tests/seal.py``
(``python3-cryptography``).
"""

from __future__ import annotations

import base64
import json
import os
import shlex
import signal
import socket
import stat
import subprocess
import sys
import tempfile
import threading
import time
import unittest
import urllib.error
import urllib.parse
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

MOCK = shlex.split(os.environ.get("MOCK_KERNEL", "flotte-mock-kernel"))
PANEHOST = shlex.split(os.environ.get("PANEHOST", "i3cm-flotte-panehost"))
DRONE = shlex.split(os.environ.get("DRONE", "i3cm-flotte-drone"))
ENROLL = shlex.split(os.environ.get("ENROLL", "i3cm-flotte-enroll"))

PROFILES = {
    "shell": {"argv": ["/bin/sh", "-c", "exec cat"], "description": "echoes what is typed"},
    "demo-agent": {
        "argv": ["/bin/sh", "-c",
                 'printf "Do you trust this folder? [y/N]\\n"; read -r a; '
                 'printf "Trusted. Type a line\\n> \\n"; exec cat'],
        "description": "asks a trust question",
    },
}


def free_port() -> int:
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    port = s.getsockname()[1]
    s.close()
    return port


def wait_for(fn, timeout=20.0, step=0.2):
    end = time.monotonic() + timeout
    last = None
    while time.monotonic() < end:
        last = fn()
        if last:
            return last
        time.sleep(step)
    return last


class Http:
    def __init__(self, base: str):
        self.base = base

    def call(self, method: str, path: str, body=None, token: str | None = None, headers: dict | None = None):
        data = None if body is None else json.dumps(body).encode()
        req = urllib.request.Request(self.base + path, data=data, method=method)
        if data is not None:
            req.add_header("Content-Type", "application/json")
        if token:
            req.add_header("Authorization", "Bearer " + token)
        for k, v in (headers or {}).items():
            req.add_header(k, v)
        try:
            with urllib.request.urlopen(req, timeout=70) as r:
                return r.status, json.loads(r.read() or b"null")
        except urllib.error.HTTPError as e:
            return e.code, json.loads(e.read() or b"null")


class World(unittest.TestCase):
    """Kernel mock, pane host and drone for one test."""

    def setUp(self):
        self.tmp = tempfile.mkdtemp(prefix="flotte-e2e-")
        self.procs = []
        port = free_port()
        self.http = Http(f"http://127.0.0.1:{port}")
        self.start(MOCK + ["--listen", f"127.0.0.1:{port}"], "mock.log")
        self.assertTrue(wait_for(self._mock_up), "the kernel mock did not come up")
        self.socket = os.path.join(self.tmp, "ph.sock")
        homes = self.homes = os.path.join(self.tmp, "homes")
        os.mkdir(homes, 0o700)
        profiles = os.path.join(self.tmp, "profiles.json")
        with open(profiles, "w", encoding="utf-8") as fh:
            json.dump(PROFILES, fh)
        self.panehost = self.start(PANEHOST + ["--socket", self.socket, "--homes", homes, "--profiles", profiles,
                                               "--kernel", self.panehost_kernel(), "--tenant", "test"],
                                   "panehost.log")
        self.assertTrue(wait_for(lambda: os.path.exists(self.socket)), "the pane host did not come up")
        # people and accounts
        self.admin = self.account("person", "admin")
        self.op = self.account("person", "operator")
        self.friend = self.account("person", "friend")
        self.drone = self.account("drone", "fleet-drone")
        self.agent_account = self.account("agent", "agent-alpha")
        self.ctl("assign", {"profile": "flotte:fleetAdmin", "holder": self.admin["id"], "room": "flotte"})
        self.ctl("assign", {"profile": "test:accountReader", "holder": self.admin["id"], "room": "root"})
        self.ctl("assign", {"profile": "test:accountReader", "holder": self.op["id"], "room": "root"})
        r = self.ok(self.admin, "createFleet", {"name": "alpha", "maxAgents": 4})
        self.fleet, self.fleet_room = r["fleet"], r["room"]
        self.ok(self.admin, "bindDrone", {"fleet": self.fleet, "drone": self.drone["id"]})
        self.ctl("assign", {"profile": "flotte:operator", "holder": self.op["id"], "room": self.fleet_room})

    def tearDown(self):
        for p in reversed(self.procs):
            p.terminate()
            try:
                p.wait(5)
            except subprocess.TimeoutExpired:
                p.kill()

    # -- helpers -------------------------------------------------------------------------------

    def panehost_kernel(self) -> str:
        """The kernel address the pane host's helpers use."""
        return self.http.base

    def start(self, args, log_name, env=None):
        log = open(os.path.join(self.tmp, log_name), "w+", encoding="utf-8")
        p = subprocess.Popen(args, stdout=log, stderr=subprocess.STDOUT, env=env)
        p.log = log
        self.procs.append(p)
        return p

    def output(self, p) -> str:
        p.log.seek(0)
        return p.log.read()

    def _mock_up(self) -> bool:
        try:
            return self.http.call("GET", "/mock/now")[0] == 200
        except OSError:
            return False

    def ctl(self, what, body=None):
        status, v = self.http.call("POST", "/mock/" + what, body or {})
        self.assertEqual(status, 200, v)
        return v

    def account(self, kind, login):
        return self.ctl("accounts", {"kind": kind, "login": login})

    def call(self, who, op, params, key=None):
        headers = {"Idempotency-Key": key} if key else None
        return self.http.call("POST", f"/v1/modules/flotte/ops/{op}", params, who["token"], headers)

    def ok(self, who, op, params):
        status, v = self.call(who, op, params)
        self.assertEqual(status, 200, f"{op}: {v}")
        return v

    def start_drone(self, token_file=None, reconcile_s=None):
        if token_file is None:
            token_file = os.path.join(self.tmp, "token")
            fd = os.open(token_file, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
            os.write(fd, self.drone["token"].encode())
            os.close(fd)
        env = dict(os.environ, I3CM_FLOTTE_SOCKET=self.socket)
        if reconcile_s is not None:
            env["I3CM_FLOTTE_RECONCILE_S"] = str(reconcile_s)
        return self.start(DRONE + ["--server", self.http.base, "--token-file", token_file], "drone.log", env)

    def running_drone(self, reconcile_s=None):
        """Starts the drone and waits until it has registered (agents need its profiles)."""
        p = self.start_drone(reconcile_s=reconcile_s)
        fleet = lambda: self.http.call("GET", f"/v1/objects/{self.fleet}", token=self.admin["token"])[1]
        self.assertTrue(wait_for(lambda: fleet()["parts"][0]["attributes"].get("state") == "running"),
                        self.output(p))
        return p

    def fleet_state(self):
        return self.ok(self.admin, "overview", {})

    def session_of(self, view, name):
        for f in view["fleets"]:
            for a in f.get("agents", []):
                if a.get("name") == name:
                    return a
        return None

    def add_agent(self, name, profile, register=True):
        r = self.ok(self.admin, "addAgent", {"fleet": self.fleet, "name": name, "profile": profile})
        self.ok(self.admin, "linkAccount", {"agent": r["agent"], "account": self.agent_account["id"]})
        if register:
            self.register(self.agent_account, r["session"])
        return r

    def register(self, account, session):
        """The agent links its session to itself, with its own token."""
        status, v = self.http.call("POST", "/v1/orders", {"ops": [{"op": "link", "reference": "flotte:Session.account",
                                                                   "from": session, "to": account["id"]}]},
                                   token=account["token"])
        self.assertEqual(status, 200, v)

    def write_token(self, agent, token):
        d = os.path.join(self.homes, agent, ".config", "i3cm")
        os.makedirs(d, 0o700, exist_ok=True)
        fd = os.open(os.path.join(d, "token"), os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
        os.write(fd, token.encode())
        os.close(fd)

    def locks_log(self, *what):
        """Locks taken, refreshed and released, and failed attempts reported, as the mock saw them."""
        log = self.http.call("GET", "/mock/locks")[1]["locks"]
        return [e for e in log if not what or e["what"] in what]

    def gone(self, r):
        """Whether an agent and its session are deleted."""
        return all(self.http.call("GET", f"/v1/objects/{i}", token=self.admin["token"])[0] == 404
                   for i in (r["agent"], r["session"]))

    def entry(self, agent_id):
        for f in self.fleet_state()["fleets"]:
            for a in f.get("agents", []):
                if a.get("id") == agent_id:
                    return a
        return None

    def pane(self, account_id, who=None):
        return self.http.call("GET", f"/v1/agents/{account_id}/pane", token=(who or self.op)["token"])

    @staticmethod
    def part(obj, type_):
        """The attributes of one part of an object as the kernel answers it; None without it."""
        for p in (obj or {}).get("parts") or []:
            if p.get("type") == type_:
                return p.get("attributes") or {}
        return None

    def jobs(self, session, who=None):
        """The data source `jobs`: the session's job part and snapshot part (or None each)."""
        return self.ok(who or self.op, "jobs", {"session": session})

    def job(self, session, who=None):
        return self.jobs(session, who).get("job") or {}

    def job_done(self, session, seq, who=None) -> bool:
        """Whether the job with this sequence number is the session's and done."""
        j = self.job(session, who)
        return j.get("jobSeq") == seq and j.get("jobState") == "done"

    def drone_job(self, session) -> dict:
        """The session's job part as the drone reads it (also after the agent was removed)."""
        status, v = self.http.call("POST", "/v1/objects/batch", {"ids": [session]}, token=self.drone["token"])
        self.assertEqual(status, 200, v)
        return World.part((v["objects"] or [None])[0], "flotte:Job") or {}

    def ops_log(self, op=None, session=None) -> list[dict]:
        """The operations called through HTTP (the mock's log), of one operation and job."""
        status, v = self.http.call("GET", "/mock/ops")
        self.assertEqual(status, 200, v)
        return [o for o in v["ops"] if (op is None or o["op"] == op)
                and (session is None or (o.get("params") or {}).get("job") == session)]

    def before(self, op, actions, times=1):
        """Actions the mock runs before the next calls of an operation."""
        self.ctl("before-op", {"op": op, "times": times, "actions": actions})

    def session_state(self, who, session):
        status, v = self.http.call("GET", f"/v1/objects/{session}", token=who["token"])
        self.assertEqual(status, 200, v)
        return self.part(v, "flotte:Session")

    def wait_state(self, who, session, want, timeout=30.0):
        got = wait_for(lambda: self.session_state(who, session).get("state") == want, timeout)
        if not got:
            self.fail(f"session never reached {want}: {self.session_state(who, session)}\n"
                      f"drone: {self.output(self.procs[-1])}")


class DroneTests(World):

    def test_drone_registers_and_reports_profiles(self):
        self.start_drone()
        fleet = lambda: self.http.call("GET", f"/v1/objects/{self.fleet}", token=self.admin["token"])[1]
        self.assertTrue(wait_for(lambda: fleet()["parts"][0]["attributes"].get("state") == "running"),
                        self.output(self.procs[-1]))
        attrs = fleet()["parts"][0]["attributes"]
        self.assertEqual(sorted(attrs["profiles"]), ["demo-agent", "shell"])

    def test_start_show_type_stop(self):
        self.running_drone()
        r = self.add_agent("alpha", "shell")
        session = r["session"]
        self.ok(self.op, "startSession", {"agent": r["agent"]})
        self.wait_state(self.op, session, "running")
        # the operator who started holds the pane: show and type through the kernel's routes
        acct = self.agent_account["id"]
        status, v = self.http.call("GET", f"/v1/agents/{acct}/pane", token=self.op["token"])
        self.assertEqual(status, 200, v)
        status, v = self.http.call("POST", f"/v1/agents/{acct}/pane/keys", {"keys": "hello-fleet", "enter": True},
                                   token=self.op["token"])
        self.assertEqual(status, 200, v)
        # the job is a part of the session: the answer names the session and the job's number
        self.assertEqual(v["job"], session, v)
        seq = v["seq"]
        self.assertTrue(wait_for(lambda: self.job_done(session, seq)), self.output(self.procs[-1]))

        # the outcome of typing carries the screen a moment later: no new snapshot needed
        def echoed():
            s, v = self.http.call("GET", f"/v1/agents/{acct}/pane", token=self.op["token"])
            return s == 200 and "hello-fleet" in (v.get("text") or "")
        self.assertTrue(wait_for(echoed, timeout=5), self.output(self.procs[-1]))

        # a fresh snapshot shows what was typed
        def shown():
            self.ctl("advance", {"ms": 11_000})
            s, v = self.http.call("GET", f"/v1/agents/{acct}/pane", token=self.op["token"])
            return s == 200 and "hello-fleet" in (v.get("text") or "")
        self.assertTrue(wait_for(shown, step=1.0), self.output(self.procs[-1]))
        # the friend without a pane profile gets nothing
        status, v = self.http.call("GET", f"/v1/agents/{acct}/pane", token=self.friend["token"])
        self.assertEqual((status, v["error_id"]), (404, "pane.no_provider"))
        # too long an input is refused by the route
        status, v = self.http.call("POST", f"/v1/agents/{acct}/pane/keys", {"keys": "x" * 1025},
                                   token=self.op["token"])
        self.assertEqual((status, v["error_id"]), (400, "pane.keys_too_long"))
        # a token made in a browser session reads the snapshot, but does not type
        browser = self.ctl("browser-token", {"account": self.op["id"]})["token"]
        status, v = self.http.call("GET", f"/v1/agents/{acct}/pane", token=browser)
        self.assertEqual(status, 200, v)
        status, v = self.http.call("POST", f"/v1/agents/{acct}/pane/keys", {"keys": "x"}, token=browser)
        self.assertEqual((status, v["error_id"]), (403, "pane.token_required"))
        # the two operations run only from the pane routes
        for op, params in (("showPane", {"agent": acct, "object": session}),
                           ("sendKeys", {"agent": acct, "object": session, "keys": "x"})):
            status, v = self.call(self.op, op, params)
            self.assertEqual((status, v["error_id"]), (409, "operation.pane_only"))
        self.ok(self.op, "stopSession", {"agent": r["agent"]})
        self.wait_state(self.op, session, "stopped")

    def test_trust_prompt_is_reported_with_a_snapshot(self):
        self.running_drone()
        r = self.add_agent("beta", "demo-agent")
        session = r["session"]
        self.ok(self.op, "startSession", {"agent": r["agent"]})
        self.wait_state(self.op, session, "trust_prompt")
        status, v = self.http.call("GET", f"/v1/agents/{self.agent_account['id']}/pane", token=self.op["token"])
        self.assertEqual(status, 200, v)
        self.assertIn("trust", v.get("text") or "")
        # answering moves it on
        self.http.call("POST", f"/v1/agents/{self.agent_account['id']}/pane/keys", {"keys": "y", "enter": True},
                       token=self.op["token"])
        self.wait_state(self.op, session, "running")

    def test_drone_survives_events_gone(self):
        self.running_drone()
        r = self.add_agent("gamma", "shell")
        session = r["session"]
        fleet = lambda: self.http.call("GET", f"/v1/objects/{self.fleet}", token=self.admin["token"])[1]
        self.assertTrue(wait_for(lambda: fleet()["parts"][0]["attributes"].get("state") == "running"))
        self.ctl("drop-events")
        self.ok(self.op, "startSession", {"agent": r["agent"]})
        self.wait_state(self.op, session, "running", timeout=60)

    def test_a_restarted_drone_takes_open_jobs_at_once(self):
        """Jobs made while the drone was down are taken within seconds of its start, well before
        one long poll (30 s) would end: typed input from a short pause still arrives."""
        p = self.running_drone()
        r = self.add_agent("eta", "shell")
        session, acct = r["session"], self.agent_account["id"]
        self.ok(self.op, "startSession", {"agent": r["agent"]})
        self.wait_state(self.op, session, "running")

        # input typed during a short pause of the drone
        p.send_signal(signal.SIGTERM)
        self.assertEqual(p.wait(5), 0, self.output(p))
        status, v = self.http.call("POST", f"/v1/agents/{acct}/pane/keys",
                                   {"keys": "typed-while-down", "enter": True}, token=self.op["token"])
        self.assertEqual(status, 200, v)
        seq = v["seq"]
        time.sleep(0.5)
        self.assertEqual((self.job(session).get("jobSeq"), self.job(session).get("jobState")), (seq, "open"))
        began = time.monotonic()
        p = self.start_drone()
        self.assertTrue(wait_for(lambda: self.job_done(session, seq), timeout=10), self.output(p))
        self.assertLess(time.monotonic() - began, 10)
        self.assertTrue(wait_for(lambda: "typed-while-down" in (self.pane(acct)[1].get("text") or ""),
                                 timeout=5), self.output(p))

        # a stop and a start ordered while the drone is down run soon after its start
        p.send_signal(signal.SIGTERM)
        self.assertEqual(p.wait(5), 0, self.output(p))
        self.ok(self.op, "stopSession", {"agent": r["agent"]})
        self.start_drone()
        self.wait_state(self.op, session, "stopped", timeout=10)
        p = self.procs[-1]
        p.send_signal(signal.SIGTERM)
        self.assertEqual(p.wait(5), 0, self.output(p))
        self.ok(self.op, "startSession", {"agent": r["agent"]})
        self.start_drone()
        self.wait_state(self.op, session, "running", timeout=10)

    def test_a_failed_first_read_of_open_jobs_is_repeated(self):
        """When reading the open jobs fails at start, the drone reads them again soon, instead of
        waiting a long poll (30 s) for events after a head it never read up to. The client tries
        a read three times (pauses of 4 s and 8 s) before it gives up; the drone reads two
        filters at start (jobs and snapshots), so the list fails six times and both first reads
        fail whole; the drone then sets up again 2 s later."""
        p = self.running_drone()
        r = self.add_agent("theta", "shell")
        session, acct = r["session"], self.agent_account["id"]
        self.ok(self.op, "startSession", {"agent": r["agent"]})
        self.wait_state(self.op, session, "running")
        p.send_signal(signal.SIGTERM)
        self.assertEqual(p.wait(5), 0, self.output(p))
        status, v = self.http.call("POST", f"/v1/agents/{acct}/pane/keys",
                                   {"keys": "typed-before-a-failed-read", "enter": True}, token=self.op["token"])
        self.assertEqual(status, 200, v)
        seq = v["seq"]
        self.ctl("fail-lists", {"type": "flotte:Session", "times": 6})
        began = time.monotonic()
        p = self.start_drone()
        self.assertTrue(wait_for(lambda: self.job_done(session, seq), timeout=25), self.output(p))
        self.assertLess(time.monotonic() - began, 25)
        self.assertIn("open jobs:", self.output(p))
        self.assertTrue(wait_for(lambda: "typed-before-a-failed-read" in (self.pane(acct)[1].get("text") or ""),
                                 timeout=5), self.output(p))

    def test_without_a_free_event_stream_the_drone_reads_open_jobs(self):
        self.ctl("streams-full", {"on": True})
        self.running_drone()
        r = self.add_agent("epsilon", "shell")
        self.ok(self.op, "startSession", {"agent": r["agent"]})
        self.wait_state(self.op, r["session"], "running")
        self.assertIn("no event stream free", self.output(self.procs[-1]))
        self.ctl("streams-full", {"on": False})
        self.ok(self.op, "stopSession", {"agent": r["agent"]})
        self.wait_state(self.op, r["session"], "stopped")

    def test_removing_an_agent_wipes_its_home(self):
        self.running_drone(reconcile_s=1)
        r = self.add_agent("delta", "shell")
        self.ok(self.op, "startSession", {"agent": r["agent"]})
        self.wait_state(self.op, r["session"], "running")
        home = os.path.join(self.tmp, "homes", "delta")
        self.assertTrue(os.path.isdir(home))
        v = self.ok(self.admin, "removeAgent", {"agent": r["agent"]})
        self.assertEqual((v["state"], v["seq"]), ("wiping", None), v)
        self.assertTrue(wait_for(lambda: self.gone(r)), self.output(self.procs[-1]))
        self.assertFalse(os.path.exists(home))
        # one lock, one report with it; the lock went with the session
        locks = self.locks_log()
        self.assertEqual([e["what"] for e in locks], ["lock"], locks)
        self.assertEqual(locks[0]["params"],
                         {"filter": "@flotte:wipes", "limit": 1, "mode": "write", "ttl": 300})
        reports = self.ops_log("reportWipe")
        self.assertEqual([(o["params"], o["status"]) for o in reports], [({"session": r["session"]}, 200)])
        # the name and the slot are free again
        self.assertEqual(self.add_agent("delta", "shell", register=False)["slot"], r["slot"])

    def test_sigterm_ends_the_drone_at_once(self):
        """A container stop sends SIGTERM to the drone as PID 1: it ends with 0, without SIGKILL."""
        p = self.running_drone()
        p.send_signal(signal.SIGTERM)
        self.assertEqual(p.wait(5), 0, self.output(p))

    def test_without_an_accepted_token_the_drone_ends_with_4(self):
        bad = os.path.join(self.tmp, "bad-token")
        fd = os.open(bad, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
        os.write(fd, b"not-a-token")
        os.close(fd)
        p = self.start_drone(bad)
        self.assertEqual(p.wait(60), 4, self.output(p))

    def test_a_token_file_open_to_others_is_refused(self):
        loose = os.path.join(self.tmp, "loose-token")
        with open(loose, "w", encoding="utf-8") as fh:
            fh.write(self.drone["token"])
        os.chmod(loose, 0o644)
        p = self.start_drone(loose)
        self.assertEqual(p.wait(60), 4, self.output(p))


class TransactionTests(World):
    """Explicit transactions of the kernel mock, through its HTTP API."""

    def tx(self, who, path="", body=None, method="POST"):
        return self.http.call(method, "/v1/transactions" + path, body, who["token"])

    def order(self, who, tx, ops):
        return self.http.call("POST", "/v1/orders", {"transaction": tx, "ops": ops}, who["token"])

    def test_a_transaction_is_pending_until_its_end(self):
        self.ctl("assign", {"profile": "tasks:worker", "holder": self.admin["id"], "room": "flotte"})
        status, t = self.tx(self.admin, body={"ttl": 60})
        self.assertEqual((status, t["state"]), (200, "open"), t)
        task = {"op": "attach", "id": self.fleet, "type": "tasks:Task", "values": {"subject": "s", "status": "open"}}
        status, v = self.order(self.admin, t["id"], [task])
        self.assertEqual((status, v), (200, {"created": {}}))
        types = lambda: [p["type"] for p in self.http.call("GET", f"/v1/objects/{self.fleet}",
                                                           token=self.admin["token"])[1]["parts"]]
        self.assertNotIn("tasks:Task", types())
        # nobody else writes the fleet meanwhile, and nobody else sees the transaction
        status, v = self.call(self.admin, "retireFleet", {"fleet": self.fleet})
        self.assertEqual((status, v["error_id"]), (409, "lock.held"), v)
        self.assertEqual(self.tx(self.op, "/" + t["id"], method="GET")[0], 404)
        self.assertEqual(self.tx(self.op, method="GET")[1], {"items": []})
        status, v = self.tx(self.admin, f"/{t['id']}/end")
        self.assertEqual((status, v["_written"]["updated"]), (200, [self.fleet]), v)
        self.assertIn("tasks:Task", types())
        self.assertEqual(self.tx(self.admin, "?state=committed", method="GET")[1]["items"][0]["id"], t["id"])

    def test_a_transaction_past_its_deadline_is_gone(self):
        t = self.tx(self.admin, body={"ttl": 30})[1]["id"]
        held = self.ctl("hold", {"objects": [self.fleet], "ttl": 30})
        status, v = self.call(self.admin, "retireFleet", {"fleet": self.fleet})
        self.assertEqual((status, v["error_id"]), (409, "lock.held"), v)
        self.ctl("advance", {"ms": 31_000})
        status, v = self.tx(self.admin, f"/{t}/end")
        self.assertEqual((status, v["error_id"]), (409, "tx.expired"), v)
        self.assertEqual(self.tx(self.admin, f"/{t}", method="GET")[1]["cause"], "expired")
        self.assertEqual(self.tx(self.admin, f"/{held['id']}", method="GET")[0], 404, "the module's own")
        self.ok(self.admin, "retireFleet", {"fleet": self.fleet})


class JobProtocolTests(World):
    """Jobs as parts of the session: read after an event, claimed and reported with the sequence
    number read; jobs replaced under the drone, the kernel's `version.changed`, the reconcile and
    the fleet's state. The mock's log of operations shows what the drone called."""

    def started(self, name="alpha", reconcile_s=None):
        p = self.running_drone(reconcile_s=reconcile_s)
        r = self.add_agent(name, "shell")
        self.ok(self.op, "startSession", {"agent": r["agent"]})
        self.wait_state(self.op, r["session"], "running")
        return p, r

    def keys(self, text, enter=True):
        status, v = self.http.call("POST", f"/v1/agents/{self.agent_account['id']}/pane/keys",
                                   {"keys": text, "enter": enter}, token=self.op["token"])
        self.assertEqual(status, 200, v)
        return v

    def claims(self, session, from_seq=0):
        """The drone's claims at the session: (seq, status, error id)."""
        return [(o["params"].get("seq"), o["status"], o.get("error_id"))
                for o in self.ops_log("claimJob", session) if (o["params"].get("seq") or 0) >= from_seq]

    def run_reports(self, session, from_seq=0):
        """The drone's reports of the session's jobs: (seq, status, error id)."""
        return [(o["params"].get("seq"), o["status"], o.get("error_id"))
                for o in self.ops_log("reportJob", session)
                if o["params"].get("part") == "run" and (o["params"].get("seq") or 0) >= from_seq]

    def stop_order(self, r):
        return {"run": "stopSession", "as": self.op["id"], "params": {"agent": r["agent"]}}

    def test_claims_and_reports_with_the_sequence_number_read(self):
        p, r = self.started()
        s = r["session"]
        v = self.keys("seq-marker")
        self.assertEqual(v["job"], s, v)
        self.assertTrue(wait_for(lambda: self.job_done(s, v["seq"])), self.output(p))
        claims = [o for o in self.ops_log("claimJob", s) if o["params"].get("seq") == v["seq"]]
        self.assertEqual([(o["params"], o["status"]) for o in claims], [({"job": s, "seq": v["seq"]}, 200)])
        reports = [o for o in self.ops_log("reportJob", s) if o["params"].get("seq") == v["seq"]]
        self.assertEqual([(o["params"]["part"], o["params"]["outcome"], o["status"]) for o in reports],
                         [("run", "done", 200)])
        self.assertNotEqual(claims[0]["key"], reports[0]["key"])

    def test_a_job_replaced_before_the_claim_is_claimed_as_the_new_one(self):
        p, r = self.started()
        s = r["session"]
        p.send_signal(signal.SIGTERM)
        self.assertEqual(p.wait(5), 0, self.output(p))
        first = self.keys("never-typed")
        # a second input would be refused while the first waits; a stop displaces it
        second = self.ok(self.op, "stopSession", {"agent": r["agent"]})
        self.assertEqual(second["seq"], first["seq"] + 1)
        p = self.start_drone()
        self.wait_state(self.op, s, "stopped", timeout=10)
        self.assertEqual(self.claims(s, first["seq"]), [(second["seq"], 200, None)])
        self.assertTrue(wait_for(lambda: self.run_reports(s, first["seq"]) == [(second["seq"], 200, None)],
                                 timeout=5), self.run_reports(s, first["seq"]))

    def test_resume_reads_both_filters(self):
        """Work ordered while the drone is down, a job and a snapshot, is found at its start."""
        p, r = self.started()
        s, acct = r["session"], self.agent_account["id"]
        p.send_signal(signal.SIGTERM)
        self.assertEqual(p.wait(5), 0, self.output(p))
        v = self.keys("while-both-wait")
        # a snapshot older than its time: showing the pane asks for a new one
        self.ctl("advance", {"ms": 11_000})
        self.pane(acct)
        screen = self.jobs(s).get("screen") or {}
        self.assertEqual(screen.get("screenState"), "open", self.jobs(s))
        p = self.start_drone()
        self.assertTrue(wait_for(lambda: self.job_done(s, v["seq"]), timeout=10), self.output(p))

        def snapshot_done():
            sc = self.jobs(s).get("screen") or {}
            return sc.get("screenSeq", 0) >= screen["screenSeq"] and sc.get("screenState") == "done"
        self.assertTrue(wait_for(snapshot_done, timeout=10), self.output(p))
        snaps = [o for o in self.ops_log("reportJob", s) if o["params"].get("part") == "screen"]
        self.assertIn((screen["screenSeq"], 200), [(o["params"]["seq"], o["status"]) for o in snaps])
        self.assertFalse([o for o in self.ops_log("claimJob", s) if o["params"].get("part") == "screen"],
                         "a snapshot is not claimed")

    def test_an_older_drone_is_refused_at_registration(self):
        status, v = self.call(self.drone, "registerDrone",
                              {"fleet": self.fleet, "profiles": ["shell"], "droneVersion": "0.4.3"})
        self.assertEqual((status, v.get("error_id")), (409, "flotte.drone_outdated"), v)

    def test_a_job_replaced_between_read_and_claim_is_taken_after_reading_again(self):
        """The keys job is replaced by a stop just before the drone's claim, and events stop: the
        drone reads the session again after `job_taken` and carries the stop out by itself."""
        p, r = self.started()
        s = r["session"]
        self.before("claimJob", [{"mute": True}, self.stop_order(r)])
        v = self.keys("never-typed")
        began = time.monotonic()
        self.wait_state(self.op, s, "stopped", timeout=15)
        self.assertLess(time.monotonic() - began, 15)
        self.assertEqual(self.claims(s, v["seq"]),
                         [(v["seq"], 409, "flotte.job_taken"), (v["seq"] + 1, 200, None)])
        self.assertEqual(self.run_reports(s, v["seq"]), [(v["seq"] + 1, 200, None)])

    def test_a_job_replaced_before_its_report_is_closed_and_the_new_one_taken(self):
        p, r = self.started()
        s = r["session"]
        self.before("reportJob", [{"mute": True}, self.stop_order(r)])
        v = self.keys("typed-then-replaced")
        self.wait_state(self.op, s, "stopped", timeout=15)
        reports = self.run_reports(s, v["seq"])
        self.assertEqual(reports[0], (v["seq"], 409, "flotte.job_closed"), reports)
        self.assertIn((v["seq"] + 1, 200, None), reports)
        self.assertIn((v["seq"] + 1, 200, None), self.claims(s, v["seq"]))

    def test_the_drone_reads_a_session_again_at_most_five_times_in_a_row(self):
        p, r = self.started()
        s, acct = r["session"], self.agent_account["id"]
        # before every claim the input has expired (30 s) and a new one replaces it; events stop
        self.before("claimJob", [{"mute": True}, {"advance": 31_000},
                                 {"pane": acct, "as": self.op["id"], "body": {"keys": "again", "enter": False}}],
                    times=20)
        v = self.keys("first")
        self.assertTrue(wait_for(lambda: "giving up" in self.output(p), timeout=20), self.output(p))
        time.sleep(2)
        claims = self.claims(s, v["seq"])
        self.assertEqual(len(claims), 1 + 5, claims)
        self.assertTrue(all(c[1:] == (409, "flotte.job_taken") for c in claims), claims)
        self.ctl("before-op", {"op": "claimJob", "times": 0})

    def test_version_changed_repeats_the_call_with_the_same_key(self):
        p, r = self.started()
        s = r["session"]
        self.ctl("fail-ops", {"op": "claimJob", "error_id": "version.changed", "status": 409, "times": 2})
        v = self.keys("after-version-changed")
        self.assertTrue(wait_for(lambda: self.job_done(s, v["seq"])), self.output(p))
        claims = [o for o in self.ops_log("claimJob", s) if o["params"].get("seq") == v["seq"]]
        self.assertEqual([(o["status"], o.get("error_id")) for o in claims],
                         [(409, "version.changed"), (409, "version.changed"), (200, None)])
        self.assertEqual(len({o["key"] for o in claims}), 1, claims)

    def lost_claims(self, session, seq):
        """The claims of one job: the first went through, its answer got lost; the repeat with the
        same key gets no answer."""
        claims = [o for o in self.ops_log("claimJob", session) if o["params"].get("seq") == seq]
        self.assertEqual([(o["status"], o.get("error_id")) for o in claims],
                         [(502, "gateway.lost"), (409, "idempotency.secret_result")])
        self.assertEqual(len({o["key"] for o in claims}), 1, claims)

    def outcomes(self, session, seq):
        return [(o["params"].get("outcome"), o["params"].get("error"), o["status"])
                for o in self.ops_log("reportJob", session)
                if o["params"].get("part") == "run" and o["params"].get("seq") == seq]

    def test_a_lost_answer_of_the_claim_types_nothing(self):
        p, r = self.started()
        s = r["session"]
        self.ctl("lose-answers", {"op": "claimJob"})
        v = self.keys("never-typed-marker")
        self.assertTrue(wait_for(lambda: self.job(s).get("jobState") == "failed"), self.output(p))
        self.assertEqual(self.job(s).get("jobError"), "not_delivered")
        self.lost_claims(s, v["seq"])
        self.assertEqual(self.outcomes(s, v["seq"]), [("failed", "not_delivered", 200)])
        # the pane goes on, and never shows the lost input
        v = self.keys("typed-after-it")
        self.assertTrue(wait_for(lambda: self.job_done(s, v["seq"])), self.output(p))
        text = self.pane(self.agent_account["id"])[1].get("text") or ""
        self.assertIn("typed-after-it", text)
        self.assertNotIn("never-typed-marker", text)

    def test_a_lost_answer_of_the_claim_does_not_stop_a_start_or_a_stop(self):
        p = self.running_drone()
        r = self.add_agent("alpha", "shell")
        s = r["session"]
        self.ctl("lose-answers", {"op": "claimJob", "times": 1})
        v = self.ok(self.op, "startSession", {"agent": r["agent"]})
        self.wait_state(self.op, s, "running")
        self.lost_claims(s, v["seq"])
        self.assertEqual(self.outcomes(s, v["seq"]), [("done", None, 200)])
        self.ctl("lose-answers", {"op": "claimJob", "times": 1})
        v = self.ok(self.op, "stopSession", {"agent": r["agent"]})
        self.wait_state(self.op, s, "stopped")
        self.lost_claims(s, v["seq"])
        self.assertEqual(self.outcomes(s, v["seq"]), [("done", None, 200)])

    def test_the_reconcile_finds_an_open_job_within_a_minute_without_an_event(self):
        p, r = self.started()
        s = r["session"]
        self.ctl("mute-events", {"on": True})
        time.sleep(1)
        # a stop, not an input: an input expires after 30 s, before the reconcile may come
        v = self.ok(self.op, "stopSession", {"agent": r["agent"]})
        self.wait_state(self.op, s, "stopped", timeout=75)
        self.assertEqual(self.claims(s, v["seq"]), [(v["seq"], 200, None)])

    def test_a_job_in_hand_is_not_taken_twice(self):
        """The drone's claim waits in the kernel while reconciles read the job as open."""
        p, r = self.started(reconcile_s=2)
        s = r["session"]
        self.ctl("delay-ops", {"op": "claimJob", "ms": 7000, "times": 1})
        v = self.keys("only-once")
        self.assertTrue(wait_for(lambda: self.job_done(s, v["seq"]), timeout=20), self.output(p))
        time.sleep(3)
        self.assertEqual(self.claims(s, v["seq"]), [(v["seq"], 200, None)])
        self.assertEqual(len(self.run_reports(s, v["seq"])), 1)

    def test_a_stopped_fleet_registers_again_at_the_next_reconcile(self):
        p = self.running_drone(reconcile_s=2)
        self.assertEqual(len(self.ops_log("registerDrone")), 1)
        time.sleep(5)
        self.assertEqual(len(self.ops_log("registerDrone")), 1, "a running fleet is not registered again")
        self.ctl("write", {"ops": [{"op": "update", "id": self.fleet,
                                    "types": {"flotte:Fleet": {"state": "stopped"}}}]})
        self.assertTrue(wait_for(lambda: len(self.ops_log("registerDrone")) == 2, timeout=10), self.output(p))
        fleet = lambda: self.http.call("GET", f"/v1/objects/{self.fleet}", token=self.admin["token"])[1]
        self.assertTrue(wait_for(lambda: self.part(fleet(), "flotte:Fleet").get("state") == "running"))
        first, again = self.ops_log("registerDrone")
        self.assertEqual(first["params"], again["params"], "the parameters of the start")
        self.assertNotEqual(first["key"], again["key"])
        time.sleep(5)
        self.assertEqual(len(self.ops_log("registerDrone")), 2)

    def test_a_drone_taken_off_and_bound_again_goes_on_without_a_restart(self):
        """`unbindDrone` while a session runs: the session shows as exited, its program runs on, and the
        drone says so once. Bound again, the same drone registers and reports the session as running."""
        p, r = self.started()
        s = r["session"]
        v = self.ok(self.admin, "unbindDrone", {"fleet": self.fleet})
        self.assertEqual((v["drone"], v["sessionsExited"], v["passedOver"]), (self.drone["id"], [s], []), v)
        self.assertEqual(self.session_state(self.op, s).get("state"), "exited")
        said = lambda: self.output(p).count("filter.unknown")
        self.assertTrue(wait_for(lambda: said() == 2, timeout=30), self.output(p))
        time.sleep(8)
        self.assertEqual(said(), 2, "once for the jobs and once for the snapshots")
        self.assertIsNone(p.poll(), "the drone runs on")
        self.ok(self.admin, "bindDrone", {"fleet": self.fleet, "drone": self.drone["id"]})
        self.assertTrue(wait_for(lambda: len(self.ops_log("registerDrone")) == 2, timeout=40), self.output(p))
        self.wait_state(self.op, s, "running", timeout=40)
        # and it takes jobs as quickly as before
        v = self.keys("after-the-return")
        self.assertTrue(wait_for(lambda: self.job_done(s, v["seq"]), timeout=10), self.output(p))

    def test_a_removal_the_pane_host_cannot_carry_out_is_the_kernels_to_repeat(self):
        p = self.running_drone(reconcile_s=1)
        r = self.add_agent("omega", "shell")
        os.kill(self.panehost.pid, signal.SIGSTOP)
        try:
            self.ok(self.admin, "removeAgent", {"agent": r["agent"]})
            self.assertTrue(wait_for(lambda: self.locks_log("release"), timeout=30), self.output(p))
            time.sleep(3)
            # one attempt, then the kernel's waiting time: the drone asks and gets nothing
            log = self.locks_log()
            self.assertEqual([e["what"] for e in log], ["lock", "fail", "release"], log)
            self.assertEqual([e["status"] for e in log], [200, 200, 200], log)
            self.assertIsNone(log[1]["key"])
            said = log[1]["params"]
            self.assertEqual((said["type"], said["message"], said["final"], said["tool"]),
                             ("flotte:WipeJob", "pane host unreachable", False, "flotte-drone"), said)
            self.assertNotIn("omega", json.dumps(said))
            self.assertNotIn(self.homes, json.dumps(said))
        finally:
            os.kill(self.panehost.pid, signal.SIGCONT)
        # the drone's client of the pane host cools down after the failure
        time.sleep(17)
        self.ctl("advance", {"ms": 121_000})
        self.assertTrue(wait_for(lambda: self.gone(r), timeout=30), self.output(p))

    def test_a_removal_failed_for_good_is_tried_again_from_the_failure_list(self):
        p = self.running_drone(reconcile_s=1)
        r = self.add_agent("omega", "shell")
        solver = self.account("person", "solver")
        self.ctl("assign", {"profile": "flotte:failureAdmin", "holder": solver["id"], "room": "root"})
        failures = lambda who: self.http.call("GET", "/v1/failures", token=who["token"])[1]["failures"]
        self.ctl("fail-ops", {"op": "reportWipe", "error_id": "flotte.managed", "status": 422, "times": 5})
        self.ok(self.admin, "removeAgent", {"agent": r["agent"]})
        for n, wait_s in enumerate((60, 120, 240, 480, 0), 1):
            self.assertTrue(wait_for(lambda: len(self.locks_log("release")) == n, timeout=20), self.output(p))
            self.ctl("advance", {"ms": wait_s * 1000 + 1000})
        said = self.locks_log("fail")
        self.assertEqual([(e["answer"]["attempts"], e["answer"]["failed"]) for e in said],
                         [(1, False), (2, False), (3, False), (4, False), (5, True)])
        self.assertEqual({e["params"]["message"] for e in said}, {"module refused the report (flotte.managed)"})
        wipe = self.entry(r["agent"])["wipe"]
        self.assertEqual((wipe["failed"]["attempts"], wipe["failed"]["message"], wipe["waiting"]),
                         (5, "module refused the report (flotte.managed)", False), wipe)
        self.assertEqual(self.ok(self.admin, "removeAgent", {"agent": r["agent"]})["state"], "failed")
        self.assertEqual(failures(self.admin), [], "a fleet administrator resolves nothing")
        found = failures(solver)
        self.assertEqual([(f["id"], f["context"]) for f in found], [(r["session"], "flotte:jobs")])
        path = f"/v1/failures/{r['session']}/flotte:WipeJob/"
        status, v = self.http.call("POST", path + "discard", {}, token=solver["token"])
        self.assertEqual((status, v.get("error_id")), (422, "flotte.wipe_required"), v)
        time.sleep(3)
        self.assertFalse(self.gone(r))
        self.assertEqual(self.http.call("POST", path + "retry", {}, token=solver["token"])[0], 200)
        self.assertTrue(wait_for(lambda: self.gone(r), timeout=20), self.output(p))
        self.assertEqual(failures(solver), [])

    def test_a_paused_drone_takes_no_removal(self):
        p = self.running_drone(reconcile_s=1)
        r = self.add_agent("omega", "shell")
        self.ctl("pause", {"account": self.drone["id"], "on": True})
        self.ok(self.admin, "removeAgent", {"agent": r["agent"]})
        time.sleep(4)
        self.assertEqual(self.locks_log(), [])
        self.ctl("pause", {"account": self.drone["id"], "on": False})
        self.assertTrue(wait_for(lambda: self.gone(r), timeout=20), self.output(p))


class Cmdlines:
    """Samples the command lines of all processes while running, for a marker."""

    def __init__(self):
        self.seen: list[str] = []
        self.done = threading.Event()
        self.thread = threading.Thread(target=self._run, daemon=True)
        self.thread.start()

    def _run(self):
        while not self.done.is_set():
            for pid in os.listdir("/proc"):
                if pid.isdigit():
                    try:
                        with open(f"/proc/{pid}/cmdline", "rb") as fh:
                            self.seen.append(fh.read().replace(b"\0", b" ").decode("utf-8", "replace"))
                    except OSError:
                        pass
            time.sleep(0.01)

    def stop(self) -> str:
        self.done.set()
        self.thread.join(5)
        return "\n".join(self.seen)


class RegistrationTests(World):

    def test_the_pane_counts_only_after_the_agent_registered_itself(self):
        self.running_drone()
        r = self.add_agent("zeta", "shell", register=False)
        acct = self.agent_account["id"]
        self.ok(self.op, "startSession", {"agent": r["agent"]})
        self.wait_state(self.op, r["session"], "running")
        # linked by the administrator, started by the drone: not registered, no pane
        self.assertEqual(self.pane(acct)[1]["error_id"], "pane.no_provider")
        self.assertIs(self.entry(r["agent"])["registered"], False)
        self.assertIn("not registered (no_token)", self.output(self.procs[-1]))
        # a third party cannot register it, nor can the agent register a foreign session
        for who, to in ((self.admin, self.agent_account), (self.op, self.op), (self.drone, self.agent_account)):
            status, v = self.http.call("POST", "/v1/orders", {"ops": [{"op": "link", "reference": "flotte:Session.account",
                                                                       "from": r["session"], "to": to["id"]}]},
                                       token=who["token"])
            self.assertIn(v["error_id"], ("flotte.managed", "rights.denied", "object.not_found"), (who["id"], status))
        # the agent's token in its home: the next start registers the pane
        self.ok(self.op, "stopSession", {"agent": r["agent"]})
        self.wait_state(self.op, r["session"], "stopped")
        self.write_token("zeta", self.agent_account["token"])
        self.ok(self.op, "startSession", {"agent": r["agent"]})
        self.wait_state(self.op, r["session"], "running")
        self.assertTrue(wait_for(lambda: self.pane(acct)[0] == 200), self.pane(acct))
        self.assertIs(self.entry(r["agent"])["registered"], True)
        for p in self.procs:
            self.assertNotIn(self.agent_account["token"], self.output(p))

    def enroll(self, agent, acct, code):
        return subprocess.run([*ENROLL, "--agent", agent, "--account", acct, "--kernel", self.http.base,
                               "--homes", self.homes], input=code + "\n", capture_output=True, text=True,
                              timeout=30, env={"PATH": os.environ.get("PATH", "/usr/bin:/bin")})

    def files_with(self, marker: str) -> list[str]:
        """Every regular file below the run's directory (homes, logs, sockets aside) holding the marker."""
        found = []
        for root, _, files in os.walk(self.tmp):
            for name in files:
                path = os.path.join(root, name)
                try:
                    if not stat.S_ISREG(os.lstat(path).st_mode):
                        continue
                    with open(path, "rb") as fh:
                        if marker.encode() in fh.read():
                            found.append(os.path.relpath(path, self.tmp))
                except OSError:
                    pass
        return found

    def test_account_code_enrolment_and_no_secret_anywhere(self):
        """createAccount, issueCode, enrolment, then start, registration, input, snapshot and stop:
        neither code nor token in objects, versions, audit, logs, process arguments or any file but
        the one token file."""
        self.running_drone()
        r = self.ok(self.admin, "addAgent", {"fleet": self.fleet, "name": "eta", "profile": "shell"})
        a = self.ok(self.admin, "createAccount", {"agent": r["agent"]})
        acct = a["account"]
        argv = Cmdlines()
        try:
            # the first start makes the home; without a token the pane is not registered
            self.ok(self.op, "startSession", {"agent": r["agent"]})
            self.wait_state(self.op, r["session"], "running")
            self.assertEqual(self.pane(acct)[1]["error_id"], "pane.no_provider")
            # no code while the agent runs, unless forced
            status, v = self.call(self.admin, "issueCode", {"agent": r["agent"]})
            self.assertEqual((status, v["error_id"]), (409, "flotte.session_running"), v)
            self.assertNotIn("code", v)
            self.ok(self.op, "stopSession", {"agent": r["agent"]})
            self.wait_state(self.op, r["session"], "stopped")
            c = self.ok(self.admin, "issueCode", {"agent": r["agent"]})
            code = c["code"]
            enroll = self.enroll("eta", acct, code)
            self.assertEqual(enroll.returncode, 0, enroll.stderr)
            with open(os.path.join(self.homes, "eta", ".config", "i3cm", "token"), encoding="ascii") as fh:
                token = fh.read()
            # a code works once
            again = self.enroll("eta", acct, code)
            self.assertEqual(again.returncode, 3, again.stderr)
            self.ok(self.op, "startSession", {"agent": r["agent"]})
            self.wait_state(self.op, r["session"], "running")
            self.assertTrue(wait_for(lambda: self.pane(acct)[0] == 200), self.pane(acct))
            info = self.entry(r["agent"]).get("accountInfo") or {}
            self.assertEqual(info.get("tokens"), 1, self.entry(r["agent"]))
            # input and snapshot through the kernel's routes, as `i3cm sendkeys` and `i3cm showpane`
            status, v = self.http.call("POST", f"/v1/agents/{acct}/pane/keys", {"keys": "canary-input", "enter": True},
                                       token=self.op["token"])
            self.assertEqual(status, 200, v)
            self.assertTrue(wait_for(lambda: self.job_done(r["session"], v["seq"])), self.output(self.procs[-1]))
            self.assertTrue(wait_for(lambda: "canary-input" in (self.pane(acct)[1].get("text") or "")))
            # the agent itself, with its own token, does not type into its own pane
            status, v = self.http.call("POST", f"/v1/agents/{acct}/pane/keys", {"keys": "x"}, token=token)
            self.assertEqual((status, v["error_id"]), (422, "flotte.own_pane"), v)
            self.ok(self.op, "stopSession", {"agent": r["agent"]})
            self.wait_state(self.op, r["session"], "stopped")
        finally:
            seen = argv.stop()
        status, dump = self.http.call("GET", "/mock/dump")
        self.assertEqual(status, 200)
        self.assertTrue(any(l.get("action") == "pane.keys" and l.get("length") == len("canary-input")
                            for l in dump["audit"]), "the length of the input stands in the audit")
        self.assertNotIn("canary-input", json.dumps(dump["audit"]), "its text does not")
        self.assertIn("canary-input", json.dumps(dump["versions"]), "earlier versions keep it")
        places = {"objects, versions and audit": json.dumps(dump), "process arguments": seen,
                  "enrolment output": enroll.stdout + enroll.stderr + again.stdout + again.stderr}
        places.update({f"log {i}": self.output(p) for i, p in enumerate(self.procs)})
        for where, text in places.items():
            self.assertNotIn(token, text, f"the token in {where}")
            self.assertNotIn(code, text, f"the code in {where}")
        # on disk: the token in its one file, the code nowhere
        self.assertEqual(self.files_with(token), [os.path.join("homes", "eta", ".config", "i3cm", "token")])
        self.assertEqual(self.files_with(code), [])

    def test_a_refusal_of_a_held_session_is_repeated_with_the_same_key(self):
        """Typing into a held session types nothing; the same key afterwards types once."""
        self.running_drone()
        r = self.add_agent("iota", "shell")
        self.ok(self.op, "startSession", {"agent": r["agent"]})
        self.wait_state(self.op, r["session"], "running")
        acct = self.agent_account["id"]
        keys = lambda: self.http.call("POST", f"/v1/agents/{acct}/pane/keys",
                                      {"keys": "echo once-$((40+2))", "enter": True}, self.op["token"],
                                      {"Idempotency-Key": "keys-1"})
        jobs = lambda: len(self.ops_log("claimJob", r["session"]))
        claimed = jobs()
        held = self.ctl("hold", {"objects": [r["session"]], "ttl": 30})
        for _ in range(2):
            status, v = keys()
            self.assertEqual((status, v["error_id"]), (409, "lock.held"), v)
        self.ctl("advance", {"ms": 31_000})
        self.assertTrue(held["id"])
        self.assertEqual(jobs(), claimed, "no job")
        status, v = keys()
        self.assertEqual(status, 200, v)
        self.assertEqual(keys(), (200, v), "the stored answer")
        self.assertTrue(wait_for(lambda: jobs() > claimed, timeout=20))
        time.sleep(3)
        self.assertEqual(jobs(), claimed + 1, "typed once")

    def test_repeats_with_an_idempotency_key(self):
        """A repeat of issueCode with the same key gets no code; createAccount's answer is replayed."""
        self.running_drone()
        r = self.ok(self.admin, "addAgent", {"fleet": self.fleet, "name": "theta", "profile": "shell"})
        status, a = self.call(self.admin, "createAccount", {"agent": r["agent"]}, key="acct-1")
        self.assertEqual(status, 200, a)
        status, again = self.call(self.admin, "createAccount", {"agent": r["agent"]}, key="acct-1")
        self.assertEqual((status, again), (200, a), "the stored answer, not a second account")
        status, v = self.call(self.admin, "createAccount", {"agent": r["agent"]})
        self.assertEqual((status, v["error_id"]), (409, "flotte.account_exists"))
        status, c = self.call(self.admin, "issueCode", {"agent": r["agent"]}, key="code-1")
        self.assertEqual(status, 200, c)
        first = c["code"]
        status, v = self.call(self.admin, "issueCode", {"agent": r["agent"]}, key="code-1")
        self.assertEqual((status, v["error_id"]), (409, "idempotency.secret_result"), v)
        self.assertNotIn(first, json.dumps(v))
        # a new call without the key gets a new code and ends the first one
        status, c2 = self.call(self.admin, "issueCode", {"agent": r["agent"]})
        self.assertEqual(status, 200, c2)
        self.assertNotEqual(c2["code"], first)
        status, v = self.http.call("POST", "/v1/invitations/redeem", {"secret": first},
                                   headers={"X-I3cm-Request": "1"})
        self.assertEqual((status, v["error_id"]), (401, "invitation.revoked"), v)
        status, v = self.http.call("POST", "/v1/invitations/redeem", {"secret": c2["code"]},
                                   headers={"X-I3cm-Request": "1"})
        self.assertEqual(status, 200, v)
        self.assertEqual(v["account"], a["account"])
        status, v = self.http.call("POST", "/v1/invitations/redeem", {"secret": c2["code"]},
                                   headers={"X-I3cm-Request": "1"})
        self.assertEqual((status, v["error_id"]), (401, "invitation.used"), v)


    def valid(self, token) -> bool:
        """Whether the kernel takes a token: any route answers 401 for one it does not take."""
        status, _ = self.http.call("GET", "/v1/ui/pages", token=token)
        self.assertIn(status, (200, 401))
        return status == 200

    def redeemed(self, code) -> str:
        status, v = self.http.call("POST", "/v1/invitations/redeem", {"secret": code}, headers={"X-I3cm-Request": "1"})
        self.assertEqual(status, 200, v)
        return v["token"]

    def revocations(self) -> int:
        status, v = self.http.call("GET", "/mock/audit")
        self.assertEqual(status, 200, v)
        return len([l for l in v["audit"] if l.get("action") == "agent.revoke_tokens"])

    def test_a_new_code_ends_the_earlier_token_for_the_sponsor_only(self):
        """issueCode over HTTP: someone who sees the agent but is not the sponsor gets 404 and ends
        nothing; the sponsor's new code ends the earlier token (401 afterwards) and says so in
        `revoked`; an account the module did not make gets its own error."""
        self.running_drone()
        r = self.ok(self.admin, "addAgent", {"fleet": self.fleet, "name": "iota", "profile": "shell"})
        self.ok(self.admin, "createAccount", {"agent": r["agent"]})
        first = self.redeemed(self.ok(self.admin, "issueCode", {"agent": r["agent"]})["code"])
        self.assertTrue(self.valid(first))
        before = self.revocations()
        # another fleet administrator: reads the agent, is not the account's sponsor
        self.ctl("assign", {"profile": "flotte:fleetAdmin", "holder": self.friend["id"], "room": "flotte"})
        for force in (False, True):
            status, v = self.call(self.friend, "issueCode", {"agent": r["agent"], "force": force})
            self.assertEqual((status, v["error_id"]), (404, "flotte.not_sponsor"), v)
            self.assertNotIn("code", v)
        self.assertTrue(self.valid(first), "the token stays valid")
        self.assertEqual(self.revocations(), before, "no revocation")
        # the sponsor: the earlier token ends with the new code, before it is redeemed
        c = self.ok(self.admin, "issueCode", {"agent": r["agent"]})
        self.assertEqual(c["revoked"], 1)
        self.assertFalse(self.valid(first), "the earlier token answers 401")
        second = self.redeemed(c["code"])
        self.assertTrue(self.valid(second))
        self.assertFalse(self.valid(first))
        # an account a tenant administrator made and linked
        other = self.add_agent("kappa", "shell", register=False)
        status, v = self.call(self.admin, "issueCode", {"agent": other["agent"]})
        self.assertEqual((status, v["error_id"]), (409, "flotte.foreign_account"), v)
        self.assertTrue(self.valid(self.agent_account["token"]))

    def test_removing_an_agent_deletes_the_modules_account(self):
        """removeAgent over HTTP: refused as a whole while the account holds an assignment outside
        the module's rooms (`flotte.account_not_deleted`, the token stays valid); then the account
        is deleted and its token answers 401. An account the module did not make stays."""
        self.running_drone()
        r = self.ok(self.admin, "addAgent", {"fleet": self.fleet, "name": "lambda", "profile": "shell"})
        acct = self.ok(self.admin, "createAccount", {"agent": r["agent"]})["account"]
        token = self.redeemed(self.ok(self.admin, "issueCode", {"agent": r["agent"]})["code"])
        outside = self.ctl("assign", {"profile": "test:accountReader", "holder": acct, "room": "root"})
        status, v = self.call(self.admin, "removeAgent", {"agent": r["agent"]})
        self.assertEqual((status, v["error_id"]), (409, "flotte.account_not_deleted"), v)
        self.assertEqual(v["params"]["kernelError"], "rights.denied", v)
        self.assertTrue(self.valid(token), "nothing changed: the token stays valid")
        self.assertEqual(self.entry(r["agent"])["state"], "active")
        # the operator, without the right to remove, gets the kernel's refusal, not the above
        status, v = self.call(self.op, "removeAgent", {"agent": r["agent"]})
        self.assertEqual((status, v["error_id"]), (404, "rights.denied"), v)
        # the assignment outside ends (as a tenant administrator would); now the account goes
        self.ctl("unassign", {"assignment": outside["id"]})
        self.ok(self.admin, "removeAgent", {"agent": r["agent"]})
        self.assertFalse(self.valid(token), "the deleted account's token answers 401")
        status, v = self.http.call("GET", f"/v1/objects/{acct}", token=self.admin["token"])
        self.assertEqual(status, 404, v)
        # an account a tenant administrator made: unbound, still there, its token still valid
        other = self.add_agent("mu", "shell", register=False)
        self.ok(self.admin, "removeAgent", {"agent": other["agent"]})
        status, v = self.http.call("GET", f"/v1/objects/{self.agent_account['id']}", token=self.admin["token"])
        self.assertEqual(status, 200, v)
        self.assertTrue(self.valid(self.agent_account["token"]))

    def test_removing_an_agent_can_keep_the_account_switched_off(self):
        """removeAgent over HTTP with `account: "keep"`: something else still points to the account,
        on a kernel that then refuses to delete it. Deleting fails and changes nothing; kept, the
        account stays, switched off, and its token answers 401."""
        self.running_drone()
        r = self.ok(self.admin, "addAgent", {"fleet": self.fleet, "name": "omega", "profile": "shell"})
        acct = self.ok(self.admin, "createAccount", {"agent": r["agent"]})["account"]
        token = self.redeemed(self.ok(self.admin, "issueCode", {"agent": r["agent"]})["code"])
        self.ctl("protect", {"on": True})
        self.ctl("write", {"ops": [
            {"op": "attach", "id": self.fleet, "type": "tasks:Task", "values": {"subject": "theirs", "status": "open"}},
            {"op": "link", "reference": "tasks:Task.assignees", "from": self.fleet, "to": acct}]})
        status, v = self.call(self.admin, "removeAgent", {"agent": r["agent"]})
        self.assertEqual((status, v["error_id"]), (409, "flotte.account_referenced"), v)
        self.assertEqual([b["object"] for b in v["params"]["blockers"]], [self.fleet], v)
        self.assertTrue(self.valid(token), "nothing changed: the token stays valid")
        v = self.ok(self.admin, "removeAgent", {"agent": r["agent"], "account": "keep"})
        self.assertEqual((v["accountKept"], v["foreignAssignments"]), (acct, []), v)
        self.assertFalse(self.valid(token), "the kept account's token answers 401")
        status, v = self.http.call("GET", f"/v1/objects/{acct}", token=self.admin["token"])
        self.assertEqual(status, 200, v)


sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
try:
    from seal import seal  # the test helper tests/seal.py, the page's sealing
    HAVE_CRYPTO = True
except ImportError:  # pragma: no cover - the test image carries python3-cryptography
    HAVE_CRYPTO = False


@unittest.skipUnless(HAVE_CRYPTO, "python3-cryptography not installed")
class EnrolmentTests(World):
    """A code sealed for the drone's key: delivered through the module, opened by the drone,
    redeemed by the pane host's enroller in the agent's home."""

    files_with = RegistrationTests.files_with

    def seal_key(self) -> str:
        status, v = self.http.call("GET", f"/v1/objects/{self.fleet}", token=self.admin["token"])
        self.assertEqual(status, 200, v)
        key = v["parts"][0]["attributes"].get("sealKey")
        self.assertTrue(key, "the drone registered a sealing key")
        raw = base64.b64decode(key)
        self.assertEqual((len(raw), raw[0]), (65, 4), "an uncompressed P-256 point")
        return key

    def agent_attrs(self, agent_id) -> dict:
        status, v = self.http.call("GET", f"/v1/objects/{agent_id}", token=self.admin["token"])
        self.assertEqual(status, 200, v)
        attrs = {}
        for part in v["parts"]:
            attrs.update(part.get("attributes") or {})
        return attrs

    def new_agent(self, name):
        r = self.ok(self.admin, "addAgent", {"fleet": self.fleet, "name": name, "profile": "shell"})
        acct = self.ok(self.admin, "createAccount", {"agent": r["agent"]})["account"]
        code = self.ok(self.admin, "issueCode", {"agent": r["agent"]})["code"]
        return r, acct, code

    def wait_enroll(self, agent_id, want, timeout=40.0):
        if not wait_for(lambda: (self.entry(agent_id) or {}).get("enroll") == want, timeout):
            self.fail(f"enroll never became {want}: {self.entry(agent_id)}\n"
                      f"drone: {self.output(self.drone_proc)}\npane host: {self.output(self.panehost)}")
        return self.entry(agent_id)

    def enroll_jobs(self, kind="enroll") -> list[dict]:
        """The job parts of that kind at the sessions the drone reads."""
        status, v = self.http.call("GET", "/v1/types/flotte:Session/objects?limit=500", token=self.drone["token"])
        self.assertEqual(status, 200, v)
        ids = [o["id"] for o in v]
        if not ids:
            return []
        status, v = self.http.call("POST", "/v1/objects/batch", {"ids": ids}, token=self.drone["token"])
        self.assertEqual(status, 200, v)
        jobs = [World.part(o, "flotte:Job") for o in v["objects"]]
        return [j for j in jobs if j and j.get("jobKind") == kind]

    def token_file(self, name) -> str:
        return os.path.join(self.homes, name, ".config", "i3cm", "token")

    def test_a_sealed_code_is_redeemed_in_the_agents_home(self):
        self.drone_proc = self.running_drone()
        r, acct, code = self.new_agent("nu")
        self.assertFalse(os.path.exists(os.path.join(self.homes, "nu")), "no home before the code")
        argv = Cmdlines()
        try:
            self.ok(self.admin, "deliverCode", {"agent": r["agent"], "sealed": seal(self.seal_key(), r["agent"], code)})
            entry = self.wait_enroll(r["agent"], "enrolled")
        finally:
            seen = argv.stop()
        self.assertFalse(entry.get("enrollError"), entry)
        self.assertFalse(entry.get("codeWaiting"), entry)
        attrs = self.agent_attrs(r["agent"])
        self.assertEqual((attrs.get("enroll"), attrs.get("sealedCode") or ""), ("enrolled", ""), attrs)
        # the token in the agent's home, 0600, valid for the agent's account
        path = self.token_file("nu")
        self.assertEqual(stat.S_IMODE(os.stat(path).st_mode), 0o600)
        with open(path, encoding="ascii") as fh:
            token = fh.read()
        status, v = self.http.call("GET", "/v1/ui/pages", token=token)
        self.assertEqual(status, 200, v)
        # the code was used: it is refused now
        status, v = self.http.call("POST", "/v1/invitations/redeem", {"secret": code},
                                   headers={"X-I3cm-Request": "1"})
        self.assertEqual(status, 401, v)
        # home and slot as a start makes them: the agent starts
        self.ok(self.op, "startSession", {"agent": r["agent"]})
        self.wait_state(self.op, r["session"], "running")
        # neither code nor token anywhere else
        status, dump = self.http.call("GET", "/mock/dump")
        self.assertEqual(status, 200)
        places = {"objects, versions and audit": json.dumps(dump), "process arguments": seen}
        places.update({f"log {i}": self.output(p) for i, p in enumerate(self.procs)})
        for where, text in places.items():
            self.assertNotIn(code, text, f"the code in {where}")
            self.assertNotIn(token, text, f"the token in {where}")
        self.assertEqual(self.files_with(code), [])
        self.assertEqual(self.files_with(token), [os.path.join("homes", "nu", ".config", "i3cm", "token")])

    def test_a_code_whose_claim_lost_its_answer_is_delivered_again(self):
        self.drone_proc = self.running_drone()
        r, acct, code = self.new_agent("psi")
        self.ctl("lose-answers", {"op": "claimJob"})
        self.ok(self.admin, "deliverCode", {"agent": r["agent"], "sealed": seal(self.seal_key(), r["agent"], code)})
        entry = self.wait_enroll(r["agent"], "failed")
        self.assertEqual((entry.get("enrollError"), entry.get("codeWaiting")), ("not_delivered", True), entry)
        self.assertFalse(os.path.exists(self.token_file("psi")))
        # the module kept the sealed code: it goes out again without a new one
        self.ok(self.admin, "deliverCode", {"agent": r["agent"]})
        self.wait_enroll(r["agent"], "enrolled")
        self.assertTrue(os.path.isfile(self.token_file("psi")))

    def test_a_code_sealed_for_another_agent_is_a_stale_key(self):
        self.drone_proc = self.running_drone()
        r, acct, code = self.new_agent("xi")
        other = "0190a0b0-0000-7000-8000-0000000000ff"
        self.ok(self.admin, "deliverCode", {"agent": r["agent"], "sealed": seal(self.seal_key(), other, code)})
        entry = self.wait_enroll(r["agent"], "failed")
        self.assertEqual(entry.get("enrollError"), "stale_key", entry)
        self.assertEqual(self.agent_attrs(r["agent"]).get("sealedCode") or "", "")
        # the pane host was not asked: no home, and the code is still good
        self.assertFalse(os.path.exists(os.path.join(self.homes, "xi")))
        self.assertNotIn("redeem-code", self.output(self.panehost))
        status, v = self.http.call("POST", "/v1/invitations/redeem", {"secret": code},
                                   headers={"X-I3cm-Request": "1"})
        self.assertEqual(status, 200, v)

    def test_a_code_sealed_before_a_restart_is_a_stale_key(self):
        p = self.running_drone()
        key = self.seal_key()
        r, acct, code = self.new_agent("omicron")
        p.send_signal(signal.SIGTERM)
        self.assertEqual(p.wait(5), 0, self.output(p))
        self.ok(self.admin, "deliverCode", {"agent": r["agent"], "sealed": seal(key, r["agent"], code)})
        self.drone_proc = self.start_drone()
        entry = self.wait_enroll(r["agent"], "failed")
        self.assertEqual(entry.get("enrollError"), "stale_key", entry)
        self.assertNotEqual(self.seal_key(), key, "a new key at each start")

    def test_remove_while_an_enrolment_runs_and_while_it_waits(self):
        self.drone_proc = self.running_drone()
        r, acct, code = self.new_agent("pi")
        # the pane host is held: the drone claims the job, and its call to the pane host waits
        os.kill(self.panehost.pid, signal.SIGSTOP)
        try:
            self.ok(self.admin, "deliverCode", {"agent": r["agent"],
                                                "sealed": seal(self.seal_key(), r["agent"], code)})
            self.assertTrue(wait_for(lambda: [j for j in self.enroll_jobs() if j.get("jobState") == "claimed"],
                                     timeout=8, step=0.1), self.output(self.drone_proc))
            # the job is claimed: the agent cannot be removed now
            status, v = self.call(self.admin, "removeAgent", {"agent": r["agent"]})
            self.assertEqual((status, v.get("error_id")), (409, "flotte.enroll_pending"), v)
        finally:
            os.kill(self.panehost.pid, signal.SIGCONT)
        self.wait_enroll(r["agent"], "enrolled")
        self.assertTrue(os.path.isfile(self.token_file("pi")))

        # a job still open (the drone is down) is closed by the removal
        self.drone_proc.send_signal(signal.SIGTERM)
        self.assertEqual(self.drone_proc.wait(5), 0, self.output(self.drone_proc))
        r2, _, code2 = self.new_agent("rho")
        self.ok(self.admin, "deliverCode", {"agent": r2["agent"], "sealed": seal(self.seal_key(), r2["agent"], code2)})
        self.assertEqual(len([j for j in self.enroll_jobs() if j.get("jobState") == "open"]), 1)
        self.ok(self.admin, "removeAgent", {"agent": r2["agent"]})
        # the removal closes the open enrolment at the session
        jobs = self.enroll_jobs()
        self.assertFalse([j for j in jobs if j.get("jobState") == "open"], jobs)


@unittest.skipUnless(HAVE_CRYPTO, "python3-cryptography not installed")
class EnrolmentProtocolTests(World):
    """Enrolment jobs as parts of the session: kept apart by their sequence numbers."""

    seal_key = EnrolmentTests.seal_key
    new_agent = EnrolmentTests.new_agent
    wait_enroll = EnrolmentTests.wait_enroll

    def test_two_enrolments_at_one_session_stay_apart(self):
        """One enrolment takes the turn; the next agent's first enrolment (seq n) waits for its
        turn, is closed meanwhile and followed by a second one (seq n+1): the first drops without
        a claim or report, the second is carried out and reported with its own number."""
        self.drone_proc = self.running_drone()
        key = self.seal_key()
        ra, _, code_a = self.new_agent("phi")
        rb, _, code_b = self.new_agent("chi")
        self.ok(self.admin, "deliverCode", {"agent": ra["agent"], "sealed": seal(key, ra["agent"], code_a)})
        self.assertTrue(wait_for(lambda: [o for o in self.ops_log("claimJob", ra["session"]) if o["status"] == 200]),
                        self.output(self.drone_proc))
        # the turn is taken: this one waits
        self.ok(self.admin, "deliverCode", {"agent": rb["agent"], "sealed": seal(key, rb["agent"], code_b)})
        first = self.drone_job(rb["session"])
        self.assertEqual((first.get("jobKind"), first.get("jobState")), ("enroll", "open"), first)
        time.sleep(1)
        # while the first is open, a second delivery is refused
        status, v = self.call(self.admin, "deliverCode",
                              {"agent": rb["agent"], "sealed": seal(key, rb["agent"], code_b)})
        self.assertEqual((status, v.get("error_id")), (409, "flotte.enroll_pending"), v)
        # the first is closed by the module's carrier (as linkAccount does for another account);
        # a new code, delivered again: the session's enrolment moves on
        self.ctl("write", {"ops": [{"op": "update", "id": rb["session"], "types": {
            "flotte:Job": {"jobState": "failed", "jobError": "rejected"}}}]})
        code_b2 = self.ok(self.admin, "issueCode", {"agent": rb["agent"]})["code"]
        self.ok(self.admin, "deliverCode", {"agent": rb["agent"], "sealed": seal(key, rb["agent"], code_b2)})
        second = self.drone_job(rb["session"])
        self.assertEqual((second.get("jobSeq"), second.get("jobState")), (first["jobSeq"] + 1, "open"), second)
        self.wait_enroll(ra["agent"], "enrolled")
        self.wait_enroll(rb["agent"], "enrolled", timeout=60)
        claims = [(o["params"]["seq"], o["status"]) for o in self.ops_log("claimJob", rb["session"])]
        self.assertEqual(claims, [(second["jobSeq"], 200)])
        reports = [(o["params"]["part"], o["params"]["seq"], o["params"]["outcome"], o["status"])
                   for o in self.ops_log("reportJob", rb["session"])]
        self.assertEqual(reports, [("run", second["jobSeq"], "done", 200)])
        # the worker reported the first agent's job with that job's own number
        a_claims = [o["params"]["seq"] for o in self.ops_log("claimJob", ra["session"]) if o["status"] == 200]
        a_reports = [o["params"]["seq"] for o in self.ops_log("reportJob", ra["session"])]
        self.assertEqual(a_reports, a_claims)
        # the second code was redeemed, the first not
        status, v = self.http.call("POST", "/v1/invitations/redeem", {"secret": code_b2},
                                   headers={"X-I3cm-Request": "1"})
        self.assertEqual((status, v.get("error_id")), (401, "invitation.used"), v)


@unittest.skipUnless(HAVE_CRYPTO, "python3-cryptography not installed")
class HeldPaneHostTests(World):
    """The pane host is held while a code is redeemed; meanwhile the agent is removed."""

    seal_key = EnrolmentTests.seal_key
    new_agent = EnrolmentTests.new_agent
    wait_enroll = EnrolmentTests.wait_enroll
    enroll_jobs = EnrolmentTests.enroll_jobs
    token_file = EnrolmentTests.token_file
    files_with = RegistrationTests.files_with

    def test_a_redemption_left_over_in_a_held_pane_host_never_reaches_a_removed_agent(self):
        self.drone_proc = self.running_drone(reconcile_s=2)
        r, acct, code = self.new_agent("upsilon")
        os.kill(self.panehost.pid, signal.SIGSTOP)
        try:
            self.ok(self.admin, "deliverCode", {"agent": r["agent"],
                                                "sealed": seal(self.seal_key(), r["agent"], code)})
            # the drone sends the request into the held pane host's socket and stops waiting for
            # it: the outcome is open, the code is dropped
            entry = self.wait_enroll(r["agent"], "failed", timeout=70)
            self.assertEqual(entry.get("enrollError"), "outcome_unknown", entry)
            self.assertEqual([(j.get("jobState"), j.get("jobError")) for j in self.enroll_jobs()],
                             [("failed", "redeem_timeout")])
            # the agent is removed while the request still lies in the socket; the drone cannot
            # remove the home now (it cools down after the failure, then the pane host does not
            # answer) and tells the kernel
            self.ok(self.admin, "removeAgent", {"agent": r["agent"]})
            self.assertTrue(wait_for(lambda: self.locks_log("release"), timeout=30),
                            self.output(self.drone_proc))
            self.assertEqual({e["params"]["message"] for e in self.locks_log("fail")},
                             {"pane host unreachable"})
            self.assertFalse(self.gone(r))
        finally:
            os.kill(self.panehost.pid, signal.SIGCONT)
        # tried again after the kernel's waiting time, once the drone no longer cools down
        time.sleep(17)
        self.ctl("advance", {"ms": 121_000})
        if not wait_for(lambda: self.gone(r), timeout=60):
            self.fail(f"the removal never ended: {self.locks_log()}\n"
                      f"drone: {self.output(self.drone_proc)}\npane host: {self.output(self.panehost)}")
        # the late request was refused: no home, no token, and the code was never used
        self.assertFalse(os.path.exists(os.path.join(self.homes, "upsilon")), self.output(self.panehost))
        self.assertIn('"status": 409', [line for line in self.output(self.panehost).splitlines()
                                        if "redeem-code" in line and '"status"' in line][-1])
        self.assertEqual(self.files_with(code), [])
        # the removal deleted the account and ended its code; the kernel names a used code
        # before an ended one, so `invitation.revoked` says it was never redeemed
        status, v = self.http.call("POST", "/v1/invitations/redeem", {"secret": code},
                                   headers={"X-I3cm-Request": "1"})
        self.assertEqual((status, v.get("error_id")), (401, "invitation.revoked"), f"the code was used: {v}")


class HoldingProxy:
    """Passes requests on to the kernel mock; holds redemptions of codes until released."""

    HOLD_MAX = 9.0  # below the enroller's own deadline for the kernel

    def __init__(self, upstream: str):
        self.held = threading.Event()      # a redemption is being held
        self.release = threading.Event()   # let held redemptions go on
        self.holding = False
        proxy = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def forward(self):
                length = int(self.headers.get("Content-Length") or 0)
                data = self.rfile.read(length) if length else None
                if self.command == "POST" and self.path == "/v1/invitations/redeem":
                    proxy.holding = True
                    proxy.held.set()
                    proxy.release.wait(proxy.HOLD_MAX)
                    proxy.holding = False
                req = urllib.request.Request(upstream + self.path, data=data, method=self.command)
                for k, v in self.headers.items():
                    if k.lower() not in ("host", "connection", "content-length"):
                        req.add_header(k, v)
                try:
                    with urllib.request.urlopen(req, timeout=70) as r:
                        status, body, ctype = r.status, r.read(), r.headers.get("Content-Type")
                except urllib.error.HTTPError as e:
                    status, body, ctype = e.code, e.read(), e.headers.get("Content-Type")
                self.send_response(status)
                self.send_header("Content-Type", ctype or "application/json")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            do_GET = do_POST = do_PUT = do_PATCH = do_DELETE = forward

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.server.daemon_threads = True
        self.base = f"http://127.0.0.1:{self.server.server_address[1]}"
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def close(self):
        self.release.set()
        self.server.shutdown()
        self.server.server_close()


@unittest.skipUnless(HAVE_CRYPTO, "python3-cryptography not installed")
class SlowRedemptionTests(World):
    """Redeeming a code takes the pane host long; the drone keeps carrying out other jobs."""

    seal_key = EnrolmentTests.seal_key
    new_agent = EnrolmentTests.new_agent
    wait_enroll = EnrolmentTests.wait_enroll
    enroll_jobs = EnrolmentTests.enroll_jobs

    def panehost_kernel(self) -> str:
        self.proxy = HoldingProxy(self.http.base)
        self.addCleanup(self.proxy.close)
        return self.proxy.base

    def test_keys_are_typed_while_a_code_is_redeemed(self):
        self.drone_proc = self.running_drone()
        r = self.add_agent("sigma", "shell")
        self.ok(self.op, "startSession", {"agent": r["agent"]})
        self.wait_state(self.op, r["session"], "running")
        r2, _, code = self.new_agent("tau")
        acct = self.agent_account["id"]
        try:
            self.ok(self.admin, "deliverCode", {"agent": r2["agent"],
                                                "sealed": seal(self.seal_key(), r2["agent"], code)})
            # the enroller's redemption is held: the drone's call to the pane host waits for it
            self.assertTrue(self.proxy.held.wait(15), self.output(self.drone_proc))
            status, v = self.http.call("POST", f"/v1/agents/{acct}/pane/keys",
                                       {"keys": "while-redeeming", "enter": True}, token=self.op["token"])
            self.assertEqual(status, 200, v)
            self.assertTrue(wait_for(lambda: self.job_done(r["session"], v["seq"]), timeout=6, step=0.1),
                            f"keys waited for the redemption\ndrone: {self.output(self.drone_proc)}")
            self.assertTrue(self.proxy.holding, "the redemption was still running")
            self.assertEqual([j.get("jobState") for j in self.enroll_jobs()], ["claimed"])
        finally:
            self.proxy.release.set()
        self.wait_enroll(r2["agent"], "enrolled")


if __name__ == "__main__":
    unittest.main()
