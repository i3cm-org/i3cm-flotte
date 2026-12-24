# SPDX-License-Identifier: Apache-2.0
"""i3cm-flotte-register: an agent registers its pane with the kernel.

The pane host runs this program under the agent's uid before the agent's program
starts, with the environment it gives the agent. It links the reference
``account`` of the agent's session (``flotte:Session.account``) to the agent's own
account, with the agent's own token. The kernel counts such a link only when the
agent account wrote it itself; the module's hook refuses every other write.

    i3cm-flotte-register --session <session id> --account <account id>

The ids are the kernel's ids, no secrets. The token comes from the file named by
``I3CM_TOKEN_FILE`` (``~/.config/i3cm/token``), the kernel's address from
``I3CM_SERVER``. The token is never printed, logged or passed on the command line.

The program prints one JSON line: ``{"registered": true}``, or
``{"registered": false, "reason": ...}`` with the reason ``no_token`` (no token
file), ``unreachable`` (no kernel address, or the kernel did not answer) or
``refused`` (the kernel refused). An existing registration counts as success.
While someone else holds the session (``lock.held``, ``order.retry``) it tries again, for
about two minutes.
Exit codes: 0 registered, 1 not registered, 2 wrong call.

The file stands alone (standard library only), so it runs with ``python3 -I``.
"""

from __future__ import annotations

import http.client
import json
import os
import re
import stat
import sys
import time
import urllib.error
import urllib.request

ID_RE = re.compile(r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}")
TOKEN_RE = re.compile(r"[!-~]{1,4096}")
TIMEOUT = 4.0           # per read; the pane host lets the agent's program wait 10 s for the whole
ORDER_TIMEOUT = 15.0    # the kernel answers ``order.retry`` only after about 10 s
# Pauses while someone else holds the session, 120 s in all: a run of the module's schedule that was
# cut off keeps its locks for a good 30 s.
PAUSES = (1, 2, 4, 8, 15, 30, 30, 30)
PASSING = ("lock.held", "order.retry")
MAX_ANSWER = 256 * 1024
REFERENCE = "flotte:Session.account"


class _NoRedirect(urllib.request.HTTPRedirectHandler):
    """A token is never sent on to another address."""

    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


_OPENER = urllib.request.build_opener(_NoRedirect())


def _out(registered: bool, reason: str | None = None) -> int:
    body = {"registered": registered}
    if reason:
        body["reason"] = reason
    print(json.dumps(body), flush=True)
    return 0 if registered else 1


def read_token(path: str) -> str | None:
    """The token from a regular file of at most 4 KiB, or None."""
    if not path or not os.path.isabs(path):
        return None
    try:
        fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    except OSError:
        return None
    try:
        if not stat.S_ISREG(os.fstat(fd).st_mode):
            return None
        raw = os.read(fd, 4097)
    finally:
        os.close(fd)
    try:
        token = raw.decode("ascii").strip()
    except UnicodeDecodeError:
        return None
    return token if TOKEN_RE.fullmatch(token) else None


def _call(server: str, token: str, method: str, path: str, body, timeout: float = TIMEOUT) -> tuple[int, object]:
    req = urllib.request.Request(server + path, data=json.dumps(body).encode("utf-8"), method=method)
    req.add_header("Content-Type", "application/json")
    req.add_header("Authorization", "Bearer " + token)
    try:
        with _OPENER.open(req, timeout=timeout) as r:
            return r.status, json.loads(r.read(MAX_ANSWER) or b"null")
    except urllib.error.HTTPError as e:
        try:
            return e.code, json.loads(e.read(MAX_ANSWER) or b"null")
        except ValueError:
            return e.code, None


def registered_already(server: str, token: str, session: str, account: str) -> bool | None:
    """Whether the session's ``account`` is linked to this account; None if it cannot be read."""
    status, v = _call(server, token, "POST", "/v1/objects/batch", {"ids": [session], "references": True})
    if status != 200 or not isinstance(v, dict):
        return None
    for o in v.get("objects") or []:
        if isinstance(o, dict) and o.get("id") == session:
            refs = (o.get("references") or {}).get("account") or []
            return account in refs
    return None


def _passing(status: int, answer) -> bool:
    """Whether the kernel refused only because someone else holds the session this moment."""
    if status != 409 or not isinstance(answer, dict):
        return False
    inner = answer.get("error")
    return (inner if isinstance(inner, dict) else answer).get("error_id") in PASSING


def register(server: str, token: str, session: str, account: str) -> tuple[bool, str | None]:
    for pause in (*PAUSES, None):
        try:
            if registered_already(server, token, session, account):
                return True, None
            status, answer = _call(server, token, "POST", "/v1/orders",
                                   {"ops": [{"op": "link", "reference": REFERENCE, "from": session, "to": account}]},
                                   ORDER_TIMEOUT)
        except (OSError, ValueError, http.client.HTTPException):
            return False, "unreachable"
        if 200 <= status < 300:
            return True, None
        if pause is None or not _passing(status, answer):
            break
        time.sleep(pause)
    return False, "refused"


def _arg(argv: list[str], name: str) -> str | None:
    if argv.count(name) != 1:
        return None
    i = argv.index(name)
    return argv[i + 1] if i + 1 < len(argv) else None


def main(argv: list[str] | None = None) -> int:
    argv = list(sys.argv[1:] if argv is None else argv)
    session, account = _arg(argv, "--session"), _arg(argv, "--account")
    if len(argv) != 4 or not (session and ID_RE.fullmatch(session)) or not (account and ID_RE.fullmatch(account)):
        print("usage: i3cm-flotte-register --session <id> --account <id>", file=sys.stderr)
        return 2
    token = read_token(os.environ.get("I3CM_TOKEN_FILE", ""))
    if token is None:
        return _out(False, "no_token")
    server = os.environ.get("I3CM_SERVER", "").rstrip("/")
    if not re.fullmatch(r"https?://[!-~]{1,200}", server):
        return _out(False, "unreachable")
    ok, reason = register(server, token, session, account)
    return _out(ok, reason)


if __name__ == "__main__":
    sys.exit(main())
