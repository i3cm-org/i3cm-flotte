# SPDX-License-Identifier: Apache-2.0
"""Command line of the pane host: i3cm-flotte-panehost --socket PATH --homes DIR [...]."""

from __future__ import annotations

import argparse
import os
import shutil
import signal
import sys

from . import __version__
from .panehost import DEFAULT_MAX_AGENTS, MAX_AGENTS_LIMIT, PaneHost, Stop, load_profiles, serve

# A Unix socket path has at most 107 bytes. The longest agent socket is
# <homes>/<40 characters>/.i3cm-flotte/tmux.sock.
MAX_SOCKET_PATH = 107
AGENT_SOCKET_SUFFIX = len("/" + "a" * 40 + "/.i3cm-flotte/tmux.sock")

DEFAULT_PROFILES = os.path.join(os.path.dirname(os.path.abspath(__file__)), "profiles.json")


def _max_agents(value: str) -> int:
    try:
        n = int(value)
    except ValueError:
        raise argparse.ArgumentTypeError("an integer") from None
    if not 1 <= n <= MAX_AGENTS_LIMIT:
        raise argparse.ArgumentTypeError(f"from 1 to {MAX_AGENTS_LIMIT}")
    return n


def _mode(value: str) -> int:
    try:
        mode = int(value, 8)
    except ValueError:
        raise argparse.ArgumentTypeError("an octal file mode") from None
    if mode & 0o007 or mode & ~0o660:
        raise argparse.ArgumentTypeError("at most 0660; never open to others")
    return mode


def main(argv: list[str] | None = None) -> int:
    p = argparse.ArgumentParser(prog="i3cm-flotte-panehost",
                                description="Pane host: one tmux server per agent, sessions from fixed profiles.")
    p.add_argument("--socket", required=True, help="path of the Unix socket to listen on")
    p.add_argument("--homes", required=True, help="directory that holds one home per agent")
    p.add_argument("--max-agents", type=_max_agents, default=DEFAULT_MAX_AGENTS,
                   help=f"number of agent slots, 1 to {MAX_AGENTS_LIMIT} (default {DEFAULT_MAX_AGENTS})")
    p.add_argument("--profiles", default=DEFAULT_PROFILES, help="JSON file with the fixed start profiles")
    p.add_argument("--tmux", default=None, help="absolute path of tmux (default: found on PATH at start)")
    p.add_argument("--socket-mode", type=_mode, default=0o660, help="file mode of the socket (default 0660)")
    p.add_argument("--kernel", default=os.environ.get("I3CM_FLOTTE_KERNEL", ""),
                   help="the kernel's address, for the agents' registration (default: I3CM_FLOTTE_KERNEL)")
    p.add_argument("--tenant", default=os.environ.get("I3CM_FLOTTE_TENANT", ""),
                   help="the tenant, given to the agents' programs (default: I3CM_FLOTTE_TENANT)")
    p.add_argument("--version", action="version", version=__version__)
    args = p.parse_args(argv)

    tmux = args.tmux or shutil.which("tmux")
    if not tmux or not os.path.isabs(tmux):
        p.error("tmux not found; give --tmux with an absolute path")
    for name in [k for k in os.environ if k.startswith("TMUX")]:
        del os.environ[name]
    if not os.path.isabs(args.socket) or not os.path.isabs(args.homes):
        p.error("--socket and --homes must be absolute paths")
    if len(os.fsencode(args.socket)) > MAX_SOCKET_PATH:
        p.error(f"--socket: path longer than {MAX_SOCKET_PATH} bytes")
    if len(os.fsencode(args.homes.rstrip("/"))) + AGENT_SOCKET_SUFFIX > MAX_SOCKET_PATH:
        p.error(f"--homes: path longer than {MAX_SOCKET_PATH - AGENT_SOCKET_SUFFIX} bytes; agent sockets would not fit")
    if not os.path.isdir(args.homes):
        p.error("--homes must be an existing directory")
    try:
        profiles = load_profiles(args.profiles)
    except (OSError, ValueError) as exc:
        p.error(f"profiles: {exc}")
    stop = Stop()
    signal.signal(signal.SIGTERM, stop)
    if signal.getsignal(signal.SIGINT) is not signal.SIG_IGN:  # a shell ignores it for a program in the background
        signal.signal(signal.SIGINT, stop)
    try:
        host = PaneHost(args.homes.rstrip("/") or "/", profiles, tmux, max_agents=args.max_agents,
                        kernel=args.kernel, tenant=args.tenant)
    except (OSError, ValueError) as exc:
        p.error(f"settings: {exc}")
    print(f"i3cm-flotte-panehost {__version__} on {args.socket}, at most {args.max_agents} agents", flush=True)
    serve(args.socket, host, mode=args.socket_mode, stop=stop)
    return 0


if __name__ == "__main__":
    sys.exit(main())
