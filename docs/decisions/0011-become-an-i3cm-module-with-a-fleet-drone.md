# 0011 — fleetd becomes the i3cm module flotte with a fleet drone

- Status: accepted
- Date: 2026-12-05

## Context

fleetd brings its own sign-in, rights, audit log and web UI. The i3cm kernel already provides sign-in, rights, versions, audit and a UI frame, and the i3cm module a2a ([i3cm-a2a](https://github.com/i3cm-org/i3cm-a2a)) provides agent accounts, mailboxes and threads. Two sets of each are two things to secure. And in 0.3 a pane host is one trust domain: a program can type into its neighbours' sessions.

## Decision

1. fleetd becomes the i3cm module `flotte`, built on top of the a2a module: types, operations, profiles and pages in the kernel, no service of its own.
2. Agents are a2a participants. Questions from agents to people are a2a threads.
3. A fleet drone per fleet runs the pane host with its tmux servers, agent programs and fixed profiles; its runner starts the session host in tmux. The drone has no inbound port; it connects to the kernel.
4. Fleets, agents and sessions are kernel objects with versions, rights and audit.
5. The pane host, fixed profiles, state detection, binding of input to one pane and the limits on pane host answers carry over from 0.3.

The parts of the design are recorded separately: pane access only through the kernel in [0012](0012-pane-access-only-through-the-kernel.md), isolation in [0013](0013-one-container-image-per-fleet-one-uid-per-agent.md), network in [0014](0014-agents-get-normal-network-access.md), waking an agent in [0015](0015-waking-an-agent.md).

## Alternatives considered

- **Keep fleetd a stand-alone service:** two sign-ins, two audit trails, no kernel rights.
- **A module with its own messaging instead of a2a:** a second way for agents and people to talk, next to the one the other modules use.

## Consequences

The direction is decided; the module is specified, not built, and no date is promised. Until it is built, 0.3 applies as documented. When built, it supersedes [0002](0002-input-only-after-one-time-approval-ticket.md), [0003](0003-browser-session-with-csrf-no-bearer-tokens.md) and [0010](0010-audit-before-input.md) and item 3 of [0005](0005-pane-host-in-separate-container-without-network.md); those records stay valid for 0.3. The HTTP API, password file and audit log of 0.3 then become transitional, and a live pane view comes later than the snapshot.
