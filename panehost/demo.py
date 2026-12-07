# SPDX-License-Identifier: Apache-2.0
"""A stand-in for an agent CLI: asks a trust question, then echoes input.

Used for test sessions, so the pane host can be tried without a real agent.
"""

from __future__ import annotations

import sys
import time


def main() -> int:
    print("demo-agent 0.1 — a stand-in for an agent CLI")
    print()
    print("Do you trust this folder? [y/N]", flush=True)
    answer = sys.stdin.readline().strip().lower()
    if answer not in ("y", "yes"):
        print("Not trusted. Exiting.")
        return 1
    print("Trusted. Type a line and press Enter; 'quit' ends.", flush=True)
    while True:
        print("> ", end="", flush=True)
        line = sys.stdin.readline()
        if not line or line.strip() == "quit":
            print("bye")
            return 0
        time.sleep(0.2)
        print(f"echo: {line.rstrip()}", flush=True)


if __name__ == "__main__":
    sys.exit(main())
