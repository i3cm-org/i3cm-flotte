# The module `flotte`: profiles and rights

> **Version 0.9.0, before 1.0.** The module needs kernel 0.13.0-beta.1 or later with the
> features `module-transactions`, `pane-typed` and `blockers`
> ([installing the module](../operator/module-install.md)), and the module `tasks`
> 0.7.0-alpha.11 or newer. What changed, and how to upgrade:
> [../release-notes/0.9.0.md](../release-notes/0.9.0.md) (from 0.8.4),
> [../release-notes/0.8.4.md](../release-notes/0.8.4.md) (from 0.8.3),
> [../release-notes/0.8.3.md](../release-notes/0.8.3.md) (from 0.8.2),
> [../release-notes/0.8.2.md](../release-notes/0.8.2.md) (from 0.8.1),
> [../release-notes/0.8.1.md](../release-notes/0.8.1.md) (from 0.8.0),
> [../release-notes/0.8.0.md](../release-notes/0.8.0.md) (from 0.7).

This page is for tenant administrators and fleet administrators: who sees fleets, who starts
sessions, who sees a pane and types into it.

| Page | Content |
|---|---|
| this page | profiles, who may do what, passing a pane on, tasks, schedules, failed removals, what is kept of an input, pages, agent accounts, delivering codes |
| [../developer/module.md](../developer/module.md) | types and operations |
| [../operator/drone.md](../operator/drone.md) | running the fleet's drone |

## Profiles

| Profile | Assigned | At | Gives |
|---|---|---|---|
| `flotte:fleetAdmin` | by a tenant administrator, to people | the room `flotte` | sees every fleet; creates and retires fleets, binds drones, adds and removes agents, makes or links their accounts and issues codes for the accounts it sponsors; reads and works on the module's tasks |
| `flotte:fleetOperator` | to people | a fleet's room, or the room `flotte` for every fleet | as viewer; reads and works on the module's tasks ([Tasks](#tasks)). Starts nothing and types nothing: give it together with `operator` or `fleetAdmin` |
| `flotte:failureAdmin` | by a tenant administrator, to people | **the root room** | sees failed removals of agents in the kernel's failure list and tries them again ([Failed removals](#failed-removals)); nothing else. Assigned at the room `flotte` it does nothing |
| `flotte:viewer` | to people (page "Profiles of flotte") | a fleet's room | sees the fleet, its agents and their sessions' states, not the panes |
| `flotte:operator` | to people | a fleet's room | as viewer; starts and stops sessions |
| `flotte:paneOwner` | by the module, to whoever started a session | the agent's room, for that run | reads the snapshot and the session's jobs, types, stops, passes the pane on |
| `flotte:paneWriter`, `flotte:paneViewer` | by the module, through "Share" | the agent's room | reads the snapshot (the writer also the session's jobs), types (writer only) |
| `flotte:drone` | by the module, to the bound drone account | the fleet's room | the drone's operations |
| `flotte:agent` | by the module, to the agent's own account (`createAccount`, `linkAccount`; for an account of another module only at its sponsor's request) | the agent's room | reads its session and registers its pane; every other write is refused |

