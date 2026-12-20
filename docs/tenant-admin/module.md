# The module `flotte`: profiles and rights

> **In development, not released.** The module needs kernel 0.12.7 or later. The rules below
> are built and tested against a stand-in for the kernel and have not yet been checked against a
> live kernel.

This page is for tenant administrators and fleet administrators: who sees fleets, who starts
sessions, who sees a pane and types into it.

| Page | Content |
|---|---|
| this page | profiles, who may do what, passing a pane on, pages |
| [../developer/module.md](../developer/module.md) | types and operations |
| [../operator/drone.md](../operator/drone.md) | running the fleet's drone |

## Profiles

| Profile | Assigned | At | Gives |
|---|---|---|---|
| `flotte:fleetAdmin` | by a tenant administrator, to people | the room `flotte` | sees every fleet; creates and retires fleets, binds drones, adds and removes agents, makes or links their accounts and issues codes for the accounts it sponsors |
| `flotte:viewer` | to people (page "Profiles of flotte") | a fleet's room | sees the fleet, its agents and their sessions' states, not the panes |
| `flotte:operator` | to people | a fleet's room | as viewer; starts and stops sessions |
| `flotte:paneOwner` | by the module, to whoever started a session | the agent's room, for that run | reads the snapshot and the inputs, types, stops, passes the pane on |
| `flotte:paneWriter`, `flotte:paneViewer` | by the module, through "Share" | the agent's room | reads the snapshot (and the inputs), types (writer only) |
| `flotte:drone` | by the module, to the bound drone account | the fleet's room | the drone's operations |
| `flotte:agent` | by the module, to the agent's own account (`createAccount`, `linkAccount`) | the agent's room | reads its session and registers its pane; every other write is refused |

No profile of the module lets anyone grant, delete or freeze its objects, and no one but the
module writes them, with one exception: the agent's own account links its own session to itself
(registering its pane). Not even a tenant administrator can make that link for it.

`fleetAdmin` alone is not enough to name accounts: the module checks that the fleet administrator
can see the account named, with the kernel's rights.

- **Binding a drone** (`bindDrone`) needs the right to read the drone account
  (`base:DroneAccount`), besides `fleetAdmin`.
- **Linking an agent account** (`linkAccount`) needs the right to read that agent account
  (`base:AgentAccount`).
- **Adding an agent** (`addAgent`) needs no account; its start profile must be one the fleet's
  drone reported, so the drone has to have started once after binding.

Give fleet administrators a kernel profile that reads these accounts where they lie; without it
both operations answer `flotte.bad_drone` or `flotte.bad_account`, which never say why.

## Who sees and types into a pane

- **Seeing the state** of a session needs `viewer`, `operator` or `fleetAdmin` at the fleet.
- **Seeing the pane** (the snapshot) needs a pane profile at the agent's room. A fleet
  administrator or an operator without one sees "no snapshot" in the detail.
- **Typing** needs `paneOwner` or `paneWriter`, and a token of the caller's own: typing goes only
  through the command line, `i3cm sendkeys <account-id> [--enter] [--] <input>|-` (with `-` the
  input comes from standard input and stays out of the shell history). The kernel refuses input
  with the browser's session (`pane.token_required`). The page "Fleets" shows the snapshot only;
  to whoever may type it shows the command lines to copy, with the agent account's id and never a
  token. The kernel accepts at most 1,024 characters, the module no control characters; the drone
  types the input only within 30 s of the request.
- **Whoever starts a session** holds `paneOwner` for that run. When the session is stopped, every
  pane profile of the run ends; when the program merely exits, they stay until the next stop or
  start.
- **Passing a pane on:** the holder of `paneOwner`, if a person, shares it with other people, to
  read or to write (mode `read` or `write`), and ends the sharing again. Agent accounts cannot
  receive a share. Someone who holds only a pane profile sees the shared session on the page
  "Fleets" in a list of its own, without the fleet.
- **The pane needs a registered agent account:** the kernel's pane routes find a session by its
  agent account, and only when the agent made that link itself. Without an account the detail
  says so; without a registration it says "not registered" and shows no pane.

Every input is kept word for word in the kernel's audit and in the job that carried it (7 days),
and with them in the backup. Tell users never to type secrets into a pane.

## Pages

| Page | Level | Shown to |
|---|---|---|
| Fleets (`flotte/main`) | work | holders of any profile of the module |
| Manage fleets (`flotte/fleets`) | module administration | `fleetAdmin` and tenant administrators (whoever may create and retire fleets); the kernel's frame opens it under "Administration" |

Who holds `viewer` and `operator` per fleet is managed on the kernel's generic page "Profiles of
flotte".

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
  can see the agent gets `flotte.not_sponsor`, and nothing ends either; an account a tenant
  administrator made gets `flotte.foreign_account` (its code comes from the tenant administrator).
  In an emergency
  (a lost or stolen token while the agent runs) `force=true` passes the lock: the running agent
  then loses its access to the kernel at once, until the new code is redeemed. Whoever runs the
  fleet enters the code with `i3cm-flotte-enroll`; the agent's next start registers its pane. The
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
- **An existing account:** `linkAccount` takes an active agent account a tenant administrator made
  and binds it first; only then is an earlier account of the agent deleted (if the module made
  it; its tokens end first). If the kernel refuses to delete that earlier account (see below),
  the whole operation is aborted and nothing changes. An account a person invited, a drone, an account another module made, or one the
  module made for another agent is refused with `flotte.bad_account`. The agent still needs a
  token in its home to register.
- **What the agent's own account may do** with its profile `flotte:agent`: register its own pane,
  nothing else. It does not type into its own pane through the kernel (`flotte.own_pane`). Like
  any account it may get other profiles (an agent account a tenant administrator made may hold
  `operator`, start sessions and type into the panes of the runs it started), but it cannot
  receive a share.
- **Agents a person invited** never type into a pane (the kernel refuses them), never start a
  session and cannot be the agent of a fleet: the module cannot assign them its profiles.
- **Removing an agent** ends the tokens of an account the module made and **deletes** it; this
  cannot be undone, and a new agent gets a new account. An account a tenant administrator made and
  linked is only unbound: it stays active, with its token. The page asks before it removes.
- **When the account cannot be deleted:** an account of the module that holds assignments or
  memberships outside the module's rooms (its sponsor can give it some) cannot be deleted by the
  module; the kernel refuses, the module answers `flotte.account_not_deleted` (with the kernel's
  error id in `params.kernelError`) and `removeAgent` (or `linkAccount`) is
  aborted as a whole: the agent stays, with its account and token. Way out: the sponsor or a
  tenant administrator ends those assignments, or a tenant administrator deletes the account;
  then run the operation again. The page shows this way out for that error only; a missing right
  of the caller (`rights.denied`) or any other refusal is shown as it is.
- **An account deleted outside the module** (by a tenant administrator) leaves the agent without
  an account: `issueCode` answers `flotte.no_account`, the pane is not found, and
  `createAccount` makes a new one. Within a minute the module forgets the account's id, and the
  page shows the agent without an account. Jobs an account or a person asked for never stop
  their deletion: the reference to whoever asked ends with them (the audit keeps who it was). Accounts that an earlier build of the module switched off
  instead of deleting still count against their sponsor's 20; a tenant administrator deletes
  them.
