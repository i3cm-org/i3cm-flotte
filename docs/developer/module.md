# The module `flotte`: types, operations, profiles

> **In development, not released.** The module needs kernel 0.12.7 or later (WIT
> `i3cm:module@0.11.0`: pane routes, `directOnly`, `humanOnly`, `secretResult`, agent accounts of
> a module that its carrier can delete; the frame that opens pages by level; the command line
> `i3cm op`). Its logic, the drone's control part and the pages are tested against
> `tests/mock-kernel/`, a small stand-in for the kernel's HTTP API, and have not yet run against
> a live kernel. The mock does not answer `module.upgrade_pending` or `module.no_runtime`. Names
> and formats may still change.

The module keeps fleets of agent sessions as kernel objects. A pane is read and typed into only
through the kernel, with the kernel's rights and audit; the fleet's drone types only what it read
as a job from the kernel and claimed there.

| Page | Content |
|---|---|
| this page | types, rooms, operations, filters, schedule, pages, errors, code layout |
| [panehost-api.md](panehost-api.md) | the protocol between the drone and the pane host |
| [../tenant-admin/module.md](../tenant-admin/module.md) | profiles and who may do what |
| [../operator/drone.md](../operator/drone.md) | running a fleet drone |

## Rooms and types

The module has one room, `flotte`. Below it the module's account creates one room per fleet, and
below that one room per agent and the room `_accounts`, which holds the agent accounts the module
makes for the fleet (an account is deleted with its agent, but the agent's room only after the
wipe, so they do not lie in an agent's room). Rights act at these rooms.

The module's own account (its carrier, profile `system`) holds `delete` on `base:AgentAccount` in
the room `flotte`, which reaches every `_accounts`. The right reaches every agent account below
`flotte`, also one a tenant administrator put there, so the module deletes an account at exactly
one place in its code, and only after the kernel's `account-info` has confirmed that the module
made it (`origin` `module:flotte`); a unit test checks that there is no other. No other profile of
the module carries `delete`.

The carrier assigns `operator` (to whoever creates a fleet), `drone`, `agent`, `paneViewer`,
`paneWriter` and `paneOwner`. An assignment names its profile in its attribute `profile`
(`<module>:<name>`); its one reference is `holder`. The kernel lets whoever creates or ends an
assignment hand on only rights they hold themselves at that room (`grant.beyond_own`), so the
profile `system` holds every right of these profiles, `create` on the markers `StartRight`,
`ShareRight` and `DroneRight` included. No object of a marker type is ever made: `guard` refuses
it, for the carrier too. The carrier never assigns `viewer` or `fleetAdmin`; a tenant
administrator does.

No reference of the module's types to an account or a person is required: when the kernel deletes
an account, the references to it end with it (the module's hooks do not run for that), and no
fleet, agent, session or job stops the deletion.

| Type | Lies in | Content |
|---|---|---|
| `flotte:Fleet` | the fleet's room | `name` (unique), `state` (`requested`, `running`, `stopped`, `retired`), `maxAgents` (1 to 20: a person sponsors at most 20 agent accounts of one module), `profiles` (as the drone reports them), `sealKey`, `droneVersion`, `startedAt`, `droneAssignment` (the assignment of `flotte:drone` made for the bound drone), `accountsRoom` (the room `_accounts`), reference `drone` |
| `flotte:Agent` | the fleet's room | `name` (unique in the room), `slot`, `profile`, `state` (`active`, `removing`), `accountAssignment` (the assignment of `flotte:agent` made for the agent's account), references `fleet` and `account` (the account meant for the agent) |
| `flotte:Session` | the agent's room | `state` (`stopped`, `starting`, `running`, `trust_prompt`, `auth_prompt`, `exited`), `stateSince`, `paneRef`, `startedAt`, `mailSince`, the report counters `reportDay`, `reportCount`, `lastReportAt`, `holders` (the pane profiles assigned for this run, `<mode>:<account>:<assignment>`), `agentName` and `accountId` (copied for holders of a pane profile, who may read neither the agent nor its account), references `agent`, `account`, `startedBy` |
| `flotte:Screen` | the agent's room | the last snapshot in the text `flotte:screen`, `at`, `paneRef`, reference `session`; earlier snapshots are versions |
| `flotte:Job` | the agent's room | `kind` (`screen`, `start`, `stop`, `keys`, `enroll`, `wipe`), `state` (`open`, `claimed`, `done`, `failed`, `expired`, `unknown`), `requestedAt`, `claimedAt`, `closedAt`, `paneRef`, `payload` and `enter` for inputs, `error` (`pane_changed`, `host_down`, `rejected`, `not_running`, `drone_timeout`, `stale_key`, `code_expired`), references `session` and `requestedBy` (optional: it ends when that account is deleted) |
| `flotte:AdminRight`, `flotte:StartRight`, `flotte:ShareRight`, `flotte:DroneRight` | — | markers: no object of them exists; `create` on one in a profile means "may call these operations here" |

Every object of the module is written only by the module's own account inside an operation; a
direct write through the object API is refused (`flotte.managed`, by the `before` hook `guard`).
One write is let through: the account in `Agent.account` links the reference `account` of that
agent's own session to itself (`POST /v1/orders` with `{"op": "link", "reference":
"flotte:Session.account", "from": <session>, "to": <own account>}`). That is how an agent registers
its pane. Unlinking it, linking it to another account or at another session, and any other write
by the agent are refused; only the module ends a registration. Names of fleets and agents
match `[a-z0-9][a-z0-9-]{0,39}`.

## Operations

`POST /v1/modules/flotte/ops/{op}` with a JSON body. Every operation below except the data
sources `overview` and `jobs` is `directOnly`: it runs only when an account calls it itself, never
through `call`, a hook or a schedule. Those marked *person* are also `humanOnly`. The hook `guard`
(refuses direct writes) and the schedule `tick` are run by the kernel only.

| Operation | Who | Parameters | Effect |
|---|---|---|---|
| `createFleet` | fleet administrator, person | `name`, `maxAgents` | fleet and its room |
| `bindDrone` | fleet administrator, person | `fleet`, `drone` | binds a drone account, assigns it the profile `drone` at the fleet's room; a new binding ends the old one |
| `retireFleet` | fleet administrator, person | `fleet` | refused while the fleet has agents (`flotte.fleet_not_empty`); ends the drone's profile |
| `addAgent` | fleet administrator, person | `fleet`, `name`, `profile` | agent with the lowest free slot, its session and room |
| `createAccount` | fleet administrator, person, with a token of their own | `agent` | makes the agent's account (`create-agent-account`) named `<fleet>/<agent>` in the fleet's room `_accounts`, the caller its sponsor; assigns it `flotte:agent` at the agent's room; refused if the agent has an account (`flotte.account_exists`) |
| `issueCode` | the account's sponsor, person, with a token of their own | `agent`, `force` (optional) | a redemption code for the agent's account, 60 minutes, once (`issue-redeem-code`); first ends every token and the open code of the account (`revoke-tokens`), so **a new code ends the agent's current token at once**, not only when the code is redeemed; answers `code`, `expires` and `revoked` (the number of tokens ended). While the agent's session is not `stopped` or `exited` it refuses with `flotte.session_running` (`params.sessionState`), ends no token and makes no code, unless `force: true`: then a running agent loses its access to the kernel at once, until the new code is redeemed. Refused for a retired fleet (`flotte.fleet_retired`), an agent being removed (`flotte.agent_removed`), an agent without an account (`flotte.no_account`), an account the module did not make (`flotte.foreign_account`: a tenant administrator made it and gives its code) and a caller who is not the account's sponsor (`404 flotte.not_sponsor`, checked with `account-info` before any token ends). Every check of the module comes before a token ends; when the kernel still refuses the code (`agent.inactive`, `agent.token_required`), it aborts the whole operation and the tokens stay valid. Marked `secretResult`: the kernel never keeps the answer, and a repeat with the same `Idempotency-Key` answers `409 idempotency.secret_result`; a repeat without the key is a new call and ends the tokens again |
| `linkAccount` | fleet administrator, person | `agent`, `account` | makes an active agent account the module did not make the agent's account: first assigns it `flotte:agent` at the agent's room and binds it; then an earlier account loses its assignment and its registration, and last, if the module made it, its tokens end and it is deleted. An account a person invited or another module made (the kernel refuses it the profile), a drone, a switched-off account, an account the module made, or one bound to another agent gives `flotte.bad_account`, and nothing changes. The operation is one order: if ending the earlier account's tokens or deleting it fails (the kernel refuses to delete an account that holds assignments or memberships outside the module's rooms; the module answers `409 flotte.account_not_deleted`, the kernel's error id in `params.kernelError`), the kernel aborts all of it, the new binding included: the earlier account stays active, bound and registered. A repeated call does the whole change again (it never answers `unchanged` while the earlier account is still there). It registers nothing: the agent does that with its own token |
| `removeAgent` | fleet administrator, person | `agent` | a `wipe` job; the slot is free once the drone has wiped the home. An account the module made ends its tokens and is **deleted** (this cannot be undone; it no longer counts against its sponsor's 20). An account a tenant administrator made is only unbound and stays as it is. If the kernel refuses to delete the account (it holds assignments or memberships outside the module's rooms), the module answers `409 flotte.account_not_deleted` (the kernel's error id in `params.kernelError`) and the whole operation is aborted and the agent stays: the sponsor or a tenant administrator ends those assignments, or a tenant administrator deletes the account, then remove the agent again |
| `startSession`, `stopSession` | operator of the fleet | `agent` | a `start` or `stop` job; the starter holds `paneOwner` at the agent's room for the run |
| `showPane` | reader of the session; only through `GET /v1/agents/{account}/pane` | `agent`, `object` (from the kernel) | the last snapshot in `text` with its age; asks the drone for a new one when it is older than 10 s (within a daily budget, counted over the session's own jobs); without a pane profile no `text`, but `reason: "no_screen_right"` |
| `sendKeys` | writer of the session, not the session's own agent account; only through `POST /v1/agents/{account}/pane/keys` | `agent`, `object` (from the kernel), `keys` (at most 1,024 characters, no control characters), `enter` | a `keys` job; the drone types it only within 30 s. The agent account holds `write` on its session only to register its pane: its own input is refused with `422 flotte.own_pane` |
| `sharePane`, `unsharePane` | holder of `paneOwner`, person | `agent`, `to` (a person), `mode` (`read`, `write`) | assigns or ends `paneViewer` or `paneWriter` |
| `registerDrone` | the bound drone | `fleet`, `profiles`, `droneVersion` | the fleet runs; sessions that ran count as `exited` |
| `claimJob`, `reportJob` | the bound drone | `job`; `outcome`, `error`, `state`, `paneRef`, `screen` | claims a job (the answer names the session and the agent's account, ids only), closes it with its outcome; for an input the drone reports the screen a second after typing |
| `reportState` | the bound drone | `session`, `state`, `paneRef`, `mailSince` (missing: unchanged, `null`: cleared), `screen` | a session's state; at most 200 reports per session and UTC day, 30 s apart unless the change needs a person |
| `overview` | data source | `fleet` (optional) | what the caller may see of fleets, agents and sessions, with the actions offered; per agent `account`, the id of the agent's account (from the session's copy when the caller cannot read the account); per session `registered` (`true`, `false`, or `null` when the caller cannot read the account; `false` once the account was deleted and the schedule has run); for a fleet administrator per agent `accountInfo` of an account the module made (`active`, `tokens`, `tokenExpires`, `redeemedAt`, `attemptsAfterUse`, `lastUsed`, never a code or a token), asked with the caller's own identity: the kernel answers it only to the account's sponsor (and its guardians), so a second fleet administrator does not see it. The sponsor does not read the account itself (it lies in `_accounts`, which only the account, the carrier and a tenant administrator read), so the module takes its id from the session; without `fleet` also `shared`: sessions shared with the caller whose fleet it cannot see |
| `jobs` | data source | `session`, `limit` | the last jobs of a session with their outcome |

The kernel routes `GET /v1/agents/{account}/pane` and `POST /v1/agents/{account}/pane/keys`
find the session by its agent account and call `showPane` and `sendKeys` (declared as `pane` in
`module.ts`). They pass exactly `{agent, object}` (and `keys`, `enter` for input): `agent` is the
agent account, `object` the session. Both operations refuse any other parameter, and an `agent`
that is not the session's account (`accountId`), with `flotte.bad_parameters`. Called any other way
(`POST /v1/modules/flotte/ops/…`, a function at a node) they answer `409 operation.pane_only`,
from module code `409 operation.direct_only`. The audit lines (`pane.show`, `pane.keys` with the
input word for word) and the limit of 1,024 characters are the kernel's; `sendKeys` checks the
length again.

**Typing only with a token of one's own.** The kernel takes input only with a token of the
caller's own, never with the device cookie or a token made in a browser session
(`403 pane.token_required`). People, agents and drones type with `i3cm sendkeys <account-id>
[--enter] [--] <input>|-` (`-` reads standard input) and read with `i3cm showpane <account-id>`,
which prints the answer's `text`. The page `main` shows the snapshot only: it never calls
`…/pane/keys` and has no input field; to whoever may type it shows these command lines to copy,
with the account id and never a token.

Errors of the pane routes (the kernel's):

| `error_id` | Status | When | The page says |
|---|---|---|---|
| `pane.no_provider` | 404 | no pane offered, none registered, or the caller reads none (one answer for all three) | no pane: not registered, or no right |
| `pane.ambiguous` | 409 | the caller reads more than one pane object of the agent | more than one pane registered |
| `pane.token_required` | 403 | input with the device cookie or a browser-session token | does not occur: the page does not type |
| `pane.keys_too_long` | 400 | more than 1,024 characters | the limit, next to the command lines |
| `rights.denied` | 404 | input without `write` | no right to type |
| `operation.pane_only` | 409 | `showPane` or `sendKeys` called past the pane routes | a build error |
| `module.upgrade_pending` | 409 | the module does not take part in the tenant yet (a failed sync or upgrade) | the module is not ready yet |
| `module.no_runtime` | 404 | the server runs without module code | the pane cannot be reached on this server |
| `flotte.own_pane` | 422 | the session's own agent account types into its pane (the module's) | an agent does not type into its own pane |

For input the kernel checks, in this order: a token of the caller's own, module code on the server, the length, the pane
object (`pane.no_provider`, `pane.ambiguous`), `write`, and only then the `Idempotency-Key`.
`operation.human_only` (409) belongs to the operations for people (`sharePane` and the others
marked *person*), not to the pane routes; the page explains it too.

**Snapshots** are plain text with SGR sequences only: at most 50 lines of 1,000 visible
characters and 64 KiB; no other escape sequence, no control characters but newline and tab, no
direction or zero-width marks. The module refuses anything else (`flotte.bad_report`). The test
vectors are in `tests/vectors/screen.json`.

## Filters and schedule

| Filter | Objects |
|---|---|
| `flotte:jobs` | open jobs; the drone waits on it with a long poll |
| `flotte:attention` | sessions waiting at a trust or sign-in prompt |

A schedule runs every minute: open inputs older than 30 s expire; other jobs still open after 5
minutes fail with `drone_timeout`; claimed jobs become `unknown` after 2 minutes (a report is still
taken up to 10 minutes after the claim); a start that never came is reset; closed jobs are deleted
after a day (inputs after 7 days); an active agent whose account was deleted outside the module
loses the copy of the account's id on its session and the id of its assignment.

## Pages

The module declares its pages in `i3cm/module.ts` with the kernel's `PageDef` (`@i3cm/lib`); the
kernel lists them with `GET /v1/ui/pages`, in the order declared. The frame of kernel 0.12.7
opens the page `fleets` (level `moduleadmin`) under "Administration", at `#p=flotte/fleets`.
Their bodies are `<template data-page="flotte" data-name="...">` in `i3cm/ui/flotte.html`.