Apart from `failureAdmin`, which resolves failures, no profile of the module lets anyone grant,
delete or freeze its objects, and no one but the
module writes them, with two exceptions: whoever holds `write` on `tasks:Task` works on the task at
an agent or fleet ([Tasks](#tasks)), and the agent's own account links its own session to itself
(registering its pane). Not even a tenant administrator can make that link for it. `paneOwner`
and `paneWriter` hold `write` on the session only because the kernel's input route asks for it; a
write of their own there is refused (`flotte.managed`). They read its two job parts and do not
write them. No profile of the module gives `history` on the job parts.

`fleetAdmin` alone is not enough to name accounts: the module checks that the fleet administrator
can see the account named, with the kernel's rights.

- **Binding a drone** (`bindDrone`) needs the right to read the drone account
  (`base:DroneAccount`), besides `fleetAdmin`.
- **Linking an agent account** (`linkAccount`) needs the right to read that agent account
  (`base:AgentAccount`). An account another module made is linked only by its sponsor, who
  therefore needs `fleetAdmin` too (see [Agent accounts of other modules](#agent-accounts-of-other-modules)).
- **Adding an agent** (`addAgent`) needs no account; its start profile must be one the fleet's
  drone reported, so the drone has to have started once after binding.

Give fleet administrators a kernel profile that reads these accounts where they lie; without it
both operations answer `flotte.bad_drone` or `flotte.bad_account`, which never say why.

## Who sees and types into a pane

- **Seeing the state** of a session needs `viewer`, `operator`, `fleetOperator` or `fleetAdmin`
  at the fleet.
- **Seeing the pane** (the snapshot) needs a pane profile at the agent's room. A fleet
  administrator or an operator without one reads in the detail that the right is missing.
- **Finding it.** The search in the frame's header finds fleets and agents by name, a search over all types also sessions,
  by the name of their agent; each only for whoever may read it. The word for a fleet finds them all in the language of the tenant's search configuration
  ("Flotte" with the kernel's default, not "fleet"). The text of a snapshot is not in the search index. The
  kernel's `grep` finds it for whoever may see the pane.
- **Typing** needs `paneOwner` or `paneWriter`, and a token of the caller's own: typing goes only
  through the command line, `i3cm sendkeys <account-id> [--enter] [--] <input>|-` (with `-` the
  input comes from standard input and stays out of the shell history). The kernel refuses input
  with the browser's session (`pane.token_required`). The page "Fleets" shows the snapshot only;
  to whoever may type it shows the command lines to copy, with the agent account's id and never a
  token. The kernel accepts at most 1,024 characters, the module no control characters; the drone
  types the input only within 30 s of the request.
- **Whoever starts a session** holds `paneOwner` for that run. When somebody stops the session, every
  pane profile of the run ends; when the program merely exits, they stay until the next stop or
  start. They stay as well when the session is `stopped` without a stop: its pane host was stopped or replaced, or
  the start failed. A stopped session cannot be stopped again, so the next start ends them. `unsharePane` ends a
  shared right before that, but not the right of whoever started the session. Until then whoever may share the pane
  sees them at the session, and typing is refused (`flotte.session_not_running`): nothing runs.
- **Passing a pane on:** the holder of `paneOwner`, if a person, shares it with other people, to
  read or to write (mode `read` or `write`), and ends the sharing again. Agent accounts cannot
  receive a share. Someone who holds only a pane profile sees the shared session on the page
  "Fleets" in a list of its own, without the fleet.
- **A pane right given by hand.** The pane profiles are meant for the module alone. When a tenant
  administrator assigns one by hand at an agent's room, it acts until a tenant administrator ends it:
  no stop and no end of a share does. The page lists it for tenant administrators at the session,
  marked as assigned by hand. One assigned at the fleet's room or at a room above it, up to the root
  room, acts at every agent below, and the page does not list it: look for it in `GET /v1/assignments`.
- **An agent profile given by hand.** `linkAccount` and `removeAgent` end every assignment of
  `flotte:agent` at the agent's room, also one assigned by hand; `endRights` ends only those the module made.
- **The pane needs a registered agent account:** the kernel's pane routes find a session by its
  agent account, and only when the agent made that link itself. Without an account the detail
  says so; without a registration it says "not registered" and shows no pane.

- **Typing needs a kernel with the feature `pane-typed`;** a kernel without it refuses to install
  this version. With the feature, a part of another module on a session (a task, for example) no longer stops anyone from typing.

## What is kept of an input

**Do not type secrets into a pane.** The page says so next to the command lines: "Do not type
secrets: input is kept in earlier versions of the session."

- **The audit trail.** The kernel, from v0.13.0-alpha.2 on, writes a line for every
  input of its pane route (`pane.keys`): who typed, when, how many characters
  and whether Enter followed, not the text.
  Lines a kernel before v0.13.0-alpha.2 wrote keep the input word for word, and so does every backup that has them:
  what was typed there and is secret counts as disclosed. Replace it.
- **Object versions, and with them the backup.** The input travels to the drone on the session's job part. The module
  empties it as soon as the drone claims the job (and whenever the job ends without a claim), and
  keeps only its length and time. Each write of the session makes a version, so the input stays
  in earlier versions of the session for as long as the session exists; the module cannot delete
  versions. The kernel shows a part's attributes in earlier versions only to whoever reads the
  part type (`flotte:Job`) and also holds `history` on it. No profile of the module gives
  `history` there; a tenant administrator with every right has it.
- **No stored answer.** The answer of `claimJob` hands the input to the drone, and the kernel does
  not keep it. When that answer gets lost, the input is with nobody: the job fails with
  `not_delivered`, and the page says that the input was possibly not typed. Look at the pane before
  you type it again.
- **Where there is another way, use it:** a redemption code goes sealed through "Deliver"
  ([Delivering a code](#delivering-a-code)), never through the pane.
- **Who sees that something was typed.** Everyone who reads a session can wait on the module's
  filters and so see when a job or a snapshot of that session opens, never what it is.

## Tasks

What a person must do at a fleet stands in the task list of the module `tasks`. The module
attaches a task to the **agent** or the **fleet** concerned while a reason holds, and takes it
off when the last reason is gone. There is one task per agent and one per fleet; a session never
carries one, what it needs stands at its agent. The named filter `flotte:fleetTasks` lists the
module's open tasks.

**The subject** is one English line of at most 200 characters: `Fleet <fleet>, agent <agent>: `
or `Fleet <fleet>: `, then one piece per reason, joined by `; `. Times are UTC to the minute.

```
Fleet build, agent alice: waits at a trust prompt since 2026-12-20T10:15Z
Fleet build, agent alice: account off; token ends 2027-01-03
Fleet build: the drone does not answer since 2026-12-20T10:15Z
```

| At | Piece of the subject | When | It goes when |
|---|---|---|---|
| agent | `waits at a trust prompt since <time>` | the session has waited at a trust prompt for 60 s | someone answers in the pane, or the session is stopped |
| agent | `waits for a sign-in since <time>` | the session has waited for a sign-in for 60 s | as above |
| agent | `program ended <time>` | the program in the pane ended 60 s ago; not while the fleet has no registered drone, as nobody knows then ([Unbinding a drone](#deleting-an-account-that-flotte-uses)) | the session is started or stopped |
| agent | `start failed <time>` | the last start failed or the drone never took it | the next job of the session, or a day later |
| agent | `pane not registered` | the session has run for 10 minutes and the agent's account has not registered its pane | the agent registers (it needs its token and a new start), or the session stops |
| agent | `account off` | the agent's account is switched off | it is switched on again, or another account is bound |
| agent | `enrolment failed` | a delivered code was not redeemed, or the token was written but joining failed | a new delivery |
| agent | `waker stale` | the agent's waker is not the fleet's drone | the sponsor calls `linkAccount` again |
| agent | `sponsor changed` | the sponsor of an account of another module is no longer whoever linked it | the new sponsor calls `linkAccount` |
| agent | `code retried` | a used code of the account was tried again: it may have reached someone else | stop the agent, issue a new code, enroll again |
| agent | `no token` | the account has no valid token, and the last code is older than 60 minutes | a code is redeemed, or a new code is issued |
| agent | `token ends <date>` | the token ends within 14 days | a new code is redeemed |
| agent | `profile ended` | the account's assignment of `flotte:agent` ended outside the module | `linkAccount` again |
| agent being removed | `removal waiting since <time>` | the drone has not removed the agent's home for 30 minutes, and no failure says why: it does not run, is paused, does not reach the kernel, or ends during each removal ([../operator/drone.md](../operator/drone.md#removing-an-agents-home)) | the agent is gone, or the removal stands in the failure list ([Failed removals](#failed-removals)) |
| agent being removed | `the order to remove it is missing, an administrator must check the agent` | nothing tells the drone to remove the agent, and the module cannot add it: the agent's session is gone or the module does not read it any more, or the schedule `tick` rests | the order is there again, or the agent is gone ([Failed removals](#failed-removals)) |
| fleet | `the drone does not answer since <time>` | a job of the fleet timed out because the drone never took it | the drone's next call |
| fleet | `not started since <time>` (or `not started`) | the drone was bound more than 24 hours ago and has not registered since, or the fleet was created so long ago and no drone was ever bound; the time is that of the binding or the creation | the drone registers, another is bound, or the fleet is retired |
| fleet | `no drone bound since <time>` | the drone was unbound more than 24 hours ago and none was bound since: a reminder, as nothing of the fleet can start | a drone is bound, or the fleet is retired |

`code retried`, `no token` and `token ends` exist only for accounts the module made
(`createAccount`): the kernel answers an account's state only to the module that made it. A code
a tenant administrator issues in the kernel, past `issueCode`, is not known to the module: `no
token` may then appear while that code is still valid. With very long names and many reasons the
names of fleet and agent are shortened in the subject (to 16, then to 8 characters); the pieces
stay whole.

**A subject carries** the names of fleet and agent, the reasons and their times, and nothing
else: no input, no snapshot, no code, no token, no account's id. Everyone who reads tasks at the
fleet's rooms reads these names, also holders of profiles of the tasks module who hold no
profile of this module.

**The role** of every such task is `flotte:fleetOperator`. **The assignee** is set when the task
is attached:

| Task at | Assignee |
|---|---|
| an agent, while a reason of its session holds (prompt, sign-in, ended program, failed start, pane not registered) | whoever started the session, if that is a person whose account still exists, is not switched off and can be read by the module; otherwise as in the next line |
| an agent, otherwise | the sponsor of the agent's account; if the module cannot read the sponsor or the sponsor is switched off, whoever linked the account; if that account is gone or switched off too, nobody (the role alone) |
| a fleet | whoever bound the drone (`bindDrone`), while that account is switched on; none for a fleet bound before 0.5.0, until the drone is bound again, and none while no drone is bound |

A task has one assignee for all its reasons: while a trust prompt is open, "account off" goes to
the starter too. When the wished assignee changes (a session reason comes or goes, the sponsor
changes), the module replaces the assignee only if the task names exactly one and that one is an
account the module put there. What people entered (a second assignee, another one) stays. At a
fleet the assignee is not changed later.

**Who sees a task.** Being named as assignee gives no right. A task is read by holders of
`fleetOperator` or `fleetAdmin` at that room, and by whoever reads tasks there through a profile
of the tasks module. `operator` and the pane profiles give no right on tasks: **give
`fleetOperator` to everyone who starts sessions and shall see the tasks that follow.**

**Working on a task.** Nobody ticks it off: the tasks module refuses `done` and `cancelled` for a
task with a role. It disappears when its reason is gone, so act on the fleet, not on the task.
People may set it `in_progress` or `waiting`, name an editor or further assignees and write
notes into `description`; the module leaves all of that and never writes `description`. A
subject changed by hand is written anew at the next run. The module does not touch a task of
another role (or of none) that someone else attached to an agent or fleet, a task with a parent
or subtasks, or a recurring one; it then writes no task of its own there.

**When they appear.** The pages show a state at once ("Needs attention", the warnings per
agent). The task follows within about a minute; `code retried`, `no token` and `token ends`
within about an hour. The pages "Fleets" and "Manage fleets" show a mark "Task" with the
subject at the agent or fleet, to whoever reads the task.

## Failed removals

An agent is gone only once its drone has removed the agent's home. When that has failed five times
(about 15 minutes), the removal stands in the **failure list of the kernel**, under the context
`flotte:jobs`. It is not a task: nothing in the fleet's rooms helps, someone must look at the
drone's or the pane host's trouble and then say "Try again".

- **Who may:** holders of `flotte:failureAdmin` **at the root room**, and tenant administrators.
  The kernel looks at the right on failures at the root room only, so the profile does nothing
  when it is assigned at the room `flotte`, and `fleetAdmin` never gives it. Whoever follows the
  hint without the profile sees an empty list.
- **What fleet administrators see:** the page "Manage fleets" shows at the agent since when it is
  being removed, that the removal does not get on, or that it failed, with the time, the number of
  attempts and the message. It has no button and reads the same for everyone.
- **"Try again" works as often as the removal fails.** Only kernel 0.13.0-alpha.1 lost a removal from
  the list that failed again after a "Try again"; 0.13.0-alpha.2 lists it again from its first start
  on ([release notes](../release-notes/0.8.0.md)).
- **Discarding is refused** (`flotte.wipe_required`): the home would stay on the fleet, and the
  agent would hang in `removing` for good. Removing the agent once more writes nothing.
- **Something that points to the agent can keep it.** `removeAgent` looks for that first and removes nothing while there is
  something ([before a removal](#before-an-agent-or-an-account-goes)). It is left for what was made after that, or for an agent removed anyway. Nothing is deleted while something else
  points to it, for example a task elsewhere that concerns the agent, its session, its snapshot or its room, or an
  occurrence of a recurring task at the agent. The removal then fails with `module refused the report
  (object.referenced)`. The home is gone by then; everything else is still there. A tenant administrator finds the
  reference with `GET /v1/objects/<id>/blockers`, asked for the agent, its session and its snapshot; leave out what these
  have among themselves. For the room the kernel gives no list while they lie in it (`room.not_empty`): if the three show
  nothing, look for a task that concerns the room. Whoever may write the object named there ends the reference, or deletes that object. Then
  "Try again". An agent whose home is gone cannot be brought back.
  `hidden_settings: true` in the answer means that a person's own settings point there: only that person can change them.
- **A task of another module can keep it as well.** When a task with the role of another module hangs at the agent, its session,
  its snapshot or its room, `tasks` from 0.8 on lets only that module take it off. The removal then fails with
  `module refused the report (tasks.part_reserved)`; the home is gone by then, everything else is still there. The role of the task
  names the module (`<module>:<role>`). Settle there what the task is about, so that the module takes it off, then "Try again". flotte never
  deletes such a task with the agent, also on a kernel that would allow it.
- **A type of another module can keep it too** (`module refused the report (flotte.foreign_type)`): take it off as
  [below](#types-of-other-modules-at-fleets-and-agents), then "Try again".
- **An assignment made by hand can keep an agent.** When somebody assigned at the agent's room a
  profile with rights the module does not hold itself, the kernel refuses to delete the room, and
  the removal fails with `module refused the report (grant.beyond_own)`, from a drone before 0.8.1
  without the reason in brackets. The home is gone by then. End that assignment
  (whoever made it, or a tenant administrator), then "Try again".
- **When the order itself is missing,** nothing stands in the failure list and "Try again" does not
  help. The agent carries a task, and "Manage fleets" says so. If `tick` rests, resume it
  ([Schedules](#schedules)). Otherwise the session was deleted or moved past the module: a tenant
  administrator undoes that, and `tick` adds the order within a minute.
- The list shows the message and technical details, never the agent's name to someone who does not
  read the session.

## Before an agent or an account goes

The kernel deletes nothing while something else points to it. So `removeAgent`, `linkAccount` and `unlinkAccount` ask first, and change
nothing when they find something. The page names it as far as you may read it, and says so when there is, or may be, more.

- **Something points to the agent,** its session, its snapshot or its room, or lies in its room (`flotte.agent_referenced`): for example a task
  elsewhere that concerns the agent. End that where it is, then remove the agent. A tenant administrator sees more of it than you may.
- **It cannot be checked right now** (`flotte.probe_unavailable`): mostly somebody works on the agent at this moment. Try again shortly. When it stays so, a tenant administrator can look
  for what is in the way.
- **Remove anyway:** the page offers it and asks once more, on the command line it is `--param probe=false`. Use it when the home and its token must go now, or when
  somebody holds up the removal on purpose. The home is gone for good, but the agent stays "being removed" and keeps its slot, until nothing points to it any more and
  someone says "Try again" ([Failed removals](#failed-removals)).
- **Something points to the account** (`flotte.account_referenced`): end that first, or keep the account, switched off.

```
i3cm op flotte removeAgent --param agent=<agent-id> --param account=keep --param probe=false
```

## Types of other modules at fleets and agents

A type of another module attached to a fleet, an agent, a session or a snapshot may hide what that object points to, for
example the agent's account ([why](../developer/module.md#types-of-other-modules-at-the-modules-objects)). From 0.8.4 on nobody can attach
one (`flotte.type_refused`), except the types of `tasks` at fleets and agents, and beside a task that hangs at a session or a snapshot from before. One that hangs there from before stays. Until it is off, every
operation at that object refuses with `flotte.foreign_type`, stopping the agent and showing its pane included. At a fleet this
holds for all its agents. At a snapshot only the removal of the agent refuses. The schedules leave the object alone. An agent that runs goes on running. 
Whoever does not administer the fleets gets the error without the names of the types.

**Find them.** After the upgrade both pages name the types at the agent or the fleet, to fleet administrators; one at a snapshot they do not name. Before it, a tenant administrator reads
the fleets, the agents and their sessions and snapshots (`GET /v1/objects/<id>`): `types` should name only types that begin with
`flotte:` or `tasks:`. Do this before the upgrade, and remove no agent and make no account for one that carries another type.

**Take them off.** If a task with a role of that other module hangs there too, let that module take its task off first: `tasks` from 0.8 on
allows it that only while its type is there. Then a tenant administrator, or whoever else may delete the type there, orders
`POST /v1/orders` with `{"ops": [{"op": "detach", "id": "<object>", "type": "<module>:<Type>"}]}`. If the kernel refuses that with `integrity.violated`, the type holds a
reference: put `{"op": "unlink", "reference": "<module>:<Type>.<end>", "id": "<object>", "end": "<end>"}` before the `detach` in the same `ops`. What the type itself held at that
object is gone then. When the error names no type, it belongs to a module that is switched off in the tenant: switch that module on first.

**Look for what went wrong before.** While the type hid an agent's account, the schedules of versions up to 0.8.3 took the agent for one
whose account was deleted. They forgot the account's id and could end its profile `flotte:agent` at the agent. Once the type is off, "Manage fleets"
says at such an agent that the profile ended. Link the account again (`linkAccount`); an account flotte made itself cannot be linked
again: remove that agent and add it anew.

## Schedules

The module runs four schedules as its own account. The kernel lists them as generators named
`schedule:<operation>`.

| Schedule | When | Does |
|---|---|---|
| `tick` | every minute | ages jobs, closes what the drone never took or never reported, takes ended jobs off after a day, sees to it that every agent being removed has its removal waiting for the drone, keeps the account marks on agents |
| `syncTasks` | every minute | attaches, updates and takes off the tasks, from what the module itself keeps |
| `syncAccountTasks` | every hour at minute 30 | the same for agents whose account the module made, with the account's state from the kernel (code tried again, tokens) |
| `endRights` | every minute | ends rights an earlier version left behind, those of one session, agent or fleet a run; with none left it only reads |

The two task schedules are apart from `tick` on purpose: when the tasks module refuses a write,
only that one task waits. (Where a task already hangs at an agent or fleet, the
kernel asks the tasks module about the fleet's own writes there too; a tasks module that refuses
those holds them up.) `endRights` is apart because the kernel ends assignments only in an order of
their own. Each session, agent and fleet is
written by itself: one that somebody holds this moment waits for the next run, and one that fails
holds up no other.

**When one of them keeps failing,** the schedule goes on. After five minutes the pages "Fleets" and
"Manage fleets" show at the fleet `Schedule <op> cannot write <agent>: <error>, for <time>`, to
everyone who sees the fleet; it goes when the write works again. `The schedule of this fleet is
behind` means that a job should have ended at least five minutes ago: the schedule rests, or it cannot
write that session. A tenant administrator finds the answers of the last runs in
`GET /v1/generators/<id>` (`created.result`): `deferred` (waits for the next run), `failed`,
`firstError` (the first error id) and `noteFailed` (a fleet that could not be marked). `endRights` answers `rightsEnded`,
`objectsLeft` (how many sessions, agents and fleets still have such rights) and `rightsError` (why it could
not read them).

**When `endRights` cannot end a right.** The pages do not name it.

- Someone keeps a lock on the session, agent, fleet or assignment: the kernel does not count the run as
  failed and writes no answer of it (`runs` has a gap for that minute). It is tried again, and the others end
  meanwhile.
- The kernel or a module refuses it for another reason: the run fails, with the error in `runs`. After
  three failures in a row the schedule rests, and then **the other rights left behind stay too**, until a
  tenant administrator removes the cause and resumes it. No right in use ends by this, and jobs age all the same.
- `rightsError: "too_slow"`: on a very large installation reading takes so long that no time is left for an
  order. The schedule then ends nothing, and does not rest; if reading takes over ten seconds, the
  runs fail with `module.timeout`, and it rests.

The script `leftovers.sh` in the [release notes of 0.8.0](../release-notes/0.8.0.md#finding-rights-left-behind)
lists what is left. `unsharePane` for the person, or the next start or stop of the session, ends
pane rights without the schedule.

**A resting schedule.** After three failed runs in a row the kernel lets a schedule rest. A run fails
as a whole when it can begin nothing (`flotte.schedule_slow`: reading takes too long), or when nothing
works and no fleet can be marked (`flotte.schedule_failed`); `endRights` when it cannot end the
right it took (above). Only a
tenant administrator resumes it; the module cannot. While `tick` rests, jobs do not age; while a task schedule rests, tasks neither appear nor disappear; while
`endRights` rests, rights left behind stay.

- **Seeing it:** the page "Manage fleets" shows a warning to fleet administrators, with the
  schedule's name and the generator's id: `Schedule <op> is resting after repeated failures. A
  tenant administrator resumes it (POST /v1/generators/<id>/resume).` A tenant administrator
  without a profile of the module finds the kernel's notice with `GET /v1/generators/notices`.
- **Resuming it:** a tenant administrator calls `POST /v1/generators/<id>/resume`, after the
  cause is removed (for example the module's account was switched off). The error is in `notice` and
  `runs` of `GET /v1/generators/<id>`.

### Size of an installation

**No number of agents is known to be safe.** The schedules read all agents, and the kernel gives a call ten seconds. With
170 agents on one installation about every third run of `tick` that was looked at failed (13 of 37, 0.8.2 and
0.8.3 together), and once it came to rest; in an earlier test with 174 agents none had failed. With 302 about half
failed. With 0.8.4 and about 170 agents all 15 runs succeeded on a quiet computer, and 4 of 5 failed while other tests ran on it. With about 10 agents, on kernel 0.13.0-beta.1, all 15 runs succeeded; sizes in between were not measured. It depends on the computer and how busy it is. The schedules set the
limit, not the pages: with 302 agents the overview took a tenant administrator about three seconds, measured
again with 314 agents about five ([figures](../release-notes/0.8.2.md#known-limits)).

What it means: a single failed run costs a minute, as the next one does the work. Only three failures in a row
stop a schedule. What you notice:

- `tick` leaves objects for later runs (`deferred`), in the test already with 174 agents.
- `tick` fails with `flotte.schedule_slow`, and rests after three failed runs in a row. Jobs do not age then: one the drone
  never took or never reported stays open, and an agent being removed whose order is missing does not get it.
  Sessions go on, and so does what the drone claims and reports.
- `syncTasks` and `syncAccountTasks` fail in the same way. With 170 and with 302 agents `syncTasks` ran while no task was
  due; with 313 agents and two tasks due most of its runs failed.
- `endRights` ends nothing and answers `rightsError: "too_slow"` (above). The kernel does not count that as a failure:
  the schedule does not rest and no page warns. Look at the answers of its last runs.

What to do:

1. Look at "Manage fleets" regularly, or at `GET /v1/generators/notices`: a resting schedule stands there.
2. Resume it: `POST /v1/generators/<id>/resume`, as a tenant administrator (above). Nothing is lost; the next run that
   works catches up.
3. If it rests again, reading takes too long: take load off the computer or give it a faster one, remove agents nobody
   needs, or spread the fleets over several installations.

### An older `tasks`

**"tasks too old".** The module installs only next to a `tasks` that knows the attribute `role`: with
an older one, such as the 0.6.0 bundled with kernel 0.12.8, the kernel refuses the package with
`path.unknown_attribute` and keeps the version of flotte it has. As a second line, a running
module that meets a `tasks` without `role` lets its task schedules write nothing, and the page
"Manage fleets" shows `tasks too old: tasks 0.7.0-alpha.11 or newer is required`. Install `tasks`
0.7.0-alpha.11 or newer. A `tasks` that knows `role` but is older than that is not detected.

## Pages

| Page | Level | Shown to |
|---|---|---|
| Fleets (`flotte/main`) | work | holders of any profile for people of the module (`viewer`, `operator`, `fleetAdmin`, `fleetOperator`, the pane profiles) |
| Manage fleets (`flotte/fleets`) | module administration | `fleetAdmin` and tenant administrators (whoever may create and retire fleets); the kernel's frame opens it under "Administration" |

Both read their data every 15 seconds, but not while the browser tab is hidden; shown again, they read at once.
They also wait while something you typed or chose, or a question, is open. After a minute a line at the top says from
when the page is; it goes with the next reading.

Who holds `viewer` and `operator` per fleet is managed on the kernel's generic page "Profiles of
flotte".

**"Delete…" on the kernel's object page.** From v0.13.0-alpha.3 on the kernel offers it at a fleet, an
agent and a session too. The module refuses it (`flotte.managed`): use "Remove" at the agent or "Retire" at
the fleet, on the page "Manage fleets". The kernel refuses to delete the room of an agent while something
lies in it (`room.not_empty`). The account of an agent can be deleted there: nobody can type at the
agent then until it has a new one (see "An account deleted outside the module" under
[Agent accounts](#agent-accounts)).

## Agent accounts

Each agent gets an account of its own, so that its pane can be found and that it acts with its
own rights.

- **Making one:** `createAccount` makes the account in the fleet's room `_accounts`, named
  `<fleet>/<agent>`; whoever calls it becomes its sponsor. It needs a token of the caller's own
  (the command line, not the browser): the page "Manage fleets" shows the line to copy. One person
  sponsors at most 20 agent accounts of the module, which is why a fleet has at most 20 slots.
  Switched-off accounts count against the 20, deleted ones do not: removing an agent deletes its
  account, so the limit is on agents at the same time, not over a lifetime.
- **A code for the agent:** the sponsor calls `issueCode` (again with a token of their own) and
  gets a code, valid for 60 minutes and once. **A new code ends the agent's current token at
  once:** `issueCode` ends every token and the open code of the account before it issues the code;
  the answer says how many tokens ended (`revoked`). While the agent's session runs, `issueCode`
  refuses with `flotte.session_running` and nothing ends; stop the agent first. Anyone else who
  can see the agent gets `flotte.not_sponsor`, and nothing ends either; an account the module did
  not make gets `flotte.foreign_account`, whose hint says where its code comes from: the tenant
  administrator who made it, or the module that made it.
  In an emergency
  (a lost or stolen token while the agent runs) `force=true` passes the lock: the running agent
  then loses its access to the kernel at once, until the new code is redeemed. The code reaches
  the agent either delivered from the page ([Delivering a code](#delivering-a-code)) or entered by
  whoever runs the fleet with `i3cm-flotte-enroll`; the agent's next start registers its pane. The
  answer of `issueCode` is the code: keep it out of files and the shell history. If the answer
  gets lost, the old token has ended all the same: simply issue a new code.
- **The lines to copy** run with the kernel's command line `i3cm op` and the caller's own stored
  token:

  ```sh
  i3cm op flotte createAccount --param agent=<agent-id>
  i3cm op flotte issueCode --param agent=<agent-id>
  i3cm op flotte issueCode --param agent=<agent-id> --param force=true   # emergency only
  ```

  The page "Manage fleets" shows these lines per agent. `i3cm op` prints the answer as JSON on
  standard output only; on an error it exits with 2 and prints the kernel's error id.
- **What the page shows per agent** (to a fleet administrator who is the account's sponsor; the
  kernel answers the account's state only to its sponsor). The account itself, in the room
  `_accounts`, is read only by the account, the module and a tenant administrator, not by its
  sponsor; the sponsor sees its state through the module: whether the account is switched off,
  when the token ends (with a warning 14 days ahead), when the code was redeemed, how often a used
  code was tried again (more than 0 means the code reached someone else: stop the agent, issue a
  new code, enroll again), and whether the agent has registered its pane.
- **Renewing:** the token lives 90 days; renew it the same way, with the agent stopped. The new
  code ends the old token at once; until the new code is redeemed the agent has no token. A token
  that was discarded or lost on enrolment (exit codes 5 and 8) or stolen ends with the next code,
  at the latest when the agent is removed.
- **An existing account:** `linkAccount` takes an active agent account a tenant administrator made,
  or one another module made (only at its sponsor's request, see below), and binds it first; only
  then is an earlier account of the agent deleted (if the module made it; its tokens end first).
  If the kernel refuses to delete that earlier account (see below), the whole operation is aborted
  and nothing changes. An account a person invited, a drone, a switched-off account, an account the
  module made, or one bound to another agent is refused with `flotte.bad_account`; `params.reason`
  says why. While a delivered code is being redeemed for the earlier account, `linkAccount` with
  another account waits for it (`flotte.enroll_pending`); a code not yet taken by the drone is
  dropped. The agent still needs a token in its home to register. An earlier account the module did
  not make is only unbound: it stays active, with its token. **If the session is running, the agent goes
  on as that account** until it redeems a code of the new one; stop it first if it must not. The page
  asks before it links another account to an agent that has one, and says this.
- **What the agent's own account may do** with its profile `flotte:agent`: register its own pane,
  nothing else. It does not type into its own pane through the kernel (`flotte.own_pane`). Like
  any account it may get other profiles (an agent account a tenant administrator made may hold
  `operator`, start sessions and type into the panes of the runs it started), but it cannot
  receive a share. An agent account another module made never starts a session
  (`flotte.bad_starter`).
- **Agents a person invited** (delegated accounts) never type into a pane: the kernel's input
  route refuses them with `rights.denied` (`reason: delegated`), whatever rights they hold. They
  never start a session and cannot be the agent of a fleet: the module cannot assign them its
  profiles. Nor do they stop one: you cannot assign `operator` to such an agent either (the kernel
  answers `grant.reserved`), and the invitation does not copy it, so `stopSession` answers
  `rights.denied`. An invited agent that has the right to stop from a profile outside the module still
  stops no run at which somebody holds pane rights, as a stop would end them
  (`flotte.invited_agent`). A person, or an agent account that was not invited, stops the session. The module cannot tell
  such an account from another, so the page may still offer it the command lines to type
  (`canWrite: true`) when it holds `write` on the session through rights from outside the module.
  Only the display is wrong; the input is refused.
- **Removing an agent** ends the tokens of an account the module made and **deletes** it; this
  cannot be undone, and a new agent gets a new account. An account a tenant administrator made, or
  one another module made, is only unbound: it stays active, with its token. For an account of
  another module the answer names it (`foreignAccount`), and the page says to remove it in the
  module that made it. An account the module did not make stays active, with its token. While a delivered code is being redeemed the
  removal waits (`flotte.enroll_pending`, at most a few minutes); a code not yet taken is dropped. It
  waits as well while the drone starts the agent's session (`flotte.job_pending`).
  The agent itself goes within about a minute, when the drone has removed its home
  ([Failed removals](#failed-removals) if it does not).
  The page asks before it removes.
- **Keeping the account:** for an account the module made, the page offers a second choice next to
  deleting it, when you remove the agent, link another account or unlink the account: keep it, switched
  off. Choose it when something outside the module still needs the account, such as a team or tasks:
  deleting it is refused while something points
  to the account. The page then offers to keep the account instead, and lists what points to it, as far as you may read it (ten references at most). Its tokens end and it is switched off
  at once. It still counts against its sponsor's 20; a tenant administrator deletes it once nothing
  needs it. The page then lists assignments somebody made by hand at the agent's room, as far as you may read
  them: end them, or the removal of the agent can fail after its home is wiped
  ([Failed removals](#failed-removals)). On the command line:

  ```sh
  i3cm op flotte removeAgent --param agent=<agent-id> --param account=keep
  i3cm op flotte linkAccount --param agent=<agent-id> --param account=<account-id> --param oldAccount=keep
  ```

  Decide before you confirm: removing the agent a second time neither deletes nor keeps its account.
  A team of the messaging module goes on showing a kept account as its member, although it is
  switched off.
- **Before you delete a person** who has tasks of this module, switch their account off. Their
  account cannot be deleted before. The next
  runs of the schedules, within an hour, give a task at an agent to the sponsor of the agent's account
  or to whoever linked it, if one of them is active. If not, and for a task at a fleet, whose assignee
  stays, give the task away in the module `tasks` yourself, or remove the agent.
- **When the account cannot be deleted:** the kernel may refuse to delete an account of the module, for
  one of these reasons: it holds assignments or memberships outside the module's rooms (its sponsor
  can give it some), or another module refuses, for example because the account is still a member there. The module answers
  `flotte.account_not_deleted` (with the error id of the refusal in `params.kernelError`) and `removeAgent` (or `linkAccount`) is
  aborted as a whole: the agent stays, with its account and token. Way out: do it again and keep the
  account (above). Or the sponsor or a tenant administrator ends what holds the account, or a tenant
  administrator deletes it; then run the operation again. The page shows the reason and this way
  out. Some refusals come only at the end of the order, after the module's own check, and arrive as
  the kernel or the other module gives them, for example `integrity.violated` with
  `cardinality.violated` in `params.violations`. Nothing is changed then either. The page shows
  the message and the hint as they came, with the error id under "Technical details", and adds this way out only when the refusal is
  about the account: it names the account, or an object of another module would lose a link it must
  have. Another module may give its own way out in its hint. A missing right of the caller (`rights.denied`) is
  shown as it is.
- **When another module holds the account,** go in this order:
  1. Remove the agent, or link another account, and keep the account: it is switched off.
  2. An administrator releases the account in the other module, for example ends its membership of
     a team in the messaging module `a2a` or gives its tasks to someone else. A module may let only an administrator do that, and only
     for an account that is switched off; this module cannot do it for you.
  3. A tenant administrator deletes the account. This module no longer can: it has let go of it.

  The removal of the agent itself does not wait for steps 2 and 3. It deletes no account, so such a
  refusal does not bring it into the failure list.
- **An account deleted outside the module** (by a tenant administrator on a kernel before 0.13.0-beta.1, which did not refuse that) leaves the agent without
  an account: `issueCode` answers `flotte.no_account`, the pane is not found, and
  `createAccount` makes a new one. Within a minute the module forgets the account's id, and the
  page shows the agent without an account. Sessions an account or a person
  started and jobs they asked for never stop their deletion: the module keeps only the id of
  whoever it was, as a text, and the id stays. Accounts that an earlier build of the module switched off
  instead of deleting still count against their sponsor's 20; a tenant administrator deletes
  them.

## Deleting an account that flotte uses

The kernel refuses to delete an account while something points to it (`object.referenced`, with
the references you may read). These are the references of this module, and what ends them:

| The account is | Held by | First |
|---|---|---|
| a fleet's drone | `Fleet.drone` | `unbindDrone`, which keeps the fleet; or `bindDrone` with another account, or `retireFleet` |
| an agent's account | `Agent.account` and `Session.account` | `unlinkAccount`, which keeps the agent; or `removeAgent` or `linkAccount`. All three delete an account the module made and let go of any other |
| a person with tasks of this module | `assignees` of the task at the agent or fleet | switch the account off; within an hour the task at an agent goes to someone else. Otherwise give it away in the module `tasks` |

Whoever only started a session or asked for a job is never held: the module keeps their id as a text.

**Unlinking an agent's account** (`unlinkAccount`, "Unlink account" on the page "Manage fleets"): stop the session first. The agent stays, without an account, and
can get a new one or be linked to another. An account the module made is deleted, or kept, switched off, if you say so. Any other account stays active, and **its token stays valid in the
agent's home**: whoever the account belongs to ends the token, or you remove the agent, which removes its home. It neither sees nor types into the agent's pane any
more, not even in a session it started. Only a right somebody gave it by hand stays: end that yourself.

**Unbinding a drone** (`unbindDrone`, "Unbind drone" on the page): the fleet and its agents stay, and nothing starts until a drone is bound again and runs. Stop the
sessions first. The state of one that still runs is unknown afterwards, and the page "Fleets" says so (the kernel's object page shows "exited"): **its program runs on** where the fleet runs, with the agent's token, until somebody ends it there or the next
drone takes over. A code on its way to an agent has failed; issue a new one. While an agent is being removed the drone cannot be unbound. To replace a drone, bind the new one: no unbinding is needed. When no drone is bound
within a day, a task at the fleet says so ([Tasks](#tasks)). No agent gets a task "program ended" for it (one whose code was on its way gets "enrolment failed"), and the tasks they have stay. Once a drone is bound and has registered, it reports what is
there: only a program it finds ended gets the task "program ended".

A deleted object is gone from the pages and lists. The kernel keeps it, with its earlier versions, until it is
removed for good there.

## Kinds of agent accounts

The module keeps on each agent where its account comes from (`accountOrigin`); the page "Manage
fleets" chooses its hints and command lines by it.

| Kind (`accountOrigin`) | Made by | Its code comes from | Starts sessions |
|---|---|---|---|
| `module:flotte` | the module (`createAccount`) | `issueCode` of this module, by the sponsor | yes, with `operator` |
| `tenant` | a tenant administrator, in the kernel | the tenant administrator | yes, with `operator` |
| `module:<m>` | another module `<m>`, for its sponsor | the module that made it | no (`flotte.bad_starter`) |

An account a tenant administrator made is meant for an agent that starts other agents and types
into their panes; it has no mailbox in the messaging module and is not woken. Agents bound before
0.4.2 get their `accountOrigin` from the schedule within a minute of the upgrade.

## Agent accounts of other modules

**Accounts of other modules have no real user before a future release of the messaging module a2a: in this
version only a test module makes them.** The rules below are in place so that such accounts can be
bound once that module makes them.

- **Only the sponsor links it.** The kernel gives the profile `flotte:agent` to an agent account
  another module made only when the account's sponsor asks, with a token of their own (the command
  line, not the browser). A fleet administrator who is not the sponsor, or the sponsor from the page,
  gets `flotte.bad_account` with `reason` `notSponsorRequest`, and nothing changes. The sponsor
  also needs `fleetAdmin` and the right to read the account:

  ```sh
  i3cm op flotte linkAccount --param agent=<agent-id> --param account=<account-id>
  ```

  The sponsor may add the ids `a2aAgent`, `a2aMember` and `waker` that the messaging module gave
  them; the module keeps them as given. Accounts of the module and of a tenant administrator take
  no such ids (`reason` `notA2aAccount`).
- **Every change goes through the sponsor of today.** Calling `linkAccount` again on such an
  account makes a new assignment, which the kernel checks against the account's current sponsor;
  the caller becomes the one who linked it. After a change of sponsor the former sponsor changes
  nothing, and the new sponsor takes the binding over with one call (the answer says
  `relinked: true`). A refusal changes nothing.
- **Its code** comes from the module that made it (`issueCode` of this module answers
  `flotte.foreign_account`); deliver it on the page.
- **What the page shows** for such an agent: "Assignment ended" when its assignment of
  `flotte:agent` ended outside the module, "Sponsor changed" when the account's sponsor is no
  longer whoever linked it (only while the module can read the sponsor), a switched-off account,
  and "waker points to another drone" after a new drone was bound (`bindDrone` names these agents).
  In each case the account's sponsor calls `linkAccount` again. The page shows no token expiry for
  such accounts: the kernel answers the account's state only through the module that made it.
- **Removing:** `removeAgent` unbinds such an account and ends the module's assignments, but does
  not switch it off or delete it, and does not end its tokens. Remove it in the module that made
  it, or it stays active.
- **Accounts no agent is bound to any more:** the module cannot find agent accounts of other
  modules that no fleet agent is bound to any more; it cannot read them, and there is no automatic
  detection. Their sponsor, or the administrator of the module that made them, removes them there.

> **Risk: further profiles on an agent account.** A sponsor who is also a tenant administrator can
> give their agent account further profiles, for example `paneWriter` at another agent of a fleet.
> The agent can then type into other agents' panes. The module cannot prevent that. Keep such
> grants away from agent accounts, and review regularly which profiles of the module agent accounts
> hold.

## Delivering a code

The page "Manage fleets" takes a code without anyone typing it where the fleet runs:

1. Stop the agent. The fleet must be running with its drone; the page offers the field only then.
2. Get the code (from `issueCode`, the tenant administrator, or the module that made the account)
   and paste it into the agent's field "Code", then "Deliver". The page seals the code in the
   browser for the fleet's drone and empties the field at once; the module keeps only the sealed
   form, for at most 60 minutes.
3. The drone redeems it in the agent's home (one agent per 15 s for a fleet). The agent need not
   have started before. The page then shows the enrolment: delivered, enrolled, or failed with the
   reason.
4. Start the agent; it registers its pane.

`deliverCode` needs `fleetAdmin` and is refused while the agent's session runs
(`flotte.session_busy`), while the fleet's drone does not run (`flotte.fleet_not_running`), for an
agent without an account (`flotte.no_account`) and while an earlier code is still on its way
(`flotte.enroll_pending`).

When the enrolment failed, the page says what to do. After the pane host or the kernel was not
reached, the token file could not be written, or the pane host refused, the code was not used and
is kept: "Deliver again". After a restart of the drone (`stale_key`), a refused or expired code,
a code of another account, a lost token, a drone that did not answer in time, or an unknown
outcome (also when the redeeming tool ran out of time), issue a new code and deliver that. The page
offers "Deliver again" only while the module still keeps the code. Accounts of the messaging module are refused by the
pane host in this version (shown as refused by the pane host); their code is not used.
