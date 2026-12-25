# SPDX-License-Identifier: Apache-2.0
"""Black-box tests of the pane host protocol.

They start the pane host as a separate program and speak to it only over its
Unix socket. They never import the pane host's code, so they hold for any
implementation of the protocol. The program is taken from the environment
variable PANEHOST (default ``i3cm-flotte-panehost``), the enrolment tool from
ENROLL (default ``i3cm-flotte-enroll``), the watcher from WAIT (default
``i3cm-flotte-wait``); tmux must be installed. A small fake
kernel on 127.0.0.1 answers the agents' registration and the redemption of codes.

Every test runs its own pane host with its own socket, homes and profiles in a
temporary directory, and never touches the default tmux server of the account.
"""

from __future__ import annotations

import json
import os
import re
import shlex
import shutil
import signal
import socket
import subprocess
import sys
import stat
import tempfile
import threading
import time
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

PANEHOST = shlex.split(os.environ.get("PANEHOST", "i3cm-flotte-panehost"))
ENROLL = shlex.split(os.environ.get("ENROLL", "i3cm-flotte-enroll"))
WAIT = shlex.split(os.environ.get("WAIT", "i3cm-flotte-wait"))
# a marker in place of a real token: it must appear nowhere but in the token file and the
# Authorization header the fake kernel receives
CANARY = "canary-token-7f3a9c1e"
SESSION_ID = "0190a0b0-0000-7000-8000-00000000000a"
ACCOUNT_ID = "0190a0b0-0000-7000-8000-00000000000b"
OTHER_ID = "0190a0b0-0000-7000-8000-00000000000c"
TMUX = shutil.which("tmux")


def _show(text: str) -> list[str]:
    """A profile that prints ``text`` once and then waits."""
    return ["/bin/sh", "-c", 'printf "%s" "$1"; exec sleep 600', "sh", text]


# Screens from the tests of the previous release, with the state they must give.
SCREENS = {
    "scr-trust": ("❯ 1. Yes, I trust this folder\n", "trust_prompt"),
    "scr-auth": ("Sign in with ChatGPT\n", "auth_prompt"),
    "scr-hello": ("hello\n", "running"),
    "scr-answered": ("Do you trust this folder? [y/N]\ny\nTrusted. Type a line\n> \n\n", "running"),
    "scr-claude": (" Quick safety check\n\n ❯ 1. Yes, I trust this folder\n   2. No, exit\n\n"
                   " Enter to confirm · Esc to exit\n", "trust_prompt"),
}

PROFILES = {
    "idle": {"argv": ["/bin/sh", "-c", "exec sleep 600"], "description": "waits"},
    "cat": {"argv": ["/bin/cat"], "description": "echoes what is typed"},
    "reader": {"argv": ["/bin/sh", "-c", 'IFS= read -r l; printf "%s" "$l" > "$HOME/got"; exec sleep 600'],
               "description": "stores one typed line in the home"},
    "env": {"argv": ["/bin/sh", "-c", 'env > "$HOME/env"; exec sleep 600'],
            "description": "stores its environment in the home"},
    "exits": {"argv": ["/bin/sh", "-c", "printf 'Yes, I trust this folder\\n'"],
              "description": "prints a question and ends"},
    "escapes": {"argv": ["/bin/sh", "-c",
                         "printf '\\033[1;31mred\\033[0m \\033]8;;http://evil.example/\\033\\\\link\\033]8;;\\033\\\\"
                         " \\033]52;c;Zm9vYmFy\\007 \\033]0;windowtitle\\007\\033]2;othertitle\\033\\\\"
                         " tab\\there end\\n'; exec sleep 600"],
                "description": "prints colours, a link, a clipboard write and titles"},
}
PROFILES["stubborn"] = {
    "argv": ["/bin/sh", "-c",
             "trap '' HUP TERM; echo $$ > \"$HOME/pid.new\"; mv \"$HOME/pid.new\" \"$HOME/pid\"; while :; do sleep 1; done"],
    "description": "ends only when killed"}
PROFILES.update({name: {"argv": _show(text), "description": "fixed screen"} for name, (text, _) in SCREENS.items()})

SGR_RE = re.compile(r"\x1b\[[0-9;:]*m")
NOT_PRINTABLE_RE = re.compile(r"[\x00-\x08\x0a-\x1f\x7f-\x9f]")


def runs(pid: str) -> bool:
    """Whether the process runs (one that ended and that nobody reaped does not)."""
    try:
        with open(f"/proc/{pid}/cmdline", "rb") as fh:
            return bool(fh.read())
    except (FileNotFoundError, ProcessLookupError):
        return False


def wait_for(fn, timeout=8.0, step=0.1):
    end = time.monotonic() + timeout
    last = None
    while time.monotonic() < end:
        last = fn()
        if last:
            return last
        time.sleep(step)
    return last


class PaneHostProcess:
    """One pane host on its own socket, homes and profiles."""

    def __init__(self, tmp: str, max_agents: int | None = None, env: dict | None = None,
                 extra: list[str] | None = None):
        self.tmp = tmp
        self.socket = os.path.join(tmp, "ph.sock")
        self.homes = os.path.join(tmp, "homes")
        os.mkdir(self.homes, 0o700)
        profiles = os.path.join(tmp, "profiles.json")
        with open(profiles, "w", encoding="utf-8") as fh:
            json.dump(PROFILES, fh)
        args = [*PANEHOST, "--socket", self.socket, "--homes", self.homes, "--profiles", profiles]
        if max_agents is not None:
            args += ["--max-agents", str(max_agents)]
        args += extra or []
        self.log = open(os.path.join(tmp, "panehost.log"), "w+", encoding="utf-8")
        self.args, self.env = args, env if env is not None else dict(os.environ)
        self._spawn()

    def _spawn(self) -> None:
        self.proc = subprocess.Popen(self.args, stdout=self.log, stderr=subprocess.STDOUT, env=self.env)
        if not wait_for(lambda: self.proc.poll() is not None or self._up()):
            self.stop()
            raise RuntimeError("pane host did not come up")
        if self.proc.poll() is not None:
            raise RuntimeError("pane host ended: " + self.output())

    def restart(self) -> None:
        """End the pane host process only (tmux servers stay) and start it again."""
        self.proc.terminate()
        self.proc.wait(5)
        self._spawn()

    def _up(self) -> bool:
        try:
            return self.call("GET", "/v1/health")[0] == 200
        except OSError:
            return False

    def output(self) -> str:
        self.log.seek(0)
        return self.log.read()

    def trace(self) -> list[dict]:
        """The JSON lines of the pane host's output."""
        lines = []
        for line in self.output().splitlines():
            try:
                entry = json.loads(line)
            except ValueError:
                continue
            if isinstance(entry, dict):
                lines.append(entry)
        return lines

    def connect(self) -> socket.socket:
        s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        s.settimeout(15)
        try:
            s.connect(self.socket)
        except OSError:
            s.close()
            raise
        return s

    @staticmethod
    def read_reply(s: socket.socket) -> tuple[int, object]:
        data = b""
        while True:
            try:
                chunk = s.recv(65536)
            except ConnectionResetError:
                # The pane host may close without reading a refused body.
                if data:
                    break
                raise
            if not chunk:
                break
            data += chunk
        head, _, body = data.partition(b"\r\n\r\n")
        status = int(head.split(b" ", 2)[1])
        return status, json.loads(body.decode("utf-8")) if body else None

    def call(self, method: str, path: str, body=None) -> tuple[int, object]:
        data = json.dumps(body).encode("utf-8") if body is not None else b""
        head = f"{method} {path} HTTP/1.0\r\nHost: panehost\r\n"
        if body is not None:
            head += f"Content-Type: application/json\r\nContent-Length: {len(data)}\r\n"
        s = self.connect()
        try:
            s.sendall(head.encode("ascii") + b"\r\n" + data)
            return self.read_reply(s)
        finally:
            s.close()

    # -- helpers -------------------------------------------------------------

    def start(self, agent: str, slot: int, profile: str) -> str:
        status, out = self.call("POST", "/v1/sessions", {"agent": agent, "slot": slot, "profile": profile})
        if status != 200:
            raise AssertionError(f"start {agent}: {status} {out}")
        return out["paneRef"]

    def session(self, agent: str) -> dict | None:
        status, out = self.call("GET", "/v1/sessions")
        assert status == 200, out
        return next((s for s in out if s["agent"] == agent), None)

    def capture(self, agent: str, ref: str, escapes: bool = True) -> tuple[int, object]:
        pane = ref.rsplit(":", 1)[1]
        # paneRef holds '$' and '%': both are percent-encoded in the query.
        q = f"escapes={1 if escapes else 0}&agent={agent}&ref=" + ref.replace("%", "%25").replace("$", "%24")
        return self.call("GET", f"/v1/panes/{pane.replace('%', '%25')}/capture?{q}")

    def text(self, agent: str, ref: str, text: str, pane: str | None = None) -> tuple[int, object]:
        pane = pane or ref.rsplit(":", 1)[1]
        return self.call("POST", f"/v1/panes/{pane.replace('%', '%25')}/text",
                         {"agent": agent, "text": text, "paneRef": ref})

    def key(self, agent: str, ref: str, key: str) -> tuple[int, object]:
        pane = ref.rsplit(":", 1)[1]
        return self.call("POST", f"/v1/panes/{pane.replace('%', '%25')}/key",
                         {"agent": agent, "key": key, "paneRef": ref})

    def home(self, agent: str) -> str:
        return os.path.join(self.homes, agent)

    def stop(self) -> None:
        try:
            status, out = self.call("GET", "/v1/health")
            for name in os.listdir(self.homes):
                self.call("DELETE", f"/v1/agents/{name}")
        except (OSError, ValueError, IndexError):
            pass
        self.proc.terminate()
        try:
            self.proc.wait(5)
        except subprocess.TimeoutExpired:
            self.proc.kill()
            self.proc.wait()
        for name in os.listdir(self.homes) if os.path.isdir(self.homes) else []:
            sock = os.path.join(self.homes, name, ".i3cm-flotte", "tmux.sock")
            if TMUX and os.path.exists(sock):
                subprocess.run([TMUX, "-S", sock, "kill-server"], capture_output=True, timeout=5)
        self.log.close()


