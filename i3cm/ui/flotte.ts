// Pages of the fleet module.
// - "Fleets" (flotte/main, work): one tile per agent with its session's state, how long it has been
//   in it, mail waiting, a drone that does not answer. The detail starts and stops the session;
//   with a pane profile it shows the snapshot with its age, fetches a new one, shares the pane,
//   and shows the session's job under way or its last one (an input by its length, never its
//   text). An open task of the module at the agent or the fleet shows as a mark with its subject. The page never types into a pane: the kernel
//   takes input only with a token of the caller's own, so whoever may type gets the command lines
//   to copy (`i3cm sendkeys`, `i3cm showpane`), with the account id and never a token. Sessions
//   shared with the user outside the fleets they can see come in a list of their own. The
//   overview is read again every 15 s, but not while something typed, chosen or asked is open: then a
//   line at the top says from when the page is, once that is a minute ago.
// - "Manage fleets" (flotte/fleets, moduleadmin): create and retire fleets, bind the drone account,
//   add and remove agents, link agent accounts. Per agent it shows the state of its account (switched
//   off or not, token expiry with a warning 14 days ahead, when the code was redeemed, attempts with
//   a used code) and whether the agent registered its pane, and the lines to copy that make the
//   account and issue a code (`i3cm op`, with the caller's own token) and redeem it where the
//   fleet runs; the page itself holds no token and shows no raw HTTP call. A code pasted into the
//   page is sealed in the browser for the fleet's key (WebCrypto) and delivered to the drone
//   (`deliverCode`); the page shows the state of the enrolment and why an account cannot be used
//   (assignment ended, switched off, sponsor changed, waker on another drone). It warns when a
//   schedule of the module rests after repeated failures, and when the tasks module is too old.
// Everything goes through the module's operations and the kernel's snapshot route; the server
// checks every call. Texts from the pane are shown as text, never as markup.
import { I3cmElement, ApiError, el, objectHref } from "@i3cm/ui";
// for its effect: it defines <flotte-screen>. An import of the type alone is dropped by the translation.
import "./screen.ts";
import type { FlotteScreen } from "./screen.ts";

export interface SessionView {
  id: string;
  state: string;
  stateSince: string | null;
  mailSince: string | null;
  startedBy: string | null;
  droneSilent: boolean;
  /** `recorded` false: a right the session does not name; `byHand`: someone assigned it by hand;
   * `origin`: the kernel or another module made it */
  holders: { mode: string; account: string; recorded?: boolean; byHand?: boolean; origin?: string }[] | null;
}

/** Where the removal of an agent stands. */
export interface WipeView {
  requestedAt: string;
  /** asked for longer ago than a working drone needs, and no failure says why */
  waiting: boolean;
  failed: { failedAt: string; attempts: number; message: string } | null;
}

export interface AgentView {
  id: string;
  name: string;
  slot: number;
  profile: string;
  state: string;
  account: string | null;
  /** whether the agent registered its pane itself; null when the caller cannot tell */
  registered?: boolean | null;
  /** the state of an account the module made, for its sponsor: never a code or a token */
  accountInfo?: {
    active?: boolean; tokens?: number; tokenExpires?: string | null;
    redeemedAt?: string | null; attemptsAfterUse?: number | null; lastUsed?: string | null;
  } | null;
  /** who made the account: "module:flotte", "module:<other>", or "tenant", null or "" for an
   * account a tenant administrator made; absent when the server does not tell */
  accountOrigin?: string | null;
  a2aAgent?: string | null;
  /** whether the assignment of the agent profile to the account exists */
  assigned?: boolean;
  /** false when the account is switched off */
  accountActive?: boolean | null;
  enroll?: "none" | "delivered" | "enrolled" | "failed" | null;
  enrollError?: string | null;
  /** whether a sealed code is kept, which "Deliver again" sends to the drone once more */
  codeWaiting?: boolean;
  sponsorChanged?: boolean | null;
  /** whether the account's waker points to another drone than the fleet's */
  wakerStale?: boolean;
  /** whether the caller linked the account */
  linkedByMe?: boolean;
  /** the removal of an agent being removed; null when none waits (the page then says so) or the
   * caller does not read it */
  wipe?: WipeView | null;
  session?: SessionView;
  canStart?: boolean;
  /** also whoever may pass the pane on stops the session */
  canStop?: boolean;
  canShare?: boolean;
  canWrite?: boolean;
  canScreen?: boolean;
  /** the session's job under way or its last one, for readers of the job */
  job?: JobView | null;
  /** the module's open task at the agent, for readers of tasks */
  task?: TaskView | null;
  /** types of other modules at the agent or its session; absent when there are none. Until they are off,
   * every operation at the agent refuses */
  foreignTypes?: string[];
}

/** The module's task at an agent or a fleet. */
export interface TaskView {
  subject: string | null;
  status: string | null;
}

/** A job of a session: an input shows only by its length. */
export interface JobView {
  kind: string;
  state: string;
  seq: number;
  requestedAt: string | null;
  closedAt: string | null;
  error: string | null;
  inputLength: number | null;
}

/** The state of the module's schedules and of the tasks module, for fleet administrators. */
export interface Health {
  schedules: { op: string; id: string | null; state: string | null; failures: number | null }[];
  /** true when the tasks module is too old; null when it cannot be told */
  tasksOutdated: boolean | null;
}

export interface FleetView {
  id: string;
  name: string;
  state: string;
  maxAgents: number;
  profiles: string[];
  drone: string | null;
  sealKey: string;
  droneVersion: string;
  droneSilentSince?: string | null;
  task?: TaskView | null;
  /** per schedule the objects it cannot write */
  scheduleErrors?: Record<string, { items?: ScheduleError[]; more?: number }> | null;
  /** true when a job of the fleet should have ended at least five minutes ago */
  scheduleOverdue?: boolean;
  /** as for an agent */
  foreignTypes?: string[];
  agents: AgentView[];
}

/** An object (a session, an agent or the fleet) a schedule cannot write. */
export interface ScheduleError {
  object: string;
  error: string;
  since: string;
}

/** What `removeAgent`, `linkAccount` and `unlinkAccount` say about an account of the module that was kept, switched
 * off: what it still holds at the agent's room, as far as the caller reads it. */
interface KeptAnswer {
  accountKept?: string | null;
  foreignAssignments?: { assignment: string; profile: string }[];
  moreForeignAssignments?: boolean;
}

/** The answer of `removeAgent` and `unlinkAccount`: an account another module made, which stays active. */
interface RemoveAnswer extends KeptAnswer {
  foreignAccount?: { account: string; origin: string | null; a2aAgent: string | null } | null;
}

/** The answer of `unbindDrone`: the sessions that counted as running, and the agents passed over. */
interface UnbindAnswer {
  sessionsExited?: string[];
  passedOver?: string[];
}

/** The answer of `linkAccount`. */
interface LinkAnswer extends KeptAnswer {
  replaced?: string | null;
  relinked?: boolean;
}

export interface Overview {
  fleets: FleetView[];
  /** sessions shared with the caller whose fleet it cannot see */
  shared?: AgentView[];
  canAdmin: boolean;
  /** for fleet administrators; null for everyone else */
  health?: Health | null;
  now: string;
}

/** Characters the kernel takes in one input. */
export const MAX_KEYS = 1024;

/** The line that asks an agent to read its inbox. */
export const WAKE_LINE = "Check your a2a inbox.";

/** Ids as the kernel gives them (UUIDs, as the enrolment tool takes them); anything else gets no
 * command line. */
const ACCOUNT_ID = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;

/** The command lines to copy for an agent's pane; none for an id that is not one. */
export function commands(account: string): { input: string; wake: string; show: string } | null {
  if (!ACCOUNT_ID.test(account)) return null;
  return {
    input: `i3cm sendkeys ${account} --enter -`,
    wake: `i3cm sendkeys ${account} --enter -- "${WAKE_LINE}"`,
    show: `i3cm showpane ${account}`,
  };
}

/** Agent names as the module takes them; anything else gets no command line. */
const AGENT_NAME = /^[a-z0-9][a-z0-9-]{0,39}$/;

/** A line that runs an operation of the module with the caller's own token (`i3cm op`), for an
 * operation the kernel takes only with a token of the caller's own. */
function opLine(op: string, agent: string, extra = ""): string {
  return `i3cm op flotte ${op} --param agent=${agent}${extra}`;
}

/** The command lines for an agent's own account: make it, issue a code (its sponsor only; the
 * form with `force=true` while the agent runs), and redeem the code where the fleet runs, typed
 * without echo (`enroll`) or from a file (`enrollFile`), under the uid that owns the agent's
 * home. None for ids or names that are not ones. */
export function accountCommands(agent: string, name: string, account: string | null):
  { create?: string; code?: string; codeForce?: string; enroll?: string; enrollFile?: string } | null {
  if (!ACCOUNT_ID.test(agent) || !AGENT_NAME.test(name)) return null;
  if (!account) return { create: opLine("createAccount", agent) };
  if (!ACCOUNT_ID.test(account)) return null;
  const tool = `i3cm-flotte-enroll --agent ${name} --account ${account}`;
  return {
    code: opLine("issueCode", agent),
    codeForce: opLine("issueCode", agent, " --param force=true"),
    enroll: `docker exec -it -u <agent-uid> <container> ${tool}`,
    enrollFile: `docker exec -i -u <agent-uid> <container> ${tool} < <code-file>`,
  };
}

/** Characters of a sealed code the module takes. */
export const MAX_SEALED = 512;
/** Bytes of the fleet's key, of the one-time key, of the nonce and of the tag. */
const KEY_BYTES = 65;
const NONCE_BYTES = 12;
const TAG_BYTES = 16;
/** Bytes of a code (UTF-8) that fit: 512 Base64 characters hold 384 bytes. */
export const MAX_CODE_BYTES = (MAX_SEALED / 4) * 3 - KEY_BYTES - NONCE_BYTES - TAG_BYTES;
/** The info of the key derivation. */
export const SEAL_INFO = "i3cm-flotte seal v1";

