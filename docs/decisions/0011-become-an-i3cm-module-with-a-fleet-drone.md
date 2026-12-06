# 0011 — fleetd becomes the i3cm module flotte with a fleet drone

- Status: proposed
- Date: 2026-12-05

## Context

fleetd brings its own sign-in, rights, audit log and web UI. The i3cm kernel already provides sign-in, rights, versions, audit and a UI frame. Two sets of each are two things to secure. And in 0.3 a pane host is one trust domain: a program can type into its neighbours' sessions.

## Decision

1. fleetd becomes the i3cm module `flotte`: types, operations, profiles and pages in the kernel, no service of its own.
2. A fleet drone per fleet runs the pane host with its tmux servers, agent programs and fixed profiles; its runner starts the session host in tmux. It opens only outgoing connections to the kernel.
3. Fleets, agents and sessions are kernel objects. Pane view and keystrokes go through the kernel with its rights and audit: viewers get a snapshot, the person who started a session may write to it and can pass that right on, every input is audited.
4. One agent harness per tmux session, and one isolated uid per agent.
5. The pane host, fixed profiles, state detection, binding of input to one pane and the limits on pane host answers carry over from 0.3.

## Alternatives considered

- **Keep fleetd a stand-alone service:** two sign-ins, two audit trails, no kernel rights.
- **One container per agent instead of one uid per agent:** stronger separation, more containers to run; still open.

## Consequences

Status proposed: the design is in progress, nothing is built, no date is promised. Until it is built, 0.3 applies as documented. When it is built, the HTTP API, password file and audit log of 0.3 become transitional, and a live pane view comes later than the snapshot.
