# SPDX-License-Identifier: Apache-2.0
"""i3cm-flotte-enroll: redeem an agent's code and leave its token in the agent's home.

    i3cm-flotte-enroll --agent <name> --account <account id> [--kernel URL] [--homes DIR]

Whoever runs the fleet enters the code that the agent's sponsor got from the
operation ``issueCode``. The code is read without echo at a terminal (``docker
exec -it -u <agent-uid> ...``), or from standard input otherwise (for example
``docker exec -i -u <agent-uid> ... < file``); it is never taken from the command
line. Run it under the uid that owns the agent's home: the token file must
belong to the agent.

Before the code is used, the program checks everything it needs to write the
token: the home exists and belongs to this uid, ``~/.config/i3cm`` exists or can
be made as a private directory of this uid, ``token`` there is missing or a
regular file (not a directory, a link or a device), there is free space, and a
probe file can be written there and removed again. Temporary files a killed
earlier run left there (``.token.*``) are removed first. Only then does it redeem the code at the
kernel (``POST /v1/invitations/redeem``, no token) and write the token, and
nothing else, to ``~/.config/i3cm/token`` (directory 0700, file 0600, written
under a random temporary name and then renamed). From the request to the
rename, interrupts (Ctrl-C, SIGTERM, SIGHUP, SIGQUIT) are ignored, so that a used
code does not end without its token. It writes no configuration
file: the agent's program gets server, tenant and the path of the token file from
the pane host's environment.

The answer names the account the code belongs to. If it is not the account given
with ``--account``, nothing is written and the program ends with 5: the token is
dropped here. The kernel decides whether a new code ends the current token; until
then treat both as valid and stop the agent first.

The kernel's address comes from ``--kernel`` or ``I3CM_FLOTTE_KERNEL`` (the same
variable the pane host reads, so set it once for the container), the homes from
``--homes`` or ``I3CM_FLOTTE_HOMES`` (default ``/home/agents``). The agent's home
must exist: the pane host makes it at the agent's first start.

Exit codes: 0 enrolled; 2 wrong call (also a code given as an argument);
3 code refused (used, expired, revoked or unknown); 4 kernel not reachable or not
understood (the code may or may not be used); 5 the code belongs to another
account; 6 no home for the agent; 7 the token file cannot be written (checked
before the code is used; the code is still good); 8 the code was used but the
token could not be written (the token is lost; ask the sponsor for a new code).

The file stands alone (standard library only), so it runs with ``python3 -I``.
"""

from __future__ import annotations

import argparse
import getpass
import http.client
import json
import os
import re
import secrets
import signal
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
MIN_FREE = 64 * 1024    # bytes free on the home's file system before a code is used
PROBE = b"x" * 4096     # as large as the largest token
LEFTOVER_RE = re.compile(r"\.token\.[0-9a-f]{16}")   # names _write_new gives
INTERRUPTS = tuple(getattr(signal, n) for n in ("SIGINT", "SIGTERM", "SIGHUP", "SIGQUIT") if hasattr(signal, n))

OK, USAGE, REFUSED, UNREACHABLE, OTHER_ACCOUNT, NO_HOME, NOT_WRITABLE, TOKEN_LOST = 0, 2, 3, 4, 5, 6, 7, 8


class _NoRedirect(urllib.request.HTTPRedirectHandler):
    """The code is never sent on to another address."""

    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


_OPENER = urllib.request.build_opener(_NoRedirect())


class _Parser(argparse.ArgumentParser):
    def error(self, message):
        # never echo an unexpected argument: it may be the code
        if message.startswith("unrecognized arguments"):
            message = "unexpected arguments"
        self.print_usage(sys.stderr)
        print(f"{self.prog}: {message}; the code is read from standard input, never from the command line",
              file=sys.stderr)
        sys.exit(USAGE)


class NotWritable(Exception):
    """The token file cannot be written; raised before the code is used."""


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


def _own(fd: int, what: str, private: bool) -> None:
    st = os.fstat(fd)
    if st.st_uid != os.geteuid():
        raise NotWritable(f"{what} belongs to uid {st.st_uid}, not to this uid {os.geteuid()}; "
                          "run the tool as the agent's uid (docker exec -u <agent-uid>)")
    if private and st.st_mode & 0o077:
        raise NotWritable(f"{what} is open to others (mode {stat.S_IMODE(st.st_mode):04o}); expected 0700")


def _private_dir(parent_fd: int, name: str, what: str) -> int:
    """Open (or make, mode 0700) a directory below ``parent_fd``, never through a link."""
    try:
        os.mkdir(name, 0o700, dir_fd=parent_fd)
    except FileExistsError:
        pass
    except OSError as exc:
        raise NotWritable(f"cannot make {what}: {exc.strerror or exc}") from None
    try:
        fd = os.open(name, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW, dir_fd=parent_fd)
    except OSError as exc:
        raise NotWritable(f"cannot open {what}: {exc.strerror or exc}") from None
    try:
        _own(fd, what, private=True)
    except NotWritable:
        os.close(fd)
        raise
    return fd


def _write_new(d: int, data: bytes) -> str:
    """Write ``data`` to a new file with a random name in directory ``d`` (0600); answer the name."""
    name = f".token.{secrets.token_hex(8)}"
    fd = os.open(name, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW, 0o600, dir_fd=d)
    try:
        try:
            view = memoryview(data)
            while view:
                view = view[os.write(fd, view):]
            os.fsync(fd)
        finally:
            os.close(fd)
    except OSError:
        os.unlink(name, dir_fd=d)
        raise
    return name


