# Operator guide

The operator runs `fleetd`: the web service, its pane hosts, the password hash
and the audit log. Who may do what in the UI is in
[../tenant-admin/README.md](../tenant-admin/README.md).

| Page | Content |
|---|---|
| this page | image, install with compose, local run, upgrade, audit log, tests |
| [configuration.md](configuration.md) | every option and environment variable, defaults, fixed limits |
| [security.md](security.md) | threat model, controls, residual risks |
| [module-install.md](module-install.md) | installing the module `flotte` in the kernel: the check before, and the way back |
| [drone.md](drone.md) | the module's fleet drone, manual start (in development) |
| [panehost.md](panehost.md) | the module's pane host and its test image (in development) |

## Image

The `Dockerfile` has three stages: `base`, `test` (runs the test suite as an
unprivileged user) and `runtime` (the default). The runtime stage depends on
the test stage, so a plain build runs the tests and fails if they fail.

```sh
docker build -t fleetd:0.3.0 .      # runs the tests, then builds the runtime image
docker build --target test .        # tests only
```

One image serves both roles. By default it runs `serve` as uid 10010, listens
on port 8080 and expects the password hash at `/run/secrets/fleet_password`;
started that way on its own it is the one-process layout. The image also has a
user for the pane host (uid 10020, group 10030) with `/work` as its home. The
image's health check asks `GET /healthz` on the local port.

The image is based on `debian:trixie-slim` with `tmux` and `python3`; the
entry point is `python3 -m fleet`.

## Install with compose

`deploy/compose.yaml` is an example deployment with three containers from the
same image: the web service and two pane hosts, `alpha` and `beta`.

| | `web` | `alpha`, `beta` |
|---|---|---|
| Command | `serve` | `pane-host` |
| User | uid 10010, supplementary group 10030 | uid 10020, gid 10030 |
| Network | published port | none (`network_mode: none`) |
| Holds | audit log (volume), password hash (secret) | each its own tmux server, session programs and `/work` (tmpfs) |
| Limits | 256 MiB, 0.5 CPU, 128 processes | each 512 MiB, 1 CPU, 256 processes |

All have a read-only root file system, no capabilities and
`no-new-privileges`. The web service shares with each pane host only a 1 MiB
tmpfs volume with that pane host's Unix socket (mode 0660, group 10030; volume
mounted `nosuid,nodev,noexec`, read-only in `web`). The pane hosts share
nothing with each other.

1. Create `deploy/.env`:

   ```sh
   FLEET_IMAGE=fleetd:0.3.0
   FLEET_BIND=127.0.0.1:18820
   # optional:
   # FLEET_USER=admin
   # FLEET_ALLOWED_ORIGINS=https://fleet.example.org
   # FLEET_ALLOWED_HOSTS=fleet.example.org
   # FLEET_SECURE_COOKIE=1
   ```

2. Create the password hash and store it in `deploy/secrets/fleet_password`.
   The file must be readable by uid 10010.

   ```sh
   mkdir -p deploy/secrets
   # -t mixes the prompt and \r into the output; keep only the last line.
   docker run --rm -it fleetd:0.3.0 hash-password | tr -d '\r' | tail -n 1 > deploy/secrets/fleet_password
   sudo chown 10010 deploy/secrets/fleet_password && sudo chmod 0400 deploy/secrets/fleet_password
   ```

3. Start it:

   ```sh
   docker compose -f deploy/compose.yaml up -d
   ```

`FLEET_BIND` is the host address and port to publish. Bind to loopback or a
trusted LAN address only; the service itself speaks plain HTTP. Behind a TLS
proxy set `FLEET_SECURE_COOKIE=1`, and consider `FLEET_ALLOWED_HOSTS`.

There is no start order: the web service starts without its pane hosts and
shows each one as down until it answers. Each pane host has a health check
that connects to its socket.

**Adding a pane host.** Add a service from the `x-panehost` template, a socket
volume, a read-only mount of that volume in `web` and an entry in
`FLEET_PANE_HOSTS`, then recreate `web`. Pane hosts are fixed when the web
service starts.

Programs in the sessions have no network in this example. A pane host and all
programs in its sessions are one trust domain; run one pane host per trust
level, for example one per agent. See [security.md](security.md).

## Run locally

Requirements: Python 3.9 or later (tested with 3.13, the version in the image) and `tmux`. Run from the `product/`
directory.

```sh
umask 077
mkdir -p .run
python3 -m fleet hash-password > .run/password      # prompts for the password
python3 -m fleet serve \
  --socket "$PWD/.run/tmux.sock" \
  --password-file .run/password \
  --audit .run/audit.jsonl
```

Open `http://127.0.0.1:18820/` and sign in as `admin` with the password you
chose.

`hash-password` reads the password from the terminal without echo, or one line
from standard input when it is not a terminal. It rejects passwords shorter
than 12 characters (exit status 2) and prints a line of the form
`pbkdf2_sha256$600000$<salt hex>$<digest hex>`. The service only ever reads
this hash, never the password.

To try a separate pane host locally, start it and point the web service at its
socket under a name of your choice. Both then still run under your account, so
this shows the mechanics, not the separation.

```sh
python3 -m fleet pane-host \
  --listen "$PWD/.run/host.sock" \
  --socket "$PWD/.run/tmux.sock" &
python3 -m fleet serve \
  --pane-host main="$PWD/.run/host.sock" \
  --password-file .run/password \
  --audit .run/audit.jsonl
```

