import type { ProfileDef, OperationDef, HookDef, CarrierDef, FilterDef, ScheduleDef } from "@i3cm/lib";

/** The flotte module: fleets of agent sessions on tmux panes. A pane is read and typed into only
 * through the kernel (`showpane`, `sendkeys`), with the kernel's rights and audit; the fleet's
 * drone types only what it read as a job from the kernel and claimed there. */
export const module = { name: "flotte", requires: ["base"], version: "0.4.0" };

/** The module's own room. Below it the carrier creates one room per fleet, and below that one
 * room per agent. `Fleet` and `Agent` lie in the fleet's room; `Session`, `Screen` and `Job` in
 * the agent's room. Rights act at these rooms: nothing of the module carries a condition. */
export const rooms: string[] = ["flotte"];

/** Who a profile is meant for (not yet in a kernel release): `person` is assigned to people by
 * hand, `account` to drones and carriers, `data` arises from data (the module's code assigns it). */
type Assign = "person" | "account" | "data";

/** Profiles. `create` on a marker type (`flotte:AdminRight`, `StartRight`, `ShareRight`,
 * `DroneRight`) is never used to create anything: the operations ask the kernel with `may`
 * whether the caller holds it at a room. No user profile carries `grant`, `place`, `remove`,
 * `delete` or `freeze`; the snapshot (`Screen`) and the jobs with the wording of inputs (`Job`)
 * are read only by holders of a pane profile at the agent's room. */
export const profiles: (ProfileDef & { assign?: Assign })[] = [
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
   * adds, links and removes agents. Assigned by a tenant administrator. */
  { name: "fleetAdmin", assign: "person", rights: [
    { sign: "+", art: ["read"], types: ["flotte:Fleet", "flotte:Agent", "flotte:Session"], room: "flotte" },
    { sign: "+", art: ["create"], types: ["flotte:AdminRight"], room: "flotte" },
  ] },
  /** At an agent's room, assigned by `sharePane` (mode read): reads the snapshot. */
  { name: "paneViewer", assign: "data", rights: [
    { sign: "+", art: ["read"], types: ["flotte:Session", "flotte:Screen"], room: "flotte" },
  ] },
  /** At an agent's room, assigned by `sharePane` (mode write): reads the snapshot and the jobs,
   * types into the pane (`write` on the session). */
  { name: "paneWriter", assign: "data", rights: [
    { sign: "+", art: ["read"], types: ["flotte:Session", "flotte:Screen", "flotte:Job"], room: "flotte" },
    { sign: "+", art: ["write"], types: ["flotte:Session"], room: "flotte" },
  ] },
  /** At an agent's room, assigned by `startSession` to whoever started the run: as paneWriter;
   * stops the session and passes the right on to people. */
  { name: "paneOwner", assign: "data", rights: [
    { sign: "+", art: ["read"], types: ["flotte:Session", "flotte:Screen", "flotte:Job"], room: "flotte" },
    { sign: "+", art: ["write"], types: ["flotte:Session"], room: "flotte" },
    { sign: "+", art: ["create"], types: ["flotte:ShareRight"], room: "flotte" },
  ] },
  /** At a fleet's room, assigned by `bindDrone` to the fleet's drone account: reads the fleet's
   * objects, claims and reports jobs, reports states. */
  { name: "drone", assign: "account", rights: [
    { sign: "+", art: ["read"], types: ["flotte:Fleet", "flotte:Agent", "flotte:Session", "flotte:Screen", "flotte:Job"], room: "flotte" },
    { sign: "+", art: ["create"], types: ["flotte:DroneRight"], room: "flotte" },
  ] },
  /** The module's own account: builds rooms, writes the module's objects, assigns and ends the
   * pane and drone profiles inside the operations, which check who asks. */
  { name: "system", assign: "account", selfService: "Only the module's own account holds it: it writes sessions, jobs and assignments inside the module's operations, which check who asks.", rights: [
    { sign: "+", art: ["read", "write", "create", "delete"], types: ["flotte:Fleet", "flotte:Agent", "flotte:Session", "flotte:Screen", "flotte:Job"], room: "flotte" },
    { sign: "+", art: ["read", "create", "delete"], types: ["base:Room"], room: "flotte" },
    { sign: "+", art: ["read", "grant", "delete"], types: ["base:Assignment"], room: "flotte" },
    { sign: "+", art: ["read"], types: ["base:Account", "base:PersonAccount", "base:AgentAccount", "base:DroneAccount", "base:Profile", "base:Room"], room: "root" },
  ] },
];

export const carriers: CarrierDef[] = [ { name: "system", profiles: ["system"] } ];

/** `directOnly`: run only when an account called it itself, never through `call`, a hook or a
 * schedule. `humanOnly`: only person accounts (not yet in a kernel release). The two flags are
 * declared here ahead of the kernel's type definitions. */
