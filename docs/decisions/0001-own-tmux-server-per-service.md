# 0001 — fleetd runs its own tmux server

- Status: accepted
- Date: 2026-12-04

## Context

Agents often run in the default tmux server of an account, next to sessions that fleetd must not touch. A tmux socket is full control over every session of its server, and the account's tmux configuration can change how commands behave.

## Decision

1. Every tmux call passes `-S` with an absolute socket path owned by fleetd and `-f` with fleetd's own configuration (`fleet/tmux.conf`).
2. `TMUX*` variables are removed from the environment of every tmux call.
3. Only sessions whose names fully match `[a-z0-9][a-z0-9-]{0,39}` are listed or addressed, with exact-match targets.
4. The directory of the tmux socket is created with mode 0700.

## Alternatives considered

- **Use the account's default tmux server:** fleetd would see and could write to sessions it did not start, including those of other agents.
- **Attach to a server given by the operator:** the same risk, moved into configuration.

## Consequences

fleetd never lists, reads or writes foreign sessions and never loads the account's tmux configuration. Agents already running elsewhere cannot be watched by fleetd; they have to be started through it.
