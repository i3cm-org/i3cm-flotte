import type { ProfileDef, OperationDef, HookDef, CarrierDef, FilterDef, ScheduleDef, PageDef } from "@i3cm/lib";

/** The flotte module: fleets of agent sessions on tmux panes. A pane is read and typed into only
 * through the kernel (`showpane`, `sendkeys`), with the kernel's rights and audit; the fleet's
 * drone types only what it read as a job from the kernel and claimed there.
 *
 * `minKernel`: the first kernel with the feature `blockers` (what points to an object, asked before a
 * removal). */
export const module = { name: "flotte", requires: ["base", "tasks"], version: "0.9.0", minKernel: "0.13.0-beta.1", kernelFeatures: ["module-transactions", "pane-typed", "blockers"] };

/** The module's own room. Below it the carrier creates one room per fleet, and below that one
 * room per agent. `Fleet` and `Agent` lie in the fleet's room; `Session`, `Screen` and `Job` in
 * the agent's room. Rights act at these rooms: nothing of the module carries a condition. */
export const rooms: string[] = ["flotte"];
// Below each fleet's room lies the room `_accounts` with the agent accounts the module makes for
// the fleet. They do not lie in an agent's room: an account outlives a removal only until the
// carrier deletes it (removeAgent, linkAccount, unlinkAccount), and the agent's room goes later, with the wipe.

/** Who a profile is meant for (not yet in a kernel release): `person` is assigned to people by
 * hand, `account` to drones and carriers, `data` arises from data (the module's code assigns it). */
type Assign = "person" | "account" | "data";

/** Profiles. `create` on a marker type (`flotte:AdminRight`, `StartRight`, `ShareRight`,
 * `DroneRight`) is never used to create anything: the operations ask the kernel with `may`
 * whether the caller holds it at a room. No user profile carries `grant`, `place`, `remove`,
 * `delete` or `freeze`; the snapshot (`Screen`) and the jobs with the wording of inputs (`Job`)
 * are read only by holders of a pane profile at the agent's room. */
