import { ns, indexed, unique, uniqueIn, texts, noSearch, defaultView, noFreeze, notClonable, requires, retries, failureContext, Ref, DateTime, LocalDate, Enum, Int } from "@i3cm/lib";
import { Account, AgentAccount, DroneAccount } from "@i3cm/base";

/** A fleet: one fleet drone and its pane host, with a number of slots for agents. Lies in its own
 * room below `flotte`. Written only by the module. The default view (an icon and a line of text)
 * lets the search in the frame's header find it by its name. */
@ns("flotte") @noFreeze @notClonable @defaultView({ icon: "fleet.svg" })
export class Fleet {
  /** `[a-z0-9][a-z0-9-]{0,39}`, unique in the tenant. */
  @unique @indexed name!: string;
  /** `requested` until a drone registers, also after `unbindDrone`, `running` while it runs,
   * `retired` once taken out of service. */
  @indexed state!: Enum<"requested" | "running" | "stopped" | "retired">;
  /** Slots, 1 to 20: a person sponsors at most 20 agent accounts of one module. */
  maxAgents!: Int;
  /** Start profiles the fleet's pane host offers, as the drone reports them. */
  profiles!: string[];
  /** Public key (P-256, Base64) for sealed enrolment codes; set by the drone at each start. */
  sealKey?: string;
  droneVersion?: string;
  startedAt?: DateTime;
  /** The assignment of `flotte:drone` the module made for the bound drone. */
  droneAssignment?: string;
  /** The room `_accounts` below the fleet's room, which holds the agent accounts the module makes. */
  accountsRoom?: string;
  drone?: Ref<DroneAccount, "flotteFleet">;
  /** Since when a job of the fleet stayed unanswered (a job the schedule ended with
   * `drone_timeout`); emptied by the drone's next call. */
  droneSilentSince?: DateTime;
  /** What the module's schedules could not write at this fleet: JSON, per schedule the ids of the
   * objects with the error and since when, and how many more. Ids and times only: everyone who
   * reads the fleet reads it. Written by the schedules on a change only. */
  scheduleErrors?: string;
  /** The account (an id) whose call of `bindDrone` bound the drone; a text, never a reference. */
  boundBy?: string;
  /** When the fleet was created; empty for fleets made before 0.5.0. Never written again: the oldest
   * fleet is found by it. */
  requestedAt?: DateTime;
  /** Since when the fleet waits, where that is not since it was created: written by `unbindDrone`, and by
   * `bindDrone` while the fleet is `requested`; emptied when the drone registers. */
  waitsSince?: DateTime;
}

/** An agent of a fleet: a name, a slot, a fixed start profile, and the agent account its pane is
 * routed by. Lies in the fleet's room. */
@ns("flotte") @noFreeze @notClonable @uniqueIn("room", "name") @defaultView({ icon: "agent.svg" })
export class Agent {
  @indexed name!: string;
  /** 0 to maxAgents − 1; never given out again while the agent is being removed. */
  slot!: Int;
  profile!: string;
  /** `removing` from `removeAgent` until the drone has wiped the agent's home. */
  @indexed state!: Enum<"active" | "removing">;
  /** The assignment of `flotte:agent` the module made for the agent's account. */
  accountAssignment?: string;
  fleet!: Ref<Fleet, "agents">;
  /** The account meant for this agent: only it may register the agent's pane. */
  account?: Ref<AgentAccount, "flotteAgent">;
  /** A copy of the bound account's `origin` (`module:<name>`, or empty for an account a tenant
   * administrator made), written by `createAccount` and `linkAccount`: the pages choose their
   * lines by it, and the drone the way a code is redeemed. */
  accountOrigin?: string;
  /** Ids of the agent and its member in the messaging module, as the account's sponsor named
   * them to `linkAccount`; plain texts, never checked against that module. */
  a2aAgent?: string;
  a2aMember?: string;
  /** The account (an id) whose call of `linkAccount` made the current assignment of
   * `flotte:agent`; only it changes `a2aAgent`, `a2aMember` and `wakerDrone`. A text, never a
   * reference: no reference of the module may stop deleting a person or an account. */
  linkedBy?: string;
  /** The drone account the sponsor named as the agent's waker (an id, as given). */
  wakerDrone?: string;
  /** True while `wakerDrone` is set and is not the fleet's drone; written by the module's carrier
   * (`bindDrone`, `linkAccount`, the schedule), so that everyone who sees the agent sees it. */
  wakerStale?: boolean;
  /** False once the bound account is switched off; written by the schedule on a change only. */
  accountActive?: boolean;
  /** True once the account's sponsor is no longer `linkedBy`; written by the schedule on a
   * change only, and only while the module can read the sponsor. */
  sponsorChanged?: boolean;
  /** The enrolment by a delivered code: `none`, `delivered`, `enrolled` or `failed`. */
  enroll?: Enum<"none" | "delivered" | "enrolled" | "failed">;
  /** Why the last enrolment failed (an error of the job), or `not_joined`. */
  enrollError?: string;
  /** The redemption code, sealed in the browser for the fleet's drone (at most 512 characters);
   * emptied once used, refused or expired. */
  sealedCode?: string;
  sealedAt?: DateTime;
  /** When a code for the agent's account could last have been issued: `createAccount`, then
   * each `issueCode`. Empty for agents made before 0.5.0. */
  codeAt?: DateTime;
}

