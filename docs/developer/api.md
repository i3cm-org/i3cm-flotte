# fleetd HTTP API

API of `fleetd` 0.3.0. The first part is the API of the web service; the web
UI uses exactly these endpoints. The [last part](#pane-host-api) is the
internal API between the web service and a separate pane host.

## Changes from 0.2 to 0.3

Version 0.3 serves several pane hosts and is not compatible with 0.2:

| 0.2 | 0.3 |
|---|---|
| `GET /api/profiles` | Removed. `GET /api/hosts` lists each pane host with its profiles. |
| `/api/sessions/{name}`, `…/screen`, `…/input/prepare`, `…/input/confirm` | `/api/hosts/{host}/sessions/{name}` with the same suffixes. |
| `GET /api/sessions` returns an array | Returns `{"sessions": […], "hosts": {…}}`; every session has a `host` field. |
| `POST /api/sessions` with `name`, `profile` | Also takes `host`; required when there is more than one pane host. The response includes `host`. |
| — | New errors 400 `host.required` and 404 `host.not_found`. |
| Audit records without pane host | Session and input records have a `host` field. |
| `serve --pane-host SOCKET`, `FLEET_PANE_HOST` | `serve --pane-host NAME=SOCKET` (repeatable), `FLEET_PANE_HOSTS`. `serve` refuses to start (status 2) if only the old `FLEET_PANE_HOST` is set. |
| `/api/sessions/{name}…` | `/api/hosts/{host}/sessions/{name}…`; the old paths give 404 `route.unknown`. |

A deployment without separate pane hosts has one pane host named `local`; its
sessions are under `/api/hosts/local/sessions/…`.

## Conventions

- Request and response bodies are JSON (`application/json; charset=utf-8`).
- **Auth levels** used below:
  - *none* — no cookie needed.
  - *session* — valid session cookie. Its name is `fleet_sid`, or
    `__Host-fleet_sid` when the service runs with `--secure-cookie`.
  - *session + CSRF* — valid cookie, acceptable `Origin` (same host and port
    as `Host`, or listed in `--allowed-origin`, or header absent) and the
    session's CSRF token in the `X-CSRF-Token` header.
- Endpoints that read a body (`POST /api/login`, `POST /api/sessions`,
  `input/prepare`, `input/confirm`) require a `Content-Type` starting with
  `application/json`, even when the body is empty (else 415), and a UTF-8
  JSON object of at most 64 KiB. An empty body counts as `{}`.
- `HEAD` is handled like `GET` without a response body.
- The server answers with HTTP/1.0 and closes the connection after each
  response. A connection times out after 15 seconds of inactivity.
- Every response carries the security headers listed in
  [operator/security.md](../operator/security.md#browser-hardening),
  including `Cache-Control: no-store`.
- `Authorization` headers are ignored; there are no API tokens.
- `{host}` is the name of a pane host and `{name}` a session name; both match
  `[a-z0-9][a-z0-9-]{0,39}`. A path in which either does not match is
  answered with `route.unknown`.

### Errors

Errors have a 4xx or 5xx status and this body:

```json
{"error": "auth.required", "description": "Not signed in", "hint": "Sign in on the start page."}
```

`hint` may be an empty string. General error ids:

| Status | `error` | When |
|---|---|---|
| 421 | `request.host` | A Host allow-list is configured and the `Host` header is not on it. Checked first, for every path except `/healthz`. |
| 401 | `auth.required` | No valid session cookie. |
| 403 | `auth.origin` | `Origin` header present and not acceptable. |
| 403 | `auth.csrf` | `X-CSRF-Token` missing or wrong. |
| 415 | `request.content_type` | Body required and `Content-Type` is not `application/json`. |
| 400 | `request.length` | `Content-Length` is not a non-negative integer. |
| 413 | `request.too_large` | `Content-Length` above 64 KiB. |
| 400 | `request.bad_json` | Body is not valid UTF-8 JSON or not a JSON object. |
| 404 | `route.unknown` | No such endpoint (reported only after the auth checks). |
| 404 | `static.not_found` | `GET` outside `/api/` for a file that does not exist. |
| 404 | `host.not_found` | No pane host of that name is configured. Possible on every endpoint that names a pane host. |
| 503 | `host.unavailable` | The pane host (or tmux) could not be reached, timed out, or gave an unusable answer; or 4 calls to it are already in flight; or it failed within the last 15 seconds and is not asked again yet. Possible on every endpoint that names a pane host. `description` holds a short reason. |
| 500 | `server.internal` | Unexpected error; details are in the service log. |

On protected routes the order of checks is: Host, cookie, Origin, CSRF token,
route, body, endpoint-specific checks.

When 64 connections are already open, a new connection gets
`503 Service Unavailable` with an empty body, not a JSON error.

## Overview

| Method | Path | Auth |
|---|---|---|
| GET | `/healthz` | none |
| GET | `/`, static files | none |
| POST | `/api/login` | none (Origin checked) |
| GET | `/api/me` | session |
| POST | `/api/logout` | session + CSRF |
| GET | `/api/hosts` | session |
| GET | `/api/sessions` | session |
| POST | `/api/sessions` | session + CSRF |
| GET | `/api/hosts/{host}/sessions/{name}/screen` | session |
| POST | `/api/hosts/{host}/sessions/{name}/input/prepare` | session + CSRF |
| POST | `/api/hosts/{host}/sessions/{name}/input/confirm` | session + CSRF |
| DELETE | `/api/hosts/{host}/sessions/{name}` | session + CSRF |
| GET | `/api/audit` | session |

## Service

### GET /healthz

Auth: none. Not subject to the Host allow-list.

```json
{"ok": true, "version": "0.3.0"}
```

### GET / and static files

Auth: none. `/` serves `index.html`; other paths outside `/api/` serve files
from the static directory. Error: 404 `static.not_found`.

## Sign-in

### POST /api/login

Auth: none; the Origin check applies.

Request:

```json
{"user": "admin", "password": "…"}
```

Response 200, with
`Set-Cookie: fleet_sid=…; Path=/; HttpOnly; SameSite=Strict; Max-Age=28800`
(with `--secure-cookie`: name `__Host-fleet_sid` and the `Secure` attribute):

```json
{"user": "admin", "csrf": "<token>"}
```

Errors:

| Status | `error` | When |
|---|---|---|
| 403 | `auth.origin` | Origin not acceptable. |
| 400 | `auth.bad_request` | `user` or `password` is not a string. |
| 401 | `auth.failed` | Wrong user or password, or sign-in is locked: 5 failures from this source address, or 50 in total, within the last 60 seconds. Sent after a 0.5 second delay. |

Audit events: `login`, `login.failed`.

### GET /api/me

Auth: session. Returns the signed-in user and the CSRF token, so a reloaded
page can continue to work.

```json
{"user": "admin", "csrf": "<token>", "version": "0.3.0"}
```

Error: 401 `auth.required`.

### POST /api/logout

Auth: session + CSRF. No body needed. Ends the browser session, discards its
open tickets and clears the cookie.

```json
{"ok": true}
```

Audit event: `logout`.

## Pane hosts

### GET /api/hosts

Auth: session. Array of the configured pane hosts, in configured order, each
with its state and profiles. Pane hosts are asked in parallel; the answer
comes after at most about 3 seconds.

```json
[
  {
    "name": "alpha",
    "state": "ok",
    "reachable": true,
    "profiles": {
      "shell": "Interactive bash without rc files",
      "clock": "Prints the time every second",
      "demo-agent": "Stand-in agent that asks a trust question"
    }
  },
  {
    "name": "beta",
    "state": "down",
    "reachable": false,
    "profiles": {},
    "error": "pane host unreachable: Connection refused"
  }
]
```

| Field | Meaning |
|---|---|
| `name` | Name of the pane host as configured. `local` in the one-process layout. |
| `state` | `ok`: answered. `slow`: no answer within 3 seconds. `down`: the call failed. |
| `reachable` | `true` exactly when `state` is `ok`. |
| `profiles` | Object from profile name to description, as reported by that pane host; empty unless `state` is `ok`. |
| `error` | Only when `state` is `down`: a short reason. |

## Sessions

A session is identified by its pane host and its name.

### GET /api/sessions

Auth: session. The sessions of all pane hosts that answered, and the state of
every pane host.

```json
{
  "sessions": [
    {
      "host": "alpha",
      "name": "demo-1",
      "width": 120,
      "height": 36,
      "created": 1767268800,
      "activity": 1767268860,
      "command": "python3",
      "state": "trust_prompt",
      "preview": "demo-agent 0.1 — a stand-in for an agent CLI\n\nDo you trust this folder? [y/N]"
    }
  ],
  "hosts": {"alpha": "ok", "beta": "slow"}
}
```

`hosts` maps every configured pane host to `ok`, `slow` or `down`, with the
same meaning as in `GET /api/hosts`. `sessions` holds only sessions of pane
hosts in state `ok`, in the configured order of the pane hosts and sorted by
name within one. A missing session therefore means "ended" only if its pane
host is `ok`. Pane hosts are asked in parallel; the answer comes after at
most about 3 seconds.

Each entry describes the active pane of the session's active window. Sessions
whose names do not match the name pattern are left out, as are records from a
separate pane host that are not well-formed. At most 16 sessions are taken
from one pane host.

| Field | Meaning |
|---|---|
| `host` | Name of the pane host. |
| `width`, `height` | Pane size in cells. |
| `created`, `activity` | Unix time in seconds, as reported by tmux for the session. |
| `command` | Current command of the pane, as reported by tmux. From a separate pane host: cut to 64 characters, control characters replaced. |
| `state` | `running`, `trust_prompt`, `auth_prompt` or `exited`. A hint derived from the last three non-empty lines of the visible text. |
| `preview` | Last 8 lines of the visible screen, captured as plain text and each cut to 300 characters, then filtered like `content` of the screen endpoint (SGR sequences, newline and tab are the only control sequences that can remain, and only if a separate pane host sends them); empty if the capture failed. |

### POST /api/sessions

Auth: session + CSRF. Starts a session from a profile on a pane host.

Request:

```json
{"host": "alpha", "name": "demo-1", "profile": "demo-agent"}
```

`host` may be left out when exactly one pane host is configured.

Response 201:

```json
{"host": "alpha", "name": "demo-1"}
```

Errors:

| Status | `error` | When |
|---|---|---|
| 400 | `host.required` | `host` is missing although several pane hosts are configured, or it is not a string. |
| 404 | `host.not_found` | No pane host of that name. |
| 400 | `session.profile_unknown` | `profile` is not a string, or the pane host does not know it. |
| 400 | `session.bad_name` | `name` does not match `[a-z0-9][a-z0-9-]{0,39}`. |
| 409 | `session.limit` | The pane host already runs 8 sessions. |
| 409 | `session.create_failed` | A session with that name exists on that pane host, the pane host refused an argument, or tmux reported an error (in `description`). |
| 503 | `host.unavailable` | The pane host did not answer usably; the session may or may not have been created, and the audit event is `session.create_unknown`. Or the call was not made because the pane host is busy or cooling down. |

The profile and the session limit are checked by the pane host.

Audit event on success: `session.created`.

### GET /api/hosts/{host}/sessions/{name}/screen

Auth: session. The visible screen of the session's active pane, without
scrollback.

```json
{
  "host": "alpha",
  "name": "demo-1",
  "width": 120,
  "height": 36,
  "state": "running",
  "content": "\u001b[1mdemo-agent 0.1\u001b[0m …\n"
}
```

`content` holds lines separated by `\n`. The only escape sequences in it are
SGR sequences (`ESC [ … m`, colours and attributes); all other escape
sequences and all control characters except newline and tab are removed by
the server. Still treat it as untrusted text.

Errors:

| Status | `error` | When |
|---|---|---|
| 404 | `host.not_found` | No pane host of that name. |
| 404 | `session.not_found` | No such session on that pane host. |
| 503 | `host.unavailable` | The session list could not be read. |
| 503 | `session.capture_failed` | The pane could not be captured (in `description`). |

### DELETE /api/hosts/{host}/sessions/{name}

Auth: session + CSRF. Ends the session and kills its process.

```json
{"ok": true}
```

Errors:

| Status | `error` | When |
|---|---|---|
| 404 | `host.not_found` | No pane host of that name. |
| 404 | `session.not_found` | No such session on that pane host. |
| 404 | `route.unknown` | Any longer path. |
| 500 | `session.kill_failed` | tmux reported an error (in `description`). |
| 503 | `host.unavailable` | The pane host did not answer usably. If that happened while ending the session, it may or may not have ended, and the audit event is `session.kill_unknown`. |

Audit event on success: `session.killed`.

## Input

Input needs both calls, in this order, from the same browser session. The
concept is described in
[tenant-admin/README.md](../tenant-admin/README.md#approving-input).

Both calls take the same input fields:

| Field | Type | Rules |
|---|---|---|
| `text` | string, default `""` | At most 4096 characters. No control characters (U+0000–U+001F, U+007F–U+009F), so no line breaks or tabs. Sent literally. |
| `keys` | array of strings, default `[]` | At most 8 entries, each one of `Enter`, `Escape`, `Tab`, `BSpace`, `Up`, `Down`, `Left`, `Right`, `Space`, `C-c`, `C-d`. Sent after the text, in order. |
| `secret` | boolean, default `false` | If true, the audit log keeps only length and SHA-256 of `text`. |

At least one of `text` and `keys` must be non-empty.

### POST /api/hosts/{host}/sessions/{name}/input/prepare

Auth: session + CSRF. Validates the input and issues an approval ticket. Sends
nothing to the pane and writes no audit record.

Request:

```json
{"text": "y", "keys": ["Enter"], "secret": false}
```

Response 200:

```json
{"ticket": "<ticket>", "host": "alpha", "session": "demo-1", "pane": "%0", "text": "y", "keys": ["Enter"], "secret": false, "expires_in": 120}
```

`host` and `pane` are the pane host and the tmux pane id the ticket is bound
to. `text` is returned in clear
also when `secret` is true.

Errors:

| Status | `error` | When |
|---|---|---|
| 404 | `host.not_found` | No pane host of that name. |
| 404 | `session.not_found` | No such session on that pane host. |
| 409 | `session.exited` | The process in the pane has ended. |
| 400 | `input.invalid` | Input breaks a rule above; `description` says which. |
| 503 | `host.unavailable` | The session list could not be read. |

### POST /api/hosts/{host}/sessions/{name}/input/confirm

Auth: session + CSRF. Redeems the ticket and sends the input.

Request — `text`, `keys` and `secret` must equal the prepared input:

```json
{"ticket": "<ticket>", "text": "y", "keys": ["Enter"], "secret": false}
```

Response 200, returned about 0.3 seconds after sending:

```json
{"ok": true}
```

Errors:

| Status | `error` | Sent to the pane | When |
|---|---|---|---|
| 400 | `input.invalid` | nothing | Input breaks a rule above. The ticket is not consumed. |
| 404 | `host.not_found` | nothing | No pane host of that name. The ticket is not consumed. |
| 403 | `input.ticket` | nothing | Ticket missing, unknown, already presented, expired, issued to another browser session, or issued for other input, another pane or another pane host. Also when the session no longer exists or was recreated under the same name. Audit event `input.rejected`, reason `ticket`. |
| 409 | `session.exited` | nothing | The process in the pane has ended since `prepare`. Audit event `input.rejected`, reason `exited`. |
| 503 | `host.unavailable` | nothing | The session list could not be read (ticket not consumed), or the screen could not be captured before sending (ticket consumed). |
| 503 | `audit.unavailable` | nothing | The audit log could not be written. |
| 500 | `input.failed` | possibly part | tmux or the pane host reported an error while sending, or the pane host did not answer; `description` holds a short reason. Audit event `input.failed` with the keys accepted so far. |

A ticket is consumed by the first `confirm` that presents it with valid input
and gets as far as the ticket check, whatever the outcome.

Audit events on success: `input.attempt` before sending, `input.sent` after.
With a separate pane host, 200 and `input.sent` mean that the pane host
accepted the text and every key.

## Audit

### GET /api/audit

Auth: session. Array of the newest audit records, oldest first: at most 100,
taken from the last 256 KiB of the log file. Lines that are not valid JSON are
skipped.

```json
[
  {"event": "login", "source": "127.0.0.1", "ts": "2026-01-01T12:00:00Z", "user": "admin"},
  {"event": "session.created", "profile": "demo-agent", "session": "demo-1", "source": "127.0.0.1", "ts": "2026-01-01T12:00:05Z", "user": "admin"}
]
```

Record fields per event are listed in
[operator/README.md](../operator/README.md#audit-log).

## Pane host API

The pane host of the planned module has its own protocol, described in
[panehost-api.md](panehost-api.md); this section is about 0.3.0 only.

Internal API of `python3 -m fleet pane-host`, spoken over its Unix socket
(HTTP/1.0, JSON, one request per connection). Its only intended client is the
web service started with `--pane-host`. It is documented here to show what
can cross the boundary between the two; it is not a stable interface.

- No authentication. Access is the file mode of the socket (0660: owner and
  group).
- Request bodies: a JSON object of at most 64 KiB.
- At most 16 connections at a time; further ones are closed without an
  answer. Each tmux call is limited to 3 seconds.
- Every argument is validated again, whatever the web service checked before.
- No endpoint takes a command line, an argument vector, a path or an
  environment.
- `{pane}` is a tmux pane id (`%` followed by 1–9 digits), percent-encoded in
  the path (`%250` for `%0`).
- A pane host does not know its own name; names are given by the web service's
  configuration.
- For every call that is not a `GET`, the pane host prints one JSON line
  `{"ts": …, "method": …, "path": …, "status": …}` to standard output; the
  path is cut to 120 characters. The line does not say who called.

Success is status 200. Errors:

```json
{"error": "invalid", "description": "bad pane id"}
```

| Status | `error` | When |
|---|---|---|
| 400 | `invalid` | An argument or the body is malformed. |
| 400 | `profile` | Unknown profile. |
| 404 | `not_found` | No such endpoint or session. |
| 409 | `limit` | The maximum number of sessions (8) is reached. |
| 502 | `tmux` | tmux reported an error or timed out (in `description`). |
| 500 | `internal` | Unexpected error. |

| Method | Path | Request body | Response 200 |
|---|---|---|---|
| GET | `/v1/profiles` | — | Object from profile name to description. |
| GET | `/v1/sessions` | — | Array of session records (below). |
| POST | `/v1/sessions` | `{"name": "demo-1", "profile": "demo-agent"}` | `{"ok": true}` |
| DELETE | `/v1/sessions/{name}` | — | `{"ok": true}` |
| GET | `/v1/panes/{pane}/capture?escapes=1` | — | `{"content": "…"}` — the visible screen as tmux prints it; `escapes=0` for plain text. |
| POST | `/v1/panes/{pane}/text` | `{"text": "y"}` | `{"ok": true}` — text sent literally. Same rules as `text` above. |
| POST | `/v1/panes/{pane}/key` | `{"key": "Enter"}` | `{"ok": true}` — one key from the fixed list. |

Session record:

```json
{"name": "demo-1", "session_id": "$0", "pane_id": "%0", "server_pid": "1234", "width": 120, "height": 36, "created": 1767268800, "activity": 1767268860, "pane_dead": false, "command": "python3"}
```

The capture is returned unfiltered; the web service removes everything but
SGR sequences before it answers a browser.

How the web service maps pane host answers: `limit` → `session.limit`,
`profile` → `session.profile_unknown`, `invalid`, `tmux` and `not_found` →
the endpoint's own error (`session.create_failed`, `session.kill_failed`,
`session.capture_failed`, `input.failed`). Everything else — including no
answer within 12 seconds, an answer above the size limit or one that is not
JSON — becomes `host.unavailable` for the session list, create, kill and the
capture before sending; while reading a screen it becomes 503
`session.capture_failed`, while sending it becomes 500 `input.failed`. In the
two list endpoints (`GET /api/hosts`, `GET /api/sessions`) a failing pane host
is not an error of the request; it shows as `down` or `slow`.

## Known rough edges

- If the audit log cannot be written for an event other than `input.attempt`,
  the request ends with 500 `server.internal` although the action itself
  (sign-in, session start or end, sending input) has already happened.
- In `confirm`, a failure while capturing the screen before sending ends with
  503 `host.unavailable`; nothing is sent and the ticket is consumed.
- The connection-limit response of the web service (503) has no JSON body.
