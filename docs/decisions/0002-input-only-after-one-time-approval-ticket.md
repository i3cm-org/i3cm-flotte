# 0002 — Input reaches a pane only after a one-time approval ticket

- Status: accepted
- Superseded when the module is built: see [0012](0012-pane-access-only-through-the-kernel.md). Valid for 0.3.
- Date: 2026-12-04

## Context

A pane running an agent CLI is a command channel: whoever sends keys can answer trust questions and approve tool calls. A single forged, replayed or redirected request must not be able to write.

## Decision

1. Input takes two requests: `prepare` validates it and returns a random ticket; `confirm` presents the ticket with the same input.
2. A ticket is valid once, for 120 seconds, for the browser session that asked, for one pane host, tmux server process, session id, session creation time and pane id, and for one hash of the input.
3. Text is sent literally, control input only as named keys from a fixed list, to the pane id rather than the name.
4. fleetd never sends a key on its own; detected prompts only change a badge.

## Alternatives considered

- **Typing into the terminal view:** every keystroke would write, without preview or record.
- **A single request with a confirmation flag:** one forged request would be enough.
- **Answering detected prompts automatically:** a program could print a matching prompt and get it answered.

## Consequences

What is sent equals what was shown, to the pane that was shown, or nothing. The ticket is not proof of a human: whoever holds the session cookie can perform both steps. Tickets live in memory and are void after a restart.
