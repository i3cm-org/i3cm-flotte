# Architecture decisions

Decisions that shape `fleetd`, in the format of MADR (Markdown Architectural
Decision Records). Each record states its context, the decision, the
alternatives considered and the consequences. A record is never rewritten in
substance: a later decision supersedes it and the old record points to its
successor. Status `proposed` marks a decision for a design that is not built.

New records start from [the template](0000-template.md).

| Record | Decision | Status |
|---|---|---|
| [0001](0001-own-tmux-server-per-service.md) | fleetd runs its own tmux server | accepted |
| [0002](0002-input-only-after-one-time-approval-ticket.md) | Input reaches a pane only after a one-time approval ticket | accepted |
| [0003](0003-browser-session-with-csrf-no-bearer-tokens.md) | Sign-in gives a browser session with CSRF, not a bearer token | accepted |
| [0004](0004-sessions-only-from-fixed-profiles.md) | Sessions start only from fixed profiles | accepted |
| [0005](0005-pane-host-in-separate-container-without-network.md) | Session programs run in a separate pane host without network | accepted |
| [0006](0006-pane-host-answers-are-untrusted.md) | The web service treats every pane host answer as untrusted | accepted |
| [0007](0007-several-pane-hosts-addressed-by-host-and-name.md) | Several pane hosts, sessions addressed by host and name | accepted |
| [0008](0008-one-slow-pane-host-must-not-block-the-others.md) | One slow pane host must not block the others | accepted |
| [0009](0009-refuse-to-start-on-an-old-or-bad-setting.md) | Refuse to start on an old or bad setting | accepted |
| [0010](0010-audit-before-input.md) | The intent is audited before input is sent | accepted |
| [0011](0011-become-an-i3cm-module-with-a-fleet-drone.md) | fleetd becomes the i3cm module flotte with a fleet drone | proposed |
