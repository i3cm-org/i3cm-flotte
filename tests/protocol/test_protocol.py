# SPDX-License-Identifier: Apache-2.0
"""Black-box tests of the pane host protocol.

They start the pane host as a separate program and speak to it only over its
Unix socket. They never import the pane host's code, so they hold for any
implementation of the protocol. The program is taken from the environment
variable PANEHOST (default ``i3cm-flotte-panehost``); tmux must be installed.

Every test runs its own pane host with its own socket, homes and profiles in a
temporary directory, and never touches the default tmux server of the account.
"""

from __future__ import annotations

import json
import os
import re
import shlex
import shutil
import socket
import subprocess
import sys
import tempfile
import time
import unittest

PANEHOST = shlex.split(os.environ.get("PANEHOST", "i3cm-flotte-panehost"))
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
PROFILES.update({name: {"argv": _show(text), "description": "fixed screen"} for name, (text, _) in SCREENS.items()})

SGR_RE = re.compile(r"\x1b\[[0-9;:]*m")
NOT_PRINTABLE_RE = re.compile(r"[\x00-\x08\x0a-\x1f\x7f-\x9f]")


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

    def __init__(self, tmp: str, max_agents: int | None = None, env: dict | None = None):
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

    def test_redeem_code_not_yet_available(self):
        self.ph.start("alpha", 0, "idle")
        status, out = self.ph.call("PUT", "/v1/agents/alpha/redeem-code", {"code": "x"})
        self.assertEqual((status, out["error"]), (501, "not_implemented"))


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
    """Unknown profile, bad name, slot outside 0..63 refused; extra fields start nothing."""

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
            {"agent": "alpha", "slot": 64, "profile": "idle"},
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
        self.assertEqual(self.ph.call("POST", "/v1/sessions", {"agent": "agent3", "slot": 64, "profile": "idle"})[0],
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
    """--max-agents outside 1..64 and a bad socket mode stop the pane host at start."""

    def test_refused_options(self):
        tmp = tempfile.mkdtemp(prefix="ph")
        try:
            os.mkdir(os.path.join(tmp, "homes"))
            base = [*PANEHOST, "--socket", os.path.join(tmp, "s"), "--homes", os.path.join(tmp, "homes")]
            for extra in (["--max-agents", "0"], ["--max-agents", "65"], ["--max-agents", "x"],
                          ["--socket-mode", "0666"], ["--homes", "relative"],
                          ["--socket", "/" + "s" * 120], ["--homes", "/" + "h" * 70]):
                proc = subprocess.run(base + extra, capture_output=True, timeout=10)
                self.assertEqual(proc.returncode, 2, (extra, proc.stderr))
                self.assertFalse(os.path.exists(os.path.join(tmp, "s")))
        finally:
            shutil.rmtree(tmp, ignore_errors=True)


if __name__ == "__main__":
    unittest.main()
