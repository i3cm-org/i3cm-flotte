# 0012 — Pane access only through the kernel

- Status: accepted
- Date: 2026-12-06
- Updated: 2026-12-07 (open questions decided)

## Context

A pane running an agent harness is a command channel: whoever can type into it can answer trust questions, approve tool calls and type commands. In 0.3, fleetd guards this channel itself, with its own sign-in, a two-step approval ticket ([0002](0002-input-only-after-one-time-approval-ticket.md)), a browser session with CSRF ([0003](0003-browser-session-with-csrf-no-bearer-tokens.md)) and its own audit log ([0010](0010-audit-before-input.md)). As an i3cm module ([0011](0011-become-an-i3cm-module-with-a-fleet-drone.md)), flotte should not keep a second set of rights and audit next to the kernel's.

## Decision

1. Pane access goes only through the i3cm kernel, with two commands: `showpane` returns a snapshot of an agent's pane on request, `sendkeys` types input into it. Typing into a pane by other means, such as running tmux directly, is not a provided way. `sendkeys` answers that the input was accepted, not that it was typed: the input becomes a job for the fleet drone, which expires if the drone does not take it up in time (specified as 30 seconds; may change).
2. `showpane` needs the right to read the agent's session object, `sendkeys` the right to write to it. Rights come from the kernel's rooms and profiles; there is no separate kind of right for panes. The snapshot itself is shown only to an account that also holds a pane profile for that agent (given to the starter, or passed on by the starter); with only the right to read the session, an account sees the session's state and no snapshot.
3. The account that started a session gets the write right when it starts; the right ends with that run. Only a person passes the right on, and only to other people, to read or to write. Anyone else writes only with a right of their own. Specified, may change: the starter may be an agent account as well as a person, and a right that was passed on cannot be passed on again.
4. The kernel runs both commands only when an account asked for them directly, not when they are called from other module code, a hook or a schedule.
5. Every `sendkeys` writes an audit record in the kernel: who, to which agent, and the input word for word. The input is also kept word for word in the job that carries it to the drone, and with it in the job's versions. To keep the whole input in the record, one call accepts at most 1,024 characters. Snapshot requests are audited too: who asked, for which agent, without the screen content, at most one record per minute for each account and agent.
6. How the input reaches the fleet drone is the module's own matter; the drone acts only on what it reads from the kernel.

## Alternatives considered

- **Keep the 0.3 path (own sign-in, tickets, own audit log):** two sets of rights and audit to secure, and none of the kernel's rights per fleet.
- **A separate kind of right for writing to panes:** the kernel's rooms and profiles already express who may write; a second kind of right would be a second system to reason about.
- **Unlimited input length:** the audit record would have to shorten or summarise long input, and then no longer show exactly what was typed.

## Consequences

Viewing and typing follow the same rights and audit as every other change in i3cm. Input text is stored word for word in the kernel's audit and in the job, and with them in the backup: do not type secrets into panes. A snapshot can show secrets as well; who asked for it can be looked up. Snapshots that the module stores become kernel versions and are in the backup too. When the module is built, this record supersedes [0002](0002-input-only-after-one-time-approval-ticket.md) and [0010](0010-audit-before-input.md); they stay valid for 0.3.

## Decided since

The three open questions of the first version of this record are decided:

1. **Preview and confirm** is a step of the module's user interface only. The kernel keeps no approval objects; the command line and agents send directly.
2. **The write right is passed on only to people.** This concerns passing it on, not typing: every account that holds the write right itself, an agent account too, types through `sendkeys`, with the same audit.
3. **Input text stays word for word** in the audit and the backup. The documentation and the input field warn: do not type into a pane what is secret.

**Later (0.8.0):** from kernel v0.13.0-alpha.2 on, the audit record names the length of an input, no longer its text; records written by a kernel before that keep it. The input still stays word for word in earlier versions of the session and in the backup. See [What is kept of an input](../tenant-admin/module.md#what-is-kept-of-an-input).

## Open questions

- **Named keys:** the kernel's input command takes text and Enter only. Keys such as Escape, Tab, arrows or Ctrl-C, which some trust questions need, are not available through it yet.
