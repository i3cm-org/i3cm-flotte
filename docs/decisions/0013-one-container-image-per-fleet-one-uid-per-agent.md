# 0013 — One container image per fleet, one uid per agent

- Status: accepted
- Date: 2026-12-06

## Context

In 0.3 a pane host and the programs in its sessions are one trust domain: they run under one uid, so a program can use the tmux socket to read and type into every other session of the same pane host, without ticket and without audit record. Once the agent harnesses of a fleet share one container, the same holds for their home directories, logins and tokens. Separating every agent into a container of its own is the strongest boundary, but it multiplies containers, volumes and networks per fleet.

## Decision

1. For now, each fleet runs in one instance of the fleet's container image, started by the fleet drone. A container per agent may come later without changing the module.
2. Each agent runs under a uid of its own, with its own home directory. Session programs then reach neither the pane host's socket nor another agent's home directory. They do reach their own agent's tmux server, so an agent can type into its own pane.
3. One agent harness per tmux session.
4. Starting session programs under separate uids needs a pane host that may change uid and gid, for example through the setuid and setgid capabilities in its container; the exact mechanism is not specified yet. This mechanism is not built yet. It is required before real agent harnesses run in a fleet.
5. When built, this record supersedes the part of item 3 of [0005](0005-pane-host-in-separate-container-without-network.md) that runs the pane host without capabilities; [0014](0014-agents-get-normal-network-access.md) supersedes its part about network. 0005 stays valid for 0.3.

## Alternatives considered

- **One container per agent:** stronger separation (own kernel view, own network, own resource limits), but N containers, volumes and networks per fleet. Kept as a later step.
- **One uid for all agents of a fleet, as in 0.3:** any program could type into its neighbours' sessions and read their tokens; an approval of a trust question would be only a hint.

## Consequences

This closes the 0.3 gap that a session program can type into its neighbours' sessions. Agents of one fleet still share the kernel view of the container and its network; agents of different trust levels belong in different fleets. The pane host gains capabilities that the 0.3 pane host does not have, which makes the pane host itself a more valuable target; session programs run without them.
