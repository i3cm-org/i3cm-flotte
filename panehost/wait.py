# SPDX-License-Identifier: Apache-2.0
"""i3cm-flotte-wait: wait until the agent is woken.

    i3cm-flotte-wait [--timeout SECONDS]

Runs under the agent's uid. If ``~/.i3cm-flotte/wake`` exists, it removes the
file and ends with 0. Otherwise it looks again once a second; after the
timeout (default 5400 seconds) it ends with 2. The pane host creates the wake
file when the agent is woken; a wake that came before the wait started is not
lost, as the file stays until it is taken here.

Exit codes: 0 woken; 1 wrong call, or the wake file cannot be removed; 2 timed
out.

The file stands alone (standard library only), so it runs with ``python3 -I``.
"""

from __future__ import annotations

import argparse
import os
import sys
import time

STATE_DIR = ".i3cm-flotte"
WAKE_FILE = "wake"
DEFAULT_TIMEOUT = 5400
WOKEN, FAILED, TIMED_OUT = 0, 1, 2


class _Parser(argparse.ArgumentParser):
    def error(self, message):
        self.print_usage(sys.stderr)
        print(f"{self.prog}: {message}", file=sys.stderr)
        sys.exit(FAILED)


def _seconds(value: str) -> int:
    try:
        n = int(value)
    except ValueError:
        raise argparse.ArgumentTypeError("a whole number of seconds") from None
    if n < 0:
        raise argparse.ArgumentTypeError("not negative")
    return n


def take_wake(path: str) -> bool:
    """Remove the wake file; whether it was there."""
    try:
        os.unlink(path)
    except FileNotFoundError:
        return False
    return True


def main(argv: list[str] | None = None) -> int:
    p = _Parser(prog="i3cm-flotte-wait", allow_abbrev=False,
                description="Wait until the agent is woken (~/.i3cm-flotte/wake appears).")
    p.add_argument("--timeout", type=_seconds, default=DEFAULT_TIMEOUT,
                   help=f"seconds to wait at most (default {DEFAULT_TIMEOUT})")
    args = p.parse_args(argv)
    path = os.path.join(os.path.expanduser("~"), STATE_DIR, WAKE_FILE)
    end = time.monotonic() + args.timeout
    while True:
        try:
            if take_wake(path):
                return WOKEN
        except OSError as exc:
            print(f"i3cm-flotte-wait: the wake file cannot be removed: {exc.strerror or exc}", file=sys.stderr)
            return FAILED
        if time.monotonic() >= end:
            return TIMED_OUT
        time.sleep(min(1.0, max(0.0, end - time.monotonic())))


if __name__ == "__main__":
    try:
        sys.exit(main())
    except KeyboardInterrupt:
        sys.exit(130)
