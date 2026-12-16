# Architecture decisions

Decisions that shape `fleetd`, in the format of MADR (Markdown Architectural
Decision Records). Each record states its context, the decision, the
alternatives considered and the consequences. A record is never rewritten in
substance: a later decision supersedes it and the old record points to its
successor. Status `proposed` marks a decision that is not yet taken.

Records 0011 to 0015 are accepted decisions for the planned i3cm module
`flotte`, which is specified; of it, only the pane host is built so far (in
development). Until it is built, the records
about 0.3 stay valid; records that the module will supersede say so in their
header.

New records start from [the template](0000-template.md).

| Record | Decision | Status |
|---|---|---|
| [0001](0001-own-tmux-server-per-service.md) | fleetd runs its own tmux server | accepted |
| [0002](0002-input-only-after-one-time-approval-ticket.md) | Input reaches a pane only after a one-time approval ticket | accepted; superseded by 0012 when the module is built |
| [0003](0003-browser-session-with-csrf-no-bearer-tokens.md) | Sign-in gives a browser session with CSRF, not a bearer token | accepted; superseded by 0011 when the module is built |
| [0004](0004-sessions-only-from-fixed-profiles.md) | Sessions start only from fixed profiles | accepted |
| [0005](0005-pane-host-in-separate-container-without-network.md) | Session programs run in a separate pane host without network | accepted; item 3 superseded by 0013 and 0014 when the module is built; module example: network to the kernel only, through a relay |
| [0006](0006-pane-host-answers-are-untrusted.md) | The web service treats every pane host answer as untrusted | accepted |
| [0007](0007-several-pane-hosts-addressed-by-host-and-name.md) | Several pane hosts, sessions addressed by host and name | accepted |
| [0008](0008-one-slow-pane-host-must-not-block-the-others.md) | One slow pane host must not block the others | accepted |
| [0009](0009-refuse-to-start-on-an-old-or-bad-setting.md) | Refuse to start on an old or bad setting | accepted |
| [0010](0010-audit-before-input.md) | The intent is audited before input is sent | accepted; superseded by 0012 when the module is built |
| [0011](0011-become-an-i3cm-module-with-a-fleet-drone.md) | fleetd becomes the i3cm module flotte on a2a, with a fleet drone per fleet | accepted, not built |
| [0012](0012-pane-access-only-through-the-kernel.md) | Pane access only through the kernel | accepted, not built; open questions decided 2026-12-07 |
| [0013](0013-one-container-image-per-fleet-one-uid-per-agent.md) | One container image per fleet, one uid per agent | accepted, not built |
| [0014](0014-agents-get-normal-network-access.md) | Agents get normal network access | accepted, not built |
| [0015](0015-waking-an-agent.md) | Waking an agent through a2a, keystrokes as an extra path | accepted, not built |
