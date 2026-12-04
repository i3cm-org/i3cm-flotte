# fleetd security model

This document describes what `fleetd` 0.1.1 protects, how, and what it does
not protect. It describes the code as it is.

## What is at stake

A tmux pane running an agent CLI is a command channel: whoever can send keys
to it can answer trust questions, approve tool calls and type commands. The
pane's output may also contain untrusted text, because agents print content
from files, web pages and other agents.

The design goals follow from that:

1. Writing to a pane through the service requires a signed-in browser session
   and an explicit two-step confirmation of one exact input for one exact
   pane.
2. The service issues no long-lived credential that a program could pick up
   to write through the API.
3. Pane output is displayed as text and cannot act in the browser.
4. `fleetd` touches only sessions on its own tmux socket whose names it would
   create itself; it never uses the account's default tmux server.

## Threat model

Considered:

- **A malicious web page** open in the user's browser that tries to make
  requests to `fleetd` (CSRF, DNS rebinding) or to embed it in a frame.
- **Hostile pane output**: escape sequences or markup printed by a session,
  intended to run script in the UI, set links or the clipboard, or disguise
  what is shown.
- **A program with network access to the service** that tries to use the API
  to send input.
- **Password guessing** against the sign-in endpoint.
- **Replay, redirection or alteration** of an approved input.
- **Slow or excessive connections** tying up the service.

Not defended against:

