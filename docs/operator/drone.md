# The fleet drone (manual start)

> **Version 0.9.0, before 1.0.** The drone needs kernel 0.13.0-beta.1 or later and the module `flotte`
> 0.7.0 or later; the module takes drones from 0.7.0 on. Upgrade the drone
> after the module; when the kernel goes before the module and when after it is in the notes ([from 0.8.4](../release-notes/0.9.0.md#upgrade), [from 0.8.3](../release-notes/0.8.4.md#upgrade-from-083), [from 0.8.2](../release-notes/0.8.3.md#upgrade-from-082), [from 0.8.1](../release-notes/0.8.2.md#upgrade-from-081), [from 0.8.0](../release-notes/0.8.1.md#upgrade-from-080), [from 0.7](../release-notes/0.8.0.md#upgrade-from-07)).
> The drone is tested in CI between the kernel mock
> (`tests/mock-kernel/`) and a real pane host.

A fleet is one **drone** and one **pane host**:

- The **pane host** (`i3cm-flotte-panehost`, built with `image/Dockerfile.test`, for test
  sessions) owns the agents' homes and tmux servers and speaks only over a Unix socket
  ([panehost.md](panehost.md)).
- The **drone's control part** (`i3cm-flotte-drone`, built with `image/Dockerfile.drone`)
  talks to the kernel and to the pane host's socket. It has no port of its own.

A release carries the module's package only. **The two images are not published:** build them from
the source of the release ([With compose](#with-compose)).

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
| `I3CM_FLOTTE_RECONCILE_S` | environment | `60`: seconds between two reconciles (below); a whole number above 0, anything else means the default. Meant for tests |

Both containers share one tmpfs volume for the socket. In the images the drone runs as uid 10001
and the pane host as uid 10020; they share only group 10030, and the socket has mode 0660.

### With compose

`deploy/compose.example.yaml` runs the pane host, its relay and the drone of one fleet. It is tested
with Docker Compose.

1. Get the source of the release and build both images. The builds run the tests first and take
   several minutes:

   ```sh
   git clone --depth 1 --branch v0.9.0 https://github.com/i3cm-org/i3cm-flotte.git
   cd i3cm-flotte
   docker build -f image/Dockerfile.test -t localhost/i3cm-flotte-panehost:0.9.0 .
   docker build -f image/Dockerfile.drone -t localhost/i3cm-flotte-drone:0.9.0 .
   ```

   The compose file of the same source names these two images. The name `localhost/` keeps Docker
   from looking for them in a public registry. `PANEHOST_IMAGE` and `DRONE_IMAGE` in `.env` name
   others, for example from a registry of your own.
2. Set in `deploy/.env` `KERNEL_URL`, for the relay `KERNEL_HOST`, `KERNEL_PORT` and
   `KERNEL_UPSTREAM` ([panehost.md](panehost.md#install-with-compose)), and `FLOTTE_FLEET` when the
   drone account is bound to several fleets.
3. Put the token into `deploy/secrets/drone-token`, mode 0600 and owned by uid 10001:

   ```sh
   sudo install -D -o 10001 -m 600 /path/to/token deploy/secrets/drone-token
   ```
4. Start:

   ```sh
   docker compose -f deploy/compose.example.yaml up -d
   ```

The drone's container has a read-only root file system, no capabilities and
`no-new-privileges`; it mounts only the socket volume and reaches the kernel over the network.
It is not in the pane host's internal network: the pane host reaches only the relay, and through
it only the kernel.
After exit 3, 4 or 5 it is restarted a few times only: each needs a person. The service runs with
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
   count as `exited` until it reports them again. A module that takes no drone of this version
   any more (`flotte.drone_outdated`) ends the drone with exit code 5. Errors other than that, a
   refused token, an unbound or a retired fleet are tried again.
3. Follows **two event streams**, one per filter, each on a thread of its own: `flotte:jobs` for
   the sessions with an open job (start, stop, input, redeeming a delivered code) and `flotte:screenJobs` for the sessions with an open snapshot job. So a
   snapshot never waits for a job. For each filter it takes the head of the event stream without
   waiting, reads every session with open work, then waits for new ones after that head (long
   poll, 30 s). So jobs ordered while the drone was down or restarting are taken within seconds
   of its start, and none is missed between reading and waiting. When reading fails (a network or
   kernel error), it does not wait after that head but sets up again 2 s later, until a read
   succeeds; after a refused token it reads the token file at once and ends when there is no new
   one. When its cursor is too old (`events.gone`), it sets up again the same way. When the kernel
   has no event stream to spare (`events.too_many`), it reads the filter every 5 s until it gets
   one. A fleet needs two of the kernel's event streams.
4. Carries each job out. An event names a session; the drone reads the session with
   `POST /v1/objects/batch` and finds the job in its part (`flotte:Job` or `flotte:ScreenJob`)
   with its number (`jobSeq`, `screenSeq`). It claims the job with that number (`claimJob {job,
   seq}`; a snapshot job is not claimed), carries it to the pane host, and reports the outcome
   (`reportJob {job, part, seq, …}`). An input is typed only within 30 s of the request and
   reaches the drone only from `i3cm sendkeys` with a token of the caller's own; after an input
   the drone reads the screen a second later and reports it with the job. A snapshot is taken of
   the pane the job names.
   - **A job replaced meanwhile.** A session carries one job at a time, and a newer one (a stop
     over a start, for example) takes the older one's place. The module then answers the claim
     with `flotte.job_taken` or the report with `flotte.job_closed`. The drone reads the session
     again and carries out what is open then, at most five times in a row per session; the count
     starts anew once a claim or report at that session goes through.
   - **A version conflict.** When the kernel answers `version.changed` (the session was written
     between reading and claiming, by a state report for example), the drone reads the session
     and tries again with the same key, up to three times at once and then later, as with an object
     someone holds (below). The module reads the present version at every call.
   - An enrolment waiting for its turn is kept by session, part and number. Before the drone takes
     it up it reads the session, and drops the job without a report when the part carries another
     one by then.
   - **An object someone holds.** When the kernel answers `lock.held` or `order.retry`, someone else
     holds the session, the agent or the fleet this moment, the module's schedule for example; an
     object written again and again (`version.changed`) counts the same. The drone goes on with
     other jobs and makes the same call again, with the same key, after 1, 2 and 4 s, then every 5 s. A claim: while the job is open, an input for 20 s at most (the kernel may
     take 10 s to answer, and an input lives 30 s). A report: for 150 s; then the log says `given
     up`, and the job ends as `unknown` **although it was carried out: look into the pane before you
     repeat it**. After a report that came late the drone reports the session's state anew. For
     `order.retry` the drone's client repeats a call up to three times by itself first, which can
     take over half a minute and holds up the jobs of that event stream.
   - **A lost answer to a claim.** The kernel does not keep the answer of `claimJob` (it carries
     the input or the sealed code). When the answer gets lost on its way, the repeated claim gets
     `idempotency.secret_result`: the drone carries out a start or a stop all the same (a start only
     while the agent is not being removed), and reports
     an input or an enrolment as `not_delivered`, because it typed and redeemed nothing.
5. **Reconciles every 60 s** (`I3CM_FLOTTE_RECONCILE_S`), whatever the event streams said: it
   reads both filters whole and carries out what is open and not in hand already, so a job it
   missed waits a minute at most. Then it reads its fleet. When the fleet is marked `stopped`, it
   calls `registerDrone` again with the values of its start. That happens after an upgrade of the
   module, which stops every running fleet until its drone has registered again. A failure is
   logged once per error id and tried again at the next reconcile. Last it carries out up to five
   removals of agents ([below](#removing-an-agents-home)).
6. Reads the pane host's listing every 2 s and reports a session's state once it has held for 3 s,
   with a snapshot when the session waits for a person. The kernel limits reports per session; the
   drone keeps only the newest state while it waits.
7. Reads the token file again every 60 s and at once after a refused token, so a replaced token is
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
- hands the claimed job to one worker thread, so the drone keeps taking the other sessions' jobs
  and every snapshot while a code is being redeemed. The agent's own session takes no other job
  until the enrolment has ended (`flotte.job_pending`);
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
  - the answer to its claim got lost, so it has no code: `not_delivered`; the code is kept and can
    be delivered again;
  - the request did not reach the pane host, it answered 5xx, or it took the request too late
    (`stale`; the code was not used): `host_down`;
  - any other refusal of the pane host (4xx): `rejected`.

### Removing an agent's home

After `removeAgent` the agent's session carries work the kernel counts
([../developer/module.md](../developer/module.md#removing-an-agent)). At each reconcile the drone
takes up to five such removals, one after the other, each with a lock of its own (5 minutes;
while the round lasts, the drone refreshes all locks it holds every 4 minutes). A removal therefore begins up to 60 s after
`removeAgent`.

- **It has the pane host remove** the agent's tmux server, home and slot. An agent the pane host does
  not know counts as removed. Then it tells the module, which deletes the session and the agent.
- **When someone else holds the agent** as the drone reports the removal, it keeps its lock and reports
  again after 1, 2, 4 and 8 s. Then it leaves the removal to a later round; this counts as no failed
  attempt. It does the same when the agent is written again and again (`version.changed`), but the
  third such round of a removal, and each one after it, counts as a failed attempt, so that the reason
  gets into the failure list. A conflict of a moment does not get there.
- **When that fails** it reports the attempt to the kernel and lets go; it does not try again by
  itself. The kernel gives the removal out again after 60, 120, 240 and 480 s. After the fifth failed
  attempt, about 15 minutes, or at once when the pane host refuses the request as invalid, the
  removal stands in the kernel's **failure list** (context `flotte:jobs`), and the page "Manage
  fleets" says "Removal failed".
- **To try it again,** remove the cause, then "Try again" in the failure list. That takes the profile
  `flotte:failureAdmin` at the root room, or a tenant administrator
  ([../tenant-admin/module.md](../tenant-admin/module.md#failed-removals)).
- **No job of the agent runs beside it.** While the drone still has one in hand, a start above all,
  it leaves the removal to a later round, also when the module has given that job up meanwhile. Such
  a removal takes none of the round's five places. It
  removes a home only for a removal, never because of an answer to a job.
- **When the kernel's answer to the request for the lock gets lost,** the lock stands and nobody uses it.
  It runs out after 5 minutes and counts as an attempt, although nothing was tried.
- **When the drone ends** in the middle of a removal, the lock of that removal runs out and counts as
  an attempt. The locks of removals it had left for a later round, 20 at most, it gives back first,
  for 5 seconds at most. A drone that is killed or crashes gives nothing back: each of those locks
  then counts as an attempt too. A removal is repeated safely: the pane host removes an agent under the same lock as a redemption,
  so a token a redemption wrote just before is removed with the home, and a redemption made
  earlier is refused afterwards.

**Before it removes anything** the module asks whether something still points to the agent, and refuses `removeAgent` then
([../tenant-admin/module.md](../tenant-admin/module.md#before-an-agent-or-an-account-goes)). So `object.referenced` in the table below is
rare: something was made after that, or the agent was removed anyway.

**"removal waiting since …"** as a task at an agent means that a removal has waited for 30 minutes
and no failure says why. The drone is not at it: it does not run, it is paused in the kernel, it
does not reach the kernel, or it ends in the middle of each removal. Look at the fleet on the page
"Manage fleets" and at the drone's log.

| Message in the failure list | Look at |
|---|---|
| `pane host unreachable` | the pane host runs, and the drone reaches its socket; a removal that takes longer than 12 s counts as this too, and the next attempt finds the home gone |
| `pane host could not remove the home` | the pane host's log: the file system of the homes, or tmux |
| `pane host refused the removal` | versions of drone and pane host that do not fit together |
| `module refused the report (grant.beyond_own)` | the home is gone, the kernel or the module refused to delete the session; the error id in brackets is the reason. A drone before 0.8.1 leaves it out, and so does this one when the answer has none; its log says more |
| `module refused the report (object.referenced)` | the home is gone, but something else still points to the agent, its session, its snapshot or its room. The drone cannot clear that: a tenant administrator [finds the reference](../tenant-admin/module.md#failed-removals), then "Try again" |
| `module refused the report (tasks.part_reserved)` | the home is gone, but a task of another module hangs at the agent, its session, its snapshot or its room, and the module `tasks` lets only that module take it off ([what to do](../tenant-admin/module.md#failed-removals)) |
| `module refused the report (flotte.foreign_type)` | the home is gone, but a type of another module hangs at the agent, its session, its snapshot or its fleet, so the module cannot tell for sure what belongs to it. A tenant administrator [takes it off](../tenant-admin/module.md#types-of-other-modules-at-fleets-and-agents), then "Try again" |
| `module refused the report (version.changed)` | the home is gone, but for minutes something kept writing the agent, its session or its fleet each time the drone reported: look for a program that writes there all the time |
| `the lock expired before the work was done` | the drone ended or hung during the removal |

**A fleet whose drone never comes back** keeps its agents `removing`: nobody else can say that the
homes are gone. The failure cannot be discarded either. A drone 0.7.0 started for that fleet, with a
pane host that knows no such agents, ends them.

> **This deletes the agents without removing any home.** A pane host that does not know an agent
> answers so, and the drone reports the removal as done. The homes on the old host stay, with the
> agents' tokens in them. Do this only when the old host is gone for good, or remove the homes there
> by hand. End the tokens of accounts the module did not make: those accounts stay active.

On SIGTERM the drone first makes the reports it still remembers, for 5 seconds at most together with
the locks it gives back. A running redemption is abandoned: the drone does not wait, the job stays claimed and
ages in the kernel, and the pane host's enrolment tool still runs to its end (at most 30 s).

## A drone taken off its fleet

`unbindDrone`, or another drone bound to the fleet, takes the drone's rights. It runs on, and so do the sessions in the pane host.

- The kernel no longer knows the fleet's filters for it (`filter.unknown`). The drone writes that once for jobs and once for snapshots, and looks again after
  2, 4, 8 and 16 seconds, then every 30. Meanwhile it reports nothing. The same happens while the module is switched off.
- **Bound again,** it needs no restart: it sees the filters within 30 seconds, writes `events of … again`, registers the fleet and is as quick as before. With
  `sessionsExited` in the answer of `unbindDrone`, the sessions that still run show as running again once it has reported them.
- **Not to be bound again:** stop the drone and the pane host; that ends the programs that still run. The homes stay in the pane host's volume, with the agents' tokens in them.
- **Started while it is bound to no fleet,** it ends with exit code 3.

## Exit codes

| Code | Meaning |
|---|---|
| 0 | ended by SIGTERM or SIGINT (a container stop): at once, but for the locks of removals it left for a later round, which it gives back, and the reports it still remembers (5 seconds at most); a job it claimed and did not report ages in the kernel |
| 2 | wrong arguments |
| 3 | no fleet: the account is bound to none (or to several and `I3CM_FLOTTE_FLEET` is missing), the fleet is bound to another drone, or it is retired (also while running) |
| 4 | no token accepted: missing or unreadable file, a file others can read, an account that is not a drone, or a token the kernel refuses (also while running, when reading the token file again brings no accepted token) |
| 5 | the module takes no drone of this version any more: it answered `409 flotte.drone_outdated`, to `registerDrone` at the start or to any later call. The drone is older than the module's protocol; run a drone of 0.7.0 or later, best of the module's version |

## Image

`image/Dockerfile.drone` builds the control part, runs its unit tests and the integration tests
(drone, pane host with real tmux, kernel mock) in the build, and only then the runtime stage:

```sh
docker build -f image/Dockerfile.drone -t localhost/i3cm-flotte-drone:0.9.0 .   # tests, then the runtime image
docker build -f image/Dockerfile.drone --target test .                          # tests only
docker build -f image/Dockerfile.drone --target lint .                          # format and clippy, as in the CI
```

## Registration of panes

When the drone starts a session it passes the pane host the ids of the session and of the agent's
account (from the job it claimed; ids, no secrets). The pane host lets the agent register its pane
with its own token before the program starts; a start takes up to 25 s for that. While someone holds the
session the reason is `pending`: the registration goes on beside the program for about two minutes. If the agent is
not registered, the session runs anyway and the drone writes one line to its log (`not registered`
with the reason); the page shows "not registered". Give the pane host `--kernel` (or
`I3CM_FLOTTE_KERNEL`) and enrol each agent as described in [panehost.md](panehost.md). In the
example compose file both reach the kernel through the relay; `unreachable` there usually means a
wrong `KERNEL_HOST`, `KERNEL_PORT` or `KERNEL_UPSTREAM`.
