# Documentation

Where to start, by what you want to do. The documentation describes `fleetd`
0.3.0 as it is built. Parts marked **planned** describe the i3cm module
`flotte` that follows it: 0.3.0 is built; the module, its pane host and its
fleet drone are at version 0.9.0 (before 1.0, names and formats may still
change; see [release-notes/0.9.0.md](release-notes/0.9.0.md)).

| You want to | Read |
|---|---|
| Understand how the parts fit together | [architecture.md](architecture.md), then [decisions/](decisions/README.md) for why |
| Run fleetd | [operator/README.md](operator/README.md), [operator/configuration.md](operator/configuration.md) |
| Upgrade from 0.2 | [operator/README.md](operator/README.md#upgrade-from-02-to-03) |
| Know what is protected and what is not | [operator/security.md](operator/security.md) |
| Decide who may start sessions and send input | [tenant-admin/README.md](tenant-admin/README.md) |
| Call the HTTP API from a program | [developer/README.md](developer/README.md), [developer/api.md](developer/api.md) |
| Install the module `flotte`: what to check first, and the way back | [operator/module-install.md](operator/module-install.md) |
| Run the module's pane host (in development) | [operator/panehost.md](operator/panehost.md), [developer/panehost-api.md](developer/panehost-api.md) |
| Work with the module `flotte` (0.9.0, needs kernel 0.13.0-beta.1 and the module `tasks` 0.7.0-alpha.11) | [developer/module.md](developer/module.md), [tenant-admin/module.md](tenant-admin/module.md), [operator/drone.md](operator/drone.md) |
| See what changed in the module, and how to upgrade | [release-notes/0.9.0.md](release-notes/0.9.0.md) (from 0.8.4), [release-notes/0.8.4.md](release-notes/0.8.4.md) (from 0.8.3), [release-notes/0.8.3.md](release-notes/0.8.3.md) (from 0.8.2), [release-notes/0.8.2.md](release-notes/0.8.2.md) (from 0.8.1, 0.8.0 and 0.7, and straight from 0.4), [release-notes/0.8.1.md](release-notes/0.8.1.md) (from 0.8.0), [release-notes/0.8.0.md](release-notes/0.8.0.md) (from 0.7), [release-notes/0.7.0.md](release-notes/0.7.0.md) (from 0.6), [release-notes/0.6.0.md](release-notes/0.6.0.md) (from 0.5), [release-notes/0.5.0.md](release-notes/0.5.0.md) (from 0.4) |
| See where fleetd is going | [architecture.md](architecture.md#planned-flotte-as-an-i3cm-module), [decisions/0011](decisions/0011-become-an-i3cm-module-with-a-fleet-drone.md) to [0015](decisions/0015-waking-an-agent.md) |

## Quickstart

Run `fleetd` on your machine in a few commands: see
[operator/README.md](operator/README.md#run-locally) (local run with Python and
`tmux`) or [operator/README.md](operator/README.md#install-with-compose) (two
containers with compose).
