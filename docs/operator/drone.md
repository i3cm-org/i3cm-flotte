# The fleet drone (manual start)

> **In development, built against a kernel mock until kernel 0.12 provides the pane routes.**
> Nothing here is released. The drone is tested in CI between the kernel mock
> (`tests/mock-kernel/`) and a real pane host; against a real kernel it has not run yet.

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

## What it does

1. Checks its token with the kernel and finds its fleet.
2. Calls `registerDrone` with the pane host's profiles and its version. Sessions that ran before
   count as `exited` until it reports them again.
3. Waits for open jobs on the filter `flotte:jobs` (long poll, 30 s), claims each job and carries
   it to the pane host: start, stop, input (only within 30 s of the request), snapshot, wiping an
   agent's home. Then it reports the outcome. When its cursor is too old (`events.gone`), it reads
   all open jobs again.
4. Reads the pane host's listing every 2 s and reports a session's state once it has held for 3 s,
   with a snapshot when the session waits for a person. The kernel limits reports per session; the
   drone keeps only the newest state while it waits.
5. Reads the token file again every 60 s and at once after a refused token, so a replaced token is
   taken without a restart. Replace the file atomically (write aside, then rename).

The pane host's answers are not trusted: every call has a 12 s deadline and a size limit (listing
64 KiB and 64 records, snapshot 512 KiB before cleaning), at most 4 calls run at once, and after a
failure of the pane host the drone waits 15 s. Snapshots are cleaned to the module's grammar
before they are reported.

## Exit codes

| Code | Meaning |
|---|---|
| 2 | wrong arguments |
| 3 | no fleet: the account is bound to none (or to several and `I3CM_FLOTTE_FLEET` is missing), or the fleet is retired |
| 4 | no token accepted: missing or unreadable file, a file others can read, or a token the kernel refuses |

## Image

`image/Dockerfile.drone` builds the control part, runs its unit tests and the integration tests
(drone, pane host with real tmux, kernel mock) in the build, and only then the runtime stage:

```sh
docker build -f image/Dockerfile.drone .                 # tests, then the runtime image
docker build -f image/Dockerfile.drone --target test .   # tests only
```