def _clear_leftovers(d: int) -> None:
    """Remove temporary token files an interrupted earlier run left (regular files of this uid)."""
    for name in os.listdir(d):
        if not LEFTOVER_RE.fullmatch(name):
            continue
        try:
            st = os.lstat(name, dir_fd=d)
            if stat.S_ISREG(st.st_mode) and st.st_uid == os.geteuid():
                os.unlink(name, dir_fd=d)
        except OSError as exc:
            raise NotWritable(f"cannot remove the leftover file {name}: {exc.strerror or exc}") from None


def _check_token_entry(d: int) -> None:
    """``token`` must be missing or a regular file; anything else would only fail after the code is used."""
    try:
        st = os.lstat("token", dir_fd=d)
    except FileNotFoundError:
        return
    except OSError as exc:
        raise NotWritable(f"cannot check ~/.config/i3cm/token: {exc.strerror or exc}") from None
    if not stat.S_ISREG(st.st_mode):
        kind = ("a directory" if stat.S_ISDIR(st.st_mode) else
                "a symbolic link" if stat.S_ISLNK(st.st_mode) else "not a regular file")
        raise NotWritable(f"~/.config/i3cm/token is {kind}; remove it")


class Target:
    """The checked directory ``<home>/.config/i3cm``, held open from the check to the write."""

    def __init__(self, home: str):
        self.path = os.path.join(home, ".config", "i3cm", "token")
        self.fds: list[int] = []
        try:
            try:
                self.fds.append(os.open(home, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW))
            except OSError as exc:
                raise NotWritable(f"cannot open the home {home}: {exc.strerror or exc}") from None
            _own(self.fds[-1], f"the home {home}", private=False)
            self.fds.append(_private_dir(self.fds[-1], ".config", "~/.config"))
            self.fds.append(_private_dir(self.fds[-1], "i3cm", "~/.config/i3cm"))
            d = self.fds[-1]
            try:
                _clear_leftovers(d)
            except OSError as exc:
                raise NotWritable(f"cannot read ~/.config/i3cm: {exc.strerror or exc}") from None
            _check_token_entry(d)
            try:
                vfs = os.fstatvfs(d)
            except OSError as exc:
                raise NotWritable(f"cannot check the free space: {exc.strerror or exc}") from None
            if vfs.f_bavail * vfs.f_frsize < MIN_FREE:
                raise NotWritable("no free space on the home's file system")
            try:
                os.unlink(_write_new(d, PROBE), dir_fd=d)
            except OSError as exc:
                raise NotWritable(f"a probe file cannot be written in ~/.config/i3cm: {exc.strerror or exc}") from None
        except BaseException:
            self.close()
            raise

    def write(self, token: str) -> str:
        """Write the token atomically: random temporary name, 0600, fsync, rename, fsync.

        Once renamed, the token is in place: a failing fsync of the directory is only warned
        about, it does not make the token lost."""
        d = self.fds[-1]
        tmp = _write_new(d, token.encode("ascii"))
        try:
            os.replace(tmp, "token", src_dir_fd=d, dst_dir_fd=d)
        except OSError:
            os.unlink(tmp, dir_fd=d)
            raise
        try:
            os.fsync(d)
        except OSError as exc:
            print(f"i3cm-flotte-enroll: warning: the token is written, but ~/.config/i3cm could not be "
                  f"synced ({exc.strerror or exc}); it may be lost if the machine stops now",
                  file=sys.stderr)
        return self.path

    def close(self) -> None:
        for fd in reversed(self.fds):
            os.close(fd)
        self.fds = []


def main(argv: list[str] | None = None) -> int:
    p = _Parser(prog="i3cm-flotte-enroll", allow_abbrev=False,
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
    # every condition for writing the token is checked before the code is read or used
    try:
        target = Target(home)
    except NotWritable as exc:
        return _fail(NOT_WRITABLE, f"{exc}. The code was not used.")
    try:
        code = read_code()
        if not CODE_RE.fullmatch(code):
            return _fail(USAGE, "no code on standard input")
        # from here until the token is renamed into place, an interrupt would lose a used code
        previous = {sig: signal.signal(sig, signal.SIG_IGN) for sig in INTERRUPTS}
        try:
            return _redeem_and_write(args, kernel, code, target)
        finally:
            code = ""
            for sig, handler in previous.items():
                signal.signal(sig, handler)
    finally:
        target.close()


def _redeem_and_write(args: argparse.Namespace, kernel: str, code: str, target: Target) -> int:
    """Redeem the code and write the token; runs with interrupts ignored."""
    try:
        status, answer = redeem(kernel, code)
    except (OSError, ValueError, http.client.HTTPException):
        return _fail(UNREACHABLE, "the kernel is not reachable or its answer is broken; the code may "
                                  "or may not be used. Try again; if it is refused, ask the sponsor "
                                  "for a new code")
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
        return _fail(OTHER_ACCOUNT, "the code belongs to another account; nothing was written. The kernel "
                                    "decides whether a new code ends that account's current token; until "
                                    "then treat it as valid")
    try:
        path = target.write(token)
    except OSError as exc:
        return _fail(TOKEN_LOST, f"the code is used, but the token could not be written "
                                 f"({exc.strerror or exc}); it is lost here. Stop the agent and ask the "
                                 "sponsor for a new code. The kernel decides whether a new code ends the "
                                 "current token; until then treat both as valid")
    finally:
        token = ""
    expires = answer.get("expires")
    expires = expires if isinstance(expires, str) else "?"
    print(f"enrolled {args.agent}: token of account {args.account} in {path}, valid until {expires[:40]}")
    return OK


if __name__ == "__main__":
    sys.exit(main())
