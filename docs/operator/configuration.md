# Configuration

Every setting of `fleetd` 0.3.0, where it comes from and its default. Settings
come from command-line options or environment variables; there is no
configuration file.

The command is `python3 -m fleet` with three subcommands:

| Subcommand | Does |
|---|---|
| `hash-password` | Reads a password and prints its hash for the password file. No options. |
| `serve` | Runs the web service. |
| `pane-host` | Runs a pane host: tmux and the session programs, behind a Unix socket. |

## serve

A flag overrides its environment variable. For `--allowed-origin` and
`--allowed-host`, flag values are added to those from the environment;
`--pane-host` flags replace `FLEET_PANE_HOSTS`.

| Flag | Environment variable | Default | Meaning |
|---|---|---|---|
| `--host` | `FLEET_HOST` | `127.0.0.1` | Address to listen on. |
| `--port` | `FLEET_PORT` | `18820` | TCP port. Must be an integer; a non-integer `FLEET_PORT` currently stops `serve` with a Python traceback and exit status 1 (a non-integer `--port` gives status 2). |
| `--pane-host NAME=SOCKET` (repeatable) | `FLEET_PANE_HOSTS` (comma-separated `NAME=SOCKET`) | none | A separate pane host: a name matching `[a-z0-9][a-z0-9-]{0,39}` and the absolute path of its Unix socket. Names must be unique, and so must sockets (after resolving symbolic links). If any is given, the web service runs no tmux itself and ignores `--socket` and `--work-dir`. Without any, there is one pane host named `local`. |
| `--socket` | `FLEET_TMUX_SOCKET` | `/run/fleet/tmux.sock` | One-process layout: absolute path of the tmux socket fleetd owns. Its directory is created with mode 0700 if missing. |
| `--user` | `FLEET_USER` | `admin` | Name of the single user. |
| `--password-file` | `FLEET_PASSWORD_FILE` | `/etc/fleet/password` | File with the hash printed by `hash-password`. Checked at start. |
| `--audit` | `FLEET_AUDIT` | `/var/lib/fleet/audit.jsonl` | Audit log file; its directory is created at start, the file (mode 0600) at the first event. |
| `--work-dir` | `FLEET_WORK_DIR` | unset | One-process layout: working directory for new sessions. Unset: tmux's default. |
| `--static` | `FLEET_STATIC` | `static/` next to the `fleet` package | Directory with the web UI files. |
| `--secure-cookie` / `--no-secure-cookie` | `FLEET_SECURE_COOKIE=1` | off | Mark the session cookie `Secure` and name it `__Host-fleet_sid` instead of `fleet_sid`. Set this behind a TLS proxy; browsers accept such a cookie only over HTTPS. Only the exact value `1` turns it on; any other value (also `true` or `yes`) leaves it off without a warning — the one exception to the rule below. |
| `--allowed-origin` (repeatable) | `FLEET_ALLOWED_ORIGINS` (comma-separated) | none | Extra `Origin` values accepted for state-changing requests, for example the public URL of a reverse proxy that rewrites `Host`. |
| `--allowed-host` (repeatable) | `FLEET_ALLOWED_HOSTS` (comma-separated) | none: any | `Host` header values to serve, compared exactly; browsers omit the default port (80/443) and include any other. Other requests get 421, except `/healthz`. |

## pane-host

| Flag | Environment variable | Default | Meaning |
|---|---|---|---|
| `--listen` | `FLEET_PANE_HOST` | `/run/fleet-host/host.sock` | Absolute path of the Unix socket to listen on. An existing file at that path is replaced; the socket gets mode 0660. |
| `--socket` | `FLEET_TMUX_SOCKET` | `/run/fleet/tmux.sock` | Absolute path of the tmux socket. Its directory is created with mode 0700 if missing. |
| `--work-dir` | `FLEET_WORK_DIR` | unset | Working directory for new sessions. Unset: tmux's default. |

The pane host does not authenticate its client. Who may use it is decided by
the file mode of its socket: the owner and one group.

**Note the two variables:** `FLEET_PANE_HOSTS` (list of `NAME=SOCKET`) is read
by `serve`, `FLEET_PANE_HOST` (one socket path) by `pane-host`.

