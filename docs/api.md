# fleetd HTTP API

API of `fleetd` 0.1.1. The web UI uses exactly these endpoints.

## Conventions

- Request and response bodies are JSON (`application/json; charset=utf-8`).
- **Auth levels** used below:
  - *none* — no cookie needed.
  - *session* — valid session cookie. Its name is `fleet_sid`, or
    `__Host-fleet_sid` when the service runs with `--secure-cookie`.
  - *session + CSRF* — valid cookie, acceptable `Origin` (same host and port
    as `Host`, or listed in `--allowed-origin`, or header absent) and the
    session's CSRF token in the `X-CSRF-Token` header.
- Requests with a body must send `Content-Type: application/json` and a UTF-8
  JSON object of at most 64 KiB. An empty body counts as `{}`.
- `HEAD` is handled like `GET` without a response body.
- The server answers with HTTP/1.0 and closes the connection after each
  response. A connection times out after 15 seconds of inactivity.
- Every response carries the security headers listed in `security.md`,
  including `Cache-Control: no-store`.
- `Authorization` headers are ignored; there are no API tokens.
- `{name}` is a session name matching `[a-z0-9][a-z0-9-]{0,39}`. A path whose
  name does not match is answered with `route.unknown`.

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
| GET | `/api/profiles` | session |
| GET | `/api/sessions` | session |
| POST | `/api/sessions` | session + CSRF |
| GET | `/api/sessions/{name}/screen` | session |
| POST | `/api/sessions/{name}/input/prepare` | session + CSRF |
| POST | `/api/sessions/{name}/input/confirm` | session + CSRF |
| DELETE | `/api/sessions/{name}` | session + CSRF |
| GET | `/api/audit` | session |

## Service

### GET /healthz

Auth: none. Not subject to the Host allow-list.

```json
{"ok": true, "version": "0.1.1"}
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
{"user": "admin", "csrf": "<token>", "version": "0.1.1"}
```

Error: 401 `auth.required`.

### POST /api/logout

Auth: session + CSRF. No body needed. Ends the browser session, discards its
open tickets and clears the cookie.

```json
{"ok": true}
```

Audit event: `logout`.

## Profiles

### GET /api/profiles

Auth: session. Object from profile name to description.

```json
{
  "shell": "Interactive bash without rc files",
  "clock": "Prints the time every second",
  "demo-agent": "Stand-in agent that asks a trust question"
}
```

## Sessions

### GET /api/sessions

Auth: session. Array of the sessions on fleetd's tmux server, sorted by name.
Each entry describes the active pane of the session's active window. Sessions
whose names do not match the name pattern are left out.

```json
[
  {
    "name": "demo-1",
    "width": 120,
    "height": 36,
    "created": 1767268800,
    "activity": 1767268860,
    "command": "python3",
    "state": "trust_prompt",
    "preview": "demo-agent 0.1 — a stand-in for an agent CLI\n\nDo you trust this folder? [y/N]"
  }
]
```

| Field | Meaning |
|---|---|
| `width`, `height` | Pane size in cells. |
| `created`, `activity` | Unix time in seconds, as reported by tmux for the session. |
| `command` | Current command of the pane, as reported by tmux. |
| `state` | `running`, `trust_prompt`, `auth_prompt` or `exited`. A hint derived from the last three non-empty lines of the visible text. |
| `preview` | Last 8 lines of the visible screen as plain text without control characters; empty if the capture failed. |

### POST /api/sessions

Auth: session + CSRF. Starts a session from a profile.

Request:

```json
{"name": "demo-1", "profile": "demo-agent"}
```

Response 201:

```json
{"name": "demo-1"}
```

Errors:

| Status | `error` | When |
|---|---|---|
| 400 | `session.profile_unknown` | `profile` is not a string naming a known profile. The hint lists the profiles. |
| 400 | `session.bad_name` | `name` does not match `[a-z0-9][a-z0-9-]{0,39}`. |
| 409 | `session.limit` | 8 sessions already exist. |
| 409 | `session.create_failed` | A session with that name exists, or tmux reported an error (in `description`). |

Audit event: `session.created`.

### GET /api/sessions/{name}/screen

Auth: session. The visible screen of the session's active pane, without
scrollback.

```json
{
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
| 404 | `session.not_found` | No such session. |
| 503 | `session.capture_failed` | tmux could not capture the pane (in `description`). |

### DELETE /api/sessions/{name}

Auth: session + CSRF. Ends the session and kills its process.

```json
{"ok": true}
```

Errors:

| Status | `error` | When |
|---|---|---|
| 404 | `session.not_found` | No such session. |
| 404 | `route.unknown` | Any longer path. |
| 500 | `session.kill_failed` | tmux reported an error (in `description`). |

Audit event: `session.killed`.

## Input

Input needs both calls, in this order, from the same browser session. See the
README for the concept.

Both calls take the same input fields:

| Field | Type | Rules |
|---|---|---|
| `text` | string, default `""` | At most 4096 characters. No control characters (U+0000–U+001F, U+007F–U+009F), so no line breaks or tabs. Sent literally. |
| `keys` | array of strings, default `[]` | At most 8 entries, each one of `Enter`, `Escape`, `Tab`, `BSpace`, `Up`, `Down`, `Left`, `Right`, `Space`, `C-c`, `C-d`. Sent after the text, in order. |
| `secret` | boolean, default `false` | If true, the audit log keeps only length and SHA-256 of `text`. |

At least one of `text` and `keys` must be non-empty.

### POST /api/sessions/{name}/input/prepare

Auth: session + CSRF. Validates the input and issues an approval ticket. Sends
nothing to the pane and writes no audit record.

Request:

```json
{"text": "y", "keys": ["Enter"], "secret": false}
```

Response 200:

```json
{"ticket": "<ticket>", "session": "demo-1", "pane": "%0", "text": "y", "keys": ["Enter"], "secret": false, "expires_in": 120}
```

`pane` is the tmux pane id the ticket is bound to. `text` is returned in clear
also when `secret` is true.

Errors:

| Status | `error` | When |
|---|---|---|
| 404 | `session.not_found` | No such session. |
| 409 | `session.exited` | The process in the pane has ended. |
| 400 | `input.invalid` | Input breaks a rule above; `description` says which. |

### POST /api/sessions/{name}/input/confirm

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
| 403 | `input.ticket` | nothing | Ticket missing, unknown, already presented, expired, issued to another browser session, or issued for other input or another pane. Also when the session no longer exists or was recreated under the same name. Audit event `input.rejected`, reason `ticket`. |
| 409 | `session.exited` | nothing | The process in the pane has ended since `prepare`. Audit event `input.rejected`, reason `exited`. |
| 503 | `audit.unavailable` | nothing | The audit log could not be written. |
| 500 | `input.failed` | possibly part | tmux reported an error while sending; `description` holds it. Audit event `input.failed` with the keys already sent. |

A ticket is consumed by the first `confirm` that presents it with valid input,
whatever the outcome.

Audit events on success: `input.attempt` before sending, `input.sent` after.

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

Record fields per event are listed in the README.

## Known rough edges

- If the audit log cannot be written for an event other than `input.attempt`,
  the request ends with 500 `server.internal` although the action itself
  (sign-in, session start or end, sending input) has already happened.
- In `confirm`, a tmux failure while capturing the screen before sending ends
  with 500 `server.internal`; nothing is sent and the ticket is consumed.
- The connection-limit response (503) has no JSON body.
