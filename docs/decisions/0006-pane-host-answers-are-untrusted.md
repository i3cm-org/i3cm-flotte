# 0006 — The web service treats every pane host answer as untrusted

- Status: accepted
- Date: 2026-12-04

## Context

Programs in the sessions share the pane host's uid and can replace the pane host or its socket. Whatever comes back over the socket may be crafted to stall or confuse the web service.

## Decision

1. One deadline per call (12 seconds) and a size limit per answer (64 KiB, 512 KiB for a screen capture).
2. Only well-formed records are accepted; malformed ones are dropped; at most 16 sessions and 32 profiles are taken.
3. Error texts are cut to 200 printable characters; screen content is filtered to SGR sequences.
4. A changing call with an unusable answer is recorded as an unknown outcome (`session.create_unknown`, `session.kill_unknown`, `input.failed`).

## Alternatives considered

- **Trust the pane host because it is ours:** a session program can take it over.

## Consequences

A hostile pane host can lie, but cannot crash, stall without bound, or inject markup through the web service. The audit log records answers, not effects.
