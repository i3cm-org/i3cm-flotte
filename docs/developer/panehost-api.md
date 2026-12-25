# Pane host protocol of the flotte module

> **Under development.** This is the pane host of the i3cm module `flotte`
> (`i3cm-flotte-panehost`, version `0.8.0`), built in `panehost/` and released
> with the module; the protocol may still change before 1.0. It replaces the
> pane host of `fleetd` 0.3.0 ([api.md](api.md#pane-host-api)), which stays as
> it is. Its only client is the fleet drone
> ([drone.md](../operator/drone.md)).

The pane host runs the sessions of one fleet. It starts **one tmux server per
agent**, each with its own socket in the agent's home, its own configuration
and an environment set by the pane host. Sessions start only from fixed
profiles. Every call that reads or types into a pane names the agent and the
pane it expects.

The protocol is specified by the black-box tests in `tests/protocol/`: they
start the pane host as a program and speak to it only over its socket, so any
other implementation can be checked against them.

## Conventions

- **Transport:** HTTP/1.0 with JSON over a Unix socket, one request per
  connection.
- **No authentication.** Access is the file mode of the socket (0660: owner
  and one shared group). Only the fleet's control program may reach the
  socket.
- **Limits:** request bodies are a JSON object of at most 64 KiB; a larger
  `Content-Length` gets 413 `too_large`. The pane host reads and drops up to
  128 KiB of such a body (for at most one second) before it answers; a client
  that sends more may find the connection reset before it reads the answer.
  At most 16 connections at a time; a further one gets 503 `busy` at once and
  is closed. Each read on a connection waits at most 10 seconds; there is no
  deadline for the request as a whole. Each tmux call is limited to 3 seconds.
- **Every argument is checked again** by the pane host. Request bodies with
  fields that a call does not know are refused (400 `invalid`). No call takes
  a command line, an argument vector, a path or an environment.
- **Agent names** match `[a-z0-9][a-z0-9-]{0,39}`.
- **Slots:** each agent has a slot from 0 to `--max-agents` − 1 (default 10,
  at most 20). An agent keeps its slot until it is removed; no two agents
  share one. The pane host keeps the slots in its own file next to the homes,
  never inside a home.
- **`paneRef`** identifies one run of one pane:
  `<server-pid>:<session-id>:<created>:<pane-id>`, for example
  `4711:$0:1767268800:%0`. A restarted session has a different `paneRef`, even
  under the same agent name.
- **`{pane}`** is a tmux pane id (`%` and 1 to 9 digits), percent-encoded in
  the path (`%250` for `%0`). In query strings, `$` and `%` of a `paneRef` are
  percent-encoded too.
- For every call that is not a `GET`, the pane host prints one JSON line
  `{"ts": …, "method": …, "path": …, "status": …}` to standard output, without
  the body. The line does not say who called.

## Errors

Success is status 200. Errors are a JSON object:

```json
{"error": "pane_changed", "description": "the pane is not the one named by paneRef"}
```

| Status | `error` | When |
|---|---|---|
| 400 | `invalid` | An argument or the body is malformed, or the body has an unknown field. |
| 400 | `bad_request` | The request line or headers are malformed. |
| 400 | `profile` | Unknown profile. |
| 404 | `not_found` | No such endpoint, agent or session. |
| 405 | `method_not_allowed` | The endpoint exists, but not with this method. |
| 409 | `exists` | The agent already has a session (also one whose program has ended). |
| 409 | `leftover` | A home of this name without a slot remains; remove it with `DELETE /v1/agents/{agent}` first. |
| 409 | `limit` | All slots are taken, or `slot` is not below `--max-agents`. |
| 409 | `slot_taken` | Another agent has this slot. |
| 409 | `slot_mismatch` | The agent exists with another slot. |
| 409 | `pane_changed` | The agent's pane is not the one named by `paneRef` and the path; nothing was typed or read. |
| 409 | `pane_dead` | The program in the pane has ended; nothing was typed. |
| 409 | `wake_failed` | The wake file cannot be created (for example, something else is in its place). |
| 409 | `no_gateway` | `redeem-code` with `via` `gateway`: this version has no gateway setting. |
| 409 | `no_kernel` | `redeem-code` without a kernel address (`--kernel` or `I3CM_FLOTTE_KERNEL`). |
| 409 | `stale` | `redeem-code` taken after its `notAfter`: the caller no longer waits; nothing was made or redeemed. |
| 409 | `removed` | `redeem-code` made (`issuedAt`) before the agent was last removed; nothing was made or redeemed. |
| 413 | `too_large` | The body is larger than 64 KiB. |
| 501 | `not_implemented` | Method or call not available. |
| 502 | `tmux` | tmux reported an error or timed out, or the agent's tmux server did not end, or its home could not be removed. |
| 503 | `busy` | More than 16 connections. |
| 500 | `internal` | Unexpected error. |

## Calls

| Method | Path | Request body | Response 200 |
|---|---|---|---|
| GET | `/v1/health` | — | `{"version", "sessions", "agents", "maxAgents"}`: running sessions, agents with a slot, slots. |
| GET | `/v1/profiles` | — | Object from profile name to description. |
| GET | `/v1/sessions` | — | Array with one record per agent (below), with or without a session. |
| POST | `/v1/sessions` | `{"agent": "alpha", "slot": 0, "profile": "demo-agent"}`, optionally `"session"` and `"account"` (ids) | `{"agent", "slot", "paneRef", "registered", "reason"}` |
| DELETE | `/v1/sessions/{agent}` | — | `{"ok": true}` — ends the agent's tmux server and checks that it is gone; the home and the slot stay. 404 if no server was running. |
| GET | `/v1/panes/{pane}/capture?escapes=1&agent=…&ref=…` | — | `{"content", "paneRef", "state", "dead"}` |
| POST | `/v1/panes/{pane}/text` | `{"agent": "alpha", "text": "y", "paneRef": "…"}` | `{"ok": true}` |
| POST | `/v1/panes/{pane}/key` | `{"agent": "alpha", "key": "Enter", "paneRef": "…"}` | `{"ok": true}` |
| PUT | `/v1/agents/{agent}/redeem-code` | `{"slot": 0, "account": "…", "code": "…", "via": "kernel", "issuedAt": 1767225600000, "notAfter": 1767225610000}` | `{"exit": 0}`, and `joined` when the enrolment tool reports it — makes the home and slot if needed and redeems the code in the agent's home (below). |
| POST | `/v1/agents/{agent}/wake` | — | `{"ok": true}` — creates the wake file in the agent's home. |
| DELETE | `/v1/agents/{agent}` | — | `{"ok": true}` — ends the agent's tmux server and every process still running for the agent, deletes the home, frees the slot. Also removes a home left without a slot, and frees the slot of an agent whose home somebody deleted beside the pane host. If a step fails: 502, and the slot stays taken. Runs under the agent's lock, so never beside a redemption, and notes the time of the removal (also on 404), which later refuses a redemption made before it. |

### Starting a session

`POST /v1/sessions` creates the agent's home (mode 0700) on its first start,
starts a tmux server for the agent and one session from the profile in it. At
most one session per agent: a second start gives 409 `exists` until the
session is ended with `DELETE /v1/sessions/{agent}`.

The session program runs in the agent's home with a fixed environment: `PATH`,
`HOME`, `TMPDIR` and `TMUX_TMPDIR` in the home, `LANG`, and `I3CM_TOKEN_FILE`
(`~/.config/i3cm/token` in the home), `I3CM_SERVER` and `I3CM_TENANT` when the
pane host was given `--kernel` and `--tenant`. Nothing is taken over from the
pane host's own environment; tmux adds its own `TMUX` and `TMUX_PANE` for its
server.

The body may carry `session` and `account`, the kernel's ids of the agent's
session and of its account (both or neither; ids only, never a secret). With
them the pane host runs `i3cm-flotte-register` for the agent before the
program starts (the start waits at most 10 s): it links the session to the account with the
token in the agent's home. While someone else holds the session it tries again, for about two
minutes, beside the program. The program starts either way. The answer says how
it went:

```json
{"agent": "alpha", "slot": 0, "paneRef": "4711:$0:1767268800:%0", "registered": false, "reason": "no_token"}
```

`reason` is `no_account` (no ids given), `no_token` (no token file),
`unreachable` (no kernel address, or the kernel did not answer), `refused`
(the kernel refused the link) or `pending` (not done after 10 s; it goes on). The token never appears in an answer or a log.

### Session record

```json
{"agent": "alpha", "slot": 0, "paneRef": "4711:$0:1767268800:%0", "state": "trust_prompt", "dead": false}
```

`state` is one of:

| `state` | Meaning | `paneRef` |
|---|---|---|
| `running`, `trust_prompt`, `auth_prompt` | the program runs; the prompt states come from the screen | set |
| `exited` | the program in the pane has ended (`dead` is true) | set |
| `stopped` | the agent has a slot but no session | `null` |
| `unknown` | the agent's tmux server did not answer in time | `null` |
| `leftover` | a home without a slot (`slot` is `null`), found at start | `null` |

The prompt states come from the last three non-empty lines of the screen, so a
question answered further up no longer counts. They are a hint, never a
trigger: the pane host sends no key on its own. A tmux server that does not
answer affects only its own agent's record.

### Typing

`text` and `key` type only if the agent's current pane is exactly the one named
by `paneRef` and by `{pane}`. The check and the typing are one step for the
pane host. Otherwise the answer is 409 `pane_changed` and nothing arrives in
the pane.

- **`text`** is sent literally (`send-keys -l`): at most 1,024 characters, no
  control characters (`U+0000`–`U+001F`, `U+007F`–`U+009F`), so no newline
  and no tab. `$(…)`, backticks, quotes and a `;` at the end arrive as typed.
  Use `key` for Enter and other keys.
- **`key`** is one of `Enter`, `Escape`, `Tab`, `BSpace`, `Up`, `Down`, `Left`,
  `Right`, `Space`, `C-c`, `C-d`.

Changes from the 0.3 pane host: text is limited to 1,024 characters instead of
4,096, and every pane call names `agent` and `paneRef`.

### Capturing

`capture` returns the visible screen. With `escapes=1` (the default) it keeps
colours and attributes (SGR sequences) and removes every other escape sequence
— links (OSC 8), clipboard writes (OSC 52), window titles, device queries —
and every control character except newline and tab. With `escapes=0` it
returns plain text. Treat the content as untrusted text: a program in the
pane decides what it shows.

### Waking

`POST /v1/agents/{agent}/wake` creates the file `.i3cm-flotte/wake` in the
agent's home. It never follows a link and never waits: if something other
than a regular file is in its place, the answer is 409 `wake_failed`. The
watcher `i3cm-flotte-wait`, run by the agent's harness, takes the file
([operator/panehost.md](../operator/panehost.md#the-watcher-i3cm-flotte-wait)).
The fleet drone does not call `wake` in this version.

### Redeeming a code

`PUT /v1/agents/{agent}/redeem-code` with exactly `slot`, `account` (an id),
`code` (1 to 512 printable ASCII characters, no spaces), `via` (`kernel` or
`gateway`), `issuedAt` and `notAfter` redeems a code for the agent. `issuedAt`
is when the caller made the request and `notAfter` until when it may start,
both integers in milliseconds since the epoch, `notAfter` after `issuedAt` and
at most 60 s later. Caller and pane host share the clock (they run on one
machine, the socket is local).

1. It checks every field (400 `invalid`). `via` `gateway` is refused with 409
   `no_gateway`: this version has no gateway setting, so an account that
   redeems at a gateway cannot be enrolled this way yet, and the code is not
   used. Without a kernel address the answer is 409 `no_kernel`.
2. Under the agent's lock, before anything is made, it refuses a request
   whose `notAfter` has passed (409 `stale`: the caller has stopped waiting,
   for example because the pane host was held) and one whose `issuedAt` is not
   after the agent's last removal (409 `removed`). `DELETE /v1/agents/{agent}`
   takes the same lock and notes the time first, so a redemption either ends
   before the removal, which removes its token with the home, or is refused
   after it.
3. Under the same lock it makes the agent's home and slot as a start does
   (or checks them: `leftover`, `limit`, `slot_taken`, `slot_mismatch`), so the
   agent need not have started before.
4. It runs `i3cm-flotte-enroll --agent <agent> --account <account>` against
   the configured kernel, as the agent (in this stage the pane host's uid), in
   the agent's home with the agent's environment. The code goes only to the
   tool's standard input, never into its arguments, environment or a file.
5. It answers the tool's exit code (`exit`, 0 to 255; the codes are listed in
   [operator/panehost.md](../operator/panehost.md#agent-tokens-and-the-registration-of-a-pane)),
   or `124` when the tool did not end within 30 s and was killed. A line
   `joined=true` or `joined=false` on the tool's standard output becomes
   `joined`. The answer never holds the code or the token.

A tool that ran answers 200, whatever its exit code; the caller decides what
the exit code means. A failure to start the tool is 500 `internal`.

## Command line

```
i3cm-flotte-panehost --socket PATH --homes DIR [--max-agents N] [--profiles FILE]
                     [--tmux PATH] [--socket-mode MODE]
```

The options are described in
[operator/panehost.md](../operator/panehost.md#options).

## Code layout

| Path | Content |
|---|---|
| `panehost/panehost.py` | protocol, agents and slots, the socket server |
| `panehost/enroll.py`, `panehost/register.py` | the enrolment tool and the registration helper, run as the agent |
| `panehost/wait.py` | the watcher `i3cm-flotte-wait`, run by the agent's harness |
| `panehost/tmux.py` | one tmux server per agent, input rules, `paneRef` |
| `panehost/asagent.py` | every tmux call and file access for an agent, in one place |
| `panehost/state.py` | state detection and screen filter (unchanged from 0.3) |
| `panehost/__main__.py` | command line |
| `panehost/profiles.json` | the fixed start profiles |
| `panehost/tmux.conf` | configuration of every agent's tmux server |
| `panehost/demo.py` | the stand-in agent of the `demo-agent` profile |
| `image/Dockerfile.test` | test image: tests in the build, then the pane host |
| `tests/protocol/` | black-box tests of this protocol |
| `tests/panehost/` | what those cannot arrange: a process the pane host may not end, a SIGTERM or SIGINT at an exact moment |
