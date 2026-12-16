# The module `flotte`: profiles and rights

> **In development, built against a kernel mock until the kernel provides the pane routes.**
> Nothing here is released. The rules below are built and tested against a stand-in for the
> kernel; they hold for a tenant only once the kernel provides the pane routes.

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
| `flotte:fleetAdmin` | by a tenant administrator, to people | the room `flotte` | sees every fleet; creates and retires fleets, binds drones, adds, links and removes agents |
| `flotte:viewer` | to people (page "Profiles of flotte") | a fleet's room | sees the fleet, its agents and their sessions' states, not the panes |
| `flotte:operator` | to people | a fleet's room | as viewer; starts and stops sessions |
| `flotte:paneOwner` | by the module, to whoever started a session | the agent's room, for that run | reads the snapshot and the inputs, types, stops, passes the pane on |
| `flotte:paneWriter`, `flotte:paneViewer` | by the module, through "Share" | the agent's room | reads the snapshot (and the inputs), types (writer only) |
| `flotte:drone` | by the module, to the bound drone account | the fleet's room | the drone's operations |

No profile of the module lets anyone grant, delete or freeze its objects, and no one but the
module writes them.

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
- **The pane needs a linked agent account:** the kernel's pane routes find a session by its
  agent account. Without one the detail says so and shows no pane.

Every input is kept word for word in the kernel's audit and in the job that carried it (7 days),
and with them in the backup. Tell users never to type secrets into a pane.

## Pages

| Page | Level | Shown to |
|---|---|---|
| Fleets (`flotte/main`) | work | holders of any profile of the module |
| Manage fleets (`flotte/fleets`) | module administration | `fleetAdmin` and tenant administrators (whoever may create and retire fleets) |

Who holds `viewer` and `operator` per fleet is managed on the kernel's generic page "Profiles of
flotte".