@unittest.skipUnless(TMUX, "tmux not installed")
class Base(unittest.TestCase):
    max_agents: int | None = None

    def setUp(self):
        self.tmp = tempfile.mkdtemp(prefix="ph")
        self.ph = PaneHostProcess(self.tmp, self.max_agents)

    def tearDown(self):
        self.ph.stop()
        shutil.rmtree(self.tmp, ignore_errors=True)

    def screen(self, agent, ref):
        status, out = self.ph.capture(agent, ref)
        self.assertEqual(status, 200, out)
        return out["content"]


class ProtocolBasics(Base):
    def test_blackbox_does_not_import_the_package(self):
        self.assertFalse([m for m in sys.modules if m == "panehost" or m.startswith("panehost.")])

    def test_health_and_profiles(self):
        status, out = self.ph.call("GET", "/v1/health")
        self.assertEqual(status, 200)
        self.assertIsInstance(out["version"], str)
        self.assertEqual((out["sessions"], out["maxAgents"]), (0, 10))
        status, out = self.ph.call("GET", "/v1/profiles")
        self.assertEqual(status, 200)
        self.assertEqual(set(out), set(PROFILES))
        self.assertEqual(out["cat"], "echoes what is typed")

    def test_unknown_endpoint_and_method(self):
        self.assertEqual(self.ph.call("GET", "/v1/nothing")[0], 404)
        self.assertEqual(self.ph.call("GET", "/health")[0], 404)
        self.assertEqual(self.ph.call("PATCH", "/v1/sessions", {})[0], 501)
        for method, path in (("DELETE", "/v1/health"), ("GET", "/v1/sessions/alpha"), ("PUT", "/v1/sessions"),
                             ("GET", "/v1/agents/alpha/wake"), ("POST", "/v1/agents/alpha")):
            status, out = self.ph.call(method, path)
            self.assertEqual((status, out["error"]), (405, "method_not_allowed"), (method, path))

    def test_session_list_stop_and_remove(self):
        ref = self.ph.start("alpha", 0, "idle")
        s = self.ph.session("alpha")
        self.assertEqual((s["paneRef"], s["slot"], s["dead"]), (ref, 0, False))
        self.assertEqual(self.ph.call("GET", "/v1/health")[1]["sessions"], 1)
        self.assertEqual(self.ph.call("DELETE", "/v1/sessions/alpha")[0], 200)
        # An agent with a slot and no session is still listed.
        s = self.ph.session("alpha")
        self.assertEqual((s["state"], s["paneRef"], s["slot"]), ("stopped", None, 0))
        health = self.ph.call("GET", "/v1/health")[1]
        self.assertEqual((health["sessions"], health["agents"]), (0, 1))
        self.assertEqual(self.ph.call("DELETE", "/v1/sessions/alpha")[0], 404)
        self.assertTrue(os.path.isdir(self.ph.home("alpha")), "stopping keeps the home")
        # The agent keeps its slot while its home exists.
        self.assertEqual(self.ph.call("POST", "/v1/sessions", {"agent": "alpha", "slot": 1, "profile": "idle"})[0], 409)
        self.assertEqual(self.ph.call("DELETE", "/v1/agents/alpha")[0], 200)
        self.assertFalse(os.path.exists(self.ph.home("alpha")))
        self.assertEqual(self.ph.call("DELETE", "/v1/agents/alpha")[0], 404)
        self.ph.start("alpha", 1, "idle")

    def test_wake_file(self):
        self.ph.start("alpha", 0, "idle")
        self.assertEqual(self.ph.call("POST", "/v1/agents/alpha/wake")[0], 200)
        self.assertTrue(os.path.isfile(os.path.join(self.ph.home("alpha"), ".i3cm-flotte", "wake")))
        self.assertEqual(self.ph.call("POST", "/v1/agents/nobody/wake")[0], 404)

    def test_wake_file_never_blocks_or_follows_links(self):
        self.ph.start("alpha", 0, "idle")
        wake = os.path.join(self.ph.home("alpha"), ".i3cm-flotte", "wake")
        os.mkfifo(wake, 0o600)
        start = time.monotonic()
        status, out = self.ph.call("POST", "/v1/agents/alpha/wake")
        self.assertEqual((status, out["error"]), (409, "wake_failed"))
        self.assertLess(time.monotonic() - start, 3)
        os.unlink(wake)
        target = os.path.join(self.tmp, "outside")
        os.symlink(target, wake)
        self.assertEqual(self.ph.call("POST", "/v1/agents/alpha/wake")[0], 409)
        self.assertFalse(os.path.lexists(target))

    def test_redeem_code_without_a_kernel_address(self):
        now = int(time.time() * 1000)
        status, out = self.ph.call("PUT", "/v1/agents/alpha/redeem-code",
                                   {"slot": 0, "account": ACCOUNT_ID, "code": "inv_code-1", "via": "kernel",
                                    "issuedAt": now, "notAfter": now + 10_000})
        self.assertEqual((status, out["error"]), (409, "no_kernel"))
        self.assertFalse(os.path.exists(self.ph.home("alpha")))
        self.assertEqual(self.ph.call("GET", "/v1/agents/alpha/redeem-code")[0], 405)


class SlotRegistry(Base):
    """Slots are kept by the pane host outside the homes and survive a restart."""

    def test_restart_keeps_slots(self):
        ref = self.ph.start("alpha", 3, "idle")
        self.ph.start("beta", 5, "idle")
        self.assertEqual(self.ph.call("DELETE", "/v1/sessions/beta")[0], 200)
        self.assertTrue(os.path.isfile(os.path.join(self.ph.homes, ".panehost", "slots.json")))
        self.ph.restart()
        a, b = self.ph.session("alpha"), self.ph.session("beta")
        self.assertEqual((a["slot"], a["paneRef"]), (3, ref), "the running session is found again")
        self.assertEqual((b["slot"], b["state"]), (5, "stopped"))
        self.assertEqual(self.ph.call("POST", "/v1/sessions", {"agent": "gamma", "slot": 5, "profile": "idle"})[1]
                         ["error"], "slot_taken")

    def test_slot_file_in_a_home_is_ignored(self):
        self.ph.start("alpha", 0, "idle")
        with open(os.path.join(self.ph.home("alpha"), ".i3cm-flotte", "slot"), "w", encoding="ascii") as fh:
            fh.write("7\n")
        self.ph.restart()
        self.assertEqual(self.ph.session("alpha")["slot"], 0)

    def test_leftover_home(self):
        os.mkdir(os.path.join(self.ph.homes, "stray"), 0o700)
        with open(os.path.join(self.ph.homes, "stray", "notes"), "w", encoding="ascii") as fh:
            fh.write("x")
        self.ph.restart()
        s = self.ph.session("stray")
        self.assertEqual((s["state"], s["slot"]), ("leftover", None))
        self.assertIn("stray", self.ph.output())
        status, out = self.ph.call("POST", "/v1/sessions", {"agent": "stray", "slot": 0, "profile": "idle"})
        self.assertEqual((status, out["error"]), (409, "leftover"))
        self.assertEqual(self.ph.call("DELETE", "/v1/agents/stray")[0], 200)
        self.assertFalse(os.path.exists(os.path.join(self.ph.homes, "stray")))
        self.ph.start("stray", 0, "idle")


class Ending(Base):
    """SIGTERM and SIGINT end the pane host right after an answer and when they come again, SIGTERM
    also while it starts."""

    def test_right_after_an_answer(self):
        for n in range(20):
            with self.subTest(n=n):
                self.assertEqual(self.ph.call("GET", "/v1/health")[0], 200)
                self.ph.proc.send_signal(signal.SIGINT if n % 2 else signal.SIGTERM)
                self.assertEqual(self.ph.proc.wait(5), 0)
                self.assertFalse(os.path.exists(self.ph.socket))
                self.ph._spawn()
        self.assertNotIn("Traceback", self.ph.output())

    def test_a_second_signal(self):
        for n in range(50):
            if self.ph.proc.poll() is None:
                self.ph.proc.send_signal(signal.SIGINT if n % 2 else signal.SIGTERM)
        self.assertEqual(self.ph.proc.wait(5), 0)

    def test_while_it_starts(self):
        self.ph.proc.terminate()
        self.ph.proc.wait(5)
        for n in range(20):
            with self.subTest(n=n):
                proc = subprocess.Popen(self.ph.args, stdout=self.ph.log, stderr=subprocess.STDOUT, env=self.ph.env)
                time.sleep(n * 0.01)
                proc.terminate()
                try:
                    self.assertIn(proc.wait(5), (0, -signal.SIGTERM))
                finally:
                    if proc.poll() is None:
                        proc.kill()
                        proc.wait()