export const profiles: (ProfileDef & { assign?: Assign })[] = [
  /** At a fleet's room or at `flotte`: sees the fleet, its agents and their sessions' states, and
   * reads and works on the module's tasks (`tasks:Task` with the role `flotte:fleetOperator` at
   * agents and fleets): the role responsible for what people must do at a fleet. It starts and
   * types nothing; give it with `operator` or `fleetAdmin`. */
  { name: "fleetOperator", assign: "person", rights: [
    { sign: "+", art: ["read"], types: ["flotte:Fleet", "flotte:Agent", "flotte:Session"], room: "flotte" },
    { sign: "+", art: ["read", "write"], types: ["tasks:Task"], room: "flotte" },
  ] },
  /** At a fleet's room: sees the fleet, its agents and their sessions' states. */
  { name: "viewer", assign: "person", rights: [
    { sign: "+", art: ["read"], types: ["flotte:Fleet", "flotte:Agent", "flotte:Session"], room: "flotte" },
  ] },
  /** At a fleet's room: as viewer; starts and stops sessions. Whoever starts a session holds
   * `paneOwner` at the agent's room for that run. */
  { name: "operator", assign: "person", rights: [
    { sign: "+", art: ["read"], types: ["flotte:Fleet", "flotte:Agent", "flotte:Session"], room: "flotte" },
    { sign: "+", art: ["create"], types: ["flotte:StartRight"], room: "flotte" },
  ] },
  /** At the room `flotte`: as viewer for every fleet; creates and retires fleets, binds drones,
   * adds and removes agents, makes or links their accounts and issues their codes. Assigned by a
   * tenant administrator. */
  { name: "fleetAdmin", assign: "person", rights: [
    { sign: "+", art: ["read"], types: ["flotte:Fleet", "flotte:Agent", "flotte:Session"], room: "flotte" },
    { sign: "+", art: ["create"], types: ["flotte:AdminRight"], room: "flotte" },
    { sign: "+", art: ["read", "write"], types: ["tasks:Task"], room: "flotte" },
    // whether a removal waits or failed, and why; resolving a failure needs `failureAdmin`
    { sign: "+", art: ["read"], types: ["flotte:WipeJob", "flotte:WipeJobFailure"], room: "flotte" },
  ] },
  /** At the tenant's root room, assigned there by a tenant administrator, next to `fleetAdmin`:
   * reads the removals of agents that failed for good in the kernel's failure list and has them
   * tried again. An assignment puts every right of its profile at its own room, so at the room
   * `flotte` this profile does nothing, and `fleetAdmin` could not carry these rights. */
  { name: "failureAdmin", assign: "person", rights: [
    { sign: "+", art: ["read", "delete"], types: ["flotte:WipeJobFailure"], room: "root" },
  ] },
  /** At an agent's room, assigned by `sharePane` (mode read): reads the snapshot. */
  { name: "paneViewer", assign: "data", rights: [
    { sign: "+", art: ["read"], types: ["flotte:Session", "flotte:Screen"], room: "flotte" },
  ] },
  /** At an agent's room, assigned by `sharePane` (mode write): reads the snapshot and the jobs,
   * types into the pane. The kernel's input route asks `write` on the pane type alone
   * (`flotte:Session`; the kernel's feature `pane-typed`), so the profile writes no job part.
   * `guard` refuses every write of the session itself but the carrier's. */
  { name: "paneWriter", assign: "data", rights: [
    { sign: "+", art: ["read"], types: ["flotte:Session", "flotte:Screen", "flotte:Job", "flotte:ScreenJob"], room: "flotte" },
    { sign: "+", art: ["write"], types: ["flotte:Session"], room: "flotte" },
  ] },
  /** At an agent's room, assigned by `startSession` to whoever started the run: as paneWriter;
   * stops the session and passes the right on to people. */
  { name: "paneOwner", assign: "data", rights: [
    { sign: "+", art: ["read"], types: ["flotte:Session", "flotte:Screen", "flotte:Job", "flotte:ScreenJob"], room: "flotte" },
    { sign: "+", art: ["write"], types: ["flotte:Session"], room: "flotte" },
    { sign: "+", art: ["create"], types: ["flotte:ShareRight"], room: "flotte" },
  ] },
  /** At a fleet's room, assigned by `bindDrone` to the fleet's drone account: reads the fleet's
   * objects, claims and reports jobs, reports states. `write` on `flotte:WipeJob` lets it lock a
   * session whose agent is being removed and report a failed attempt to the kernel; `guard`
   * refuses every write of the part itself. No `create`: that would let it lock any session. */
  { name: "drone", assign: "account", rights: [
    { sign: "+", art: ["read"], types: ["flotte:Fleet", "flotte:Agent", "flotte:Session", "flotte:Screen", "flotte:Job", "flotte:ScreenJob"], room: "flotte" },
    { sign: "+", art: ["read", "write"], types: ["flotte:WipeJob"], room: "flotte" },
    { sign: "+", art: ["create"], types: ["flotte:DroneRight"], room: "flotte" },
  ] },
  /** At an agent's room, assigned by the module to the agent's own account (`createAccount`,
   * `linkAccount`): the agent registers its pane, linking `account` of its own session to itself
   * with its own token. `guard` refuses every other write of the agent. */
  { name: "agent", assign: "account", rights: [
    { sign: "+", art: ["read", "write"], types: ["flotte:Session"], room: "flotte" },
  ] },
  /** The module's own account: builds rooms, writes the module's objects, assigns and ends the
   * pane and drone profiles inside the operations, which check who asks. The kernel lets it hand
   * on only rights it holds itself, so it holds every right of the profiles it assigns
   * (`operator`, `paneViewer`, `paneWriter`, `paneOwner`, `drone`, `agent`), the markers
   * included; no object of a marker type is ever made (`guard`). It deletes the agent
   * accounts the module made (removeAgent, linkAccount, unlinkAccount), after asking the kernel with
   * `account-info` that an account is one of them: the right reaches every agent account below
   * the room `flotte`. `delete` on `flotte:WipeJobFailure` lets it delete a session at which a
   * failed removal hangs; it does not act at the root room, so the carrier resolves no failure.
   * `read` and `delete` on `tasks:Deadline`: a person may put a deadline at the module's task. The
   * kernel deletes no object, and lets no task go, while a deadline the carrier may not take off
   * hangs there; `read` shows the carrier that there is one. It neither attaches nor writes any. */
  { name: "system", assign: "account", selfService: "Only the module's own account holds it: it writes sessions, jobs and assignments inside the module's operations, which check who asks.", rights: [
    { sign: "+", art: ["read", "write", "create", "delete"], types: ["flotte:Fleet", "flotte:Agent", "flotte:Session", "flotte:Screen", "flotte:Job", "flotte:ScreenJob", "flotte:WipeJob", "tasks:Task"], room: "flotte" },
    { sign: "+", art: ["read", "delete"], types: ["flotte:WipeJobFailure"], room: "flotte" },
    { sign: "+", art: ["read", "delete"], types: ["tasks:Deadline"], room: "flotte" },
    { sign: "+", art: ["read", "create", "delete"], types: ["base:Room"], room: "flotte" },
    { sign: "+", art: ["read", "grant", "delete"], types: ["base:Assignment"], room: "flotte" },
    { sign: "+", art: ["delete"], types: ["base:AgentAccount"], room: "flotte" },
    { sign: "+", art: ["create"], types: ["flotte:StartRight", "flotte:ShareRight", "flotte:DroneRight"], room: "flotte" },
    { sign: "+", art: ["read"], types: ["base:Account", "base:PersonAccount", "base:AgentAccount", "base:DroneAccount", "base:Room"], room: "root" },
    // to see the types of other modules at the module's objects: such a type may hide what they point to
    { sign: "+", art: ["read"], types: ["*"], room: "flotte" },
  ] },
];