| Page | Level | Title (text) | `requires` |
|---|---|---|---|
| `main` | `work` | Fleets (`flotte-page-main`) | `profiles`: any of `viewer`, `operator`, `fleetAdmin`, `paneViewer`, `paneWriter`, `paneOwner` |
| `fleets` | `moduleadmin` | Manage fleets (`flotte-page-fleets`) | `may`: `create` on `flotte:AdminRight` at the room `flotte` |

`profiles` decides visibility only, at any room. The page `fleets` asks for the same right the
administrative operations check, so it shows exactly to those who may use it: holders of
`fleetAdmin` and tenant administrators. Every call a page makes is checked again by the operations.

## Errors

Errors carry `error_id`, `description`, `hint`, `params`. The module's own:

| `error_id` | Status | Meaning |
|---|---|---|
| `flotte.bad_name`, `flotte.bad_parameters`, `flotte.bad_text` | 400 | a parameter does not fit |
| `flotte.bad_report` | 400 | a report does not fit the job, the session or the snapshot grammar (`params.reason`) |
| `flotte.managed` | 422 | a direct write to the module's objects |
| `flotte.own_pane` | 422 | the session's own agent account types into its pane |
| `flotte.bad_account`, `flotte.bad_drone`, `flotte.human_required`, `flotte.unknown_profile` | 422 | the account or profile named does not fit |
| `flotte.name_taken`, `flotte.no_slot`, `flotte.fleet_not_empty` | 409 | name used, no free slot, agents left |
| `flotte.not_sponsor` | 404 | `issueCode` by someone other than the account's sponsor; no token ends |
| `flotte.account_exists`, `flotte.no_account` | 409 | the agent has an account already, or none yet |
| `flotte.foreign_account` | 409 | `issueCode` for an account the module did not make; a tenant administrator gives its code |
| `flotte.account_not_deleted` | 409 | `removeAgent` or `linkAccount`: the kernel refused to delete the account the module made (`params.kernelError`); nothing is changed |
| `flotte.not_bound`, `flotte.fleet_retired`, `flotte.fleet_not_running` | 409 | the drone is not the fleet's drone, or the fleet is retired or not running |
| `flotte.session_running`, `flotte.session_not_running`, `flotte.input_pending`, `flotte.agent_removed` | 409 | the session or agent cannot do this now (`flotte.session_running` also from `issueCode` without `force`) |
| `flotte.job_taken`, `flotte.job_expired`, `flotte.job_not_claimable`, `flotte.job_not_claimed`, `flotte.job_closed` | 409 | the job cannot be claimed or reported in its state |
| `flotte.report_budget` | 409 | too many reports; `params.retryAfter` in seconds |

