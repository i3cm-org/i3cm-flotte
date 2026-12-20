# The fleet drone (manual start)

> **Version 0.4.3, before 1.0.** The drone needs kernel 0.12.7 or later.
> The drone is tested in CI between the kernel mock
> (`tests/mock-kernel/`) and a real pane host.

A fleet is one **drone** and one **pane host**:

- The **pane host** (`i3cm-flotte-panehost`, image `ghcr.io/i3cm-org/i3cm-flotte-test` for test
  sessions) owns the agents' homes and tmux servers and speaks only over a Unix socket
  ([panehost.md](panehost.md)).
- The **drone's control part** (`i3cm-flotte-drone`, image `ghcr.io/i3cm-org/i3cm-flotte-drone`)
  talks to the kernel and to the pane host's socket. It has no port of its own.

| Page | Content |
|---|---|
| this page | starting a drone by hand, settings, exit codes, what it does |
| [panehost.md](panehost.md) | the pane host and its test image |
| [../tenant-admin/module.md](../tenant-admin/module.md) | creating the fleet and binding the drone |

## Before the start

In the tenant, a fleet administrator creates the fleet (page "Manage fleets") and binds a drone
account to it. The operator creates the drone account's token and puts it into a file that only
the drone's user can read (mode 600 or stricter; the drone refuses anything looser).

## Start

```sh
i3cm-flotte-drone --server https://<kernel> --token-file /run/secrets/drone-token
```

| Setting | Where | Default |
|---|---|---|
| `--server` | argument | required; `https://` (or `http://` for tests) |
| `--token-file` | argument | required; never the token itself on the command line |
| `I3CM_FLOTTE_SOCKET` | environment | `/run/i3cm-flotte/panehost.sock` |
| `I3CM_FLOTTE_FLEET` | environment | the one fleet the drone account is bound to |

Both containers share one tmpfs volume for the socket. In the images the drone runs as uid 10001
and the pane host as uid 10020; they share only group 10030, and the socket has mode 0660.

### With compose