/** The one session of an agent, the same object across runs. Lies in the agent's room. The
 * kernel's pane routes find it by `account`, a link the agent's account makes itself with its own
 * token (registering the pane); the module never makes it, it only ends it. */
@ns("flotte") @noFreeze @notClonable
export class Session {
  @indexed state!: Enum<"stopped" | "starting" | "running" | "trust_prompt" | "auth_prompt" | "exited">;
  stateSince!: DateTime;
  /** `<server-pid>:<session-id>:<created>:<pane-id>` of the current run; empty when stopped. */
  paneRef?: string;
  startedAt?: DateTime;
  /** Since when mail waits for the agent. */
  mailSince?: DateTime;
  /** Counters of the drone's reports (budget per UTC day). */
  reportDay?: LocalDate;
  reportCount?: Int;
  lastReportAt?: DateTime;
  /** The pane profiles the module assigned for this run, `<mode>:<account>:<assignment>`. */
  holders?: string[];
  /** The agent's name and its account's id, copied here for holders of a pane profile, who may
   * read neither the agent nor the account. The name is part of the session's display name, which
   * the kernel makes only for whoever reads the session. */
  agentName?: string;
  accountId?: string;
  agent!: Ref<Agent, "session", "0..1">;
  account?: Ref<AgentAccount, "flotteSession">;
  /** The account (an id) that started the current or last run; a text, never a reference, like
   * `Agent.linkedBy`. */
  starter?: string;
  // before 0.6.0: still declared so that the upgrade can move the id into
  // `starter` and end the reference; never linked
  startedBy?: Ref<Account, "flotteStarted">;
}

/** The last snapshot of a session's pane, in the text `flotte:screen`; earlier ones are versions.
 * Read only by holders of a pane profile. Lies in the agent's room. `@noSearch`: a screen can show
 * secrets, so the kernel's search index holds no second copy of its text. */
@ns("flotte") @noFreeze @notClonable @texts("screen:text/plain") @noSearch("screen")
export class Screen {
  at?: DateTime;
  paneRef?: string;
  session!: Ref<Session, "screen", "0..1">;
}

/** The job of a session for the fleet's drone: a start, a stop, an input or an enrolment (`wipe`
 * is of versions before 0.7.0: read by the upgrade, never written). A part of the session, at most one per session: a new job overwrites the one
 * that ended and counts `jobSeq` up. The caller writes it through an operation; the drone claims
 * and closes it. Read only by holders of `paneWriter` or `paneOwner`, the drone and the carrier.
 * Every attribute carries the prefix `job`, as filters on the session name a part's attributes
 * by their bare name. The attributes without the prefix and the ends `session` and `requestedBy`
 * are what jobs were before 0.5.0 (objects of their own): still declared for now so that
 * the upgrade can read and delete them, never written. */
