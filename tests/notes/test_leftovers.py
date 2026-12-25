# SPDX-License-Identifier: Apache-2.0
"""The script in the release notes 0.8.0 that lists rights left behind, run as it stands there.

curl is replaced by a stand-in that answers as the kernel does (crates/i3cm-api): a list of a type
carries `id`, `displayName` and `types` only, `objects/batch` the parts and references, at most 50
objects with references. Needs sh and jq.
"""
import json
import os
import pathlib
import re
import shutil
import subprocess
import sys
import tempfile
import unittest

NOTES = pathlib.Path(__file__).parents[2] / "docs/release-notes/0.8.0.md"
SCRIPT = re.search(r"```sh\n(#!/bin/sh\n.*?)```", NOTES.read_text(), re.S).group(1)

CURL = """#!%s
import json, os, sys, urllib.parse as u
w = json.load(open(os.environ["WORLD"]))
args, url, body = sys.argv[1:], None, None
assert args[:3] == ["-fsS", "-H", "@auth"], args
for i, a in enumerate(args):
    if a.startswith("https://"): url = u.urlsplit(a)
    if a == "--data-binary": body = json.load(open(args[i + 1][1:]))
assert "-X" not in args, "it writes"
q = dict(u.parse_qsl(url.query))
if url.path == "/v1/assignments":
    out = w["rights"]
elif url.path == "/v1/objects/batch":
    if len(body["ids"]) > (50 if body.get("references") else 200): sys.exit(22)
    out = {"objects": [w["objects"][i] for i in body["ids"] if i not in w["hidden"]],
           "missing": [i for i in body["ids"] if i in w["hidden"]]}
    if not body.get("references"):
        for o in out["objects"]: o.pop("references")
else:
    t = url.path.split("/")[3]
    ids = sorted(i for i, o in w["objects"].items() if o["parts"][0]["type"] == t)
    ids = [i for i in ids if i > q.get("after", "")][:min(int(q["limit"]), w["page"])]
    out = [{"id": i, "displayName": "x", "types": [t]} for i in ids]
print(json.dumps(out))
""" % sys.executable


class World:
    def __init__(self, page=1000):
        self.w = {"rights": [], "objects": {}, "hidden": [], "page": page}
        self.n = 0

    def id(self):
        self.n += 1
        return f"00000000-0000-4000-8000-{self.n:012x}"

    def right(self, profile, room, origin="module:flotte"):
        a = {"id": self.id(), "profile": profile, "carrier": self.id(), "room": room,
             "profileRooms": True, "mask": None, "origin": origin}
        self.w["rights"].append(a)
        return a

    def add(self, t, room, attributes, references):
        i = self.id()
        self.w["objects"][i] = {
            "id": i, "room": room, "rooms": [room], "deleted": False, "types": [{"type": t}],
            "parts": [{"type": t, "attributes": attributes}], "references": references, "_version": 1}
        return self.w["objects"][i]

    def fleet(self, name, state="running"):
        room = self.id()
        a = self.right("flotte:drone", room)
        return self.add("flotte:Fleet", room, {"name": name, "state": state, "droneAssignment": a["id"]},
                        {"drone": [a["carrier"]]})

    def agent(self, name, state="running"):
        room, acc = self.id(), None
        acc = self.right("flotte:agent", room)
        owner = self.right("flotte:paneOwner", room)
        held = [f"owner:{owner['carrier']}:{owner['id']}"] if state != "stopped" else None
        if state == "stopped":
            self.w["rights"].remove(owner)
        self.add("flotte:Agent", self.id(), {"name": name, "accountAssignment": acc["id"]},
                 {"account": [acc["carrier"]]})
        s = {"agentName": name, "state": state}
        if held:
            s["holders"] = held
        return self.add("flotte:Session", room, s, {})

    def run(self, path=None):
        with tempfile.TemporaryDirectory() as d:
            d = pathlib.Path(d)
            (d / "bin").mkdir()
            (d / "bin/curl").write_text(CURL)
            (d / "bin/curl").chmod(0o755)
            (d / "leftovers.sh").write_text(SCRIPT)
            (d / "world").write_text(json.dumps(self.w))
            if path is None:
                path = f"{d}/bin:{os.environ['PATH']}"
            else:
                path = f"{d}/bin"
            env = {"PATH": path, "URL": "https://kernel", "WORLD": str(d / "world"), "TMPDIR": str(d)}
            r = subprocess.run([shutil.which("sh"), "leftovers.sh"], cwd=d, env=env, text=True,
                               capture_output=True, timeout=120)
            assert not list(d.glob("tmp.*")), "it leaves files behind"
            return r