export const carriers: CarrierDef[] = [ { name: "system", profiles: ["system"] } ];

/** `directOnly`: run only when an account called it itself, never through `call`, a hook or a
 * schedule. `humanOnly`: only person accounts. `secretResult`: the answer carries a secret (a
 * redemption code, or the input of a job) that the kernel never keeps. */
type Op = OperationDef & { directOnly?: boolean; humanOnly?: boolean; secretResult?: boolean };

export const operations: Op[] = [
  { name: "createFleet", impersonates: ["system"], directOnly: true, humanOnly: true },
  { name: "bindDrone", impersonates: ["system"], directOnly: true, humanOnly: true },
  { name: "unbindDrone", impersonates: ["system"], directOnly: true, humanOnly: true },
  { name: "retireFleet", impersonates: ["system"], directOnly: true, humanOnly: true },
  { name: "registerDrone", impersonates: ["system"], directOnly: true },
  { name: "addAgent", impersonates: ["system"], directOnly: true, humanOnly: true },
  /** Makes the agent's account (`create-agent-account`), the caller its sponsor. */
  { name: "createAccount", impersonates: ["system"], directOnly: true, humanOnly: true },
  /** A redemption code for the agent's account, for its sponsor: ends the account's tokens and
   * open code first (`revoke-tokens`), then issues the code (`issue-redeem-code`). */
  { name: "issueCode", impersonates: ["system"], directOnly: true, humanOnly: true, secretResult: true },
  /** Makes an account the module did not make the agent's account: one a tenant administrator
   * made, or one another module made, then only at the request of its sponsor with a token of
   * their own (the kernel checks it when the module assigns `flotte:agent`). */
  { name: "linkAccount", impersonates: ["system"], directOnly: true, humanOnly: true },
  { name: "unlinkAccount", impersonates: ["system"], directOnly: true, humanOnly: true },
  /** Delivers a redemption code sealed in the browser for the fleet's drone (job `enroll`), or
   * delivers a waiting one again. Calls no account function of the kernel. */
  { name: "deliverCode", impersonates: ["system"], directOnly: true, humanOnly: true },
  /** Removes an agent: leaves the removal (`flotte:WipeJob`) for the drone; deletes an account the
   * module made for it. */
  { name: "removeAgent", impersonates: ["system"], directOnly: true, humanOnly: true },
  { name: "startSession", impersonates: ["system"], directOnly: true },
  { name: "stopSession", impersonates: ["system"], directOnly: true },
  { name: "showPane", impersonates: ["system"], directOnly: true },
  { name: "sendKeys", impersonates: ["system"], directOnly: true },
  { name: "sharePane", impersonates: ["system"], directOnly: true, humanOnly: true },
  { name: "unsharePane", impersonates: ["system"], directOnly: true, humanOnly: true },
  /** The drone takes a job. The answer carries the input or the sealed code, which the kernel must
   * not keep beside the job. */
  { name: "claimJob", impersonates: ["system"], directOnly: true, secretResult: true },
  { name: "reportJob", impersonates: ["system"], directOnly: true },
  /** The drone removed the home of an agent being removed: deletes the agent with its session,
   * snapshot and room. Called with the drone's lock on the session. */
  { name: "reportWipe", impersonates: ["system"], directOnly: true },
  { name: "reportState", impersonates: ["system"], directOnly: true },
  /** The carrier only tells which objects carry a type of another module. */
  { name: "overview", impersonates: ["system"], dataSource: true },
  { name: "jobs", dataSource: true },
  /** Hook handler: refuses every write to the module's objects not made by its carrier, with the
    * three exceptions named at `hooks`. */
  { name: "guard", impersonates: ["system"], hookOnly: true },
  /** Schedule: ages jobs, resets failed starts, detaches old jobs, sees to it that every agent being
   * removed has its removal (`flotte:WipeJob`) at the session. */
  { name: "tick" },
  /** Schedules: bring the module's tasks (`tasks:Task` at agents and fleets) in step with what
   * people must do; minutely from the module's own attributes, hourly with the state of the agent
   * accounts the module made. They act only when the module's carrier runs them. */
  { name: "syncTasks" },
  { name: "syncAccountTasks" },
  /** Schedule: ends the assignments the module made that its objects do not name, one object a run.
   * Apart from `tick`: the kernel takes no change of assignments inside a transaction. Acts only
   * when the module's carrier runs it. */
  { name: "endRights" },
  /** Upgrade hook (runs as the module's carrier): deletes the jobs of versions before 0.5.0 and
   * settles what they left; ends the references of versions before 0.6.0 that only noted who
   * started a session or asked for a job, and keeps the account's id as a text. */
  { name: "migrate", hookOnly: true },
];