/** Why a code could not be sealed: "empty", "too_long" or "key" (the fleet's key is unusable). */
export class SealError extends Error {
  constructor(readonly reason: "empty" | "too_long" | "key") {
    super(`cannot seal: ${reason}`);
    this.name = "SealError";
  }
}

function utf8(s: string) {
  const e = new TextEncoder().encode(s);
  const out = new Uint8Array(e.length);
  out.set(e);
  return out;
}

function fromBase64(s: string) {
  const b = atob(s);
  const out = new Uint8Array(b.length);
  for (let i = 0; i < b.length; i++) out[i] = b.charCodeAt(i);
  return out;
}

/** The bytes of a Base64 key; null for text that is not Base64. */
function keyBytes(s: string) {
  try {
    return fromBase64(s);
  } catch {
    return null;
  }
}

function toBase64(b: Uint8Array): string {
  let s = "";
  for (const x of b) s += String.fromCharCode(x);
  return btoa(s);
}

/** Seals a code for a fleet's key, in the browser and with WebCrypto only: an ECDH key pair on
 * P-256 made for this code alone, the shared secret through HKDF-SHA-256 (empty salt, info
 * `SEAL_INFO`) to an AES-256-GCM key, a random 12-byte nonce, the agent's id as additional data.
 * The answer is Base64 of the one-time public key (65 bytes, uncompressed), the nonce, and the
 * ciphertext with its tag. `sealKey`: Base64 of the fleet's uncompressed P-256 public key. */
export async function seal(sealKey: string, agent: string, code: string): Promise<string> {
  const data = utf8(code);
  if (data.length === 0) throw new SealError("empty");
  if (data.length > MAX_CODE_BYTES) throw new SealError("too_long");
  const raw = keyBytes(sealKey);
  if (!raw || raw.length !== KEY_BYTES || raw[0] !== 4) throw new SealError("key");
  const subtle = globalThis.crypto.subtle;
  const curve = { name: "ECDH", namedCurve: "P-256" };
  let fleetKey: CryptoKey;
  try {
    fleetKey = await subtle.importKey("raw", raw, curve, false, []);
  } catch {
    throw new SealError("key");
  }
  const pair = (await subtle.generateKey(curve, true, ["deriveBits"])) as CryptoKeyPair;
  const shared = await subtle.deriveBits({ name: "ECDH", public: fleetKey }, pair.privateKey, 256);
  const hkdf = await subtle.importKey("raw", shared, "HKDF", false, ["deriveKey"]);
  const key = await subtle.deriveKey(
    { name: "HKDF", hash: "SHA-256", salt: new Uint8Array(0), info: utf8(SEAL_INFO) },
    hkdf, { name: "AES-GCM", length: 256 }, false, ["encrypt"]);
  const nonce = globalThis.crypto.getRandomValues(new Uint8Array(NONCE_BYTES));
  const sealed = new Uint8Array(await subtle.encrypt({ name: "AES-GCM", iv: nonce, additionalData: utf8(agent) }, key, data));
  const eph = new Uint8Array(await subtle.exportKey("raw", pair.publicKey));
  const out = new Uint8Array(eph.length + nonce.length + sealed.length);
  out.set(eph);
  out.set(nonce, eph.length);
  out.set(sealed, eph.length + nonce.length);
  const text = toBase64(out);
  if (text.length > MAX_SEALED) throw new SealError("too_long");
  return text;
}

/** Enrolment errors after which the sealed code is kept and can be delivered again. */
export const DELIVER_AGAIN = ["host_down", "not_writable", "rate_limited", "rejected", "not_delivered"];

/** Enrolment errors the page explains in its own words. */
const ENROLL_ERRORS = [
  "stale_key", "code_expired", "host_down", "wrong_account", "not_writable", "token_lost",
  "rate_limited", "rejected", "drone_timeout", "not_joined", "outcome_unknown", "not_delivered",
];

/** The text for a job's error. Only an input can be "possibly not typed": nobody knows then who took
 * it. Any other job whose claim got lost just did not reach the drone. */
export function jobErrorKey(kind: string, error: string): string {
  return kind === "keys" && error === "not_delivered" ? "flotte-ui-possibly-not-typed" : `flotte-Job-error-${error}`;
}

/** Whether a code can be delivered to an agent now: its session is stopped or exited, the fleet
 * runs with a key, and the agent has an account. */
export function canDeliver(f: FleetView, a: AgentView): boolean {
  const st = a.session?.state ?? "stopped";
  return (st === "stopped" || st === "exited") && f.state === "running" && !!f.sealKey && !!a.account;
}

/** Whether "Deliver again" applies: a sealed code is kept after an error that keeps it. */
export function canDeliverAgain(a: AgentView): boolean {
  return !!a.codeWaiting && a.enroll === "failed" && !!a.enrollError && DELIVER_AGAIN.includes(a.enrollError);
}

/** The kind of an agent's account: "flotte" (made by this module), "admin" (made by a tenant
 * administrator), "module" (made by another module), or null when the page cannot tell. */
export function accountKind(a: AgentView): "flotte" | "admin" | "module" | null {
  if (!a.account || a.accountOrigin === undefined) return null;
  if (a.accountOrigin === null || a.accountOrigin === "" || a.accountOrigin === "tenant") return "admin";
  if (a.accountOrigin === "module:flotte") return "flotte";
  return "module";
}

/** Whether the agent's account is one the module made, and so is deleted when the agent goes or gets
 * another: `maybe` when the page cannot tell. */
export function ownAccount(a: AgentView): "yes" | "no" | "maybe" {
  if (!a.account) return "no";
  const kind = accountKind(a);
  if (a.accountInfo || kind === "flotte") return "yes";
  return kind ? "no" : "maybe";
}

/** Days a token's end is announced ahead. */
export const TOKEN_WARN_DAYS = 14;

/** Whether a token ends within `TOKEN_WARN_DAYS` of `now` (or has ended). */
export function tokenEndsSoon(expires: string | null | undefined, now: string): boolean {
  if (!expires) return false;
  const left = Date.parse(expires) - Date.parse(now);
  return Number.isFinite(left) && left <= TOKEN_WARN_DAYS * 86_400_000;
}

/** Error ids of the pane route that the page explains in its own words. */
const PANE_ERRORS = [
  "pane.no_provider", "pane.ambiguous", "pane.token_required", "pane.keys_too_long", "rights.denied",
  "operation.pane_only", "module.upgrade_pending", "module.no_runtime", "flotte.own_pane",
  // not of the pane routes: `sharePane` and the other operations for people
  "operation.human_only",
];

/** Error ids of the module's operations that the page explains in its own words. */
const MODULE_ERRORS = [
  "flotte.session_busy", "flotte.no_account", "flotte.fleet_not_running", "flotte.enroll_pending",
  "flotte.no_code", "flotte.bad_starter", "flotte.foreign_account", "flotte.invited_agent",
  "flotte.agent_removed", "flotte.bad_drone", "flotte.bad_name", "flotte.drone_outdated",
  "flotte.fleet_not_empty", "flotte.fleet_retired", "flotte.human_required", "flotte.inconsistent",
  "flotte.input_pending", "flotte.job_pending", "flotte.name_taken", "flotte.no_slot",
  "flotte.foreign_type", "flotte.session_not_running", "flotte.session_running", "flotte.unknown_profile",
];

/** Reasons of `flotte.bad_account` with a text of their own. */
const BAD_ACCOUNT_REASONS = [
  "account", "notA2aAccount", "notSponsorRequest", "notSponsor", "profileGrants", "foreignRoom", "admin",
  "guardian", "reserved", "delegated", "assign",
];

/** Signal class of a session state. */
export function signal(state: string): string {
  if (state === "trust_prompt" || state === "auth_prompt") return "attention";
  if (state === "running") return "ok";
  if (state === "exited") return "warning";
  if (state === "starting") return "busy";
  return "idle";
}

/** Whether nobody knows what a session does: the module set it to `exited` when it lost the drone, or it
 * was so before, and no drone has registered since. */
export function untoldState(fleetState: string | undefined, state: string): boolean {
  return fleetState === "requested" && state === "exited";
}

/** Makes special characters of an input visible before it is sent. */
export function visible(keys: string): string {
  return [...keys]
    .map((c) => {
      const n = c.codePointAt(0) ?? 0;
      if (c === " ") return "·";
      if (c === "\t") return "⇥";
      if (n < 0x20 || n === 0x7f || (n >= 0x80 && n < 0xa0)) return `<${n.toString(16).padStart(2, "0")}>`;
      if (/[\u00ad\u061c\u180e\u200b-\u200f\u2028-\u202e\u2060-\u2069\ufeff\u{e0000}-\u{e007f}]/u.test(c)) {
        return `<U+${n.toString(16).toUpperCase()}>`;
      }
      return c;
    })
    .join("");
}

/** Duration since an ISO time, in words. */
export function since(iso: string | null, now: string): string {
  if (!iso) return "";
  const s = Math.max(0, Math.round((Date.parse(now) - Date.parse(iso)) / 1000));
  if (s < 90) return `${s} s`;
  if (s < 90 * 60) return `${Math.round(s / 60)} min`;
  if (s < 48 * 3600) return `${Math.round(s / 3600)} h`;
  return `${Math.round(s / 86400)} d`;
}

/** How long a schedule fails at an object before the pages say so. */
const SCHEDULE_ERROR_MS = 5 * 60_000;

const READS = ["overview"];
/** How often the overview is read again, and how a new snapshot is waited for. */
export const TICK_MS = 15_000;
/** After this time a reading without an answer no longer keeps the regular one from starting anew. */
export const READING_MS = 60_000;
/** From this age on a page that waits with its reading says from when it is. */
export const OLD_MS = 60_000;
export const FOLLOW_MS = 2_000;
export const FOLLOW_TIMES = 5;