What the caller may not see is answered like a missing object: `404 rights.denied`.

The kernel passes on only the statuses 400, 404, 409 and 422 from module code; any other arrives
as 400. The module therefore uses no other status for its own errors. The kernel's own errors
that pass through the module keep theirs (`403 agent.token_required`, for example).

## Code layout

| Path | Content |
|---|---|
| `i3cm/module.ts`, `i3cm/types/` | declarations and types |
| `i3cm/i18n/` | texts (English, German) |
| `i3cm/ui/` | pages `main` and `fleets`, component `<flotte-screen>` |
| `ops/logic/` | the pure logic of every operation, with unit tests and an in-memory tenant (feature `sim`) |
| `ops/component/` | the WASM component (`wasm32-wasip2`) around the logic |
| `drone/` | the drone's control part |
| `tests/mock-kernel/` | the kernel mock for integration tests |
| `tests/e2e/` | drone, pane host and kernel mock together |
| `tests/ui/` | component tests of the pages under `node --test` |

Tests run in CI only: `.github/workflows/module.yml` (logic, component, UI tests),
`drone.yml` (drone image with its integration tests), `test-image.yml` (pane host).

## The agent's account and the registration of its pane

The kernel's pane routes find a session by `Session.account`, and they count that link only when
the agent account wrote it itself. The module never writes it; it only ends it (`linkAccount`,
`removeAgent`). So a pane can be shown only after the agent has proved, with its own token, that
it is the account meant for the agent (`Agent.account`).