class HomeDeletedBeside(Base):
    """Somebody deleted an agent's home without the pane host: the agent can still be removed."""

    def lose_home(self, agent, slot):
        self.ph.start(agent, slot, "stubborn")
        note = os.path.join(self.ph.home(agent), "pid")
        self.assertTrue(wait_for(lambda: os.path.exists(note)))
        with open(note, encoding="ascii") as fh:
            pid = fh.read().strip()
        shutil.rmtree(self.ph.home(agent))
        return pid

    def test_the_removal_ends_its_processes_and_frees_the_slot(self):
        other = self.ph.start("beta", 1, "idle")
        pid = self.lose_home("alpha", 0)
        self.assertTrue(runs(pid), "tmux and the program run on without the home")
        status, out = self.ph.call("DELETE", "/v1/agents/alpha")
        self.assertEqual((status, out), (200, {"ok": True}))
        self.assertFalse(runs(pid), "ended before the slot is free")
        self.assertEqual(self.ph.call("DELETE", "/v1/agents/alpha")[0], 404)
        self.ph.start("gamma", 0, "idle")
        self.assertEqual(self.ph.session("beta")["paneRef"], other, "another agent's session goes on")

    def test_without_a_session(self):
        self.ph.start("alpha", 0, "idle")
        self.assertEqual(self.ph.call("DELETE", "/v1/sessions/alpha")[0], 200)
        shutil.rmtree(self.ph.home("alpha"))
        self.assertEqual(self.ph.call("DELETE", "/v1/agents/alpha")[0], 200)
        self.assertIsNone(self.ph.session("alpha"))

    def test_a_program_that_ignores_the_end_of_its_terminal_is_ended_too(self):
        self.ph.start("alpha", 0, "stubborn")
        note = os.path.join(self.ph.home("alpha"), "pid")
        self.assertTrue(wait_for(lambda: os.path.exists(note)))
        with open(note, encoding="ascii") as fh:
            pid = fh.read().strip()
        self.assertEqual(self.ph.call("DELETE", "/v1/agents/alpha")[0], 200)
        self.assertFalse(runs(pid))
        self.assertFalse(os.path.exists(self.ph.home("alpha")))


class HangingServer(Base):
    """A tmux server that does not answer affects only its own agent."""

    def test_one_hanging_server(self):
        self.ph.start("alpha", 0, "idle")
        rb = self.ph.start("beta", 1, "idle")
        self.assertEqual(self.ph.call("DELETE", "/v1/sessions/alpha")[0], 200)
        sock = os.path.join(self.ph.home("alpha"), ".i3cm-flotte", "tmux.sock")
        if os.path.lexists(sock):
            os.unlink(sock)
        fake = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        try:
            fake.bind(sock)
            fake.listen(8)  # accepts connections and never answers
            start = time.monotonic()
            status, out = self.ph.call("GET", "/v1/sessions")
            self.assertEqual(status, 200, out)
            self.assertLess(time.monotonic() - start, 10)
            records = {r["agent"]: r for r in out}
            self.assertEqual(records["beta"]["paneRef"], rb)
            self.assertEqual(records["alpha"]["state"], "unknown", records["alpha"])
            self.assertEqual(self.ph.call("GET", "/v1/health")[0], 200)
            # Ending a server that does not answer fails; the home and the slot stay.
            self.assertEqual(self.ph.call("DELETE", "/v1/agents/alpha")[0], 502)
            self.assertTrue(os.path.isdir(self.ph.home("alpha")))
            self.assertEqual(self.ph.session("alpha")["slot"], 0)
        finally:
            fake.close()
        os.unlink(sock)
        self.assertEqual(self.ph.call("DELETE", "/v1/agents/alpha")[0], 200)


class OwnServers(Base):
    """Own tmux servers only; the account's default server stays untouched."""

    def setUp(self):
        self.tmp = tempfile.mkdtemp(prefix="ph")
        # A default tmux server of the account, with its own session.
        self.default_dir = os.path.join(self.tmp, "deftmux")
        os.mkdir(self.default_dir, 0o700)
        self.fake_home = os.path.join(self.tmp, "acct")
        os.mkdir(self.fake_home, 0o700)
        with open(os.path.join(self.fake_home, ".tmux.conf"), "w", encoding="utf-8") as fh:
            fh.write("set-option -g @leaked yes\nset-option -g history-limit 7\n")
        self.acct_env = {"PATH": os.environ.get("PATH", "/usr/bin:/bin"), "HOME": self.fake_home,
                         "TMUX_TMPDIR": self.default_dir, "LANG": "C.UTF-8"}
        subprocess.run([TMUX, "new-session", "-d", "-s", "mine", "sleep", "600"], env=self.acct_env,
                       check=True, timeout=5)
        default_sock = os.path.join(self.default_dir, f"tmux-{os.getuid()}", "default")
        env = dict(self.acct_env, TMUX=f"{default_sock},1,0", TMUX_PANE="%0", FLOTTE_TEST_MARK="outer")
        self.ph = PaneHostProcess(self.tmp, env=env)

    def tearDown(self):
        super().tearDown()
        subprocess.run([TMUX, "kill-server"], env=self.acct_env, capture_output=True, timeout=5)

    def default_sessions(self):
        out = subprocess.run([TMUX, "list-sessions", "-F", "#{session_name}"], env=self.acct_env,
                             capture_output=True, text=True, timeout=5)
        return out.stdout.split()

    def test_own_socket_own_config_no_inherited_tmux_variables(self):
        self.ph.start("alpha", 0, "env")
        self.ph.start("beta", 1, "cat")
        self.assertEqual(self.default_sessions(), ["mine"], "default server untouched")
        for agent in ("alpha", "beta"):
            sock = os.path.join(self.ph.home(agent), ".i3cm-flotte", "tmux.sock")
            self.assertTrue(os.path.exists(sock), sock)
            show = "".join(subprocess.run([TMUX, "-S", sock, "show-options", flag], capture_output=True,
                                          text=True, timeout=5, env={"PATH": "/usr/bin:/bin"}).stdout
                           for flag in ("-g", "-gw"))
            self.assertNotIn("@leaked", show, "the account's ~/.tmux.conf was read")
            self.assertIn("history-limit 5000", show)
            self.assertIn("status off", show)
            self.assertIn("remain-on-exit on", show)
        envfile = os.path.join(self.ph.home("alpha"), "env")
        self.assertTrue(wait_for(lambda: os.path.exists(envfile) and os.path.getsize(envfile) > 0))
        with open(envfile, encoding="utf-8") as fh:
            env = dict(line.split("=", 1) for line in fh.read().splitlines() if "=" in line)
        sock = os.path.join(self.ph.home("alpha"), ".i3cm-flotte", "tmux.sock")
        self.assertTrue(env["TMUX"].startswith(sock + ","), env["TMUX"])
        self.assertEqual(env["HOME"], self.ph.home("alpha"))
        self.assertTrue(env["TMUX_TMPDIR"].startswith(self.ph.home("alpha")))
        self.assertNotIn("FLOTTE_TEST_MARK", env, "the pane host's environment leaked")


class StartArguments(Base):
    """Unknown profile, bad name, slot outside 0..19 refused; extra fields start nothing."""

    def test_refused(self):
        bad = [
            {"agent": "alpha", "slot": 0, "profile": "nope"},
            {"agent": "alpha", "slot": 0, "profile": "../idle"},
            {"agent": "alpha", "slot": 0},
            {"agent": "Alpha", "slot": 0, "profile": "idle"},
            {"agent": "-alpha", "slot": 0, "profile": "idle"},
            {"agent": "a_b", "slot": 0, "profile": "idle"},
            {"agent": "a" * 41, "slot": 0, "profile": "idle"},
            {"agent": "", "slot": 0, "profile": "idle"},
            {"agent": 7, "slot": 0, "profile": "idle"},
            {"slot": 0, "profile": "idle"},
            {"agent": "alpha", "slot": -1, "profile": "idle"},
            {"agent": "alpha", "slot": 20, "profile": "idle"},
            {"agent": "alpha", "slot": 0, "profile": "idle", "session": SESSION_ID},
            {"agent": "alpha", "slot": 0, "profile": "idle", "account": ACCOUNT_ID},
            {"agent": "alpha", "slot": 0, "profile": "idle", "session": "x", "account": ACCOUNT_ID},
            {"agent": "alpha", "slot": 0, "profile": "idle", "session": SESSION_ID, "account": 7},
            {"agent": "alpha", "slot": "1", "profile": "idle"},
            {"agent": "alpha", "slot": True, "profile": "idle"},
            {"agent": "alpha", "slot": 1.0, "profile": "idle"},
            {"agent": "alpha", "profile": "idle"},
        ]
        for body in bad:
            status, out = self.ph.call("POST", "/v1/sessions", body)
            self.assertEqual(status, 400, (body, out))
        self.assertEqual(self.ph.call("POST", "/v1/sessions", {"agent": "alpha", "slot": 0, "profile": "nope"})[1]
                         ["error"], "profile")
        self.assertEqual(self.ph.call("GET", "/v1/health")[1]["agents"], 0)

    def test_extra_fields_change_nothing(self):
        marker = os.path.join(self.tmp, "pwned")
        for extra in ({"argv": ["/bin/sh", "-c", f"touch {marker}"]}, {"command": f"touch {marker}"},
                      {"cwd": "/"}, {"env": {"X": "1"}}):
            body = {"agent": "alpha", "slot": 0, "profile": "idle", **extra}
            status, out = self.ph.call("POST", "/v1/sessions", body)
            self.assertEqual(status, 400, out)
        time.sleep(0.5)
        self.assertFalse(os.path.exists(marker))
        self.assertIsNone(self.ph.session("alpha"))
        # The same agent with a clean body runs its profile and nothing else.
        self.ph.start("alpha", 0, "env")
        envfile = os.path.join(self.ph.home("alpha"), "env")
        self.assertTrue(wait_for(lambda: os.path.exists(envfile) and os.path.getsize(envfile) > 0))
        self.assertFalse(os.path.exists(marker))


