# 0010 — The intent is audited before input is sent

- Status: accepted
- Superseded when the module is built: see [0012](0012-pane-access-only-through-the-kernel.md). Valid for 0.3.
- Date: 2026-12-04

## Context

An input to an agent can have effects that cannot be undone. A record written only afterwards is missing exactly when something went wrong.

## Decision

1. Every accepted ticket is written as `input.attempt` before anything is sent; if that write fails, nothing is sent (503 `audit.unavailable`).
2. The outcome follows as `input.sent` or `input.failed`; an attempt without an outcome means unknown.
3. Records hold the exact text, or for input marked secret only its length and SHA-256, plus hashes of the screen before and after; never the screen content.
4. The log is an append-only JSON-lines file written by the web service; each pane host keeps its own trace of changing calls without bodies.

## Alternatives considered

- **Log after sending:** a crash or an unwritable log leaves no trace of an input that happened.
- **Log screen content:** the log would collect whatever agents print, including secrets.

## Consequences

No input without a record of its intent. The log records intent and answers, not effects; it is append-only by convention, not signed, and not rotated.
