# fleetd security model

This document describes what `fleetd` 0.3.0 protects, how, and what it does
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
5. Programs in the sessions cannot reach the audit log, the password hash or
   the memory of the web service — with separate pane hosts. This rests on
   the container runtime's kernel isolation (namespaces, uids), not on a
   virtual machine.
6. Pane hosts are isolated from each other: one pane host cannot touch
   another's sessions, tickets or audit records, and a slow or hostile one
   delays the others only within set bounds (see the residual risks).

## Layouts

`fleetd` has two parts: the **web service** (sign-in, tickets, audit log,
password hash, browser UI) and one or more **pane hosts** (each a tmux server
and the programs in its sessions).

- **One process.** `serve` without `--pane-host` runs tmux itself, as a single
  pane host named `local`. There is no boundary between the web service and
  the session programs. Goals 5 and 6 do not hold.
- **Separate pane hosts**, as in the example compose file. The web service
  runs under uid 10010 with the audit volume and the password secret. Each
  pane host runs in its own container under uid 10020, gid 10030, without
  network, with its own tmux, `/work` and session programs. The web service
  shares with each pane host only a small tmpfs volume holding that pane
  host's Unix socket (mode 0660, group 10030; the web service has that group
  as a supplementary group and mounts the volumes read-only). Pane hosts
  share nothing with each other.

Unless stated otherwise, this document describes the layout with separate
pane hosts.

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
- **A program in a session** that tries to read the audit log, the password
  hash or browser session secrets, or to make the web service misbehave by
  taking over the pane host and sending it crafted answers.
- **A compromised web service** that tries to make a pane host start
  arbitrary programs.
- **A pane host, or a program that took it over,** that tries to reach the
  sessions of another pane host, to have input meant for another pane host
  redirected to itself, to forge audit records about another pane host, or to
  stall the web service so that other pane hosts become unusable.

Not defended against:

- A network attacker between browser and service when no TLS proxy is used.
- Anyone with access to the web service's account, the host or the container
  runtime.
