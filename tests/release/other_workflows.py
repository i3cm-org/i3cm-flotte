# SPDX-License-Identifier: Apache-2.0
"""The other workflows of this repository passed for a commit: a release must not go out while one of
them is red, still runs or never ran. Asks GitHub through `gh` (GH_TOKEN with `actions: read`).

    python3 -I -B tests/release/other_workflows.py --repo OWNER/NAME --commit SHA --tag vX.Y.Z
        waits for runs that have not ended; exit status 0 only when every workflow passed
    python3 -I -B tests/release/other_workflows.py --repo OWNER/NAME --commit SHA --look
        only asks and prints; exit status 0 when GitHub answered
"""

import argparse
import json
import subprocess
import sys
import time

# `name:` of every workflow but `module`, whose jobs the release names itself
WORKFLOWS = ("ci", "compose", "drone", "test-image")
FIELDS = "workflowName,headBranch,status,conclusion,createdAt,url"
PAUSE = 30  # seconds between two questions
WAIT = 45 * 60  # for runs that have not ended
START = 3 * 60  # for runs GitHub does not name, or while it does not answer
PASSED = "passed"


def ask(repo: str, commit: str):
    """The runs a push started for the commit; None when GitHub gave no usable answer."""
    try:
        p = subprocess.run(["gh", "run", "list", "--repo", repo, "--commit", commit, "--event", "push",
                            "--limit", "100", "--json", FIELDS], capture_output=True, text=True, timeout=60)
        if p.returncode == 0:
            return json.loads(p.stdout)
        print(f"gh: exit status {p.returncode}: {p.stderr.strip()[:300]}", flush=True)
    except (OSError, ValueError, subprocess.TimeoutExpired) as exc:
        print(f"gh: {exc}", flush=True)
    return None


def judge(runs: list, tag: str) -> dict:
    """Per workflow `(state, url)`: `passed`, `missing`, or how the run stands. The newest run
    counts. Those of the tag itself do not: only some workflows have one, and it has just begun."""
    out = {}
    for name in WORKFLOWS:
        mine = [r for r in runs if r["workflowName"] == name and r["headBranch"] != tag]
        newest = [r for r in mine if r["createdAt"] == max(r["createdAt"] for r in mine)]
        out[name] = ("missing", "")
        for r in newest:
            if r["status"] != "completed":
                state = "not finished"
            else:
                state = PASSED if r["conclusion"] == "success" else f"ended with {r['conclusion'] or 'no result'}"
            if out[name][0] in ("missing", PASSED):
                out[name] = (state, r["url"])
    return out


def wait_for(question, tag: str, clock=time.monotonic, sleep=time.sleep) -> list:
    """Asks until every workflow has passed (no problem) or it is clear that the release must not go
    out; the problems, one text each."""
    began, shown = clock(), None
    while True:
        runs = question()
        passed = clock() - began
        if runs is None:
            if passed >= WAIT or (shown is None and passed >= START):
                return ["GitHub did not say how the other workflows stand"]
        else:
            states = judge(runs, tag)
            if states != shown:
                show(states)
                shown = states
            open_ = {n: s for n, s in states.items() if s[0] != PASSED}
            if not open_:
                return []
            red = [f"{n} {s} {u}" for n, (s, u) in open_.items() if s.startswith("ended")]
            if red:
                return red
            if passed >= START:
                gone = [f"{n} never ran for this commit: push it to a branch first" for n, (s, _) in open_.items() if s == "missing"]
                if gone:
                    return gone
            if passed >= WAIT:
                return [f"{n} {s} after {WAIT // 60} minutes {u}" for n, (s, u) in open_.items()]
        sleep(PAUSE)


def show(states: dict) -> None:
    for name, (state, url) in states.items():
        print(f"{name}: {state} {url}".rstrip(), flush=True)


def main(argv=None) -> int:
    p = argparse.ArgumentParser()
    p.add_argument("--repo", required=True)
    p.add_argument("--commit", required=True)
    how = p.add_mutually_exclusive_group(required=True)
    how.add_argument("--tag")
    how.add_argument("--look", action="store_true")
    args = p.parse_args(argv)
    if args.look:
        runs = ask(args.repo, args.commit)
        if runs is None:
            print("::error::GitHub did not say how the other workflows stand", flush=True)
            return 1
        show(judge(runs, ""))
        return 0
    problems = wait_for(lambda: ask(args.repo, args.commit), args.tag)
    for text in problems:
        print(f"::error::No release: {text}", flush=True)
    if problems:
        print("Once they have passed for this commit, run the failed jobs of this run again.", flush=True)
    return 1 if problems else 0


if __name__ == "__main__":
    sys.exit(main())
