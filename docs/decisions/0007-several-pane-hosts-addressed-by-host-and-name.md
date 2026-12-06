# 0007 — Several pane hosts, sessions addressed by host and name

- Status: accepted
- Date: 2026-12-04

## Context

Programs of different trust levels must not share a pane host, yet people want one view over all of them.

## Decision

1. One web service serves any number of pane hosts, each a name and a socket fixed at start (`--pane-host NAME=SOCKET`, `FLEET_PANE_HOSTS`). Names and sockets must be unique.
2. A session is addressed as `/api/hosts/{host}/sessions/{name}`; the same name on two pane hosts is two sessions.
3. Tickets and audit records carry the pane host's name, taken from the request path and the configuration, never from an answer.

## Alternatives considered

- **One web service per pane host:** one view per trust level, several sign-ins.
- **Pane hosts announcing their own name:** a hostile pane host could pose as another.

## Consequences

The HTTP API changed incompatibly from 0.2. Adding a pane host needs a restart of the web service. Mounting the wrong socket under a name makes records name the wrong pane host.