@ns("flotte") @requires(Session) @noFreeze
export class Job {
  @indexed jobKind!: Enum<"start" | "stop" | "keys" | "enroll" | "wipe">;
  @indexed jobState!: Enum<"open" | "claimed" | "done" | "failed" | "expired" | "unknown">;
  /** The number of the job at this session, from 1. */
  jobSeq!: Int;
  jobRequestedAt!: DateTime;
  jobClaimedAt?: DateTime;
  jobClosedAt?: DateTime;
  /** The session's pane when the job was written. */
  jobPaneRef?: string;
  /** The input of `keys` while it waits for the drone (emptied once the drone took it), or the
   * account an `enroll` is for. */
  jobPayload?: string;
  jobEnter?: boolean;
  /** Characters of the input of `keys`, and when it was given: what stays of an input. */
  jobInputLength?: Int;
  jobInputAt?: DateTime;
  jobError?: Enum<"pane_changed" | "host_down" | "rejected" | "not_running" | "drone_timeout" | "stale_key" | "code_expired" | "wrong_account" | "not_writable" | "token_lost" | "rate_limited" | "redeem_timeout" | "not_delivered">;
  /** The account (an id) that asked for the job; a text, never a reference. */
  jobRequester?: string;
  // before 0.6.0, for the upgrade only, never linked
  jobRequestedBy?: Ref<Account, "flotteJobRequested">;
  // before 0.5.0, never written
  @indexed kind?: Enum<"screen" | "start" | "stop" | "keys" | "enroll" | "wipe">;
  @indexed state?: Enum<"open" | "claimed" | "done" | "failed" | "expired" | "unknown">;
  requestedAt?: DateTime;
  claimedAt?: DateTime;
  closedAt?: DateTime;
  paneRef?: string;
  payload?: string;
  enter?: boolean;
  error?: Enum<"pane_changed" | "host_down" | "rejected" | "not_running" | "drone_timeout" | "stale_key" | "code_expired" | "wrong_account" | "not_writable" | "token_lost" | "rate_limited" | "redeem_timeout">;
  session?: Ref<Session, "jobs">;
  requestedBy?: Ref<Account, "flotteRequested">;
}

/** The snapshot job of a session: a part beside `flotte:Job`, so that a snapshot never waits for
 * an input or a start. Written by `showPane`, reported by the drone without a claim. The day's
 * count of snapshots of the session stays on it (`screenDay`, `screenCount`). */
@ns("flotte") @requires(Session) @noFreeze
export class ScreenJob {
  @indexed screenState!: Enum<"open" | "done" | "failed">;
  screenSeq!: Int;
  screenRequestedAt!: DateTime;
  screenClosedAt?: DateTime;
  /** The session's pane when the job was written: the drone takes the snapshot of this pane. */
  screenPaneRef?: string;
  screenError?: Enum<"pane_changed" | "host_down" | "rejected" | "not_running" | "drone_timeout" | "stale_key" | "code_expired" | "wrong_account" | "not_writable" | "token_lost" | "rate_limited" | "redeem_timeout" | "not_delivered">;
  /** The account (an id) that asked for the snapshot; a text, never a reference. */
  screenRequester?: string;
  // before 0.6.0, for the upgrade only, never linked
  screenRequestedBy?: Ref<Account, "flotteScreenRequested">;
  screenDay?: LocalDate;
  screenCount?: Int;
}

/** The removal of an agent, waiting at its session: while this part hangs there, the agent's home
 * on the fleet is still to be removed. A part of its own beside `flotte:Job`, because it alone is
 * work the kernel counts: the fleet's drone takes the session with a lock by the filter `wipes`
 * and either reports the removal (`reportWipe`, which deletes the agent) or a failed attempt
 * (`fail`). After the fifth attempt the kernel attaches `flotte:WipeJobFailure` (generated), and
 * the case stands in the kernel's failure list, context `flotte:jobs`. The lock says "in work",
 * the failure part "failed": the part itself carries no state. */
@ns("flotte") @requires(Session) @noFreeze @retries(5) @failureContext("jobs")
export class WipeJob {
  wipeRequestedAt!: DateTime;
  /** The account (an id) that asked for the removal; a text, never a reference. */
  wipeRequester?: string;
}

/** Marker types: no object of them ever exists. `create` on one in a profile means "may call
 * these operations here"; the operations ask the kernel with `may`. */
@ns("flotte") @noFreeze @notClonable
export class AdminRight {}
@ns("flotte") @noFreeze @notClonable
export class StartRight {}
@ns("flotte") @noFreeze @notClonable
export class ShareRight {}
@ns("flotte") @noFreeze @notClonable
export class DroneRight {}