/** The kernel finds the session of an agent account by `Session.account` and calls these two
 * operations for `GET /v1/agents/{account}/pane` and `POST /v1/agents/{account}/pane/keys`, with
 * `{agent, object}` (and `keys`, `enter`): `agent` the account, `object` the session. They run
 * only from these routes; input takes a token of the caller's own, so the module's page does not
 * type. */
export const pane = { type: "flotte:Session", show: "showPane", keys: "sendKeys" };

/** `jobs` and `screenJobs`: sessions with a job for the drone (the attributes of the job parts,
 * named bare as the kernel resolves them on the session). `attention`: sessions that wait for a
 * person. `fleetTasks`: the module's open tasks, for the task list. `wipes`: agents waiting to be
 * removed; the drone locks by this filter, and its type is the processing type, so that the kernel
 * counts a lock that expired as a failed attempt. */
export const filters: Record<string, FilterDef> = {
  jobs: { type: "flotte:Session", where: "jobState = 'open'" },
  screenJobs: { type: "flotte:Session", where: "screenState = 'open'" },
  attention: { type: "flotte:Session", where: "state in ('trust_prompt', 'auth_prompt')" },
  fleetTasks: { type: "tasks:Task", where: "role = 'flotte:fleetOperator' and @tasks:open" },
  wipes: { type: "flotte:WipeJob", where: "wipeRequestedAt.exists()" },
};

