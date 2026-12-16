# SPDX-License-Identifier: Apache-2.0
"""i3cm-flotte-enroll: redeem an agent's code and leave its token in the agent's home.

    i3cm-flotte-enroll --agent <name> --account <account id> [--kernel URL] [--homes DIR]

Whoever runs the fleet enters the code that the agent's sponsor got from the
operation ``issueCode``. The code is read without echo at a terminal, or from
standard input otherwise (for example ``docker exec -i ... < file``); it is never
taken from the command line. The program redeems it at the kernel
(``POST /v1/invitations/redeem``, no token) and writes the token, and nothing
else, to ``~/.config/i3cm/token`` in the agent's home (directory 0700, file
0600, written under a temporary name and then renamed). It writes no
configuration file: the agent's program gets server, tenant and the path of the
token file from the pane host's environment.

The answer names the account the code belongs to. If it is not the account given
with ``--account``, nothing is written and the program ends with 5: the token is
dropped here, but stays valid at the kernel until the sponsor issues a new code
or switches the account off.

The kernel's address comes from ``--kernel`` or ``I3CM_FLOTTE_KERNEL`` (the pane
host's setting), the homes from ``--homes`` or ``I3CM_FLOTTE_HOMES`` (default
``/home/agents``). The agent's home must exist: the pane host makes it at the
agent's first start.

Exit codes: 0 enrolled; 2 wrong call (also a code given as an argument);
3 code refused (used, expired, revoked or unknown); 4 kernel not reachable or
not understood; 5 the code belongs to another account; 6 no home for the agent.

The file stands alone (standard library only), so it runs with ``python3 -I``.
"""

from __future__ import annotations

import argparse
import getpass
import json
import os
import re
import stat
import sys
import urllib.error
import urllib.request

AGENT_RE = re.compile(r"[a-z0-9][a-z0-9-]{0,39}")
ID_RE = re.compile(r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}")
SERVER_RE = re.compile(r"https?://[!-~]{1,200}")
TOKEN_RE = re.compile(r"[!-~]{1,4096}")
CODE_RE = re.compile(r"[!-~]{1,512}")
ERROR_RE = re.compile(r"[a-z0-9_.]{1,64}")
TIMEOUT = 10.0
MAX_ANSWER = 64 * 1024
DEFAULT_HOMES = "/home/agents"

OK, USAGE, REFUSED, UNREACHABLE, OTHER_ACCOUNT, NO_HOME = 0, 2, 3, 4, 5, 6


class _NoRedirect(urllib.request.HTTPRedirectHandler):
    """The code is never sent on to another address."""

    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


_OPENER = urllib.request.build_opener(_NoRedirect())


class _Parser(argparse.ArgumentParser):
    def error(self, message):
        self.print_usage(sys.stderr)
        print(f"{self.prog}: {message}; the code is read from standard input, never from the command line",
              file=sys.stderr)
        sys.exit(USAGE)


def _fail(code: int, message: str) -> int:
    print(f"i3cm-flotte-enroll: {message}", file=sys.stderr)
    return code


def read_code() -> str:
    if sys.stdin.isatty():
        return getpass.getpass("Code: ").strip()
    return sys.stdin.readline(1024).strip()


def redeem(kernel: str, code: str) -> tuple[int, object]:
    req = urllib.request.Request(kernel + "/v1/invitations/redeem",
                                 data=json.dumps({"secret": code}).encode("utf-8"), method="POST")
    req.add_header("Content-Type", "application/json")
    req.add_header("X-I3cm-Request", "1")
    try:
        with _OPENER.open(req, timeout=TIMEOUT) as r:
            return r.status, json.loads(r.read(MAX_ANSWER) or b"null")
    except urllib.error.HTTPError as e:
        try:
            return e.code, json.loads(e.read(MAX_ANSWER) or b"null")
        except ValueError:
            return e.code, None


def _private_dir(parent_fd: int, name: str) -> int:
    """Open (or make, mode 0700) a directory below ``parent_fd``, never through a link."""
    try:
        os.mkdir(name, 0o700, dir_fd=parent_fd)
    except FileExistsError:
        pass
    fd = os.open(name, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW, dir_fd=parent_fd)
    st = os.fstat(fd)
    if st.st_uid != os.geteuid() or st.st_mode & 0o077:
        os.close(fd)
        raise OSError(f"{name} is not a private directory of this user")
    return fd


