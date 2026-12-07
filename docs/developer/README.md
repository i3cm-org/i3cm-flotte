# Developer guide

For programs that talk to `fleetd` 0.3.0, and for work on `fleetd` itself.

| Page | Content |
|---|---|
| this page | what an integration needs, the code layout |
| [api.md](api.md) | the HTTP API of the web service and the internal pane host API, with errors and limits |
| [module.md](module.md) | types, operations and profiles of the module `flotte` (in development) |
| [panehost-api.md](panehost-api.md) | the protocol of the module's pane host (in development) |

## Integrating with fleetd

- **The browser UI is the reference client.** It uses exactly the endpoints in
  [api.md](api.md); there is no hidden API.
- **There are no API tokens.** A client signs in with `POST /api/login`, keeps
  the session cookie and sends the CSRF token from the answer in
  `X-CSRF-Token` on every state-changing request. `Authorization` headers are
  ignored. Why: [decisions/0003](../decisions/0003-browser-session-with-csrf-no-bearer-tokens.md).
- **Address a session by pane host and name**:
  `/api/hosts/{host}/sessions/{name}`. In the one-process layout the pane host
  is called `local`.
- **List requests always answer.** `GET /api/sessions` and `GET /api/hosts`
  return within about 3 seconds and report each pane host as `ok`, `slow` or
  `down`. A missing session means "ended" only if its pane host is `ok`.
- **Input takes two calls**, `input/prepare` and `input/confirm`, from the same
  browser session, with the same input, within 120 seconds. A program that
  holds a session can perform both; the two steps protect against forged or
  replayed requests, not against the holder of the cookie.
- **Screen content is untrusted text.** The server passes only SGR escape
  sequences; render it as text, never as HTML.
- **Errors** carry `error`, `description` and `hint`; the ids are listed per
  endpoint in [api.md](api.md#errors).

The pane host API is internal. It is documented to show what crosses the
boundary between the two parts, not as a stable interface.

## Code layout

| Path | Content |
|---|---|
| `fleet/server.py` | web service: HTTP handler, command line, pane host configuration |
| `fleet/auth.py` | password hash, sign-in lock-out, browser sessions, tickets |
| `fleet/audit.py` | append-only JSON-lines audit log |
| `fleet/panehost.py` | pane host (local and over the socket), client guard, profile table |
| `fleet/tmux.py` | thin wrapper around the own tmux server, input rules |
| `fleet/state.py` | state detection and screen filter |
| `fleet/demo.py` | the stand-in agent of the `demo-agent` profile |
| `static/` | browser UI, vendored xterm.js |
| `tests/test_fleet.py` | test suite (standard library `unittest`) |
| `panehost/`, `image/`, `tests/protocol/` | the module's pane host, its test image and black-box tests (in development; [panehost-api.md](panehost-api.md#code-layout)) |

Tests run in the container build; see
[operator/README.md](../operator/README.md#running-the-tests).

## Planned: types, operations and hooks of the module

> **Planned, not built.** When `fleetd` becomes the i3cm module `flotte`
> ([architecture.md](../architecture.md#planned-flotte-as-an-i3cm-module)),
> integrations will use the kernel's API instead of this HTTP API: fleets,
> agents and sessions as kernel types, operations to start and stop sessions,
> and the kernel's rights and audit around them. Pane access goes only through
> the kernel's `showpane` (snapshot) and `sendkeys` (input, at most 1,024
> characters, audited word for word, answered as "accepted"), with the write
> right held by the account that started the session until the run ends (as
> specified, an agent account too; may change); the snapshot needs a pane profile for the agent
> ([decisions/0012](../decisions/0012-pane-access-only-through-the-kernel.md)).
> Agents are participants of the i3cm module a2a
> ([i3cm-a2a](https://github.com/i3cm-org/i3cm-a2a)); messages to and from
> them, and waking them, go through a2a
> ([decisions/0015](../decisions/0015-waking-an-agent.md)). The two-step
> approval ticket of 0.3 is not part of the planned API; a preview before
> sending is a step of the UI only, and programs send directly. The
> type and operation names are not fixed yet and will be documented here when
> they are built. The HTTP API of 0.3 is then transitional.
>
> The module is now in development: [module.md](module.md) documents its types and
> operations as built against a kernel mock.
