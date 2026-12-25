# Running the pane host of the flotte module

> **Under development.** The pane host of the i3cm module `flotte`
> (`i3cm-flotte-panehost`, version `0.8.3`) is released with the module. Its
> only client is the fleet drone ([drone.md](drone.md)). In this stage all
> sessions of a fleet run under one user id, so it serves test sessions only.
> For `fleetd` 0.3.0 see [README.md](README.md).

The pane host runs the sessions of one fleet: one tmux server per agent, each
agent with a home directory and a slot, sessions only from fixed profiles. Its
protocol is described in
[developer/panehost-api.md](../developer/panehost-api.md).

## Test image

`image/Dockerfile.test` builds the test image of the module: `debian:trixie-slim`
with `tmux` and `python3`, the pane host in `/opt/i3cm-flotte/panehost`, the
command `/usr/local/bin/i3cm-flotte-panehost`, and beside it the enrolment tool
`i3cm-flotte-enroll`, the registration helper `i3cm-flotte-register` and the
watcher `i3cm-flotte-wait`. Its stages are `base`, `test`
and `runtime` (the default). The runtime stage depends on the test stage, so a
plain build runs the black-box tests of the protocol with real tmux and fails
if they fail. The build context is the repository root.

```sh
docker build -f image/Dockerfile.test -t localhost/i3cm-flotte-panehost:0.8.3 .   # tests, then the image
docker build -f image/Dockerfile.test --target test .                             # tests only
```

The image runs the pane host as uid 10020, group 10030, with the socket
`/run/i3cm-flotte/panehost.sock` and the homes in `/home/agents`. Its health
check asks `GET /v1/health` over the socket. The CI builds the image on every
push without publishing it, so build it yourself as above.

## Install with compose

