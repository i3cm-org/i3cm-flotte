# Architecture

`fleetd` watches and steers command-line programs — typically AI coding
agents — that run in tmux sessions. People see every session in a browser;
writing to a pane needs an explicit, audited approval. This page explains how
the parts of version 0.3.0 fit together, and what is planned next.

```mermaid
flowchart TB
  Browser["Browser<br/>read-only terminal view,<br/>input form with preview"]
  subgraph Web["Web service: python3 -m fleet serve"]
    API["HTTP API /api<br/>sign-in, CSRF, Origin, Host"]
    Tickets["Approval tickets<br/>(in memory)"]
    Audit[("Audit log<br/>JSON lines")]
    Guard["One guard per pane host<br/>4 calls in flight, 15 s cool-down"]
  end
  subgraph HostA["Pane host alpha: python3 -m fleet pane-host"]
    TA["Own tmux server<br/>fixed profiles"]
    PA["Session programs"]
  end
  subgraph HostB["Pane host beta"]
    TB["Own tmux server"]
    PB["Session programs"]
  end
  Browser -->|HTTP, session cookie| API
  API --> Tickets
  API --> Audit
  API --> Guard
  Guard -->|HTTP over Unix socket| TA
  Guard -->|HTTP over Unix socket| TB
  TA --> PA
  TB --> PB
```

## The parts

| Part | Command | Holds | Does not hold |
|---|---|---|---|
| **Web service** | `python3 -m fleet serve` | sign-in, browser sessions, CSRF tokens, approval tickets, audit log, password hash, browser UI | tmux, session programs (with separate pane hosts) |
| **Pane host** | `python3 -m fleet pane-host` | one tmux server of its own, the programs in its sessions, the profile table, the session limit | sign-in, audit log, password hash, network (in the example deployment) |
| **Browser UI** | static files served by the web service | nothing durable; a vendored xterm.js shows panes read-only | — |

Both commands come from one Python package (`fleet`, standard library only)
and one container image. The only runtime dependency is `tmux`.

### Two layouts

- **One process.** `serve` without `--pane-host` runs tmux itself, as a single
  pane host named `local`. Session programs run under the account of the web
  service. For trying it out.
- **Separate pane hosts.** `serve --pane-host NAME=SOCKET` (repeatable) talks
  to any number of pane hosts and runs no tmux itself. The example compose
  file runs the web service and two pane hosts, `alpha` and `beta`, in three
  containers; the pane hosts have no network.

### Own tmux server

Every pane host — and the web service in the one-process layout — talks only
to its own tmux server: a dedicated socket (`-S`), its own configuration
(`fleet/tmux.conf`, `-f`), and no `TMUX*` variables in the environment. The
default tmux server of the account and its configuration are never touched.
Only sessions whose names match `[a-z0-9][a-z0-9-]{0,39}` are listed or
addressed.

### Profiles instead of commands

A session is started from a named profile (`shell`, `clock`, `demo-agent`).
The command line comes from the pane host's own table; no API takes a command,
an argument vector, a path or an environment. A pane host runs at most 8
sessions.

## How the parts talk

**Browser to web service.** HTTP with a session cookie. State-changing
requests also need an acceptable `Origin` and the CSRF token. The UI polls:
the session list every 2 seconds, the selected pane about every 0.7 seconds.
See [developer/api.md](developer/api.md).