/** A pause that does not keep a test run alive. */
export function pause(ms: number): Promise<void> {
  return new Promise((done) => {
    const h = setTimeout(done, ms);
    (h as unknown as { unref?: () => void }).unref?.();
  });
}

/** The refusals of a moment: someone else holds the object, most often a run of the module's own
 * schedules, or wrote it between the operation's reading and its order (`version.changed`; the
 * repeat reads it anew). The kernel runs an operation in one order and answers so only before that
 * is committed: nothing was done, and it keeps no refusal for an `Idempotency-Key`. */
const HELD_ERRORS = ["lock.held", "order.retry", "version.changed"];
/** How often, and after what pause, the page repeats a call refused so. */
export const HELD_TIMES = 3;
export const HELD_MS = 1_000;

function heldOnly(e: unknown): boolean {
  return e instanceof ApiError && e.status === 409 && !!e.error_id && HELD_ERRORS.includes(e.error_id);
}

/** Refusals that pass by themselves, beside `HELD_ERRORS`. */
const PASSING_ERRORS = ["tenant.busy", "server.busy", "tx.too_many"];

/** Whether the kernel or another module refused what an operation of this module wrote: no error of
 * this module, no missing right or object (404), nothing that passes by itself. */
function refusedElsewhere(e: ApiError): boolean {
  return [400, 409, 422].includes(e.status) && !!e.error_id && !e.error_id.startsWith("flotte.")
    && ![...HELD_ERRORS, ...PASSING_ERRORS, "rights.denied"].includes(e.error_id);
}

/** A text of the kernel or a module as a sentence of its own, for another text to follow. */
function sentence(text: string): string {
  return /[.!?:]\s*$/.test(text) ? text : `${text}.`;
}

/** The error id of a refusal, with those of the violations it lists. */
function refusalIds(e: ApiError): string[] {
  const list = (e.params as { violations?: unknown } | null | undefined)?.violations;
  const ids = (Array.isArray(list) ? list : []).map((v) => v?.error_id).filter((x) => typeof x === "string");
  return [...new Set([e.error_id as string, ...ids])];
}

/** The kernel's reason against a deletion the module asked about, where it is something else than a
 * reference (`params.kernelError`). */
function kernelReason(e: ApiError): string | null {
  const reason = (e.params as { kernelError?: unknown } | null | undefined)?.kernelError;
  return typeof reason === "string" && reason ? reason : null;
}

/** Which text (`flotte-ui-reason-…`) tells such a reason in words. */
function reasonText(id: string): "room" | "frozen" | "rights" | "integrity" | "other" {
  if (id === "room.not_empty") return "room";
  if (id === "object.frozen") return "frozen";
  if (id.startsWith("rights.") || id.startsWith("grant.")) return "rights";
  if (id === "integrity.violated" || id === "cardinality.violated") return "integrity";
  return "other";
}

/** Whether such a refusal is about `account`, which the call was to delete: it names the account in
 * its `params`, or an object outside this module fell below the minimum of a reference. The kernel
 * names that object and the reference then, never the deleted object that the link was lost to. */
function holdsAccount(e: ApiError, account: string): boolean {
  if (JSON.stringify(e.params ?? {}).toLowerCase().includes(account.toLowerCase())) return true;
  const list = (e.params as { violations?: unknown } | null | undefined)?.violations;
  return e.error_id === "integrity.violated" && Array.isArray(list) && list.some((v) => v?.error_id === "cardinality.violated"
    && v.count < v.min && typeof v.reference === "string" && !v.reference.startsWith("flotte:"));
}

/** The account a call is to delete, and how to make the call again so that it is kept instead. */
interface Deletes {
  account: string;
  /** the text of the button */
  keep: string;
  again: () => void;
}

/** A reference in the way of a deletion: `object` holds it in `field`, declared by `type`. */
interface Blocker {
  object: string;
  type: string;
  field: string;
  /** the object to be deleted; null where the caller may not read it */
  target: string | null;
  /** it is pending in this open transaction */
  transaction?: string;
}

/** How many references the page lists: the note stays in sight above the page and must leave room for it. */
const BLOCKERS_SHOWN = 10;

/** What `object.referenced` names: the references the caller may see (the kernel names 100 at most), how
 * many of them there are (`total`, with `capped` at least so many), and whether there are others (`hidden`).
 * An answer that has not the kernel's form names nothing and counts as one the caller may not see. */
function blockersOf(e: ApiError): { named: Blocker[]; total: number; capped: boolean; hidden: boolean; settings: boolean } {
  const p = (e.params ?? {}) as Record<string, unknown>;
  const list: unknown[] = Array.isArray(p.blockers) ? p.blockers : [];
  const named = list.filter((b): b is Blocker => {
    const x = b as Partial<Blocker> | null;
    return typeof x?.object === "string" && typeof x.type === "string" && typeof x.field === "string";
  });
  const total = Math.max(typeof p.total === "number" ? p.total : 0, named.length);
  return { named, total, capped: p.total_capped === true, hidden: p.more_hidden === true || named.length === 0, settings: p.hidden_settings === true };
}

/** Runs a call and repeats it as it is after a refusal of a moment. Never after anything else: a
 * lost connection, a timeout or a 5xx leaves open whether the call took effect. */
export async function repeated<T>(call: () => Promise<T>): Promise<T> {
  for (let n = 0; ; n++) {
    try {
      return await call();
    } catch (e) {
      if (n >= HELD_TIMES || !heldOnly(e)) throw e;
    }
    await pause(HELD_MS);
  }
}

/** The answer of `GET /v1/agents/{account}/pane`: without a right to the snapshot, no `text`. */
interface PaneView {
  text?: string | null;
  ageSeconds: number | null;
  job?: string;
  reason?: string;
}

/** A link to an object; text only for what is not an object id. */
export function link(id: string, text: string = id): HTMLElement | string {
  try {
    return el("a", { href: objectHref(id) }, text);
  } catch {
    return text;
  }
}

abstract class FlottePage extends I3cmElement {
  /** What became of the last action. */
  protected note: HTMLElement = el("div", { class: "flotte-note", role: "status", "aria-live": "polite", "aria-atomic": "true" });
  /** From when the page is, while it waits with its reading; empty otherwise. A status of its own, so
   * that neither text is read out again because of the other. */
  private waits: HTMLElement = el("div", { class: "flotte-waits", role: "status", "aria-live": "polite", "aria-atomic": "true" });
  /** Both stay in sight while the page scrolls below them: the button or the field may be far down a long list. */
  protected top: HTMLElement = el("div", {
    class: "flotte-top",
    // the shadow covers the padding of the frame's page above it, where the text would show through
    style: "position:sticky;top:0;z-index:2;box-shadow:0 -16px 0 0 var(--colorNeutralBackground1,Canvas);background:var(--colorNeutralBackground1,Canvas);color:var(--colorNeutralForeground1,CanvasText)",
  }, this.note, this.waits);
  protected data: Overview | null = null;
  private loaded = false;
  /** The number of the newest reading, the only one that is shown, and since when it is under way. */
  private newest = 0;
  private began: number | null = null;
  /** When the reading began whose answer the page shows, by the browser's clock. */
  private readAt = 0;
  /** Whether the note says that a reading failed: the next one that works takes it away. */
  private unread = false;
  /** The fields of the last render with the value each was drawn with, and the place of the open question. */
  private fields: { field: HTMLInputElement | HTMLSelectElement; drawn: string }[] = [];
  protected question: HTMLElement | null = null;

  override update(): void {
    if (this.loaded) return;
    this.loaded = true;
    void this.reload();
    const again = () => {
      if (this.isConnected) return void this.regular();
      clearInterval(h);
      document.removeEventListener("visibilitychange", again);
    };
    const h = setInterval(again, TICK_MS);
    (h as unknown as { unref?: () => void }).unref?.();
    // back in sight, the page reads at once what it left out while hidden
    document.addEventListener("visibilitychange", again);
  }

  /** The regular reading. A page nobody sees reads nothing, and none begins while another is under way. */
  private async regular(): Promise<void> {
    if (document.visibilityState === "hidden") return;
    this.passed();
    if (!this.quiet()) return this.waiting();
    const underWay = this.began !== null && Math.abs(Date.now() - this.began) < READING_MS;
    if (!underWay) await this.reload(() => this.quiet());
  }

  /** Says from when the page is, once that is `OLD_MS` ago. Nothing else is drawn, and a text that
   * stands there already is not set again: it would be read out anew. The next reading shown takes it away. */
  private waiting(): void {
    if (!this.data || Date.now() - this.readAt < OLD_MS) return;
    const at = new Date(this.readAt);
    const today = at.toDateString() === new Date().toDateString();
    const form: Intl.DateTimeFormatOptions = {
      ...(today ? {} : { day: "2-digit", month: "2-digit" }), hour: "2-digit", minute: "2-digit", hourCycle: "h23",
    };
    const text = this.t("flotte-ui-waits", { at: at.toLocaleString(this.lang || undefined, form) });
    if (this.waits.textContent !== text) this.waits.replaceChildren(text);
  }

  /** What changes on the page with time alone, without a reading. */
  protected passed(): void {}

  /** Whether the regular reading may render now: it would take away what someone typed or chose, a
   * pasted code among it, and an open question. */
  private quiet(): boolean {
    return !this.question && this.fields.every((f) => (f.field.value ?? "") === f.drawn);
  }

  /** Has the regular reading wait while the field has another value than it was drawn with. */
  protected watched<T extends HTMLInputElement | HTMLSelectElement>(field: T): T {
    this.fields.push({ field, drawn: field.value ?? "" });
    return field;
  }

  /** The fields and the question of the last render go: the page is drawn anew. */
  protected anew(): void {
    this.fields = [];
    this.question = null;
  }

