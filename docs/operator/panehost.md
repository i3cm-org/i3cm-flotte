# Running the pane host of the flotte module

> **In development.** The pane host of the i3cm module `flotte`
> (`i3cm-flotte-panehost`, version `0.4.0-dev`) is built but not released.
> The fleet drone that will be its only client is planned, not built, so in
> this stage the pane host runs alone and serves test sessions only. For
> `fleetd` 0.3.0 see [README.md](README.md).

The pane host runs the sessions of one fleet: one tmux server per agent, each
agent with a home directory and a slot, sessions only from fixed profiles. Its
protocol is described in
[developer/panehost-api.md](../developer/panehost-api.md).

## Test image

`image/Dockerfile.test` builds the test image of the module: `debian:trixie-slim`
with `tmux` and `python3`, the pane host in `/opt/i3cm-flotte/panehost` and the
command `/usr/local/bin/i3cm-flotte-panehost`. Its stages are `base`, `test`
and `runtime` (the default). The runtime stage depends on the test stage, so a
plain build runs the black-box tests of the protocol with real tmux and fails
if they fail. The build context is the repository root.

```sh
docker build -f image/Dockerfile.test -t i3cm-flotte-test:dev .          # tests, then the image
docker build -f image/Dockerfile.test --target test .                    # tests only
```

The image runs the pane host as uid 10020, group 10030, with the socket
`/run/i3cm-flotte/panehost.sock` and the homes in `/home/agents`. Its health
check asks `GET /v1/health` over the socket. The CI builds the image on every
push without publishing it; it will be published as
`ghcr.io/i3cm-org/i3cm-flotte-test` with the first release of the module.

## Install with compose

`deploy/compose.example.yaml` runs the pane host and the drone of one fleet
with placeholders only. Set `PANEHOST_IMAGE` in `.env` next to it; optional are
`PANEHOST_MAX_AGENTS` (default 10), `PANEHOST_MEM` (default `2g`) and
`PANEHOST_CPUS` (default 1.5). The drone's settings are on
[drone.md](drone.md#with-compose).

- The container has a read-only root file system, `no-new-privileges`, no
  capabilities and no network. `init: true` puts a small init process in
  front of the pane host, so ended tmux servers and session programs are
  reaped instead of filling the process limit as zombies.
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
time, method, path and status to standard output, without the body. It says
nothing about the caller, which is always the fleet's control program.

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
- Ending an agent's tmux server ends the programs in its session. A process
  that detached itself from the session survives until the container stops;
  ending every process of an agent needs the uid per agent.
- Redeeming a sign-in code for an agent through the pane host (`redeem-code`) is not available
  yet; use `i3cm-flotte-enroll` (below).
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
`refused`), never the token. The agent's program gets `I3CM_SERVER`, `I3CM_TENANT` and
`I3CM_TOKEN_FILE` (the path, not the token).

To give an agent its token:

1. Start the agent once (its home is made at the first start), then stop it.
2. Ask the agent's sponsor for a code (`issueCode`, valid 60 minutes, once). While the agent's
   session runs, `issueCode` refuses with `flotte.session_running`; the sponsor can pass
   `"force": true` in an emergency.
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
variable the pane host reads too. Set `I3CM_FLOTTE_KERNEL` in the container's environment (in the
compose file), not only `--kernel` on the pane host's command line: a variable set there reaches
`docker exec` as well, an option of the pane host does not. Otherwise pass `--kernel <url>` to the
tool; without an address it ends with 2.

**Before it uses the code** the tool checks everything it needs to write the token: the home
exists and belongs to the uid it runs as, `~/.config/i3cm` exists or can be made as a private
directory (0700) of that uid, there is free space, and a probe file can be written there and
removed. If any of this fails it ends with 7, and the code is still good. Only then does it redeem
the code; it writes the token under a random temporary name (mode 600) and renames it into place.

Exit codes of `i3cm-flotte-enroll`:

| Code | Meaning | The code |
|---|---|---|
| 0 | enrolled | used |
| 2 | wrong call (also a code given as an argument, an unknown or abbreviated option) | not used |
| 3 | code refused: used, expired, revoked or unknown; ask for a new one | — |
| 4 | kernel not reachable, or its answer not understood | may be used: ask for a new one if a retry ends with 3 |
| 5 | the code belongs to another account; nothing is written | used |
| 6 | no home for the agent: start and stop the agent once | not used |
| 7 | the token file cannot be written (owner, mode, space, probe); the message says why | not used |
| 8 | the code was used, but the token could not be written: it is lost here | used: stop the agent and ask for a new code |

The token lives 90 days. Renew it the same way: stop the agent, get a new code, enroll, start.
A new code ends the open code. The kernel decides whether a new code ends the current token; until
then treat both as valid and stop the agent first. If a token may have leaked (after exit code 5
or 8, for example), removing the agent is the sure way to end it: that switches off an account
the module made and ends its tokens.
