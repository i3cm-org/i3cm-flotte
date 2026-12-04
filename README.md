# fleetd

`fleetd` is a small web service for watching and steering command-line
programs — typically AI coding agents — that run in tmux sessions. It shows
every session it owns in a browser, flags sessions that appear to wait at a
trust or sign-in prompt, and lets one signed-in person send input to a pane
after an explicit preview and confirmation. Every input is written to an audit
log.

Version 0.1.1 is an early stage: it starts sessions only from a fixed list of
harmless profiles and has a single user. See [Limitations](#limitations).

- Python 3, standard library only; the only runtime dependency is `tmux`.
- The browser view uses a vendored copy of xterm.js as a read-only terminal.
- `fleetd` talks only to its own tmux server, on a dedicated socket and with
  its own tmux configuration, never to the default tmux server of the account.

The command is `python3 -m fleet`.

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
such a hash, or if `--socket` is not an absolute path.

### Container

The `Dockerfile` has three stages: `base`, `test` (runs the test suite as an
unprivileged user) and `runtime` (the default). The runtime stage depends on
the test stage, so a plain build runs the tests and fails if they fail.

```sh
docker build -t fleetd:0.1.1 .      # runs the tests, then builds the runtime image
docker build --target test .        # tests only
```

The runtime image runs as uid 10010, listens on port 8080 and expects the
password hash at `/run/secrets/fleet_password`.

### Compose

`deploy/compose.yaml` is an example deployment with a read-only root file
system.

1. Create `deploy/.env`:

   ```sh
   FLEET_IMAGE=fleetd:0.1.1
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
   docker run --rm -it fleetd:0.1.1 hash-password
   ```

3. Start it:

   ```sh
   docker compose -f deploy/compose.yaml up -d
   ```

`FLEET_BIND` is the host address and port to publish. Bind to loopback or a
trusted LAN address only; the service itself speaks plain HTTP. Behind a TLS
proxy set `FLEET_SECURE_COOKIE=1`, and consider `FLEET_ALLOWED_HOSTS`.

## Configuration

`python3 -m fleet serve` takes these options. A flag overrides its environment
variable; for the two list options, flag values are added to those from the
environment.

| Flag | Environment variable | Default | Meaning |
|---|---|---|---|
| `--host` | `FLEET_HOST` | `127.0.0.1` | Address to listen on. |
| `--port` | `FLEET_PORT` | `18820` | TCP port. |
| `--socket` | `FLEET_TMUX_SOCKET` | `/run/fleet/tmux.sock` | Absolute path of the tmux socket fleetd owns. Its directory is created with mode 0700 if missing. |
| `--user` | `FLEET_USER` | `admin` | Name of the single user. |
| `--password-file` | `FLEET_PASSWORD_FILE` | `/etc/fleet/password` | File with the hash printed by `hash-password`. Checked at start. |
| `--audit` | `FLEET_AUDIT` | `/var/lib/fleet/audit.jsonl` | Audit log file; its directory is created at start, the file (mode 0600) at the first event. |
| `--work-dir` | `FLEET_WORK_DIR` | unset | Working directory for new sessions. Unset: tmux's default. |
| `--static` | `FLEET_STATIC` | `static/` next to the `fleet` package | Directory with the web UI files. |
| `--secure-cookie` / `--no-secure-cookie` | `FLEET_SECURE_COOKIE=1` | off | Mark the session cookie `Secure` and name it `__Host-fleet_sid` instead of `fleet_sid`. Set this behind a TLS proxy; browsers accept such a cookie only over HTTPS. |
| `--allowed-origin` (repeatable) | `FLEET_ALLOWED_ORIGINS` (comma-separated) | none | Extra `Origin` values accepted for state-changing requests, for example the public URL of a reverse proxy that rewrites `Host`. |
| `--allowed-host` (repeatable) | `FLEET_ALLOWED_HOSTS` (comma-separated) | none: any | `Host` header values to serve, compared exactly; browsers omit the default port (80/443) and include any other. Other requests get 421, except `/healthz`. |

The runtime image presets `FLEET_HOST=0.0.0.0`, `FLEET_PORT=8080`,
`FLEET_TMUX_SOCKET=/run/fleet/tmux.sock`, `FLEET_AUDIT=/var/lib/fleet/audit.jsonl`,
`FLEET_WORK_DIR=/home/fleet/work`, `FLEET_PASSWORD_FILE=/run/secrets/fleet_password`
and `FLEET_STATIC=/opt/fleet/static`.

Fixed values in this version:

| What | Value |
|---|---|
| Browser session lifetime | 8 hours |
| Approval ticket lifetime | 120 seconds |
| Sign-in lock-out | 5 failures per source address, or 50 in total, within 60 seconds |
| Sessions | at most 8 |
| New pane size | 120×36 |
| Request body | at most 64 KiB |
| Concurrent connections | at most 64; further connections get an empty 503 |
| Socket timeout per connection | 15 seconds |

## Profiles

A session is started from a named profile, never from a command supplied by
the client. The profiles are built in:

| Profile | Command |
|---|---|
| `shell` | Interactive `bash` without rc files. |
| `clock` | Prints the UTC time every second. |
| `demo-agent` | A stand-in for an agent CLI: asks "Do you trust this folder? [y/N]", then echoes each line; `quit` ends it. |

There is no option to add profiles at run time. They are defined in
`DEFAULT_PROFILES` in `fleet/server.py`.

Session names must match `[a-z0-9][a-z0-9-]{0,39}`. Sessions on the tmux
server whose names do not match are not listed and cannot be addressed. When
the process of a session ends, its pane stays visible (state `exited`) until
the session is ended in the UI.

The tmux server is started with `fleet/tmux.conf` (`-f`); the account's own
tmux configuration is not read.

## The view

The session list refreshes every 2 seconds and shows, for each session, a
state badge and the last 8 lines of the visible screen. The detail view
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
2. **Confirm.** The UI shows target session and pane, text and keys; invisible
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

A ticket is tied to the pane it was prepared for: the tmux server process, the
session id and creation time, and the pane id. A session that was ended and
started again under the same name is a different target.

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
| `session.created` | `user`, `session`, `profile` | Session started. |
| `session.killed` | `user`, `session` | Session ended through the API. |
| `input.attempt` | input fields (below) | A ticket was accepted; written before anything is sent. |
| `input.sent` | input fields, `after_sha256` | Text and keys were sent. |
| `input.failed` | input fields, `error`, `keys_sent` | tmux reported an error while sending; `keys_sent` lists the keys that went out before it. |
| `input.rejected` | `user`, `session`, `reason` (`"ticket"` or `"exited"`) | Ticket not accepted, or the process had ended. |

Input fields: `user`, `session`, `pane`, `keys`, `before_sha256`, and either
`text` or — for input marked secret — `text_sha256`, `text_len` and
`secret: true`. `before_sha256` and `after_sha256` are SHA-256 hashes of the
visible screen before sending and about 0.3 seconds after. Screen content
itself is not written to the log.

Example:

```json
{"before_sha256": "…", "event": "input.attempt", "keys": ["Enter"], "pane": "%0", "session": "demo-1", "source": "127.0.0.1", "text": "y", "ts": "2026-01-01T12:00:00Z", "user": "admin"}
{"after_sha256": "…", "before_sha256": "…", "event": "input.sent", "keys": ["Enter"], "pane": "%0", "session": "demo-1", "source": "127.0.0.1", "text": "y", "ts": "2026-01-01T12:00:00Z", "user": "admin"}
```

An `input.attempt` without a following `input.sent` or `input.failed` means
the outcome is unknown.

Prepare requests, read access and requests without a valid session are not
logged. The log is not rotated. The UI shows the newest 30 records; the API
returns the newest 100.

## Running the tests

```sh
python3 -m unittest -v tests.test_fleet
```

The server tests start a private tmux server on a socket in a temporary
directory and are skipped when `tmux` is not installed. The container build
runs the same suite.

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
- **In-memory browser sessions and tickets.** A restart signs everyone out and
  voids open tickets. In the example compose deployment the tmux server runs
  inside the container, so the tmux sessions end with the container as well.
- **One account for everything.** Processes in the sessions run under the
  same uid as `fleetd`, in the same container. They can reach the tmux socket
  (and so each other's panes), the audit file and the password hash. See
  [docs/security.md](docs/security.md).
- **The confirmation is two steps, not proof of a human.** Whoever holds the
  session cookie can perform both.
- **Input text is logged in clear unless marked secret.** A secret typed into
  a pane may also be echoed on its screen.
- **Behind a proxy, `source` is the proxy's address.** Forwarding headers are
  not evaluated; the per-source sign-in lock-out then applies to all clients
  together.
- **The audit log grows without bound.**

## License

Apache-2.0; see [LICENSE](LICENSE). Source files carry
`SPDX-License-Identifier: Apache-2.0`.

The vendored xterm.js in `static/vendor/xterm/` is licensed under the MIT
license; see `static/vendor/xterm/LICENSE`.