  /** Calls an operation. One key for all repeats: the kernel runs it once at most. */
  protected async op<T>(name: string, params: Record<string, unknown>): Promise<T> {
    const headers: Record<string, string> = { "Content-Type": "application/json" };
    if (!READS.includes(name)) headers["Idempotency-Key"] = crypto.randomUUID();
    const body = JSON.stringify(params);
    const r = await repeated(() => this.api(`/v1/modules/flotte/ops/${name}`, { method: "POST", headers, body }));
    return (await r.json()) as T;
  }

  /** Shows an error. When the module could not delete an agent's account
   * (`flotte.account_not_deleted`, from `removeAgent` or `linkAccount`), the page says so in its
   * own words, with the reason and the way out. A refusal the kernel or another module gives only
   * at the end of the order arrives as it is and is shown so, with its hint. Error ids stand only under
   * "Technical details".
   * `deletes`: the account the call was to delete; the way out stands beside such a refusal only
   * where it is about that account (`holdsAccount`). `object.referenced` lists what points to it.
   * `anyway`: asks, in the place it is given, whether to call again without asking what points to the
   * agent. `retry`: makes the same call again.
   * `pane`: the error came from the pane route, whose `rights.denied` means no right to type into the pane. */
  protected fail(e: unknown, pane = false, deletes: Deletes | null = null, anyway?: (at: HTMLElement) => void, retry?: () => void): void {
    let text: HTMLElement | string = String(e);
    if (e instanceof SealError) {
      text = this.t(`flotte-ui-seal-error-${e.reason.replace("_", "-")}`);
    } else if (e instanceof ApiError) {
      const params = (e.params ?? {}) as Record<string, unknown>;
      const elsewhere = refusedElsewhere(e);
      const said = [e.description && e.hint ? sentence(e.description) : e.description, e.hint].filter((x) => !!x).join(" ");
      const reason = typeof params.reason === "string" ? params.reason
        : typeof params.kernelError === "string" ? params.kernelError : null;
      if (e.error_id === "flotte.account_not_deleted") {
        text = el("span", { class: "flotte-way-out" }, this.t("flotte-ui-delete-account-failed"), ...(reason ? [" ", this.technical(reason)] : []));
      } else if (heldOnly(e)) {
        text = this.t("flotte-ui-error-lock-held");
      } else if (e.error_id === "flotte.probe_unavailable") {
        text = this.untold(e, deletes, anyway, retry);
      } else if (e.error_id === "flotte.agent_referenced") {
        text = this.agentReferenced(e, anyway);
      } else if (deletes && (e.error_id === "object.referenced" || e.error_id === "flotte.account_referenced")) {
        text = this.referenced(e, deletes);
      } else if (deletes && elsewhere && holdsAccount(e, deletes.account)) {
        text = el("span", { class: "flotte-way-out" }, sentence(said), " ", this.t("flotte-ui-delete-account-refused"), " ", this.technical(...refusalIds(e)));
      } else if (e.error_id === "flotte.agent_removed" && params.fleet) {
        text = this.t("flotte-ui-unbind-removing");
      } else if (e.error_id && MODULE_ERRORS.includes(e.error_id)) {
        text = this.t(`flotte-ui-error-${e.error_id.replace(".", "-")}`);
      } else if (e.error_id === "flotte.bad_parameters") {
        text = reason === "memberTaken"
          ? this.t("flotte-ui-error-flotte-bad_parameters-memberTaken")
          : `${this.t("flotte-ui-error-flotte-bad_parameters")}${typeof params.parameter === "string" ? ` (${params.parameter})` : ""}`;
      } else if (e.error_id === "flotte.bad_account") {
        if (reason && BAD_ACCOUNT_REASONS.includes(reason)) text = this.t(`flotte-ui-error-flotte-bad_account-${reason}`);
        else if (reason) text = el("span", {}, this.t("flotte-ui-error-flotte-bad_account"), " ", this.technical(reason));
        else text = this.t("flotte-ui-error-flotte-bad_account");
      } else if (e.error_id === "rights.denied" && !pane) {
        text = this.t("flotte-ui-error-no-right");
      } else {
        text = e.error_id && PANE_ERRORS.includes(e.error_id)
          ? this.t(`flotte-ui-error-${e.error_id.replace(".", "-")}`)
          : elsewhere ? el("span", {}, sentence(said), " ", this.technical(...refusalIds(e))) : said;
      }
    }
    this.refused(text);
  }

  /** The kernel deletes nothing another object still points to: offers to keep the account, where the
   * references are to it, and names the objects as far as the caller reads them. */
  private referenced(e: ApiError, deletes: Deletes): HTMLElement {
    const { named, total, hidden } = blockersOf(e);
    const about = hidden || total > named.length || named.some((b) => !b.target || b.target.toLowerCase() === deletes.account.toLowerCase());
    const other = kernelReason(e);
    return this.listed(e, "flotte-ui-referenced",
      about ? [el("p", {}, this.t(other ? "flotte-ui-other-keep" : "flotte-ui-referenced-keep")), this.keepInstead(deletes)] : []);
  }

  /** Something still points to the agent, so nothing was removed. The way out is where the references are,
   * or to remove the agent's home all the same; the agent then stays "being removed" until they are ended. */
  private agentReferenced(e: ApiError, anyway?: (at: HTMLElement) => void): HTMLElement {
    return this.listed(e, "flotte-ui-agent-referenced", anyway ? this.removeAnyway("flotte-ui-agent-referenced-anyway", anyway) : []);
  }

  /** The kernel could not tell what stands in the way, most often because somebody holds an object: the way
   * out is to try again. The others come after it, for a reason that does not pass. */
  private untold(e: ApiError, deletes: Deletes | null, anyway?: (at: HTMLElement) => void, retry?: () => void): HTMLElement {
    const box = el("div", { class: "flotte-way-out" }, el("p", {}, this.t("flotte-ui-untold")));
    if (retry) box.append(el("div", { class: "flotte-actions" }, el("button", { type: "button", "data-do": "try-again", onclick: retry }, this.t("flotte-ui-try-again"))));
    // the answer names the account where the question was about it
    if ((e.params as { account?: unknown } | null | undefined)?.account) {
      if (deletes) box.append(el("p", {}, this.t("flotte-ui-untold-keep")), this.keepInstead(deletes));
    } else if (anyway) box.append(...this.removeAnyway("flotte-ui-untold-anyway", anyway));
    box.append(this.technical(kernelReason(e) ?? ""));
    return box;
  }

  private keepInstead(deletes: Deletes): HTMLElement {
    return el("div", { class: "flotte-actions" }, el("button", { type: "button", "data-do": "keep-instead", onclick: deletes.again }, deletes.keep));
  }

  /** The offer to remove the agent all the same, with the place of the question that comes first. */
  private removeAnyway(text: string, anyway: (at: HTMLElement) => void): HTMLElement[] {
    const at = el("div", {});
    return [el("p", {}, this.t(text)),
      el("div", { class: "flotte-actions" }, el("button", { type: "button", "data-do": "remove-anyway", onclick: () => anyway(at) }, this.t("flotte-ui-remove-anyway"))), at];
  }

  /** Error ids, for whoever is asked for help: folded away, as they tell the reader nothing. */
  private technical(...ids: string[]): HTMLElement {
    return el("details", { class: "flotte-technical" }, el("summary", {}, this.t("flotte-ui-technical")), el("code", {}, ids.join(", ")));
  }

  /** A refusal in the order it is read: `text`, or that nothing was changed and the kernel's reason in words,
   * where that is something else than a reference; then what stands in the way, as far as the answer names it;
   * then the ways out, which speak of both. The list is short and scrolls by itself, and so does the whole: the
   * note stays at the top of the window, and what does not fit there would be out of reach. */
  private listed(e: ApiError, text: string, waysOut: HTMLElement[]): HTMLElement {
    const { named, total, capped, hidden, settings } = blockersOf(e);
    const reason = kernelReason(e);
    const box = el("div", { class: "flotte-way-out", style: "max-height:70vh;overflow:auto" }, el("p", {}, this.t(reason ? "flotte-ui-unchanged" : text)));
    if (reason) box.append(el("p", { "data-notice": "kernel-error" }, this.t(`flotte-ui-reason-${reasonText(reason)}`)));
    if (named.length) {
      const shown = named.slice(0, BLOCKERS_SHOWN);
      box.append(el("ul", { style: "max-height:30vh;overflow:auto" }, ...shown.map((b) => el("li", { "data-blocker": b.object }, link(b.object, b.object), ` (${b.type}.${b.field})`,
        b.transaction ? ` ${this.t("flotte-ui-referenced-pending")}` : ""))));
    }
    const rest = total - Math.min(named.length, BLOCKERS_SHOWN);
    if (named.length && (rest > 0 || capped)) {
      box.append(el("p", { "data-notice": "rest" }, this.t("flotte-ui-referenced-rest", { count: `${rest}${capped ? "+" : ""}` })));
    }
    // a reason without a list has said all there is
    const list = named.length > 0 || !reason;
    if (hidden && list) box.append(el("p", { "data-notice": "more-blockers" }, this.t(named.length ? "flotte-ui-referenced-more" : "flotte-ui-referenced-hidden")));
    if (settings && list) box.append(el("p", { "data-notice": "settings" }, this.t("flotte-ui-referenced-settings")));
    box.append(...waysOut);
    if (reason) box.append(this.technical(reason));
    return box;
  }

  private refused(text: HTMLElement | string): void {
    this.unread = false;
    this.note.replaceChildren(el("strong", {}, this.t("flotte-ui-error")), ": ", text);
  }

  /** Hands the id of an account from a field on. The operations take ids only: the kernel finds no
   * account by its login name for a caller who may not list accounts, so the page says what it needs
   * and calls nothing. */
  protected withAccount(field: HTMLInputElement, run: (id: string) => void): void {
    const id = (field.value ?? "").trim().toLowerCase();
    if (ACCOUNT_ID.test(id)) run(id);
    else this.refused(this.t("flotte-ui-account-id"));
  }

