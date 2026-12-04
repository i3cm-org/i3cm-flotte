# SPDX-License-Identifier: Apache-2.0
"""Classify what a pane is waiting for, from its visible text.

The patterns follow the screens of the agent CLIs as observed by peeragent.
They are a hint for the human, never a trigger: fleetd sends no key on its own.
"""

from __future__ import annotations

import re

PATTERNS: list[tuple[str, re.Pattern]] = [
    ("trust_prompt", re.compile(
        r"Yes, I trust this folder|Quick safety check|Do you trust the contents of this directory"
        r"|Confirm folder trust|Do you trust this folder\?", re.I)),
    ("auth_prompt", re.compile(
        r"Select login method|Sign in with ChatGPT|Please use /login|Log in to continue", re.I)),
]

ANSI_RE = re.compile(r"\x1b\[[0-9;?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b[@-_]")


def strip_ansi(text: str) -> str:
    return ANSI_RE.sub("", text)


def classify(plain: str, dead: bool) -> str:
    if dead:
        return "exited"
    for state, pattern in PATTERNS:
        if pattern.search(plain):
            return state
    return "running"