export const schedules: ScheduleDef[] = [
  { op: "tick", rrule: "FREQ=MINUTELY" },
  { op: "syncTasks", rrule: "FREQ=MINUTELY" },
  { op: "syncAccountTasks", rrule: "FREQ=HOURLY;BYMINUTE=30" },
  { op: "endRights", rrule: "FREQ=MINUTELY" },
];

/** Pages of the module, listed in the order declared here. `main` for whoever holds a profile of
 * the module at any room (visibility only; the operations check every call). `fleets` for whoever
 * may call the administrative operations: the same right `createFleet` and the others ask for,
 * `create` on the marker `flotte:AdminRight` at the module's room (tenant administrators pass it).
 * `icon` is a file of `ui/icons/`: a work page needs one, it is its row in the sidebar. */
export const pages: PageDef[] = [
  { name: "main", level: "work", title: "Fleets", titleKey: "flotte-page-main", icon: "fleet.svg",
    requires: { profiles: ["viewer", "operator", "fleetAdmin", "fleetOperator", "paneViewer", "paneWriter", "paneOwner"] } },
  { name: "fleets", level: "moduleadmin", title: "Manage fleets", titleKey: "flotte-page-fleets",
    requires: { may: { art: "create", type: "flotte:AdminRight", room: "flotte" } } },
];

/** Every write to the module's objects that its carrier does not make is refused (`guard`), also
 * one by a tenant administrator through the object API; no object of a marker type is ever
 * created. Three writes pass: an update of an agent or fleet that names `tasks:Task` alone (people
 * working on the task; the kernel runs these hooks for it too), an update of a session that names
 * `flotte:WipeJobFailure` alone (only the kernel writes that type: it notes how a failure was
 * resolved before it takes the part off), and the agent account bound to an agent
 * (`Agent.account`) linking `account` of that agent's session to itself (registering its pane);
 * unlinking it does not pass. Discarding a failed removal would take `flotte:WipeJob` off and leave
 * the agent and its home behind for good: `guard` refuses it (`flotte.wipe_required`), trying again
 * is the way. Of the types of other modules only those of tasks may be attached, and only to fleets and
 * agents (`on: "attach"`, `flotte.type_refused`): an end of another module's type with the name of one of
 * the module's would be read in its place. Taking one off is never refused. No hook runs for a type
 * that comes along with another (imprinted or implied): the operations refuse at an object that
 * carries one (`flotte.foreign_type`). Placing, removing and moving run no hook. Written out as a plain literal: typecat
 * reads `module.ts` statically and accepts no computed values. */
