# 0003 — Sign-in gives a browser session with CSRF, not a bearer token

- Status: accepted
- Superseded when the module is built: see [0011](0011-become-an-i3cm-module-with-a-fleet-drone.md). Valid for 0.3.
- Date: 2026-12-04

## Context

A token that can write to panes is stored somewhere, in a file or a variable, and sooner or later becomes readable by an agent — which could then approve its own prompts.

## Decision

1. The API has no API keys and ignores `Authorization` headers.
2. Sign-in with one user and a PBKDF2 password hash creates a browser session: a random cookie (`HttpOnly`, `SameSite=Strict`, with TLS `Secure` and `__Host-` prefix) and a separate CSRF token, for 8 hours.
3. State-changing requests need the cookie, an acceptable `Origin` and the CSRF token in `X-CSRF-Token`; bodies must be JSON.
4. Only the password hash is stored; everything derived from a sign-in lives in the browser and in the service's memory.

## Alternatives considered

- **API tokens for programs:** they end up readable by the programs that are being controlled.
- **HTTP basic authentication:** the browser resends the password on every request and cannot sign out.

## Consequences

A program can use the API only by signing in with the password. A restart signs everyone out. Scripted clients have to keep a cookie and a CSRF token.
