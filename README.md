# i3cm-flotte

**i3cm brings agentic work to systems of record.** AI agents are fast, flexible and productive. Business software has to be traceable, true to its data and reliable. i3cm joins the two. Every change is a transaction and creates a new version, nothing is overwritten, and every state can be traced and restored. That makes it safe to let agents work directly on the data a business depends on. The same base scales from one person's knowledge store to replacing an ERP.

**Agents work the way they already do.** Today's agents are at home with Unix tools and file systems: `ls`, `cat`, `grep`, `find`, editors and pipes. i3cm meets them there instead of inventing a protocol of their own. The data appears as a file system, and Unix tools read and write it, with the same rights and the same versioning as the API. Agents need no adapter and no training on a new interface, so they work at full speed; our current tests confirm this.

**From notes to an application — if you want one.** Agents like to work in plain Markdown files: notes, decisions, task lists. In i3cm such a working folder is data from the first line — every file is an object with a type and a history — and it can stay that way: flexible, changed by agents and people as the work requires. When a way of working has proven itself, it can be turned into an application with rights, checks and a user interface, while the files remain the same objects. An existing wiki is brought in with one tool, and a mere pile of documents is first turned into such a wiki the way agents already do well.

**Quickstart.** One command starts i3cm on your machine: `podman run --rm -it -v $XDG_RUNTIME_DIR/podman/podman.sock:/run/podman.sock ghcr.io/i3cm-org/i3cm-start:<version> up single`. Details, Docker, macOS and Windows, and the start prompts for agents are in [i3cm-start](https://github.com/i3cm-org/i3cm-start) ([start prompts](https://github.com/i3cm-org/i3cm-start/tree/main/prompts)).

**Under heavy development.** i3cm is young and moves fast. Interfaces, data formats and module contracts are not stable yet, and by design they will change until 1.0. Pin exact versions and expect breaking changes.

**Built with agentic software engineering.** Agents write most of the code, tests and documentation. People set the direction, make the decisions and are responsible for the result. Agents built on other models than the one that wrote a change review it, and every design decision is recorded.

**Free as a base, open for business.** We believe that base software like this should be free: it opens up many possibilities and leaves users in control of their own systems. That is why i3cm is open source under Apache-2.0. We invite everyone to contribute general-purpose modules as open source too, and we also want specialised software on top of i3cm to be offered under commercial licenses. Apache-2.0 allows both, and its explicit patent grant protects everyone who uses or contributes to i3cm.

**Contributions welcome.** Ideas, questions, bug reports and code are all welcome. Topics where help is especially wanted are collected in the [Discussions](https://github.com/i3cm-org/i3cm-base/discussions). The [documentation](https://github.com/i3cm-org/i3cm-base/tree/main/docs) explains the concepts.

**This repository** is the `flotte` module of [i3cm](https://github.com/i3cm-org/i3cm-base). Modules bring the business functions, such as tasks, documents and mail. The kernel provides objects, versions, rights and the interfaces for people and agents.

## fleetd

`fleetd` is a small web service for watching and steering command-line
programs — typically AI coding agents — that run in tmux sessions. It shows
every session it owns in a browser, flags sessions that appear to wait at a
trust or sign-in prompt, and lets one signed-in person send input to a pane
after an explicit preview and confirmation. Every input is written to an audit
log.

Version 0.3.0 is an early stage: it starts sessions only from a fixed list of
built-in profiles (one of them, `shell`, is an interactive shell) and has a
single user. See [Limitations](#limitations).

The built-in sign-in, storage and web interface are transitional: `fleetd` is
being turned into a module of i3cm, which will provide sign-in, rights, audit
and the user interface.

- Python 3.9 or later, standard library only; the only runtime dependency is `tmux`.
- The browser view uses a vendored copy of xterm.js as a read-only terminal.
- `fleetd` talks only to its own tmux server, on a dedicated socket and with
  its own tmux configuration, never to the default tmux server of the account.

The command is `python3 -m fleet`, with three subcommands: `hash-password`,
`serve` (the web service) and `pane-host`.

## Two parts

- The **web service** (`serve`) holds the sign-in, the audit log and the
  password hash, and serves the browser.
- A **pane host** owns one tmux server and the programs in its sessions.

They can run in two layouts:

- **One process.** Without `--pane-host`, `serve` runs tmux itself, as a
  single pane host called `local`. Session programs then run under the same
  account as the web service. Simple, for trying it out.
- **Separate pane hosts.** `python3 -m fleet pane-host` runs tmux and the
  session programs and listens on a Unix socket. `serve --pane-host
  NAME=SOCKET` (repeatable) talks to any number of them and runs no tmux
  itself. A session is identified by pane host and name. The example compose
  file runs the web service and two pane hosts in three containers, the pane
  hosts without network.

Version 0.3 changed the HTTP API; see the migration note in
[docs/api.md](docs/api.md).

Further reading: [docs/security.md](docs/security.md) (threat model and
controls), [docs/api.md](docs/api.md) (HTTP API).

## Quick start

### Run locally

Requirements: Python 3 and `tmux`. Run from this directory.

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
than 12 characters and prints a line of the form
`pbkdf2_sha256$600000$<salt hex>$<digest hex>`. The service only ever reads
this hash, never the password.

`serve` exits with status 2 if the password file cannot be read, does not hold
such a hash, if `--socket` (one-process layout) is not an absolute path, or if
a pane host entry is malformed (see [Configuration](#configuration)).

To try a separate pane host locally, start it and point the web service at
its socket under a name of your choice. Both then still run under your
account, so this shows the mechanics, not the separation.

```sh
python3 -m fleet pane-host \
  --listen "$PWD/.run/host.sock" \
  --socket "$PWD/.run/tmux.sock" &
python3 -m fleet serve \
  --pane-host main="$PWD/.run/host.sock" \
  --password-file .run/password \
  --audit .run/audit.jsonl
```

### Container

The `Dockerfile` has three stages: `base`, `test` (runs the test suite as an
unprivileged user) and `runtime` (the default). The runtime stage depends on
the test stage, so a plain build runs the tests and fails if they fail.

```sh
docker build -t fleetd:0.3.0 .      # runs the tests, then builds the runtime image
docker build --target test .        # tests only
```

One image serves both roles. By default it runs `serve` as uid 10010, listens
on port 8080 and expects the password hash at `/run/secrets/fleet_password`;
started that way on its own it is the one-process layout. The image also has
a user for the pane host (uid 10020, group 10030) with `/work` as its home.

### Compose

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

There is no start order: the web service starts without its pane hosts and
shows each one as down until it answers. To add a pane host, add a service, a
socket volume, a mount in `web` and an entry in `FLEET_PANE_HOSTS`.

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

Programs in the sessions have no network in this example. A pane host and
all programs in its sessions are one trust domain; run one pane host per
trust level, for example one per agent. See
[docs/security.md](docs/security.md).

## Configuration

`python3 -m fleet serve` takes these options. A flag overrides its environment
variable. For `--allowed-origin` and `--allowed-host`, flag values are added
to those from the environment; `--pane-host` flags replace
`FLEET_PANE_HOSTS`.

| Flag | Environment variable | Default | Meaning |
|---|---|---|---|
| `--host` | `FLEET_HOST` | `127.0.0.1` | Address to listen on. |
| `--port` | `FLEET_PORT` | `18820` | TCP port. |
| `--pane-host NAME=SOCKET` (repeatable) | `FLEET_PANE_HOSTS` (comma-separated `NAME=SOCKET`) | none | A separate pane host: a name matching `[a-z0-9][a-z0-9-]{0,39}` and the absolute path of its Unix socket. Names must be unique, and so must sockets (after resolving symbolic links). If any is given, the web service runs no tmux itself and ignores `--socket` and `--work-dir`. Without any, there is one pane host named `local`. |
| `--socket` | `FLEET_TMUX_SOCKET` | `/run/fleet/tmux.sock` | One-process layout: absolute path of the tmux socket fleetd owns. Its directory is created with mode 0700 if missing. |
| `--user` | `FLEET_USER` | `admin` | Name of the single user. |
| `--password-file` | `FLEET_PASSWORD_FILE` | `/etc/fleet/password` | File with the hash printed by `hash-password`. Checked at start. |
| `--audit` | `FLEET_AUDIT` | `/var/lib/fleet/audit.jsonl` | Audit log file; its directory is created at start, the file (mode 0600) at the first event. |
| `--work-dir` | `FLEET_WORK_DIR` | unset | One-process layout: working directory for new sessions. Unset: tmux's default. |
| `--static` | `FLEET_STATIC` | `static/` next to the `fleet` package | Directory with the web UI files. |
| `--secure-cookie` / `--no-secure-cookie` | `FLEET_SECURE_COOKIE=1` | off | Mark the session cookie `Secure` and name it `__Host-fleet_sid` instead of `fleet_sid`. Set this behind a TLS proxy; browsers accept such a cookie only over HTTPS. |
| `--allowed-origin` (repeatable) | `FLEET_ALLOWED_ORIGINS` (comma-separated) | none | Extra `Origin` values accepted for state-changing requests, for example the public URL of a reverse proxy that rewrites `Host`. |
| `--allowed-host` (repeatable) | `FLEET_ALLOWED_HOSTS` (comma-separated) | none: any | `Host` header values to serve, compared exactly; browsers omit the default port (80/443) and include any other. Other requests get 421, except `/healthz`. |

`python3 -m fleet pane-host` takes:

| Flag | Environment variable | Default | Meaning |
|---|---|---|---|
| `--listen` | `FLEET_PANE_HOST` | `/run/fleet-host/host.sock` | Absolute path of the Unix socket to listen on. An existing file at that path is replaced; the socket gets mode 0660. |
| `--socket` | `FLEET_TMUX_SOCKET` | `/run/fleet/tmux.sock` | Absolute path of the tmux socket. Its directory is created with mode 0700 if missing. |
| `--work-dir` | `FLEET_WORK_DIR` | unset | Working directory for new sessions. Unset: tmux's default. |

The pane host does not authenticate its client. Who may use it is decided by
the file mode of its socket: the owner and one group.

The runtime image presets `FLEET_HOST=0.0.0.0`, `FLEET_PORT=8080`,
`FLEET_TMUX_SOCKET=/run/fleet/tmux.sock`, `FLEET_AUDIT=/var/lib/fleet/audit.jsonl`,
`FLEET_WORK_DIR=/home/fleet/work`, `FLEET_PASSWORD_FILE=/run/secrets/fleet_password`
and `FLEET_STATIC=/opt/fleet/static`. The compose file sets
`FLEET_PANE_HOSTS` for the web service, and `FLEET_PANE_HOST` and
`FLEET_WORK_DIR=/work` for each pane host.

Note the two variables: `FLEET_PANE_HOSTS` (list of `NAME=SOCKET`) is read by
`serve`, `FLEET_PANE_HOST` (one socket path) by `pane-host`.

Fixed values in this version:

| What | Value |
|---|---|
| Browser session lifetime | 8 hours |
| Approval ticket lifetime | 120 seconds |
| Sign-in lock-out | 5 failures per source address, or 50 in total, within 60 seconds |
| Sessions | at most 8 per pane host |
| New pane size | 120×36 |
| Request body | at most 64 KiB |
| Concurrent connections to the web service | at most 64; further connections get an empty 503 |
| Socket timeout per connection | 15 seconds |
| Concurrent connections to the pane host | at most 16; further connections are closed |
| One call to a pane host | 12 seconds in total; answers at most 64 KiB (512 KiB for a screen capture) |
| Calls in flight per pane host | at most 4; further calls fail at once |
| Cool-down after a pane host failed to answer | 15 seconds, during which calls to it fail at once |
| Waiting for pane hosts in list requests | 3 seconds; slower ones are left out and reported as `slow` |
| Sessions read per pane host | at most 16 |
| Preview line | cut to 300 characters |
| One tmux call | 3 seconds |

## Profiles

A session is started from a named profile, never from a command supplied by
the client. The profiles are built in:

| Profile | Command |
|---|---|
| `shell` | Interactive `bash` without rc files. |
| `clock` | Prints the UTC time every second. |
| `demo-agent` | A stand-in for an agent CLI: asks "Do you trust this folder? [y/N]"; after `y` it echoes each line until `quit`, any other answer ends it with "Not trusted". |

There is no option to add profiles at run time. They are defined in
`DEFAULT_PROFILES` in `fleet/panehost.py`. Profiles and the session limit
belong to the pane host: the web service passes only a session name and a
profile name, never a command line, and the pane host checks both again. The
web service asks each pane host for its profiles.

Session names must match `[a-z0-9][a-z0-9-]{0,39}` and are unique per pane
host; the same name on two pane hosts is two sessions. Sessions on a tmux
server whose names do not match are not listed and cannot be addressed. When
the process of a session ends, its pane stays visible (state `exited`) until
the session is ended in the UI.

The tmux server is started with `fleet/tmux.conf` (`-f`); the account's own
tmux configuration is not read.

## The view

The session list refreshes every 2 seconds and shows, for each session, its
pane host, a state badge and the last 8 lines of the visible screen. Pane
hosts are asked in parallel; one that does not answer in time or fails is
named in a "Not answering" line, and its sessions are missing from the list
until it answers again. New sessions are started on the pane host picked in
the chooser, with one of that pane host's profiles. The detail view
redraws the selected pane about every 0.7 seconds in a terminal widget with
keyboard input and links disabled. Of the escape sequences in the pane, only
colours and text attributes (SGR) are passed to the browser.

The state is one of:

| State | Meaning |
|---|---|
| `running` | The process is alive and no pattern matched. |
| `trust_prompt` | The last three non-empty lines of the visible screen contain a known folder-trust question. |
| `auth_prompt` | The same lines contain a known sign-in prompt. |
| `exited` | The process in the pane has ended. |

The state is a hint for the person watching. `fleetd` never sends a key on its
own.

## How input works

Typing into the terminal view does nothing. Input takes two steps:

1. **Prepare.** You enter text and choose named keys to send after it. The
   server validates the input, refuses if the process has ended, and returns a
   one-time approval ticket together with the input exactly as it will be
   sent.
2. **Confirm.** The UI shows target session, pane host and pane, text and keys; invisible
   and direction-changing characters are shown as `\u` escapes. On "Send now"
   it posts the ticket with the same input. The server accepts the ticket only
   once, only within 120 seconds, only from the browser session that prepared
   it, and only for the same pane and the same input. It then writes an
   `input.attempt` audit record, sends the text literally
   (`tmux send-keys -l`) followed by the keys, and writes `input.sent`.

Rules for input:

- Text: at most 4096 characters, no control characters (no line breaks, tabs
  or escape characters). Control input goes only through the key list.
- Keys: at most 8 of `Enter`, `Escape`, `Tab`, `BSpace`, `Up`, `Down`, `Left`,
  `Right`, `Space`, `C-c`, `C-d`.
- **Secret**: with "Contains a secret" ticked, the audit log keeps only the
  length and the SHA-256 of the text, and the confirmation shows only its
  length.

A ticket is tied to the pane it was prepared for: the pane host, the tmux
server process, the session id and creation time, and the pane id. A session
that was ended and started again under the same name is a different target,
and so is a session of the same name on another pane host.

A ticket is consumed by the first confirm attempt that passes input validation
and presents it, whether or not that attempt succeeds; a request rejected as
`input.invalid` (400) leaves the ticket unused. If the audit log cannot be written, nothing is sent
(503 `audit.unavailable`).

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

Input fields: `user`, `host`, `session`, `pane`, `keys`, `before_sha256`, and either
`text` or — for input marked secret — `text_sha256`, `text_len` and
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
logged. The log is not rotated. The UI shows the newest 30 records; the API
returns the newest 100.

## Running the tests

```sh
python3 -m unittest -v tests.test_fleet
```

The server tests start a private tmux server on a socket in a temporary
directory and are skipped when `tmux` is not installed. They run twice: with
tmux in the same process and against a pane host behind a Unix socket.
Further tests put the client in front of a misbehaving pane host (garbage,
oversized, deeply nested or trickling answers) and run a slow pane host next
to healthy ones. The container build runs the
same suite.

## Limitations

- **State detection is a hint.** It is a text-pattern match over the last
  three non-empty lines of the visible screen. It can lag behind the pane by
  one polling interval, misses prompts whose wording is not in the pattern
  list, is broken across lines or sits further up, and any program can print
  text that matches.
- **Polling view, no live stream.** The UI fetches snapshots of the visible
  screen. Output between two snapshots can be missed, and there is no
  scrollback.
- **Single user.** One user name and one password hash; no roles.
- **Fixed profiles.** Sessions start only from the built-in profile list.
  Starting real agent CLIs is not part of this version.
- **No TLS in the service.** Run it behind a TLS-terminating proxy or on a
  trusted LAN or loopback only.
- **In-memory browser sessions and tickets.** A restart of the web service
  signs everyone out and voids open tickets. The tmux sessions live where the
  tmux server runs — in the example compose deployment in the pane host
  containers — and end with it.
- **A pane host is one trust domain.** The pane host and all programs in its
  sessions run under one uid. A program in a session can type into the other
  sessions of the same pane host without ticket or audit record, start and
  end sessions, or replace the pane host's socket and give the web service
  false answers. Run one pane host per trust level. See
  [docs/security.md](docs/security.md).
- **Pane hosts are fixed at start.** They are given on the command line or in
  the environment; adding one means restarting the web service.
- **A pane host that does not answer disappears from the list.** Its sessions
  are not shown while it is `slow` or `down`, and after a failure the web
  service does not ask it again for 15 seconds.
- **In the one-process layout there is no separation.** Session programs then
  also reach the audit file, the password hash and the web service itself.
- **No network for session programs in the example compose file.** Programs
  that need the network do not work there as it is.
- **The confirmation is two steps, not proof of a human.** Whoever holds the
  session cookie can perform both.
- **Input text is logged in clear unless marked secret.** A secret still
  passes through the pane host in clear and may be echoed on the pane's
  screen.
- **Behind a proxy, `source` is the proxy's address.** Forwarding headers are
  not evaluated; the per-source sign-in lock-out then applies to all clients
  together.
- **The audit log grows without bound.**

## License

Apache-2.0; see [LICENSE](LICENSE). Source files carry
`SPDX-License-Identifier: Apache-2.0`; the vendored xterm.js keeps its MIT licence.

The vendored xterm.js in `static/vendor/xterm/` is licensed under the MIT
license; see `static/vendor/xterm/LICENSE`.