1. A fleet administrator makes the account with `createAccount` (or names an existing one with
   `linkAccount`). `createAccount` and `issueCode` need a token of the caller's own: the kernel
   refuses them from a browser session (`agent.token_required`), and a person sponsors at most 20
   agent accounts of one module (`agent.module_limit`). Switched-off accounts count against the
   20, deleted ones do not; `removeAgent` deletes the account the module made.
2. The agent's first start makes its home in the pane host; without a token the pane is started
   but not registered.
3. Whoever runs the fleet stops the agent; the sponsor then gets a code with `issueCode` (60
   minutes, once; refused while the session runs, unless `force: true`). Whoever runs the fleet
   enters the code with `docker exec -it -u <agent-uid> <container> i3cm-flotte-enroll --agent
   <name> --account <account-id>` (see [../operator/panehost.md](../operator/panehost.md)), as
   the uid that owns the agent's home. The tool checks that it can write the token before it uses
   the code; the token (90 days) goes to `~/.config/i3cm/token` in the agent's home.
4. At every start the pane host runs `i3cm-flotte-register` for the agent, before its program:
   it links the session to the agent's account with the agent's token. The drone gives the pane
   host only the ids of the session and the account (from `claimJob`).

A token is renewed the same way, with a new code while the agent rests. **A new code ends the
agent's current token:** the kernel itself ends only the open code when it issues one, and each
redemption adds a token, so `issueCode` ends every token and the open code first. At most one
token per account is valid that way, and a lost or stolen token ends with the next code (or with
`removeAgent`). Between the code and its redemption the account has no valid token; a code that
is never redeemed leaves it so until another one is. The registration of the pane stays all the
same. No code and no token is ever written to an object, a version, a job, a log or a command
line.