`serve` and `pane-host` exit with status 2 on a bad setting instead of
starting; the cases are listed in [configuration.md](configuration.md#start-checks).

## Upgrade from 0.2 to 0.3

Version 0.3 serves several pane hosts and is not compatible with 0.2.

1. **Configuration.** `serve --pane-host SOCKET` and `FLEET_PANE_HOST` became
   `serve --pane-host NAME=SOCKET` (repeatable) and `FLEET_PANE_HOSTS`
   (comma-separated `NAME=SOCKET`). If only the old `FLEET_PANE_HOST` is set,
   `serve` refuses to start with status 2 and the message
   `FLEET_PANE_HOST is no longer read by serve; set FLEET_PANE_HOSTS=NAME=SOCKET`.
   It does not fall back to running the sessions in its own process.
   `FLEET_PANE_HOST` remains the variable of `pane-host` (its socket path).
2. **Compose.** Take the 0.3 `deploy/compose.yaml`: one service, one socket
   volume and one mount in `web` per pane host, and `FLEET_PANE_HOSTS` for
   `web`. It has no `depends_on`.
3. **Clients.** Paths moved from `/api/sessions/{name}…` to
   `/api/hosts/{host}/sessions/{name}…`, `GET /api/profiles` is replaced by
   `GET /api/hosts`, and `GET /api/sessions` returns an object. The full list
   is in [../developer/api.md](../developer/api.md#changes-from-02-to-03).
4. **Audit log.** The file format stays; session and input records written by
   0.3 carry a `host` field.

A restart signs everyone out and voids open tickets. Sessions run in the pane
host containers; recreating those ends them.

## Audit log

The audit log is a text file with one JSON object per line, appended with
`O_APPEND`. Keys are sorted. Every record has `ts` (UTC,
`YYYY-MM-DDTHH:MM:SSZ`), `event` and `source` (peer address of the HTTP
connection).

| Event | Additional fields | Written when |
|---|---|---|
| `login` | `user` | Sign-in succeeded. |
| `login.failed` | — | Sign-in failed. Not written while the source is locked out. |
| `logout` | `user` | Sign-out. |
| `request.rejected` | `user`, `reason` (`"origin"` or `"csrf"`), `path` (cut to 200 characters) | A signed-in session sent a state-changing request with a wrong Origin or CSRF token. |
| `session.created` | `user`, `host`, `session`, `profile` | Session started. |
| `session.create_unknown` | `user`, `host`, `session`, `profile`, `error` | The pane host did not answer usably, or the call was not made because it was busy or cooling down; the session may or may not exist. |
| `session.killed` | `user`, `host`, `session` | Session ended through the API. |
| `session.kill_unknown` | `user`, `host`, `session`, `error` | The pane host did not answer usably, or the call was not made because it was busy or cooling down; the session may or may not have ended. |
| `input.attempt` | input fields (below) | A ticket was accepted; written before anything is sent. |
| `input.sent` | input fields, `after_sha256` | Text and keys were sent. |
| `input.failed` | input fields, `error`, `keys_sent` | tmux or the pane host reported an error while sending, or the pane host did not answer; `keys_sent` lists the keys accepted before it. |
| `input.rejected` | `user`, `host`, `session`, `reason` (`"ticket"` or `"exited"`) | Ticket not accepted, or the process had ended. |

`host` is the name of the pane host as configured in the web service.

Input fields: `user`, `host`, `session`, `pane`, `keys`, `before_sha256`, and
either `text` or — for input marked secret — `text_sha256`, `text_len` and
`secret: true`. `before_sha256` and `after_sha256` are SHA-256 hashes of the
visible screen before sending and about 0.3 seconds after. Screen content
itself is not written to the log.

Example:

```json
{"before_sha256": "…", "event": "input.attempt", "host": "alpha", "keys": ["Enter"], "pane": "%0", "session": "demo-1", "source": "127.0.0.1", "text": "y", "ts": "2026-01-01T12:00:00Z", "user": "admin"}
{"after_sha256": "…", "before_sha256": "…", "event": "input.sent", "host": "alpha", "keys": ["Enter"], "pane": "%0", "session": "demo-1", "source": "127.0.0.1", "text": "y", "ts": "2026-01-01T12:00:00Z", "user": "admin"}
```

An `input.attempt` without a following `input.sent` or `input.failed` means
the outcome is unknown.

The log is written by the web service. With separate pane hosts it records
what the web service intended and what the pane host answered, not what the
pane host did. `input.sent` means the pane host accepted the text and keys.
Error texts from the pane host are cut to 200 printable characters.

Each pane host keeps its own trace on standard output: one JSON line with
`ts`, `method`, `path` and `status` for every call that is not a `GET`.
Request bodies, and so input text, are not in it.

Prepare requests, read access and requests without a valid session are not
logged. The log is not rotated. It is opened for each record, so it can be
moved away while the service runs; the next record creates a new file (mode
0600). The UI shows the newest 30 records; the API returns the
newest 100.

## Running the tests

The tests run in the image build: `docker build .` runs them before the
runtime stage, and `docker build --target test .` runs only them. The CI
builds the image on every push.

The suite is `tests/test_fleet.py` (standard library `unittest`; inside the
build `python3 -m unittest -v tests.test_fleet`). The server tests start a
private tmux server on a socket in a temporary directory and are skipped when
`tmux` is not installed. They run twice: with tmux in the same process and
against a pane host behind a Unix socket. Further tests put the client in
front of a misbehaving pane host (garbage, oversized, deeply nested or
trickling answers) and run a slow pane host next to healthy ones.