def write_token(home: str, token: str) -> str:
    """Write the token to ``<home>/.config/i3cm/token`` (0600) and answer the path."""
    fds = [os.open(home, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)]
    try:
        fds.append(_private_dir(fds[-1], ".config"))
        fds.append(_private_dir(fds[-1], "i3cm"))
        d = fds[-1]
        tmp = f".token.{os.getpid()}"
        fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600, dir_fd=d)
        try:
            os.write(fd, token.encode("ascii"))
            os.fsync(fd)
        finally:
            os.close(fd)
        try:
            os.replace(tmp, "token", src_dir_fd=d, dst_dir_fd=d)
        except OSError:
            os.unlink(tmp, dir_fd=d)
            raise
        os.fsync(d)
    finally:
        for fd in reversed(fds):
            os.close(fd)
    return os.path.join(home, ".config", "i3cm", "token")


def main(argv: list[str] | None = None) -> int:
    p = _Parser(prog="i3cm-flotte-enroll",
                description="Redeem an agent's code; the token goes to ~/.config/i3cm/token in its home.")
    p.add_argument("--agent", required=True, help="the agent's name in its fleet")
    p.add_argument("--account", required=True, help="the id of the agent's account (Session.accountId)")
    p.add_argument("--kernel", default=os.environ.get("I3CM_FLOTTE_KERNEL", ""),
                   help="the kernel's address (default: I3CM_FLOTTE_KERNEL)")
    p.add_argument("--homes", default=os.environ.get("I3CM_FLOTTE_HOMES", DEFAULT_HOMES),
                   help=f"the directory of the agents' homes (default: I3CM_FLOTTE_HOMES or {DEFAULT_HOMES})")
    args = p.parse_args(argv)
    if not AGENT_RE.fullmatch(args.agent):
        return _fail(USAGE, "--agent: a name of a-z, 0-9 and -, at most 40 characters")
    if not ID_RE.fullmatch(args.account):
        return _fail(USAGE, "--account: the id of an account")
    kernel = args.kernel.rstrip("/")
    if not SERVER_RE.fullmatch(kernel):
        return _fail(USAGE, "no kernel address: give --kernel or set I3CM_FLOTTE_KERNEL")
    if not os.path.isabs(args.homes):
        return _fail(USAGE, "--homes must be an absolute path")
    home = os.path.join(args.homes, args.agent)
    try:
        if not stat.S_ISDIR(os.lstat(home).st_mode):
            raise FileNotFoundError(home)
    except OSError:
        return _fail(NO_HOME, f"no home for {args.agent}; start the agent's session once, stop it, then enroll")
    code = read_code()
    if not CODE_RE.fullmatch(code):
        return _fail(USAGE, "no code on standard input")
    try:
        status, answer = redeem(kernel, code)
    except (OSError, ValueError):
        return _fail(UNREACHABLE, "the kernel is not reachable")
    finally:
        code = ""
    if status != 200:
        error = answer.get("error_id") if isinstance(answer, dict) else None
        error = error if isinstance(error, str) and ERROR_RE.fullmatch(error) else "unknown"
        if 400 <= status < 500 and (error.startswith("invitation.") or error == "claim.invalid"):
            return _fail(REFUSED, f"the code was refused ({error}); ask the agent's sponsor for a new one")
        return _fail(UNREACHABLE, f"the kernel answered {status} ({error})")
    token = answer.get("token") if isinstance(answer, dict) else None
    account = answer.get("account") if isinstance(answer, dict) else None
    if not (isinstance(token, str) and TOKEN_RE.fullmatch(token) and isinstance(account, str)):
        return _fail(UNREACHABLE, "the kernel's answer was not understood")
    if account != args.account:
        token = ""
        return _fail(OTHER_ACCOUNT, "the code belongs to another account; nothing was written. Its token stays "
                                    "valid until the sponsor issues a new code or switches that account off")
    try:
        path = write_token(home, token)
    except OSError as exc:
        return _fail(UNREACHABLE, f"the token could not be written: {exc.strerror or exc}")
    finally:
        token = ""
    expires = answer.get("expires") if isinstance(answer.get("expires"), str) else "?"
    print(f"enrolled {args.agent}: token of account {args.account} in {path}, valid until {expires[:40]}")
    return OK


if __name__ == "__main__":
    sys.exit(main())