`deploy/compose.example.yaml` runs the pane host, its relay and the drone of one fleet. Set in
`.env` next to it `PANEHOST_IMAGE`, `DRONE_IMAGE` and `KERNEL_URL`, for the relay `KERNEL_HOST`,
`KERNEL_PORT` and `KERNEL_UPSTREAM` ([panehost.md](panehost.md#install-with-compose)), and
`FLOTTE_FLEET` when the drone account is bound to several fleets. Put the token into `secrets/drone-token`, mode 0600 and owned by uid
10001. The drone's container has a read-only root file system, no capabilities and
`no-new-privileges`; it mounts only the socket volume and reaches the kernel over the network.
It is not in the pane host's internal network: the pane host reaches only the relay, and through
it only the kernel.
After exit 3 or 4 it is restarted a few times only: both need a person. The service runs with
`init: true`; the drone ends on SIGTERM itself as well, so a stop does not wait for SIGKILL.
No password or token lies in the environment, where `docker inspect` would show it: the drone's
token comes from a secret file.

## What it does

1. Checks its token with the kernel (`GET /v1/drones/me`) and finds its fleet: the one whose
   reference `drone` is its account (type listing, then `POST /v1/objects/batch` with
   references). Infrastructure errors are tried again, with pauses growing up to 30 s.
2. Makes a fresh key pair for sealed codes (P-256; the private key stays in memory only) and
   calls `registerDrone` with the pane host's profiles, its version and the public key, which the
   module keeps as the fleet's `sealKey`. A code sealed for an earlier start cannot be opened any
   more; the module then shows `stale_key`, and the sponsor issues a new code. Sessions that ran before
   count as `exited` until it reports them again. Errors other than a refused token, an unbound
   or a retired fleet are tried again.
3. Takes the head of the event stream of the filter `flotte:jobs` without waiting, reads every
   open job, then waits for new ones after that head (long poll, 30 s). So jobs ordered while the
   drone was down or restarting are taken within seconds of its start, and none is missed between
   reading and waiting. When reading the open jobs fails (a network or kernel error), it does not
   wait after that head but sets up again 2 s later, until a read succeeds; after a refused token
   it reads the token file at once and ends when there is no new one. It reads jobs with
   `POST /v1/objects/batch`, claims each job and carries it to the pane host: start, stop, input
   (only within 30 s of the request), snapshot, wiping an agent's home, and redeeming a delivered
   code (`enroll`, below). Inputs reach it only from
   `i3cm sendkeys` with a token of the caller's own; the page shows the snapshot only. Then it
   reports the outcome; after an input it reads the screen a second later and reports it with the
   job. When its cursor is too old (`events.gone`), it sets up again the same way (head, then all
   open jobs). When the kernel has no event stream to spare
   (`events.too_many`), it reads the open jobs every 5 s until it gets one.
4. Reads the pane host's listing every 2 s and reports a session's state once it has held for 3 s,
   with a snapshot when the session waits for a person. The kernel limits reports per session; the
   drone keeps only the newest state while it waits.
5. Reads the token file again every 60 s and at once after a refused token, so a replaced token is
   taken without a restart. Replace the file atomically (write aside, then rename).

The pane host's answers are not trusted: every call has a 12 s deadline and a size limit (listing
64 KiB and 64 records, snapshot 512 KiB before cleaning), at most 4 calls run at once, and after a
failure of the pane host the drone waits 15 s. Snapshots are cleaned to the module's grammar
before they are reported.

## Delivered codes

A fleet administrator can deliver an agent's redemption code on the page "Manage fleets"
([../developer/module.md](../developer/module.md#delivering-a-code)): the page seals it for the
drone's key, and the module leaves a job `enroll`. The drone:

- takes at most one job `enroll` per 15 s for its fleet, and none while the previous redemption
  is still running; a job that comes earlier stays open and is taken in its turn (the module
  times an open one out after 10 minutes);
- hands the claimed job to one worker thread, so the drone keeps taking other jobs (`keys`,
  `screen`, `start`, `stop`) while a code is being redeemed;
- in the worker, opens the code with its private key and the agent's id, and calls the pane
  host's `redeem-code` with the agent's slot, the account's id, the code and `via` from the
  claimed job (`kernel`, or `gateway` for an account of the messaging module, which the pane host
  refuses in this version), the time the request was made and the end of its start window
  (10 s later); the call may take 45 s, as the pane host gives its enrolment tool 30 s. The pane
  host shares the drone's clock (they run on one machine): it refuses a request it takes after the
  window (`stale`), or one made before the agent was last removed (`removed`), so a request left
  over while the pane host was held is never carried out after the drone stopped waiting;
- wipes the code after the call; it is in no log line (the log names the job, the agent and the
  enrolment tool's exit code);
- reports the outcome:
  - exit 0: done;
  - exit 3 `code_expired`, 4 `host_down`, 5 `wrong_account`, 7 `not_writable`, 8 `token_lost`,
    9 `rate_limited`, any other exit (2, 6) `rejected`;
  - exit 124 (the tool was killed after 30 s), or no answer from the pane host after the request
    was sent: `redeem_timeout`. The outcome is open: the code may have been redeemed and the
    token lost, so the module drops the code and the sponsor issues a new one if needed;
  - a code it cannot open: `stale_key`;
  - the request did not reach the pane host, it answered 5xx, or it took the request too late
    (`stale`; the code was not used): `host_down`;
  - any other refusal of the pane host (4xx): `rejected`.

### Wiping a removed agent

For a job `wipe` (from `removeAgent`) the drone has the pane host remove the agent's tmux server,
home and slot; an agent the pane host does not know counts as wiped. When the pane host cannot do
it now (not reachable, held, failing with 5xx, or the drone waits 15 s after a failure of the pane
host), the job stays claimed and the drone tries again every few seconds, for up to 9 minutes
after the claim, within the time the module still takes a late report; then it reports
`host_down`. A wipe is repeated safely: the pane host removes an agent under the same lock as a
redemption, so a token a redemption wrote just before is removed with the home, and a redemption
made earlier is refused afterwards. The drone keeps such wipes only in memory: after a restart the
job ages in the kernel (`unknown`).

On SIGTERM a running redemption is abandoned: the drone does not wait, the job stays claimed and
ages in the kernel, and the pane host's enrolment tool still runs to its end (at most 30 s).

## Exit codes

| Code | Meaning |
|---|---|
| 0 | ended by SIGTERM or SIGINT (a container stop): at once, nothing to save; a job it claimed and did not report ages in the kernel |
| 2 | wrong arguments |
| 3 | no fleet: the account is bound to none (or to several and `I3CM_FLOTTE_FLEET` is missing), the fleet is bound to another drone, or it is retired (also while running) |
| 4 | no token accepted: missing or unreadable file, a file others can read, an account that is not a drone, or a token the kernel refuses (also while running, when reading the token file again brings no accepted token) |

## Image

`image/Dockerfile.drone` builds the control part, runs its unit tests and the integration tests
(drone, pane host with real tmux, kernel mock) in the build, and only then the runtime stage:

```sh
docker build -f image/Dockerfile.drone .                 # tests, then the runtime image
docker build -f image/Dockerfile.drone --target test .   # tests only
```

## Registration of panes

When the drone starts a session it passes the pane host the ids of the session and of the agent's
account (from the job it claimed; ids, no secrets). The pane host lets the agent register its pane
with its own token before the program starts; a start takes up to 25 s for that. If the agent is
not registered, the session runs anyway and the drone writes one line to its log (`not registered`
with the reason); the page shows "not registered". Give the pane host `--kernel` (or
`I3CM_FLOTTE_KERNEL`) and enrol each agent as described in [panehost.md](panehost.md). In the
example compose file both reach the kernel through the relay; `unreachable` there usually means a
wrong `KERNEL_HOST`, `KERNEL_PORT` or `KERNEL_UPSTREAM`.
