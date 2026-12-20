# The module `flotte`: types, operations, profiles

> **Version 0.4.2, before 1.0.** The module needs kernel 0.12.7 or later (WIT
> `i3cm:module@0.11.0`: pane routes, `directOnly`, `humanOnly`, `secretResult`, agent accounts of
> a module that its carrier can delete; the frame that opens pages by level; the command line
> `i3cm op`). Its logic, the drone's control part and the pages are tested against
> `tests/mock-kernel/`, a small stand-in for the kernel's HTTP API. The mock does not answer
> `module.upgrade_pending` or `module.no_runtime`. Names and formats may still change before 1.0.
> What changed in this version: [../release-notes/0.4.2.md](../release-notes/0.4.2.md).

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
| `flotte:Agent` | the fleet's room | `name` (unique in the room), `slot`, `profile`, `state` (`active`, `removing`), `accountAssignment` (the assignment of `flotte:agent` made for the agent's account), the account attributes below, references `fleet` and `account` (the account meant for the agent) |
| `flotte:Session` | the agent's room | `state` (`stopped`, `starting`, `running`, `trust_prompt`, `auth_prompt`, `exited`), `stateSince`, `paneRef`, `startedAt`, `mailSince`, the report counters `reportDay`, `reportCount`, `lastReportAt`, `holders` (the pane profiles assigned for this run, `<mode>:<account>:<assignment>`), `agentName` and `accountId` (copied for holders of a pane profile, who may read neither the agent nor its account), references `agent`, `account`, `startedBy` |
| `flotte:Screen` | the agent's room | the last snapshot in the text `flotte:screen`, `at`, `paneRef`, reference `session`; earlier snapshots are versions |
| `flotte:Job` | the agent's room | `kind` (`screen`, `start`, `stop`, `keys`, `enroll`, `wipe`), `state` (`open`, `claimed`, `done`, `failed`, `expired`, `unknown`), `requestedAt`, `claimedAt`, `closedAt`, `paneRef`, `payload` (the input of `keys`; for `enroll` the id of the account the code is for, never the code) and `enter` for inputs, `error` (`pane_changed`, `host_down`, `rejected`, `not_running`, `drone_timeout`, `stale_key`, `code_expired`, `wrong_account`, `not_writable`, `token_lost`, `rate_limited`, `redeem_timeout`), references `session` and `requestedBy` (optional: it ends when that account is deleted) |
| `flotte:AdminRight`, `flotte:StartRight`, `flotte:ShareRight`, `flotte:DroneRight` | — | markers: no object of them exists; `create` on one in a profile means "may call these operations here" |

Account attributes of `flotte:Agent` (all optional; written by the module only):

