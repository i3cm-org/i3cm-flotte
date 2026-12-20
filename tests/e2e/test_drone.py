# SPDX-License-Identifier: Apache-2.0
"""Integration tests: the drone's control part between the kernel mock and a real pane host.

Each test starts the kernel mock (``MOCK_KERNEL``, default ``flotte-mock-kernel``), a pane host
(``PANEHOST``, default ``i3cm-flotte-panehost``) with real tmux, and the drone (``DRONE``, default
``i3cm-flotte-drone``), each as its own program in a temporary directory. The tests act as the
people of the tenant through the mock's HTTP API only. The agent registers its pane with its own
token (``POST /v1/orders``), as the pane host's helper does before the program starts; the
enrolment tool (``ENROLL``, default ``i3cm-flotte-enroll``) leaves that token in the agent's home.
"""

from __future__ import annotations

import json
import os
import shlex
import signal
import socket
import stat
import subprocess
import tempfile
import threading
import time
import unittest
import urllib.error
import urllib.parse
import urllib.request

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
                                               "--kernel", self.http.base, "--tenant", "test"], "panehost.log")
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

    def start_drone(self, token_file=None):
        if token_file is None:
            token_file = os.path.join(self.tmp, "token")
            fd = os.open(token_file, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
            os.write(fd, self.drone["token"].encode())
            os.close(fd)
        env = dict(os.environ, I3CM_FLOTTE_SOCKET=self.socket)
        return self.start(DRONE + ["--server", self.http.base, "--token-file", token_file], "drone.log", env)

    def running_drone(self):
        """Starts the drone and waits until it has registered (agents need its profiles)."""
        p = self.start_drone()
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

    def entry(self, agent_id):
        for f in self.fleet_state()["fleets"]:
            for a in f.get("agents", []):
                if a.get("id") == agent_id:
                    return a
        return None

    def pane(self, account_id, who=None):
        return self.http.call("GET", f"/v1/agents/{account_id}/pane", token=(who or self.op)["token"])

    def session_state(self, who, session):
        status, v = self.http.call("GET", f"/v1/objects/{session}", token=who["token"])
        self.assertEqual(status, 200, v)
        return v["parts"][0]["attributes"]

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
        job = v["job"]

        def typed():
            s, j = self.http.call("GET", f"/v1/objects/{job}", token=self.op["token"])
            return s == 200 and j["parts"][0]["attributes"]["state"] == "done"
        self.assertTrue(wait_for(typed), self.output(self.procs[-1]))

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

        def job_state(job):
            s, j = self.http.call("GET", f"/v1/objects/{job}", token=self.op["token"])
            return j["parts"][0]["attributes"]["state"] if s == 200 else None

        # input typed during a short pause of the drone
        p.send_signal(signal.SIGTERM)
        self.assertEqual(p.wait(5), 0, self.output(p))
        status, v = self.http.call("POST", f"/v1/agents/{acct}/pane/keys",
                                   {"keys": "typed-while-down", "enter": True}, token=self.op["token"])
        self.assertEqual(status, 200, v)
        job = v["job"]
        time.sleep(0.5)
        self.assertEqual(job_state(job), "open")
        began = time.monotonic()
        p = self.start_drone()
        self.assertTrue(wait_for(lambda: job_state(job) == "done", timeout=10), self.output(p))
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
        a read three times (pauses of 4 s and 8 s) before it gives up, so the list fails three
        times; the drone then sets up again 2 s later."""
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
        job = v["job"]
        self.ctl("fail-lists", {"type": "flotte:Job", "times": 3})
        began = time.monotonic()
        p = self.start_drone()

        def job_state():
            s, j = self.http.call("GET", f"/v1/objects/{job}", token=self.op["token"])
            return j["parts"][0]["attributes"]["state"] if s == 200 else None

        self.assertTrue(wait_for(lambda: job_state() == "done", timeout=25), self.output(p))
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
        self.running_drone()
        r = self.add_agent("delta", "shell")
        self.ok(self.op, "startSession", {"agent": r["agent"]})
        self.wait_state(self.op, r["session"], "running")
        home = os.path.join(self.tmp, "homes", "delta")
        self.assertTrue(os.path.isdir(home))
        self.ok(self.admin, "removeAgent", {"agent": r["agent"]})
        self.assertTrue(wait_for(lambda: not os.path.exists(home)), self.output(self.procs[-1]))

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
            self.assertIn(v["error_id"], ("flotte.managed", "rights.denied"), (who["id"], status))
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
            job = v["job"]
            self.assertTrue(wait_for(lambda: self.http.call("GET", f"/v1/objects/{job}", token=self.op["token"])[1]
                                     ["parts"][0]["attributes"]["state"] == "done"), self.output(self.procs[-1]))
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
        self.assertTrue(any(l.get("action") == "pane.keys" and l.get("keys") == "canary-input"
                            for l in dump["audit"]), "the input stands in the audit")
        places = {"objects, versions and audit": json.dumps(dump), "process arguments": seen,
                  "enrolment output": enroll.stdout + enroll.stderr + again.stdout + again.stderr}
        places.update({f"log {i}": self.output(p) for i, p in enumerate(self.procs)})
        for where, text in places.items():
            self.assertNotIn(token, text, f"the token in {where}")
            self.assertNotIn(code, text, f"the code in {where}")
        # on disk: the token in its one file, the code nowhere
        self.assertEqual(self.files_with(token), [os.path.join("homes", "eta", ".config", "i3cm", "token")])
        self.assertEqual(self.files_with(code), [])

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


if __name__ == "__main__":
    unittest.main()