type Op = OperationDef & { directOnly?: boolean; humanOnly?: boolean };

export const operations: Op[] = [
  { name: "createFleet", impersonates: ["system"], directOnly: true, humanOnly: true },
  { name: "bindDrone", impersonates: ["system"], directOnly: true, humanOnly: true },
  { name: "retireFleet", impersonates: ["system"], directOnly: true, humanOnly: true },
  { name: "registerDrone", impersonates: ["system"], directOnly: true },
  { name: "addAgent", impersonates: ["system"], directOnly: true, humanOnly: true },
  { name: "linkAccount", impersonates: ["system"], directOnly: true, humanOnly: true },
  { name: "removeAgent", impersonates: ["system"], directOnly: true, humanOnly: true },
  { name: "startSession", impersonates: ["system"], directOnly: true },
  { name: "stopSession", impersonates: ["system"], directOnly: true },
  { name: "showPane", impersonates: ["system"], directOnly: true },
  { name: "sendKeys", impersonates: ["system"], directOnly: true },
  { name: "sharePane", impersonates: ["system"], directOnly: true, humanOnly: true },
  { name: "unsharePane", impersonates: ["system"], directOnly: true, humanOnly: true },
  { name: "claimJob", impersonates: ["system"], directOnly: true },
  { name: "reportJob", impersonates: ["system"], directOnly: true },
  { name: "reportState", impersonates: ["system"], directOnly: true },
  { name: "overview", dataSource: true },
  { name: "jobs", dataSource: true },
  /** Hook handler: refuses every write to the module's objects not made by its carrier. */
  { name: "guard", impersonates: ["system"], hookOnly: true },
  /** Schedule: ages jobs, resets failed starts, deletes old jobs and removed agents. */
  { name: "tick" },
];

/** The kernel finds the session of an agent account by `Session.account` and calls these two
 * operations for `GET /v1/agents/{account}/pane` and `POST /v1/agents/{account}/pane/keys`. */
export const pane = { type: "flotte:Session", show: "showPane", keys: "sendKeys" };

/** `jobs`: what the drone works on. `attention`: sessions that wait for a person. */
export const filters: Record<string, FilterDef> = {
  jobs: { type: "flotte:Job", where: "state = 'open'" },
  attention: { type: "flotte:Session", where: "state in ('trust_prompt', 'auth_prompt')" },
};

export const schedules: ScheduleDef[] = [ { op: "tick", rrule: "FREQ=MINUTELY" } ];

/** Pages of the module, one per level (not yet in a kernel release). */
interface PageDef {
  name: string;
  level: "work" | "self" | "useradmin" | "moduleadmin" | "tenantadmin" | "operator";
  titleKey: string;
  order?: number;
  requires?: { profiles?: string[]; may?: { art: string; type: string; room: string }; tenantAdmin?: boolean };
}

export const pages: PageDef[] = [
  { name: "main", level: "work", titleKey: "flotte-page-main", order: 0,
    requires: { profiles: ["flotte:viewer", "flotte:operator", "flotte:fleetAdmin", "flotte:paneViewer", "flotte:paneWriter", "flotte:paneOwner"] } },
  { name: "fleets", level: "moduleadmin", titleKey: "flotte-page-fleets", order: 0,
    requires: { profiles: ["flotte:fleetAdmin"] } },
];

const guarded = ["flotte:Fleet", "flotte:Agent", "flotte:Session", "flotte:Screen", "flotte:Job"];
const markers = ["flotte:AdminRight", "flotte:StartRight", "flotte:ShareRight", "flotte:DroneRight"];
const ends: [string, string][] = [
  ["flotte:Fleet", "drone"], ["flotte:Agent", "fleet"], ["flotte:Agent", "account"],
  ["flotte:Session", "agent"], ["flotte:Session", "account"], ["flotte:Session", "startedBy"],
  ["flotte:Screen", "session"], ["flotte:Job", "session"], ["flotte:Job", "requestedBy"],
];

/** Every write to the module's objects that its carrier does not make is refused (`guard`), also
 * one by a tenant administrator through the object API; no object of a marker type is ever
 * created. Placing, removing and moving run no hook. */
export const hooks: HookDef[] = [
  ...guarded.flatMap((type): HookDef[] => [
    { type, on: "create", phase: "before", op: "guard" },
    { type, on: "update", phase: "before", op: "guard" },
    { type, on: "delete", phase: "before", op: "guard" },
  ]),
  { type: "flotte:Screen", on: "text", phase: "before", op: "guard" },
  ...markers.map((type): HookDef => ({ type, on: "create", phase: "before", op: "guard" })),
  ...ends.flatMap(([type, end]): HookDef[] => [
    { type, on: "link", end, phase: "before", op: "guard" },
    { type, on: "unlink", end, phase: "before", op: "guard" },
  ]),
];