| Attribute | Content |
|---|---|
| `accountOrigin` | where the bound account comes from: `module:flotte` (made by `createAccount`), `module:<m>` (made by another module `<m>`), or `tenant` (made by a tenant administrator, whose accounts have an empty `origin` in the kernel). Written by `createAccount` and `linkAccount`. Empty only on agents bound before 0.4.2, until the schedule fills it once. The page chooses its command lines by it, and the drone the way a code is redeemed |
| `a2aAgent`, `a2aMember` | ids of the agent and its member in the messaging module, as the account's sponsor named them to `linkAccount`; plain texts (UUIDs), never checked against that module. Only on accounts of another module |
| `wakerDrone` | the drone account the sponsor named as the agent's waker (`linkAccount`, parameter `waker`); an id as given, not checked |
| `wakerStale` | `true` while `wakerDrone` is set and is not the fleet's drone; written by the module's carrier (`bindDrone`, `linkAccount`, the schedule), which reads the fleet's drone, so everyone who sees the agent sees it |
| `linkedBy` | the id of the account whose `linkAccount` made the current assignment of `flotte:agent`. A text, not a reference, so it never stops the deletion of an account |
| `accountActive` | `false` once the bound account is switched off; set `true` by `createAccount` and `linkAccount`, then written by the schedule on a change |
| `sponsorChanged` | `true` once the sponsor of an account of another module is no longer `linkedBy`; written by the schedule on a change, and only while the module can read the sponsor |
| `enroll`, `enrollError` | the enrolment by a delivered code: `none`, `delivered`, `enrolled`, `failed`; `enrollError` is an error of the job `enroll`, or `outcome_unknown` (the job ended `unknown`) or `not_joined`, which occur only here |
| `sealedCode`, `sealedAt` | the redemption code as sealed in the browser for the fleet's drone (at most 512 characters), and when it was delivered; emptied once used, refused or older than 60 minutes |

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
| `bindDrone` | fleet administrator, person | `fleet`, `drone` | binds a drone account, assigns it the profile `drone` at the fleet's room; a new binding ends the old one. The answer names `staleWakers`: the active agents of the fleet whose `wakerDrone` is set and is not this drone (only their mark `wakerStale` is written; their sponsors change the waker in the messaging module and tell `linkAccount`) |
| `retireFleet` | fleet administrator, person | `fleet` | refused while the fleet has agents (`flotte.fleet_not_empty`); ends the drone's profile |
| `addAgent` | fleet administrator, person | `fleet`, `name`, `profile` | agent with the lowest free slot, its session and room |
| `createAccount` | fleet administrator, person, with a token of their own | `agent` | makes the agent's account (`create-agent-account`) named `<fleet>/<agent>` in the fleet's room `_accounts`, the caller its sponsor; assigns it `flotte:agent` at the agent's room; refused if the agent has an account (`flotte.account_exists`) |
| `issueCode` | the account's sponsor, person, with a token of their own | `agent`, `force` (optional) | a redemption code for the agent's account, 60 minutes, once (`issue-redeem-code`); first ends every token and the open code of the account (`revoke-tokens`), so **a new code ends the agent's current token at once**, not only when the code is redeemed; answers `code`, `expires` and `revoked` (the number of tokens ended). While the agent's session is not `stopped` or `exited` it refuses with `flotte.session_running` (`params.sessionState`), ends no token and makes no code, unless `force: true`: then a running agent loses its access to the kernel at once, until the new code is redeemed. Refused for a retired fleet (`flotte.fleet_retired`), an agent being removed (`flotte.agent_removed`), an agent without an account (`flotte.no_account`), an account the module did not make (`flotte.foreign_account` with `params.origin`; its hint says where the code comes from: from the tenant administrator who made the account, or from the module that made it, to be delivered with `deliverCode`) and a caller who is not the account's sponsor (`404 flotte.not_sponsor`, checked with `account-info` before any token ends). Every check of the module comes before a token ends; when the kernel still refuses the code (`agent.inactive`, `agent.token_required`), it aborts the whole operation and the tokens stay valid. Marked `secretResult`: the kernel never keeps the answer, and a repeat with the same `Idempotency-Key` answers `409 idempotency.secret_result`; a repeat without the key is a new call and ends the tokens again |
| `linkAccount` | fleet administrator, person; for an account of another module only its sponsor, with a token of their own | `agent`, `account`, optional `a2aAgent`, `a2aMember`, `waker` (UUIDs) | makes an active agent account the module did not make the agent's account: one a tenant administrator made, or one another module made. See [Linking an account](#linking-an-account) below |
| `deliverCode` | fleet administrator, person | `agent`, `sealed` (optional) | delivers a redemption code sealed in the browser for the fleet's drone: keeps `sealed` on the agent (`enroll: delivered`) and makes a job `enroll`; without `sealed` it delivers a code still waiting once more. See [Delivering a code](#delivering-a-code) below |
| `removeAgent` | fleet administrator, person | `agent` | a `wipe` job; the slot is free once the drone has wiped the home. Every assignment of `flotte:agent` at the agent's room ends (also one whose id the agent no longer keeps), and the sealed code goes. An account the module made ends its tokens and is **deleted** (this cannot be undone; it no longer counts against its sponsor's 20). An account a tenant administrator made, or one another module made, is only unbound and stays as it is, active and with its tokens. The answer always names `foreignAccount`: `{account, origin, a2aAgent}` when an account of another module was bound, else `null`; remove such an account in the module that made it. While a job `enroll` of the agent is claimed it refuses with `409 flotte.enroll_pending` before it writes anything; an open one it closes (`failed`, `rejected`). If the kernel refuses to delete the module's account (it holds assignments or memberships outside the module's rooms), the module answers `409 flotte.account_not_deleted` (the kernel's error id in `params.kernelError`) and the whole operation is aborted and the agent stays: the sponsor or a tenant administrator ends those assignments, or a tenant administrator deletes the account, then remove the agent again |
| `startSession`, `stopSession` | operator of the fleet | `agent` | a `start` or `stop` job; the starter holds `paneOwner` at the agent's room for the run. `startSession` refuses an agent account another module made as the starter with `422 flotte.bad_starter` (`params.reason: "moduleAgent"`), before it writes anything: the kernel would refuse it the profile `paneOwner` anyway |
| `showPane` | reader of the session; only through `GET /v1/agents/{account}/pane` | `agent`, `object` (from the kernel) | the last snapshot in `text` with its age; asks the drone for a new one when it is older than 10 s (within a daily budget, counted over the session's own jobs); without a pane profile no `text`, but `reason: "no_screen_right"` |
| `sendKeys` | writer of the session, not the session's own agent account; only through `POST /v1/agents/{account}/pane/keys` | `agent`, `object` (from the kernel), `keys` (at most 1,024 characters, no control characters), `enter` | a `keys` job; the drone types it only within 30 s. The agent account holds `write` on its session only to register its pane: its own input is refused with `422 flotte.own_pane` |
| `sharePane`, `unsharePane` | holder of `paneOwner`, person | `agent`, `to` (a person), `mode` (`read`, `write`) | assigns or ends `paneViewer` or `paneWriter` |
| `registerDrone` | the bound drone | `fleet`, `profiles`, `droneVersion`, `sealKey` | the fleet runs; sessions that ran count as `exited`; `sealKey` (the drone's public key for sealed codes, Base64, at most 200 characters) becomes the fleet's |
| `claimJob`, `reportJob` | the bound drone | `job`; `outcome`, `error`, `state`, `paneRef`, `screen`, `joined` (`enroll` only) | claims a job (the answer names the session and the agent's account, ids only), closes it with its outcome; for an input the drone reports the screen a second after typing. For a job `enroll` the answer of `claimJob` adds `sealed` (the sealed code) and `via` (`gateway` for an account of `module:a2a`, `kernel` for every other, taken from `accountOrigin`, never from the job); `reportJob` takes only the errors of an enrolment (below) and an optional `joined`, and writes the agent's enrolment only while the agent is active, still bound to the account the job was for, and the job is its newest job `enroll` |
| `reportState` | the bound drone | `session`, `state`, `paneRef`, `mailSince` (missing: unchanged, `null`: cleared), `screen` | a session's state; at most 200 reports per session and UTC day, 30 s apart unless the change needs a person |
| `overview` | data source | `fleet` (optional) | what the caller may see of fleets, agents and sessions, with the actions offered; per agent `account`, the id of the agent's account (from the session's copy when the caller cannot read the account); per session `registered` (`true`, `false`, or `null` when the caller cannot read the account; `false` once the account was deleted and the schedule has run); for a fleet administrator per agent `accountInfo` of an account the module made (`active`, `tokens`, `tokenExpires`, `redeemedAt`, `attemptsAfterUse`, `lastUsed`, never a code or a token), asked with the caller's own identity: the kernel answers it only to the account's sponsor (and its guardians), so a second fleet administrator does not see it, and nobody sees it for an account of another module or of a tenant administrator. Per agent also `accountOrigin`, `a2aAgent`, `assigned` (whether the module keeps an assignment of `flotte:agent` for the account), `accountActive`, `enroll`, `enrollError`, `codeWaiting` (a sealed code is kept), `sponsorChanged`, `wakerStale` (`wakerDrone` is set and is not the fleet's drone; the mark the carrier keeps on the agent, so it is the same for every caller, also one who cannot read the drone's account) and `linkedByMe` (the caller made the current assignment; the id of `linkedBy` itself is not shown); per fleet `sealKey`. The sponsor does not read the account itself (it lies in `_accounts`, which only the account, the carrier and a tenant administrator read), so the module takes its id from the session; without `fleet` also `shared`: sessions shared with the caller whose fleet it cannot see |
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

For jobs `enroll` and the account attributes of active agents it also does this, writing an agent
only on a change:

- An open job `enroll` fails with `drone_timeout` after 10 minutes (5 minutes, plus 15 s for each
  of at most 20 agents ahead of it, since the drone takes one enrolment per 15 s); a claimed one
  becomes `unknown` after 2 minutes, like any job. The agent's enrolment then becomes `failed` with
  `drone_timeout` or `outcome_unknown`, and the sealed code goes: nobody knows whether it was used.
- A sealed code older than 60 minutes goes; an agent still at `enroll: delivered` becomes `failed`
  with `code_expired`.
- An assignment of `flotte:agent` that ended outside the module: the agent forgets its id
  (`overview` then says `assigned: false`).
- An account switched off or on again: `accountActive`.
- For an account of another module with `linkedBy` set: `sponsorChanged`, when the account's
  sponsor is not `linkedBy` any more. Only while the module can read the account's sponsor;
  otherwise it writes nothing, without an error.
- `wakerStale`, when `wakerDrone` is set and is not (or again is) the fleet's drone; `bindDrone`
  and `linkAccount` write it at once, the schedule keeps it right should the fleet's drone change
  otherwise.
- An agent bound before 0.4.2 gets `accountOrigin` once, from the account (`tenant` for an empty
  `origin`). `linkedBy` is not filled in.

No check of the module depends on the schedule: it only shows what changed, drops expired codes
and closes enrolments it times out itself.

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
| `flotte.bad_parameters` | 422 | from `linkAccount` and `deliverCode`: `a2aAgent`, `a2aMember` or `waker` is not a UUID, `sealed` is not Base64 of at most 512 characters, or (`params.reason: "memberTaken"`) another active agent of the fleet has this `a2aMember` |
| `flotte.bad_report` | 400 | a report does not fit the job, the session or the snapshot grammar (`params.reason`) |
| `flotte.managed` | 422 | a direct write to the module's objects |
| `flotte.own_pane` | 422 | the session's own agent account types into its pane |
| `flotte.bad_account` | 422 | `linkAccount`: the account cannot be the agent's; `params.reason` says why (below) |
| `flotte.bad_drone`, `flotte.human_required`, `flotte.unknown_profile` | 422 | the account or profile named does not fit |
| `flotte.bad_starter` | 422 | `startSession` by an agent account another module made (`params.reason: "moduleAgent"`) |
| `flotte.name_taken`, `flotte.no_slot`, `flotte.fleet_not_empty` | 409 | name used, no free slot, agents left |
| `flotte.not_sponsor` | 404 | `issueCode` by someone other than the account's sponsor; no token ends |
| `flotte.account_exists`, `flotte.no_account` | 409 | the agent has an account already, or none yet (also from `deliverCode`) |
| `flotte.foreign_account` | 409 | `issueCode` for an account the module did not make (`params.origin`); its code comes from the tenant administrator or the module that made it |
| `flotte.account_not_deleted` | 409 | `removeAgent` or `linkAccount`: the kernel refused to delete the account the module made (`params.kernelError`); nothing is changed. Never for an account of another module or of a tenant administrator: the module does not delete those |
| `flotte.not_bound`, `flotte.fleet_retired`, `flotte.fleet_not_running` | 409 | the drone is not the fleet's drone, or the fleet is retired or not running (`deliverCode`: also when the fleet has no `sealKey`) |
| `flotte.session_running`, `flotte.session_not_running`, `flotte.input_pending`, `flotte.agent_removed` | 409 | the session or agent cannot do this now (`flotte.session_running` also from `issueCode` without `force`) |
| `flotte.session_busy` | 409 | `deliverCode` while the agent's session is not `stopped` or `exited` (`params.sessionState`) |
| `flotte.enroll_pending` | 409 | a job `enroll` of the agent is under way (`params.job`): `deliverCode` while one is open or claimed; `removeAgent` and `linkAccount` with another account while one is claimed. It ends at the latest when the schedule times the job out |
| `flotte.no_code` | 409 | `deliverCode` without `sealed` and no code waiting (none kept, or older than 60 minutes) |
| `flotte.job_taken`, `flotte.job_expired`, `flotte.job_not_claimable`, `flotte.job_not_claimed`, `flotte.job_closed` | 409 | the job cannot be claimed or reported in its state |
| `flotte.report_budget` | 409 | too many reports; `params.retryAfter` in seconds |

`params.reason` of `flotte.bad_account`:

| `reason` | `params.kernelError` | Meaning |
|---|---|---|
| `account` | — | any check of the module itself, one answer for all so that it tells nothing about accounts: the caller cannot read the account, it is no agent account (a drone, for example), it is switched off, it is one the module made, or it is bound to another agent |
| `notA2aAccount` | — | `a2aAgent`, `a2aMember` or `waker` given for an account that no other module made |
| `notSponsorRequest` | `grant.agent_reserved` | an account of another module, and the request is not its sponsor's own with a token of their own (another person, or the sponsor from a browser session) |
| `notSponsor`, `profileGrants`, `foreignRoom`, `admin`, `guardian`, `reserved` | `grant.agent_reserved` | the kernel's other conditions for giving a profile to an agent account of another module |
| `delegated` | `rights.denied` | an agent a person invited |
| `assign`, or a reason the module does not know | the kernel's error id (`grant.*`) | any other refusal of the assignment by the kernel, passed on |

The kernel (0.12.7 and later) refuses the assignment with `404 grant.agent_reserved` and its
`reason`; the module turns that into `422 flotte.bad_account`, so the page and the command line
see one error for every refused account.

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
| `drone/` | the drone's control part; `drone/src/seal.rs` opens sealed codes |
| `tests/mock-kernel/` | the kernel mock for integration tests |
| `tests/e2e/` | drone, pane host and kernel mock together |
| `tests/ui/` | component tests of the pages under `node --test` |
| `tests/seal.py`, `tests/vectors/seal.json` | sealing a code as the page does, and the shared test vector of the format |
| `tests/package/check.mjs` | checks of the package: nothing of the test modules in it, and the rights of `flotte:agent` |
| `tests/modules/otheragents/` | a test module that makes agent accounts of another module; never in the package |

Tests run in CI only: `.github/workflows/module.yml` (logic, component and UI tests; typecat and
the UI tests against kernel v0.12.7 and v0.12.8; the job `package`), `drone.yml` (drone image with its
integration tests), `test-image.yml` (pane host). The job `package` packs the module as the release
does and fails if the package carries any file of `tests/modules/` or names the test module, and
if the profile `flotte:agent` holds anything but `read` and `write` on `flotte:Session` at the room
`flotte`. The kernel checks a sponsor's consent only when the profile is assigned: a wider
`flotte:agent` would widen every agent that holds it at once, so changing it needs a deliberate
change of that list. A release runs only once every job has passed. All jobs run on GitHub-hosted
runners.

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
   minutes, once; refused while the session runs, unless `force: true`). For an account of a
   tenant administrator or of another module the code comes from there. The code reaches the
   agent's home in one of two ways:
   - **Delivered** with `deliverCode`: the page "Manage fleets" seals it in the browser for the
     fleet's drone, and the drone has the pane host redeem it in the agent's home
     ([Delivering a code](#delivering-a-code)). The agent need not have started before.
   - **By hand:** whoever runs the fleet enters it with `docker exec -it -u <agent-uid>
     <container> i3cm-flotte-enroll --agent <name> --account <account-id>` (see
     [../operator/panehost.md](../operator/panehost.md)), as the uid that owns the agent's home,
     after the agent's first start has made its home.

   Either way the enrolment tool checks that it can write the token before it uses the code; the
   token (90 days) goes to `~/.config/i3cm/token` in the agent's home.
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

## Linking an account

`linkAccount {agent, account, a2aAgent?, a2aMember?, waker?}` makes an active agent account the
module did not make the agent's account: one a tenant administrator made (`accountOrigin`
`tenant`), or one another module made (`module:<m>`). The caller needs the fleet administrator's
right (`create` on `flotte:AdminRight` at the room `flotte`) and must be able to read the account.

**Accounts of another module.** The kernel (0.12.7 and later) gives a profile to an agent account
of another module only in an order of the assigning module's own code, for a profile without
`grant`, at a room of that module, and only when the request comes from the account's sponsor with
a token of their own, not from a browser session. The module checks no sponsor itself: it assigns
`flotte:agent` as the first write of the operation, and the kernel checks it then. A refusal
(`flotte.bad_account` with the kernel's `reason`) therefore changes nothing. In practice the sponsor
calls it from the command line, and must hold the fleet administrator's right too:

```sh
i3cm op flotte linkAccount --param agent=<agent-id> --param account=<account-id> \
  --param a2aAgent=<id> --param a2aMember=<id> --param waker=<drone-account-id>
```

`a2aAgent`, `a2aMember` and `waker` are optional ids (UUIDs) of the messaging module, kept as given
and never checked against that module; they are taken only for an account another module made
(`reason: "notA2aAccount"` otherwise). `a2aMember` is unique among the active agents of a fleet
(`flotte.bad_parameters`, `reason: "memberTaken"`). Accounts of `flotte` and of a tenant
administrator carry no such ids.

The checks come in this order, each before anything is written: the parameters; agent, fleet and
the caller's right; the account (`reason: "account"`); `memberTaken`; `notA2aAccount`; then the
kernel's check of the new assignment. Whether an assignment of `flotte:agent` for the account
stands at the agent's room is read from the kernel, not from the id the agent keeps. The kernel's
query cannot filter by room, so `linkAccount` and `removeAgent` read every assignment of
`flotte:agent` the module's carrier sees and keep those at the room; with many agents this costs
a few pages of the query.

| Case | What happens | Answer |
|---|---|---|
| another account than the bound one, or none bound yet | a new assignment; then every other assignment of `flotte:agent` at the agent's room ends, the account is bound, an earlier registration of the pane ends; `accountOrigin`, `linkedBy` (the caller), `accountActive: true`, `sponsorChanged: false` and the ids given are written, ids not given are cleared, the enrolment starts again at `none` and a sealed code goes. While a job `enroll` is claimed it refuses with `flotte.enroll_pending`; an open one is closed (`failed`, `rejected`). Last, an earlier account the module made ends its tokens and is deleted | `{agent, account, accountOrigin, assignment, replaced?}` |
| the bound account, no assignment at the kernel any more | a new assignment as above; ids not given stay, the enrolment stays | as above |
| the bound account, assignment stands, the caller is `linkedBy` and names no other id | nothing | `unchanged: true` |
| the bound account of a tenant administrator, assignment stands | nothing (only the id of the assignment, if the agent lost it) | `unchanged: true` when nothing was written |
| the bound account of another module, assignment stands, any other case (the caller is not `linkedBy`, or names another id) | a new assignment, which the kernel takes only from the account's sponsor of today; then the earlier one ends, `linkedBy` becomes the caller, `sponsorChanged` `false`, the ids given are written | `relinked: true` |

So on an account of another module every change goes through a new assignment: a fleet
administrator who is not the sponsor, and the former sponsor after a change of sponsor, change
nothing (`notSponsorRequest`); a new sponsor takes the binding over with one call. The operation
registers nothing: the agent does that with its own token.

## Delivering a code

`deliverCode {agent, sealed?}` (fleet administrator, person) carries a redemption code into the
agent's home without anyone typing it where the fleet runs. It calls no account function of the
kernel, so it runs from the page "Manage fleets", which seals the code in the browser.

1. **The fleet's key.** The drone makes a fresh P-256 key pair at each start, keeps the private
   key in memory only, and reports the public key with `registerDrone` as `Fleet.sealKey` (Base64
   of the uncompressed point). After a restart of the drone a code sealed before cannot be opened
   any more (`stale_key`).
2. **Sealing** (in the page, with WebCrypto): a fresh ephemeral P-256 key; ECDH with `sealKey`;
   the AES key is HKDF-SHA-256 of the shared secret's x coordinate, empty salt, info
   `i3cm-flotte seal v1`, 32 bytes; AES-256-GCM with a random 12-byte nonce and the agent's id
   (`flotte:Agent`, UTF-8) as associated data. `sealed` is Base64 (standard alphabet, padded) of
   `ephemeral public key (65 bytes) || nonce (12 bytes) || ciphertext and tag (16 bytes)`, at most
   512 characters. The test vector is `tests/vectors/seal.json`; `tests/seal.py --key <sealKey>
   --agent <agent-id> < code` seals a code the same way without the page.
3. **Delivering.** The operation needs an active agent in a fleet that is not retired, an account
   bound to the agent (`flotte.no_account`), a running fleet with a `sealKey`
   (`flotte.fleet_not_running`), a session that is `stopped` or `exited` (`flotte.session_busy`),
   and no job `enroll` open or claimed (`flotte.enroll_pending`). It keeps only the sealed form
   (`sealedCode`, `sealedAt`), sets `enroll: delivered` and makes a job `enroll` that names the
   account it is for. Without `sealed` it delivers a code still waiting once more
   (`flotte.no_code` if none is kept or it is older than 60 minutes). Answer: `{agent, job,
   enroll: "delivered"}`.
4. **Redeeming.** The drone takes at most one job `enroll` per 15 s per fleet (a later one waits,
   open), opens the code with its private key and the agent's id, and calls the pane host's
   `redeem-code` with the agent's slot, the account, the code, `via` and a start window of 10 s.
   The pane host refuses a request it takes later, or one made before the agent was last removed,
   so a request left over while it was held never puts a token into a removed agent's home. It
   makes the agent's home and slot if needed and runs the enrolment tool for the agent with the code on its
   standard input, for at most 30 s ([panehost-api.md](panehost-api.md#redeeming-a-code)). The
   code is in no log, job or answer; the drone wipes it after the call.
5. **Reporting.** The drone reports the outcome; the agent's enrolment follows it:

| Outcome | Job | `enroll`, `enrollError` | Sealed code |
|---|---|---|---|
| exit 0 | `done` | `enrolled` (`not_joined` when the tool reports `joined=false`, or for an account of `module:a2a` when it reports nothing) | goes |
| the drone cannot open the code | `failed`, `stale_key` | `failed`, `stale_key` | goes |
| exit 3, code refused | `failed`, `code_expired` | `failed`, `code_expired` | goes |
| exit 4, or the pane host down or failing (5xx), or it took the request after its start window (`stale`, the code was not used) | `failed`, `host_down` | `failed`, `host_down` | kept |
| exit 5, the code belongs to another account | `failed`, `wrong_account` | `failed`, `wrong_account` | goes |
| exit 7, the token file cannot be written (code not used) | `failed`, `not_writable` | `failed`, `not_writable` | kept |
| exit 8, the code was used, the token lost | `failed`, `token_lost` | `failed`, `token_lost` | goes |
| exit 9, too many attempts (code not used; from redeeming at a gateway, which this version refuses) | `failed`, `rate_limited` | `failed`, `rate_limited` | kept |
| exit 2, 6 or any other, or a refusal of the pane host (4xx, also `via` `gateway`) | `failed`, `rejected` | `failed`, `rejected` | kept |
| exit 124 (the tool was killed after 30 s), or the drone's call to the pane host timed out: whether the code was used is not known | `failed`, `redeem_timeout` | `failed`, `outcome_unknown` | goes |
| the job stayed open (schedule) | `failed`, `drone_timeout` | `failed`, `drone_timeout` | goes |
| the job was claimed and never reported (schedule) | `unknown` | `failed`, `outcome_unknown` | goes |
| `removeAgent`, or `linkAccount` with another account, closes an open job | `failed`, `rejected` | the agent is removed, or starts again at `none` | goes |

A kept code is delivered again with `deliverCode {agent}` (the page's "Deliver again"); after any
other failure the sponsor issues a new code. A late report (below) never keeps a code: the schedule
has dropped it already, whatever the report says. A report on a job the schedule set `unknown` is still
taken up to 10 minutes after the claim; it writes the agent only if that job is the agent's newest
job `enroll` for the same account, and otherwise closes only the job.

## Testing with an agent account of another module

Accounts of other modules have no real user before a future release of the messaging module a2a. To try
`linkAccount` and `deliverCode` with such an account on a test kernel, `tests/modules/otheragents`
is a small test module that makes agent accounts with the origin `module:otheragents`. It is
**never part of the module's package**; the CI job `package` checks that.

Its operations (all `directOnly` and `humanOnly`, called with `i3cm op otheragents <op>` and a
token of one's own): `createAgent {name}` (the caller becomes the sponsor), `issueCode {account,
ttl}` (minutes, 1 to 60), `revokeTokens {account}`, `switchAccount {account, active}`,
`setSponsor {account, sponsor}` (only in a request with the kernel's guardian role), `accountInfo
{account}`.

To install it on a test kernel (never on a production tenant):

1. Build the component on a build host: in `tests/modules/otheragents/ops`, `cargo build
   --release --target wasm32-wasip2`. It is built against the WIT copy in `ops/wit`.
2. Make a signing key for tests only, kept apart from the key that signs releases and never in the
   repository, and pack and sign the module directory `tests/modules/otheragents` (with `i3cm/`
   and the component) with the kernel's packing tool, as the kernel's module documentation
   describes under packaging and signing.
3. Trust that key on the test kernel for this module only: a line `<public key> otheragents` in
   the file named by `I3CM_TRUSTED_KEYS_FILE`. The name binds the key to packages of that name.
   Do not use `I3CM_ALLOW_UNSIGNED_PACKAGES`: the test should take the path of a signed package.
4. Install the package with the kernel's module installation, and have a tenant administrator
   activate the module in the test tenant.

Then, as a person who is a fleet administrator, with a token of one's own:

```sh
i3cm op otheragents createAgent --param name=<name>                 # answers {account}
i3cm op flotte linkAccount --param agent=<agent-id> --param account=<account-id>
i3cm op otheragents issueCode --param account=<account-id> --param ttl=60
```

and deliver the code on the page "Manage fleets", or seal it with `tests/seal.py` and call
`i3cm op flotte deliverCode --param agent=<agent-id> --param sealed=<sealed>`.