  /** Runs an operation and reads the overview again; `after` may put a notice from the answer into
   * the note. `deletes`: the account the operation is to delete, for its error. `again`: whether the
   * operation is called once more after this error. `anyway`: for `fail`. */
  protected async act<T = unknown>(name: string, params: Record<string, unknown>, after?: (answer: T) => void, deletes: Deletes | null = null, again?: (e: unknown) => Promise<boolean>, anyway?: (at: HTMLElement) => void): Promise<void> {
    try {
      const answer = await this.op<T>(name, params).catch(async (e) => {
        if (!again || !(await again(e))) throw e;
        return this.op<T>(name, params);
      });
      this.note.replaceChildren();
      this.unread = false;
      this.changed();
      // the notice comes last: rendering puts the note into the page anew, and a reader of the page
      // hears only what changes in it afterwards
      await this.reload();
      after?.(answer);
    } catch (e) {
      this.fail(e, false, deletes, anyway, () => void this.act(name, params, after, deletes, again, anyway));
    }
  }

  /** Reads the overview and shows it. Whether it is shown is asked once the answer is there: only the
   * newest reading is, never an older one whose answer comes later, and only if it `may`, as someone
   * may have begun to type meanwhile. Otherwise the answer, or the error, is dropped. */
  async reload(may: () => boolean = () => true): Promise<void> {
    const n = ++this.newest;
    const at = Date.now();
    this.began = at;
    const shown = () => n === this.newest && may();
    try {
      const data = await this.op<Overview>("overview", {});
      if (!shown()) return;
      this.data = data;
      this.readAt = at;
      this.waits.replaceChildren();
      if (this.unread) this.note.replaceChildren();
      this.unread = false;
      this.render();
    } catch (e) {
      if (!shown()) return;
      this.fail(e);
      this.unread = true;
      this.anew();
      this.waits.replaceChildren();
      this.replaceChildren(this.top);
    } finally {
      if (n === this.newest) this.began = null;
    }
  }

  protected abstract render(): void;

  protected state(prefix: string, value: string): string {
    return this.t(`flotte-${prefix}-state-${value}`);
  }

  /** What keeps the module's schedules from this fleet. A failure is told once it lasts five
   * minutes: most pass by themselves. */
  protected scheduleWarnings(f: FleetView, now: string): HTMLElement[] {
    const out: HTMLElement[] = [];
    if (f.scheduleOverdue === true) {
      out.push(el("p", { class: "flotte-warning", "data-schedule": "overdue" }, this.t("flotte-ui-schedule-overdue")));
    }
    for (const [op, slot] of Object.entries(f.scheduleErrors ?? {})) {
      const old = (slot?.items ?? []).filter((e) => Date.parse(now) - Date.parse(e.since) >= SCHEDULE_ERROR_MS);
      for (const e of old) {
        const a = f.agents.find((x) => x.id === e.object || x.session?.id === e.object);
        out.push(el("p", { class: "flotte-warning", "data-schedule": `${op}-${e.object}` },
          this.t("flotte-ui-schedule-error", { op, name: a?.name ?? (e.object === f.id ? f.name : e.object), error: e.error, since: since(e.since, now) })));
      }
      if (old.length > 0 && (slot.more ?? 0) > 0) {
        out.push(el("p", { class: "flotte-warning", "data-schedule": `${op}-more` },
          this.t("flotte-ui-schedule-more", { op, count: String(slot.more) })));
      }
    }
    return out;
  }

  /** Why nothing can be done at an agent or a fleet that carries types of other modules, and which. */
  protected foreignMark(types: string[] | undefined): HTMLElement[] {
    if (!types || types.length === 0) return [];
    return [el("p", { class: "flotte-warning", "data-notice": "foreign-types" }, this.t("flotte-ui-foreign-types", { types: types.join(", ") }))];
  }

  /** The mark "Task" with the subject of the module's open task, as text. */
  protected taskMark(task: TaskView | null | undefined): HTMLElement[] {
    if (!task || !task.subject || task.status === "done" || task.status === "cancelled") return [];
    return [el("span", { class: "flotte-task", "data-task": "" }, el("strong", {}, this.t("flotte-ui-task")), " ", task.subject)];
  }
}

// ---------------------------------------------------------------------------------------------
// Page "Fleets"

export class FlotteMain extends FlottePage {
  private open: string | null = null;
  /** per agent: the snapshot, kept across renders */
  private screens = new Map<string, FlotteScreen>();

  protected render(): void {
    const d = this.data;
    if (!d) return;
    this.anew();
    const body = el("div", { class: "flotte-body" });
    const shared = d.shared ?? [];
    if (d.fleets.length === 0 && shared.length === 0) body.append(el("p", {}, this.t("flotte-ui-no-fleets")));
    for (const f of d.fleets) {
      const tiles = el("div", { class: "flotte-tiles", role: "list" });
      for (const a of f.agents) tiles.append(this.tile(f, a, d.now));
      if (f.agents.length === 0) tiles.append(el("p", {}, this.t("flotte-ui-no-agents")));
      body.append(
        el("section", { class: "flotte-fleet", "data-fleet": f.id },
          el("h3", {}, link(f.id, f.name), " · ", this.state("Fleet", f.state)),
          ...this.foreignMark(f.foreignTypes),
          ...this.taskMark(f.task),
          ...this.scheduleWarnings(f, d.now),
          tiles),
      );
    }
    if (shared.length > 0) {
      const tiles = el("div", { class: "flotte-tiles", role: "list" });
      for (const a of shared) tiles.append(this.tile(null, a, d.now));
      body.append(el("section", { class: "flotte-fleet", "data-shared": "" }, el("h3", {}, this.t("flotte-ui-shared")), tiles));
    }
    const agent = this.agent();
    this.replaceChildren(this.top, body, ...(agent ? [this.detail(agent[0], agent[1])] : []));
  }

  /** The snapshots grow older. */
  protected override passed(): void {
    for (const s of this.screens.values()) s.aged();
  }

  private agent(): [FleetView | null, AgentView] | null {
    for (const f of this.data?.fleets ?? []) for (const a of f.agents) if (a.id === this.open) return [f, a];
    for (const a of this.data?.shared ?? []) if (a.id === this.open) return [null, a];
    return null;
  }

  private tile(f: FleetView | null, a: AgentView, now: string): HTMLElement {
    const s = a.session;
    const st = s?.state ?? "stopped";
    const untold = untoldState(f?.state, st);
    const sign = untold ? "idle" : signal(st);
    const lines: (HTMLElement | string)[] = [
      el("strong", {}, a.name),
      el("span", { class: `flotte-state flotte-signal-${sign}` }, untold ? this.t("flotte-ui-session-untold") : this.state("Session", st)),
      el("span", { class: "flotte-since" }, `${this.t("flotte-ui-since")} ${since(s?.stateSince ?? null, now)}`),
    ];
    if (s?.mailSince) lines.push(el("span", { class: "flotte-mail" }, `${this.t("flotte-ui-mail-since")} ${since(s.mailSince, now)}`));
    if (f && (s?.droneSilent || f.state !== "running")) lines.push(el("span", { class: "flotte-silent" }, this.t("flotte-ui-drone"), ": ", this.state("Fleet", f.state)));
    if (a.state === "removing") lines.push(el("span", {}, this.state("Agent", a.state)));
    if (a.registered === false) lines.push(el("span", { class: "flotte-not-registered-mark" }, this.t("flotte-ui-not-registered-short")));
    if (a.foreignTypes?.length) lines.push(el("span", { class: "flotte-foreign-types-mark" }, this.t("flotte-ui-foreign-types-short")));
    lines.push(...this.taskMark(a.task));
    return el("button", {
      type: "button", role: "listitem", class: `flotte-tile flotte-signal-${sign}`, "data-agent": a.id,
      "aria-pressed": a.id === this.open ? "true" : "false",
      onclick: () => {
        this.open = a.id === this.open ? null : a.id;
        this.render();
        if (this.open) this.opened(a);
      },
    }, ...lines.flatMap((x, i) => (i === 0 ? [x] : [" · ", x])));
  }

  /** What an opened detail reads once: the snapshot. */
  private opened(a: AgentView): void {
    if (a.canScreen && a.account && !a.foreignTypes?.length) void this.show(a);
  }

  private screenOf(a: AgentView): FlotteScreen {
    let screen = this.screens.get(a.id);
    if (!screen) {
      screen = document.createElement("flotte-screen") as FlotteScreen;
      this.screens.set(a.id, screen);
    }
    Object.assign(screen, { api: this.api, t: this.t, lang: this.lang, theme: this.theme });
    return screen;
  }

  /** The session's job under way or its last one: kind, state, error; an input by its length. */
  private currentJob(j: JobView | null | undefined): HTMLElement | string {
    if (!j) return "";
    return el("div", { class: "flotte-job", "data-job": String(j.seq) },
      el("h4", {}, this.t("flotte-ui-current-job")),
      el("p", {}, this.t(`flotte-Job-kind-${j.kind}`), " → ", this.t(`flotte-Job-state-${j.state}`),
        j.error ? ` (${this.t(jobErrorKey(j.kind, j.error))})` : "",
        j.kind === "keys" && j.inputLength != null ? ` · ${this.t("flotte-ui-input-length", { length: j.inputLength })}` : ""));
  }

