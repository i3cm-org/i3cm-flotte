# Administration of users and rights

This page is for whoever decides who may watch the sessions, start them and
send input. In `fleetd` 0.3.0 that is set by the operator's configuration; the
rules below are fixed in the code.

| Page | Content |
|---|---|
| this page | users and sign-in, profiles, who may read and write, approving input |
| [module.md](module.md) | profiles and rights of the module `flotte` (in development) |

## Users and sign-in

There is **one user**. Its name is set with `--user` / `FLEET_USER` (default
`admin`), its password hash in the password file
([operator/configuration.md](../operator/configuration.md#serve)). There are
no roles, groups or per-session permissions.

- Create or change the password with `python3 -m fleet hash-password`
  (at least 12 characters) and replace the password file; the web service
  reads it at start, so restart it afterwards.
- A sign-in lasts 8 hours and is not extended by activity. Sign-out, or a
  restart of the web service, ends it.
- After 5 failed sign-ins from one address, or 50 in total, within 60 seconds,
  sign-in is refused until the window has passed.
- There are no API tokens: every client signs in like the browser.

## Profiles

A session is started from a named profile, never from a command supplied by
the client. The profiles are built in:

| Profile | Command |
|---|---|
| `shell` | Interactive `bash` without rc files. |
| `clock` | Prints the UTC time every second. |
| `demo-agent` | A stand-in for an agent CLI: asks "Do you trust this folder? [y/N]"; after `y` or `yes` it echoes each line until `quit`, any other answer ends it with "Not trusted". |

There is no option to add profiles at run time. They are defined in
`DEFAULT_PROFILES` in `fleet/panehost.py`. Profiles and the session limit
(8 per pane host) belong to the pane host: the web service passes only a
session name and a profile name, and the pane host checks both again.

`shell` gives the signed-in user an interactive shell with the rights of the
pane host. Leave it in only where that is intended.

Session names must match `[a-z0-9][a-z0-9-]{0,39}` and are unique per pane
host; the same name on two pane hosts is two sessions. When the process of a
session ends, its pane stays visible (state `exited`) until the session is
ended in the UI.

## Who may read and who may write

| Action | Needs |
|---|---|
| See the session list, screens and the newest audit records | signed in |
| Start or end a session | signed in, plus Origin and CSRF checks |
| Send input to a pane | signed in, Origin and CSRF checks, and a one-time approval ticket |

Without a sign-in only the static UI files, `GET /healthz` and the sign-in
itself are reachable. Ending a session asks for confirmation in the browser;
that is a dialog, not a server-side check.

Who can reach the web service at all is decided by the operator: the bind
address, the TLS proxy and the optional Host allow-list
([operator/security.md](../operator/security.md)).

## The view

The session list refreshes every 2 seconds and shows, for each session, its
pane host, a state badge and the last 8 lines of the visible screen. A pane
host that does not answer in time or fails is named in a "Not answering"
line, and its sessions are missing until it answers again. New sessions are
started on the pane host picked in the chooser, with one of that pane host's
profiles. The detail view redraws the selected pane about every 0.7 seconds
in a terminal widget with keyboard input and links disabled. Only colours and
text attributes (SGR) of the pane's escape sequences reach the browser.

| State | Meaning |
|---|---|
| `running` | The process is alive and no pattern matched. |
| `trust_prompt` | The last three non-empty lines of the visible screen contain a known folder-trust question. |
| `auth_prompt` | The same lines contain a known sign-in prompt. |
| `exited` | The process in the pane has ended. |

The state is a hint for the person watching. `fleetd` never sends a key on its
own.

## Approving input

Typing into the terminal view does nothing. Input takes two steps:

1. **Preview.** Enter text and choose named keys to send after it, then press
   *Preview*. The server validates the input, refuses if the process has
   ended, and returns a one-time approval ticket together with the input
   exactly as it will be sent.
2. **Confirm.** The UI shows target session, pane host and pane, text and
   keys; invisible and direction-changing characters are shown as `\u`
   escapes. On *Send now* it posts the ticket with the same input. The server
   accepts the ticket only once, only within 120 seconds, only from the
   browser session that prepared it, and only for the same pane and the same
   input. It then writes an `input.attempt` audit record, sends the text
   literally (`tmux send-keys -l`) followed by the keys, and writes
   `input.sent`.

Rules for input:

- Text: at most 4096 characters, no control characters (no line breaks, tabs
  or escape characters). Control input goes only through the key list.
- Keys: at most 8 of `Enter`, `Escape`, `Tab`, `BSpace`, `Up`, `Down`, `Left`,
  `Right`, `Space`, `C-c`, `C-d`.
- **Secret**: with "Contains a secret" ticked, the audit log keeps only the
  length and the SHA-256 of the text, and the confirmation shows only its
  length. The text still reaches the pane in clear and may be echoed there.

A ticket is tied to the pane it was prepared for: the pane host, the tmux
server process, the session id and creation time, and the pane id. A session
that was ended and started again under the same name is a different target,
and so is a session of the same name on another pane host.

A ticket is consumed by the first confirm attempt that passes input validation
and presents it, whether or not that attempt succeeds; a request rejected as
`input.invalid` (400) leaves the ticket unused. If the audit log cannot be
written, nothing is sent (503 `audit.unavailable`).

**Before you confirm**, read the preview. The ticket guarantees that what is
sent equals what was shown; it does not help if hostile pane output talked
you into the input. And it is not proof of a human: whoever holds the session
cookie can perform both steps.

The audit records are described in
[operator/README.md](../operator/README.md#audit-log).

## Planned: rights from kernel profiles

> **Planned, not built.** When `fleetd` becomes the i3cm module `flotte`
> ([architecture.md](../architecture.md#planned-flotte-as-an-i3cm-module)),
> sign-in and rights come from the i3cm kernel. Rights to view fleets and to
> start sessions are then given by kernel profiles to people and groups, per
> fleet. Viewers of a fleet see the state of its sessions; a snapshot of a
> pane through the kernel's `showpane` needs a pane profile for that agent.
> The right to write to a session through `sendkeys` follows the account that
> started it until the run ends (as specified, an agent account too; may
> change). Only a person passes
> it on, and only to other people, to read or to write; an agent account
> with the right of its own types too. Every input leaves a line in the
> kernel's audit with its length, not its text, and
> snapshot requests are audited too
> ([decisions/0012](../decisions/0012-pane-access-only-through-the-kernel.md)).
> The single user and password file of 0.3 then go away.
>
> - The UI shows a preview before sending; it is a step of the UI only. The
>   two-step approval ticket of 0.3 is not part of the planned design.
>
> Input text stays word for word in earlier versions of the session whose
> job carried it to the drone, and with them in the backup (in the kernel's
> audit too, where a kernel before v0.13.0-alpha.2 wrote it): tell users
> not to type into a pane what is secret. Agents get normal network access
> ([decisions/0014](../decisions/0014-agents-get-normal-network-access.md)),
> so give them only credentials they may lose, and put agents that must not
> see each other's data into different fleets
> ([decisions/0013](../decisions/0013-one-container-image-per-fleet-one-uid-per-agent.md)).
>
> The module is now in development: [module.md](module.md) documents its profiles and
> rights.