export const hooks: HookDef[] = [
  // create, update and delete of the module's objects
  { type: "flotte:Fleet", on: "attach", phase: "before", op: "guard" },
  { type: "flotte:Agent", on: "attach", phase: "before", op: "guard" },
  { type: "flotte:Session", on: "attach", phase: "before", op: "guard" },
  { type: "flotte:Screen", on: "attach", phase: "before", op: "guard" },
  { type: "flotte:Fleet", on: "create", phase: "before", op: "guard" },
  { type: "flotte:Fleet", on: "update", phase: "before", op: "guard" },
  { type: "flotte:Fleet", on: "delete", phase: "before", op: "guard" },
  { type: "flotte:Agent", on: "create", phase: "before", op: "guard" },
  { type: "flotte:Agent", on: "update", phase: "before", op: "guard" },
  { type: "flotte:Agent", on: "delete", phase: "before", op: "guard" },
  { type: "flotte:Session", on: "create", phase: "before", op: "guard" },
  { type: "flotte:Session", on: "update", phase: "before", op: "guard" },
  { type: "flotte:Session", on: "delete", phase: "before", op: "guard" },
  { type: "flotte:Screen", on: "create", phase: "before", op: "guard" },
  { type: "flotte:Screen", on: "update", phase: "before", op: "guard" },
  { type: "flotte:Screen", on: "delete", phase: "before", op: "guard" },
  { type: "flotte:Job", on: "create", phase: "before", op: "guard" },
  { type: "flotte:Job", on: "update", phase: "before", op: "guard" },
  { type: "flotte:Job", on: "delete", phase: "before", op: "guard" },
  { type: "flotte:ScreenJob", on: "create", phase: "before", op: "guard" },
  { type: "flotte:ScreenJob", on: "update", phase: "before", op: "guard" },
  { type: "flotte:ScreenJob", on: "delete", phase: "before", op: "guard" },
  { type: "flotte:WipeJob", on: "create", phase: "before", op: "guard" },
  { type: "flotte:WipeJob", on: "update", phase: "before", op: "guard" },
  { type: "flotte:WipeJob", on: "delete", phase: "before", op: "guard" },
  { type: "flotte:Screen", on: "text", phase: "before", op: "guard" },
  // no object of a marker type is ever created
  { type: "flotte:AdminRight", on: "create", phase: "before", op: "guard" },
  { type: "flotte:StartRight", on: "create", phase: "before", op: "guard" },
  { type: "flotte:ShareRight", on: "create", phase: "before", op: "guard" },
  { type: "flotte:DroneRight", on: "create", phase: "before", op: "guard" },
  // linking and unlinking every reference of the module's objects, the ends kept for the upgrade
  // only (`startedBy`, `jobRequestedBy`, `screenRequestedBy` and those of 0.4) included
  { type: "flotte:Fleet", on: "link", end: "drone", phase: "before", op: "guard" },
  { type: "flotte:Fleet", on: "unlink", end: "drone", phase: "before", op: "guard" },
  { type: "flotte:Agent", on: "link", end: "fleet", phase: "before", op: "guard" },
  { type: "flotte:Agent", on: "unlink", end: "fleet", phase: "before", op: "guard" },
  { type: "flotte:Agent", on: "link", end: "account", phase: "before", op: "guard" },
  { type: "flotte:Agent", on: "unlink", end: "account", phase: "before", op: "guard" },
  { type: "flotte:Session", on: "link", end: "agent", phase: "before", op: "guard" },
  { type: "flotte:Session", on: "unlink", end: "agent", phase: "before", op: "guard" },
  { type: "flotte:Session", on: "link", end: "account", phase: "before", op: "guard" },
  { type: "flotte:Session", on: "unlink", end: "account", phase: "before", op: "guard" },
  { type: "flotte:Session", on: "link", end: "startedBy", phase: "before", op: "guard" },
  { type: "flotte:Session", on: "unlink", end: "startedBy", phase: "before", op: "guard" },
  { type: "flotte:Screen", on: "link", end: "session", phase: "before", op: "guard" },
  { type: "flotte:Screen", on: "unlink", end: "session", phase: "before", op: "guard" },
  { type: "flotte:Job", on: "link", end: "session", phase: "before", op: "guard" },
  { type: "flotte:Job", on: "unlink", end: "session", phase: "before", op: "guard" },
  { type: "flotte:Job", on: "link", end: "requestedBy", phase: "before", op: "guard" },
  { type: "flotte:Job", on: "unlink", end: "requestedBy", phase: "before", op: "guard" },
  { type: "flotte:Job", on: "link", end: "jobRequestedBy", phase: "before", op: "guard" },
  { type: "flotte:Job", on: "unlink", end: "jobRequestedBy", phase: "before", op: "guard" },
  { type: "flotte:ScreenJob", on: "link", end: "screenRequestedBy", phase: "before", op: "guard" },
  { type: "flotte:ScreenJob", on: "unlink", end: "screenRequestedBy", phase: "before", op: "guard" },
  // lifecycle
  { on: "upgrade", op: "migrate" },
];
