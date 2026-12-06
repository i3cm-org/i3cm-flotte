# 0015 — Waking an agent

- Status: accepted
- Date: 2026-12-06

## Context

An agent harness that has finished its work waits for new input. When a message arrives for it, someone has to tell it. In 0.3 a person sees a waiting session in the browser and types into it. In the planned module, agents are participants of the i3cm module a2a ([i3cm-a2a](https://github.com/i3cm-org/i3cm-a2a)): they receive messages there, and questions from agents to people are a2a threads.

## Decision

1. Agents are woken through a2a: messages for an agent wait in its a2a mailbox, and the agent reads them with its own credentials. How a waiting harness is told that a message has arrived is not specified yet.
2. In addition, an agent can be woken by keystrokes into its pane through `sendkeys` ([0012](0012-pane-access-only-through-the-kernel.md)), with the same rights and audit as any other input.

## Alternatives considered

- **Only through a2a:** an agent that has stopped listening stays deaf until a person notices.
- **Only by keystrokes:** every wake-up would be a write to the pane, and messages would bypass a2a's mailboxes and threads.

## Consequences

The normal path needs no write to the pane. The keystroke path is a write like any other: it needs the write right and is audited word for word.
