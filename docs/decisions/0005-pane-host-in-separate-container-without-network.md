# 0005 — Session programs run in a separate pane host without network

- Status: accepted
- Item 3 superseded when the module is built: see [0013](0013-one-container-image-per-fleet-one-uid-per-agent.md) and [0014](0014-agents-get-normal-network-access.md). Valid for 0.3.
- Item 3 amended for the module's example deployment (2026-12-16): its pane host is without network except to the kernel. See "Amendment" below.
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

## Amendment: network only to the kernel (module example deployment)

The module's pane host runs two programs that must reach the kernel: the enrolment tool, which redeems an agent's code and writes its token, and the registration helper, which registers an agent's pane with the agent's own token before the agent's program starts. Without any network both fail. Docker has no filter per destination, so `deploy/compose.example.yaml` does this:

1. The pane host lies in one network with `internal: true` (no route out) and in no other. The host gets no address on that network's bridge (`com.docker.network.bridge.inhibit_ipv4`): with one, services of the host listening on every address would be reachable through the gateway, as the CI check showed.
2. A relay (a plain TCP forwarder, `socat` in an image pinned by digest, read-only, no capabilities) lies in that network and in one other. In the internal network it carries the kernel's host name as an alias, so the pane host connects to the kernel's own address and TLS checks the kernel's certificate end to end. It passes connections to one fixed address, the kernel's, and to nothing else.
3. `I3CM_FLOTTE_KERNEL` is set in the pane host's environment, so the pane host, the registration helper and `docker exec … i3cm-flotte-enroll` all use that address.
4. A CI check starts the file with a kernel stand-in and shows that the pane host reaches the kernel through the relay, enrols and registers an agent that way, and reaches no other address tried.

Every agent in the container can reach the kernel. This is intended: their tokens are for the kernel, and the kernel decides by its rights. What leaves the pane host goes only to the kernel. While all agents share one uid, one agent can read another's token and use it against the kernel; the uid per agent ([0013](0013-one-container-image-per-fleet-one-uid-per-agent.md)) ends that, the network cannot. The relay is one more part to run; a fault in it opens no further destination.

**Later.** When real agent harnesses run with a uid each, they get network after [0014](0014-agents-get-normal-network-access.md). The enrolment tool is then to run as a one-off container of its own (`docker compose run --rm`, the homes volume, the agent's uid, network only to the kernel), so that the code and the token never sit in the process space of the agents' programs. The registration helper stays in the pane host: it has to run as the agent, with the agent's own token, before the agent's program starts.