class Leftovers(unittest.TestCase):
    def lines(self, w):
        r = w.run()
        self.assertEqual((r.returncode, r.stderr), (0, ""), r)
        return r.stdout.splitlines()

    def stops(self, w, why):
        r = w.run()
        self.assertNotEqual(r.returncode, 0, r)
        self.assertEqual(r.stdout, "")
        self.assertIn("STOP: ", r.stderr)
        self.assertIn(why, r.stderr)

    def test_valid_rights_are_not_listed(self):
        w = World()
        w.fleet("one"), w.agent("a"), w.agent("b", "stopped")
        self.assertEqual(self.lines(w), ["4 rights, 0 left behind"])

    def test_each_kind_left_behind_is_listed_and_nothing_else(self):
        w = World()
        f, s = w.fleet("one"), w.agent("a")
        old = w.fleet("old", "retired")
        left = [w.right("flotte:drone", f["room"]), w.right("flotte:agent", s["room"]),
                w.right("flotte:paneViewer", s["room"]), w.right("flotte:paneWriter", w.id())]
        # by hand, by another module, and a profile the module binds to nothing
        w.right("flotte:paneViewer", s["room"], "")
        w.right("flotte:drone", f["room"], "module:x")
        w.right("flotte:operator", f["room"])
        out = self.lines(w)
        self.assertEqual(out[0], "10 rights, 5 left behind")
        for a, where in zip(left, ["fleet one (running)", "agent a", "agent a", "UNKNOWN ROOM"]):
            line = f"{a['id']}  {a['profile']}  account {a['carrier']}  room {a['room']}  {where}"
            self.assertIn(line, out)
        # what a retired fleet names is no valid right
        named = old["parts"][0]["attributes"]["droneAssignment"]
        self.assertTrue(any(x.startswith(named) and x.endswith("fleet old (retired)") for x in out))

    def test_more_than_one_page_and_one_batch(self):
        w = World(page=70)
        w.fleet("one")
        for i in range(160):
            w.agent(f"a{i}")
        self.assertEqual(self.lines(w), ["321 rights, 0 left behind"])

    def test_it_stops_when_it_finds_no_valid_right(self):
        for t, name, why in [("flotte:Session", "holders", "sessions run"),
                             ("flotte:Agent", "accountAssignment", "agents have accounts"),
                             ("flotte:Fleet", "droneAssignment", "fleets have drones")]:
            with self.subTest(t):
                w = World()
                w.fleet("one"), w.agent("a"), w.fleet("old", "retired")
                for o in w.w["objects"].values():
                    p = o["parts"][0]
                    if p["type"] == t and p["attributes"].get("state") != "retired":
                        del p["attributes"][name]
                self.stops(w, why)

    def test_a_tenant_with_a_retired_fleet_alone(self):
        w = World()
        w.fleet("old", "retired")
        self.assertEqual(self.lines(w)[0], "1 rights, 1 left behind")

    def test_it_stops_when_it_cannot_read_or_tell(self):
        w = World()
        self.stops(w, "no session, agent or fleet")
        w.fleet("one")
        w.w["hidden"] = [w.agent("a")["id"]]
        self.stops(w, "cannot be read")
        w.w["hidden"] = []
        del w.w["rights"][0]["origin"]
        self.stops(w, "does not tell who made")

    def test_it_stops_without_jq(self):
        r = World().run(path="none")
        self.assertEqual((r.returncode, r.stderr), (1, "STOP: jq is not installed\n"))


if __name__ == "__main__":
    unittest.main()