`createAccount` and `issueCode` from the command line run with the kernel's `i3cm op` and the
caller's own stored token (the page `fleets` shows the same lines per agent):

```sh
i3cm op flotte createAccount --param agent=<agent-id>
i3cm op flotte issueCode --param agent=<agent-id>
# in an emergency, while the agent runs: ends its token at once
i3cm op flotte issueCode --param agent=<agent-id> --param force=true
```

`i3cm op` writes the answer as JSON to standard output only, and on an error exits with 2 and the
kernel's error id on standard error. The answer of `issueCode` is the code: keep it out of files
and the shell history; `--idempotency-key` does not help here (`idempotency.secret_result`), and a
repeat without it ends the tokens once more. If
the answer gets lost, the old token has ended all the same: simply issue a new code. `sendKeys`
and `showPane` are not run with `i3cm op` (`operation.pane_only`); use `i3cm sendkeys` and
`i3cm showpane`.

| Kernel error | When |
|---|---|
| `agent.token_required` (403) | `createAccount` or `issueCode` from a browser session |
| `agent.not_sponsor` (404) | `issueCode` by someone other than the account's sponsor, should the module's own check (`flotte.not_sponsor`) not have caught it |
| `agent.module_limit` (409) | a 21st agent account of the same sponsor (switched-off accounts count, deleted ones do not) |
| `agent.inactive` (409) | `issueCode` for a switched-off account |
| `idempotency.secret_result` (409) | `issueCode` repeated with the same `Idempotency-Key` |