**Web service to pane host.** HTTP/1.0 with JSON over the pane host's Unix
socket, one request per connection. The pane host offers seven calls: list
profiles, list sessions, create a session from a profile, end a session,
capture a pane, send literal text to a pane, send one key to a pane. It does
not authenticate its client; access is the file mode of the socket (0660,
owner and one group). It checks every argument again. See
[developer/api.md](developer/api.md#pane-host-api).

The web service treats every answer of a pane host as untrusted: one 12-second
deadline per call, size limits per answer, only well-formed records accepted,
error texts cut and cleaned.

**Several pane hosts.** Each pane host is a name and a socket fixed at start.
A session is addressed by pane host and name
(`/api/hosts/{host}/sessions/{name}`); the same name on two pane hosts is two
sessions. List requests ask all pane hosts in parallel and answer within
3 seconds, reporting each pane host as `ok`, `slow` or `down`. A guard per
pane host allows at most 4 calls in flight and stops asking for 15 seconds
after a failure, so one slow pane host does not block the others.

## Writing to a pane

1. **Prepare.** The browser sends text and named keys. The web service checks
   them and returns a one-time ticket bound to the browser session, the pane
   host, the tmux server process, the session id and creation time, the pane
   id and a hash of the input.
2. **Confirm.** The browser shows the exact input and sends the ticket back
   with the same input. Within 120 seconds, once, from the same browser
   session, for the same pane and input, the web service writes
   `input.attempt` to the audit log, sends the text literally and then the
   keys to the pane id, and writes `input.sent`.

If the audit log cannot be written, nothing is sent. `fleetd` never sends a
key on its own; the state badge (`running`, `trust_prompt`, `auth_prompt`,
`exited`) is a hint for the person watching. Details:
[tenant-admin/README.md](tenant-admin/README.md#approving-input).

## Data and state

| Data | Where | Lifetime |
|---|---|---|
| Password hash | file (`--password-file`), read at start | until replaced |
| Audit log | JSON-lines file (`--audit`), appended with `O_APPEND`, mode 0600 | grows without bound, not rotated |
| Browser sessions, CSRF tokens, tickets | memory of the web service | 8 hours (sessions), 120 seconds (tickets); lost on restart |
| Pane host configuration | command line or environment of the web service | fixed until restart |
| tmux sessions and their programs | the pane host's tmux server | until ended, or until the pane host stops |
| Pane host trace | standard output of the pane host, one line per changing call | as kept by the container runtime |
| Work files of the session programs | working directory of the pane host (`/work`, tmpfs in the example) | lost with the container in the example |

Screen content is never written to the audit log; input records keep SHA-256
hashes of the screen before and after.

## Limits of this version

- **State detection is a hint.** A text-pattern match over the last three
  non-empty lines of the visible screen. It lags by one polling interval,
  misses prompts not in its list, and any program can print matching text.
- **Polling view, no live stream.** Output between two snapshots can be
  missed; there is no scrollback.
- **Single user.** One user name and one password hash; no roles.
- **Fixed profiles.** Sessions start only from the built-in list. Starting real
  agent CLIs is not part of this version.
- **No TLS in the service.** Run it behind a TLS-terminating proxy, or on
  loopback or a trusted LAN only.
- **In-memory browser sessions and tickets.** A restart of the web service
  signs everyone out and voids open tickets.
- **A pane host is one trust domain.** A program in a session can type into
  the other sessions of the same pane host without ticket or audit record, and
  can give the web service false answers. Run one pane host per trust level.
  See [operator/security.md](operator/security.md#residual-risks).
- **Pane hosts are fixed at start.** Adding one means restarting the web
  service.
- **A pane host that does not answer disappears from the list** while it is
  `slow` or `down`.
- **No separation in the one-process layout.** Session programs then reach the
  audit file, the password hash and the web service itself.
- **No network for session programs in the example compose file.** Programs
  that need the network do not work there as it is.
- **The confirmation is two steps, not proof of a human.** Whoever holds the
  session cookie can perform both.
- **Input text is logged in clear unless marked secret.** A secret still passes
  through the pane host in clear and may be echoed on the pane's screen.
- **Behind a proxy, `source` is the proxy's address.** Forwarding headers are
  not evaluated; the per-source sign-in lock-out then applies to all clients
  together.
- **The audit log grows without bound.**

## Planned: flotte as an i3cm module

> **Released in parts, before 1.0.** This section describes the specified
> design of the `flotte` module of i3cm. Nothing in it is part of `fleetd` 0.3.0, and names
> and details may change. The module has releases of its own
> ([release notes](release-notes/0.8.4.md)). Its automatic tests run against a kernel mock; 0.8.4 was
> also tested on real kernels v0.13.0-alpha.4 and v0.13.0-beta.1
> ([what exactly, and what not](release-notes/0.8.4.md)). Built so far, for kernel 0.13.0-alpha.2 or later:
> the module's pane host (one tmux server per agent, every pane call bound to the
> exact pane the caller saw, still without a uid per agent;
> [developer/panehost-api.md](developer/panehost-api.md)); the module's types, operations
> and pages ([developer/module.md](developer/module.md)); and the fleet
> drone's control part ([operator/drone.md](operator/drone.md)); agent accounts
> of the module with a redemption code and the enrolment tool. Not built yet: a
> uid per agent, waking through a2a. The decisions are recorded in
> [decisions/0011](decisions/0011-become-an-i3cm-module-with-a-fleet-drone.md)
> to [0015](decisions/0015-waking-an-agent.md).

The built-in sign-in, storage, audit log and web UI of `fleetd` are
transitional. In the planned design the i3cm kernel
([i3cm-base](https://github.com/i3cm-org/i3cm-base), see its
[documentation](https://github.com/i3cm-org/i3cm-base/tree/main/docs) for
kernel, rooms, profiles and drones) provides them, and `flotte` is a module on
top of the i3cm module a2a ([i3cm-a2a](https://github.com/i3cm-org/i3cm-a2a)).
`fleetd` splits into two pieces:

- **The module `flotte`** brings types, operations, profiles and pages into
  the kernel. It runs no service of its own.
- **A fleet drone** per fleet runs the pane host: the tmux servers, the agent
  programs and the fixed start profiles. The drone's runner starts the session
  host in tmux; each tmux session holds one agent harness (the program that
  runs an AI agent, such as a coding-agent CLI). The drone has no inbound
  port; it connects to the kernel.

What carries over from 0.3: the pane host with its own tmux server and fixed
profiles, state detection, binding an input to one exact pane, limits on what
a pane host may answer, and the container hardening apart from the changes
below.

**The kernel holds the objects.** Fleets, agents and sessions with their state
become kernel objects with versions, rights and audit. The drone acts only on
what it reads from the kernel and reports results back.

**Agents are a2a participants.** They receive messages through a2a, and
questions from agents to people are a2a threads. An agent is woken through
a2a when a message waits for it; keystrokes into its pane are an additional
wake path ([decisions/0015](decisions/0015-waking-an-agent.md)).

**Pane access goes only through the kernel**, with its rights and its audit
([decisions/0012](decisions/0012-pane-access-only-through-the-kernel.md)):

- **`showpane`** returns a snapshot of an agent's pane on request; it needs
  the right to read the session, and for the snapshot itself a pane profile
  for that agent. With the read right alone, an account sees the session's
  state and no snapshot. A live view is a later step.
- **`sendkeys`** types input into the pane; it needs the right to write to the
  session. The account that started a session holds that right until the
  run ends; as specified, that may be an agent account too (may change). Only a person passes it on, and only to
  other people. Every account with the right of its own, an agent account
  too, types with the same audit. One call takes at most 1,024 characters.
  The answer means "accepted": the input becomes a job for the fleet drone,
  which expires if the drone does not take it up in time (specified as 30
  seconds; may change).
- **Every input is audited** in the kernel: who, to which agent, when and how
  many characters, not the text. Snapshot requests are audited too, without the screen content.
- The kernel runs both only on a direct request of an account, not from other
  module code, hooks or schedules.
- **Typing takes a token of the caller's own.** The kernel refuses input made
  with the browser's session, so the module's page does not type: it shows the
  snapshot and, to whoever may type, the `i3cm sendkeys` command line to copy
  (with the agent account's id, never a token). People and agents with a pane
  profile type through the command line. The fleet drone does not call
  `sendkeys`: it types the jobs it claimed from the kernel.
- **The agent registers its own pane.** Each agent has an account of its own
  and a token in its home. Before the agent's program starts, the pane host
  links the agent's session to that account with the agent's own token; the
  kernel finds a pane only through a link the agent account wrote itself, and
  the module lets no one else write it. The agent account never types into its
  own pane through the kernel.
- **One token per agent account.** The account's sponsor issues a redemption
  code with `i3cm op flotte issueCode`; the module first ends every token and
  the open code of the account, so a new code ends the current token at once
  and a lost or stolen token ends with the next code. Removing an agent deletes
  the account the module made for it (its tokens end first); a deleted account
  no longer counts against the sponsor's limit of 20 agent accounts of the
  module, a switched-off one would. An account a tenant administrator made is
  only unbound. When the kernel refuses to delete the account (it holds rights
  outside the module's rooms, or another object still points to it), the whole
  removal is aborted. Whoever removes the agent can keep the module's account
  instead: its tokens end and it is switched off.
- **Open question:** keys other than Enter (Escape, Tab, arrows, Ctrl-C),
  which some trust questions need, are not available through `sendkeys` yet.

The two-step approval ticket of 0.3 is not part of this design.

**Isolation** ([decisions/0013](decisions/0013-one-container-image-per-fleet-one-uid-per-agent.md)):

- **One container image per fleet** for now; a container per agent may come
  later.
- **One agent harness per tmux session**, so that one session is one agent.
- **One uid per agent.** Session programs then reach neither the pane host's
  socket nor another agent's home directory. This closes the 0.3 gap that a
  program can type into its neighbours' sessions. An agent still reaches its
  own tmux server and can type into its own pane. It needs a pane host with
  the setuid and setgid capabilities, which is not built yet and is required
  before real agent harnesses run.

**Network** ([decisions/0014](decisions/0014-agents-get-normal-network-access.md)):
agents get normal network access, without an egress proxy. An agent with a
shell and network access can send out whatever it can read; treat agent
output and the credentials given to agents accordingly.

**What is stored.** Input text is kept word for word in earlier versions of the
session whose job carried it to the drone, and with them in the backup. The
kernel's audit keeps its length and time; lines written by a kernel before
v0.13.0-alpha.2 keep the text. Snapshots that the module stores become kernel versions
and are in the backup too. Do not type secrets into panes.

The rights to view a fleet and start sessions then come from kernel profiles
assigned to people and groups on the room of a fleet, instead of the single
user of 0.3; the right to write to a session follows the account that
started it, and only a person passes it on, to people.