  private detail(f: FleetView | null, a: AgentView): HTMLElement {
    const s = a.session;
    const box = el("section", { class: "flotte-detail", "data-detail": a.id },
      el("h3", {}, link(a.id, a.name), f ? ` · ${f.name} · ${this.t("flotte-ui-slot")} ${a.slot} · ${a.profile}` : ""),
      ...this.foreignMark(a.foreignTypes),
      ...this.taskMark(a.task));
    if (!s || a.foreignTypes?.length) return box;
    const st = s.state;
    const startable = st === "stopped" || st === "exited";
    if (startable ? a.canStart : a.canStop) {
      box.append(el("div", { class: "flotte-actions" },
        startable
          ? el("button", { type: "button", "data-do": "start", onclick: () => void this.act("startSession", { agent: a.id }) }, this.t("flotte-ui-start"))
          : el("button", { type: "button", "data-do": "stop", onclick: () => void this.act("stopSession", { agent: a.id }) }, this.t("flotte-ui-stop"))));
    }
    if (!a.canScreen) {
      // the hint only where it helps: somebody started the session, and the caller cannot share it themselves
      const ask = !startable && !a.canShare;
      box.append(el("p", { class: "flotte-no-screen" }, this.t("flotte-ui-screen-no-right"), ask ? ` ${this.t("flotte-ui-screen-ask")}` : ""));
      if (a.canShare) box.append(this.share(a));
      return box;
    }
    if (!a.account) {
      // the pane routes go through the agent's account; without one there is nothing to show
      box.append(el("p", { class: "flotte-no-account" }, this.t("flotte-ui-no-account")));
    } else {
      if (a.registered === false) {
        box.append(el("p", { class: "flotte-not-registered" }, this.t("flotte-ui-not-registered")));
      }
      box.append(el("div", { class: "flotte-actions" },
        el("button", { type: "button", "data-do": "show", onclick: () => { void this.show(a); void this.reload(); } }, this.t("flotte-ui-refresh"))),
        this.screenOf(a));
      if (a.canWrite) box.append(this.commandLines(a.account));
    }
    if (a.canShare) box.append(this.share(a));
    box.append(this.currentJob(a.job));
    return box;
  }

  /** The snapshot through the kernel's pane route; a newer one on its way is waited for. */
  async show(a: AgentView): Promise<void> {
    if (!a.account) return;
    const screen = this.screenOf(a);
    try {
      for (let n = 0; ; n++) {
        const path = `/v1/agents/${encodeURIComponent(a.account)}/pane`;
        const r = await repeated(() => this.api(path));
        const v = (await r.json()) as PaneView;
        screen.show(v.text ?? null, v.ageSeconds, !!v.job);
        if (!v.job || n >= FOLLOW_TIMES) return;
        await pause(FOLLOW_MS);
      }
    } catch (e) {
      this.fail(e, true);
    }
  }

  /** The command lines to copy for whoever may type: the account id, never a token. */
  private commandLines(account: string): HTMLElement {
    const c = commands(account);
    const box = el("div", { class: "flotte-commands" }, el("h4", {}, this.t("flotte-ui-commands")));
    if (!c) {
      box.append(el("p", { class: "flotte-no-command" }, this.t("flotte-ui-command-bad-id")));
      return box;
    }
    const line = (name: string, label: string, text: string) =>
      el("div", { class: "flotte-command", "data-command": name },
        el("span", {}, label), " ", el("code", {}, text), " ",
        el("button", {
          type: "button", "data-copy": name,
          onclick: () => void (globalThis.navigator?.clipboard?.writeText(text) ?? Promise.resolve()).catch(() => undefined),
        }, this.t("flotte-ui-copy")));
    box.append(
      el("p", { class: "flotte-commands-why" }, this.t("flotte-ui-commands-why")),
      line("input", this.t("flotte-ui-command-input"), c.input),
      line("wake", this.t("flotte-ui-command-wake"), c.wake),
      line("show", this.t("flotte-ui-command-show"), c.show),
      el("p", { class: "flotte-warning" }, this.t("flotte-ui-input-warning")),
      el("p", { class: "flotte-limit" }, this.t("flotte-ui-input-limit")));
    return box;
  }

  private share(a: AgentView): HTMLElement {
    const to = this.watched(el("input", { type: "text", "aria-label": this.t("flotte-ui-share-account") }) as HTMLInputElement);
    const mode = this.watched(el("select", { "aria-label": this.t("flotte-ui-share-mode") },
      el("option", { value: "read" }, this.t("flotte-ui-mode-read")),
      el("option", { value: "write" }, this.t("flotte-ui-mode-write"))) as HTMLSelectElement);
    const list = el("ul", {});
    for (const h of a.session?.holders ?? []) {
      // the right of whoever started the session ends with the session, and with nothing else
      const left = h.recorded === false;
      // someone who got this right otherwise need not have started any session
      const given = !!(h.byHand || h.origin);
      const mode = left && h.mode === "owner" ? (given ? "flotte-ui-mode-owner-given" : "flotte-ui-mode-owner-left") : `flotte-ui-mode-${h.mode}`;
      list.append(el("li", { "data-holder": h.account }, link(h.account, h.account), ` (${this.t(mode)}) `,
        h.byHand ? this.t("flotte-ui-holder-by-hand") : h.origin ? this.t("flotte-ui-holder-origin", { origin: h.origin }) : h.mode === "owner" && !left ? "" : el("button", { type: "button", "data-do": "unshare", onclick: () => void this.act("unsharePane", { agent: a.id, to: h.account }) }, this.t("flotte-ui-unshare"))));
    }
    return el("div", { class: "flotte-share" }, el("h4", {}, this.t("flotte-ui-share")), list,
      el("label", {}, this.t("flotte-ui-share-account"), " ", to), mode,
      el("button", { type: "button", "data-do": "share", onclick: () => this.withAccount(to, (id) => void this.act("sharePane", { agent: a.id, to: id, mode: mode.value })) }, this.t("flotte-ui-share")));
  }
}

// ---------------------------------------------------------------------------------------------
// Page "Manage fleets"

export class FlotteFleets extends FlottePage {
  /** Asks in the place `at` of the agent's row, with a button per choice and one to do nothing. With
   * the choice `keep` stands when to take it. `run` gets the choice. */
  private ask<C extends string>(at: HTMLElement, name: "remove" | "link" | "unlink" | "anyway", text: string, choices: C[], run: (choice: C) => void): void {
    const close = () => { this.question?.replaceChildren(); this.question = null; };
    close();
    const choice = (what: C) =>
      el("button", { type: "button", "data-do": `${name}-${what}`, onclick: () => { close(); run(what); } }, this.t(`flotte-ui-${name}-${what}`));
    const cancel = el("button", { type: "button", "data-do": `${name}-cancel`, onclick: close }, this.t("flotte-ui-cancel"));
    at.replaceChildren(el("div", { class: "flotte-question", role: "group", "aria-labelledby": "flotte-question-text", "data-question": name },
      el("p", { id: "flotte-question-text" }, text), choices.some((c) => c === "keep") ? el("p", {}, this.t("flotte-ui-keep-hint")) : "",
      el("div", { class: "flotte-actions" }, ...choices.map(choice), cancel)));
    this.question = at;
    cancel.focus?.();
  }

  /** Whether `removeAgent` failed only because something it was to end went at the same moment, such as
   * a right the module's schedule ended: `object.not_found`, while the agent is there and nobody
   * removes it. The operation did nothing then. Of an agent that is gone or being removed the page
   * shows the error: a second call would answer for the removal of someone else. */
  private async stillThere(e: unknown, agent: string): Promise<boolean> {
    if (!(e instanceof ApiError) || e.status !== 404 || e.error_id !== "object.not_found") return false;
    try {
      // its fleet alone, if known: the shorter the look, the less can happen before the second call
      const fleet = this.data?.fleets.find((f) => f.agents.some((x) => x.id === agent))?.id;
      const now = await this.op<Overview>("overview", fleet ? { fleet } : {});
      return now.fleets.some((f) => f.agents.some((x) => x.id === agent && x.state === "active"));
    } catch {
      return false;
    }
  }

  private askRemove(a: AgentView, at: HTMLElement): void {
    const text = this.removeQuestion(a);
    const run = (more: { account?: string; probe?: boolean }): void => void this.act<RemoveAnswer>("removeAgent", { agent: a.id, ...more }, (r) => this.removed(r),
      more.account === "delete" && a.account
        ? { account: a.account, keep: this.t("flotte-ui-remove-keep"), again: () => run({ ...more, account: "keep" }) } : null,
      (e) => this.stillThere(e, a.id),
      (place) => this.ask(place, "anyway", this.t("flotte-ui-anyway-question"), ["yes"], () => run({ ...more, probe: false })));
    if (ownAccount(a) === "no") {
      if (confirm(text)) run({});
    } else this.ask(at, "remove", text, ["delete", "keep"], (account) => run({ account }));
  }

  /** Links an account. An agent that has one already loses it, so the page always asks first: the
   * module's own is deleted or kept, and a running agent loses its access at once either way; any other
   * stays active, and a running session goes on as it. */
  private askLink(a: AgentView, account: string, at: HTMLElement): void {
    const run = (more: { oldAccount?: string }): void => void this.act<LinkAnswer>("linkAccount", { agent: a.id, account, ...more }, (r) => this.linked(r),
      more.oldAccount === "delete" && a.account
        ? { account: a.account, keep: this.t("flotte-ui-link-keep"), again: () => run({ oldAccount: "keep" }) } : null);
    if (!a.account) {
      run({});
      return;
    }
    const own = ownAccount(a);
    const parts = [this.t(`flotte-ui-link-question${{ yes: "", no: "-foreign", maybe: "-maybe" }[own]}`)];
    const running = !["stopped", "exited"].includes(a.session?.state ?? "stopped");
    if (running) parts.push(this.t(own === "yes" ? "flotte-ui-link-question-running-own" : "flotte-ui-link-question-running"));
    if (own === "no") this.ask(at, "link", parts.join(" "), ["yes"], () => run({}));
    else this.ask(at, "link", parts.join(" "), ["delete", "keep"], (oldAccount) => run({ oldAccount }));
  }

  /** Unlinks the agent's account and leaves the agent without one. The module's own account is deleted or
   * kept, switched off; any other stays active, with its token in the agent's home. */
  private askUnlink(a: AgentView, at: HTMLElement): void {
    const run = (more: { account?: string }): void => void this.act<RemoveAnswer>("unlinkAccount", { agent: a.id, ...more }, (r) => this.removed(r, true),
      more.account === "delete" && a.account
        ? { account: a.account, keep: this.t("flotte-ui-unlink-keep"), again: () => run({ account: "keep" }) } : null);
    const own = ownAccount(a);
    const text = this.t(`flotte-ui-unlink-question${{ yes: "", no: "-foreign", maybe: "-maybe" }[own]}`);
    if (own === "no") this.ask(at, "unlink", text, ["yes"], () => run({}));
    else this.ask(at, "unlink", text, ["delete", "keep"], (account) => run({ account }));
  }