## Presets in the image and the compose file

The runtime image presets:

| Variable | Value |
|---|---|
| `FLEET_HOST` | `0.0.0.0` |
| `FLEET_PORT` | `8080` |
| `FLEET_TMUX_SOCKET` | `/run/fleet/tmux.sock` |
| `FLEET_AUDIT` | `/var/lib/fleet/audit.jsonl` |
| `FLEET_WORK_DIR` | `/home/fleet/work` |
| `FLEET_PASSWORD_FILE` | `/run/secrets/fleet_password` |
| `FLEET_STATIC` | `/opt/fleet/static` |

`deploy/compose.yaml` sets for `web`: `FLEET_PANE_HOSTS`
(`alpha=/run/fleet-hosts/alpha/host.sock,beta=/run/fleet-hosts/beta/host.sock`),
and passes `FLEET_USER`, `FLEET_ALLOWED_ORIGINS`, `FLEET_ALLOWED_HOSTS` and
`FLEET_SECURE_COOKIE` from `deploy/.env`. For each pane host it sets
`FLEET_PANE_HOST=/run/fleet-host/host.sock`, `FLEET_WORK_DIR=/work` and
`HOME=/work`.

Variables read only by the compose file, from `deploy/.env`:

| Variable | Required | Meaning |
|---|---|---|
| `FLEET_IMAGE` | yes | Image reference for all three containers. |
| `FLEET_BIND` | yes | Host address and port to publish the web service on, for example `127.0.0.1:18820`. Loopback or a trusted LAN address only. |

## Start checks

`serve` does not start, and exits with status 2, if

- only `FLEET_PANE_HOST` (the 0.2 variable) is set and no pane host is given
  through `--pane-host` or `FLEET_PANE_HOSTS`,
- `--socket` is not an absolute path (one-process layout),
- the password file cannot be read or does not hold a `pbkdf2_sha256` hash
  from `hash-password`,
- a pane host entry is malformed: no `=`, a name that does not match the
  pattern, a name given twice, a socket path that is not absolute, or a socket
  already used by another entry.

`pane-host` exits with status 2 if `--listen` or `--socket` is not an absolute
path. `hash-password` exits with status 2 if the password has fewer than 12
characters.

Paths, the password file and pane host entries are never replaced by a default when present but invalid (exceptions: `FLEET_SECURE_COOKIE` and `FLEET_PORT`, see the table above). Why:
[decisions/0009](../decisions/0009-refuse-to-start-on-an-old-or-bad-setting.md).

## Fixed values

These are not configurable in this version.

| What | Value |
|---|---|
| Password hash | PBKDF2-HMAC-SHA256, 600,000 iterations, 16-byte salt; password at least 12 characters |
| Browser session lifetime | 8 hours, not extended by activity |
| Approval ticket lifetime | 120 seconds |
| Sign-in lock-out | 5 failures per source address, or 50 in total, within 60 seconds; each refusal after 0.5 seconds |
| Sessions | at most 8 per pane host |
| New pane size | 120×36 |
| Input | text at most 4096 characters, at most 8 keys |
| Request body | at most 64 KiB |
| Concurrent connections to the web service | at most 64; further connections get an empty 503 |
| Socket timeout per connection | 15 seconds |
| Concurrent connections to the pane host | at most 16; further connections are closed |
| One call to a pane host | 12 seconds in total; answers at most 64 KiB (512 KiB for a screen capture) |
| Calls in flight per pane host | at most 4; further calls fail at once |
| Cool-down after a pane host failed to answer | 15 seconds, during which calls to it fail at once |
| Waiting for pane hosts in list requests | 3 seconds; slower ones are left out and reported as `slow` |
| Sessions read per pane host | at most 16 |
| Profiles read per pane host | at most 32 |
| Preview | last 8 lines, each cut to 300 characters |
| One tmux call | 3 seconds |
| Audit records returned | newest 100 by the API (from the last 256 KiB of the file), newest 30 in the UI |
| UI refresh | session list every 2 seconds, selected pane every 0.7 seconds |

Profiles are built in (`DEFAULT_PROFILES` in `fleet/panehost.py`); see
[../tenant-admin/README.md](../tenant-admin/README.md#profiles).