- A network attacker between browser and service when no TLS proxy is used.
- Anyone with access to the service account, the tmux socket or the host.
- A compromised browser or browser profile of the signed-in user.
- Processes inside the sessions attacking each other or the service account
  (see [Residual risks](#residual-risks)).

## Controls

### Who can read

Every `/api/` endpoint except sign-in requires a valid session cookie. Without
one the only reachable resources are the static UI files, `GET /healthz`
(which returns the version) and `POST /api/login`.

A signed-in user can read the list of sessions, the visible screen of each
pane and the last 100 audit records. There is one user; there are no
per-session permissions.

### Who can write

State-changing requests (`POST`, `DELETE`) other than sign-in require all of:

- a valid session cookie,
- an acceptable `Origin` header (see below),
- the session's CSRF token in the `X-CSRF-Token` header.

Sending input to a pane additionally requires a one-time approval ticket.
Starting and ending sessions do not use tickets; the UI asks for confirmation
before ending a session, but that is a browser dialog, not a server-side check.

### Sign-in

- One user name and one password hash (PBKDF2-HMAC-SHA256, 600,000 iterations,
  16-byte random salt), read from a file and validated at start. The password
  itself is never stored. `hash-password` rejects passwords shorter than 12
  characters.
- The hash is computed for every attempt, also for a wrong user name, and the
  comparisons are constant-time.
- Lock-out: sign-in is refused for a source address with 5 failures in the
  last 60 seconds, and for everyone when there are 50 failures in total in
  that time. Verifications run one at a time, so parallel requests cannot
  get past the limit. Each refusal is answered after a 0.5 second delay.
- Failed sign-ins are written to the audit log without the submitted user
  name; attempts made while locked out are not logged, so a flood cannot fill
  the log.
- A successful sign-in creates a browser session with a random 256-bit id and
  a separate random CSRF token. The session ends after 8 hours, at sign-out or
  when the service restarts. The lifetime is not extended by activity.
- The cookie is `HttpOnly`, `SameSite=Strict`, `Path=/`. With
  `--secure-cookie` it is also `Secure` and named `__Host-fleet_sid`; the
  `__Host-` prefix makes browsers bind it to the exact host and refuse it
  without HTTPS.

### Why there are no bearer tokens

The API has no API keys and ignores `Authorization` headers. A token that can
write to panes would be a file or environment variable somewhere, and sooner
or later readable by an agent — which could then approve its own prompts. The
only stored credential is the password hash; everything derived from a
sign-in lives in the browser and in the memory of the service.

### Host, Origin, CSRF and JSON only

- **Host allow-list (optional).** With `--allowed-host`, requests whose `Host`
  header is not listed are answered with 421 (`/healthz` excepted). This
  blocks DNS-rebinding requests that reach the service under a foreign name.
- **`SameSite=Strict`** keeps the browser from attaching the cookie to
  cross-site requests.
- **CSRF token.** Every state-changing request must carry the token of its
  session in `X-CSRF-Token`. The token is handed out only in the response to
  sign-in and by `GET /api/me`; the service sends no CORS headers, so other
  origins cannot read either.
- **Origin check.** If a state-changing request (including sign-in) carries an
  `Origin` header, its host and port must equal the request's `Host` header
  (scheme `http` or `https`), or the value must be listed in
  `--allowed-origin`. Requests without `Origin` pass this check — non-browser
  clients do not send it — but still need cookie and CSRF token.
- **JSON only.** Request bodies must be sent with
  `Content-Type: application/json` and be a UTF-8 JSON object of at most
  64 KiB. A cross-site HTML form cannot produce that content type, and a
  cross-origin script would need a CORS preflight that the service does not
  answer.
- Origin and CSRF failures of a signed-in session are written to the audit
  log as `request.rejected`.

### One-time approval tickets

Input to a pane takes two requests.

`prepare` validates the input and issues a random ticket. The server stores,
in memory, the browser session that asked, the target and a SHA-256 over
target and canonical payload (text, keys and the secret flag). The target is
the session name together with the tmux server's process id, the session id,
the session's creation time and the pane id.

`confirm` must present the ticket together with the same input. After the input passes
validation, the ticket is removed from the store at the first attempt and
accepted only if

- it was issued to the same browser session,
- the session name still resolves to the same tmux server, session and pane,
- it is not older than 120 seconds,
- target and payload hash match.

So an approval cannot be replayed, used for other input than the one shown in
the preview, or land in a session that was ended and recreated under the same
name. Input is sent to the pane id, not to the name. Signing out discards all
open tickets of that browser session. `confirm` also refuses when the pane's
process has ended. Rejections are written to the audit log as
`input.rejected`.

**What a ticket is not.** It is a two-step confirmation that keeps a single
forged or replayed request from writing. It does not prove that a human
pressed the button: whoever holds a valid session cookie and CSRF token can
call `prepare` and `confirm` in sequence.

### Input constraints

- Text: at most 4096 characters, no control characters (C0, DEL, C1 — this
  includes line breaks and tabs). It is sent literally with
  `tmux send-keys -l --`; a trailing `;` is escaped so tmux does not treat it
  as a command separator.
- Keys: at most 8 from a fixed list (`Enter`, `Escape`, `Tab`, `BSpace`, `Up`,
  `Down`, `Left`, `Right`, `Space`, `C-c`, `C-d`).
- The confirmation view shows the text as a JSON string and renders
  zero-width and direction-changing Unicode characters as `\u` escapes.

The service never sends input on its own. State detection only changes a
badge in the UI.

### Audit

Sign-in, failed sign-in, sign-out, rejected requests, session start and end,
and every attempted, sent, failed or rejected input are appended to a
JSON-lines file, created with mode 0600 at the first event. The format is described in the README.

- The intent is logged first: `input.attempt` is written before anything is
  sent. If that write fails, the request ends with 503 `audit.unavailable`
  and nothing reaches the pane.
- Input records hold user, peer address, session, pane id, keys and the exact
  text, plus SHA-256 hashes of the visible screen before and after. Pane
  content is not copied into the log.
- For input marked `secret`, the record holds only the length and SHA-256 of
  the text.

### Own tmux server

Every tmux call passes `-S <socket>` with an absolute path and
`-f <fleet/tmux.conf>`, and removes all `TMUX*` variables from its
environment. `fleetd` therefore never lists, reads or writes sessions on the
account's default tmux server and never loads the account's tmux
configuration.

Session names are restricted to `[a-z0-9][a-z0-9-]{0,39}` (full match) and
addressed with an exact-match target (`=name:`). Sessions on the socket with
any other name are hidden from the API. Commands are passed as argument
vectors; no shell string is built from request data.

The socket's directory is created with mode 0700. Access to the socket is full
control over all sessions.

### Fixed profiles

A client chooses a profile name; the command comes from a table in the server.
There is no way to pass a command line through the API. At most 8 sessions
exist at a time.

### Browser hardening

- Before pane content leaves the server, every escape sequence except SGR
  (colours and attributes) is removed, as are control characters other than
  newline and tab. Hyperlink (OSC 8), clipboard (OSC 52), title and query
  sequences do not reach the browser.
- Pane content and all other server data are inserted with `textContent` or
  written into the terminal widget, never as HTML.
- The terminal widget runs with keyboard input disabled and a link handler
  that does nothing. The UI does not copy pane text into the input field.
- Every response carries
  `Content-Security-Policy: default-src 'self'; style-src 'self' 'unsafe-inline'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'`,
  plus `X-Content-Type-Options: nosniff`, `X-Frame-Options: DENY`,
  `Referrer-Policy: no-referrer` and `Cache-Control: no-store`. Inline styles
  are allowed because xterm.js inserts `<style>` elements; inline script is
  not allowed. All scripts and styles are served by `fleetd` itself; nothing is
  loaded from other hosts.
- Static files are served only from below the configured static directory,
  after resolving symbolic links.

### Service robustness

- At most 64 concurrent connections; further ones get an empty 503.
- 15 second socket timeout per connection; one request per connection.
- Malformed requests and unexpected errors are answered with a JSON error;
  details of internal errors go to the service log only.

### Container hardening

The runtime image runs as an unprivileged user (uid 10010) and is built only
if the test suite passes. The example compose file adds:

- read-only root file system; writable are only tmpfs mounts for the tmux
  socket, the work directory and `/tmp`, and a volume for the audit log,
- `no-new-privileges`, all capabilities dropped,
- limits for memory (512 MiB), CPU (1) and process count (256),
- the password hash as a file secret instead of an environment variable,
- a required explicit bind address, intended to be loopback or a LAN address.

## Residual risks

- **No transport security.** The service speaks plain HTTP. Password, cookie
  and pane content are readable on the network unless a TLS proxy is in front
  or the network is trusted. Behind a proxy, set `--secure-cookie`,
  `--allowed-host`, and `--allowed-origin` if the proxy rewrites `Host`.
- **Processes in sessions share the service account.** They run under the same
  uid as `fleetd`, in the same container, on the same tmux server, and inherit
  the service's environment apart from `TMUX*`. A process in one session can
  therefore use the tmux socket to read and write every other pane, read the
  password hash file, and read or alter the audit file. Tickets and audit
  protect the HTTP path, not the socket. The `shell` profile makes this
  concrete: a signed-in user gets an interactive shell with the rights of the
  service account. Do not put sessions of different trust levels on one
  `fleetd` instance.
- **Session processes share the service's process and network namespace.**
  Besides the tmux socket and the files above, they reach the service on
  loopback (and can trigger the sign-in lock-out from there) and, where the
  kernel's ptrace policy allows it for the same uid, could read the service's
  memory, which holds the session cookies and CSRF tokens of signed-in
  browsers. Run untrusted programs only once sessions live in a separate
  container under another uid.
- **A ticket is not proof of human presence.** See above. A stolen session
  cookie, or script running in the user's browser on the service's origin, is
  enough to write.
- **The preview is only as good as the reader.** Tickets guarantee that what
  is sent equals what was shown. They do not help if the user confirms input
  that hostile pane output talked them into.
- **The audit log is append-only by convention.** It is opened with
  `O_APPEND`, but nothing prevents the service account from rewriting it, and
  it is not signed or shipped elsewhere. It is not rotated.
- **Audit gaps after sending.** Only the `input.attempt` write is guaranteed
  to precede the input. If the log becomes unwritable afterwards, the input
  has been sent and the `input.sent` record is missing. The same holds for
  `session.created` and `session.killed`: the action has happened, the client
  gets a 500.
- **Secrets.** Input not marked secret is logged in clear. For secret input
  the log keeps an unsalted SHA-256, which lets someone with the log test
  guesses of short or low-entropy secrets. The text still travels in clear
  between browser and service (the input field is masked while typing, and
  `prepare` returns the text to the browser for the preview), and may be echoed by the program in the pane, where the view shows it.
- **Lock-out can be used against the user.** 50 failed sign-ins per minute
  from any sources lock everyone out. Behind a proxy all clients share the
  proxy's address, so 5 failures per minute do.
- **Source addresses.** The audit `source` is the peer address of the TCP
  connection; behind a proxy that is the proxy.
- **Reads are protected by the cookie alone.** `GET` requests are not subject
  to the Origin or CSRF checks; they rely on `SameSite=Strict` and the
  absence of CORS headers.
- **Without `--allowed-host` any `Host` header is served.** The Origin check
  compares against that header.
- **State detection can be wrong or spoofed.** Any session can print text that
  matches a prompt pattern or pushes a real prompt out of the last three
  lines. The badge must not be treated as proof of what a pane is waiting for.
- **No request rate limit** beyond the connection cap and the sign-in
  lock-out.
- **Dependencies.** The image contains Debian packages, tmux and Python, and
  the UI a vendored xterm.js; they need the usual updates.