  /** Takes the drone off the fleet, after a question: with running sessions it says what becomes of them. */
  private askUnbind(f: FleetView): void {
    const running = f.agents.filter((a) => a.state === "active" && !["stopped", "exited"].includes(a.session?.state ?? "stopped")).length;
    const text = [this.t("flotte-ui-unbind-confirm"), running ? this.t("flotte-ui-unbind-confirm-running", { count: String(running) }) : ""].filter(Boolean).join(" ");
    if (confirm(text)) void this.act<UnbindAnswer>("unbindDrone", { fleet: f.id }, (r) => this.unbound(r));
  }

  /** After `unbindDrone`: programs that run on without a drone, and agents that were left as they are. */
  private unbound(r: UnbindAnswer | undefined): void {
    const say = (name: string, ids: string[] | undefined) => {
      if (!Array.isArray(ids) || ids.length === 0) return;
      this.note.append(el("p", { class: "flotte-warning", "data-notice": name }, this.t(`flotte-ui-${name}`, { count: String(ids.length) })));
    };
    say("unbound-running", r?.sessionsExited);
    say("unbound-passed", r?.passedOver);
  }

  private field(label: string, attrs: Record<string, string> = {}): HTMLInputElement {
    return this.watched(el("input", { type: "text", "aria-label": label, ...attrs }) as HTMLInputElement);
  }

  protected render(): void {
    const d = this.data;
    if (!d) return;
    this.anew();
    const name = this.field(this.t("flotte-ui-fleet-name"));
    const max = this.field(this.t("flotte-ui-max-agents"), { type: "number", min: "1", max: "20", value: "10" });
    const create = el("section", { class: "flotte-create" }, el("h3", {}, this.t("flotte-ui-create-fleet")),
      el("label", {}, this.t("flotte-ui-fleet-name"), " ", name), el("label", {}, this.t("flotte-ui-max-agents"), " ", max),
      el("button", { type: "button", "data-do": "create", onclick: () => void this.act("createFleet", { name: name.value.trim(), maxAgents: Number(max.value) }) }, this.t("flotte-ui-create-fleet")));
    const list = el("div", {});
    for (const f of d.fleets) list.append(this.fleet(f, d));
    if (d.fleets.length === 0) list.append(el("p", {}, this.t("flotte-ui-no-fleets")));
    this.replaceChildren(this.top, ...this.health(d.health), create, list);
  }

  /** Warnings for a resting schedule (with the generator's id, which a tenant administrator
   * resumes) and for a tasks module that is too old. */
  private health(h: Health | null | undefined): HTMLElement[] {
    if (!h) return [];
    const out: HTMLElement[] = [];
    for (const g of h.schedules ?? []) {
      if (g.state !== "resting") continue;
      out.push(el("p", { class: "flotte-warning", "data-health": `resting-${g.op}` },
        this.t("flotte-ui-schedule-resting", { op: g.op, id: g.id ?? "" })));
    }
    if (h.tasksOutdated === true) {
      out.push(el("p", { class: "flotte-warning", "data-health": "tasks-outdated" }, this.t("flotte-ui-tasks-outdated")));
    }
    return out;
  }

  private fleet(f: FleetView, d: Overview): HTMLElement {
    const drone = this.field(this.t("flotte-ui-drone-account"));
    const agentName = this.field(this.t("flotte-ui-agent-name"));
    const profile = el("select", { "aria-label": this.t("flotte-ui-profile") }) as HTMLSelectElement;
    for (const p of f.profiles) profile.append(el("option", { value: p }, p));
    this.watched(profile);
    const retired = f.state === "retired";
    const box = el("section", { class: "flotte-fleet", "data-fleet": f.id },
      el("h3", {}, link(f.id, f.name), " · ", this.state("Fleet", f.state)),
      ...this.foreignMark(f.foreignTypes),
      ...this.taskMark(f.task),
      ...this.scheduleWarnings(f, d.now),
      el("p", {}, `${this.t("flotte-ui-slots")}: ${f.maxAgents} · ${this.t("flotte-ui-drone")}: `,
        f.drone ? link(f.drone, f.drone) : "–",
        f.droneVersion ? ` · ${this.t("flotte-ui-drone-version")} ${f.droneVersion}` : "",
        f.sealKey ? ` · ${this.t("flotte-ui-seal-key")} ${f.sealKey.slice(0, 16)}…` : ""));
    if (retired) return box;
    box.append(
      el("div", { class: "flotte-actions" },
        el("label", {}, this.t("flotte-ui-drone-account"), " ", drone),
        el("button", { type: "button", "data-do": "bind", onclick: () => this.withAccount(drone, (id) => void this.act<{ staleWakers?: string[] }>("bindDrone", { fleet: f.id, drone: id }, (r) => this.staleWakers(r?.staleWakers))) }, this.t("flotte-ui-bind-drone")),
        f.drone ? el("button", { type: "button", "data-do": "unbind", onclick: () => this.askUnbind(f) }, this.t("flotte-ui-unbind-drone")) : "",
        el("button", { type: "button", "data-do": "retire", onclick: () => { if (confirm(this.t("flotte-ui-retire-confirm"))) void this.act("retireFleet", { fleet: f.id }); } }, this.t("flotte-ui-retire"))),
      el("div", { class: "flotte-actions" },
        el("label", {}, this.t("flotte-ui-agent-name"), " ", agentName), profile,
        el("button", { type: "button", "data-do": "add", onclick: () => void this.act("addAgent", { fleet: f.id, name: agentName.value.trim(), profile: profile.value }) }, this.t("flotte-ui-add-agent"))));
    const agents = el("ul", {});
    for (const a of f.agents) {
      const acct = this.field(this.t("flotte-ui-agent-account"));
      const question = el("div", {});
      const linkTo = (key: string) => el("span", {}, el("label", {}, this.t("flotte-ui-agent-account"), " ", acct), " ",
        el("button", { type: "button", "data-do": "link", onclick: () => this.withAccount(acct, (id) => this.askLink(a, id, question)) }, this.t(key)));
      const head = [link(a.id, a.name), ` · ${this.t("flotte-ui-slot")} ${a.slot} · ${a.profile} · ${this.state("Agent", a.state)} `,
        ...this.taskMark(a.task),
        a.state === "removing" ? this.removal(a.wipe, d.now) : ""];
      if (a.foreignTypes?.length) {
        // no action would go through
        agents.append(el("li", { "data-agent": a.id }, ...head, ...this.foreignMark(a.foreignTypes)));
        continue;
      }
      agents.append(el("li", { "data-agent": a.id }, ...head,
        a.account ? link(a.account, a.account) : a.state === "active" ? linkTo("flotte-ui-link-account") : "",
        ...(a.account && a.state === "active" ? [" ", linkTo("flotte-ui-link-another"), " ",
          el("button", { type: "button", "data-do": "unlink", onclick: () => this.askUnlink(a, question) }, this.t("flotte-ui-unlink-account"))] : []),
        a.account && a.state === "removing" && a.accountActive === false ? el("span", { "data-state": "account-disabled" }, ` (${this.t("flotte-ui-account-disabled")})`) : "",
        a.state === "active" ? el("button", { type: "button", "data-do": "remove", onclick: () => this.askRemove(a, question) }, this.t("flotte-ui-remove")) : "",
        question,
        a.state === "active" ? this.accountState(a, d.now) : "",
        a.state === "active" ? this.delivery(f, a) : "",
        a.state === "active" ? this.accountLines(a) : ""));
    }
    box.append(agents);
    return box;
  }

  /** Where a removal stands. A failed one is tried again in the kernel's failure list only, by
   * whoever holds the right at the root room; the page cannot tell who does, so everyone reads the
   * same hint. */
  private removal(w: WipeView | null | undefined, now: string): HTMLElement {
    if (!w) return el("div", { class: "flotte-removal flotte-warning", "data-removal": "missing" }, this.t("flotte-ui-removal-missing"));
    if (w.failed) {
      return el("div", { class: "flotte-removal flotte-warning", "data-removal": "failed" },
        el("p", {}, this.t("flotte-ui-removal-failed", { at: w.failed.failedAt, attempts: w.failed.attempts }), " ", w.failed.message),
        // the drone names the error id; only somebody outside this module can clear these two
        w.failed.message.includes("(object.referenced)") ? el("p", { "data-notice": "referenced" }, this.t("flotte-ui-removal-referenced")) : "",
        w.failed.message.includes("(tasks.part_reserved)") ? el("p", { "data-notice": "part-reserved" }, this.t("flotte-ui-removal-part-reserved")) : "",
        el("p", {}, this.t("flotte-ui-removal-retry")));
    }
    const text = `${this.t("flotte-ui-removal-since")} ${since(w.requestedAt, now)}`;
    return w.waiting
      ? el("div", { class: "flotte-removal flotte-warning", "data-removal": "waiting" }, text, ". ", this.t("flotte-ui-removal-stuck"))
      : el("span", { class: "flotte-removal", "data-removal": "running" }, text, " ");
  }

  /** After `bindDrone`: the number of agents whose waker points to another drone. */
  private staleWakers(ids: string[] | undefined): void {
    if (!Array.isArray(ids) || ids.length === 0) return;
    this.note.append(el("p", { class: "flotte-stale-wakers flotte-warning", "data-notice": "stale-wakers" },
      `${this.t("flotte-ui-stale-wakers")} ${ids.length}`));
  }

