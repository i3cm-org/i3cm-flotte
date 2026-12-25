# SPDX-License-Identifier: Apache-2.0
"""When the release waits, and when it does not go out (other_workflows.py), without GitHub.

    python3 -I -B tests/release/test_other_workflows.py
"""

import contextlib
import io
import pathlib
import re
import sys
import unittest
from unittest import mock

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import other_workflows as o  # noqa: E402

TAG = "v1.2.3"


def run(name, conclusion="success", status="completed", branch="main", at="2026-01-01T10:00:00Z"):
    return {"workflowName": name, "headBranch": branch, "status": status,
            "conclusion": conclusion if status == "completed" else "", "createdAt": at, "url": f"https://x/{name}"}


def runs(**changed):
    """One run per workflow, all passed but for the changed ones (a dict, a list or None)."""
    out = [run("module", status="in_progress", branch=TAG)]
    for name in o.WORKFLOWS:
        r = changed.get(name.replace("-", "_"), {})
        out += [run(name, **c) for c in ([] if r is None else r if isinstance(r, list) else [r])]
    return out


class Waiting(unittest.TestCase):
    def waited(self, *answers):
        """The problems and the seconds waited, when GitHub gives these answers, the last one for good."""
        now = [0]
        left = list(answers)
        with contextlib.redirect_stdout(io.StringIO()):
            found = o.wait_for(lambda: left.pop(0) if len(left) > 1 else left[0], TAG,
                               clock=lambda: now[0], sleep=lambda s: now.__setitem__(0, now[0] + s))
        return found, now[0]

    def test_all_passed(self):
        self.assertEqual(self.waited(runs()), ([], 0))

    def test_a_red_one_stops_the_release_at_once(self):
        for conclusion in ("failure", "cancelled", "timed_out", "skipped", "neutral", "action_required", ""):
            for name in o.WORKFLOWS:
                with self.subTest(workflow=name, conclusion=conclusion):
                    found, t = self.waited(runs(**{name.replace("-", "_"): {"conclusion": conclusion}}))
                    self.assertEqual((len(found), t), (1, 0))
                    self.assertIn(f"{name} ended with {conclusion or 'no result'} https://x/{name}", found[0])

    def test_a_run_that_has_not_ended_is_waited_for(self):
        for status in ("queued", "in_progress", "waiting", "requested", "pending"):
            with self.subTest(status=status):
                busy = runs(drone={"status": status})
                self.assertEqual(self.waited(busy, busy, runs()), ([], 2 * o.PAUSE))
                self.assertEqual(self.waited(busy, runs(drone={"conclusion": "failure"}))[0],
                                 ["drone ended with failure https://x/drone"])

    def test_one_that_never_ends_is_named(self):
        found, t = self.waited(runs(compose={"status": "in_progress"}))
        self.assertEqual(found, ["compose not finished after 45 minutes https://x/compose"])
        self.assertEqual(t, o.WAIT)

    def test_one_that_never_ran_is_named(self):
        found, t = self.waited(runs(test_image=None))
        self.assertEqual(found, ["test-image never ran for this commit: push it to a branch first"])
        self.assertEqual(t, o.START)
        self.assertEqual(len(self.waited([])[0]), len(o.WORKFLOWS))
        self.assertEqual(self.waited([], runs()), ([], o.PAUSE))

    def test_the_run_of_the_tag_does_not_count(self):
        of_tag = {"branch": TAG, "at": "2026-01-01T12:00:00Z"}
        self.assertEqual(self.waited(runs(ci=[{}, {**of_tag, "status": "in_progress"}])), ([], 0))
        self.assertEqual(len(self.waited(runs(ci=[of_tag]))[0]), 1, "nor does it replace the branch's")

    def test_the_newest_run_counts(self):
        late = {"at": "2026-01-01T11:00:00Z"}
        red = {"conclusion": "failure"}
        for order in (1, -1):
            self.assertEqual(self.waited(runs(ci=[red, late][::order])), ([], 0))
            self.assertEqual(len(self.waited(runs(ci=[{}, {**late, **red}][::order]))[0]), 1)
            self.assertEqual(len(self.waited(runs(ci=[{}, red][::order]))[0]), 1, "of the same second: both")

    def test_no_answer_is_no_success(self):
        found, t = self.waited(None)
        self.assertEqual((found, t), (["GitHub did not say how the other workflows stand"], o.START))
        self.assertEqual(self.waited(None, runs()), ([], o.PAUSE))
        found, t = self.waited(runs(ci={"status": "queued"}), None)
        self.assertEqual((len(found), t), (1, o.WAIT))


class Command(unittest.TestCase):
    def call(self, answer, *how):
        out = io.StringIO()
        with mock.patch.object(o, "ask", return_value=answer), contextlib.redirect_stdout(out):
            code = o.main(["--repo", "a/b", "--commit", "c", *how])
        return code, out.getvalue()

    def test_the_exit_status_and_the_message(self):
        self.assertEqual(self.call(runs(), "--tag", TAG)[0], 0)
        code, out = self.call(runs(drone={"conclusion": "failure"}), "--tag", TAG)
        self.assertEqual(code, 1)
        self.assertIn("::error::No release: drone ended with failure https://x/drone", out)

    def test_a_look_only_tells(self):
        code, out = self.call(runs(drone={"status": "queued"}, ci=None), "--look")
        self.assertEqual(code, 0)
        self.assertIn("drone: not finished", out)
        self.assertIn("ci: missing", out)
        self.assertEqual(self.call(None, "--look")[0], 1)

    def test_gh_that_fails_is_no_answer(self):
        for effect in (FileNotFoundError("gh"), [mock.Mock(returncode=1, stdout="[]", stderr="HTTP 403")],
                       [mock.Mock(returncode=0, stdout="", stderr="")]):
            with mock.patch.object(o.subprocess, "run", side_effect=effect), contextlib.redirect_stdout(io.StringIO()):
                self.assertIsNone(o.ask("a/b", "c"))


class Workflows(unittest.TestCase):
    def test_every_other_workflow_is_asked_for(self):
        names = {re.search(r"(?m)^name: (\S+)$", f.read_text(encoding="utf-8")).group(1)
                 for f in (HERE.parents[1] / ".github" / "workflows").glob("*.y*ml")}
        self.assertEqual(names - {"module"}, set(o.WORKFLOWS))

    def test_the_release_needs_the_answer(self):
        text = (HERE.parents[1] / ".github" / "workflows" / "module.yml").read_text(encoding="utf-8")
        release = text[text.index("\n  release:\n"):]
        self.assertRegex(release, r"(?m)^    needs: \[.*\bothers\b.*\]$")
        self.assertNotIn("always()", release)


if __name__ == "__main__":
    unittest.main()
