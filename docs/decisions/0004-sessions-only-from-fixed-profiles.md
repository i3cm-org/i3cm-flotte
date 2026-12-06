# 0004 — Sessions start only from fixed profiles

- Status: accepted
- Date: 2026-12-04

## Context

An API that takes a command line turns every compromised client into a way to run arbitrary programs.

## Decision

1. A client chooses a profile name; the command comes from a table in the pane host (`shell`, `clock`, `demo-agent`).
2. No API takes a command line, an argument vector, a path or an environment.
3. The pane host checks the profile and enforces the session limit (8) itself.

## Alternatives considered

- **Free commands:** simple, but turns the web service into a remote shell.
- **Profiles configurable at run time:** postponed; the table is in the code for now.

## Consequences

A compromised web service can do what a signed-in user can, but cannot start a program outside the table. Real agent CLIs need new profiles in the code. The `shell` profile still gives a shell with the pane host's rights.
