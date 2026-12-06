# 0009 — Refuse to start on an old or bad setting

- Status: accepted
- Date: 2026-12-04

## Context

In 0.2 the web service read `FLEET_PANE_HOST`. In 0.3 it reads `FLEET_PANE_HOSTS`. An upgraded deployment that still sets the old variable would, without a check, quietly run the session programs in the web service's own process — without the separation the operator set up.

## Decision

1. `serve` exits with status 2 and names the new variable if only the old `FLEET_PANE_HOST` is set.
2. Every other invalid setting (password file, socket paths, pane host entries) also stops the start with status 2. Known gaps in 0.3: `FLEET_SECURE_COOKIE` counts only the exact value `1` as on, and a non-integer `FLEET_PORT` ends with a traceback instead of status 2.
3. A default applies only when a setting is absent, never when it is present but invalid.

## Alternatives considered

- **Fall back to the one-process layout with a warning:** warnings are overlooked, and the fallback removes a security boundary.
- **Read the old variable as a single pane host:** keeps 0.2 configurations alive with a name nobody chose.

## Consequences

Misconfigurations show up at start. Upgrades from 0.2 need a configuration change before the service starts again.
