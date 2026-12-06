# 0012 — Pane access only through the kernel

- Status: accepted
- Date: 2026-12-06

## Context

A pane running an agent harness is a command channel: whoever can type into it can answer trust questions, approve tool calls and type commands. In 0.3, fleetd guards this channel itself, with its own sign-in, a two-step approval ticket ([0002](0002-input-only-after-one-time-approval-ticket.md)), a browser session with CSRF ([0003](0003-browser-session-with-csrf-no-bearer-tokens.md)) and its own audit log ([0010](0010-audit-before-input.md)). As an i3cm module ([0011](0011-become-an-i3cm-module-with-a-fleet-drone.md)), flotte should not keep a second set of rights and audit next to the kernel's.

## Decision

1. Pane access goes only through the i3cm kernel, with two commands: `showpane` returns a snapshot of an agent's pane on request, `sendkeys` types input into it. Typing into a pane by other means, such as running tmux directly, is not a provided way.
2. `showpane` needs the right to read the agent's session object, `sendkeys` the right to write to it. Rights come from the kernel's rooms and profiles; there is no separate kind of right for panes.
3. The person who started a session gets the write right when it starts and may pass it on. Anyone else writes only with a right of their own.
4. The kernel runs both commands only when an account asked for them directly, not when they are called from other module code, a hook or a schedule.
5. Every `sendkeys` writes an audit record in the kernel: who, to which agent, and the input word for word. To keep the whole input in the record, one call accepts at most 1,024 characters. Snapshot requests are audited too: who asked, for which agent, without the screen content, at most one record per minute for each account and agent.
6. How the input reaches the fleet drone is the module's own matter; the drone acts only on what it reads from the kernel.

## Alternatives considered

- **Keep the 0.3 path (own sign-in, tickets, own audit log):** two sets of rights and audit to secure, and none of the kernel's rights per fleet.
- **A separate kind of right for writing to panes:** the kernel's rooms and profiles already express who may write; a second kind of right would be a second system to reason about.
- **Unlimited input length:** the audit record would have to shorten or summarise long input, and then no longer show exactly what was typed.

## Consequences

Viewing and typing follow the same rights and audit as every other change in i3cm. Input text is stored word for word in the kernel's audit and with it in the backup: do not type secrets into panes. A snapshot can show secrets as well; who asked for it can be looked up. Snapshots that the module stores become kernel versions and are in the backup too. When the module is built, this record supersedes [0002](0002-input-only-after-one-time-approval-ticket.md) and [0010](0010-audit-before-input.md); they stay valid for 0.3.

## Open questions

- **Open question 1:** whether the module's user interface keeps a preview-and-confirm step on top of `sendkeys`, as in 0.3, or sends input directly.
- **Open question 2:** whether the write right to a session may be passed on to agent accounts, or only to people.
- **Open question 3:** whether input text stays in the audit and the backup word for word, as specified now, or can later be redacted there.
