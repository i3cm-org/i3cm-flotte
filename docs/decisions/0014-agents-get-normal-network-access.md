# 0014 — Agents get normal network access

- Status: accepted
- Date: 2026-12-06

## Context

In the 0.3 example deployment the pane host has no network. Real agent harnesses need the network: at least to reach the provider of their model and the i3cm kernel, and usually also Git servers and package sources. An egress proxy with an allow-list per fleet would limit and log where agents connect, at the cost of a further component to run and a list to maintain.

## Decision

1. Agents in a fleet get normal network access. There is no egress proxy of the fleet.
2. The fleet drone itself has no inbound port; it connects to the kernel.
3. When built, this record supersedes the part of item 3 of [0005](0005-pane-host-in-separate-container-without-network.md) that runs the pane host without network. 0005 stays valid for 0.3.

## Alternatives considered

- **No network for session programs, as in 0.3:** real agent harnesses cannot work.
- **Egress only through a proxy of the fleet with an allow-list and a log of every connection:** limits where data can go, but needs a further component per fleet and a list per harness, Git server and package source.

## Consequences

An agent with a shell and network access can send data out, including whatever it can read: its working files, its logins and its tokens. Operators must treat agent output and the credentials given to agents accordingly: give an agent only credentials it may lose, and put agents that must not see each other's data into different fleets.
