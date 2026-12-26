# The module `flotte`: types, operations, profiles

> **Version 0.9.0, before 1.0.** The module needs kernel 0.13.0-beta.1 or later (`minKernel`, and `kernelFeatures` for the three features named here: an older kernel [refuses to install it](../operator/module-install.md); `blockers`, [what points to an object](#references-from-outside); processing
> types whose failures the kernel counts, `@noFreeze`; WIT `i3cm:module@0.13.0`: transactions, the kernel's feature `module-transactions`; an input route that asks `write` on the pane type alone, the feature `pane-typed`; pane routes, `directOnly`, `humanOnly`, `secretResult`, agent accounts of
> a module that its carrier can delete; part types with `@requires`; the frame that opens pages by
> level; the command line `i3cm op`) and the module `tasks` 0.7.0-alpha.11 or newer (`requires:
> ["base", "tasks"]`; the kernel checks no minimum version there). Its logic, the drone's control
> part and the pages are tested against `tests/mock-kernel/`, a small stand-in for the kernel's
> HTTP API. The mock does not answer `module.upgrade_pending` or `module.no_runtime`. Names and
> formats may still change before 1.0. What changed, and how to upgrade:
> [../release-notes/0.8.4.md](../release-notes/0.8.4.md) (from 0.8.3),
> [../release-notes/0.8.3.md](../release-notes/0.8.3.md) (from 0.8.2),
> [../release-notes/0.8.2.md](../release-notes/0.8.2.md) (from 0.8.1),
> [../release-notes/0.8.1.md](../release-notes/0.8.1.md) (from 0.8.0),
> [../release-notes/0.8.0.md](../release-notes/0.8.0.md) (from 0.7).

The module keeps fleets of agent sessions as kernel objects. A pane is read and typed into only
through the kernel, with the kernel's rights and audit; the fleet's drone types only what it read
as a job from the kernel and claimed there.

| Page | Content |
|---|---|
| this page | types, rooms, jobs as parts of the session, operations, filters, schedules, tasks, pages, errors, upgrade hook, code layout |
| [panehost-api.md](panehost-api.md) | the protocol between the drone and the pane host |
| [../tenant-admin/module.md](../tenant-admin/module.md) | profiles and who may do what |
| [../operator/drone.md](../operator/drone.md) | running a fleet drone |

## Rooms and types

The module has one room, `flotte`. Below it the module's account creates one room per fleet, and
below that one room per agent and the room `_accounts`, which holds the agent accounts the module
makes for the fleet (an account is deleted by `removeAgent`, but the agent's room only once the
drone has removed the home, so they do not lie in an agent's room). Rights act at these rooms.

The module's own account (its carrier, profile `system`) holds `delete` on `base:AgentAccount` in
the room `flotte`, which reaches every `_accounts`. The right reaches every agent account below
`flotte`, also one a tenant administrator put there, so the module deletes an account at exactly
one place in its code, and only after the kernel's `account-info` has confirmed that the module
made it (`origin` `module:flotte`); a unit test checks that there is no other.

It also holds `read` and `delete` on `tasks:Deadline` in the room `flotte`, and nothing else there: a
person may put a deadline at the module's task, and without these rights neither the task nor its
object could go ([Tasks](#tasks)). `delete` does not include `read`, and the carrier must see
the deadline to name it. A new version of the module brings such a right to its account with the
kernel's module sync; nobody is asked to approve it.

The carrier assigns `operator` (to whoever creates a fleet), `drone`, `agent`, `paneViewer`,
`paneWriter` and `paneOwner`. An assignment names its profile in its attribute `profile`
(`<module>:<name>`); its one reference is `holder`. The kernel lets whoever creates or ends an
assignment hand on only rights they hold themselves at that room (`grant.beyond_own`), so the
profile `system` holds every right of these profiles, `create` on the markers `StartRight`,
`ShareRight` and `DroneRight` included. No object of a marker type is ever made: `guard` refuses
it, for the carrier too. The carrier never assigns `viewer` or `fleetAdmin`; a tenant
administrator does.

**`guard` and tasks.** The kernel runs the `update` hooks of every type an object carries, whatever
types the operation names. So `guard` also runs when someone works on the `tasks:Task` of an agent
or a fleet; it lets an `update` there pass whose `types` name exactly `tasks:Task`, and leaves the
decision to the kernel's rights and the hooks of the tasks module. Every other `update` gets
`422 flotte.managed`: one that names another type, alone or beside the task (a `tasks:Deadline`
too), and every one at a session. So does every `delete` of one of these objects by anyone but the module, whatever right
the kernel asked for it.

Whoever only did something is named by a text, the id of the account, never by a reference:
`Fleet.boundBy`, `Agent.linkedBy`, `Session.starter`, `jobRequester` and `screenRequester`. So a
person who started sessions or asked for jobs can be deleted, also on a kernel that refuses to
delete an object something still points to; the id stays and may name an account that is gone.
Read the account before you link it. Three references to accounts remain, because they bind the
account: `Fleet.drone`, `Agent.account` and `Session.account`. None is required. They protect the account:
the kernel does not delete it while one of them stands ([below](#references-from-outside)).

| Type | Lies in | Content |
|---|---|---|
| `flotte:Fleet` | the fleet's room | `name` (unique; a retired fleet keeps its name, and nothing deletes a fleet: a second one of that name is refused with `flotte.name_taken`), `state` (`requested` until a drone registers, also after `unbindDrone`, `running`, `stopped` after an upgrade of the module until the drone registers again, `retired`), `maxAgents` (1 to 20: a person sponsors at most 20 agent accounts of one module), `profiles` (as the drone reports them), `sealKey`, `droneVersion`, `startedAt`, `droneAssignment` (the assignment of `flotte:drone` made for the bound drone), `accountsRoom` (the room `_accounts`), `requestedAt` (when the fleet was created; empty for fleets made before 0.5.0), `waitsSince` (since when a `requested` fleet waits, where that is not since it was created: written by `unbindDrone` and `bindDrone`, emptied by `registerDrone`), `boundBy` (the id of the account whose `bindDrone` bound the drone; a text, not a reference), `droneSilentSince` (since when a job of the fleet stayed unanswered: set by the schedule when it ends a job with `drone_timeout`, emptied by the drone's next `registerDrone`, `claimJob`, `reportJob` or `reportState`), reference `drone` |
| `flotte:Agent` | the fleet's room | `name` (unique in the room), `slot`, `profile`, `state` (`active`, `removing`), `accountAssignment` (the assignment of `flotte:agent` made for the agent's account), `codeAt` (when a code for the agent's account could last have been issued: `createAccount`, then each `issueCode`; empty for agents made before 0.5.0), the account attributes below, references `fleet` and `account` (the account meant for the agent) |
| `flotte:Session` | the agent's room | `state` (`stopped`, `starting`, `running`, `trust_prompt`, `auth_prompt`, `exited`), `stateSince`, `paneRef`, `startedAt`, `mailSince`, the report counters `reportDay`, `reportCount`, `lastReportAt`, `holders` (the pane profiles assigned for this run, `<mode>:<account>:<assignment>`), `agentName` and `accountId` (copied for holders of a pane profile, who may read neither the agent nor its account; the name is part of the session's display name), `starter` (the id of the account that started the current or last run; a text, not a reference), references `agent`, `account` |
| `flotte:Screen` | the agent's room | the last snapshot in the text `flotte:screen` (`@noSearch`: not in the kernel's search index; `grep` finds it), `at`, `paneRef`, reference `session`; earlier snapshots are versions |
| `flotte:Job` | a part of the session | the session's job for the drone: a start, a stop, an input or an enrolment. See [Jobs](#jobs-parts-of-the-session) |
| `flotte:ScreenJob` | a part of the session | the session's snapshot job for the drone, with the day's count of snapshots. See [Jobs](#jobs-parts-of-the-session) |
| `flotte:WipeJob` | a part of the session | the removal of the agent, waiting for the drone: `wipeRequestedAt`, `wipeRequester` (the id of who asked; empty when the module added it). A processing type of the kernel (`@retries(5)`, context `flotte:jobs`). See [Removing an agent](#removing-an-agent) |
| `flotte:WipeJobFailure` | a part of the session | generated by typecat, written by the kernel only: the removal failed for good (`message`, `attempts`, `failedAt`, …) |
| `flotte:AdminRight`, `flotte:StartRight`, `flotte:ShareRight`, `flotte:DroneRight` | — | markers: no object of them exists; `create` on one in a profile means "may call these operations here" |

`flotte:Fleet` and `flotte:Agent` have a default view (`@defaultView`, an icon and a line with the state), so the search in
the frame's header finds them by name. The other types are found with `all=true` only, by their display name.

Account attributes of `flotte:Agent` (all optional; written by the module only):

| Attribute | Content |
|---|---|
| `accountOrigin` | where the bound account comes from: `module:flotte` (made by `createAccount`), `module:<m>` (made by another module `<m>`), or `tenant` (made by a tenant administrator, whose accounts have an empty `origin` in the kernel). Written by `createAccount` and `linkAccount`. Empty only on agents bound before 0.4.2, until the schedule fills it once. The page chooses its command lines by it, and the drone the way a code is redeemed |
| `a2aAgent`, `a2aMember` | ids of the agent and its member in the messaging module, as the account's sponsor named them to `linkAccount`; plain texts (UUIDs), never checked against that module. Only on accounts of another module |
| `wakerDrone` | the drone account the sponsor named as the agent's waker (`linkAccount`, parameter `waker`); an id as given, not checked |
| `wakerStale` | `true` while `wakerDrone` is set and is not the fleet's drone; written by the module's carrier (`bindDrone`, `linkAccount`, the schedule), which reads the fleet's drone, so everyone who sees the agent sees it |
| `linkedBy` | the id of the account whose `linkAccount` made the current assignment of `flotte:agent`. A text, not a reference, so it never stops the deletion of an account |
| `accountActive` | `false` once the bound account is switched off; set `true` by `createAccount` and `linkAccount`, then written by the schedule on a change. `removeAgent` writes what is left: empty for a deleted account, `false` for a kept one; the schedule goes on writing it while the removal waits, and empties it when an account the module made is deleted |
| `sponsorChanged` | `true` once the sponsor of an account of another module is no longer `linkedBy`; written by the schedule on a change, and only while the module can read the sponsor |
| `enroll`, `enrollError` | the enrolment by a delivered code: `none`, `delivered`, `enrolled`, `failed`; `enrollError` is an error of the job `enroll` (`jobError`), or `outcome_unknown` (the job ended `unknown`) or `not_joined`, which occur only here |
| `sealedCode`, `sealedAt` | the redemption code as sealed in the browser for the fleet's drone (at most 512 characters), and when it was delivered; emptied once used, refused or older than 60 minutes |

Every object of the module is written only by the module's own account inside an operation; a
direct write through the object API is refused (`flotte.managed`, by the `before` hook `guard`), and so are
[types of other modules](#types-of-other-modules-at-the-modules-objects) there.
One write is let through: the account in `Agent.account` links the reference `account` of that
agent's own session to itself (`POST /v1/orders` with `{"op": "link", "reference":
"flotte:Session.account", "from": <session>, "to": <own account>}`). That is how an agent registers
its pane. Unlinking it, linking it to another account or at another session, and any other write
by the agent are refused; only the module ends a registration. Names of fleets and agents
match `[a-z0-9][a-z0-9-]{0,39}`.

## Jobs: parts of the session

A job for the drone is no object of its own. It is a **part type attached to the
`flotte:Session`** (`@requires(Session)`), so a job is written, claimed and closed by writing the
session, and it is deleted with the session.

| Part type | Jobs | At most |
|---|---|---|
| `flotte:Job` | `start`, `stop`, `keys` (an input), `enroll` (redeeming a delivered code) | one per session |
| `flotte:ScreenJob` | a snapshot | one per session, beside `flotte:Job`: a snapshot never waits for an input or a start |

The removal of an agent is a third part, `flotte:WipeJob`, with rules of its own
([Removing an agent](#removing-an-agent)); this section is about the other two. All three are
`@noFreeze`, as is every type of the module: `freeze` refuses its objects (`object.no_freeze`).

Both are read by holders of `paneWriter` or `paneOwner` at the agent's room, by the fleet's drone
and by the module's carrier, and by nobody else: who reads the session through `viewer`,
`operator`, `fleetOperator` or `paneViewer` does not read its job parts.

**Names.** Every attribute and end of a part carries the part's prefix (`job…`, `screen…`). A
filter on `flotte:Session` names the attributes of an attached part by their bare name, so a
`state` there would mean the session's own state, and a name on both parts would be ambiguous.

| `flotte:Job` | Content |
|---|---|
| `jobKind` | `start`, `stop`, `keys`, `enroll`; `wipe` stays declared so that the upgrade can read the jobs of earlier versions, and nothing writes it |
| `jobState` | `open`, `claimed`, `done`, `failed`, `expired`, `unknown` |
| `jobSeq` | the number of the job at this session, from 1 |
| `jobRequestedAt`, `jobClaimedAt`, `jobClosedAt` | when it was written, claimed, closed |
| `jobPaneRef` | the session's pane when the job was written |
| `jobPayload` | the input of `keys`, only while it waits for the drone (below); for `enroll` the id of the account the code is for, never the code |
| `jobEnter` | an input ends with Enter |
| `jobInputLength`, `jobInputAt` | the characters of an input and when it was given: what stays of an input |
| `jobError` | `pane_changed`, `host_down`, `rejected`, `not_running`, `drone_timeout`, `stale_key`, `code_expired`, `wrong_account`, `not_writable`, `token_lost`, `rate_limited`, `redeem_timeout`, `not_delivered` (the answer to the drone's claim got lost, so this drone typed or redeemed nothing) |
| `jobRequester` | the id of the account that asked for the job; a text, not a reference |

| `flotte:ScreenJob` | Content |
|---|---|
| `screenState` | `open`, `done`, `failed` |
| `screenSeq` | the number of the snapshot job at this session, from 1 |
| `screenRequestedAt`, `screenClosedAt` | when it was written, closed |
| `screenPaneRef` | the session's pane when the job was written: the drone takes the snapshot of this pane and reports it back; if the pane changed meanwhile the job fails with `pane_changed` |
| `screenError` | as `jobError` |
| `screenDay`, `screenCount` | the UTC day and the number of snapshot jobs of the session on that day (the daily budget: 200 per session, 500 per fleet) |
| `screenRequester` | the id of the account that asked for the snapshot; a text, not a reference |

`flotte:Job` also still declares the attributes of 0.4 without a prefix (`kind`, `state`,
`requestedAt`, `claimedAt`, `closedAt`, `paneRef`, `payload`, `enter`, `error`) and the ends
`session` and `requestedBy`, all optional. Nothing writes or reads them but the upgrade hook,
which deletes the job objects of 0.4 ([Upgrade hook](#upgrade-hook)). They go with a later
version.

The ends of 0.5 that named an account, `flotte:Session.startedBy`, `flotte:Job.jobRequestedBy` and
`flotte:ScreenJob.screenRequestedBy`, stay declared as well: the upgrade hook
can only read and end a reference the module still declares, and an attribute cannot take the name
of an end. Nothing links them any more.

**One job, its number.** While the part is attached, a job is the pair of the session's id and
the part's number (`jobSeq`, `screenSeq`). A new job overwrites the part whose job has ended: one
order sets every attribute of the part (those not used to `null`, so nothing of the job before
stays), counts the number up by one and writes the caller's id into `…Requester`. When the part is
missing, the order attaches it with number 1. After the part was taken off, the count starts at
1 again; over time a job is the triple with its `…RequestedAt`. In parameters and answers the
session's id is called `job` and the number `seq`.

**Where a job stands**, for a new job at the same part:

| Standing | Is |
|---|---|
| running | `claimed`; or `open` within its time: 30 s for `keys`, 10 minutes for `enroll`, 5 minutes for any other |
| ended | `done`, `failed`, `expired`, `unknown`; and `open` beyond its time, also before the schedule has set its state |
| hovering | an `enroll` that is `unknown`, up to 10 minutes after its claim: the redemption may still be at work in the agent's home |

| New job | part missing, or its job ended | a job runs | an `enroll` hovers |
|---|---|---|---|
| `start` (`startSession`), `keys` (`sendKeys`) | written | `409 flotte.job_pending`; an input over a running input `409 flotte.input_pending` | `409 flotte.job_pending` |
| `enroll` (`deliverCode`) | written | `409 flotte.job_pending`; over a running `enroll` `409 flotte.enroll_pending` | written: a new delivery overtakes the late report of the old one |
| `stop` (`stopSession`) | written | over `start` and `keys`: written (it displaces them). Over a running `stop`: that job is answered (`job`, `seq`), nothing is written. Over `enroll`: `409 flotte.job_pending` | `409 flotte.job_pending` |

`removeAgent` writes no job; it ends the one under way ([Removing an agent](#removing-an-agent)).
At an agent being removed every operation that would write a job, `showPane` and `sharePane` answer
`409 flotte.agent_removed`. `reportState` answers there as for an unchanged state and writes nothing
at the session.

- **`flotte.job_pending`** carries `params.job` (the session), `params.seq`, `params.kind` (the
  kind of the job that blocks) and `params.retryAfter`: whole seconds, at least 1, until that job
  ends at the latest (the end of its time while open, two minutes after its claim, for a hovering
  enrolment the rest of the ten minutes). The hint names the time. Right after a start or a stop
  a caller may meet it for a moment, as the drone reports the session's state before it closes
  the job.
- **Displaced.** A job another one overwrote has no outcome any more. A later claim or report
  with its number gets `flotte.job_taken` or `flotte.job_closed`, and nothing is written.
- **Nothing is overwritten unseen.** Every order that writes the part `flotte:Job`, those of the
  schedule `tick` included, names the session's version as read (`expectVersions`). When another
  job or a report came in between, the whole operation ends with the kernel's `409
  version.changed`: call it again; the pages do so by themselves. The same holds for every order that
  writes `holders` of a session or `accountAssignment` and `droneAssignment`, the ids of assignments,
  at the agent or the fleet it was read from, and for `registerDrone` and `issueCode`. That a drone
  serves one fleet and an account one agent is a rule no single object of the module carries:
  `bindDrone` and `linkAccount` hold the module's oldest fleet (`hold`) before they look again, so they
  go one after the other. A call that waited may get `409 order.retry` instead of `version.changed`;
  call it again too. `showPane` holds the session
  instead and reads it anew before it writes its snapshot job: of two callers at once one
  asks for the snapshot, and the other is answered as at an open job.
- **An input over a running stop:** whoever types through a pane profile gets `rights.denied`
  there, not `flotte.job_pending`, because the stop ends the pane profiles of the run.
- **The input of a `keys` job** is on the part only from `sendKeys` until the drone takes it:
  `claimJob` answers it and empties `jobPayload` in the same order, and so does every end of the
  job (`reportJob`, the schedule). `jobInputLength` and `jobInputAt` stay. The code that puts the
  input on the part and takes it off is kept behind three functions in `ops/logic/src/job.rs`, so
  that the way an input reaches the drone can change without touching the operations. The input
  still stays in earlier versions of the session, and with them in the backup; the answer of
  `claimJob` is not kept, as the operation is marked `secretResult`
  ([../tenant-admin/module.md](../tenant-admin/module.md#what-is-kept-of-an-input)).
- **An ended part stays attached** with its outcome: the caller reads the result there, and a
  failed start is the reason of a task. The schedule takes it off a day after it ended
  (the old end `…RequestedBy` unlinked first, seen or not, then `detach`: the kernel refuses to take
  off a part that still has a link; after a finished upgrade the end is empty), unless a new job overwrote
  it before. On an agent being removed it stays until the session is deleted.

**Rights and `guard`.** The kernel's input route (`POST /v1/agents/{account}/pane/keys`) asks
`write` on the type the module declares as its pane, `flotte:Session`, and on no other type the
session carries. A kernel does so when `GET /v1/version` lists the feature `pane-typed`; this version
needs one. `paneWriter` and `paneOwner` hold `write` on `flotte:Session` and only `read` on
`flotte:Job` and `flotte:ScreenJob`: on a kernel without the feature nobody could type once the first
job was attached (`404 rights.denied`; nothing is typed). The module cannot read the kernel's
version, so it does not check this itself: it names the feature in `kernelFeatures`, and a kernel without
it refuses to install it. `sendKeys` asks the same question
(`may(session, "write@flotte:Session")`), and so does `canWrite` in `overview`, which is `false` also for
the agent's own account at its own pane: that account writes the session only to register the pane,
and `sendKeys` refuses it (`flotte.own_pane`).

A part of another type on a session (a task someone attached, a part type of another module) does
not stop anyone from typing. `writeBlockedBy` in `overview` is therefore always `[]`; it stays for
callers of earlier versions and goes with the next change of the contract.

`write` on the session would let a holder order `update`, `link` and `unlink` on it at the kernel, so
the hook `guard` (phase `before`) refuses everyone but the module's carrier with
`422 flotte.managed`. It stands on the job parts as well, though no profile but the carrier's writes
them: on `create`, `update` and `delete` of both part types and on `link` and `unlink` of each of their
ends (`jobRequestedBy`, `screenRequestedBy` and the ends of 0.4, all kept for the upgrade only). So it
refuses a tenant administrator too. Attaching and detaching a part count as `create` and `delete` of
its type. A new end of a part type needs its two hooks. No profile of the module gives `history` on
the part types.

An invited (delegated) agent account is refused by the input route with `rights.denied`,
`reason: delegated`, whatever it holds. `may` in module code does not know that rule, so
`canWrite` may be `true` for such an account. `sendKeys` runs only through the route, so nothing
is typed.

## Removing an agent

`removeAgent` sets the agent to `removing` and attaches **`flotte:WipeJob`** to its session. The
drone then has the pane host remove the agent's home and reports it with `reportWipe`, which
deletes the snapshot, the session, the agent and its room in one order. The part is a **processing
type** of the kernel: the kernel counts the attempts, sets the waiting times and keeps the failure.
Nobody waits for a removal and it can be repeated safely, which is why it is the only work of this
module of that kind: an input must never be typed a second time, and a failed start is tried again
by whoever wanted it.

| Step | Who | What |
|---|---|---|
| 1 | `removeAgent` | in one order: the job under way ends as `expired` (its input emptied), `flotte:WipeJob` is attached, the agent is `removing`. While an `enroll` is claimed it refuses with `409 flotte.enroll_pending`, while a `start` is claimed with `409 flotte.job_pending`: the drone would make the home again |
| 2 | drone | once per reconcile, until five are carried out: `POST /v1/locks {"filter": "@flotte:wipes", "limit": 1, "mode": "write", "ttl": 300}`. Nothing due, or a paused drone: `{"lock": null, "objects": []}` |
| 3 | drone | has the pane host remove the home; an agent the pane host does not know counts as removed |
| 4 | drone, removed | `reportWipe {session}` with the header `I3cm-Lock`; the lock goes with the session |
| 4 | drone, not removed | `POST /v1/objects/{session}/fail` with `type: "flotte:WipeJob"`, then `DELETE /v1/locks/{id}` |
| 5 | kernel | waits 60, 120, 240 and 480 s between the attempts; the fifth, or one with `final`, attaches `flotte:WipeJobFailure`, and the drone finds the work no more |
| 6 | a person | "Try again" in the kernel's failure list: the failure goes and the count starts anew |

- **A drone that dies** lets its lock run out; the kernel counts that as an attempt. So does a lock
  whose answer never reached the drone.
- **A job and a removal of one agent never run together** in the drone. While a job of the session is
  in hand, also one the module has closed as `unknown`, the drone leaves the removal alone. It keeps the
  lock of what it leaves alone until the round ends, then gives it back, which counts nothing.
- **A session with a removal may be locked,** and a write of it without the lock would refuse the whole
  order. `registerDrone`, `reportState`, `tick` and `migrate` therefore leave such a session as it is.
- **The assignments at the agent's room** end with the room: the kernel ends each as if the module did
  it by hand. One with a right the module does not hold (a profile of another module) refuses the
  deletion; the attempt fails with `module refused the report (grant.beyond_own)` until somebody ends that assignment.
- **A reference from outside** to the agent, its session, its snapshot or its room refuses the deletion as a whole
  ([below](#references-from-outside)). `removeAgent` asks for that before the home goes, so this is left for a reference made since, or
  for a removal with `probe: false`. The home is gone by then; nothing else is lost.
- **What the drone reports** as `message`: `pane host unreachable`, `pane host could not remove the
  home`, `pane host refused the removal` (the only one with `final: true`) and `module refused the
  report`, with the error id of the refusal in brackets when it has the form of one (words of `a-z`, `0-9`
  and `_` joined by dots, at most 64 characters), nothing else of the answer; a drone before 0.8.1
  leaves the id out. After `(object.referenced)`, `(tasks.part_reserved)` and `(flotte.foreign_type)` it says what that means, as only somebody outside the
  module can clear it. `log` carries error id, HTTP status and the session's id: no name, no path, nothing the
  pane host wrote.
- **`404` from `reportWipe`** means either that the session is gone (reported before) or that the
  kernel refused the deletion and hides it. The drone reads the session again: gone, it is done;
  still there, it reports a failed attempt; not readable, it does nothing, and the lock runs out.
- **`removeAgent` once more** writes nothing. It answers `state: "wiping"`, or `"failed"` when the
  failure hangs there. It is no second way to try again.
- **An agent `removing` without `flotte:WipeJob`** gets it from the schedule `tick`. The schedule
  touches a session with a removal in no other way and deletes no agent. When `tick` cannot add it
  (the module does not read the session, or `tick` rests), the agent carries a task at once. No time
  is waited for: at a session the module reads, a `tick` that works adds the part within a minute,
  so nothing is said there, and no task comes and goes.
- **`guard`** refuses every write of the part but the carrier's (`422 flotte.managed`), the
  drone's too: it holds `write` only because the lock and `fail` ask for it. Taking the part off is
  refused with `422 flotte.wipe_required`, so **a failed removal cannot be discarded** in the
  failure list: the home would stay, and the agent with it. An `update` that names nothing but
  `flotte:WipeJobFailure` passes, because the kernel notes the resolution that way and refuses that
  type to everyone else (`failure.kernel_only`).
- **Where it shows:** `overview` answers `wipe: {requestedAt, waiting, failed}` per agent.
  `waiting` is `true` when the removal is older than 30 minutes and has no failure; the agent then
  carries a task ([Tasks](#tasks)). `failed` is `null` or `{failedAt, attempts, message}`.

## Operations

`POST /v1/modules/flotte/ops/{op}` with a JSON body. Every operation below except the data
sources `overview` and `jobs` is `directOnly`: it runs only when an account calls it itself, never
through `call`, a hook or a schedule. Those marked *person* are also `humanOnly`. The hook `guard`
(refuses direct writes) and the upgrade hook `migrate` are `hookOnly`. The schedules `tick`,
`syncTasks` and `syncAccountTasks` are run by the kernel as the module's carrier
([Filters and schedules](#filters-and-schedules), [Tasks](#tasks)).

Every operation that leaves a job for the drone answers `job`, the session's id, and `seq`, the
job's number at that session ([Jobs](#jobs-parts-of-the-session)).

| Operation | Who | Parameters | Effect |
|---|---|---|---|
| `createFleet` | fleet administrator, person | `name`, `maxAgents` | fleet and its room; writes `requestedAt` |
| `bindDrone` | fleet administrator, person | `fleet`, `drone` | binds a drone account, assigns it the profile `drone` at the fleet's room; a new binding ends the old one; writes `boundBy` (the caller). The answer names `staleWakers`: the active agents of the fleet whose `wakerDrone` is set and is not this drone (only their mark `wakerStale` is written; their sponsors change the waker in the messaging module and tell `linkAccount`) |
| `unbindDrone` | fleet administrator, person | `fleet` | takes the drone off the fleet, which stays with its agents and waits for a drone (`requested`). See [Unbinding the drone](#unbinding-the-drone) below |
| `retireFleet` | fleet administrator, person | `fleet` | refused while the fleet has agents (`flotte.fleet_not_empty`); ends the drone's profile |
| `addAgent` | fleet administrator, person | `fleet`, `name`, `profile` | agent with the lowest free slot, its session and room |
| `createAccount` | fleet administrator, person, with a token of their own | `agent` | makes the agent's account (`create-agent-account`) named `<fleet>/<agent>` in the fleet's room `_accounts`, the caller its sponsor; assigns it `flotte:agent` at the agent's room; writes `codeAt`; refused if the agent has an account (`flotte.account_exists`) |
| `issueCode` | the account's sponsor, person, with a token of their own | `agent`, `force` (optional) | a redemption code for the agent's account, 60 minutes, once (`issue-redeem-code`); first ends every token and the open code of the account (`revoke-tokens`), so **a new code ends the agent's current token at once**, not only when the code is redeemed; answers `code`, `expires` and `revoked` (the number of tokens ended); writes `codeAt`. While the agent's session is not `stopped` or `exited` it refuses with `flotte.session_running` (`params.sessionState`), ends no token and makes no code, unless `force: true`: then a running agent loses its access to the kernel at once, until the new code is redeemed. Refused for a retired fleet (`flotte.fleet_retired`), an agent being removed (`flotte.agent_removed`), an agent without an account (`flotte.no_account`), an account the module did not make (`flotte.foreign_account` with `params.origin`; its hint says where the code comes from: from the tenant administrator who made the account, or from the module that made it, to be delivered with `deliverCode`) and a caller who is not the account's sponsor (`404 flotte.not_sponsor`, checked with `account-info` before any token ends). Every check of the module comes before a token ends; when the kernel still refuses the code (`agent.inactive`, `agent.token_required`), it aborts the whole operation and the tokens stay valid. Marked `secretResult`: the kernel never keeps the answer, and a repeat with the same `Idempotency-Key` answers `409 idempotency.secret_result`; a repeat without the key is a new call and ends the tokens again |
| `linkAccount` | fleet administrator, person; for an account of another module only its sponsor, with a token of their own | `agent`, `account`, optional `a2aAgent`, `a2aMember`, `waker` (UUIDs), `oldAccount` (`delete` or `keep`) | makes an active agent account the module did not make the agent's account: one a tenant administrator made, or one another module made. See [Linking an account](#linking-an-account) below |
| `unlinkAccount` | fleet administrator, person | `agent`, `account` (`delete`, the default, or `keep`) | leaves the agent without an account. See [Unlinking an account](#unlinking-an-account) below |
| `deliverCode` | fleet administrator, person | `agent`, `sealed` (optional) | delivers a redemption code sealed in the browser for the fleet's drone: keeps `sealed` on the agent (`enroll: delivered`) and writes a job `enroll`; without `sealed` it delivers a code still waiting once more. Answers `{agent, job, seq, enroll: "delivered"}`. See [Delivering a code](#delivering-a-code) below |
| `removeAgent` | fleet administrator, person | `agent`, `account` (`delete`, the default, or `keep`), `probe` (`true`, the default, or `false`) | refused with `409 flotte.agent_referenced` or `flotte.account_referenced`, and nothing written, while something outside points to what would be deleted ([References from outside](#references-from-outside)); `probe: false` leaves out the question about the agent. Then the agent is `removing` and its session carries `flotte:WipeJob` ([Removing an agent](#removing-an-agent)). Answer `{agent, job, seq, state, foreignAccount, accountKept}`: `job` the session, `seq` always `null`, `state` `wiping` or `failed`; called again, it writes nothing. The slot is free once the drone has removed the home. Every assignment of `flotte:agent` at the agent's room ends (also one whose id the agent no longer keeps), and the sealed code goes. An account the module made ends its tokens and is **deleted** (this cannot be undone; it no longer counts against its sponsor's 20), or with `account: "keep"` switched off instead ([Keeping the account](#keeping-the-account)). An account a tenant administrator made, or one another module made, is only unbound and stays as it is, active and with its tokens. The answer always names `foreignAccount`: `{account, origin, a2aAgent}` when an account of another module was bound, else `null`; remove such an account in the module that made it. While a job `enroll` of the agent is claimed it refuses with `409 flotte.enroll_pending` before it writes anything; any other job of the session, an open `enroll` too, ends as `expired`. If the kernel refuses to delete the module's account (it holds assignments or memberships outside the module's rooms, another object still points to it, or another module refuses), the module answers `409 flotte.account_not_deleted` (the error id of the refusal in `params.kernelError`) and the whole operation is aborted and the agent stays: the sponsor or a tenant administrator ends those assignments, or whatever else holds the account, or a tenant administrator deletes the account, then remove the agent again; or remove it with `account: "keep"` |
| `startSession`, `stopSession` | operator of the fleet | `agent` | a `start` or `stop` job (answers `{session, job, seq}`, `startSession` also `state: "starting"`); the starter holds `paneOwner` at the agent's room for the run. A stop displaces a start or an input under way; a second stop while one runs answers that job. While another job of the session runs, both answer `409 flotte.job_pending`. `startSession` refuses an agent account another module made as the starter with `422 flotte.bad_starter` (`params.reason: "moduleAgent"`), before it writes anything: the kernel would refuse it the profile `paneOwner` anyway. An agent a person invited (a delegated account) cannot be given `operator`: the kernel answers `404 grant.reserved` to whoever assigns it, and an invitation does not copy it. So both answer it `rights.denied`. With the right from a profile outside the module it still gives and ends no rights: the kernel refuses that in its orders (`404 grant.reserved`, `reason: delegated`). So it never starts a session (the kernel's error is passed on), and it does not stop one while anybody holds a pane right of the run (`422 flotte.invited_agent`); nothing is written. When none is left to end, its stop goes through; when a stop is under way already, it is answered that job |
| `showPane` | reader of the session; only through `GET /v1/agents/{account}/pane` | `agent`, `object` (from the kernel) | the last snapshot in `text` with its age; asks the drone for a new one when it is older than 10 s and no snapshot job is open (a job in the part `flotte:ScreenJob`; the answer then adds `job` and `seq`), within a daily budget of 200 per session and 500 per fleet, counted on the sessions' snapshot parts (`budget: true` when it is used up); without a pane profile no `text`, but `reason: "no_screen_right"` |
| `sendKeys` | writer of the session, not the session's own agent account; only through `POST /v1/agents/{account}/pane/keys` | `agent`, `object` (from the kernel), `keys` (at most 1,024 characters, no control characters), `enter` | a `keys` job (answer `{job, seq, state: "open"}`); the drone types it only within 30 s. Asks `write` on `flotte:Session` there, as the route does, whatever other parts the session carries. While an earlier input runs it answers `409 flotte.input_pending`, while another job runs `409 flotte.job_pending`. The agent account holds `write` on its session only to register its pane: its own input is refused with `422 flotte.own_pane` |
| `sharePane`, `unsharePane` | holder of `paneOwner`, person | `agent`, `to` (a person), `mode` (`read`, `write`) | assigns or ends `paneViewer` or `paneWriter`. `unsharePane` also ends a pane right the module made for `to` that `Session.holders` does not name, and tells a caller who reads assignments when `to` keeps one it does not end: `byHand: true` for one somebody assigned by hand, `otherOrigin` with the origin of one the kernel or another module made ([Pane rights](#pane-rights-of-a-run)) |
| `registerDrone` | the bound drone | `fleet`, `profiles`, `droneVersion`, `sealKey` | the fleet runs (`state: running`, also from `stopped`); sessions that ran count as `exited`; `sealKey` (the drone's public key for sealed codes, Base64, at most 200 characters) becomes the fleet's. A `droneVersion` whose MAJOR.MINOR.PATCH is below the oldest drone that speaks the module's protocol (0.7.0, `OLDEST_DRONE` in `ops/logic/src/rules.rs`; raised only when the protocol changes), or that is missing or unreadable, is refused with `409 flotte.drone_outdated` (`params.droneVersion`, `params.needs`), and nothing is written. `passedOver` in the answer: agents left out because a type of another module hangs there |
| `claimJob` | the bound drone | `job` (the session), `seq` | claims the job of the part `flotte:Job` with that number: `open` → `claimed`. Marked `secretResult`: the kernel never keeps the answer. See [The drone's protocol](#the-drones-protocol) |
| `reportJob` | the bound drone | `job` (the session), `part` (`run`, the default, or `screen`), `seq`; `outcome` (`done`, `failed`), `error`, `state`, `paneRef`, `screen`, `joined` (`enroll` only) | closes the job of that part with that number; a snapshot job is reported without a claim. See [The drone's protocol](#the-drones-protocol) |
| `reportWipe` | the bound drone | `session` | the agent's home is gone: deletes snapshot, session, agent and room; answers `{agent, removed: true}`. Called with the drone's lock (`I3cm-Lock`). `409 flotte.job_closed` when no removal hangs there |
| `reportState` | the bound drone | `session`, `state`, `paneRef`, `mailSince` (missing: unchanged, `null`: cleared), `screen` | a session's state; at most 200 reports per session and UTC day, 30 s apart unless the change needs a person |
| `overview` | data source | `fleet` (optional) | what the caller may see of fleets, agents and sessions, with the actions offered; per agent `account`, the id of the agent's account (from the session's copy when the caller cannot read the account); per session `startedBy`, the id in `Session.starter` (shown whether the caller reads that account or not, and also after it was deleted), and `registered` (`true`, `false`, or `null` when the caller cannot read the account; `false` once the account was deleted and the schedule has run); for a fleet administrator per agent `accountInfo` of an account the module made (`active`, `tokens`, `tokenExpires`, `redeemedAt`, `attemptsAfterUse`, `lastUsed`, never a code or a token), asked with the caller's own identity: the kernel answers it only to the account's sponsor (and its guardians), so a second fleet administrator does not see it, and nobody sees it for an account of another module or of a tenant administrator. Per agent also `accountOrigin`, `a2aAgent`, `assigned` (whether the module keeps an assignment of `flotte:agent` for the account), `accountActive` (`null` without an account; for an agent being removed `account` and `accountActive` tell of the account that is left, and both are `null` once an account the module made is deleted; of an account the module did not make they keep the last values until the removal ends, also when it is deleted meanwhile, since the module may only be unable to see it), `enroll`, `enrollError`, `codeWaiting` (a sealed code is kept), `sponsorChanged`, `wakerStale` (`wakerDrone` is set and is not the fleet's drone; the mark the carrier keeps on the agent, so it is the same for every caller, also one who cannot read the drone's account) and `linkedByMe` (the caller made the current assignment; the id of `linkedBy` itself is not shown); per fleet `sealKey` and `droneSilentSince`. New in 0.5.0: per fleet and per agent `task`, the module's own task part at the object (role `flotte:fleetOperator`) as far as the caller reads it (`{subject, status}`), else `null`; per agent `wipe` (new in 0.7.0), where its removal stands, for a caller who reads the part ([Removing an agent](#removing-an-agent)), else `null`; per session `job`, the current or last job for a caller who reads the part (`{kind, state, seq, requestedAt, closedAt, error, inputLength}`), else `null`; per session `canStart`, `canStop` (new in 0.8.0), `canShare` and `canScreen`, `true` exactly when the caller's rights allow `startSession`, `stopSession`, `sharePane` and the snapshot (asked on the session: the kernel does not name the agent's room to a caller who does not read it), and `canWrite` (`write` on `flotte:Session` there, as the kernel's input route asks, and not the agent's own account), and `writeBlockedBy` (always `[]` since 0.8.0); an account that cannot read itself (a hidden one) gets `false` for `canStart`, `canShare` and `canAdmin`, since the module cannot tell what kind of account it is; at the top `health`, for a fleet administrator `{schedules, tasksOutdated}`, else `null` ([Tasks](#tasks)). New in 0.8.4, for a fleet administrator: `foreignTypes` of a fleet or an agent with a [type of another module](#types-of-other-modules-at-the-modules-objects), which the carrier looks up; at such an agent `account` is the session's copy, `registered` is `null`, and `canStart`, `canStop`, `canShare` and `canWrite` are `false`. The sponsor does not read the account itself (it lies in `_accounts`, which only the account, the carrier and a tenant administrator read), so the module takes its id from the session; without `fleet` also `shared`: sessions shared with the caller whose fleet it cannot see. `holders` of a session, for whoever may share it: `{mode, account}` each; a caller who reads assignments (a tenant administrator) also gets the pane rights at the agent's room that the session does not name, with `recorded: false`, `byHand` (somebody assigned it by hand) and, when the kernel or another module made it, its `origin` |
| `jobs` | data source | `session` | `{session, job, screen}`: the session's two job parts, each with its attributes under their names (`jobKind`, `jobState`, …, `screenState`, …), except that the id of whoever asked (`jobRequester`, `screenRequester`) keeps its earlier names `jobRequestedBy` and `screenRequestedBy` here, or `null` when the part is not attached. For readers of `flotte:Job` only (`404 rights.denied` otherwise). There is no list of earlier jobs any more |

### The drone's protocol

The drone waits on the two filters `flotte:jobs` and `flotte:screenJobs`, one event stream each.
An event names a session. The drone reads the session and, from its part, the job's number and
request time (`jobSeq`, `jobRequestedAt`, or `screenSeq`, `screenRequestedAt`, `screenPaneRef`).

- **`claimJob {job, seq}`** claims the job of the part `flotte:Job`. The answer is `{job, seq,
  kind, state: "claimed", session, account, paneRef, payload, enter, agent: {id, name, slot,
  profile}}`: ids only, and for `keys` the input in `payload`, which the same order takes off the
  part. For `enroll` it adds `sealed` (the sealed code) and `via` (`gateway` for an account of
  `module:a2a`, `kernel` for every other, taken from `accountOrigin`, never from the job).
  The answer is given once: a repeat with the same `Idempotency-Key`, after a lost answer, gets
  `409 idempotency.secret_result`. The job is claimed then, and the input or the code is with
  nobody. The drone carries out a `start` or a `stop` from what it reads of session and agent, and
  reports `keys` and `enroll` as `failed` with `not_delivered`: it typed and redeemed nothing.
- **`reportJob {job, part, seq, outcome, …}`** closes the job: `outcome` `done`, or `failed` with
  an `error`. A snapshot job (`part: "screen"`) is reported straight from `open`, with `screen`
  and the `paneRef` it was taken of; every other job must be claimed first
  (`flotte.job_not_claimed`). For an input the drone reports the screen a second after typing.
  For `enroll` it takes only the errors of an enrolment and an optional `joined`, and writes the
  agent's enrolment only while the agent is active and still bound to the account the job was
  for. The answer is `{job, part, seq, state, session, sessionState}`.
- **Without `seq`** both answer `409 flotte.drone_outdated`: the caller is a drone from before
  0.5.0.
- **A number that is not the part's** (another job took its place, or the part is gone):
  `409 flotte.job_taken` from `claimJob`, `409 flotte.job_closed` from `reportJob`, both with
  `params.job` and `params.seq`; nothing is written. `flotte.job_taken` also answers a claim of a
  job that is no longer open, `flotte.job_expired` the claim of an input older than 30 s,
  `flotte.job_closed` a report on a job in an end state (for `unknown`: later than 10 minutes
  after the claim).
- **Versions.** Both name the session's version as read (`expectVersions`). The session is also
  written by `reportState`, so a claim or report may get the kernel's `version.changed`; nothing
  is written then, and the same call may be repeated with the same `Idempotency-Key`: the
  kernel keeps no error answer, and the body names no version, so it stays the same. Keep the key:
  if an earlier call did go through and only its answer was lost, the kernel does not run it twice.
  The drone repeats it a few times at once and then later, as after `lock.held`.
- **Retry keys.** The drone's `Idempotency-Key` is built from `["flotte", "claimJob", <session>,
  <seq>, <requestedAt>]` and `["flotte", "reportJob", <session>, <part>, <seq>, <requestedAt>,
  <outcome>]`. Number and request time belong in it: the kernel keeps an answer per key for a
  day, and without them the second job of a session would get the stored answer of the first.
- **No event when an open job is displaced by another open one:** the session stays in the
  filter. A drone that claims with an old number gets `flotte.job_taken` and must read the
  session again; reading both filters whole now and then covers the rest. The module's drone
  does both ([../operator/drone.md](../operator/drone.md#what-it-does)).
- Each of `registerDrone`, `claimJob`, `reportJob` and `reportState` empties the fleet's
  `droneSilentSince` when it is set.
- A fleet marked `stopped` (by the upgrade hook) takes no start and no delivery
  (`flotte.fleet_not_running`) until `registerDrone` sets it `running` again. No operation stops
  a fleet.

### The pane routes

The kernel routes `GET /v1/agents/{account}/pane` and `POST /v1/agents/{account}/pane/keys`
find the session by its agent account and call `showPane` and `sendKeys` (declared as `pane` in
`module.ts`). They pass exactly `{agent, object}` (and `keys`, `enter` for input): `agent` is the
agent account, `object` the session. Both operations refuse any other parameter, and an `agent`
that is not the session's account (`accountId`), with `flotte.bad_parameters`. Called any other way
(`POST /v1/modules/flotte/ops/…`, a function at a node) they answer `409 operation.pane_only`,
from module code `409 operation.direct_only`. The audit lines (`pane.show`, `pane.keys` with the
length of the input, not its text; a kernel before v0.13.0-alpha.2 wrote the text) and the limit of 1,024 characters are the kernel's; `sendKeys`
checks the length again.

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
| `lock.held`, `order.retry`, `version.changed` | 409 | someone else holds the session this moment, most often a run of the module's own schedules, or wrote it in between | repeats a snapshot by itself, then: the agent is being updated |
| `flotte.own_pane` | 422 | the session's own agent account types into its pane (the module's) | an agent does not type into its own pane |

For input the kernel checks, in this order: a token of the caller's own, module code on the server, the length, the pane
object (`pane.no_provider`, `pane.ambiguous`), `write`, and only then the `Idempotency-Key`.
`operation.human_only` (409) belongs to the operations for people (`sharePane` and the others
marked *person*), not to the pane routes; the page explains it too.

**When input meets a held session** the answer is `409 lock.held` or `409 order.retry`, and when
someone wrote the session in between `409 version.changed`, as the kernel gives it: nothing was
typed and no job was made, and nobody repeats the input by itself. The caller may repeat it with the
same `Idempotency-Key`; the kernel keeps no refusal for a key. After any answer that leaves the outcome
open (a lost connection, a timeout, a 5xx) look into the pane first: a repeat could type twice.

**The page repeats its own calls** after `409 lock.held`, `409 order.retry` and `409 version.changed`,
up to three times, a second apart, with the same `Idempotency-Key`; the snapshot, a plain `GET`,
likewise. The kernel runs an operation in one order and gives these answers only before it commits, so
nothing of the call has taken effect. Then it says
that the agent is being updated. After a lost connection, a timeout or a 5xx it repeats nothing.

**Snapshots** are plain text with SGR sequences only: at most 50 lines of 1,000 visible
characters and 64 KiB; no other escape sequence, no control characters but newline and tab, no
direction or zero-width marks. The module refuses anything else (`flotte.bad_report`). The test
vectors are in `tests/vectors/screen.json`.

### Pane rights of a run

`Session.holders` names every pane right the module gave for a run, with the id of its assignment.
`startSession`, `stopSession`, `sharePane`, `unsharePane`, `removeAgent`, `unlinkAccount` and `linkAccount` (the last two those of the account that goes) end the assignments and
write the list in one order, with the version of the session as read. So two of them at once leave no
assignment that the list does not name: the later one gets `409 version.changed`, and nothing of it
stays.

Versions before 0.8.0 could leave such an assignment. `startSession`, `stopSession` and
`removeAgent`, and `unsharePane` and `sharePane` for the person they name, therefore look at the
assignments themselves, and so does the schedule `endRights` every minute. They end those of
`paneOwner`, `paneWriter` and `paneViewer` that lie at the agent's room, carry
`origin: module:flotte` and are not in the list. The kernel alone writes `origin`; an assignment made
by hand carries none of this module and is never ended here.

`endRights` does the same for the two other profiles the module binds: `flotte:drone` at a fleet's room for
another drone than the fleet's (at a retired fleet for every one; it then also unlinks the drone,
which may be bound elsewhere again), and `flotte:agent` at an agent's room for another account than the
agent's. It deletes no account and ends no token. An assignment whose account the carrier cannot read is
judged by its id alone, and stays when the agent or fleet names none.

`endRights` is a schedule of its own because the kernel changes no assignment inside a transaction
(`tx.unsupported`), and an order that fails outside of one takes the whole run with it. So a run

- reads the assignments first, then the sessions, agents and fleets, and writes nothing when each
  right is named: that is the usual run;
- otherwise writes one object, in one plain order with `expectVersions`, read again just before:
  the object first, which gives it a new version, then the deletions. The operations that give rights
  write the same object with the version they read, so one of the two gets `409 version.changed` and
  nothing of it stays; no valid right ends;
- takes one by chance, anew each minute, so that others get their turn beside one that fails.
  `lock.held`, `version.changed` and the like do not count as failures in the kernel. After three
  other failures in a row it rests the schedule, as it does every one. So a right that can never end
  can rest it, and the rights still left then stay until a tenant administrator resumes it
  ([Schedules](../tenant-admin/module.md#schedules)).

Its answer: `rightsEnded`, `objectsLeft` (sessions, agents and fleets that still have such rights) and
`rightsError`: why the assignments or objects could not be read (nothing is written then), or
`too_slow` when reading left no time for an order.

## Filters and schedules

| Filter | On | Objects |
|---|---|---|
| `flotte:jobs` | `flotte:Session`, `jobState = 'open'` | sessions with an open job; the drone waits on it with a long poll |
| `flotte:screenJobs` | `flotte:Session`, `screenState = 'open'` | sessions with an open snapshot job; the drone waits on it on a second event stream |
| `flotte:wipes` | `flotte:WipeJob`, `wipeRequestedAt.exists()` | removals of agents; the drone takes them with a lock by filter and waits for no events. The filter stands on the processing type itself, so that a lock that runs out counts as an attempt |
| `flotte:attention` | `flotte:Session`, `state in ('trust_prompt', 'auth_prompt')` | sessions waiting at a trust or sign-in prompt |
| `flotte:fleetTasks` | `tasks:Task`, `role = 'flotte:fleetOperator' and @tasks:open` | the module's open tasks, for the task list |

The two job filters name attributes of the job parts by their bare name. A session without the
part is in neither; a part whose job has ended is in neither. Their events name the session
(`enter` when a job opens, `leave` when it is claimed or closed). Whoever reads the session gets
these events, also without a right on the job parts: when a job opens, never what it is.

| Schedule | `rrule` | Does |
|---|---|---|
| `tick` | `FREQ=MINUTELY` | ages jobs and keeps the marks on agents (below) |
| `syncTasks` | `FREQ=MINUTELY` | the module's tasks, from its own attributes ([Tasks](#tasks)) |
| `syncAccountTasks` | `FREQ=HOURLY;BYMINUTE=30` | the tasks of agents whose account the module made, with `account-info` ([Tasks](#tasks)) |
| `endRights` | `FREQ=MINUTELY` | ends rights the module made that its objects do not name, one object a run ([Pane rights](#pane-rights-of-a-run)) |

**How a schedule runs.** (`endRights` runs differently, see there.) Every session, agent or fleet a schedule writes is a unit of its own, in an
explicit transaction of its own: begin, lock, read again, plan from that, one order, end. A unit
that fails or is held by someone else is counted and costs nobody else anything. The kernel gives
a run ten seconds; the code is `ops/logic/src/units.rs`, with its times in one place:

- The run reads first which transactions of the carrier an earlier run left open: a run that was cut
  off leaves its transaction, and with it the locks. One older than 15 s is rolled back. Otherwise
  it ends by itself after a good 30 s.
- Then it reads its lists, and for up to 2 s the single objects a decision needs.
- Units begin up to 3.5 s after the start. The rest is `deferred` to the next run. Each run starts
  at another place, so none is always the last.
- `lock.held`, `order.retry`, `version.changed` and `tenant.busy` defer the unit. `server.busy` and
  `tx.too_many` end the run without an error. A unit whose own object
  (the session, else the agent or fleet) was deleted between the list and the lock is done with: the
  kernel refuses that lock with `rights.denied` (in an order it says `object.not_found`; the run takes
  either), and the object can no longer be read. Every other
  error is a failure of that unit: `rights.denied` while its own object can still be read, for example,
  or another object of the unit, such as the session's fleet, that is out of reach.
- After every error the run rolls the transaction back, also after `end`: an end that runs into a
  lock (`order.retry`) leaves its transaction open. The run does not repeat it, as five seconds are
  gone by then. When the rollback fails too, the transaction ends by itself as after a run cut off.
- What fails is noted at the fleet (`scheduleErrors`, below). When the fleet itself is out of reach,
  only the answer of the run tells it: `failed`, `firstError` and `noteFailed`.

The answer of each run ends with `{deferred, passedOver, failed, firstError, noteFailed}`; `passedOver` counts what a type of another
module keeps the run from ([Types of other modules](#types-of-other-modules-at-the-modules-objects)). A run as a whole
fails, and three in a row make the kernel rest the schedule, only when

- it had something to do and could not begin a single unit because reading alone took too long, or no
  transaction can be begun (`flotte.schedule_slow`, `flotte.schedule_failed`), or
- not one unit worked, units of at least two fleets failed, and none of these fleets says so in
  `scheduleErrors` (`flotte.schedule_failed`).

**`flotte:Fleet.scheduleErrors`** is a text with JSON: `{"<schedule>": {"items": [{"object",
"error", "since"}], "more": n}}`. `tick` and `syncTasks` have two places, `syncAccountTasks` one;
`more` counts the others. It holds ids and times only, since everyone who reads the fleet reads it.
An entry goes when its object works again, needs no write any more, is gone or left the schedule's
set. A run writes at most two such notes, in a transaction each, and only on a change.

`overview` gives it parsed per fleet (`scheduleErrors`, or null), with `scheduleOverdue`: true when
a job of the fleet should have ended at least five minutes ago, told from the sessions and job parts
the caller reads. The second says so also when the first cannot be written. The pages show an entry
once it is five minutes old.

Tenant administrators read the answers of the last runs in `GET /v1/generators/{id}`
(`created.result`).

`tick` reads every session with its two job parts: open inputs older than 30 s expire; other
jobs still open after 5 minutes fail with `drone_timeout` (the fleet's `droneSilentSince` is then
set in the same transaction, if it is empty: both or neither); claimed jobs become `unknown` after 2 minutes (a report is still taken up to
10 minutes after the claim); a session `starting` whose start failed or expired is set `stopped`,
and so is one that has been `starting` for more than 7 minutes with no start open or claimed (a
stop displaced the start and was never reported); every end of a `keys` job empties `jobPayload`;
an ended part is taken off its session a day after it ended; an agent `removing` whose session
carries no `flotte:WipeJob` gets it (`wipesAdded` in the answer), and a session that carries it is
left alone; an active agent whose account was deleted outside the module loses the
copy of the account's id on its session and the id of its assignment.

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
- An account switched off or on again: `accountActive`, also of an agent being removed whose account
  is left; emptied there when an account the module made was deleted. Of an account it did not
  make it cannot tell deleted from hidden, so the last values stay there. This locks and writes the agent
  alone, never the session, which the drone may hold.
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

## Tasks

While something at an agent or a fleet needs a person, the module's carrier attaches the part
type `tasks:Task` of the module `tasks` to that `flotte:Agent` or `flotte:Fleet`, and detaches it
when no reason holds any more. The reasons, the pieces of the subject and who is assigned are
listed for administrators in [../tenant-admin/module.md](../tenant-admin/module.md#tasks); the
code is `ops/logic/src/tasks.rs`.

**What the module writes at `tasks:Task`:**

| Attribute or end | Value |
|---|---|
| `subject` | `Fleet <fleet>, agent <agent>: ` or `Fleet <fleet>: `, then one piece per reason in a fixed order, joined by `; `; at most 200 characters (the names in the head are cut to 16, then to 8 characters when needed; the pieces stay whole) |
| `status` | `open`, when attaching; set back to `open` with a new subject should it stand at `done` or `cancelled` |
| `role` | `flotte:fleetOperator` |
| `assignees` | at most one account, linked when attaching, and only if the carrier reads it at that moment (an agent's also only if the account is not switched off, a starter's only if it is a person): the ids the module keeps are texts, and a deleted account never fails a run; replaced only while the task names exactly one assignee and that one is an account the module put there |
| `due`, `dueDate`, `deferredTo`, `followUpAt`, `plannedAt`, `doneAt`, `waitingFor`, `origin`, `recurrence`, `advancedAt`, `escalatedAt` | `null` when attaching, never afterwards |
| `description` | never named, in no order |

Before it detaches its task the module unlinks all ten ends of `tasks:Task` (`assignees`,
`editor`, `parent`, `subtasks`, `series`, `occurrences`, `current`, `currentOf`, `concerns`,
`escalateTo`), in the same order. The CI job `catalog` compares both lists with the pinned
catalog of `tasks`.

**Deleting an object that carries a task.** The kernel asks `delete` on every type of an object it
deletes. Tasks 0.8 keeps types of its own at a task: `tasks:Open` while it is open or has a role,
`tasks:Escalation` once it is escalated. The module's carrier has no right on them, and its profile
cannot name them, because tasks 0.7 does not know them. Where the module deletes an object
(`reportWipe`, `removeAgent`, `linkAccount` and `unlinkAccount` for an account it made, old job objects in the upgrade hook), it
therefore reads the object first. If a task hangs there, whoever put it there, the same order takes
it off before the `delete`, and the tasks module takes its own types with it. Unlinked before that are only
the ends that are data of this task alone (`assignees`, `editor`, `series`, `current`, `concerns`,
`escalateTo`). The agent is held before it is read,
because `syncTasks` may write its task at the same moment. A task with the role of another module
is one tasks 0.8 lets only that module take off (`422 tasks.part_reserved`): `reportWipe` is refused
as a whole, and the removal ends as a failed one. This is meant so on every kernel, also on one that would let the
deletion pass: the task belongs to the other module, and flotte does not delete it with the agent.

**The links with other tasks** are left alone when an object goes. Subtasks are its parts and are deleted with it. Its
own `parent` stops nothing. An occurrence (`series`) or a series (`current`) elsewhere that points to it
stops the deletion ([References from outside](#references-from-outside)): that
link is data of the other task, which may lie where the module has no right.

**The module names the reference of every end it unlinks** (`"reference": "tasks:Task.concerns", "end": "concerns"`).
A type of another module may hang at an agent or a fleet from before ([Types of other
modules](#types-of-other-modules-at-the-modules-objects)), and an end of that type may have the same name, such as
`concerns` of `dms:Document` or `current` of `tpl:Template`. With the name of the end alone the kernel then refuses the
order (`path.ambiguous`).

**A deadline at the task.** A person may attach `tasks:Deadline` to any task, the module's too. The type
requires `tasks:Task`: it does not go with the task by itself, and the kernel refuses an order that
leaves it behind (`409 integrity.violated` with `type.precondition`). So the module takes it off in
the same order just before `tasks:Task`, in `syncTasks`, `syncAccountTasks` and every deletion,
with tasks 0.7 and 0.8 alike. While the task stays, the module leaves the deadline as it is. No
other type of the tasks module needs this; the CI job `catalog` fails when the pinned catalog has another
type that requires `tasks:Task`.

**Whose task it is.** A task part with the role `flotte:fleetOperator` is the module's. A part
with another role or none is foreign: never written, detached only when its object is deleted, and no second one beside it
(`foreign` in the run's answer). The module's own task with a parent, subtasks or a recurrence is
left as it is (`blocked`). The module declares nothing at `tasks:Task`, and its hook `guard` lets
an `update` that names only `tasks:Task` pass: people with `write` there work on the task.

**Only two schedules write tasks** (apart from a deletion), never an operation a person or the drone calls. If the tasks
module refuses a write, the kernel drops the whole operation, and with `reportState` or `tick`
the fleet's work would hang on the tasks module; so the price is a delay instead. Both operations
are declared like `tick` and could be called by an account; they act only when the identity that
runs them is the one of the module's generator `schedule:<op>`, and answer `{}` to anyone else,
without a read or a write.

One dependence stays: the kernel runs the hooks of the tasks module in every write of an object that
carries a task, also when the module writes only its own attributes there. While the tasks module
refuses or times out at an agent or fleet, an operation that writes that object (`claimJob` of a
drone that was silent, `linkAccount`, `tick` when it marks an agent) fails with it.

Each run goes as described under [Filters and schedules](#filters-and-schedules), with these
additions:

1. **Carrier check**, as above.
2. **Probe:** `query("tasks:Task", {"where": "role.exists()", "limit": 1})`. An error means the
   tasks module does not know `role` (it is too old); the run answers `{tasksOutdated:
   true}` without a transaction. The probe does not tell a `tasks` that knows `role` from
   0.7.0-alpha.11. It is a second line only: with such a `tasks` the kernel already refuses to
   install the module, because the filter `flotte:fleetTasks` names `role`
   (`path.unknown_attribute`).
3. **Reading:** both read fleets, sessions and agents with one query per type.
   `syncAccountTasks` keeps the active agents whose account the module made (`accountOrigin`
   `module:flotte`), sorted by id, and asks one `account-info` for each, from another place in every
   run; an agent the kernel refuses an answer for counts as failed and keeps its task as it is.
   Accounts are read one by one only where the answer depends on them: at a session that runs
   unregistered, and at a task whose only possible change is its one assignee. Whom a new task
   names is read when it is written.
4. **Writing**, one transaction per object: the object is locked and read again. The whole plan is
   made anew, for an agent also from its session and fleet as they are now and, in the hourly run,
   from a new `account-info`. Session and fleet are read without a lock: nothing is written there,
   and whatever changes them later is the next run's to follow. Then `may` is asked for the right
   the order needs (`create@tasks:Task`, `write@tasks:Task` or `delete@tasks:Task`; a "no" is counted
   `denied` and skipped).

A run without a change writes nothing. The answer is `{attached, updated, detached, foreign,
blocked, denied, tasksOutdated, deferred, failed, firstError, noteFailed}`.

**Two schedules, one task.** The task of an agent whose account the module made belongs to both
runs. `syncAccountTasks` builds its whole subject. `syncTasks` does not know the three pieces that
come from `account-info` (`code retried`, `no token`, `token ends …`): it takes the pieces of the
task's present subject (the text after the first `: `, split at `; `), keeps those three word for
word in their place: after its own, before `profile ended`. Both runs give the pieces the same
order. A subject someone changed so that it has no `: ` has no pieces;
such a piece is then missing until the hourly run reads the agent again. Should the
two runs meet at an agent, the lock decides: the later one waits for its next run.

**In `overview`.** `task` per fleet and agent is the task part as the caller reads it. `health`,
for callers with the fleet administrator's right: `schedules`, one `{op, id, state, failures}` per
generator of the module named `schedule:<op>` (from the host function `generator` with `{"action":
"list"}`), and `tasksOutdated`, the probe above run as the caller. The page `fleets` warns for
each schedule with `state: "resting"` and for `tasksOutdated: true`. A resting schedule is resumed
by a tenant administrator with `POST /v1/generators/<id>/resume`; the module cannot do it. The
kernel's own notice is under `GET /v1/generators/notices`.

Delay: a new reason is in the task list within about a minute, the three account pieces within
about an hour; longer only while there is more to do than fits into a run, or an object is held.

## Pages

The module declares its pages in `i3cm/module.ts` with the kernel's `PageDef` (`@i3cm/lib`); the
kernel lists them with `GET /v1/ui/pages`, in the order declared. The kernel's frame
opens the page `fleets` (level `moduleadmin`) under "Administration", at `#p=flotte/fleets`.
Their bodies are `<template data-page="flotte" data-name="...">` in `i3cm/ui/flotte.html`.

| Page | Level | Title (text) | `requires` |
|---|---|---|---|
| `main` | `work` | Fleets (`flotte-page-main`) | `profiles`: any of `viewer`, `operator`, `fleetAdmin`, `fleetOperator`, `paneViewer`, `paneWriter`, `paneOwner` |
| `fleets` | `moduleadmin` | Manage fleets (`flotte-page-fleets`) | `may`: `create` on `flotte:AdminRight` at the room `flotte` |

`profiles` decides visibility only, at any room. The page `fleets` asks for the same right the
administrative operations check, so it shows exactly to those who may use it: holders of
`fleetAdmin` and tenant administrators. Every call a page makes is checked again by the operations.

`main` names its icon in the sidebar, `i3cm/ui/icons/fleet.svg` (`icon` of the `PageDef`). `typecat` of
the kernel this version needs refuses a `work` page without one (`page.no_icon`); an earlier one
refuses the field (`page.unknown_field`).

Both pages read `overview` when they open, after each action that worked, and every 15 seconds. The regular reading rests
while the browser tab is hidden (`visibilitychange`) and happens at once when it is shown again. It neither begins nor
shows its answer while a field (text, number or choice) has another value than it was drawn with, or a question is
open. It does not begin while another reading is under way, unless that one began more than a minute ago
(`READING_MS`). Readings are numbered: only the newest is shown, whatever comes later from an older one. While a page
waits so and what it shows was read a minute ago or longer (`OLD_MS`), a status line of its own says from when it is, in the
browser's time zone and with the day if that is not today; the page is not drawn anew for it, and the next reading shown empties it.

What the pages show of 0.5.0, all from `overview`:

- a mark "Task" with the subject at an agent or a fleet, when the caller reads the task (both
  pages);
- in an agent's detail on `main` the session's current or last job (kind, state, error; an input
  by its length only), for readers of the job part. The list of the last inputs is gone;
- next to the command lines for typing the hint `flotte-ui-input-warning`, which reads exactly
  "Do not type secrets: input is kept in earlier versions of the session.";
- on `fleets`, from `health`: for each schedule with `state: "resting"` the text `Schedule <op>
  is resting after repeated failures. A tenant administrator resumes it (POST
  /v1/generators/<id>/resume).` and for `tasksOutdated: true` the text `tasks too old: tasks
  0.7.0-alpha.11 or newer is required`;
- on both pages at a fleet, `scheduleErrors` older than five minutes and `scheduleOverdue`
  ([Filters and schedules](#filters-and-schedules)).

## Errors

Errors carry `error_id`, `description`, `hint`, `params`. The module's own:

| `error_id` | Status | Meaning |
|---|---|---|
| `flotte.bad_name`, `flotte.bad_parameters`, `flotte.bad_text` | 400 | a parameter does not fit |
| `flotte.bad_parameters` | 422 | from `linkAccount` and `deliverCode`: `a2aAgent`, `a2aMember` or `waker` is not a UUID, `sealed` is not Base64 of at most 512 characters, or (`params.reason: "memberTaken"`) another active agent of the fleet has this `a2aMember` |
| `flotte.bad_report` | 400 | a report does not fit the job, the session or the snapshot grammar (`params.reason`) |
| `flotte.managed` | 422 | a direct write to the module's objects |
| `flotte.type_refused` | 422 | a type of another module is attached to a fleet, an agent, a session or a snapshot (`params.object`, `params.host`, `params.type`); types of `tasks` pass at fleets and agents, and beside a task from before |
| `flotte.foreign_type` | 409 | such a type hangs there all the same, so what the object points to cannot be told for sure: every operation at that object refuses (at a snapshot only `removeAgent`), and nothing is changed. `params.object` and `params.types` name what to detach; without types it belongs to a module that is switched off. Without `params`: the caller does not administer the fleets ([Types of other modules](#types-of-other-modules-at-the-modules-objects)) |
| `flotte.wipe_required` | 422 | the removal is taken off its session by anyone but the module, also by discarding its failure: the home would stay ([Removing an agent](#removing-an-agent)) |
| `flotte.own_pane` | 422 | the session's own agent account types into its pane |
| `flotte.bad_account` | 422 | `linkAccount`: the account cannot be the agent's; `params.reason` says why (below) |
| `flotte.bad_drone`, `flotte.human_required`, `flotte.unknown_profile` | 422 | the account or profile named does not fit |
| `flotte.bad_starter` | 422 | `startSession` by an agent account another module made (`params.reason: "moduleAgent"`) |
| `flotte.invited_agent` | 422 | `stopSession` by an agent a person invited that holds the right to stop from a profile outside the module (none of the module's can be assigned to it; without the right the answer is `rights.denied`), while somebody holds a pane right of the run (`params.reason: "delegated"`, `params.kernelError`, `params.agent`): the stop would end that right. A person, or an agent account that was not invited, stops the session |
| `flotte.name_taken`, `flotte.no_slot`, `flotte.fleet_not_empty` | 409 | name used, no free slot, agents left |
| `flotte.not_sponsor` | 404 | `issueCode` by someone other than the account's sponsor; no token ends |
| `flotte.account_exists`, `flotte.no_account` | 409 | the agent has an account already, or none yet (also from `deliverCode`) |
| `flotte.foreign_account` | 409 | `issueCode` for an account the module did not make (`params.origin`); its code comes from the tenant administrator or the module that made it |
| `flotte.account_not_deleted` | 409 | `removeAgent` or `linkAccount`: the kernel, or a hook of another module, refused to delete the account the module made (`params.kernelError` is the error id of that refusal); nothing is changed. A refusal judged only at the end of the order comes after the module's code and arrives as it is, for example `409 integrity.violated` with `cardinality.violated` in `params.violations`, or another module's own error with its `description`, `params` and `hint` (the kernel adds `module`, `op` and `hook`, the refusing hook as `<module>:<operation>`, to `params`), or `409 object.referenced` ([References from outside](#references-from-outside)); nothing is changed then either, and when it is about the account the way out is the same. Way out: end what holds the account, or [keep it](#keeping-the-account). A refusal of a moment is passed on as it is instead: `409 lock.held` with `mode: delete` and `holders` while someone holds a delete lock on the account or on an assignment that ends with it, `409 order.retry`; then call again. Never for an account of another module or of a tenant administrator: the module does not delete those |
| `flotte.not_bound`, `flotte.fleet_retired`, `flotte.fleet_not_running` | 409 | the drone is not the fleet's drone, or the fleet is retired or not running: `requested`, or `stopped` after an upgrade until the drone has registered again (`deliverCode`: also when the fleet has no `sealKey`) |
| `flotte.drone_outdated` | 409 | the drone is older than the module's protocol: `registerDrone` with a `droneVersion` below 0.5.0 (`params.droneVersion`; `params.needs` is the oldest version taken), or `claimJob` or `reportJob` without `seq`. Nothing is written. The module's drone ends with exit code 5 on it |
| `flotte.session_running`, `flotte.session_not_running`, `flotte.agent_removed` | 409 | the session or agent cannot do this now (`flotte.session_running` also from `issueCode` without `force` and from `unlinkAccount`; `flotte.agent_removed` also from `unbindDrone`, with `params.agent`) |
| `flotte.agent_referenced`, `flotte.account_referenced` | 409 | something outside points to what the operation would delete ([References from outside](#references-from-outside)) |
| `flotte.probe_unavailable` | 409 | it cannot be told right now what stands in the way of the deletion, mostly because somebody holds an object; nothing is changed, try again in a moment ([References from outside](#references-from-outside)) |
| `flotte.job_pending` | 409 | another job of the session is under way, or an enrolment hovers: from `startSession`, `sendKeys`, `stopSession`, `deliverCode` ([Jobs](#jobs-parts-of-the-session)), and from `removeAgent` while a `start` is claimed. `params.job` (the session), `params.seq`, `params.kind` (the kind of the job that blocks) and `params.retryAfter` (seconds until it ends at the latest, at least 1); the hint names the time |
| `flotte.input_pending` | 409 | `sendKeys` while an earlier input of the session is open (within 30 s) or claimed; `params.job` (the session), `params.seq` |
| `flotte.session_busy` | 409 | `deliverCode` while the agent's session is not `stopped` or `exited` (`params.sessionState`) |
| `flotte.enroll_pending` | 409 | a job `enroll` of the agent is under way (`params.agent`, `params.seq`): `deliverCode` while one is open within its time or claimed; `removeAgent`, `unlinkAccount` and `linkAccount` with another account while one is claimed. It ends at the latest when the schedule times the job out |
| `flotte.no_code` | 409 | `deliverCode` without `sealed` and no code waiting (none kept, or older than 60 minutes) |
| `flotte.job_taken` | 409 | `claimJob`: the job is no longer open, or the part carries another number: another job took its place (`params.job`, `params.seq`). The drone reads the session again |
| `flotte.job_closed` | 409 | `reportJob`: the job is in an end state, or the part carries another number (`params.job`, `params.seq`). Nothing is written |
| `flotte.job_expired`, `flotte.job_not_claimed` | 409 | `claimJob` of an input older than 30 s; `reportJob` on a job that must be claimed first |
| `flotte.report_budget` | 409 | too many reports; `params.retryAfter` in seconds |
| `flotte.schedule_slow` | 409 | a run of a schedule: reading took so long that nothing could begin ([Filters and schedules](#filters-and-schedules)) |
| `flotte.schedule_failed` | 409 | a run of a schedule: nothing worked, and no fleet says so; `params.firstError` is the first error |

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
| `ops/logic/` | the pure logic of every operation, with unit tests and an in-memory tenant (feature `sim`); `job.rs` the job parts, `tasks.rs` the tasks, `rules.rs` states and times |
| `ops/component/` | the WASM component (`wasm32-wasip2`) around the logic |
| `drone/` | the drone's control part; `drone/src/seal.rs` opens sealed codes |
| `tests/mock-kernel/` | the kernel mock for integration tests |
| `tests/e2e/` | drone, pane host and kernel mock together |
| `tests/ui/` | component tests of the pages under `node --test`, against the browser code as the package carries it |
| `tests/seal.py`, `tests/vectors/seal.json` | sealing a code as the page does, and the shared test vector of the format |
| `tests/package/check.mjs` | checks of the package: nothing of the test modules in it, every file of the browser code loaded by a page, the kernel it needs (`minKernel`, `kernelFeatures`), and the rights of `flotte:agent` |
| `tests/version/test_version.py` | the version in the operator pages, the compose example and the manifests is the package's |
| `tests/catalog/check.mjs` | the module's writes of `tasks:Task` against the pinned catalog of `tasks` |
| `tests/modules/otheragents/` | a test module that makes agent accounts of another module; never in the package |

Tests run in CI only: `.github/workflows/module.yml` (logic, component and UI tests; typecat,
the UI tests and the jobs `catalog` and `package` against the kernel commit whose WIT the component is built with, each with the packages
of `tasks` 0.7.0-alpha.11 and 0.8.0-alpha.3), `drone.yml` (drone image with its
integration tests), `test-image.yml` (pane host). Every job of `module.yml` uses the one kernel
commit `KERNEL_REF` at its top names: the job `kernel` checks that `ops/wit/module.wit` is that
kernel's, the job `features` that it names the features the module asks for (`kernelFeatures` in
`i3cm/module.ts`). A newer kernel is one change there, with its WIT copied
alongside. The job `catalog` builds the catalog with `tasks`
and checks that the module's writes of `tasks:Task` name exactly the attributes and ends of that
pinned catalog, and that the module knows every type that requires `tasks:Task` (`tests/catalog/check.mjs`). The job `package` packs the module as the release
does and fails if the package carries any file of `tests/modules/` or names the test module, if it
carries browser code no page loads or uses an element of the module that no loaded code defines, if
`minKernel` or `kernelFeatures` in its `module.json` are not the ones the check lists, and if the profile `flotte:agent` holds anything but `read` and `write` on `flotte:Session` at the room
`flotte`. The kernel checks a sponsor's consent only when the profile is assigned: a wider
`flotte:agent` would widen every agent that holds it at once, so changing it needs a deliberate
change of that list. A release runs only once every job has passed.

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
| another account than the bound one, or none bound yet | a new assignment; then every other assignment of `flotte:agent` at the agent's room ends, the account is bound, an earlier registration of the pane ends; `accountOrigin`, `linkedBy` (the caller), `accountActive: true`, `sponsorChanged: false` and the ids given are written, ids not given are cleared, the enrolment starts again at `none` and a sealed code goes. While a job `enroll` is claimed it refuses with `flotte.enroll_pending`; an open one is closed (`failed`, `rejected`). Last, an earlier account the module made ends its tokens and is deleted, or with `oldAccount: "keep"` switched off ([Keeping the account](#keeping-the-account)) | `{agent, account, accountOrigin, assignment, replaced?, accountKept}` |
| the bound account, no assignment at the kernel any more | a new assignment as above; ids not given stay, the enrolment stays | as above |
| the bound account, assignment stands, the caller is `linkedBy` and names no other id | nothing | `unchanged: true` |
| the bound account of a tenant administrator, assignment stands | nothing (only the id of the assignment, if the agent lost it) | `unchanged: true` when nothing was written |
| the bound account of another module, assignment stands, any other case (the caller is not `linkedBy`, or names another id) | a new assignment, which the kernel takes only from the account's sponsor of today; then the earlier one ends, `linkedBy` becomes the caller, `sponsorChanged` `false`, the ids given are written | `relinked: true` |

So on an account of another module every change goes through a new assignment: a fleet
administrator who is not the sponsor, and the former sponsor after a change of sponsor, change
nothing (`notSponsorRequest`); a new sponsor takes the binding over with one call. The operation
registers nothing: the agent does that with its own token.

## Keeping the account

`removeAgent {agent, account: "keep"}`, `unlinkAccount {agent, account: "keep"}` and `linkAccount {agent, account, oldAccount: "keep"}` leave an
account the module made in place where they otherwise delete it, for example because it is a member of
a team or has tasks. Deleting is refused as long as anything points to the account ([below](#references-from-outside)). (`linkAccount` names it `oldAccount` because `account` is the new one there.)

- In the same operation every token of the account and its open code end, and the account is switched
  off. When either fails, nothing of the operation stays.
- Nothing in the module switches it on again: `linkAccount` refuses a switched-off account and one the
  module made. It counts against its sponsor's 20 until a tenant administrator deletes it.
- Only an account the module made is touched. For any other the parameter changes nothing: it is
  neither deleted nor switched off, and `accountKept` is `null`.
- `accountKept` is the id of the kept account, else `null`. With it come `foreignAssignments`, a list of
  `{assignment, profile}`, and `moreForeignAssignments`. They name the assignments the account holds at
  the agent's room that are not of a profile of the module, read with the caller's own rights;
  `moreForeignAssignments: true` says, without telling which, that there are some the caller cannot
  read, or that the module could not look them up; that never stops the operation. They stay. When the room goes, the kernel ends them only if the module holds what they give;
  otherwise the removal ends as a failed one ([Removing an agent](#removing-an-agent)).
- Any other value of the parameter is refused with `flotte.bad_parameters` before anything is written.
  Calling `removeAgent` again for an agent being removed changes nothing, whatever it names.

```
i3cm op flotte removeAgent --param agent=<agent> --param account=keep
i3cm op flotte linkAccount --param agent=<agent> --param account=<new account> --param oldAccount=keep
```

## Unlinking an account

`unlinkAccount {agent, account?}` leaves an agent as it was before `createAccount`: the agent and its session name no account,
and what the module kept of it (`accountOrigin`, `linkedBy`, the ids of the messaging module, the state of the enrolment, a sealed code)
is forgotten. Every assignment of `flotte:agent` at the agent's room ends.

**The pane rights the module gave the account for this agent's session end too:** an account that may start sessions, as one a tenant administrator made can be, holds
`paneOwner` when it started the session of its own agent. `linkAccount` with another account does the same for the earlier one, also while the session runs. Its rights at other agents
stay, and so does a right somebody gave by hand: a pane profile at the agent's room, or `operator` at the fleet, with which it could start a session there again.

- **An account the module made** ends its tokens and is deleted, or with `account: "keep"` [kept](#keeping-the-account), switched off.
  When something else points to it, nothing is changed (`flotte.account_referenced`).
- **Any other account** stays as it is, active and with its tokens; one of another module is named in `foreignAccount`. **Its token also
  stays in the agent's home** and stays valid: whoever the account belongs to ends it.
- **Refused** while the session runs or starts (`flotte.session_running`: stop it first), while a code is being redeemed
  (`flotte.enroll_pending`; one that still waits is closed), and for an agent being removed (`flotte.agent_removed`).
- **The answer:** `{agent, account, foreignAccount, accountKept}`, with `foreignAssignments` and `moreForeignAssignments` for a kept account;
  `account` is the one unlinked. Without an account it writes nothing and answers `unchanged: true`.

## Unbinding the drone

`unbindDrone {fleet}` ends the drone's assignment and the reference to its account, and sets the fleet `requested`. The agents stay; nothing
starts until a drone is bound again and has registered. The drone's account can then be deleted, or bound to another fleet. To replace a
drone, `bindDrone` with the new one is enough.

- **Sessions that count as running become `exited`** in the same order (`sessionsExited`), and every job that waits is ended: the module hears
  no more of them. **Their programs run on** in the pane host. A drone bound later finds them and reports them.
- **No task says "program ended" for that.** While the fleet is `requested`, and in the first minute after a drone has registered, the task schedules say nothing new of a session that is
  `exited` (no "program ended", no "start failed"); what the agent's task said of the session before stands, and so do all other reasons. After that minute the state counts as usual. When the
  drone finds the program ended, the piece comes with the time the module lost it, not the time it ended. When the pane host knows nothing of the program any more, the drone reports `stopped`,
  and there is no task. The page "Fleets" shows such a session as "State unknown (no drone reports)", also one that had exited before. The kernel's object page, and the list
  of shared sessions for those who do not read the fleet, still show `exited`.
- **An open or claimed enrolment** ends as `failed`: with `stale_key`, as no other drone can open the code, or with `outcome_unknown` when the drone
  had taken it.
- **Refused** while an agent of the fleet is being removed (`flotte.agent_removed`, `params.agent`): only the drone can remove the home. And for
  a retired fleet (`flotte.fleet_retired`), whose drone `retireFleet` took off.
- **The task at a fleet that waits** ("no drone bound since …") comes a day after the unbinding (`waitsSince`), not a day after the fleet was created. A drone bound then has a day of its own to register.
- **Agents with a type of another module** are left as they are and named (`passedOver`); `tick` settles their sessions once the type is off. It does
  the same with a session the old drone reported in the same moment.
- **A removal that begins at the same moment** is not left without its drone: every agent is written in the version read, so one of the two answers `409 version.changed`
  and changes nothing. The page repeats the call by itself.
- **While somebody holds one of the agents or sessions** the operation answers `409 lock.held` and changes nothing; call it again.
- **The answer:** `{fleet, drone, state: "requested", sessionsExited, passedOver}`, `drone` being the account taken off. For a fleet that waits for a drone
  already it answers `unchanged: true`.

The drone itself runs on and [looks for its fleet at growing intervals](../operator/drone.md#a-drone-taken-off-its-fleet).

## Cloning

The types of fleets, agents, sessions and snapshots and the marker types carry `@notClonable`: the kernel clones none of these objects,
for nobody (`409 object.no_clone`), and offers it to nobody. The hook `guard` refuses to create them outside the module's operations
(`flotte.managed`), as before.

## Types of other modules at the module's objects

Whoever may create a type of another module at a room of the fleets could attach it to a fleet, an agent, a session or a
snapshot. Kernel 0.13.0-alpha.4 (read in its source and measured) answers an end of an object by its bare name, in `get` and in
`ends`: when two types of the object have an end of that name, it answers the one of the type whose name sorts first, the
module's name before all, and says nothing of it. An empty end `account` of a type of a module `aaa` hides `Agent.account`: the
agent seems to have no account. Versions up to 0.8.3 then refused `removeAgent`, `createAccount` and `linkAccount` with
`path.ambiguous`, only because they unlinked by the bare name. Their schedules believed it: `tick` emptied `Session.accountId` and
`Agent.accountAssignment`, and `endRights` (since 0.8.0) could end the account's `flotte:agent` at the agent's room.

Since 0.8.4:

- **Nobody attaches such a type.** The hook `guard` on `attach` (phase `before`) at the four types refuses every type of another
  module with `422 flotte.type_refused`, for the module's carrier too. Allowed are the module's own types (their `create` hooks
  decide) with the failure type, and the types of `tasks` at fleets and agents, whose ends have no name of the module's; at a session or a snapshot
  only where a `tasks:Task` from before hangs, so that `tasks` can still mark it. One
  exception: a type of the module whose role the task at the object has. `tasks` from 0.8 on lets that module take its task
  off only while one of its types hangs there. Detaching is never refused.
- **No hook runs** for a type that comes along with another (`@imprintsOn`, or implied by rules), and none ran before the upgrade.
  So the code looks at the types itself wherever it loads one of these objects (`ops/logic/src/foreign.rs`), and refuses with `409
  flotte.foreign_type` when there is one of another module, whatever ends it has: the kernel does not tell the module the ends of a
  type. For that the profile `system` reads `*` at the room `flotte`.
- **A type of a module that is switched off** in the tenant is shown to nobody, but its ends still count. There the id kept in
  `Session.accountId` and the far end `flotteAgent` of the account tell that something is hidden, with the same error and
  empty `params.types`. An agent that names no account is checked against all agent accounts the carrier reads, before
  `removeAgent`, `createAccount` and `linkAccount`. `removeAgent`, `linkAccount` and `issueCode` go on only when the account they end, replace or give a code
  names this agent as its own. So they never end the account of another agent. An account the module did not make is
  never deleted: `account-info` is asked before. `retireFleet` asks for the agents that name the fleet or lie in its room, beside its end `agents`.
- **The names of the types** go to fleet administrators only (`create` on `flotte:AdminRight`). The kernel names a type at an object to nobody who
  may not read it, but the carrier sees them all. Anybody else gets the same error without `params`, with the hint to ask the
  fleet's administration.
- **The refusal does not depend on the kernel's version.** On 0.13.0-beta.1 too it stays as it is, whichever end that kernel answers.
- **Schedules** pass over such an object, an agent whose fleet or session has such a type, and the session of such an agent. They write
  nothing there and count it (`passedOver`); it is no failure. `registerDrone` leaves such agents out and names them (`passedOver`).
- **`overview`** loads. To a fleet administrator it names the types: `foreignTypes` at the fleet or the agent (of the agent and its session), left out where
  there are none. Both pages show it, and offer no action at that agent. A type at a snapshot alone is not named there, and only `removeAgent` refuses for it. For anybody else the carrier is not asked: the agent may
  seem to have no account or no session, or not show at all, and an action at it fails with `flotte.foreign_type`.

**What is left.** At objects of the kernel the module reads four ends: `flotteAgent`, `flotteFleet` and `sponsor` of an account and
`holder` of an assignment. The module cannot refuse a type there. No module known so far has a type with such an end. A hidden `holder` ends no
right that the module's objects name: beside another type at the assignment the holder counts as unknown. A hidden `sponsor` can at most give a task to
nobody or set the mark `sponsorChanged` wrongly; codes and tokens go by what `account-info` says. A hidden `flotteAgent` refuses the removal, and
lets `linkAccount` take an account that another agent has; a hidden `flotteFleet` does the same for `bindDrone`. Of a room the
module reads no end.

A module could also declare a reference to any object (`Ref<AnyObject, …>`). Its far end is then at every object, without a type to see: none for the
hook to refuse, and none to detach. Named like one of the four ends above it does what is said there. Named like an end of the
module's own objects (`account`, `session`, `fleet`, `agent`, `agents`, `drone`, `screen`), it could hide that end at every fleet, agent or session at once. No module known so far does
either. Against this, and against a type of a module that is switched off, only two ends are checked a second time: `Agent.account` (by the account) and the
`agents` of a fleet (by `retireFleet`). Where another end is hidden, operations fail with `flotte.inconsistent` or `flotte.not_bound`, and
schedules may take a drone or a task for missing.

Up to kernel 0.13.0-alpha.4, when the end of such a type is named like one of the module's and really holds a reference, `guard` refuses to end that
reference too (`flotte.managed`), and the type cannot be detached (`integrity.violated`); such a reference cannot be made through the API there, as `guard`
refuses the link as well. On 0.13.0-beta.1 it can be made, without effect, as the operations refuse; there `unlink` and `detach` go together in one order.

## References from outside

A reference protects its
object: the kernel refuses an order that deletes something while a live object outside of what the order deletes still
points to it, with `409 object.referenced`. It looks at the end of the order, after the module's code, so the module
cannot catch the refusal: the whole operation is undone and the caller gets the kernel's error. `params` names the
references whose holder the caller may read (`blockers`, each `{object, type, field, target}` and `transaction` when it
is pending; at most 100), their number (`total`), whether there are others (`more_hidden`) and whether a person's own
settings are among them (`hidden_settings`). `GET /v1/objects/{id}/blockers` lists them for whoever may delete the object.

| Deleted by | What may point there from outside | What happens |
|---|---|---|
| `reportWipe` (asked for already by `removeAgent`): snapshot, session, agent, room | `concerns` of a task elsewhere, `series` and `current` of an occurrence or a series of the task at the agent, any reference of another module | `removeAgent` refuses with `flotte.agent_referenced`, nothing is changed. After `probe: false`, or for a reference made since: the attempt fails with `module refused the report (object.referenced)`; after five it stands in the failure list, and "Try again" goes through once the reference is ended |
| `removeAgent`, `linkAccount`, `unlinkAccount`: the account the module made | `assignees`, `editor`, `escalateTo` and `concerns` of a task, a membership in another module | `flotte.account_referenced`, nothing is changed; end the reference, or [keep the account](#keeping-the-account) |
| the upgrade hook: job objects of 0.4 | any of these | the upgrade ends there anyway, nothing is changed ([Upgrade hook](#upgrade-hook)) |
| a tenant administrator: an account | `Fleet.drone`, `Agent.account`, `Session.account`, and `assignees` of the module's tasks | refused: [let go of it here first](../tenant-admin/module.md#deleting-an-account-that-flotte-uses) |

The references among snapshot, session and agent do not count, as they go together, and neither do the subtasks of a
task at one of them. `removeAgent`, `linkAccount` and `unlinkAccount` unlink `Agent.account` and `Session.account` in the same operation.

**The module asks beforehand.** `removeAgent`, `linkAccount` and `unlinkAccount` ask the kernel with its function `blockers` (a trial that
deletes nothing) what would stand in the way, after every check of the caller's rights and before they write anything (`ops/logic/src/blockers.rs`).

- **Whether** there is anything, the module's own account asks: it knows also of references it cannot read. **What it is,** the answer names only as far as
  the caller reads it, asked again as the caller. `more_hidden: true` says that there are others, or may be. So a caller learns of no object they do not read,
  only that there is one.
- **The errors** `409 flotte.agent_referenced` (`params.agent`) and `409 flotte.account_referenced` (`params.agent`, `params.account`) carry `blockers`, `total`,
  `more_hidden` and `hidden_settings` as the kernel's `object.referenced` does; `total` counts what is named. `params.kernelError` names another reason the kernel
  gave, such as `room.not_empty` for something else that lies in the agent's room, or `object.frozen`. The page tells it in words.
- **`probe: false`** of `removeAgent` goes on all the same. Anybody who may write a task could otherwise hold up a removal by pointing to the agent. The home is
  removed then; the agent stays `removing` and keeps its slot until nothing points to it, and the removal ends in the failure list. The account has a way of its own: `account: "keep"`.
- **An object that somebody holds** (`lock.held`) passes by itself: the operation answers with that error, and the same call goes through later. The kernel says so only when the
  module's account may read what the error names, the holder's account among it. It reads the accounts of people, agents and drones (`read` at the root room).
- **When the reason names something the module cannot read,** the kernel gives `blockers.unavailable` in its place, for a lock as for anything else. The module does not take that for a
  reference: it answers `409 flotte.probe_unavailable` (`params.agent`, for the account `params.account` too, and `params.kernelError`), without a list. Try again in a moment first.
  When it stays so, a tenant administrator may see more; `probe: false` and `account: "keep"` go on as above.
- **A missing right** (`rights.*`) refuses the removal of the agent (`flotte.agent_referenced` with `kernelError`), since that deletion comes only when the home is gone. For the account it
  stops nothing: the deletion is in the same order and tells itself. An object that is not there stops nothing either.
- **A reference made after the question** still meets the kernel's refusal: `object.referenced` for the account, the failure list for the agent.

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
   and no job of the session under way: `flotte.enroll_pending` over an `enroll` that is open
   or claimed, `flotte.job_pending` over any other running job. Over an enrolment that hovers
   (`unknown`, up to 10 minutes after its claim) the new delivery is written and overtakes it. It
   keeps only the sealed form (`sealedCode`, `sealedAt`), sets `enroll: delivered` and writes a
   job `enroll` that names the account it is for (`jobPayload`). Without `sealed` it delivers a
   code still waiting once more (`flotte.no_code` if none is kept or it is older than 60
   minutes). Answer: `{agent, job, seq, enroll: "delivered"}`.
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
| `linkAccount` with another account closes an open job | `failed`, `rejected` | starts again at `none` | goes |
| the answer to the drone's claim got lost | `failed`, `not_delivered` | `failed`, `not_delivered` | kept |
| `removeAgent` ends an open job | `expired` | the agent is removed | goes |

A kept code is delivered again with `deliverCode {agent}` (the page's "Deliver again"); after any
other failure the sponsor issues a new code. A late report (below) never keeps a code: the schedule
has dropped it already, whatever the report says. A report on a job the schedule set `unknown` is still
taken up to 10 minutes after the claim; it writes the agent only while the agent is active and
still bound to the account the job was for. A report on a delivery that a newer one has replaced
carries the old number and gets `flotte.job_closed`; it changes nothing.

## Upgrade hook

The hook `upgrade` runs the operation `migrate` (`hookOnly`) as the module's carrier when the
kernel upgrades the module in a tenant. It works in sections of at most 10 orders (it answers
`{"more": true, "state": {"after", "counts"}}` and the kernel calls it again with that state). Steps
1 to 3 find their work afresh each time; step 4 walks the sessions in the order of their ids,
`after` being the last one done. A section may run twice, and a second run changes no data.
An upgrade from a version before 0.6.0 gives every session a new version, also where it moves
nothing, when the kernel lacks the fixes of 0.12.10 (0.13.0-alpha.1 does): there unlinking an empty
end counts as a write. A kernel with them gives no version there; it asks for `read` on the object
of every `unlink` with `end`, which the module's carrier has. An upgrade from 0.6.0 or
later (`from`, which the kernel gives the hook) writes only sessions with an old end that still
shows an account, so normally none.

1. Every object that carries `flotte:Job` and is not a session is deleted: the job objects of
   0.4. Nothing is carried over. This is required, not tidying: `flotte:Job` now needs a session
   as its host, and the kernel would report the old objects as unmet for good. On kernel 0.13.0-beta.1
   this step fails with `rights.denied`, and nothing is changed: a type with `@requires` does not count for the right to delete an
   object, and these carry no other. So 0.4 is upgraded before the kernel
   ([release notes](../release-notes/0.8.4.md#from-04-on-kernel-0130-beta1)).
2. What the old jobs leave is settled as the schedule would have settled it, only where the
   session carries no job part yet: a session `starting` is set `stopped`; an agent at
   `enroll: delivered` becomes `failed` with
   `drone_timeout`, its sealed code goes. Then every agent being removed gets its removal:
   - a job `wipe`: `flotte:WipeJob` takes its place, with `wipeRequestedAt` and `wipeRequester` from
     the job, also when it is `done`. The drone then asks the pane host again, which no longer knows
     the agent, and reports the removal. The hook deletes no agent itself: a refusal the kernel gives at the
     end of the order would end the whole upgrade, while a refused report stands in the failure list. The agent
     stays until a drone of 0.7.0 or later reports for its fleet, which step 3 stops when its drone is older. A fleet
     without one shows it: the agent gets the task "removal waiting since …";
   - any other job, or none: a job under way ends as `expired`, and `flotte:WipeJob` is attached
     with the time of the upgrade and no requester;
   - `flotte:WipeJob` hangs there already: nothing is written, in step 4 neither. The texts of step 4
     come in the same order as the new part.
3. Every fleet that is `running` with a `droneVersion` below the oldest drone that speaks the
   module's protocol (0.7.0) is set `stopped`; every other fleet and its sessions run on.
   `registerDrone` of a newer drone sets it `running` again; the drone does that at its start and, when it ran before the upgrade, at its
   next reconcile.
4. In every session the references of 0.5 that only noted who did something become texts:
   `startedBy` → `starter`, `jobRequestedBy` → `jobRequester`, `screenRequestedBy` →
   `screenRequester`, one order per session. Each of these ends is unlinked, also one that shows no
   account: the carrier may be unable to read the account it names. The id of such an account is
   not carried over, except a starter's while the session keeps its `holders`: the starter is
   their `owner`. Frozen accounts do not matter: the reference belongs to the session. No
   reference of these three is left afterwards.
5. No task is attached here; the first runs of the task schedules do that.

The answer names the counts over all sections: `{deletedJobs, sessionsStopped, enrolmentsFailed,
wipesMoved, wipesAdded, fleetsStopped, accountIdsMoved, removingWithoutSession,
removingInconsistent}`.
`removingWithoutSession` counts agents being removed that have no session; there should be none,
and nothing is written for them. `removingInconsistent` counts those passed over because session,
fleet or room is not as the module built it; an error of the kernel (a conflict, a time limit) still ends the
upgrade. `Fleet.requestedAt`, `Fleet.boundBy` and `Agent.codeAt` stay empty on what was
made before 0.5.0: an empty `requestedAt` counts as older than 24 hours while `waitsSince` is empty too, an empty `codeAt` as
older than 60 minutes, and a task at such a fleet names no assignee until `bindDrone` is called
again.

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