class OneSessionPerAgent(Base):
    """A second session for the same agent is refused; two agents, two servers."""

    def test_one_session_and_two_servers(self):
        ra = self.ph.start("alpha", 0, "idle")
        status, out = self.ph.call("POST", "/v1/sessions", {"agent": "alpha", "slot": 0, "profile": "idle"})
        self.assertEqual((status, out["error"]), (409, "exists"))
        self.assertEqual(self.ph.session("alpha")["paneRef"], ra, "the running session is unchanged")
        rb = self.ph.start("beta", 1, "idle")
        self.assertNotEqual(ra.split(":")[0], rb.split(":")[0], "each agent has its own tmux server")
        self.assertEqual(self.ph.call("POST", "/v1/sessions", {"agent": "gamma", "slot": 1, "profile": "idle"})[1]
                         ["error"], "slot_taken")


class PaneRefBinding(Base):
    """A paneRef of an earlier run gives 409 pane_changed and types nothing."""

    def test_stale_pane_ref(self):
        old = self.ph.start("alpha", 0, "cat")
        self.assertEqual(self.ph.call("DELETE", "/v1/sessions/alpha")[0], 200)
        new = self.ph.start("alpha", 0, "cat")
        self.assertNotEqual(old, new)
        for status, out in (self.ph.text("alpha", old, "MARKER-OLD"), self.ph.key("alpha", old, "Enter"),
                            self.ph.capture("alpha", old)):
            self.assertEqual((status, out["error"]), (409, "pane_changed"))
        # Right pane id, wrong rest of the reference.
        forged = ":".join(["1"] + new.split(":")[1:])
        self.assertEqual(self.ph.text("alpha", forged, "MARKER-FORGED")[0], 409)
        # Pane id in the path differs from the one in paneRef.
        self.assertEqual(self.ph.text("alpha", new, "MARKER-PATH", pane="%99")[0], 409)
        time.sleep(0.5)
        screen = self.screen("alpha", new)
        self.assertNotIn("MARKER", screen)
        self.assertEqual(self.ph.text("alpha", new, "MARKER-NEW")[0], 200)
        self.assertTrue(wait_for(lambda: "MARKER-NEW" in self.screen("alpha", new)))

    def test_pane_ref_of_another_agent(self):
        ra = self.ph.start("alpha", 0, "cat")
        rb = self.ph.start("beta", 1, "cat")
        self.assertEqual(self.ph.text("alpha", rb, "MARKER-CROSS")[0], 409)
        self.assertEqual(self.ph.key("beta", ra, "Enter")[0], 409)
        time.sleep(0.5)
        self.assertNotIn("MARKER", self.screen("alpha", ra) + self.screen("beta", rb))

    def test_malformed_pane_ref_refused(self):
        ref = self.ph.start("alpha", 0, "cat")
        for bad in ("", "x", ref + ":1", ref.replace("$", ""), None):
            self.assertEqual(self.ph.text("alpha", bad, "x", pane=ref.rsplit(":", 1)[1])[0], 400, bad)


class TextRules(Base):
    """Control characters and more than 1024 characters refused; 1024 arrive literally."""

    def test_refused_text(self):
        ref = self.ph.start("alpha", 0, "cat")
        for bad in ("a\nb", "a\rb", "\x1b[A", "x\x00", "\x7f", "a\x85b", "\x9b31m", "\t", "x" * 1025, 5, None):
            status, out = self.ph.text("alpha", ref, bad)
            self.assertEqual(status, 400, repr(bad)[:40])
        self.assertEqual(self.ph.key("alpha", ref, "F13")[0], 400)
        self.assertEqual(self.ph.key("alpha", ref, "C-z")[0], 400)

    def test_1024_characters_arrive_literally(self):
        core = "$(touch $HOME/pwned) `id` 'single' \"double\" \\back ${HOME} ä€ -- ; && |"
        text = (core * 30)[:1023] + ";"
        self.assertEqual(len(text), 1024)
        ref = self.ph.start("alpha", 0, "reader")
        status, out = self.ph.text("alpha", ref, text)
        self.assertEqual(status, 200, out)
        self.assertEqual(self.ph.key("alpha", ref, "Enter")[0], 200)
        got = os.path.join(self.ph.home("alpha"), "got")
        self.assertTrue(wait_for(lambda: os.path.exists(got) and os.path.getsize(got) > 0))
        time.sleep(0.2)
        with open(got, encoding="utf-8") as fh:
            self.assertEqual(fh.read(), text)
        self.assertFalse(os.path.exists(os.path.join(self.ph.home("alpha"), "pwned")))

    def test_trailing_semicolon_alone(self):
        for i, text in enumerate(("ls;", ";", "a\\;", "a;;")):
            agent = f"semi{i}"
            ref = self.ph.start(agent, i, "reader")
            self.assertEqual(self.ph.text(agent, ref, text)[0], 200)
            self.assertEqual(self.ph.key(agent, ref, "Enter")[0], 200)
            got = os.path.join(self.ph.home(agent), "got")
            self.assertTrue(wait_for(lambda: os.path.exists(got) and os.path.getsize(got) > 0))
            time.sleep(0.2)
            with open(got, encoding="utf-8") as fh:
                self.assertEqual(fh.read(), text)


class Classify(Base):
    """The screens of the previous release give the same states."""

    def test_states(self):
        for slot, (name, (_, expected)) in enumerate(SCREENS.items()):
            agent = name
            self.ph.start(agent, slot, name)
            got = wait_for(lambda: (self.ph.session(agent) or {}).get("state") == expected)
            self.assertTrue(got, f"{name}: {self.ph.session(agent)}")

    def test_exited(self):
        self.ph.start("gone", 0, "exits")
        self.assertTrue(wait_for(lambda: (self.ph.session("gone") or {}).get("state") == "exited"),
                        self.ph.session("gone"))
        s = self.ph.session("gone")
        self.assertTrue(s["dead"])
        # Nothing is typed into a pane whose program has ended.
        self.assertEqual(self.ph.text("gone", s["paneRef"], "x")[0], 409)


class CaptureFilter(Base):
    """Capture returns printable characters, newline, tab and SGR only."""

    def test_only_sgr(self):
        ref = self.ph.start("alpha", 0, "escapes")
        self.assertTrue(wait_for(lambda: "end" in self.screen("alpha", ref)))
        content = self.screen("alpha", ref)
        self.assertIn("red", content)
        self.assertIn("link", content)
        self.assertTrue(SGR_RE.search(content), "colours are kept")
        rest = SGR_RE.sub("", content)
        self.assertNotIn("\x1b", rest)
        self.assertFalse(NOT_PRINTABLE_RE.findall(rest.replace("\n", "")), repr(rest)[:200])
        for gone in ("evil.example", "Zm9vYmFy", "windowtitle", "othertitle", "\x1b]"):
            self.assertNotIn(gone, content)
        status, out = self.ph.capture("alpha", ref, escapes=False)
        self.assertEqual(status, 200)
        self.assertNotIn("\x1b", out["content"])
        self.assertIn("red", out["content"])