  /** After `linkAccount`: an account that was replaced, or a binding a new sponsor took over. */
  private linked(r: LinkAnswer | undefined): void {
    if (r?.relinked) this.note.append(el("p", { class: "flotte-relinked", "data-notice": "relinked" }, this.t("flotte-ui-relinked")));
    if (r?.replaced) {
      this.note.append(el("p", { class: "flotte-replaced", "data-notice": "replaced" }, this.t("flotte-ui-replaced"), " ", link(r.replaced, r.replaced)));
    }
    this.kept(r);
  }

  /** An account of the module that stays, switched off, and the assignments that would later stop
   * the deletion of the agent's room. */
  private kept(r: KeptAnswer | undefined): void {
    if (!r?.accountKept) return;
    this.note.append(el("p", { class: "flotte-account-kept", "data-notice": "account-kept" },
      this.t("flotte-ui-account-kept"), " ", link(r.accountKept, r.accountKept)));
    const named = r.foreignAssignments ?? [];
    if (named.length === 0 && !r.moreForeignAssignments) return;
    this.note.append(el("p", { class: "flotte-foreign-assignments flotte-warning", "data-notice": "foreign-assignments" },
      this.t("flotte-ui-foreign-assignments"),
      ...named.flatMap((x) => [" ", link(x.assignment, x.profile || x.assignment)]),
      r.moreForeignAssignments ? ` ${this.t("flotte-ui-foreign-assignments-more")}` : ""));
  }

  /** After `removeAgent`, or `unlinkAccount` (`only`): an account another module made stays active until it
   * is removed there. */
  private removed(r: RemoveAnswer | undefined, only = false): void {
    this.kept(r);
    const fa = r?.foreignAccount;
    if (!fa) return;
    this.note.append(el("p", { class: "flotte-foreign-account flotte-warning", "data-notice": "foreign-account" },
      this.t(only ? "flotte-ui-unlinked-foreign" : "flotte-ui-foreign-account", { origin: fa.origin ?? "" }), " ", fa.account ? link(fa.account, fa.account) : ""));
  }

  /** Delivering a code: pasted into the page, sealed in the browser for the fleet's key, sent to
   * the drone; the field is emptied before the sealed code leaves. Offered only while the session
   * is stopped or exited, the fleet runs with a key, and the agent has an account; otherwise the
   * page says why. "Deliver again" sends a kept code once more after an error that keeps it. */
  private delivery(f: FleetView, a: AgentView): HTMLElement | string {
    if (!a.account) return "";
    const box = el("div", { class: "flotte-delivery", "data-delivery": a.id });
    const st = a.session?.state ?? "stopped";
    if (!canDeliver(f, a)) {
      const why = st !== "stopped" && st !== "exited" ? "flotte-ui-deliver-stop-first" : "flotte-ui-deliver-no-key";
      box.append(el("p", { class: "flotte-deliver-why", "data-deliver-why": why }, this.t(why)));
      return box;
    }
    // no echo: the code is not shown while it is pasted
    const code = this.field(this.t("flotte-ui-code"), { type: "password", autocomplete: "off", spellcheck: "false" });
    box.append(el("label", {}, this.t("flotte-ui-code"), " ", code),
      el("button", {
        type: "button", "data-do": "deliver",
        onclick: () => {
          const text = (code.value ?? "").trim();
          code.value = "";
          void this.deliver(f, a, text);
        },
      }, this.t("flotte-ui-deliver")));
    if (canDeliverAgain(a)) {
      box.append(el("button", { type: "button", "data-do": "deliver-again", onclick: () => void this.act("deliverCode", { agent: a.id }) }, this.t("flotte-ui-deliver-again")));
    }
    box.append(el("p", { class: "flotte-deliver-note" }, this.t("flotte-ui-deliver-note")));
    return box;
  }

  private async deliver(f: FleetView, a: AgentView, code: string): Promise<void> {
    let sealed: string;
    try {
      sealed = await seal(f.sealKey, a.id, code);
    } catch (e) {
      this.fail(e);
      return;
    }
    await this.act("deliverCode", { agent: a.id, sealed });
  }

  /** The question before an agent is removed. The kernel tells the state of an account (in
   * `accountInfo`) only for one the module made, and so is deleted with the agent, which cannot
   * be undone; any other account is only unbound. When the page cannot tell, it says both, each
   * with its condition. */
  private removeQuestion(a: AgentView): string {
    const parts = [this.t("flotte-ui-remove-confirm")];
    if (a.account) {
      const own = ownAccount(a);
      if (own === "yes") parts.push(this.t("flotte-ui-remove-confirm-deleted"));
      else if (own === "no") parts.push(this.t("flotte-ui-remove-confirm-unbound"));
      else parts.push(this.t("flotte-ui-remove-confirm-maybe-deleted"), this.t("flotte-ui-remove-confirm-unbound"));
    }
    return parts.join(" ");
  }

  /** The state of the agent's account and registration: switched off, the token's end (with a
   * warning 14 days ahead), when the code was redeemed, attempts with a used code (a sign that the
   * code reached someone else), and whether the agent registered its pane. Never a code or a
   * token. */
  private accountState(a: AgentView, now: string): HTMLElement {
    const box = el("ul", { class: "flotte-account-state", "data-account-state": a.id });
    const item = (name: string, warn: boolean, ...content: (HTMLElement | string)[]) =>
      box.append(el("li", { class: warn ? `flotte-${name} flotte-warning` : `flotte-${name}`, "data-state": name }, ...content));
    const info = a.accountInfo;
    const kind = accountKind(a);
    if (kind === "admin") item("account-kind", false, this.t("flotte-ui-account-kind-admin"));
    else if (kind === "module") item("account-kind", false, this.t("flotte-ui-account-kind-module", { origin: a.accountOrigin ?? "" }), ` (${a.accountOrigin})`);
    if (info?.active === false || (a.account && a.accountActive === false)) {
      item("account-disabled", true, this.t("flotte-ui-account-disabled"));
    }
    if (a.account && a.assigned === false) item("assignment-ended", true, this.t("flotte-ui-assignment-ended"));
    if (a.account && a.sponsorChanged === true) item("sponsor-changed", true, this.t("flotte-ui-sponsor-changed"));
    if (a.account && a.wakerStale === true) item("waker-stale", true, this.t("flotte-ui-waker-stale"));
    if (a.account && (a.enroll === "delivered" || a.enroll === "enrolled" || a.enroll === "failed")) {
      const err = a.enrollError ?? null;
      const errText = !err ? "" : ENROLL_ERRORS.includes(err) ? this.t(`flotte-ui-enroll-error-${err}`) : `${this.t("flotte-ui-enroll-error-other")} (${err})`;
      item("enroll", a.enroll === "failed" || !!err, this.t(`flotte-ui-enroll-${a.enroll}`), errText ? ` ${errText}` : "");
    }
    if (a.account && a.codeWaiting) item("code-waiting", false, this.t("flotte-ui-code-waiting"));
    if (info) {
      if (info.tokenExpires) {
        item("token-expires", false, `${this.t("flotte-ui-token-expires")} ${info.tokenExpires}`);
        if (tokenEndsSoon(info.tokenExpires, now)) item("token-warning", true, this.t("flotte-ui-token-ends-soon"));
      } else if (a.account) {
        item("token-none", false, this.t("flotte-ui-token-none"));
      }
      item("redeemed-at", false, `${this.t("flotte-ui-redeemed-at")} ${info.redeemedAt ?? "–"}`);
      const tries = info.attemptsAfterUse ?? 0;
      item("attempts", tries > 0, `${this.t("flotte-ui-attempts-after-use")} ${tries}`);
    }
    if (a.account) {
      if (a.registered === true) item("registered", false, this.t("flotte-ui-registered"));
      else if (a.registered === false) item("not-registered", true, this.t("flotte-ui-not-registered"));
    }
    return box;
  }

  /** Lines to copy for the agent's own account: the page holds no token of its own, and the
   * kernel makes accounts and codes only for a person with one. */
  private accountLines(a: AgentView): HTMLElement {
    const box = el("div", { class: "flotte-commands", "data-account-lines": a.id });
    const kind = accountKind(a);
    const c = accountCommands(a.id, a.name, a.account);
    // a code for an account this module did not make comes from elsewhere: no issueCode line
    if (c && kind !== null && kind !== "flotte") {
      delete c.code;
      delete c.codeForce;
    }
    if (!c) {
      box.append(el("p", { class: "flotte-no-command" }, this.t("flotte-ui-command-bad-id")));
      return box;
    }
    const line = (name: string, label: string, text: string) =>
      el("div", { class: "flotte-command", "data-command": name },
        el("span", {}, label), " ", el("code", {}, text), " ",
        el("button", {
          type: "button", "data-copy": name,
          onclick: () => void (globalThis.navigator?.clipboard?.writeText(text) ?? Promise.resolve()).catch(() => undefined),
        }, this.t("flotte-ui-copy")));
    if (c.create) box.append(line("create", this.t("flotte-ui-command-create-account"), c.create));
    if (c.code) {
      box.append(line("code", this.t("flotte-ui-command-issue-code"), c.code),
        el("p", { class: "flotte-code-ends-token" }, this.t("flotte-ui-command-code-ends-token")),
        el("p", { class: "flotte-code-note" }, this.t("flotte-ui-command-code-note")));
    }
    if (c.codeForce) box.append(line("code-force", this.t("flotte-ui-command-issue-code-force"), c.codeForce));
    if (c.enroll) box.append(line("enroll", this.t("flotte-ui-command-enroll"), c.enroll));
    if (c.enrollFile) box.append(line("enroll-file", this.t("flotte-ui-command-enroll-file"), c.enrollFile));
    if (c.enroll) box.append(el("p", { class: "flotte-enroll-exits" }, this.t("flotte-ui-command-enroll-exits")));
    return box;
  }
}

if (!customElements.get("flotte-main")) customElements.define("flotte-main", FlotteMain);
if (!customElements.get("flotte-fleets")) customElements.define("flotte-fleets", FlotteFleets);
