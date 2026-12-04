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


SGR_RE = re.compile(r"\x1b\[[0-9;:]*m")
OTHER_CONTROL_RE = re.compile(r"[\x00-\x08\x0b-\x1f\x7f-\x9f]")


def strip_ansi(text: str) -> str:
    return ANSI_RE.sub("", text)


def sanitize_screen(text: str) -> str:
    """Keep colours and attributes (SGR), drop every other escape sequence
    (OSC 8 links, OSC 52 clipboard, titles, device queries) and control
    characters except newline and tab, before the browser sees the text."""
    out = []
    pos = 0
    for m in SGR_RE.finditer(text):
        out.append(OTHER_CONTROL_RE.sub("", ANSI_RE.sub("", text[pos:m.start()])))
        out.append(m.group(0))
        pos = m.end()
    out.append(OTHER_CONTROL_RE.sub("", ANSI_RE.sub("", text[pos:])))
    return "".join(out)


TAIL_LINES = 3


def classify(plain: str, dead: bool) -> str:
    """Look only at the last few non-empty lines: a question that was
    answered further up the screen no longer counts."""
    if dead:
        return "exited"
    tail = "\n".join([ln for ln in plain.split("\n") if ln.strip()][-TAIL_LINES:])
    for state, pattern in PATTERNS:
        if pattern.search(tail):
            return state
    return "running"