`deploy/compose.example.yaml` runs the pane host, its relay and the drone of
one fleet with placeholders only. Build the two images first
([drone.md](drone.md#with-compose)). Set in `.env` next to the file
`KERNEL_URL` (the kernel's address, `https://<host>[:<port>]`), `KERNEL_HOST`
(its host part), `KERNEL_PORT` (its port, default 443) and `KERNEL_UPSTREAM`
(`<address>:<port>` where the relay reaches the kernel: an IP address or a name
other than `KERNEL_HOST`, since inside the pane host's network that name is the
relay itself). Optional are `PANEHOST_MAX_AGENTS` (default 10), `PANEHOST_MEM`
(default `2g`) and `PANEHOST_CPUS` (default 1.5). The drone's settings are on
[drone.md](drone.md#with-compose).

- The container has a read-only root file system, `no-new-privileges` and no
  capabilities. `init: true` puts a small init process in
  front of the pane host, so ended tmux servers and session programs are
  reaped instead of filling the process limit as zombies.
- **Network to the kernel only.** The pane host lies in an internal network
  (`internal: true`, no route out) and in no other. The host itself has no
  address on that network's bridge
  (`com.docker.network.bridge.inhibit_ipv4`); otherwise services of the host
  that listen on every address, such as SSH, would be reachable through the
  network's gateway. Its only neighbour there
  is the relay, a plain TCP forwarder (`socat`, image pinned by digest) that
  answers to the kernel's host name and passes connections on to
  `KERNEL_UPSTREAM`, nothing else. The pane host, the registration helper and
  the enrolment tool use the kernel's own address (`I3CM_FLOTTE_KERNEL` is set
  in the container's environment), so TLS checks the kernel's certificate end
  to end. Session programs reach the kernel too, and nothing else; this is
  enough for test sessions, not for real agent harnesses, which need their
  model's provider
  ([decisions/0005](../decisions/0005-pane-host-in-separate-container-without-network.md),
  [decisions/0014](../decisions/0014-agents-get-normal-network-access.md)).
  The CI starts this file with a kernel stand-in and checks that the pane host
  reaches the kernel through the relay, enrols and registers an agent that way,
  and reaches no other address it tries (the stand-in directly, the relay's
  other ports, addresses on the internet, the host) and resolves no outside
  name.
- The socket lies on a small tmpfs volume (`socket`). Mount that volume only
  into the fleet's control program, with group 10030; the socket's file mode
  (0660) is the only access control.
- The homes lie on a volume (`homes`). They hold the agents' working files;
  they are not tenant data.
- Size the container for all slots: each agent's programs share its memory,
  CPU and process limits.

## Options

| Option | Default | Meaning |
|---|---|---|
| `--socket PATH` | required | Absolute path of the Unix socket, at most 107 bytes. An old socket there is replaced; any other file there stops the start. |
| `--homes DIR` | required | Existing directory with one home per agent (`DIR/<agent>`, mode 0700), at most 43 bytes long so that every agent's tmux socket fits into 107 bytes. |
| `--max-agents N` | 10 | Number of slots, 1 to 20. Agents keep their slots across restarts while their homes exist. |
| `--kernel URL` | `I3CM_FLOTTE_KERNEL` | The kernel's address. The agents' programs get it as `I3CM_SERVER`; the registration of a pane uses it. |
| `--tenant NAME` | `I3CM_FLOTTE_TENANT` | The tenant, given to the agents' programs as `I3CM_TENANT`. |
| `--profiles FILE` | `profiles.json` of the package | Fixed start profiles (below). |
| `--tmux PATH` | `tmux` from `PATH` at start | Absolute path of tmux. |
| `--socket-mode MODE` | `0660` | File mode of the socket, octal; at most `0660`. |

The pane host refuses to start (exit code 2) on a value outside these ranges,
a relative or too long path, a missing homes directory, an unreadable slot
registry or a malformed profile file.

## Slots and homes

The pane host keeps the slots of all agents in `DIR/.panehost/slots.json`,
written atomically on every change. It is the pane host's own file; a slot
written anywhere inside a home counts for nothing. At start, a home without
an entry there is logged as `home without a slot`, listed with state
`leftover`, and can be started only after `DELETE /v1/agents/<agent>` has
removed it. An entry without a home is dropped. It
removes every `TMUX*` variable from its own environment at start.

## Profiles

A profile file is a JSON object from profile name to
`{"argv": [...], "description": "..."}`; the program must be an absolute path,
and `{pkgdir}` in an argument stands for the package directory. The file is
read once at start; no call can add or change a profile. The built-in
profiles are `shell` (bash without rc files), `clock` and `demo-agent` (a
stand-in agent that asks a trust question).

## Each agent's tmux server

The socket of an agent's tmux server is `<home>/.i3cm-flotte/tmux.sock`. Every
server is started with the pane host's own `tmux.conf` (`-f`): status line off,
history of 5,000 lines, and `remain-on-exit` on, so the last screen of an
ended program stays readable. A `~/.tmux.conf` is never read, and the default
tmux server of the account is never used.

To look into a session by hand on the host of the container, use the agent's
socket, for example
`docker compose exec panehost tmux -S /home/agents/alpha/.i3cm-flotte/tmux.sock attach -r`.
Typing there bypasses every check of the module.

## Logs

For every call that is not a `GET`, the pane host prints one JSON line with
time, method, path and status to standard output, without the body. A refused
call also carries its error code (`"error": "stale"`, for example), never the
description. It says nothing about the caller, which is always the fleet's
control program.

When the caller has closed the connection before the answer (for example a
drone that gave up on a pane host that was held), the pane host prints no
traceback. After the usual line of the call it prints one further line with
`"event": "client gone"` and the method, path, status and error code of the
answer it could not send, as far as they are known: a caller that left while
its request was still being read has no status, and no method or path if the
request line was not complete.

## Limits of this stage

- **All agents share one uid**, the pane host's. A program in one session can
  reach the pane host's socket, the other agents' tmux servers and their
  homes, and so type into their panes. Run only test sessions, and one fleet
  per trust level. A uid per agent is planned and required before real agent
  harnesses run
  ([decisions/0013](../decisions/0013-one-container-image-per-fleet-one-uid-per-agent.md)).
- An agent can always reach its own tmux server, and so type into its own pane
  or change what its screen shows.
- An agent can delete its tmux socket. Its old server then keeps running
  unseen, and the next start creates a second one beside it.
- Stopping a session ends the agent's tmux server and the programs in the
  session. A process that detached itself from the session survives a stop.
- Removing an agent also ends its other processes: every one whose `HOME` is
  the agent's home, that stands in the home, or that one of these started.
  **That includes a shell of the same uid opened by hand in the home**, for
  example with `docker compose exec`. A process that detached itself, left the
  home and changed its `HOME` is not found and survives until the container
  stops; finding every process of an agent needs the uid per agent.
- A process of the agent that runs under another account cannot be ended by
  the pane host. The removal waits five seconds for it, then answers 502 with
  `a process of the agent runs under another account and did not end`; the slot
  stays taken. At the pane host the call can be repeated as often as you like;
  a removal ordered through the module ends for good after five failed attempts
  and then waits in the kernel's failure list
  ([drone.md](drone.md#removing-an-agents-home)).
- Stopping a session (`DELETE /v1/sessions/<agent>`) whose home somebody
  deleted beside the pane host is answered with 502, since tmux runs in the
  home. Remove the agent instead: that works without the home.
- Redeeming a code through the pane host (`redeem-code`) works only for accounts that redeem at
  the kernel. An account of the messaging module redeems at its gateway, which this version
  cannot reach: the pane host refuses it, and the code stays unused.
- **Every session can read the other agents' token files**, since all agents share one uid. Since
  agents hold real kernel tokens in their homes, enroll only test accounts with narrow rights in
  this stage; the uid per agent ends this.

## Running the tests

`tests/protocol/` holds black-box tests of the protocol (standard library
`unittest`). They start the program named in the environment variable
`PANEHOST` (default `i3cm-flotte-panehost`) with its own socket, homes and
profiles in a temporary directory, and never import the pane host's code. They
need `tmux`. They run in the build of the test image; see above.

## Agent tokens and the registration of a pane

Each agent has a token of its own in `~/.config/i3cm/token` in its home (directory 0700, file
0600). The pane host never reads it. Before an agent's program starts, the pane host runs
`i3cm-flotte-register` in the agent's home with the agent's environment; it links the agent's
session to the agent's own account with that token. Then the kernel shows the pane. The result is
in the answer to the start (`registered`, and `reason`: `no_account`, `no_token`, `unreachable`,
`refused`, or `pending` while it still waits for a session someone holds), never the token. The agent's program gets `I3CM_SERVER`, `I3CM_TENANT` and
`I3CM_TOKEN_FILE` (the path, not the token).

There are two ways to give an agent its token: a code delivered on the page "Manage fleets",
which the fleet's drone has the pane host redeem (below), or the code entered by hand.

### A delivered code

The agent's sponsor (or, for an account the module did not make, whoever gives its code) pastes
the code into the page "Manage fleets" with the agent stopped. The page seals it in the browser
for the fleet's drone; the drone opens it and calls the pane host's `redeem-code`
([developer/panehost-api.md](../developer/panehost-api.md#redeeming-a-code)):

- The pane host makes the agent's home and slot if they do not exist yet, so the agent need not
  have started once.
- It runs `i3cm-flotte-enroll` for the agent against its configured kernel (`--kernel` or
  `I3CM_FLOTTE_KERNEL`; without it the call is refused with `no_kernel`), as the agent, with the
  code on the tool's standard input only. The checks and exit codes are those of the tool below.
- The tool gets **30 s**. If it has not ended by then, the pane host kills it and answers exit
  **124**. The code may have been used before the tool was killed, so the outcome is open: the
  module drops the code and shows the enrolment as `outcome_unknown`; the sponsor issues a new code.
- `via` `gateway` (accounts of the messaging module) is refused in this version (`no_gateway`)
  before the tool runs; the code is not used.
- The drone's request names when it was made and gives a start window of 10 s. A request the pane
  host takes later (`stale`, for example after it was stopped with SIGSTOP and continued), or one
  made before the agent was last removed (`removed`), is refused before anything is made; the code
  is not used. Removing an agent waits for a redemption of the same agent that is running and
  then removes its token with the home.
- The drone takes at most one such job per 15 s for a fleet; more wait their turn.
- The pane host logs one line per call with the exit code (`redeem-code <agent>: exit <n>`),
  never the code or the token.

The page then shows the agent's enrolment: delivered, enrolled, or failed with the reason. Codes
that were surely not used (pane host or kernel not reached, token file not writable, refused by
the pane host) are kept by the module for up to 60 minutes and can be delivered again.

### A code entered by hand

1. Start the agent once (its home is made at the first start), then stop it.
2. Ask the agent's sponsor for a code (`i3cm op flotte issueCode --param agent=<agent-id>`,
   valid 60 minutes, once). A new code ends the agent's current token at once. While the agent's
   session runs, `issueCode` refuses with `flotte.session_running`; in an emergency the sponsor
   adds `--param force=true`, and the running agent loses its access to the kernel until the new
   code is redeemed.
3. Enter it where the fleet runs, as the uid that owns the agent's home (in this stage the pane
   host's uid, 10020 in the test image), typed without echo:

   ```sh
   docker exec -it -u <agent-uid> <container> i3cm-flotte-enroll --agent <name> --account <account-id>
   ```

   or from a file with mode 600 that you delete afterwards:

   ```sh
   docker exec -i -u <agent-uid> <container> i3cm-flotte-enroll --agent <name> --account <account-id> < <code-file>
   ```

   Without `-t` there is no terminal in the container, and the tool reads standard input: what
   you type then shows in your own terminal. It never takes the code from the command line. It
   writes only the token file; there is no configuration file.
4. Start the agent again.

**The kernel's address.** The tool reads it from `--kernel` or from `I3CM_FLOTTE_KERNEL`, the
variable the pane host reads too. Set `I3CM_FLOTTE_KERNEL` in the container's environment, as the
example compose file does (from `KERNEL_URL`), not only `--kernel` on the pane host's command line:
a variable set there reaches `docker exec` as well, an option of the pane host does not. Otherwise
pass `--kernel <url>` to the tool; without an address it ends with 2. In the example deployment the
address leads through the relay; no other way out exists.

**Before it uses the code** the tool checks everything it needs to write the token: the home
exists and belongs to the uid it runs as, `~/.config/i3cm` exists or can be made as a private
directory (0700) of that uid, `token` there is missing or a regular file (not a directory, a
symbolic link or a device), there is free space, and a probe file can be written there and
removed. Temporary files a killed earlier run left there (`.token.*`) are removed first. If any of
this fails it ends with 7, and the code is still good. Only then does it redeem the code; it writes
the token under a random temporary name (mode 600) and renames it into place. From the request to
the rename it ignores Ctrl-C, SIGTERM, SIGHUP and SIGQUIT (at most the 10 s the request may take),
so that a used code does not end without its token. If only the final sync of the directory fails,
the token is in place: the tool warns and ends with 0.

Exit codes of `i3cm-flotte-enroll`:

| Code | Meaning | The code |
|---|---|---|
| 0 | enrolled | used |
| 2 | wrong call (also a code given as an argument, an unknown or abbreviated option) | not used |
| 3 | code refused: used, expired, revoked or unknown; ask for a new one | — |
| 4 | kernel not reachable, or its answer broken or not understood | may be used: ask for a new one if a retry ends with 3 |
| 5 | the code belongs to another account; nothing is written | used |
| 6 | no home for the agent: start and stop the agent once | not used |
| 7 | the token file cannot be written (owner, mode, a `token` that is no regular file, space, probe); the message says why | not used |
| 8 | the code was used, but the token could not be written: it is lost here (the agent's earlier token ended when the code was issued) | used: stop the agent and ask for a new code |

**Later.** When agents run with a uid each and get network of their own, the enrolment tool is to
run as a one-off container (`docker compose run --rm`, the homes volume, the agent's uid, network
only to the kernel) instead of `docker exec` in the pane host, so that the code and the token never
sit in the process space of the agents' programs. The registration helper stays in the pane host:
it runs as the agent, with the agent's own token, before the agent's program starts.

The token lives 90 days. Renew it the same way: stop the agent, get a new code, enroll, start.
A new code ends the open code and every token of the account at once, before it is redeemed; until
the new code is redeemed the agent has no token. If a token may have leaked (after exit code 5 or 8,
for example), the next code ends it; removing the agent ends it too, and deletes an account the
module made.

## The watcher `i3cm-flotte-wait`

`i3cm-flotte-wait [--timeout SECONDS]` lets an agent's harness wait until the agent is woken. It
runs as the agent, in the agent's environment, and looks once a second for the wake file
`~/.i3cm-flotte/wake`, which the pane host creates on `POST /v1/agents/{agent}/wake`. When the
file is there it removes it and ends with 0. A wake that came before the wait started is not
lost: the file stays until a watcher takes it. The default timeout is 5400 seconds (90 minutes);
`--timeout 0` looks once.

| Code | Meaning |
|---|---|
| 0 | woken; the wake file was removed |
| 1 | wrong call, or the wake file cannot be removed |
| 2 | timed out without a wake |

It is in the pane host's image at `/usr/local/bin/i3cm-flotte-wait` and runs with `python3 -I`
(standard library only). In this version the fleet drone does not call `wake`; a harness that
waits gets woken only by a call to the pane host.