- A compromised browser or browser profile of the signed-in user.
- Programs in the sessions of one pane host attacking each other or that
  pane host (see [Residual risks](#residual-risks)).
- Anything a session program does in the one-process layout.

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
- The hash is computed for every attempt that is not locked out, also for a
  wrong user name, and the comparisons are constant-time.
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
the pane host's name and the session name together with the tmux server's
process id, the session id, the session's creation time and the pane id.

`confirm` must present the ticket together with the same input. After the input passes
validation, the ticket is removed from the store at the first attempt and
accepted only if

- it was issued to the same browser session,
- pane host and session name still resolve to the same tmux server, session
  and pane,
- it is not older than 120 seconds,
- target and payload hash match.

So an approval cannot be replayed, used for other input than the one shown in
the preview, land in a session that was ended and recreated under the same
name, or be used on another pane host. Input is sent to the pane id, not to the name. Signing out discards all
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
JSON-lines file, created with mode 0600 at the first event. The format is described in
[README.md](README.md#audit-log).

- The intent is logged first: `input.attempt` is written before anything is
  sent. If that write fails, the request ends with 503 `audit.unavailable`
  and nothing reaches the pane.
- Input records hold user, peer address, pane host, session, pane id, keys
  and the exact text, plus SHA-256 hashes of the visible screen before and after. Pane
  content is not copied into the log.
- For input marked `secret`, the record holds only the length and SHA-256 of
  the text.

### Separate pane host

**What each side holds.** The web service has no tmux and starts no session
programs. A pane host has no audit log, no password hash, no browser
sessions and, in the example compose file, no network: it cannot reach the
web service's HTTP port, and neither can the programs in its sessions.

**The pane host's API is small and takes no command lines.** Over the Unix
socket it offers: list profiles, list sessions, create a session from a
profile name, end a session by name, capture a pane, send literal text to a
pane, send one key to a pane. It checks every argument again — session name
pattern, profile from its own table, pane id format, text length and
control characters, key from the fixed list — and enforces the session limit
itself. A compromised web service can therefore do what a signed-in user
could do through the pane host, but cannot make it run a program outside the
profile table.

**Access to the pane host is the socket's file mode.** The pane host does not
authenticate its client. The socket is created with mode 0660; in the compose
file its volume belongs to uid 10020 and group 10030 with mode 0750 and is
mounted `nosuid,nodev,noexec`.

**The web service treats every answer of the pane host as untrusted.** The
programs in the sessions share the pane host's uid and could have replaced
it. The client therefore

- sets one deadline of 12 seconds for a whole call, so a pane host that
  trickles bytes cannot hold a request thread,
- reads at most 64 KiB per answer (512 KiB for a screen capture),
- maps connection errors, HTTP errors, oversized answers and anything that is
  not the expected JSON to an error: 503 `host.unavailable` for create, kill,
  looking up a session and the capture before sending, 503
  `session.capture_failed` for a screen, 500 `input.failed` while sending; in
  the two list requests the pane host is reported as `down` instead,
- accepts a session record only if every field is well-formed (name pattern,
  id formats, plausible sizes and times) and drops the others; at most 16
  sessions and 32 profiles are taken from one pane host,
- cuts error and description texts from the pane host to 200 characters and
  replaces control and direction-changing characters before they reach a
  response or the audit log,
- passes screen content through the same filter as before (SGR only).

**Unknown outcomes are recorded.** If the pane host does not answer usably
while a session is being started or ended, the web service writes
`session.create_unknown` or `session.kill_unknown` and answers 503. A failure
while sending input is written as `input.failed`.

**The pane host keeps its own trace.** It prints one JSON line (time, method,
path, status) for every changing call to standard output, where the container
runtime collects it. The trace contains no request bodies.

A pane host accepts at most 16 connections at a time and bounds each tmux
call to 3 seconds, below the client's deadline.

### Several pane hosts

One web service can serve several pane hosts, so that programs of different
trust levels each get their own.

**Integrity between pane hosts.**

- Each pane host is a name and a socket fixed when the web service starts.
  Names and sockets must be unique; the same socket under two names is
  refused, because it would join two trust levels.
- Every session is addressed by pane host and name, and every call goes to
  the socket configured for that pane host. Nothing a pane host answers can
  name another pane host or redirect a call: the pane host's name comes from
  the request path and the configuration, never from an answer.
- A ticket includes the pane host's name. A ticket prepared for a session on
  one pane host is not accepted for a session of the same name on another.
- Audit records for sessions and input carry the pane host's name, written by
  the web service. A pane host has no access to the audit log; the text it
  can get into a record (error descriptions) is cut and cleaned, and stands
  in a record that already names it.
- Pane hosts cannot reach each other: no network, no shared volume, separate
  containers in the example compose file.

**Availability isolation.** A pane host that is slow, down or hostile costs
the web service a bounded amount:

- List requests (`GET /api/sessions`, `GET /api/hosts`) ask all pane hosts in
  parallel and wait at most 3 seconds. A pane host that has not answered by
  then is reported as `slow`, one that failed as `down`; the answers of the
  others are returned without them.
- At most 4 calls to one pane host are in flight at a time. Further calls to
  that pane host fail at once with 503 `host.unavailable`, so its slowness
  cannot use up the web service's request threads.
- After a pane host failed to answer usably, calls to it fail at once for 15
  seconds instead of waiting again.
- What one pane host can add to a list answer is capped: 16 sessions, 8
  preview lines of 300 characters each.
- The example compose file sets no start order between the containers; the
  web service runs without its pane hosts, and one broken pane host does not
  keep it from starting.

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

The tmux socket's directory is created with mode 0700. Access to the tmux
socket is full control over all sessions of that tmux server. With separate
pane hosts it exists only inside the pane host's container.

### Fixed profiles

A client chooses a pane host and a profile name; the command comes from a
table in that pane host. There is no way to pass a command line through the
web API or the pane host API. A pane host starts at most 8 sessions.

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

The image is built only if the test suite passes. All containers of the
example compose file run as unprivileged users with

- a read-only root file system,
- `no-new-privileges` and all capabilities dropped,
- limits for memory, CPU and process count (web: 256 MiB, 0.5 CPU, 128
  processes; each pane host: 512 MiB, 1 CPU, 256 processes).

In addition:

- the web service gets the password hash as a file secret instead of an
  environment variable; its only writable places are the audit volume and a
  tmpfs `/tmp`,
- the web service's port needs an explicit bind address, intended to be
  loopback or a LAN address,
- each pane host has no network; its writable places are tmpfs mounts for the
  tmux socket, `/work` and `/tmp`, and its own socket volume.

## Residual risks

- **No transport security.** The service speaks plain HTTP. Password, cookie
  and pane content are readable on the network unless a TLS proxy is in front
  or the network is trusted. Behind a proxy, set `--secure-cookie`,
  `--allowed-host`, and `--allowed-origin` if the proxy rewrites `Host`.
- **A pane host and the programs in its sessions are one trust domain.** They
  run under one uid in one container. Several pane hosts do not change this
  for the sessions within one of them. A program in a session can

  - use the tmux socket to read and type into every other session of the same
    pane host, without ticket and without audit record,
  - start and end sessions, also beyond the profile table and the session
    limit, since it can run tmux directly,
  - call the pane host's API, or replace the pane host's socket with its own
    listener and give the web service false answers: invented session lists
    and screens, or "ok" for input it never passes on.

  The web service limits what such answers can do to itself (see above), but
  it cannot tell true from false. Confirmed input may then not reach the pane
  although the audit log says `input.sent`, and the ids a ticket is bound to
  are the ones the pane host reported. Tickets and audit protect the path
  from the browser to the pane host, not what happens inside it.

  Hence: **one pane host per trust level**, for example one per agent. Do not
  put programs that must not influence each other on the same pane host. The
  `shell` profile makes this concrete: a signed-in user gets an interactive
  shell with the rights of the pane host.
- **Pane hosts are separated by containers, not by uid.** In the example
  compose file all pane hosts run under uid 10020. What keeps them apart is
  the container runtime: separate process and mount namespaces, no network,
  no shared volume. Run them outside containers under one account and they
  are one trust domain.
- **The name of a pane host is only as good as the configuration.** The web
  service knows a pane host by its socket path. Mounting the wrong volume
  under a name makes records and tickets name the wrong pane host.
- **Availability isolation has limits.** The limits above bound the cost of a
  bad pane host; they do not make it free. A request for one of its sessions
  can still take up to 12 seconds per call. The web service asks pane hosts
  from a pool of 16 worker threads, of which one pane host can hold 4, so
  four or more stalling pane hosts at once can delay list answers for the
  others. A pane host that answers quickly but falsely is not detected at
  all.
- **A pane host can hide its sessions.** By not answering, or answering with
  an empty list, it removes its sessions from the view while they keep
  running.
- **The audit log records intent and answers, not effects.** It is written by
  the web service: what was approved, what was sent to the pane host and what
  the pane host said. What the pane host did is not verified. The pane host's
  own trace is written by the pane host and is worth no more than the pane
  host.
- **Secret input is visible to the pane host.** That is its purpose: the text
  is typed into a pane. Marking input secret only keeps it out of the audit
  log.
- **No network for session programs** in the example compose file. That
  removes a path out for whatever runs there, and it means programs that need
  the network need a different deployment — whose network access is then part
  of the risk to assess.
- **The one-process layout has no separation.** Without `--pane-host`,
  session programs run under the web service's uid, in its container and
  network namespace, and inherit its environment apart from `TMUX*`. They can
  read the password hash, read or alter the audit file, reach the service on
  loopback (and trigger the sign-in lock-out), and, where the kernel's ptrace
  policy allows it for the same uid, read the service's memory with the
  cookies and CSRF tokens of signed-in browsers. Use it only with programs
  you trust as much as the service.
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
- **Partial input.** Text and keys go to the pane host as separate calls. If
  one of them fails or times out, earlier parts have been typed and the
  failing one may have been; the record is `input.failed`.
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

## Planned: the i3cm module

> **Planned, not built.** The i3cm module `flotte`
> ([architecture.md](../architecture.md#planned-flotte-as-an-i3cm-module))
> changes this model. Agents get normal network access, without an egress
> proxy ([decisions/0014](../decisions/0014-agents-get-normal-network-access.md)):
> an agent with a shell and network access can send out whatever it can
> read, so treat agent output and the credentials given to agents
> accordingly. The fleet drone has no inbound port. Each agent runs under a
> uid of its own, which needs a pane host with the setuid and setgid
> capabilities; this is not built and is required before real agent
> harnesses run
> ([decisions/0013](../decisions/0013-one-container-image-per-fleet-one-uid-per-agent.md)).
> The module's pane host is built (in development) and still runs all agents
> under one uid; its limits are in
> [panehost.md](panehost.md#limits-of-this-stage).
> Pane access goes only through the kernel with its rights and audit; input
> text is kept word for word in earlier versions of the session whose job
> carried it to the drone, and with them in the backup (in the kernel's audit
> only its length, but the text in lines written by a kernel before
> v0.13.0-alpha.2), so do not type secrets into panes
> ([decisions/0012](../decisions/0012-pane-access-only-through-the-kernel.md)).
