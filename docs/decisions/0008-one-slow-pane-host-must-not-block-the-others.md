# 0008 — One slow pane host must not block the others

- Status: accepted
- Date: 2026-12-04

## Context

With several pane hosts, one that hangs or answers slowly could hold the web service's request threads and make every other pane host unusable.

## Decision

1. List requests ask all pane hosts in parallel and answer within 3 seconds, reporting each as `ok`, `slow` or `down`.
2. A guard per pane host allows at most 4 calls in flight; further calls fail at once.
3. After a failure, calls to that pane host fail at once for 15 seconds.
4. The example deployment sets no start order, so a broken pane host does not keep the web service from starting.

## Alternatives considered

- **Wait for every pane host:** the slowest decides for all.
- **Hide failed pane hosts silently:** people would read a missing session as ended.

## Consequences

The cost of a bad pane host is bounded, not zero: four or more stalling pane hosts can still delay list answers. Sessions of a pane host that does not answer disappear from the list while it is `slow` or `down`.