class ConnectionAndBodyLimits(Base):
    """More than 16 connections and more than 64 KiB of body give an error, not a hang."""

    def test_connection_limit(self):
        held = []
        try:
            for _ in range(16):
                held.append(self.ph.connect())
                time.sleep(0.02)
            time.sleep(0.3)
            extra = self.ph.connect()
            extra.settimeout(3)
            start = time.monotonic()
            status, out = self.ph.read_reply(extra)
            extra.close()
            self.assertEqual((status, out["error"]), (503, "busy"))
            self.assertLess(time.monotonic() - start, 3)
        finally:
            for s in held:
                s.close()
        self.assertTrue(wait_for(lambda: self.ph.call("GET", "/v1/health")[0] == 200))

    def test_body_limit(self):
        s = self.ph.connect()
        try:
            s.sendall(b"POST /v1/sessions HTTP/1.0\r\nContent-Type: application/json\r\n"
                      b"Content-Length: 65537\r\n\r\n")
            status, out = self.ph.read_reply(s)
        finally:
            s.close()
        self.assertEqual((status, out["error"]), (413, "too_large"))
        body = json.dumps({"agent": "alpha", "slot": 0, "profile": "idle", "pad": "x" * 65536})
        s = self.ph.connect()
        try:
            s.sendall(f"POST /v1/sessions HTTP/1.0\r\nContent-Length: {len(body)}\r\n\r\n".encode())
            status, out = self.ph.read_reply(s)
        finally:
            s.close()
        self.assertEqual(status, 413)

    def test_malformed_requests_get_errors(self):
        for raw in (b"garbage\r\n\r\n", b"POST /v1/sessions HTTP/1.0\r\nContent-Length: x\r\n\r\n",
                    b"POST /v1/sessions HTTP/1.0\r\nContent-Length: 5\r\n\r\n[1,2]",
                    b"POST /v1/sessions HTTP/1.0\r\nContent-Length: 3\r\n\r\n{\"a",
                    b"POST /v1/sessions HTTP/1.0\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n"):
            s = self.ph.connect()
            try:
                s.sendall(raw)
                status, out = self.ph.read_reply(s)
            finally:
                s.close()
            self.assertEqual(status, 400, raw)
            self.assertIsInstance(out, dict)

    def left_early(self, raw: bytes) -> list[dict]:
        """Send ``raw``, close before the answer; the client-gone lines of the trace."""
        s = self.ph.connect()
        s.sendall(raw)
        s.close()
        gone = wait_for(lambda: [e for e in self.ph.trace() if e.get("event") == "client gone"])
        self.assertTrue(gone, self.ph.output())
        out = self.ph.output()
        for marker in ("Traceback", "BrokenPipeError", "ConnectionResetError", "Exception occurred"):
            self.assertNotIn(marker, out)
        self.assertEqual(self.ph.call("GET", "/v1/health")[0], 200, "the pane host goes on answering")
        return gone

    def test_a_client_that_left_while_its_body_was_read(self):
        gone = self.left_early(b"POST /v1/sessions HTTP/1.0\r\nContent-Type: application/json\r\n"
                               b"Content-Length: 100\r\n\r\n{\"agent\": ")
        self.assertEqual(len(gone), 1, gone)
        self.assertEqual((gone[0]["method"], gone[0]["path"]), ("POST", "/v1/sessions"))
        self.assertIsNone(self.ph.session("alpha"))

    def test_a_client_that_left_while_its_request_line_was_read(self):
        gone = self.left_early(b"POST /v1/sess")
        self.assertEqual(len(gone), 1, gone)
        self.assertNotIn("method", gone[0], "no request was read")

    def test_socket_mode(self):
        import stat
        self.assertEqual(stat.S_IMODE(os.stat(self.ph.socket).st_mode), 0o660)


class MaxAgents(Base):
    """With --max-agents 3 a fourth agent is refused, as is a slot outside the range."""

    max_agents = 3

    def test_fourth_agent_refused(self):
        self.assertEqual(self.ph.call("GET", "/v1/health")[1]["maxAgents"], 3)
        for slot in range(3):
            self.ph.start(f"agent{slot}", slot, "idle")
        for slot in (3, 0, 2):
            status, out = self.ph.call("POST", "/v1/sessions", {"agent": "agent3", "slot": slot, "profile": "idle"})
            self.assertEqual(status, 409, out)
        self.assertEqual(self.ph.call("POST", "/v1/sessions", {"agent": "agent3", "slot": 20, "profile": "idle"})[0],
                         400)
        self.assertFalse(os.path.exists(self.ph.home("agent3")))
        # A freed slot can be used again.
        self.assertEqual(self.ph.call("DELETE", "/v1/agents/agent1")[0], 200)
        self.ph.start("agent3", 1, "idle")

    def test_slot_outside_range_with_free_places(self):
        status, out = self.ph.call("POST", "/v1/sessions", {"agent": "alpha", "slot": 3, "profile": "idle"})
        self.assertEqual(status, 409, out)
        self.assertEqual(self.ph.call("GET", "/v1/health")[1]["agents"], 0)


class StartOptions(unittest.TestCase):
    """--max-agents outside 1..20, a bad kernel address and a bad socket mode stop the pane host."""

    def test_refused_options(self):
        tmp = tempfile.mkdtemp(prefix="ph")
        try:
            os.mkdir(os.path.join(tmp, "homes"))
            base = [*PANEHOST, "--socket", os.path.join(tmp, "s"), "--homes", os.path.join(tmp, "homes")]
            for extra in (["--max-agents", "0"], ["--max-agents", "21"], ["--max-agents", "x"],
                          ["--kernel", "ftp://kernel"], ["--kernel", "kernel.example"],
                          ["--tenant", "a tenant"],
                          ["--socket-mode", "0666"], ["--homes", "relative"],
                          ["--socket", "/" + "s" * 120], ["--homes", "/" + "h" * 70]):
                proc = subprocess.run(base + extra, capture_output=True, timeout=10)
                self.assertEqual(proc.returncode, 2, (extra, proc.stderr))
                self.assertFalse(os.path.exists(os.path.join(tmp, "s")))
        finally:
            shutil.rmtree(tmp, ignore_errors=True)


class FakeKernel:
    """The two kernel calls the pane host's helpers make, on 127.0.0.1.

    ``POST /v1/objects/batch`` answers the session without links; ``POST /v1/orders``
    records the link and answers ``status`` (default 200); ``POST /v1/invitations/redeem``
    answers ``redeem`` (a status and a body), after calling ``on_redeem`` if set; with
    ``broken`` set it answers bytes that are no HTTP at all.
    """

    def __init__(self):
        self.requests: list[tuple[str, str, dict, object]] = []
        self.status = 200
        self.held = 0  # so many links are refused because someone holds the session
        self.redeem: tuple[int, dict] = (401, {"error_id": "invitation.unknown"})
        self.on_redeem = None
        self.broken = False
        kernel = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, fmt, *args):
                pass

            def do_POST(self):
                size = int(self.headers.get("Content-Length") or 0)
                body = json.loads(self.rfile.read(size) or b"null")
                kernel.requests.append((self.command, self.path, {k.lower(): v for k, v in self.headers.items()}, body))
                if self.path == "/v1/objects/batch":
                    status, out = 200, {"objects": [{"id": SESSION_ID, "references": {}}]}
                elif self.path == "/v1/orders" and kernel.held > 0:
                    kernel.held -= 1
                    status, out = 409, {"error_id": ("lock.held", "order.retry")[kernel.held % 2]}
                elif self.path == "/v1/orders":
                    status, out = kernel.status, ({"created": []} if kernel.status == 200
                                                  else {"error_id": "flotte.managed"})
                elif self.path == "/v1/invitations/redeem":
                    if kernel.on_redeem:
                        kernel.on_redeem()
                    if kernel.broken:
                        self.wfile.write(b"NOT-HTTP garbage\r\n\r\n")
                        self.close_connection = True
                        return
                    status, out = kernel.redeem
                else:
                    status, out = 404, {"error_id": "route.not_found"}
                data = json.dumps(out).encode("utf-8")
                self.send_response(status)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(data)))
                self.end_headers()
                self.wfile.write(data)

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.url = f"http://127.0.0.1:{self.server.server_address[1]}"
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def close(self):
        self.server.shutdown()
        self.server.server_close()


