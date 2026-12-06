# 0005 — Session programs run in a separate pane host without network

- Status: accepted
- Date: 2026-12-04

## Context

In one process, session programs share the web service's uid: they can read the password hash, alter the audit log and reach the service's memory with the cookies of signed-in browsers.

## Decision

1. A pane host (`python3 -m fleet pane-host`) owns the tmux server and the session programs; the web service runs no tmux when pane hosts are configured.
2. They talk HTTP over a Unix socket on a small shared volume; the socket has mode 0660 and one shared group. The pane host does not authenticate its client.
3. In the example deployment the pane host runs as its own uid in its own container, without network, read-only root file system and no capabilities.
4. The one-process layout stays, for trying it out.

## Alternatives considered

- **One container, two users:** shares network and process namespace, weaker separation.
- **TCP between the parts:** needs network for the pane host and authentication between the parts.

## Consequences

Session programs no longer reach the audit log, the password hash or the web service. A pane host and its programs remain one trust domain. Programs that need the network do not work in the example deployment.