def _write_token(home: str, token: str) -> None:
    d = os.path.join(home, ".config", "i3cm")
    os.makedirs(d, 0o700, exist_ok=True)
    fd = os.open(os.path.join(d, "token"), os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    with os.fdopen(fd, "w") as fh:
        fh.write(token)


@unittest.skipUnless(TMUX, "tmux not installed")
class Registration(unittest.TestCase):
    """Before the program starts, the agent registers its pane with its own token."""

    def setUp(self):
        self.tmp = tempfile.mkdtemp(prefix="ph")
        self.kernel = FakeKernel()
        self.ph = PaneHostProcess(self.tmp, extra=["--kernel", self.kernel.url, "--tenant", "acme"])

    def tearDown(self):
        self.ph.stop()
        self.kernel.close()
        shutil.rmtree(self.tmp, ignore_errors=True)

    def create(self, **extra) -> dict:
        status, out = self.ph.call("POST", "/v1/sessions", {"agent": "alpha", "slot": 0, "profile": "env", **extra})
        self.assertEqual(status, 200, out)
        return out

    def restart(self, **extra) -> dict:
        self.assertEqual(self.ph.call("DELETE", "/v1/sessions/alpha")[0], 200)
        return self.create(**extra)

    def test_without_ids_nothing_is_asked(self):
        out = self.create()
        self.assertEqual((out["registered"], out["reason"]), (False, "no_account"))
        self.assertEqual(self.kernel.requests, [])

    def test_without_token(self):
        out = self.create(session=SESSION_ID, account=ACCOUNT_ID)
        self.assertEqual((out["registered"], out["reason"]), (False, "no_token"))
        self.assertEqual(self.kernel.requests, [])
        self.assertTrue(out["paneRef"], "the program starts anyway")

    def test_registers_with_the_agents_token_and_never_shows_it(self):
        self.create()
        _write_token(self.ph.home("alpha"), CANARY)
        out = self.restart(session=SESSION_ID, account=ACCOUNT_ID)
        self.assertEqual(out["registered"], True, out)
        self.assertNotIn("reason", out)
        orders = [r for r in self.kernel.requests if r[1] == "/v1/orders"]
        self.assertEqual(len(orders), 1)
        _, _, headers, body = orders[0]
        self.assertEqual(headers.get("authorization"), "Bearer " + CANARY)
        self.assertEqual(body, {"ops": [{"op": "link", "reference": "flotte:Session.account",
                                         "from": SESSION_ID, "to": ACCOUNT_ID}]})
        self.assertNotIn(CANARY, json.dumps(out))
        self.assertNotIn(CANARY, self.ph.output())
        # the agent's program learns where the kernel and its token are, not the token
        envfile = os.path.join(self.ph.home("alpha"), "env")
        self.assertTrue(wait_for(lambda: os.path.exists(envfile) and os.path.getsize(envfile) > 0))
        with open(envfile, encoding="utf-8") as fh:
            env = dict(line.split("=", 1) for line in fh.read().splitlines() if "=" in line)
        self.assertEqual(env["I3CM_SERVER"], self.kernel.url)
        self.assertEqual(env["I3CM_TENANT"], "acme")
        self.assertEqual(env["I3CM_TOKEN_FILE"], os.path.join(self.ph.home("alpha"), ".config", "i3cm", "token"))
        self.assertNotIn(CANARY, "".join(env.values()))

    def orders(self) -> int:
        return len([r for r in self.kernel.requests if r[1] == "/v1/orders"])

    def test_a_held_session_is_waited_for(self):
        self.create()
        _write_token(self.ph.home("alpha"), CANARY)
        self.kernel.held = 2
        out = self.restart(session=SESSION_ID, account=ACCOUNT_ID)
        self.assertEqual(out["registered"], True, out)
        self.assertEqual(self.orders(), 3)

    def test_a_session_held_for_longer_does_not_hold_up_the_program(self):
        self.create()
        _write_token(self.ph.home("alpha"), CANARY)
        self.kernel.held = 4
        began = time.monotonic()
        out = self.restart(session=SESSION_ID, account=ACCOUNT_ID)
        self.assertEqual((out["registered"], out["reason"]), (False, "pending"))
        self.assertLess(time.monotonic() - began, 13)
        self.assertTrue(out["paneRef"])
        self.assertTrue(wait_for(lambda: self.orders() == 5, 12), "it goes on beside the program")
        # the last one was taken: no other follows
        time.sleep(1.5)
        self.assertEqual(self.orders(), 5)

    def test_a_waiting_registration_ends_with_the_agent(self):
        self.create()
        _write_token(self.ph.home("alpha"), CANARY)
        self.kernel.held = 100
        out = self.restart(session=SESSION_ID, account=ACCOUNT_ID)
        self.assertEqual(out["reason"], "pending")
        self.assertEqual(self.ph.call("DELETE", "/v1/agents/alpha")[0], 200)
        before = self.orders()
        time.sleep(7)  # the next try was due 15 s after the first one
        self.assertEqual(self.orders(), before)

    def test_refused_and_unreachable(self):
        self.create()
        _write_token(self.ph.home("alpha"), CANARY)
        self.kernel.status = 404
        out = self.restart(session=SESSION_ID, account=ACCOUNT_ID)
        self.assertEqual((out["registered"], out["reason"]), (False, "refused"))
        self.kernel.close()
        out = self.restart(session=SESSION_ID, account=ACCOUNT_ID)
        self.assertEqual((out["registered"], out["reason"]), (False, "unreachable"))
        self.assertNotIn(CANARY, self.ph.output())


class Enrolment(unittest.TestCase):
    """The enrolment tool: code from standard input, token file 0600 in the agent's home."""

    def setUp(self):
        self.tmp = tempfile.mkdtemp(prefix="en")
        self.homes = os.path.join(self.tmp, "homes")
        os.makedirs(os.path.join(self.homes, "alpha"), 0o700)
        self.kernel = FakeKernel()

    def tearDown(self):
        self.kernel.close()
        shutil.rmtree(self.tmp, ignore_errors=True)

    def enroll(self, *args, code="inv_code-1", agent="alpha", account=ACCOUNT_ID):
        argv = [*ENROLL, "--agent", agent, "--account", account, "--kernel", self.kernel.url,
                "--homes", self.homes, *args]
        return subprocess.run(argv, input=code + "\n", capture_output=True, text=True, timeout=20,
                              env={"PATH": os.environ.get("PATH", "/usr/bin:/bin")})

    def token_file(self) -> str:
        return os.path.join(self.homes, "alpha", ".config", "i3cm", "token")

    def test_enrolled(self):
        self.kernel.redeem = (200, {"account": ACCOUNT_ID, "token": CANARY, "expires": "2027-03-01T00:00:00Z"})
        proc = self.enroll()
        self.assertEqual(proc.returncode, 0, proc.stderr)
        path = self.token_file()
        with open(path, encoding="ascii") as fh:
            self.assertEqual(fh.read(), CANARY)
        self.assertEqual(stat.S_IMODE(os.stat(path).st_mode), 0o600)
        self.assertEqual(stat.S_IMODE(os.stat(os.path.dirname(path)).st_mode), 0o700)
        self.assertEqual(sorted(os.listdir(os.path.dirname(path))), ["token"], "no configuration file")
        self.assertNotIn(CANARY, proc.stdout + proc.stderr)
        self.assertNotIn("inv_code-1", proc.stdout + proc.stderr)
        _, _, headers, body = self.kernel.requests[-1]
        self.assertEqual((headers.get("x-i3cm-request"), headers.get("authorization")), ("1", None))
        self.assertEqual(body, {"secret": "inv_code-1"})

    def test_other_account_writes_nothing(self):
        self.kernel.redeem = (200, {"account": OTHER_ID, "token": CANARY, "expires": "2027-03-01T00:00:00Z"})
        proc = self.enroll()
        self.assertEqual(proc.returncode, 5, proc.stderr)
        self.assertFalse(os.path.exists(self.token_file()))
        self.assertNotIn(CANARY, proc.stdout + proc.stderr)

    def test_refused_and_wrong_calls(self):
        self.kernel.redeem = (401, {"error_id": "invitation.used"})
        self.assertEqual(self.enroll().returncode, 3)
        self.assertEqual(self.enroll("inv_code-1").returncode, 2, "a code as an argument is refused")
        self.assertEqual(self.enroll(code="").returncode, 2)
        self.assertEqual(self.enroll(agent="Bad_Name").returncode, 2)
        self.assertEqual(self.enroll(account="not-an-id").returncode, 2)
        self.assertEqual(self.enroll(agent="beta").returncode, 6, "no home")
        self.kernel.close()
        self.assertEqual(self.enroll().returncode, 4)
        self.assertFalse(os.path.exists(self.token_file()))
        self.assertEqual(len([r for r in self.kernel.requests if r[1] == "/v1/invitations/redeem"]), 1,
                         "wrong calls never reach the kernel")

    def redeems(self) -> int:
        return len([r for r in self.kernel.requests if r[1] == "/v1/invitations/redeem"])

    def test_nothing_is_redeemed_unless_the_token_can_be_written(self):
        self.kernel.redeem = (200, {"account": ACCOUNT_ID, "token": CANARY, "expires": "2027-03-01T00:00:00Z"})
        home = os.path.join(self.homes, "alpha")
        config = os.path.join(home, ".config")
        # ~/.config is a file, not a directory
        with open(config, "w", encoding="ascii") as fh:
            fh.write("x")
        self.assertEqual(self.enroll().returncode, 7)
        os.unlink(config)
        # ~/.config is open to others
        os.mkdir(config, 0o755)
        os.chmod(config, 0o755)
        self.assertEqual(self.enroll().returncode, 7)
        os.rmdir(config)
        # the home is not writable
        os.chmod(home, 0o500)
        try:
            proc = self.enroll()
        finally:
            os.chmod(home, 0o700)
        self.assertEqual(proc.returncode, 7, proc.stderr)
        self.assertIn("not used", proc.stderr)
        self.assertEqual(self.redeems(), 0, "the code is never used when the token cannot be written")
        self.assertFalse(os.path.exists(self.token_file()))

    def test_token_entry_that_is_no_regular_file_stops_before_the_code_is_used(self):
        self.kernel.redeem = (200, {"account": ACCOUNT_ID, "token": CANARY, "expires": "2027-03-01T00:00:00Z"})
        token = self.token_file()
        os.makedirs(os.path.dirname(token), 0o700)
        os.chmod(os.path.dirname(os.path.dirname(token)), 0o700)
        os.chmod(os.path.dirname(token), 0o700)
        elsewhere = os.path.join(self.tmp, "elsewhere")
        with open(elsewhere, "w", encoding="ascii") as fh:
            fh.write("old")
        makers = {
            "directory": lambda: os.makedirs(os.path.join(token, "x"), 0o700),
            "symbolic link": lambda: os.symlink(elsewhere, token),
            "fifo": lambda: os.mkfifo(token, 0o600),
        }
        for kind, make in makers.items():
            make()
            proc = self.enroll()
            self.assertEqual(proc.returncode, 7, f"{kind}: {proc.stderr}")
            self.assertIn("not used", proc.stderr, kind)
            if os.path.isdir(token) and not os.path.islink(token):
                shutil.rmtree(token)
            else:
                os.unlink(token)
        self.assertEqual(self.redeems(), 0, "the code is never used")
        with open(elsewhere, encoding="ascii") as fh:
            self.assertEqual(fh.read(), "old", "a link is not followed")
        # a regular file is replaced
        with open(token, "w", encoding="ascii") as fh:
            fh.write("old-token")
        proc = self.enroll()
        self.assertEqual(proc.returncode, 0, proc.stderr)
        with open(token, encoding="ascii") as fh:
            self.assertEqual(fh.read(), CANARY)

    def test_leftover_temporary_files_are_removed(self):
        self.kernel.redeem = (200, {"account": ACCOUNT_ID, "token": CANARY, "expires": "2027-03-01T00:00:00Z"})
        d = os.path.dirname(self.token_file())
        os.makedirs(d, 0o700)
        os.chmod(os.path.dirname(d), 0o700)
        os.chmod(d, 0o700)
        for name in (".token.0123456789abcdef", ".token.fedcba9876543210"):
            with open(os.path.join(d, name), "w", encoding="ascii") as fh:
                fh.write("stale")
        with open(os.path.join(d, "notes"), "w", encoding="ascii") as fh:
            fh.write("kept")
        # nothing is redeemed when the code is refused, yet the leftovers are gone
        self.kernel.redeem = (401, {"error_id": "invitation.used"})
        self.assertEqual(self.enroll().returncode, 3)
        self.assertEqual(sorted(os.listdir(d)), ["notes"])

    def test_broken_answer_is_unreachable_without_traceback(self):
        self.kernel.broken = True
        proc = self.enroll()
        self.assertEqual(proc.returncode, 4, proc.stderr)
        self.assertNotIn("Traceback", proc.stderr)
        self.assertIn("may or may not be used", proc.stderr)
        self.assertFalse(os.path.exists(self.token_file()))

    def test_token_lost_after_the_code_was_used(self):
        self.kernel.redeem = (200, {"account": ACCOUNT_ID, "token": CANARY, "expires": "2027-03-01T00:00:00Z"})
        blocker = self.token_file()
        # the probe passes; only while the code is redeemed does a directory take the token's place
        self.kernel.on_redeem = lambda: os.makedirs(os.path.join(blocker, "x"), 0o700)
        proc = self.enroll()
        self.assertEqual(proc.returncode, 8, proc.stderr)
        self.assertEqual(self.redeems(), 1)
        self.assertNotIn(CANARY, proc.stdout + proc.stderr)
        self.assertEqual(sorted(os.listdir(os.path.dirname(blocker))), ["token"], "no temporary file is left")

    def test_unexpected_argument_is_not_echoed(self):
        proc = self.enroll("--", "secret-looking-code-9")
        self.assertEqual(proc.returncode, 2)
        self.assertNotIn("secret-looking-code-9", proc.stdout + proc.stderr)
        proc = self.enroll("--acc", ACCOUNT_ID)
        self.assertEqual(proc.returncode, 2, "no abbreviated options")


CODE = "inv_canary-code-4e81b2"


def _processes() -> list[tuple[str, str, bytes]]:
    """Command line and environment of every process that can be read."""
    out = []
    for pid in os.listdir("/proc"):
        if not pid.isdigit():
            continue
        try:
            with open(f"/proc/{pid}/cmdline", "rb") as fh:
                cmdline = fh.read().replace(b"\0", b" ").decode("utf-8", "replace")
        except OSError:
            continue
        try:
            with open(f"/proc/{pid}/environ", "rb") as fh:
                environ = fh.read()
        except OSError:
            environ = b""
        out.append((pid, cmdline, environ))
    return out


@unittest.skipUnless(TMUX, "tmux not installed")
class RedeemCode(unittest.TestCase):
    """PUT /v1/agents/{agent}/redeem-code: home and slot, then the enroller with the code on stdin."""

    def setUp(self):
        self.tmp = tempfile.mkdtemp(prefix="ph")
        self.kernel = FakeKernel()
        self.ph = PaneHostProcess(self.tmp, extra=["--kernel", self.kernel.url])

    def tearDown(self):
        self.ph.stop()
        self.kernel.close()
        shutil.rmtree(self.tmp, ignore_errors=True)

    def redeem(self, agent="alpha", **fields) -> tuple[int, dict]:
        now = int(time.time() * 1000)
        body = {"slot": 0, "account": ACCOUNT_ID, "code": CODE, "via": "kernel",
                "issuedAt": now, "notAfter": now + 10_000, **fields}
        body = {k: v for k, v in body.items() if v is not None}
        status, out = self.ph.call("PUT", f"/v1/agents/{agent}/redeem-code", body)
        self.assertNotIn(CODE, json.dumps(out), "the code is never in an answer")
        return status, out

    def redemptions(self) -> list:
        return [r for r in self.kernel.requests if r[1] == "/v1/invitations/redeem"]

    def files_with(self, marker: str) -> list[str]:
        found = []
        for root, _, files in os.walk(self.tmp):
            for name in files:
                path = os.path.join(root, name)
                try:
                    if stat.S_ISREG(os.lstat(path).st_mode):
                        with open(path, "rb") as fh:
                            if marker.encode() in fh.read():
                                found.append(os.path.relpath(path, self.tmp))
                except OSError:
                    pass
        return found

    def test_redeems_into_a_new_home_and_slot(self):
        self.kernel.redeem = (200, {"account": ACCOUNT_ID, "token": CANARY, "expires": "2027-03-01T00:00:00Z"})
        seen: list[tuple[str, str, bytes]] = []
        # while the enroller waits for the kernel's answer, every process is looked at
        self.kernel.on_redeem = lambda: seen.extend(_processes())
        self.assertFalse(os.path.exists(self.ph.home("alpha")))
        status, out = self.redeem()
        self.assertEqual((status, out), (200, {"exit": 0}), self.ph.output())
        # home and slot as a start makes them
        s = self.ph.session("alpha")
        self.assertEqual((s["slot"], s["state"], s["paneRef"]), (0, "stopped", None))
        token = os.path.join(self.ph.home("alpha"), ".config", "i3cm", "token")
        self.assertEqual(stat.S_IMODE(os.stat(token).st_mode), 0o600)
        with open(token, encoding="ascii") as fh:
            self.assertEqual(fh.read(), CANARY)
        # the code reached the kernel through the enroller's standard input only
        self.assertEqual(len(self.redemptions()), 1)
        self.assertEqual(self.redemptions()[0][3], {"secret": CODE})
        enrollers = [c for _, c, _ in seen if "--account" in c and ACCOUNT_ID in c]
        self.assertTrue(enrollers, "the enroller was running while the kernel answered")
        for cmdline in enrollers:
            self.assertIn("--agent alpha", cmdline)
            self.assertNotIn("--gateway", cmdline, "via kernel: no gateway")
        for _, cmdline, environ in seen:
            self.assertNotIn(CODE, cmdline, "the code in a command line")
            self.assertNotIn(CODE.encode(), environ, "the code in an environment")
        self.assertNotIn(CODE, self.ph.output())
        self.assertNotIn(CANARY, self.ph.output())
        self.assertEqual(self.files_with(CODE), [], "the code in a file")
        self.assertEqual(self.files_with(CANARY), [os.path.join("homes", "alpha", ".config", "i3cm", "token")])
        # the agent starts in the slot it has
        status, out = self.ph.call("POST", "/v1/sessions", {"agent": "alpha", "slot": 0, "profile": "idle"})
        self.assertEqual(status, 200, out)

    def test_slots_are_kept(self):
        self.kernel.redeem = (401, {"error_id": "invitation.used"})
        self.assertEqual(self.redeem(), (200, {"exit": 3}))
        # an existing home of the same agent is fine
        self.assertEqual(self.redeem(), (200, {"exit": 3}))
        status, out = self.redeem("beta")
        self.assertEqual((status, out["error"]), (409, "slot_taken"))
        self.assertFalse(os.path.exists(self.ph.home("beta")))
        status, out = self.redeem(slot=1)
        self.assertEqual((status, out["error"]), (409, "slot_mismatch"))
        status, out = self.ph.call("POST", "/v1/sessions", {"agent": "beta", "slot": 0, "profile": "idle"})
        self.assertEqual((status, out["error"]), (409, "slot_taken"))
        self.assertEqual(len(self.redemptions()), 2)

    def test_via_is_required_and_gateway_is_refused(self):
        for via in (None, "", "Kernel", "other", 1):
            status, out = self.redeem(via=via)
            self.assertEqual((status, out["error"]), (400, "invalid"), via)
        status, out = self.redeem(via="gateway")
        self.assertEqual((status, out["error"]), (409, "no_gateway"))
        self.assertIn("gateway", out["description"])
        self.assertEqual(self.redemptions(), [], "the enroller did not run")
        self.assertFalse(os.path.exists(self.ph.home("alpha")))

    def test_refused_input(self):
        for fields in ({"code": ""}, {"code": "with space"}, {"code": "line\nbreak"}, {"code": "x" * 513},
                       {"code": 5}, {"code": None}, {"account": "not-an-id"}, {"account": None},
                       {"slot": -1}, {"slot": True}, {"slot": "0"}, {"slot": None}, {"extra": 1},
                       {"issuedAt": None}, {"notAfter": None}, {"issuedAt": "1"}, {"notAfter": True},
                       {"notAfter": 1_000}, {"issuedAt": 0, "notAfter": 0}, {"issuedAt": 0, "notAfter": 60_001}):
            status, out = self.redeem(**fields)
            self.assertEqual((status, out["error"]), (400, "invalid"), fields)
        status, out = self.redeem("Bad_Name")
        self.assertEqual(status, 400)
        status, out = self.redeem(slot=10)
        self.assertEqual((status, out["error"]), (409, "limit"))
        self.assertEqual(self.redemptions(), [])
        self.assertEqual(os.listdir(self.ph.homes), [".panehost"])
        self.assertNotIn(CODE, self.ph.output())

    def test_a_request_out_of_time_is_not_carried_out(self):
        self.kernel.redeem = (200, {"account": ACCOUNT_ID, "token": CANARY, "expires": "2027-03-01T00:00:00Z"})
        now = int(time.time() * 1000)
        status, out = self.redeem(issuedAt=now - 20_000, notAfter=now - 10_000)
        self.assertEqual((status, out["error"]), (409, "stale"))
        self.assertEqual(self.redemptions(), [], "the enroller did not run")
        self.assertEqual(os.listdir(self.ph.homes), [".panehost"], "no home was made")

    def test_a_request_made_before_a_removal_is_not_carried_out(self):
        self.kernel.redeem = (200, {"account": ACCOUNT_ID, "token": CANARY, "expires": "2027-03-01T00:00:00Z"})
        made = int(time.time() * 1000)
        time.sleep(0.01)
        # the agent never had a home: the removal is noted all the same
        status, out = self.ph.call("DELETE", "/v1/agents/alpha")
        self.assertEqual((status, out["error"]), (404, "not_found"))
        status, out = self.redeem(issuedAt=made, notAfter=made + 30_000)
        self.assertEqual((status, out["error"]), (409, "removed"))
        self.assertEqual(self.redemptions(), [])
        self.assertEqual(os.listdir(self.ph.homes), [".panehost"])
        # a request made after the removal is carried out
        time.sleep(0.01)
        self.assertEqual(self.redeem(), (200, {"exit": 0}))
        self.assertTrue(os.path.isfile(os.path.join(self.ph.home("alpha"), ".config", "i3cm", "token")))

    def trace(self) -> list[dict]:
        return self.ph.trace()

    def test_a_client_that_left_gets_one_line_and_no_traceback(self):
        self.kernel.redeem = (200, {"account": ACCOUNT_ID, "token": CANARY, "expires": "2027-03-01T00:00:00Z"})
        reached, left = threading.Event(), threading.Event()

        def wait_until_the_client_left():
            reached.set()
            left.wait(10)
        self.kernel.on_redeem = wait_until_the_client_left
        now = int(time.time() * 1000)
        body = json.dumps({"slot": 0, "account": ACCOUNT_ID, "code": CODE, "via": "kernel",
                           "issuedAt": now, "notAfter": now + 10_000}).encode("utf-8")
        s = self.ph.connect()
        s.sendall(b"PUT /v1/agents/alpha/redeem-code HTTP/1.0\r\nHost: panehost\r\n"
                  b"Content-Type: application/json\r\nContent-Length: " + str(len(body)).encode() + b"\r\n\r\n" + body)
        self.assertTrue(reached.wait(10), "the enroller reached the kernel")
        # the client gives up while the pane host is still at work
        s.close()
        left.set()
        gone = wait_for(lambda: [e for e in self.trace() if e.get("event") == "client gone"])
        self.assertTrue(gone, self.ph.output())
        self.assertEqual(len(gone), 1, gone)
        self.assertEqual((gone[0]["method"], gone[0]["path"], gone[0]["status"]),
                         ("PUT", "/v1/agents/alpha/redeem-code", 200))
        out = self.ph.output()
        self.assertNotIn("Traceback", out)
        self.assertNotIn("BrokenPipeError", out)
        self.assertNotIn("ConnectionResetError", out)
        self.assertNotIn(CODE, out)
        self.assertNotIn(CANARY, out)
        # the pane host goes on answering
        self.assertEqual(self.ph.call("GET", "/v1/health")[0], 200)

    def test_a_refusal_names_its_reason_in_the_trace(self):
        now = int(time.time() * 1000)
        self.assertEqual(self.redeem(issuedAt=now - 20_000, notAfter=now - 10_000)[0], 409)
        self.assertEqual(self.ph.call("DELETE", "/v1/agents/alpha")[0], 404)
        time.sleep(0.01)
        self.assertEqual(self.redeem(issuedAt=now, notAfter=now + 30_000)[0], 409)
        lines = [(e.get("method"), e.get("path"), e.get("status"), e.get("error")) for e in self.trace()
                 if "status" in e]
        self.assertEqual(lines, [("PUT", "/v1/agents/alpha/redeem-code", 409, "stale"),
                                 ("DELETE", "/v1/agents/alpha", 404, "not_found"),
                                 ("PUT", "/v1/agents/alpha/redeem-code", 409, "removed")], self.ph.output())
        out = self.ph.output()
        self.assertNotIn("description", out)
        self.assertNotIn("ran out of time", out)
        self.assertNotIn("Traceback", out)
        self.assertNotIn(CODE, out)

    def test_a_removal_waits_for_a_running_redemption_and_wipes_its_token(self):
        self.kernel.redeem = (200, {"account": ACCOUNT_ID, "token": CANARY, "expires": "2027-03-01T00:00:00Z"})
        answers: list = []
        removal = threading.Thread(target=lambda: answers.append(self.ph.call("DELETE", "/v1/agents/alpha")))

        def remove_meanwhile():
            # while the enroller waits for the kernel, the agent is removed; the removal waits
            removal.start()
            time.sleep(0.5)
            waited.append(answers == [])
        waited: list = []
        self.kernel.on_redeem = remove_meanwhile
        self.assertEqual(self.redeem(), (200, {"exit": 0}))
        removal.join(15)
        self.assertEqual(waited, [True], "the removal waited for the redemption")
        self.assertEqual(answers[0][0], 200, answers)
        self.assertFalse(os.path.exists(self.ph.home("alpha")), "the token went with the home")
        self.assertEqual(self.files_with(CANARY), [])

    def test_exit_codes_are_passed_on(self):
        self.kernel.redeem = (200, {"account": OTHER_ID, "token": CANARY, "expires": "2027-03-01T00:00:00Z"})
        self.assertEqual(self.redeem(), (200, {"exit": 5}))
        self.assertFalse(os.path.exists(os.path.join(self.ph.home("alpha"), ".config", "i3cm", "token")))
        self.kernel.close()
        self.assertEqual(self.redeem(), (200, {"exit": 4}))
        self.assertNotIn(CANARY, self.ph.output())


@unittest.skipUnless(TMUX, "tmux not installed")
class Watcher(unittest.TestCase):
    """i3cm-flotte-wait takes the wake file the pane host leaves in the agent's home."""

    def setUp(self):
        self.tmp = tempfile.mkdtemp(prefix="wt")
        self.home = os.path.join(self.tmp, "home")
        os.makedirs(os.path.join(self.home, ".i3cm-flotte"), 0o700)
        self.wake = os.path.join(self.home, ".i3cm-flotte", "wake")

    def tearDown(self):
        shutil.rmtree(self.tmp, ignore_errors=True)

    def env(self, home=None) -> dict:
        return {"PATH": os.environ.get("PATH", "/usr/bin:/bin"), "HOME": home or self.home}

    def wait(self, *args, home=None):
        return subprocess.run([*WAIT, *args], capture_output=True, text=True, timeout=20, env=self.env(home))

    def test_wake_file_present(self):
        open(self.wake, "w").close()
        proc = self.wait("--timeout", "5")
        self.assertEqual(proc.returncode, 0, proc.stderr)
        self.assertFalse(os.path.exists(self.wake), "the wake file is taken")

    def test_timeout(self):
        began = time.monotonic()
        proc = self.wait("--timeout", "1")
        self.assertEqual(proc.returncode, 2, proc.stderr)
        self.assertGreaterEqual(time.monotonic() - began, 1)

    def test_wake_while_waiting(self):
        p = subprocess.Popen([*WAIT, "--timeout", "20"], env=self.env())
        try:
            time.sleep(0.5)
            self.assertIsNone(p.poll())
            open(self.wake, "w").close()
            self.assertEqual(p.wait(5), 0)
            self.assertFalse(os.path.exists(self.wake))
        finally:
            if p.poll() is None:
                p.kill()
                p.wait()

    def test_wrong_call(self):
        self.assertEqual(self.wait("--timeout", "soon").returncode, 1)
        self.assertEqual(self.wait("extra").returncode, 1)

    def test_the_pane_hosts_wake_reaches_the_watcher(self):
        ph = PaneHostProcess(self.tmp)
        try:
            ph.start("alpha", 0, "idle")
            self.assertEqual(ph.call("POST", "/v1/agents/alpha/wake")[0], 200)
            proc = self.wait("--timeout", "5", home=ph.home("alpha"))
            self.assertEqual(proc.returncode, 0, proc.stderr)
            self.assertFalse(os.path.exists(os.path.join(ph.home("alpha"), ".i3cm-flotte", "wake")))
        finally:
            ph.stop()


if __name__ == "__main__":
    unittest.main()
