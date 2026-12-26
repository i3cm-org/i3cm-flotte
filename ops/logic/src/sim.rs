// SPDX-License-Identifier: Apache-2.0
//! A small stand-in for a tenant of the kernel, for the unit tests and for the kernel mock of the
//! integration tests: objects in rooms with versions and texts, links, profiles assigned at
//! rooms, the module's carrier, filter events, an audit trail, a clock that tests can move, and
//! the kernel's side of the pane routes (`GET /v1/agents/{account}/pane`,
//! `POST /v1/agents/{account}/pane/keys`) with `directOnly`, `humanOnly` and the rule that the
//! pane operations run only from those routes (`operation.pane_only`). The pane routes count a
//! link of `flotte:Session.account` only when the agent account wrote it itself. Writes of
//! accounts other than the carrier run the module's own `before` hook (`guard`), with the
//! parameters the kernel gives it. Agent accounts of the module (`create-agent-account`,
//! redemption codes, tokens of 90 days) are kept with hashes of their secrets only; as in kernel
//! 0.12.7 a new code ends no token, `revoke-tokens` ends the tokens and the open code, and the
//! carrier deletes such an account with `{"op": "delete"}` in the module's rooms (switched-off
//! accounts count against the sponsor's limit, deleted ones do not).
//!
//! An assignment names its profile in its required attribute `profile`; its one reference is
//! `holder` (a link to a profile object is refused as an unknown reference). Whoever creates or
//! ends an assignment must hold every right of its profile at that room (`grant.beyond_own`); the
//! carrier's own rights are those of its profile `flotte:system`, in the module's rooms. At the
//! end of every order the required references must hold (`integrity.violated`), deletions of
//! accounts by a tenant administrator included. A module's error reaches the caller with the
//! status the module set only if it is 400, 404, 409 or 422; any other becomes 400.
//!
//! Objects carry parts: a type attached to an object (`attach`, `detach`) has attributes and ends
//! of its own. A reader sees the parts whose types it reads, and of the rooms an object lies in only
//! those it reads or holds an assignment at; `may(id, "write")` without a type
//! asks `write` on every type the object carries, `write@ns:Type` only on that one. Filters name
//! part attributes by their bare name: the object's own attribute wins, a name two attachable
//! types declare is `path.ambiguous`. The tasks module is modelled as far as the module meets it
//! (`tasks:Task` as a part, its reserved status and role, its ends, the read probe on `role`), as
//! version 0.7 or, with [`World::marks`], as 0.8, which keeps types of its own at a task. A
//! type attached again starts empty, as on its first attach. Schedules count their failures
//! as the kernel does (three in a row: `resting`), and `generator {"action": "list"}` lists them.
//!
//! Failed attempts are counted as in kernel 0.13: a lock by a filter on a processing type
//! ([`RETRIES`]) finds what is due, `fail` or an expired lock counts one attempt, at the limit the
//! kernel attaches the generated failure type, and `retry` or `discard` resolves it in an order of
//! the kernel's own account ([`KERNEL`]), which runs the module's hooks like any other. Nobody but
//! the kernel attaches, changes or takes off a failure type (`failure.kernel_only`). A write lock
//! stops every writer who does not present it (`lock.held`), the module's carrier included.
//!
//! One operation is one order, without savepoints: the first `order` (or writing function for agent
//! accounts) of module code that fails aborts it, one refused before it ran included, also when the
//! module catches the error and goes on. Reads go on after it and see what the failed order did
//! before its error; at the end everything goes back, and the caller gets that first error even
//! though the module answered with success (an error of its own reaches the caller). What fails
//! beside the open order aborts nothing: `account-info` and the other reads, and every request of
//! an explicit transaction. Here a write after the failure is refused with the same error. The
//! kernel is less strict: it runs such a write and throws it away with the rest. It is stricter
//! where the database itself refused the order (a deadlock, a value of its own index): then reads
//! fail too, which is not modelled.
//!
//! Explicit transactions, for module code and for clients, are in [`tx`].
//!
//! It knows only what the module uses, and decides rights the way the kernel's rules describe
//! them: a right of a profile assigned at room R covers what lies in R or below, whatever `room`
//! the profile names for the right (only an assignment at the root room gives a right there);
//! `write` includes `read`. What is not modelled (groups, blocks, `profileRooms`) is not used by the
//! module.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value, json};

use crate::{Host, OpDef, dispatch, error, op_def};

#[cfg(test)]
mod tests;
pub mod tx;

use tx::{Held, Owner, Tx};

/// The kernel's rule for one profile: which arts on which types (rights act at the room of the
/// assignment and below).
pub fn profile_rights(name: &str) -> Vec<(&'static [&'static str], &'static [&'static str])> {
    const R: &[&str] = &["read"];
    const RW: &[&str] = &["read", "write"];
    const C: &[&str] = &["create"];
    const ALL: &[&str] = &["read", "write", "create", "delete"];
    match name {
        "flotte:viewer" => vec![(R, &["flotte:Fleet", "flotte:Agent", "flotte:Session"])],
        "flotte:operator" => vec![
            (R, &["flotte:Fleet", "flotte:Agent", "flotte:Session"]),
            (C, &["flotte:StartRight"]),
        ],
        "flotte:fleetAdmin" => vec![
            (R, &["flotte:Fleet", "flotte:Agent", "flotte:Session"]),
            (C, &["flotte:AdminRight"]),
            (RW, &["tasks:Task"]),
            (R, &["flotte:WipeJob", "flotte:WipeJobFailure"]),
        ],
        "flotte:failureAdmin" => vec![(&["read", "delete"], &["flotte:WipeJobFailure"])],
        "flotte:fleetOperator" => vec![
            (R, &["flotte:Fleet", "flotte:Agent", "flotte:Session"]),
            (RW, &["tasks:Task"]),
        ],
        "flotte:paneViewer" => vec![(R, &["flotte:Session", "flotte:Screen"])],
        "flotte:paneWriter" => vec![
            (R, &["flotte:Screen", "flotte:Job", "flotte:ScreenJob"]),
            (RW, &["flotte:Session"]),
        ],
        "flotte:paneOwner" => vec![
            (R, &["flotte:Screen", "flotte:Job", "flotte:ScreenJob"]),
            (RW, &["flotte:Session"]),
            (C, &["flotte:ShareRight"]),
        ],
        "flotte:agent" => vec![(RW, &["flotte:Session"])],
        "flotte:drone" => vec![
            (
                R,
                &[
                    "flotte:Fleet",
                    "flotte:Agent",
                    "flotte:Session",
                    "flotte:Screen",
                    "flotte:Job",
                    "flotte:ScreenJob",
                ],
            ),
            (RW, &["flotte:WipeJob"]),
            (C, &["flotte:DroneRight"]),
        ],
        // the module's own account, in the module's rooms (the reads of accounts and rooms act
        // at the root)
        "flotte:system" => vec![
            (
                ALL,
                &[
                    "flotte:Fleet",
                    "flotte:Agent",
                    "flotte:Session",
                    "flotte:Screen",
                    "flotte:Job",
                    "flotte:ScreenJob",
                    "flotte:WipeJob",
                    "tasks:Task",
                ],
            ),
            (&["read", "delete"], &["flotte:WipeJobFailure"]),
            (&["read", "delete"], &["tasks:Deadline"]),
            (&["read", "create", "delete"], &["base:Room"]),
            (&["read", "grant", "delete"], &["base:Assignment"]),
            (&["delete"], &["base:AgentAccount"]),
            (
                C,
                &[
                    "flotte:StartRight",
                    "flotte:ShareRight",
                    "flotte:DroneRight",
                ],
            ),
            (
                R,
                &[
                    "base:Account",
                    "base:PersonAccount",
                    "base:AgentAccount",
                    "base:DroneAccount",
                    "base:Room",
                ],
            ),
            (R, &["*"]),
        ],
        // not of the module: what a tenant administrator may do with the module's objects
        "test:tenantAdmin" => vec![
            (
                ALL,
                &[
                    "flotte:Fleet",
                    "flotte:Agent",
                    "flotte:Session",
                    "flotte:Screen",
                    "flotte:Job",
                    "flotte:ScreenJob",
                    "flotte:WipeJob",
                    "flotte:WipeJobFailure",
                    "tasks:Task",
                    DEADLINE,
                    OPEN,
                    ESCALATION,
                    "aaa:Twin",
                    "zzz:Twin",
                ],
            ),
            (
                RW,
                &[
                    "base:PersonAccount",
                    "base:AgentAccount",
                    "base:DroneAccount",
                ],
            ),
            (R, &["base:Assignment", "base:Room"]),
            (C, &["flotte:ShareRight"]),
        ],
        // not of the module: lets a test account read accounts (as a tenant administrator would)
        "test:accountReader" => vec![(
            R,
            &[
                "base:PersonAccount",
                "base:AgentAccount",
                "base:DroneAccount",
            ],
        )],
        // not of the module: accounts that read only some of its types
        "test:fleetReader" => vec![(R, &["flotte:Fleet"])],
        "test:agentReader" => vec![(R, &["flotte:Fleet", "flotte:Agent"])],
        "test:sessionReader" => vec![(R, &["flotte:Fleet", "flotte:Session"])],
        // not of the module either: lets a test account read assignments
        "test:assignmentReader" => vec![(R, &["base:Assignment"])],
        // the tasks module's own profiles, as far as tasks are concerned
        "tasks:reader" => vec![(R, &["tasks:Task", DEADLINE, OPEN, ESCALATION])],
        "tasks:worker" => vec![
            (ALL, &["tasks:Task", DEADLINE]),
            (&["read", "write", "delete"], &[OPEN, ESCALATION]),
        ],
        _ => vec![],
    }
}

/// The types tasks 0.8 puts at a task itself ([`World::marks`]): the marker of every task that is
/// open or has a role, and the record of an escalation.
pub const OPEN: &str = "tasks:Open";
pub const ESCALATION: &str = "tasks:Escalation";
/// The facet a person may put at a task, in 0.7 and 0.8.
pub const DEADLINE: &str = "tasks:Deadline";

pub const PROFILES: &[&str] = &[
    "flotte:viewer",
    "flotte:operator",
    "flotte:fleetAdmin",
    "flotte:fleetOperator",
    "flotte:failureAdmin",
    "flotte:paneViewer",
    "flotte:paneWriter",
    "flotte:paneOwner",
    "flotte:drone",
    "flotte:agent",
    "test:accountReader",
    "test:fleetReader",
    "test:agentReader",
    "test:sessionReader",
    "test:assignmentReader",
    "test:tenantAdmin",
    "tasks:reader",
    "tasks:worker",
];

/// Named filters of the module, as `i3cm/module.ts` declares them.
pub const FILTERS: &[(&str, &str, &str)] = &[
    ("flotte:jobs", "flotte:Session", "jobState = 'open'"),
    (
        "flotte:screenJobs",
        "flotte:Session",
        "screenState = 'open'",
    ),
    (
        "flotte:attention",
        "flotte:Session",
        "state in ('trust_prompt', 'auth_prompt')",
    ),
    (
        "flotte:fleetTasks",
        "tasks:Task",
        "role = 'flotte:fleetOperator' and @tasks:open",
    ),
    ("flotte:wipes", "flotte:WipeJob", "wipeRequestedAt.exists()"),
];

/// The module's processing types (`@retries`), with the attempts and the failure context. A test
/// reads them from `i3cm/types/flotte.ts`.
pub const RETRIES: &[(&str, u32, &str)] = &[("flotte:WipeJob", 5, "flotte:jobs")];

/// The types with a hook on `attach`, as `i3cm/module.ts` declares them (a test compares them).
pub const ATTACH_HOOKS: &[&str] = &[
    "flotte:Fleet",
    "flotte:Agent",
    "flotte:Session",
    "flotte:Screen",
];

/// The account the kernel's own orders run under, as `me()` of a hook shows it.
pub const KERNEL: &str = "kernel";

/// The message of an attempt counted because its lock expired.
pub const LOCK_EXPIRED: &str = "the lock expired before the work was done";

/// The failure type the kernel generates for a processing type.
pub fn failure_type(t: &str) -> String {
    format!("{t}Failure")
}

/// The processing type of a generated failure type.
fn failure_of(t: &str) -> Option<&'static str> {
    RETRIES
        .iter()
        .find(|(p, _, _)| failure_type(p) == t)
        .map(|(p, _, _)| *p)
}

/// The tasks module's named filter `tasks:open`, written out.
pub const TASKS_OPEN: &str = "status in ('open', 'in_progress', 'waiting')";

/// The attributes of `flotte:Session` (`i3cm/types/flotte.ts`): a filter on a session names its
/// own attribute first. A test reads them from the file.
pub const SESSION_ATTRS: &[&str] = &[
    "state",
    "stateSince",
    "paneRef",
    "startedAt",
    "mailSince",
    "reportDay",
    "reportCount",
    "lastReportAt",
    "holders",
    "agentName",
    "accountId",
    "starter",
];

/// Types that can be attached to a session (`@requires(flotte:Session)`), with their attributes
/// and ends: a filter on the session resolves a bare name among them. A test reads them from the
/// file.
pub const SESSION_PARTS: &[(&str, &[&str])] = &[
    (
        "flotte:Job",
        &[
            "jobKind",
            "jobState",
            "jobSeq",
            "jobRequestedAt",
            "jobClaimedAt",
            "jobClosedAt",
            "jobPaneRef",
            "jobPayload",
            "jobEnter",
            "jobInputLength",
            "jobInputAt",
            "jobError",
            "jobRequester",
            "jobRequestedBy",
            "kind",
            "state",
            "requestedAt",
            "claimedAt",
            "closedAt",
            "paneRef",
            "payload",
            "enter",
            "error",
            "session",
            "requestedBy",
        ],
    ),
    (
        "flotte:ScreenJob",
        &[
            "screenState",
            "screenSeq",
            "screenRequestedAt",
            "screenClosedAt",
            "screenPaneRef",
            "screenError",
            "screenRequester",
            "screenRequestedBy",
            "screenDay",
            "screenCount",
        ],
    ),
    ("flotte:WipeJob", &["wipeRequestedAt", "wipeRequester"]),
];

/// Where a bare name in a filter on a host type points: the host's own attribute, the one part
/// type that declares it, or `path.ambiguous` when two do.
pub fn resolve(
    host: &str,
    name: &str,
    own: &[&str],
    parts: &[(&str, &[&str])],
) -> Result<Option<String>, String> {
    if host != "flotte:Session" || own.contains(&name) {
        return Ok(None);
    }
    let found: Vec<&str> = parts
        .iter()
        .filter(|(_, names)| names.contains(&name))
        .map(|(t, _)| *t)
        .collect();
    match found.as_slice() {
        [] => Ok(None),
        [one] => Ok(Some(one.to_string())),
        _ => Err(error(
            "path.ambiguous",
            400,
            "a name in the filter is declared by more than one attachable type",
            "",
            json!({ "name": name, "types": found }),
        )),
    }
}

/// Checks a filter on a host type against the catalog: every bare name resolves to one place.
pub fn check_filter(host: &str, expr: &str, parts: &[(&str, &[&str])]) -> Result<(), String> {
    for name in names_in(expr) {
        resolve(host, &name, SESSION_ATTRS, parts)?;
    }
    Ok(())
}

fn names_in(expr: &str) -> Vec<String> {
    expr.split(" and ")
        .filter_map(|c| {
            let c = c.trim();
            if c.starts_with('@') {
                return None;
            }
            let end = c.find([' ', '.']).unwrap_or(c.len());
            Some(c[..end].to_string())
        })
        .collect()
}

/// The required references of the module's types (`!` in `i3cm/types/flotte.ts`), as (type,
/// end): at the end of an order each object of the type has one. A test reads them from the file.
pub const REQUIRED: &[(&str, &str)] = &[
    ("flotte:Agent", "fleet"),
    ("flotte:Session", "agent"),
    ("flotte:Screen", "session"),
];

/// Errors of a scheduled run that pass by themselves: the kernel does not count them as failures.
pub const PASSING: &[&str] = &[
    "lock.held",
    "lock.expired",
    "version.changed",
    "order.retry",
    "tenant.busy",
];

/// Milliseconds an operation of module code may take (the kernel's limit for a run).
pub const OP_LIMIT_MS: i64 = 10_000;

/// Characters an input through the pane route may have at most.
pub const PANE_KEYS_LIMIT: usize = 1024;

#[derive(Clone, Debug, Default)]
pub struct Obj {
    /// the object's type first, then the types attached to it
    pub types: Vec<String>,
    /// the attributes of the object's type
    pub attrs: Map<String, Value>,
    /// the attributes of each attached type
    pub parts: BTreeMap<String, Map<String, Value>>,
    pub rooms: Vec<String>,
    pub version: u64,
    pub texts: BTreeMap<String, String>,
}

impl Obj {
    /// The attributes of one of the object's types.
    pub fn of(&self, t: &str) -> Option<&Map<String, Value>> {
        if self.types.first().map(String::as_str) == Some(t) {
            Some(&self.attrs)
        } else {
            self.parts.get(t)
        }
    }
    fn of_mut(&mut self, t: &str) -> Option<&mut Map<String, Value>> {
        if self.types.first().map(String::as_str) == Some(t) {
            Some(&mut self.attrs)
        } else {
            self.parts.get_mut(t)
        }
    }
    pub fn carries(&self, t: &str) -> bool {
        self.types.iter().any(|x| x == t)
    }
}

/// A generator of the module (its schedules), as the kernel keeps it.
#[derive(Clone, Debug)]
pub struct Generator {
    pub id: String,
    pub op: String,
    pub rrule: String,
    pub state: String,
    pub failures: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Link {
    pub reference: String,
    pub from: String,
    pub to: String,
    /// the account whose order made the link
    pub by: String,
}

/// A redemption code, kept by the hash of its secret only.
#[derive(Clone, Debug)]
pub struct Code {
    pub account: String,
    pub expires: i64,
    pub used: bool,
    pub ended: bool,
}

/// A bearer token, kept by its hash only.
#[derive(Clone, Debug)]
pub struct Token {
    pub account: String,
    pub expires: i64,
    pub revoked: bool,
}

/// Days a token from a redemption code lives.
pub const TOKEN_DAYS: i64 = 90;
/// Agent accounts one person sponsors at most for one module.
pub const MODULE_AGENTS: usize = 20;

/// A hash of a secret (FNV-1a, 64 bit, twice): the world keeps no secret in the clear.
pub fn hash(secret: &str) -> String {
    let f = |seed: u64| {
        secret.bytes().fold(seed, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
        })
    };
    format!(
        "{:016x}{:016x}",
        f(0xcbf2_9ce4_8422_2325),
        f(0x8422_2325_cbf2_9ce4)
    )
}

/// A write lock (`POST /v1/locks`) on objects, until `expires`.
#[derive(Clone, Debug)]
pub struct Lock {
    pub objects: Vec<String>,
    pub holder: String,
    pub expires: i64,
    /// the processing type of the filter it was taken by: its expiry counts an attempt
    pub work: Option<String>,
}

/// The failed attempts of a processing type at an object, below the limit.
#[derive(Clone, Copy, Debug, Default)]
pub struct Attempts {
    pub count: u32,
    /// a lock by filter leaves the object out until then
    pub retry_at: i64,
}

#[derive(Clone, Debug)]
pub struct Event {
    pub seq: u64,
    pub kind: &'static str,
    pub id: String,
    pub filter: String,
    /// the rooms the object lay in, for the read check of a deleted object
    pub rooms: Vec<String>,
    pub t: String,
}

/// A whole operation of someone else, run and committed just before the first order of the one
/// under way. The kernel locks what an order writes or holds until the operation ends, and an
/// expected version is compared when the object is locked: one that comes in later still meets
/// that lock or that comparison.
#[derive(Clone)]
pub struct Between(pub std::sync::Arc<dyn Fn(&Kernel) + Send + Sync>);

impl std::fmt::Debug for Between {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("Between")
    }
}

#[derive(Clone, Debug, Default)]
pub struct World {
    pub objs: BTreeMap<String, Obj>,
    pub links: Vec<Link>,
    pub next: u64,
    pub root: String,
    pub flotte: String,
    pub carrier: String,
    pub clock: i64,
    pub events: Vec<Event>,
    pub seq: u64,
    /// cursors below this number are gone (`events.gone`)
    pub oldest: u64,
    pub audit: Vec<Value>,
    /// last `showpane` audit line per caller and agent account
    pub show_audit: BTreeMap<(String, String), i64>,
    /// the request that started the open order: the account and whether its token was made in a
    /// browser session
    pub request: Option<(String, bool)>,
    /// whether the open operation is marked `secretResult`
    pub secret_op: bool,
    /// the first write of module code that failed in the open operation: it aborted the whole order
    failed: Option<String>,
    /// redemption codes and tokens by the hashes of their secrets
    pub codes: BTreeMap<String, Code>,
    pub tokens: BTreeMap<String, Token>,
    /// every committed state of every object, oldest first (the versions of the tenant)
    pub history: Vec<Value>,
    /// a counter for secrets
    pub drawn: u64,
    /// tests: `revoke-tokens` fails as a kernel that is not reachable would
    pub fail_revoke: bool,
    /// tests: the same for `deactivate-account`
    pub fail_deactivate: bool,
    /// tests: the kernel refuses the next assignment to an account of another module with this
    /// `reason` of `grant.agent_reserved`, whatever the conditions
    pub refuse_grant: Option<String>,
    /// the open order was started by an agent a person invited: also as the carrier it gives and
    /// ends no rights (`grant.reserved`)
    delegated: bool,
    /// tests: the carrier does not see the reference `sponsor` of an agent account
    pub hide_sponsor: bool,
    /// tests: references protect their target, as from kernel 0.13.0-beta.1 on: an order (or the end
    /// of a transaction) that deletes an object some other object still points to is refused at its
    /// end (`object.referenced`), after the module's code ran, so that the code cannot catch it.
    /// Written after the kernel's source, not measured. Off, the references to a deleted object end
    /// with it, as in the kernels before
    pub protect: bool,
    /// tests: `blockers` answers module code with this error (409)
    pub refuse_blockers: Option<String>,
    /// tests: the module's types can be cloned, as if none were `@notClonable`: only `guard` is left
    pub clonable: bool,
    /// tests: `delete` on one type an object carries deletes the whole object, instead of `delete` on
    /// each, as kernel 0.13.0-alpha.4 asks. The widest rule there can be: what the module refuses here it
    /// refuses under any narrower one too
    pub one_type_deletes: bool,
    /// tests: agent accounts another module does not let go, with its error: refused by a `before`
    /// hook on the deletion
    pub refused_before: BTreeMap<String, String>,
    /// tests: the same, refused only at the end of the order, after the module's code ran
    pub refused_at_end: BTreeMap<String, String>,
    /// the references a deletion of the open order (or of the transaction this state is of) ended:
    /// with [`World::protect`] none of them may come from an object that is still there
    dangling: Vec<Link>,
    /// what was deleted, as it last was: whether somebody could read it
    gone: BTreeMap<String, Obj>,
    /// tests: an end is read of this module's types first ([`World::read_reference`]), as kernel
    /// 0.13.0-beta.1 does it for module code
    pub own_first: bool,
    /// tests: modules switched off in the tenant: their types show to nobody, but their ends count
    pub inactive: BTreeSet<String>,
    /// tests: a kernel without the feature `pane-typed`: its input route asks `write` on every
    /// type the session carries
    pub untyped_panes: bool,
    /// tests: objects the module's carrier does not read
    pub unseen: BTreeSet<String>,
    /// the module's schedules by operation
    pub generators: BTreeMap<String, Generator>,
    /// tests: the tasks module knows `role` (0.7.0-alpha.11 and later); without it a query that
    /// names `role` fails, as the read probe expects of tasks 0.6.0
    pub tasks_role: bool,
    /// tests: the tasks module is 0.8, which keeps [`OPEN`] and [`ESCALATION`] at tasks and
    /// lets only a role's module take its task off
    pub marks: bool,
    /// tests: objects at which the tasks module refuses every write of a task
    pub poison: BTreeSet<String>,
    /// tests: objects whose reading by module code fails with this error id (409); a type's name
    /// here fails its queries
    pub unreadable: BTreeMap<String, String>,
    /// tests: milliseconds each read (and each `account-info`) of module code takes
    pub read_delay: i64,
    pub info_delay: i64,
    /// tests: someone else writes this object just before the next order of module code
    pub race: Option<String>,
    /// tests: see [`Between`]
    pub between: Option<Between>,
    /// tests: the order of another call of the module, committed just before the next order of
    /// module code
    pub other_call: Option<Value>,
    /// time spent by reads in the running operation, added to the clock at its end
    pub lag: Cell<i64>,
    /// tests: every order as it was asked for, with the account that asked, refused ones too
    pub orders: Vec<(String, Value)>,
    /// write locks by their id, expired ones until the next look
    pub locks: BTreeMap<String, Lock>,
    /// failed attempts by object and processing type
    pub attempts: BTreeMap<(String, String), Attempts>,
    /// the lock the running request presents (`I3cm-Lock`): module code writes with it
    pub presented: Option<String>,
    /// drone accounts a tenant administrator paused: a lock by filter finds them nothing
    pub paused: BTreeSet<String>,
    /// every reported attempt as it came in, with its object
    pub reported: Vec<Value>,
    /// tests: the objects of every lock a transaction asked for, refused ones too
    pub tx_locks: Vec<Vec<String>>,
    /// explicit transactions by id, ended ones too
    pub txs: BTreeMap<String, Tx>,
    /// while an operation is open: the state outside its order, which side requests work on and a
    /// failed operation goes back to
    pub base: Option<Box<World>>,
    /// the transaction whose order runs, in the state made for it
    inside: Option<String>,
    /// a counter for the ends of transactions
    pub txn: u64,
    /// tests: what another order writes at a part just before the next transaction begins
    pub meanwhile: Option<(String, &'static str, Value)>,
    /// tests: just before the next transaction begins, the carrier does not read this object any
    /// more; with `true` it leaves the module's rooms, so that the carrier cannot lock it either
    pub vanish: Option<(String, bool)>,
    /// tests: objects another order is writing; a side request waits for them in vain
    pub busy_rows: BTreeSet<String>,
    /// tests: the same, but only the end of a transaction meets the other order
    pub busy_ends: BTreeSet<String>,
    /// tests: objects under a delete lock of someone else: neither they nor what they end with goes
    pub delete_locks: BTreeSet<String>,
    /// tests: objects some module's hook refuses to have deleted
    pub undeletable: BTreeSet<String>,
    /// tests: `transaction-lock` too answers `object.not_found` for what the caller cannot read, as
    /// orders do
    pub lock_not_found: bool,
    /// tests: orders answer `rights.denied` for what the caller cannot read, as kernel 0.13 did
    /// before it answered `object.not_found`; only the id differs, not when it is asked
    pub unread_denied: bool,
    /// tests: no slot for side requests of module code comes free
    pub no_slot: bool,
    /// tests: milliseconds each side request of module code takes
    pub side_delay: i64,
    /// tests: no transaction of module code can be begun (this error), or listed
    pub refuse_begin: Option<String>,
    pub refuse_list: bool,
    /// tests: a hook refuses the end of every transaction that wrote the object, with this error id
    pub refuse_end: BTreeMap<String, String>,
    /// objects written in the open order
    touched: BTreeSet<String>,
    /// filter membership of touched objects when the order first touched them
    before: BTreeMap<String, (Vec<String>, Vec<String>)>,
    local: BTreeMap<String, String>,
}

/// The types of the module marked `@notClonable`. A test checks this list against `i3cm/types/flotte.ts`.
pub const NOT_CLONABLE: &[&str] = &[
    "flotte:Fleet",
    "flotte:Agent",
    "flotte:Session",
    "flotte:Screen",
    "flotte:AdminRight",
    "flotte:StartRight",
    "flotte:ShareRight",
    "flotte:DroneRight",
];

pub fn err(id: &str, status: u16) -> String {
    json!({ "error_id": id, "description": id, "status": status }).to_string()
}

/// The status a module's own error (`flotte.*`) reaches the caller with: the kernel keeps 400,
/// 404, 409 and 422 and answers any other as 400. Kernel errors keep theirs.
pub fn module_status(e: &str) -> String {
    let Ok(mut v) = serde_json::from_str::<Value>(e) else {
        return e.to_string();
    };
    let own = v
        .get("error_id")
        .and_then(Value::as_str)
        .is_some_and(|id| id.starts_with("flotte."));
    let status = v.get("status").and_then(Value::as_u64).unwrap_or(400);
    if own && ![400, 404, 409, 422].contains(&status) {
        v["status"] = json!(400);
    }
    v.to_string()
}

/// The opposite end of a reference, seen from its target.
fn reverse(reference: &str) -> &'static str {
    match reference {
        "flotte:Agent.fleet" => "agents",
        "flotte:Fleet.drone" => "flotteFleet",
        "flotte:Agent.account" => "flotteAgent",
        "flotte:Session.agent" => "session",
        "flotte:Session.account" => "flotteSession",
        "flotte:Session.startedBy" => "flotteStarted",
        "flotte:Screen.session" => "screen",
        "flotte:Job.session" => "jobs",
        "flotte:Job.requestedBy" => "flotteRequested",
        "flotte:Job.jobRequestedBy" => "flotteJobRequested",
        "flotte:ScreenJob.screenRequestedBy" => "flotteScreenRequested",
        "base:Assignment.holder" => "assignments",
        "tasks:Task.assignees" => "tasksAssigned",
        "tasks:Task.editor" => "tasksEdited",
        "tasks:Task.parent" => "subtasks",
        "tasks:Task.series" => "occurrences",
        "tasks:Task.current" => "currentOf",
        "tasks:Task.concerns" => "tasksConcerning",
        "tasks:Task.escalateTo" => "tasksEscalated",
        "dms:Document.concerns" => "documents",
        "tpl:Template.current" => "currentOf",
        r if r.starts_with("aaa:Twin.") => "aaaTwins",
        r if r.starts_with("zzz:Twin.") => "zzzTwins",
        "aaa:One.account" => "aaaOnes",
        "aaa:Crew.agents" => "aaaCrews",
        other => panic!("unknown reference {other}"),
    }
}

/// The type that declares a reference.
fn ref_type(reference: &str) -> &str {
    reference.rsplit_once('.').map(|(t, _)| t).unwrap_or("")
}

/// Of several references with one end name the one module code means: its own, else the base's.
fn near(found: &[&'static str]) -> Option<&'static str> {
    let of = |ns: &str| found.iter().copied().filter(|r| r.starts_with(ns)).min();
    of("flotte:").or_else(|| of("base:"))
}

/// Every reference the simulation knows, for finding the one an end of an object belongs to.
const REFERENCES: &[&str] = &[
    "flotte:Agent.fleet",
    "flotte:Fleet.drone",
    "flotte:Agent.account",
    "flotte:Session.agent",
    "flotte:Session.account",
    "flotte:Session.startedBy",
    "flotte:Screen.session",
    "flotte:Job.session",
    "flotte:Job.requestedBy",
    "flotte:Job.jobRequestedBy",
    "flotte:ScreenJob.screenRequestedBy",
    "base:Assignment.holder",
    "tasks:Task.assignees",
    "tasks:Task.editor",
    "tasks:Task.parent",
    "tasks:Task.series",
    "tasks:Task.current",
    "tasks:Task.concerns",
    "tasks:Task.escalateTo",
    "dms:Document.concerns",
    "tpl:Template.current",
    // a type of a module that sorts before this one, and one of a module behind it, whose ends have
    // the names of this module's
    "aaa:Crew.agents",
    "aaa:One.account",
    "aaa:Twin.account",
    "aaa:Twin.agent",
    "aaa:Twin.drone",
    "aaa:Twin.session",
    "aaa:Twin.fleet",
    "zzz:Twin.account",
    "zzz:Twin.agent",
    "zzz:Twin.drone",
    "zzz:Twin.session",
    "zzz:Twin.fleet",
];

/// The type at the far end of a reference, where that end has a name more than one reference uses.
fn far_type(reference: &str) -> Option<&'static str> {
    match reference {
        "tasks:Task.parent" | "tasks:Task.series" | "tasks:Task.current" => Some("tasks:Task"),
        "tpl:Template.current" => Some("tpl:Edition"),
        "flotte:Agent.fleet" => Some("flotte:Fleet"),
        "flotte:Session.agent" => Some("flotte:Agent"),
        "flotte:Screen.session" => Some("flotte:Session"),
        _ => None,
    }
}

/// Whether the catalog defines a reference (an assignment has none to a profile).
fn known(reference: &str) -> bool {
    matches!(
        reference,
        "flotte:Agent.fleet"
            | "flotte:Fleet.drone"
            | "flotte:Agent.account"
            | "flotte:Session.agent"
            | "flotte:Session.account"
            | "flotte:Session.startedBy"
            | "flotte:Screen.session"
            | "flotte:Job.session"
            | "flotte:Job.requestedBy"
            | "flotte:Job.jobRequestedBy"
            | "flotte:ScreenJob.screenRequestedBy"
            | "base:Assignment.holder"
    ) || (reference.starts_with("tasks:Task.") && REFERENCES.contains(&reference))
}

fn forward(reference: &str) -> &str {
    reference.rsplit('.').next().unwrap_or(reference)
}

/// A tiny evaluator for the filter expressions the module uses on objects of (or carrying) type
/// `host`: `a = 'v'`, `a in ('v', 'w')`, `a.exists()` and `@tasks:open`, joined by `and`. A bare
/// name on a session is its own attribute, else the attribute of the one part type that declares
/// it (missing while that part is not attached).
pub fn matches(o: &Obj, host: &str, expr: &str) -> bool {
    let expr = expr.trim().replace("@tasks:open", TASKS_OPEN);
    if expr.is_empty() {
        return true;
    }
    let get = |name: &str| -> Option<Value> {
        let t = resolve(host, name, SESSION_ATTRS, SESSION_PARTS)
            .unwrap_or_else(|e| panic!("{e}"))
            .unwrap_or_else(|| host.to_string());
        o.of(&t)
            .and_then(|m| m.get(name))
            .filter(|v| !v.is_null())
            .cloned()
    };
    expr.split(" and ").all(|clause| {
        let c = clause.trim();
        let val = |s: &str| s.trim().trim_matches('\'').to_string();
        if let Some(a) = c.strip_suffix(".exists()") {
            return get(a.trim()).is_some();
        }
        if let Some((a, v)) = c.split_once(" = ") {
            return get(a.trim()).as_ref().and_then(Value::as_str) == Some(val(v).as_str());
        }
        if let Some((a, vs)) = c.split_once(" in ") {
            let list: Vec<String> = vs
                .trim()
                .trim_start_matches('(')
                .trim_end_matches(')')
                .split(',')
                .map(val)
                .collect();
            return get(a.trim())
                .as_ref()
                .and_then(Value::as_str)
                .is_some_and(|x| list.iter().any(|v| v == x));
        }
        panic!("filter not simulated: {c}")
    })
}

impl World {
    pub fn new() -> World {
        let mut w = World {
            clock: 1_796_342_400_000,
            tasks_role: true,
            protect: true,
            ..World::default()
        }; // 2026-12-04T00:00:00Z
        for (op, rrule) in [
            ("tick", "FREQ=MINUTELY"),
            ("syncTasks", "FREQ=MINUTELY"),
            ("syncAccountTasks", "FREQ=HOURLY;BYMINUTE=30"),
            ("endRights", "FREQ=MINUTELY"),
        ] {
            let id = w.id();
            w.generators.insert(
                op.into(),
                Generator {
                    id,
                    op: op.into(),
                    rrule: rrule.into(),
                    state: "active".into(),
                    failures: 0,
                },
            );
        }
        w.root = w.add("base:Room", json!({ "name": "root" }), &[]);
        let root = w.root.clone();
        w.flotte = w.add("base:Room", json!({ "name": "flotte" }), &[&root]);
        w.carrier = w.add(
            "base:AgentAccount",
            json!({ "login": "flotte:system" }),
            &[&root],
        );
        w
    }

    pub fn id(&mut self) -> String {
        self.next += 1;
        format!("{:08x}-0000-4000-8000-{:012x}", self.next, self.next)
    }

    pub fn add(&mut self, t: &str, attrs: Value, rooms: &[&str]) -> String {
        let id = self.id();
        self.objs.insert(
            id.clone(),
            Obj {
                types: vec![t.to_string()],
                attrs: attrs.as_object().cloned().unwrap_or_default(),
                rooms: rooms.iter().map(|r| r.to_string()).collect(),
                version: 1,
                ..Obj::default()
            },
        );
        id
    }

    /// The clock as module code reads it: with the time its reads took so far.
    pub fn now(&self) -> i64 {
        self.clock + self.lag.get()
    }

    fn slow(&self, ms: i64) {
        self.lag.set(self.lag.get() + ms);
    }

    /// The reference an end of an object belongs to (from it, or to it from another object), as the
    /// kernel finds it: by the types the object carries, narrowed by `named`. Exactly one may be left.
    fn end_reference(
        &self,
        id: &str,
        end: &str,
        named: Option<&str>,
    ) -> Result<&'static str, String> {
        let Some(o) = self.objs.get(id) else {
            return Err(err("object.not_found", 404));
        };
        let found: Vec<&'static str> = REFERENCES
            .iter()
            .filter(|r| {
                (forward(r) == end && o.carries(ref_type(r)))
                    || (reverse(r) == end && far_type(r).is_none_or(|t| o.carries(t)))
            })
            .filter(|r| named.is_none_or(|n| n == **r))
            .copied()
            .collect();
        let nearer = if self.own_first { near(&found) } else { None };
        match found[..] {
            [one] => Ok(one),
            _ if nearer.is_some() => Ok(nearer.unwrap_or_default()),
            [] if named.is_some() => Err(err("reference.wrong_end", 400)),
            [] => Err(err("reference.unknown_end", 400)),
            _ => Err(err("path.ambiguous", 400)),
        }
    }

    /// The reference an end is read of. As kernel 0.13.0-alpha.4 does it: of all the object's types
    /// give, also one of a module that is switched off, the first by name. With [`World::own_first`]
    /// as kernel 0.13.0-beta.1 does it for module code: one of this module, else one of the base, else
    /// the only one there is. Of several of other modules none: the end is left out.
    fn read_reference(&self, id: &str, end: &str) -> Option<&'static str> {
        let o = self.objs.get(id)?;
        let given = REFERENCES.iter().copied().filter(|r| {
            (forward(r) == end && o.carries(ref_type(r)))
                || (reverse(r) == end && far_type(r).is_none_or(|t| o.carries(t)))
        });
        if !self.own_first {
            return given.min();
        }
        let given: Vec<&'static str> = given.collect();
        match given[..] {
            [one] => Some(one),
            _ => near(&given),
        }
    }

    /// What module code and callers read at an end ([`World::read_reference`]).
    fn read_targets(&self, id: &str, end: &str) -> Vec<String> {
        let Some(reference) = self.read_reference(id, end) else {
            return Vec::new();
        };
        let at = self.links.iter().filter(|l| l.reference == reference);
        at.filter_map(|l| match (l.from == id, l.to == id) {
            (true, _) if forward(reference) == end => Some(l.to.clone()),
            (_, true) if reverse(reference) == end => Some(l.from.clone()),
            _ => None,
        })
        .collect()
    }

    pub fn link(&mut self, reference: &str, from: &str, to: &str) {
        let by = self.carrier.clone();
        self.link_by(reference, from, to, &by);
    }

    pub fn link_by(&mut self, reference: &str, from: &str, to: &str, by: &str) {
        reverse(reference);
        self.links.push(Link {
            reference: reference.into(),
            from: from.into(),
            to: to.into(),
            by: by.into(),
        });
    }

    /// A fresh secret with a prefix, never twice the same.
    pub fn secret(&mut self, prefix: &str) -> String {
        self.drawn += 1;
        let mix = |mut z: u64| {
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            z ^ (z >> 31)
        };
        let seed = (self.clock as u64) ^ self.drawn.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        format!("{prefix}{:016x}{:016x}", mix(seed), mix(seed ^ 0xa5a5_a5a5))
    }

    /// The account a valid token names.
    pub fn token_account(&self, token: &str) -> Option<String> {
        let t = self.tokens.get(&hash(token))?;
        (!t.revoked
            && t.expires > self.clock
            && self.objs.contains_key(&t.account)
            && !self.deactivated(&t.account))
        .then(|| t.account.clone())
    }

    pub fn deactivated(&self, account: &str) -> bool {
        self.attr(account, "deactivated").as_bool().unwrap_or(false)
    }

    /// Whether an account was made by the module (`origin` `module:flotte`).
    pub fn module_agent(&self, account: &str) -> bool {
        self.is(account, "base:AgentAccount")
            && self.attr(account, "origin") == json!(crate::ORIGIN)
    }

    pub fn is(&self, id: &str, t: &str) -> bool {
        self.objs.get(id).is_some_and(|o| o.carries(t))
    }

    pub fn targets(&self, id: &str, end: &str) -> Vec<String> {
        let mut out = Vec::new();
        for l in &self.links {
            if l.from == id && forward(&l.reference) == end {
                out.push(l.to.clone());
            }
            if l.to == id && reverse(&l.reference) == end {
                out.push(l.from.clone());
            }
        }
        out
    }

    /// The room and every room above it.
    pub fn up(&self, room: &str) -> Vec<String> {
        let mut out = vec![room.to_string()];
        let mut r = room.to_string();
        while let Some(p) = self.objs.get(&r).and_then(|o| o.rooms.first().cloned()) {
            if out.contains(&p) {
                break;
            }
            out.push(p.clone());
            r = p;
        }
        out
    }

    /// Assignments held by an account: (profile name, room).
    pub fn assignments(&self, account: &str) -> Vec<(String, String, String)> {
        let mut out = Vec::new();
        for a in self.targets(account, "assignments") {
            if !self.is(&a, "base:Assignment")
                || !self.targets(&a, "holder").contains(&account.to_string())
            {
                continue;
            }
            let name = self
                .attr(&a, "profile")
                .as_str()
                .unwrap_or_default()
                .to_string();
            let room = self.objs[&a].rooms.first().cloned().unwrap_or_default();
            out.push((a, name, room));
        }
        out
    }

    pub fn holds_at(&self, account: &str, profile: &str, room: &str) -> bool {
        self.assignments(account)
            .iter()
            .any(|(_, p, r)| p == profile && r == room)
    }

    /// Whether `account` has `art` on type `t` at a room in `places` (or above).
    pub fn right(&self, account: &str, art: &str, t: &str, places: &[String]) -> bool {
        let ups: Vec<String> = places.iter().flat_map(|r| self.up(r)).collect();
        self.assignments(account).iter().any(|(_, p, room)| {
            ups.contains(room)
                && profile_rights(p).iter().any(|(arts, types)| {
                    (arts.contains(&art) || (art == "read" && arts.contains(&"write")))
                        && types.contains(&t)
                })
        })
    }

    pub fn reads(&self, account: &str, id: &str) -> bool {
        if account == self.carrier {
            return self.objs.contains_key(id) && !self.unseen.contains(id);
        }
        let Some(o) = self.objs.get(id) else {
            return false;
        };
        let t = o.types[0].as_str();
        if t.ends_with("Account") {
            return (id == account && !self.unseen.contains(id))
                || self.right(account, "read", t, &o.rooms);
        }
        if t.starts_with("base:") && !["base:Assignment", "base:Room"].contains(&t) {
            return false;
        }
        self.right(account, "read", t, &o.rooms)
    }

    pub fn may(&self, account: &str, id: &str, art: &str) -> bool {
        let Some(o) = self.objs.get(id) else {
            return false;
        };
        if let Some(t) = art.strip_prefix("create@") {
            let places = if o.types[0] == "base:Room" {
                vec![id.to_string()]
            } else {
                o.rooms.clone()
            };
            if account == self.carrier {
                return t.starts_with("flotte:") || t == "base:Room" || t == "tasks:Task";
            }
            // asked on a room, the caller need not read it; asked on another object it must
            return (o.types[0] == "base:Room" || self.reads(account, id))
                && self.right(account, "create", t, &places);
        }
        if account == self.carrier {
            return true;
        }
        if let Some((a, t)) = art.split_once('@') {
            return o.carries(t) && self.right(account, a, t, &o.rooms);
        }
        match art {
            "read" => self.reads(account, id),
            // every type the object carries, whether the caller reads it or not
            "write" => o
                .types
                .iter()
                .all(|t| self.right(account, "write", t, &o.rooms)),
            _ => false,
        }
    }

    /// Whether `account` reads the part of type `t` of an object it reads.
    pub fn reads_part(&self, account: &str, id: &str, t: &str) -> bool {
        let Some(o) = self.objs.get(id) else {
            return false;
        };
        // the carrier reads the module's own parts by its profile, like anyone, and in the module's
        // rooms every other type
        if account == self.carrier && !t.starts_with("base:") && t != o.types[0] {
            return self.carrier_may("read", t, o.rooms.first().map_or("", String::as_str));
        }
        account == self.carrier
            || o.types.first().map(String::as_str) == Some(t)
            || self.right(account, "read", t, &o.rooms)
    }

    pub fn view(&self, account: &str, id: &str) -> Option<Value> {
        if !self.reads(account, id) {
            return None;
        }
        let o = &self.objs[id];
        let mut references = Map::new();
        for l in &self.links {
            let (end, other) = if l.from == id {
                // the ends of a part the reader does not read stay hidden
                if !self.reads_part(account, id, ref_type(&l.reference)) {
                    continue;
                }
                (forward(&l.reference).to_string(), &l.to)
            } else if l.to == id {
                (reverse(&l.reference).to_string(), &l.from)
            } else {
                continue;
            };
            if self.read_reference(id, &end) != Some(l.reference.as_str()) {
                continue;
            }
            if self.reads(account, other) || other == account {
                references
                    .entry(end)
                    .or_insert_with(|| json!([]))
                    .as_array_mut()
                    .unwrap()
                    .push(json!(other));
            }
        }
        // the sponsor of an agent account, a reference in the kernel (an attribute here)
        if let Some(sp) = o.attrs.get("sponsor").and_then(Value::as_str)
            && o.types[0] == "base:AgentAccount"
            && !(self.hide_sponsor && account == self.carrier)
            && (self.reads(account, sp) || sp == account)
        {
            references.insert("sponsor".into(), json!([sp]));
        }
        let seen: Vec<&String> = o
            .types
            .iter()
            .filter(|t| self.reads_part(account, id, t))
            // the types of a module that is switched off show to nobody
            .filter(|t| {
                !t.split(':')
                    .next()
                    .is_some_and(|m| self.inactive.contains(m))
            })
            .collect();
        Some(json!({
            "id": id,
            "_version": o.version,
            "types": seen.iter().map(|t| json!({ "type": t })).collect::<Vec<_>>(),
            "parts": seen.iter().map(|t| json!({ "type": t, "attributes": o.of(t) })).collect::<Vec<_>>(),
            "references": references,
            "rooms": o.rooms.iter().filter(|r| self.sees_room(account, r)).collect::<Vec<_>>(),
        }))
    }

    /// Whether an answer to `account` names the room: the kernel leaves out every room the account
    /// neither reads nor holds an assignment at (one at a room above does not count).
    fn sees_room(&self, account: &str, room: &str) -> bool {
        account == self.carrier
            || self.assignments(account).iter().any(|(_, _, r)| r == room)
            || self.right(account, "read", "base:Room", &[room.to_string()])
    }

    fn membership(&self, id: &str) -> Vec<String> {
        let Some(o) = self.objs.get(id) else {
            return Vec::new();
        };
        FILTERS
            .iter()
            .filter(|(_, t, w)| o.carries(t) && matches(o, t, w))
            .map(|(n, _, _)| n.to_string())
            .collect()
    }

    fn touch(&mut self, id: &str) {
        if self.touched.insert(id.to_string()) {
            let rooms = self
                .objs
                .get(id)
                .map(|o| o.rooms.clone())
                .unwrap_or_default();
            self.before
                .insert(id.to_string(), (self.membership(id), rooms));
        }
    }

    fn resolve(&self, r: &str) -> String {
        if let Some(id) = self.local.get(r) {
            return id.clone();
        }
        if r == "flotte" {
            return self.flotte.clone();
        }
        r.to_string()
    }

    /// Applies order operations as `account` (only the carrier writes the module's objects).
    pub fn apply(&mut self, account: &str, ops: &Value) -> Result<Value, String> {
        self.orders.push((account.to_string(), ops.clone()));
        let (list, expect) = match ops {
            Value::Array(a) => (a.clone(), Map::new()),
            Value::Object(o) => (
                o.get("ops")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default(),
                o.get("expectVersions")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default(),
            ),
            _ => return Err(err("order.bad", 400)),
        };
        for (id, v) in &expect {
            // an object this order already changed has another version than the one read
            let cur = self.objs.get(id).map(|o| o.version);
            if cur != v.as_u64() || self.touched.contains(id) {
                return Err(err("version.changed", 409));
            }
        }
        let mut created = Map::new();
        let mut detached: Vec<(String, String)> = Vec::new();
        for op in &list {
            let s = |k: &str| {
                op.get(k)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string()
            };
            let kind = s("op");
            let id = self.resolve(&s("id"));
            if account != KERNEL {
                let (from, to) = (self.resolve(&s("from")), self.resolve(&s("to")));
                self.check_visible(account, op, [&id, &from, &to])?;
            }
            if kind == "clone" {
                let clone = self.clone_object(account, &id, &self.resolve(&s("room")))?;
                self.local.insert(s("ref"), clone.clone());
                created.insert(s("ref"), json!(clone));
                continue;
            }
            // the types the operation writes: the hook of each runs
            let written: Vec<String> = match kind.as_str() {
                "create" => op["types"]
                    .as_object()
                    .map(|t| t.keys().cloned().collect())
                    .unwrap_or_default(),
                "link" => vec![ref_type(&s("reference")).to_string()],
                "attach" | "detach" => vec![s("type")],
                "update" => op["types"]
                    .as_object()
                    .map(|t| t.keys().cloned().collect())
                    .unwrap_or_default(),
                "unlink" => self
                    .end_reference(&id, &s("end"), op["reference"].as_str())
                    .map(|r| vec![ref_type(r).to_string()])
                    .unwrap_or_default(),
                _ => self
                    .objs
                    .get(&id)
                    .map(|o| vec![o.types[0].clone()])
                    .unwrap_or_default(),
            };
            // the types whose hooks run: for `update` and `delete` every type of the object, as in
            // the kernel, not only those the operation names
            let hooked: Vec<String> = match kind.as_str() {
                "update" | "delete" => self
                    .objs
                    .get(&id)
                    .map(|o| o.types.clone())
                    .unwrap_or_default(),
                _ => written.clone(),
            };
            // whoever attaches a type: the hooks on `attach` of every type the object carries
            if kind == "attach" {
                let types = self.objs.get(&id).map(|o| o.types.clone());
                for t in types
                    .iter()
                    .flatten()
                    .filter(|t| ATTACH_HOOKS.contains(&t.as_str()))
                {
                    self.run_hook(account, &json!({
                        "phase": "before", "on": "attach", "type": t, "id": id, "typeName": s("type"), "op": op,
                    }))?;
                }
            }
            // the module's `before` hook runs for every write of its types by another account
            if account != self.carrier {
                // a generated failure type has no hooks of its own
                for t in hooked
                    .iter()
                    .filter(|t| t.starts_with("flotte:") && failure_of(t).is_none())
                {
                    self.hook(account, op, t)?;
                }
                if written
                    .iter()
                    .any(|t| t.starts_with("base:") || t.is_empty())
                    || written.is_empty()
                {
                    return Err(err("rights.denied", 404));
                }
            }
            if account != KERNEL
                && matches!(kind.as_str(), "create" | "attach" | "update" | "detach")
                && let Some(t) = written.iter().find(|t| failure_of(t).is_some())
            {
                return Err(error(
                    "failure.kernel_only",
                    409,
                    "only the kernel writes a failure type",
                    "",
                    json!({ "type": t }),
                ));
            }
            let from = self.resolve(&s("from"));
            self.check_lock(account, if kind == "link" { &from } else { &id })?;
            match kind.as_str() {
                "delete" if self.undeletable.contains(&id) => return Err(err("some.hook", 422)),
                "delete" => self.check_delete_lock(&id)?,
                "link" => self.check_link_target(&self.resolve(&s("to")))?,
                _ => {}
            }
            if account == self.carrier {
                self.check_carrier(&kind, &id, &written)?;
            }
            // the hooks of the tasks module run in every write of an object that carries a task
            if written.iter().chain(&hooked).any(|t| t == "tasks:Task") {
                self.tasks_rules(account, op, &id)?;
            }
            match kind.as_str() {
                "create" => {
                    let room = self.resolve(&s("room"));
                    if !self.is(&room, "base:Room") {
                        return Err(err("room.unknown", 404));
                    }
                    let (t, attrs) = op["types"]
                        .as_object()
                        .and_then(|m| m.iter().next())
                        .map(|(t, a)| (t.clone(), a.clone()))
                        .ok_or_else(|| err("order.bad", 400))?;
                    if crate::MARKERS.contains(&t.as_str()) {
                        return Err(error(
                            "flotte.managed",
                            422,
                            "marker types have no objects",
                            "",
                            json!({}),
                        ));
                    }
                    if t == "flotte:Fleet" {
                        let name = attrs.get("name").cloned();
                        if self
                            .objs
                            .values()
                            .any(|o| o.types[0] == t && o.attrs.get("name") == name.as_ref())
                        {
                            return Err(err("value.not_unique", 409));
                        }
                    }
                    if t == "base:Assignment" {
                        let Some(profile) = attrs.get("profile").and_then(Value::as_str) else {
                            return Err(error(
                                "value.required",
                                400,
                                "an assignment names its profile",
                                "",
                                json!({ "attribute": "profile" }),
                            ));
                        };
                        if self.delegated {
                            return Err(delegated_refusal(&t));
                        }
                        self.check_grant(account, profile, &room)?;
                    }
                    let mut a = attrs.as_object().cloned().unwrap_or_default();
                    a.retain(|_, v| !v.is_null());
                    let id = self.add(&t, Value::Object(a), &[&room]);
                    // the kernel marks what module code assigns; one made by hand has no origin
                    if t == "base:Assignment"
                        && account == self.carrier
                        && let Some(o) = self.objs.get_mut(&id)
                    {
                        o.attrs.insert("origin".into(), json!(crate::ORIGIN));
                    }
                    self.touched.insert(id.clone());
                    self.before.insert(id.clone(), (Vec::new(), vec![room]));
                    if let Some(r) = op.get("ref").and_then(Value::as_str) {
                        if self.local.contains_key(r) {
                            return Err(err("order.duplicate_ref", 400));
                        }
                        self.local.insert(r.into(), id.clone());
                        created.insert(r.into(), json!(id));
                    }
                }
                // locks the object until the order ends and writes nothing
                "hold" => {
                    if !self.objs.contains_key(&id) {
                        return Err(err("object.not_found", 404));
                    }
                }
                "attach" => {
                    let t = s("type");
                    let Some(o) = self.objs.get(&id) else {
                        return Err(err("object.not_found", 404));
                    };
                    if o.carries(&t) {
                        return Err(err("type.already_attached", 409));
                    }
                    // a part type that requires a host attaches only to it
                    if SESSION_PARTS.iter().any(|(p, _)| *p == t) && o.types[0] != "flotte:Session"
                    {
                        return Err(err("requires.unmet", 409));
                    }
                    let host = failure_of(&t).or((t == DEADLINE).then_some("tasks:Task"));
                    if host.is_some_and(|p| !o.carries(p)) {
                        return Err(err("requires.unmet", 409));
                    }
                    self.touch(&id);
                    let o = self.objs.get_mut(&id).unwrap();
                    // only what is given: nothing of an earlier part of the type comes back
                    let mut values = op["values"].as_object().cloned().unwrap_or_default();
                    values.retain(|_, v| !v.is_null());
                    o.types.push(t.clone());
                    o.parts.insert(t, values);
                }
                "detach" => {
                    let t = s("type");
                    if !self.objs.get(&id).is_some_and(|o| o.parts.contains_key(&t)) {
                        return Err(err("part.not_found", 404));
                    }
                    if self.is(&id, &failure_type(&t)) {
                        return Err(err("requires.unmet", 409));
                    }
                    self.attempts.remove(&(id.clone(), t.clone()));
                    self.touch(&id);
                    let o = self.objs.get_mut(&id).unwrap();
                    o.parts.remove(&t);
                    o.types.retain(|x| *x != t);
                    detached.push((id.clone(), t));
                }
                "update" => {
                    if !self.objs.contains_key(&id) {
                        return Err(err("object.not_found", 404));
                    }
                    self.touch(&id);
                    let o = self.objs.get_mut(&id).unwrap();
                    for (t, attrs) in op["types"].as_object().cloned().unwrap_or_default() {
                        let Some(m) = o.of_mut(&t) else {
                            return Err(err("type.not_on_object", 409));
                        };
                        for (k, v) in attrs.as_object().cloned().unwrap_or_default() {
                            if v.is_null() {
                                m.remove(&k);
                            } else {
                                m.insert(k, v);
                            }
                        }
                    }
                }
                "text" => {
                    if !self.objs.contains_key(&id) {
                        return Err(err("object.not_found", 404));
                    }
                    self.touch(&id);
                    self.objs
                        .get_mut(&id)
                        .unwrap()
                        .texts
                        .insert(s("textType"), s("content"));
                }
                "link" => {
                    let from = self.resolve(&s("from"));
                    let to = self.resolve(&s("to"));
                    if !self.objs.contains_key(&from) || !self.objs.contains_key(&to) {
                        return Err(err("object.not_found", 404));
                    }
                    let reference = s("reference");
                    if !known(&reference) {
                        return Err(error(
                            "reference.unknown",
                            400,
                            "unknown reference",
                            "",
                            json!({ "reference": reference }),
                        ));
                    }
                    if !self.is(&from, ref_type(&reference)) {
                        return Err(err("type.not_on_object", 409));
                    }
                    // an account another module made gets a profile of this module only under the
                    // kernel's conditions for it
                    if reference == "base:Assignment.holder"
                        && self
                            .attr(&to, "origin")
                            .as_str()
                            .is_some_and(|o| o.starts_with("module:") && o != crate::ORIGIN)
                    {
                        self.check_foreign_grant(account, &from, &to)?;
                    }
                    // a reference to one object (all of the module's) takes one link
                    if !self.targets(&from, forward(&reference)).is_empty()
                        && reference.starts_with("flotte:")
                    {
                        return Err(err("cardinality.violated", 409));
                    }
                    self.touch(&from);
                    self.link_by(&reference, &from, &to, account);
                }
                "unlink" => {
                    let end = s("end");
                    let reference = self.end_reference(&id, &end, op["reference"].as_str())?;
                    let target = op.get("target").and_then(Value::as_str).map(String::from);
                    let ended = |l: &Link| {
                        let mine = l.reference == reference
                            && ((l.from == id && forward(reference) == end)
                                || (l.to == id && reverse(reference) == end));
                        let other = if l.from == id { &l.to } else { &l.from };
                        mine && target.as_ref().is_none_or(|t| t == other)
                    };
                    // also one whose target the order deleted already
                    let dangling = self.dangling.iter().any(ended);
                    self.dangling.retain(|l| !ended(l));
                    if self.links.iter().any(ended) {
                        self.links.retain(|l| !ended(l));
                        self.touch(&id);
                    } else if target.is_some() && !dangling {
                        return Err(err("reference.not_found", 404));
                    }
                    // an empty end: nothing changes, and the object gets no new version
                }
                "delete" => {
                    if !self.objs.contains_key(&id) {
                        return Err(err("object.not_found", 404));
                    }
                    if self.is(&id, "base:AgentAccount") {
                        self.delete_account_checked(account, &id)?;
                        continue;
                    }
                    if self.is(&id, "base:Assignment") {
                        let profile = self
                            .attr(&id, "profile")
                            .as_str()
                            .unwrap_or_default()
                            .to_string();
                        let room = self.objs[&id].rooms.first().cloned().unwrap_or_default();
                        self.check_grant(account, &profile, &room)?;
                    }
                    let mut ends = vec![id.clone()];
                    if self.is(&id, "base:Room") {
                        ends.extend(self.room_ends(account, &id)?);
                    }
                    for x in &ends {
                        self.check_delete_lock(x)?;
                    }
                    if self.delegated && ends.iter().any(|x| self.is(x, "base:Assignment")) {
                        return Err(delegated_refusal("base:Assignment"));
                    }
                    // its parts go with it, whatever rights the caller has on them
                    ends.extend(self.parts_of(&id));
                    self.touch(&id);
                    for x in &ends {
                        self.touch(x);
                        self.drop_object(x);
                    }
                    self.attempts.retain(|(o, _), _| *o != id);
                    for l in self.locks.values_mut() {
                        l.objects.retain(|o| *o != id);
                    }
                    self.locks.retain(|_, l| !l.objects.is_empty());
                }
                other => return Err(err(&format!("order.unknown_op.{other}"), 400)),
            }
            if self.marks && ["attach", "update", "detach"].contains(&kind.as_str()) {
                self.mark(&id);
            }
        }
        // a part leaves no link behind; the kernel looks at the end, at the objects still there
        for (id, t) in detached {
            if t == "tasks:Task" && self.is(&id, DEADLINE) && !self.is(&id, &t) {
                return Err(error(
                    "integrity.violated",
                    409,
                    "a type is left without the one it requires",
                    "",
                    json!({ "error_id": "type.precondition", "object": id, "type": DEADLINE }),
                ));
            }
            let linked = self
                .links
                .iter()
                .any(|l| ref_type(&l.reference) == t && (l.from == id || l.to == id));
            if linked && self.objs.get(&id).is_some_and(|o| !o.carries(&t)) {
                return Err(error(
                    "integrity.violated",
                    409,
                    "the part still has links",
                    "",
                    json!({ "type": t }),
                ));
            }
        }
        Ok(Value::Object(created))
    }

    /// The hook of tasks 0.8 after a step at an object, written by its own account in the same
    /// order: [`OPEN`] hangs exactly at tasks that are open or have a role, and both types go with
    /// the task. The module's hooks do not run for an attached or detached type of another module.
    fn mark(&mut self, id: &str) {
        let Some(o) = self.objs.get_mut(id) else {
            return;
        };
        let text = |k: &str| {
            let v = o.parts.get("tasks:Task").and_then(|m| m.get(k));
            v.and_then(Value::as_str).map(String::from)
        };
        let task = o.carries("tasks:Task");
        let closed = text("status").is_some_and(|s| s == "done" || s == "cancelled");
        let open = task && (!closed || text("role").is_some());
        if open && !o.carries(OPEN) {
            o.types.push(OPEN.into());
            o.parts.insert(OPEN.into(), Map::new());
        }
        for (t, stays) in [(OPEN, open), (ESCALATION, task)] {
            if !stays {
                o.types.retain(|x| x != t);
                o.parts.remove(t);
            }
        }
    }

    /// The upgrade of the tasks module to 0.8: it marks the tasks that are there.
    pub fn upgrade_tasks(&mut self) {
        self.marks = true;
        let ids: Vec<String> = self.objs.keys().cloned().collect();
        for id in ids {
            self.mark(&id);
        }
    }

    /// The schedule of tasks 0.8 escalates the task at an object.
    pub fn escalate(&mut self, id: &str) {
        assert!(self.marks && self.is(id, "tasks:Task"));
        let at = json!(crate::time::iso(self.clock));
        let o = self.objs.get_mut(id).unwrap();
        o.types.push(ESCALATION.into());
        let record = json!({ "escalationAt": at, "escalationReason": "overdue" });
        o.parts
            .insert(ESCALATION.into(), record.as_object().cloned().unwrap());
        o.version += 1;
    }

    /// The tasks module's rules for a write of a task, as far as the module meets them: a task
    /// with a role is never `done` or `cancelled` by hand, and only a module's carrier writes
    /// `role`; and the test switch that refuses every write of a task at an object.
    fn tasks_rules(&self, account: &str, op: &Value, id: &str) -> Result<(), String> {
        if self.poison.contains(id) {
            return Err(error(
                "tasks.refused",
                422,
                "the tasks module refuses this write (test switch)",
                "",
                json!({ "id": id }),
            ));
        }
        // 0.8: a task with the role of a module is taken off by that module alone
        if self.marks && op["op"] == "detach" && op["type"] == "tasks:Task" {
            let task = self.objs.get(id).and_then(|o| o.parts.get("tasks:Task"));
            let role = task.and_then(|m| m.get("role")).and_then(Value::as_str);
            let of = role.and_then(|r| r.split_once(':')).map(|(ns, _)| ns);
            let mine = account == self.carrier && of == Some("flotte");
            if of.is_some_and(|ns| ns != "tasks") && !mine {
                return Err(err("tasks.part_reserved", 422));
            }
        }
        let values = match op.get("op").and_then(Value::as_str) {
            Some("attach") => op.get("values").cloned(),
            Some("update") => op.get("types").and_then(|t| t.get("tasks:Task")).cloned(),
            _ => None,
        };
        let Some(v) = values else {
            return Ok(());
        };
        let has_role = self
            .objs
            .get(id)
            .and_then(|o| o.parts.get("tasks:Task"))
            .is_some_and(|p| p.get("role").is_some_and(|r| !r.is_null()))
            || v.get("role").is_some_and(|r| !r.is_null());
        if has_role
            && v.get("status")
                .and_then(Value::as_str)
                .is_some_and(|x| x == "done" || x == "cancelled")
        {
            return Err(err("tasks.status_reserved", 422));
        }
        if v.get("role").is_some() && account != self.carrier {
            return Err(err("tasks.role_reserved", 422));
        }
        Ok(())
    }

    /// The end of an order: one new version per written object, filter events, local names end.
    pub fn commit(&mut self) {
        // the end of a transaction is not the end of the open order beside it
        if self.base.is_none() {
            self.failed = None;
        }
        self.local.clear();
        self.dangling.clear();
        let t = crate::time::iso(self.clock);
        for id in std::mem::take(&mut self.touched) {
            let (was, rooms) = self.before.remove(&id).unwrap_or_default();
            let now: Vec<String> = self.membership(&id);
            let rooms = self.objs.get(&id).map(|o| o.rooms.clone()).unwrap_or(rooms);
            if let Some(o) = self.objs.get_mut(&id) {
                o.version += 1;
                let entry = json!({ "id": id, "version": o.version, "types": o.types, "attributes": o.attrs, "parts": o.parts, "texts": o.texts });
                self.history.push(entry);
            }
            for (f, _, _) in FILTERS {
                let (a, b) = (was.iter().any(|x| x == f), now.iter().any(|x| x == f));
                if a != b {
                    self.seq += 7; // numbers grow, not contiguous
                    self.events.push(Event {
                        seq: self.seq,
                        kind: if b { "enter" } else { "leave" },
                        id: id.clone(),
                        filter: f.to_string(),
                        rooms: rooms.clone(),
                        t: t.clone(),
                    });
                }
            }
        }
        self.before.clear();
    }

    pub fn of_type(&self, t: &str) -> Vec<String> {
        self.objs
            .iter()
            .filter(|(_, o)| o.types[0] == t)
            .map(|(id, _)| id.clone())
            .collect()
    }

    pub fn attr(&self, id: &str, a: &str) -> Value {
        self.objs
            .get(id)
            .and_then(|o| o.attrs.get(a).cloned())
            .unwrap_or(Value::Null)
    }

    /// Whether the module's carrier holds `art` on `t` at `room`: the rights of its profile
    /// `flotte:system`, which act in the module's rooms.
    fn carrier_may(&self, art: &str, t: &str, room: &str) -> bool {
        self.in_module_tree(room)
            && profile_rights("flotte:system").iter().any(|(arts, types)| {
                (arts.contains(&art) || (art == "read" && arts.contains(&"write")))
                    && (types.contains(&t) || types.contains(&"*"))
            })
    }

    /// The rights of the module's carrier for an operation on the module's types and on tasks: like
    /// anyone's, those of its profile. Deleting an object needs `delete` on every type it carries,
    /// a failure type among them.
    fn check_carrier(&self, kind: &str, id: &str, written: &[String]) -> Result<(), String> {
        let Some(o) = self.objs.get(id) else {
            return Ok(());
        };
        let (art, types): (&str, &[String]) = match kind {
            "attach" => ("create", written),
            "detach" => ("delete", written),
            "update" => ("write", written),
            "delete" => ("delete", &o.types),
            _ => return Ok(()),
        };
        let room = o.rooms.first().map_or("", String::as_str);
        for t in types.iter().filter(|t| !t.starts_with("base:")) {
            if !self.carrier_may(art, t, room) {
                return Err(error(
                    "rights.denied",
                    404,
                    "not found, or no right",
                    "",
                    json!({ "art": art, "type": t }),
                ));
            }
        }
        Ok(())
    }

    /// A lock in force on an object that keeps others from locking it for writing.
    pub fn lock_on(&self, id: &str) -> Option<Held> {
        self.holds(id).into_iter().find(|h| h.mode != "delete")
    }

    /// Whether a lock by filter for the processing type `t` finds the object now: no open failure,
    /// no waiting time, no lock.
    fn due(&self, id: &str, t: &str) -> bool {
        !self.is(id, &failure_type(t))
            && self
                .attempts
                .get(&(id.to_string(), t.to_string()))
                .is_none_or(|a| a.retry_at <= self.clock)
            && self.lock_on(id).is_none()
    }

    /// Counts a failed attempt. Below the limit the object waits 60 s, doubled each time, at most
    /// an hour; at the limit, or when the attempt is `final`, the kernel attaches the failure type.
    fn count_attempt(&mut self, id: &str, t: &str, report: &Value) -> Result<Value, String> {
        let (_, retries, context) = RETRIES
            .iter()
            .find(|(p, _, _)| *p == t)
            .copied()
            .ok_or_else(|| err("failure.not_processing", 409))?;
        let key = (id.to_string(), t.to_string());
        let earlier = self.attempts.get(&key).copied();
        let count = earlier.map_or(0, |a| a.count) + 1;
        let is_final = report["final"].as_bool().unwrap_or(false);
        let failed = is_final || count >= retries;
        let wait = (60_i64 << (count - 1).min(6)).min(3600);
        self.attempts.insert(
            key.clone(),
            Attempts {
                count,
                retry_at: self.clock + wait * 1000,
            },
        );
        if failed {
            // the lock of whoever reports does not stop the kernel's own order
            let held = std::mem::take(&mut self.locks);
            let r = self.apply(
                KERNEL,
                &json!([{ "op": "attach", "id": id, "type": failure_type(t), "values": {
                    "message": report["message"], "tool": report["tool"], "toolVersion": report["toolVersion"],
                    "failedAt": crate::time::iso(self.clock), "attempts": count, "final": is_final,
                    "processingType": t, "context": context,
                } }]),
            );
            self.locks = held;
            if let Err(e) = r {
                // nothing is counted without the failure type (a transaction holds the object)
                match earlier {
                    Some(a) => self.attempts.insert(key, a),
                    None => self.attempts.remove(&key),
                };
                return Err(e);
            }
            self.commit();
        }
        Ok(json!({
            "attempts": count, "retries": retries, "failed": failed, "counted": true,
            "failureType": failure_type(t), "retryAfter": if failed { Value::Null } else { json!(wait) },
        }))
    }

    /// Takes the expired locks away; one taken by filter for a processing type counts an attempt.
    fn settle_locks(&mut self) {
        let over: Vec<String> = self
            .locks
            .iter()
            .filter(|(_, l)| l.expires <= self.clock)
            .map(|(id, _)| id.clone())
            .collect();
        for lock in over {
            let mut l = self.locks.remove(&lock).unwrap();
            let Some(t) = l.work.clone() else { continue };
            // an attempt that cannot be counted now, because a transaction holds the object, is
            // counted at a later look
            l.objects.retain(|id| {
                if !self.is(id, &t) || self.is(id, &failure_type(&t)) {
                    return false;
                }
                match self.count_attempt(id, &t, &json!({ "message": LOCK_EXPIRED })) {
                    Ok(_) => false,
                    Err(e) if crate::error_id(&e) == "lock.held" => true,
                    Err(e) => panic!("counting an expired lock: {e}"),
                }
            });
            if !l.objects.is_empty() {
                self.locks.insert(lock, l);
            }
        }
    }

    /// The limit of granting when `account` creates or ends an assignment of `profile` at `room`:
    /// it holds every right of the profile there itself (`grant.beyond_own`). Only the carrier
    /// writes assignments in the simulation's orders.
    fn check_grant(&self, account: &str, profile: &str, room: &str) -> Result<(), String> {
        if !PROFILES.contains(&profile) {
            return Err(error(
                "profile.unknown",
                400,
                "unknown profile",
                "",
                json!({ "profile": profile }),
            ));
        }
        for (arts, types) in profile_rights(profile) {
            for art in arts {
                for t in types {
                    let held = if account == self.carrier {
                        self.carrier_may(art, t, room)
                    } else {
                        self.right(account, art, t, &[room.to_string()])
                    };
                    if !held {
                        return Err(error(
                            "grant.beyond_own",
                            404,
                            "the profile holds a right the actor does not hold there",
                            "only rights one holds oneself can be handed on",
                            json!({ "profile": profile, "art": art, "type": t, "room": room }),
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    /// Deleting a room as the kernel does: refused while child rooms or other objects lie in it
    /// (`room.not_empty`); the assignments there do not count, they end with it, each with the checks
    /// of ending it by hand. Answers the assignments that end.
    fn room_ends(&self, account: &str, room: &str) -> Result<Vec<String>, String> {
        let there = |assignment: bool| -> Vec<String> {
            self.objs
                .iter()
                .filter(|(_, o)| o.rooms.iter().any(|r| r == room))
                .filter(|(id, _)| self.is(id, "base:Assignment") == assignment)
                .map(|(id, _)| id.clone())
                .collect()
        };
        let objects = there(false);
        if !objects.is_empty() {
            return Err(error(
                "room.not_empty",
                409,
                "the room still holds objects that lie only there, or rooms",
                "",
                json!({ "room": room, "objects": objects }),
            ));
        }
        let ends = there(true);
        for a in &ends {
            let profile = self.attr(a, "profile");
            self.check_grant(account, profile.as_str().unwrap_or_default(), room)?;
        }
        Ok(ends)
    }

    /// The end state of an order: no reference into what it deleted is left
    /// (`object.referenced`, with [`World::protect`]), and every required reference holds
    /// (`integrity.violated`).
    ///
    /// `reader` is whoever gets the answer: the caller of the operation or the order, `None` for a
    /// tenant administrator, who reads everything.
    pub fn end_state(&self, reader: Option<&str>) -> Result<(), String> {
        self.check_referenced(reader)?;
        for (id, e) in &self.refused_at_end {
            if !self.objs.contains_key(id) {
                return Err(e.clone());
            }
        }
        let mut violations = Vec::new();
        for (id, o) in &self.objs {
            for (t, end) in REQUIRED {
                if o.types[0] == *t && self.targets(id, end).is_empty() {
                    violations.push(json!({ "error_id": "cardinality.violated", "object": id, "end": end, "reference": format!("{t}.{end}"), "count": 0, "min": 1 }));
                }
            }
        }
        if violations.is_empty() {
            Ok(())
        } else {
            Err(error(
                "integrity.violated",
                409,
                "the end state violates integrity rules",
                "",
                json!({ "violations": violations }),
            ))
        }
    }

    /// The module's `before` hook for one order operation of an account other than the carrier,
    /// with the parameters the kernel gives it: `{phase, on, type, id, op}`, for links also
    /// `end`, `other` and `reference`. It runs `guard` of the module on read-only handles.
    fn hook(&self, account: &str, op: &Value, t: &str) -> Result<(), String> {
        let s = |k: &str| op.get(k).and_then(Value::as_str).unwrap_or_default();
        let params = match s("op") {
            "create" => {
                json!({ "phase": "before", "on": "create", "type": t, "id": null, "op": op })
            }
            "attach" => {
                json!({ "phase": "before", "on": "create", "type": t, "id": self.resolve(s("id")), "op": op })
            }
            "detach" => {
                json!({ "phase": "before", "on": "delete", "type": t, "id": self.resolve(s("id")), "op": op })
            }
            "link" => {
                let reference = s("reference");
                let end = forward(reference);
                let (from, to) = (self.resolve(s("from")), self.resolve(s("to")));
                json!({ "phase": "before", "on": "link", "type": t, "id": from, "end": end, "other": to, "reference": reference, "op": op })
            }
            "unlink" => {
                let id = self.resolve(s("id"));
                let end = s("end");
                let other = op
                    .get("target")
                    .and_then(Value::as_str)
                    .map(String::from)
                    .or_else(|| self.targets(&id, end).first().cloned());
                json!({ "phase": "before", "on": "unlink", "type": t, "id": id, "end": end, "other": other, "op": op })
            }
            kind => {
                let id = self.resolve(s("id"));
                json!({ "phase": "before", "on": kind, "type": t, "id": id, "op": op })
            }
        };
        self.run_hook(account, &params)
    }

    /// `clone` of kernel 0.13.0-beta.1 (an object of a type marked `@notClonable` nobody clones), as far as the module's objects need it: the object and the
    /// subtasks below it, each with the types the caller reads, their values, texts and own links.
    /// Work still to do (the job parts, a failure, a deadline) is left out. The hooks on `create` of every type
    /// taken over run for all of them first, then the right `create` is asked, then it is written.
    fn clone_object(&mut self, account: &str, id: &str, room: &str) -> Result<String, String> {
        if !self.is(room, "base:Room") {
            return Err(err("room.unknown", 404));
        }
        let mut all = vec![id.to_string()];
        let mut at = 0;
        while at < all.len() {
            for l in &self.links {
                let part = l.reference == "tasks:Task.parent" && l.to == all[at];
                if part && !all.contains(&l.from) && self.reads(account, &l.from) {
                    all.push(l.from.clone());
                }
            }
            at += 1;
        }
        let mut copies: Vec<(String, Obj)> = Vec::new();
        let never = |o: &Obj| {
            let ours = |t: &String| NOT_CLONABLE.contains(&t.as_str()) && !self.clonable;
            o.types.iter().any(ours)
        };
        for source in &all {
            let mut o = self.objs[source].clone();
            // a part that is never cloned is left out of the clone of its whole
            if source != id && never(&o) {
                continue;
            }
            if never(&o) || o.types.iter().any(|t| t.starts_with("base:")) {
                return Err(err("object.no_clone", 409));
            }
            o.types.retain(|t| {
                let work = SESSION_PARTS.iter().any(|(p, _)| p == t);
                let off = t
                    .split(':')
                    .next()
                    .is_some_and(|m| self.inactive.contains(m));
                let reads = account == self.carrier || self.right(account, "read", t, &o.rooms);
                reads && !off && !work && failure_of(t).is_none() && t != DEADLINE
            });
            o.parts.retain(|t, _| o.types.contains(t));
            o.rooms = vec![room.to_string()];
            copies.push((source.clone(), o));
        }
        if account != self.carrier {
            for (source, o) in &copies {
                let types: Map<String, Value> = o
                    .types
                    .iter()
                    .map(|t| (t.clone(), json!(o.of(t))))
                    .collect();
                for t in o.types.iter().filter(|t| t.starts_with("flotte:")) {
                    self.run_hook(account, &json!({
                        "phase": "before", "on": "create", "type": t, "id": null, "clonedFrom": source,
                        "op": { "op": "create", "types": types, "room": room, "clonedFrom": source },
                    }))?;
                }
            }
            for t in copies.iter().flat_map(|(_, o)| &o.types) {
                if !self.right(account, "create", t, &[room.to_string()]) {
                    return Err(self.denied_at(account, room));
                }
            }
        }
        let mut made = BTreeMap::new();
        for (source, o) in copies {
            let clone = self.id();
            self.touched.insert(clone.clone());
            self.before
                .insert(clone.clone(), (Vec::new(), o.rooms.clone()));
            self.objs.insert(clone.clone(), Obj { version: 1, ..o });
            made.insert(source, clone);
        }
        for l in self.links.clone() {
            let Some(from) = made.get(&l.from) else {
                continue;
            };
            if self.objs[from].carries(ref_type(&l.reference)) {
                let to = made.get(&l.to).unwrap_or(&l.to);
                self.link_by(&l.reference, from, to, account);
            }
        }
        Ok(made[id].clone())
    }

    fn run_hook(&self, account: &str, params: &Value) -> Result<(), String> {
        let caller = View {
            w: self,
            me: account.to_string(),
        };
        let sys = View {
            w: self,
            me: self.carrier.clone(),
        };
        crate::ops::guard(&caller, &sys, params).map(|_| ())
    }

    /// An assignment (`from`) of the module's profile to `target`, an agent account another module
    /// made, in an order of `account`, after the kernel's rule for assigning a module profile to
    /// such an account: only the module's carrier, of a profile that passes on no rights, in the
    /// module's own rooms, in an operation the account's sponsor started with a request of their
    /// own (a token not made in a browser session).
    /// Otherwise `grant.agent_reserved` (404) with the failed condition as `reason`.
    fn check_foreign_grant(
        &mut self,
        account: &str,
        from: &str,
        target: &str,
    ) -> Result<(), String> {
        let refused = |reason: &str| {
            error(
                "grant.agent_reserved",
                404,
                "an agent account of a module never holds this assignment or membership",
                "",
                json!({ "holder": target, "reason": reason }),
            )
        };
        if let Some(r) = self.refuse_grant.take() {
            return Err(refused(&r));
        }
        let profile = self
            .attr(from, "profile")
            .as_str()
            .unwrap_or_default()
            .to_string();
        if account != self.carrier || !profile.starts_with("flotte:") {
            return Err(refused("notSponsor"));
        }
        if profile_rights(&profile)
            .iter()
            .any(|(arts, _)| arts.contains(&"grant"))
        {
            return Err(refused("profileGrants"));
        }
        let room = self.objs[from].rooms.first().cloned().unwrap_or_default();
        if !self.in_module_tree(&room) {
            return Err(refused("foreignRoom"));
        }
        let sponsor = self.attr(target, "sponsor");
        let asked = match &self.request {
            Some((who, browser)) => {
                !browser
                    && sponsor.as_str() == Some(who.as_str())
                    && self.is(who, "base:PersonAccount")
                    && !self.deactivated(who)
            }
            None => false,
        };
        if !asked {
            return Err(refused("notSponsorRequest"));
        }
        Ok(())
    }

    /// The person who asks, as the agent account functions need it.
    fn asker(&self) -> Result<String, String> {
        match &self.request {
            Some((who, browser))
                if self.is(who, "base:PersonAccount") && !self.deactivated(who) =>
            {
                if *browser {
                    Err(err("agent.token_required", 403))
                } else {
                    Ok(who.clone())
                }
            }
            _ => Err(err("agent.not_requested", 409)),
        }
    }

    fn audit_line(&mut self, action: &str, account: &str) {
        let line =
            json!({ "at": crate::time::iso(self.clock), "action": action, "target": account });
        self.audit.push(line);
    }

    /// Whether a room lies in the module's tree (`flotte` or below).
    fn in_module_tree(&self, room: &str) -> bool {
        self.up(room).contains(&self.flotte)
    }

    /// `{"op": "delete"}` of an agent account in an order of `account`. The module's carrier holds
    /// `delete` on `base:AgentAccount` only in the room `flotte` and below (its profile `system`),
    /// and may end assignments only there: an account outside that tree, or one that holds an
    /// assignment outside it, is refused (`rights.denied`), and the order aborts. Others delete
    /// accounts only as a tenant administrator ([`Kernel::delete_as_admin`]).
    /// Every operation on an existing object first needs read on it, a link at both ends:
    /// `object.not_found` as for an unknown id, before the hooks, the rights and the state of the
    /// object. Not at the account an assignment is for, nor at the caller's own account; what the
    /// order made counts as read. For the room of a create see [`World::denied_at`].
    fn check_visible(&self, account: &str, op: &Value, ids: [&str; 3]) -> Result<(), String> {
        let [id, from, to] = ids;
        let named = match op["op"].as_str().unwrap_or_default() {
            "create" => Vec::new(),
            "link" if op["reference"] == "base:Assignment.holder" || to == account => vec![from],
            "link" => vec![from, to],
            _ => vec![id],
        };
        let sees = |x: &str| self.reads(account, x) || self.local.values().any(|l| l == x);
        match named.into_iter().find(|x| !sees(x)) {
            Some(_) if self.unread_denied => Err(err("rights.denied", 404)),
            Some(x) => Err(error(
                "object.not_found",
                404,
                "object not found",
                "",
                json!({ "id": x }),
            )),
            None => Ok(()),
        }
    }

    /// A create refused for want of rights: `room.unknown` to a caller who cannot read the room, as
    /// for a room that does not exist.
    fn denied_at(&self, account: &str, room: &str) -> String {
        if self.right(account, "read", "base:Room", &[room.to_string()]) {
            return err("rights.denied", 404);
        }
        error(
            "room.unknown",
            404,
            "the room does not exist (any more)",
            "choose a room that exists; GET /v1/rooms lists them",
            json!({ "room": room }),
        )
    }

    fn delete_account_checked(&mut self, account: &str, id: &str) -> Result<(), String> {
        if let Some(e) = self.refused_before.get(id) {
            return Err(e.clone());
        }
        if account != self.carrier {
            return Err(err("rights.denied", 404));
        }
        let rooms = self.objs[id].rooms.clone();
        if !rooms.iter().any(|r| self.in_module_tree(r)) {
            return Err(err("rights.denied", 404));
        }
        if self
            .assignments(id)
            .iter()
            .any(|(_, _, room)| !self.in_module_tree(room))
        {
            return Err(err("rights.denied", 404));
        }
        for (a, _, _) in self.assignments(id) {
            self.check_delete_lock(&a)?;
        }
        let parts = self.parts_of(id);
        self.delete_account(id);
        for x in &parts {
            self.touch(x);
            self.drop_object(x);
        }
        Ok(())
    }

    /// With [`World::protect`]: `object.referenced` while an object that is still there points to
    /// one the order deleted. What the order deletes together does not hold itself, nor does a
    /// reference the order ended, before or after the deletion. An account's assignments go with it,
    /// and its sponsor is no reference here.
    ///
    /// `params` as the kernel has them: `blockers` names at most 100 references by the object that holds
    /// each, the type and the end that declare it and the object it points to, only those whose object
    /// `reader` reads; `total` counts these, and `more_hidden` says whether there are others. `target` is
    /// null where `reader` could not read that object before it was deleted, also when the module's
    /// carrier deleted it. Not modelled: frozen objects (they hold nothing), `transaction`,
    /// `hidden_settings` and `total_capped`.
    fn check_referenced(&self, reader: Option<&str>) -> Result<(), String> {
        match self.referenced(reader).filter(|_| self.protect) {
            None => Ok(()),
            Some(params) => Err(error(
                "object.referenced",
                409,
                "live references point at what the order deletes",
                "remove the references first",
                params,
            )),
        }
    }

    /// The `params` of that refusal, if there is anything to refuse for.
    fn referenced(&self, reader: Option<&str>) -> Option<Value> {
        let by: Vec<&Link> = self
            .dangling
            .iter()
            .filter(|l| self.objs.contains_key(&l.from))
            .collect();
        if by.is_empty() {
            return None;
        }
        // everything as it was, to ask who could read what is gone
        let mut before = self.clone();
        for (id, o) in &self.gone {
            before.objs.entry(id.clone()).or_insert_with(|| o.clone());
        }
        let mut named: Vec<Value> = by
            .iter()
            .filter(|l| reader.is_none_or(|r| self.reads(r, &l.from)))
            .map(|l| {
                let target = reader
                    .is_none_or(|r| before.reads(r, &l.to))
                    .then_some(&l.to);
                json!({ "object": l.from, "type": ref_type(&l.reference),
                    "field": forward(&l.reference), "target": target })
            })
            .collect();
        let total = named.len();
        named.truncate(100);
        Some(json!({ "blockers": named, "total": total, "more_hidden": total < by.len() }))
    }

    /// The parts of an object and their parts: the subtasks of the task it carries.
    fn parts_of(&self, id: &str) -> Vec<String> {
        let mut all = vec![id.to_string()];
        let mut at = 0;
        while at < all.len() {
            for l in &self.links {
                if l.reference == "tasks:Task.parent" && l.to == all[at] && !all.contains(&l.from) {
                    all.push(l.from.clone());
                }
            }
            at += 1;
        }
        all.split_off(1)
    }

    /// Deletes an account with its assignments, as the kernel does: the references to it end,
    /// no hook of the module runs for them, and the objects at their other ends get a new version.
    /// A deleted account is no account of the module any more; its tokens are no longer valid.
    pub fn delete_account(&mut self, id: &str) {
        for (asg, _, _) in self.assignments(id) {
            self.drop_object(&asg);
        }
        let others: Vec<String> = self
            .links
            .iter()
            .filter_map(|l| {
                if l.to == id {
                    Some(l.from.clone())
                } else if l.from == id {
                    Some(l.to.clone())
                } else {
                    None
                }
            })
            .collect();
        for o in others {
            self.touch(&o);
        }
        self.drop_object(id);
    }

    /// `blockers` of kernel 0.13.0-beta.1 for `me`: what would refuse the deletion of these objects, tried
    /// on a copy. The trial runs no hook and asks no right to delete. Written after the kernel's source,
    /// not measured. Not modelled: frozen objects, `transaction`, `hidden_settings`, `total_capped`.
    fn blockers(&self, me: &str, ids: &[String]) -> Result<Value, String> {
        if let Some(e) = &self.refuse_blockers {
            return Err(err(e, 409));
        }
        if !ids.iter().all(|id| self.reads(me, id)) {
            return Err(err("object.not_found", 404));
        }
        let mut w = self.clone();
        w.dangling.clear();
        for id in ids {
            let mut all = vec![id.clone()];
            if w.is(id, "base:Room") {
                let here = |o: &Obj| o.rooms.contains(id);
                let rights: Vec<String> = w
                    .objs
                    .iter()
                    .filter(|(_, o)| here(o))
                    .map(|(x, _)| x.clone())
                    .collect();
                if rights.iter().any(|x| !w.is(x, "base:Assignment")) {
                    // without the counts
                    return Err(err("room.not_empty", 409));
                }
                all.extend(rights);
            }
            all.extend(w.assignments(id).into_iter().map(|(a, _, _)| a));
            all.extend(w.parts_of(id));
            for x in &all {
                w.check_delete_lock(x)?;
                w.drop_object(x);
            }
        }
        Ok(w.referenced(Some(me))
            .unwrap_or_else(|| json!({ "blockers": [], "total": 0, "more_hidden": false })))
    }

    /// Takes an object away with every reference at it, and keeps those that pointed to it for the
    /// check at the end of the order.
    fn drop_object(&mut self, id: &str) {
        if let Some(o) = self.objs.remove(id) {
            self.gone.insert(id.to_string(), o);
        }
        let (ended, stay) = std::mem::take(&mut self.links)
            .into_iter()
            .partition(|l| l.from == id || l.to == id);
        self.links = stay;
        let ended: Vec<Link> = ended;
        self.dangling
            .extend(ended.into_iter().filter(|l| l.to == id));
    }

    fn create_agent_account(&mut self, me: &str, name: &str, room: &str) -> Result<String, String> {
        if me != self.carrier {
            return Err(err("module.not_carrier", 400));
        }
        let person = self.asker()?;
        if name.is_empty() || name.chars().count() > 100 || name.chars().any(char::is_control) {
            return Err(err("agent.bad_name", 400));
        }
        if !self.is(room, "base:Room") || !self.up(room).contains(&self.flotte) {
            return Err(err("agent.bad_room", 400));
        }
        let mine = self
            .objs
            .iter()
            .filter(|(id, o)| {
                self.module_agent(id) && o.attrs.get("sponsor") == Some(&json!(person))
            })
            .count();
        if mine >= MODULE_AGENTS {
            return Err(err("agent.module_limit", 409));
        }
        let login = format!("agent:{}", &self.secret("")[..12]);
        let id = self.add(
            "base:AgentAccount",
            json!({ "login": login, "purpose": name, "origin": crate::ORIGIN, "sponsor": person, "deactivated": false }),
            &[room],
        );
        self.audit_line("agent.create", &id);
        Ok(id)
    }

    fn issue_code(&mut self, me: &str, account: &str, ttl: u32) -> Result<Value, String> {
        if me != self.carrier {
            return Err(err("module.not_carrier", 400));
        }
        if !self.secret_op {
            return Err(err("module.secret_result_needed", 400));
        }
        if !self.module_agent(account) {
            return Err(err("agent.not_found", 404));
        }
        let person = self.asker()?;
        if self.attr(account, "sponsor") != json!(person) {
            return Err(err("agent.not_sponsor", 404));
        }
        if self.deactivated(account) {
            return Err(err("agent.inactive", 409));
        }
        if !(1..=60).contains(&ttl) {
            return Err(err("invitation.ttl", 400));
        }
        for c in self.codes.values_mut().filter(|c| c.account == account) {
            c.ended = true;
        }
        let secret = self.secret("inv_");
        let expires = self.clock + i64::from(ttl) * 60_000;
        self.codes.insert(
            hash(&secret),
            Code {
                account: account.into(),
                expires,
                used: false,
                ended: false,
            },
        );
        let invitation = self.id();
        self.audit_line("agent.code", account);
        Ok(
            json!({ "invitation": invitation, "secret": secret, "expires": crate::time::iso(expires) }),
        )
    }

    /// `POST /v1/invitations/redeem {"secret"}`: once, a token of 90 days.
    pub fn redeem(&mut self, secret: &str) -> Result<Value, String> {
        let now = self.clock;
        let Some(code) = self.codes.get(&hash(secret)).cloned() else {
            return Err(err("invitation.unknown", 401));
        };
        if code.used {
            let n = self
                .attr(&code.account, "attemptsAfterUse")
                .as_i64()
                .unwrap_or(0);
            if let Some(o) = self.objs.get_mut(&code.account) {
                o.attrs.insert("attemptsAfterUse".into(), json!(n + 1));
            }
            return Err(err("invitation.used", 401));
        }
        if code.ended {
            return Err(err("invitation.revoked", 401));
        }
        if code.expires <= now {
            return Err(err("invitation.expired", 401));
        }
        if self.deactivated(&code.account) {
            return Err(err("invitation.inactive", 401));
        }
        if let Some(c) = self.codes.get_mut(&hash(secret)) {
            c.used = true;
        }
        let token = self.secret("i3cm_");
        let expires = now + TOKEN_DAYS * 86_400_000;
        self.tokens.insert(
            hash(&token),
            Token {
                account: code.account.clone(),
                expires,
                revoked: false,
            },
        );
        if let Some(o) = self.objs.get_mut(&code.account) {
            o.attrs
                .insert("redeemedAt".into(), json!(crate::time::iso(now)));
        }
        Ok(json!({ "account": code.account, "token": token, "expires": crate::time::iso(expires) }))
    }

    /// `deactivate-account`: an agent account of the module, by its carrier; for one that is off
    /// already nothing changes, whoever switched it off. Its tokens stop working while it is off,
    /// but they do not end.
    fn deactivate_account(&mut self, me: &str, account: &str) -> Result<(), String> {
        if me != self.carrier {
            return Err(err("module.not_carrier", 400));
        }
        if self.fail_deactivate {
            return Err(err("kernel.unavailable", 503));
        }
        if !self.module_agent(account) {
            return Err(err("agent.not_found", 404));
        }
        if self.deactivated(account) {
            return Ok(());
        }
        self.touch(account);
        if let Some(o) = self.objs.get_mut(account) {
            o.attrs.insert("deactivated".into(), json!(true));
            o.attrs.insert("deactivatedBy".into(), json!("module"));
        }
        self.audit_line("agent.deactivate", account);
        Ok(())
    }

    fn revoke_tokens(&mut self, me: &str, account: &str) -> Result<u32, String> {
        if me != self.carrier {
            return Err(err("module.not_carrier", 400));
        }
        if self.delegated {
            return Err(delegated_refusal("token"));
        }
        if self.fail_revoke {
            return Err(err("kernel.unavailable", 503));
        }
        if !self.module_agent(account) {
            return Err(err("agent.not_found", 404));
        }
        let now = self.clock;
        let mut n = 0;
        for t in self.tokens.values_mut().filter(|t| t.account == account) {
            if !t.revoked && t.expires > now {
                n += 1;
            }
            t.revoked = true;
        }
        for c in self.codes.values_mut().filter(|c| c.account == account) {
            c.ended = true;
        }
        self.audit_line("agent.revoke_tokens", account);
        Ok(n)
    }

    fn account_info(&self, me: &str, account: &str) -> Result<Value, String> {
        self.slow(self.info_delay);
        if !self.module_agent(account)
            || (me != self.carrier && self.attr(account, "sponsor") != json!(me))
        {
            return Err(err("agent.not_found", 404));
        }
        let now = self.now();
        let valid: Vec<&Token> = self
            .tokens
            .values()
            .filter(|t| t.account == account && !t.revoked && t.expires > now)
            .collect();
        Ok(json!({
            "account": account, "active": !self.deactivated(account),
            "sponsor": self.attr(account, "sponsor"), "redeemedAt": self.attr(account, "redeemedAt"),
            "attemptsAfterUse": self.attr(account, "attemptsAfterUse").as_i64().unwrap_or(0),
            "tokens": valid.len(),
            "tokenExpires": valid.iter().map(|t| t.expires).max().map(crate::time::iso),
            "lastUsed": Value::Null,
        }))
    }
}

impl World {
    /// `generator {"action": "list"}` of module code: the module's schedules, run as its carrier.
    pub fn generator(&self, req: &Value) -> Result<Value, String> {
        if req.get("action").and_then(Value::as_str) != Some("list") {
            return Err(err("generator.bad_request", 400));
        }
        Ok(json!(
            self.generators
                .values()
                .map(|g| json!({
                    "id": g.id, "name": format!("schedule:{}", g.op), "identity": self.carrier,
                    "rrule": g.rrule, "target": g.op, "state": g.state, "failures": g.failures,
                }))
                .collect::<Vec<_>>()
        ))
    }
}

/// A read-only handle on a borrowed world: what a `before` hook gets.
pub struct View<'a> {
    pub w: &'a World,
    pub me: String,
}

impl Host for View<'_> {
    fn me(&self) -> String {
        self.me.clone()
    }
    fn get(&self, id: &str) -> Result<Value, String> {
        self.w.slow(self.w.read_delay);
        if let Some(e) = self.w.unreadable.get(id) {
            return Err(err(e, 409));
        }
        self.w
            .view(&self.me, id)
            .ok_or_else(|| err("object.not_found", 404))
    }
    fn query(&self, t: &str, filter: &Value) -> Result<Value, String> {
        self.w.slow(self.w.read_delay);
        // tests: every query of a type fails, or only the list of all its objects
        let all = filter["where"].is_null().then(|| format!("all of {t}"));
        let all = all.and_then(|all| self.w.unreadable.get(&all));
        if let Some(e) = self.w.unreadable.get(t).or(all) {
            return Err(err(e, 409));
        }
        query(self.w, &self.me, t, filter)
    }
    fn ends(&self, id: &str, end: &str, offset: u32, limit: u32) -> Result<Vec<String>, String> {
        let w = self.w;
        w.slow(w.read_delay);
        if !w.reads(&self.me, id) {
            return Err(err("object.not_found", 404));
        }
        Ok(w.read_targets(id, end)
            .into_iter()
            .skip(offset as usize)
            .take(limit as usize)
            .filter(|x| w.reads(&self.me, x))
            .collect())
    }
    fn order(&self, _ops: &Value) -> Result<Value, String> {
        Err(err("module.read_only", 400))
    }
    fn text(&self, id: &str, text_type: &str) -> Result<String, String> {
        if !self.w.reads(&self.me, id) {
            return Err(err("object.not_found", 404));
        }
        self.w.objs[id]
            .texts
            .get(text_type)
            .cloned()
            .ok_or_else(|| err("text.not_found", 404))
    }
    fn may(&self, id: &str, art: &str) -> Result<bool, String> {
        Ok(self.w.may(&self.me, id, art))
    }
    fn rooms(&self) -> Result<Value, String> {
        Ok(json!({ "flotte": self.w.flotte }))
    }
    fn now_ms(&self) -> Result<i64, String> {
        Ok(self.w.now())
    }
    fn create_agent_account(&self, _name: &str, _room: &str) -> Result<String, String> {
        Err(err("module.read_only", 400))
    }
    fn issue_redeem_code(&self, _account: &str, _ttl: u32) -> Result<Value, String> {
        Err(err("module.read_only", 400))
    }
    fn revoke_tokens(&self, _account: &str) -> Result<u32, String> {
        Err(err("module.read_only", 400))
    }
    fn deactivate_account(&self, _account: &str) -> Result<(), String> {
        Err(err("module.read_only", 400))
    }
    fn account_info(&self, account: &str) -> Result<Value, String> {
        self.w.account_info(&self.me, account)
    }
    fn blockers(&self, ids: &[String]) -> Result<Value, String> {
        self.w.slow(self.w.read_delay);
        self.w.blockers(&self.me, ids)
    }
    fn generator(&self, req: &Value) -> Result<Value, String> {
        self.w.generator(req)
    }
    fn begin_transaction(&self, _req: &Value) -> Result<Value, String> {
        Err(err("module.read_only", 400))
    }
    fn order_in(&self, _tx: &str, _ops: &Value) -> Result<Value, String> {
        Err(err("module.read_only", 400))
    }
    fn end_transaction(&self, _tx: &str, _req: &Value) -> Result<Value, String> {
        Err(err("module.read_only", 400))
    }
    fn rollback_transaction(&self, _tx: &str) -> Result<Value, String> {
        Err(err("module.read_only", 400))
    }
    fn transaction_lock(&self, _tx: &str, _req: &Value) -> Result<Value, String> {
        Err(err("module.read_only", 400))
    }
    fn transactions(&self, req: &Value) -> Result<Value, String> {
        self.w.tx_list(&Owner::module(&self.me), req)
    }
}

/// `query` of a handle, on the world as `me` reads it: objects of type `t` or carrying it as a part
/// the caller reads.
fn query(w: &World, me: &str, t: &str, filter: &Value) -> Result<Value, String> {
    let sub =
        |o: &Obj| o.carries(t) || (t == "base:AgentAccount" && o.types[0] == "base:DroneAccount");
    let readable = |id: &str| w.reads(me, id) && w.reads_part(me, id, t);
    if let Some(eq) = filter.get("equals").and_then(Value::as_object) {
        let items: Vec<Value> = w
            .objs
            .iter()
            .filter(|(id, o)| sub(o) && readable(id))
            .filter(|(_, o)| eq.iter().all(|(k, v)| o.of(t).and_then(|m| m.get(k)) == Some(v)))
            .map(|(id, o)| w.view(me, id).unwrap_or_else(|| json!({ "id": id, "parts": [{ "type": o.types[0], "attributes": o.attrs }] })))
            .collect();
        return Ok(json!(items));
    }
    let wh = filter.get("where").and_then(Value::as_str).unwrap_or("");
    let wh = FILTERS
        .iter()
        .find(|(n, _, _)| wh == format!("@{n}"))
        .map(|(_, _, w)| *w)
        .unwrap_or(wh);
    // a tasks module without `role` does not know the name
    if t == "tasks:Task" && !w.tasks_role && wh.contains("role") {
        return Err(error(
            "path.unknown",
            400,
            "the filter names an attribute the type does not have",
            "",
            json!({ "name": "role" }),
        ));
    }
    if t == "flotte:Session" {
        check_filter(t, wh, SESSION_PARTS)?;
    }
    let after = filter
        .get("after")
        .and_then(Value::as_str)
        .map(String::from);
    let limit = filter
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(100)
        .clamp(1, 500) as usize;
    let all: Vec<String> = w
        .objs
        .iter()
        .filter(|(id, o)| sub(o) && readable(id))
        .filter(|(id, _)| after.as_ref().is_none_or(|a| id.as_str() > a.as_str()))
        .filter(|(_, o)| matches(o, t, wh))
        .map(|(id, _)| id.clone())
        .collect();
    let page: Vec<Value> = all
        .iter()
        .take(limit)
        .filter_map(|id| w.view(me, id))
        .collect();
    let next = (all.len() > limit).then(|| all[limit - 1].clone());
    Ok(json!({ "items": page, "next": next }))
}

/// A handle on the world as one account.
pub struct Handle<'a> {
    pub w: &'a RefCell<World>,
    pub me: String,
    /// a data source: every write is refused
    pub read_only: bool,
}

impl Handle<'_> {
    fn read<R>(&self, f: impl FnOnce(&View) -> R) -> R {
        let w = self.w.borrow();
        f(&View {
            w: &w,
            me: self.me.clone(),
        })
    }

    /// A write in the open order: a failure aborts the whole order, and nothing is written after
    /// one. A handle that only reads refuses it, which is such a failure too.
    fn write<R>(&self, f: impl FnOnce(&mut World) -> Result<R, String>) -> Result<R, String> {
        if let Some(e) = &self.w.borrow().failed {
            return Err(e.clone());
        }
        let r = self.writable().and_then(|()| f(&mut self.w.borrow_mut()));
        if let Err(e) = &r {
            self.w.borrow_mut().failed = Some(e.clone());
        }
        r
    }

    fn writable(&self) -> Result<(), String> {
        if self.read_only {
            Err(err("module.read_only", 400))
        } else {
            Ok(())
        }
    }

    /// Runs the operation of [`World::between`], if one waits, in a kernel of its own.
    fn others_first(&self) {
        if self.read_only || self.w.borrow().failed.is_some() {
            return;
        }
        let Some(Between(f)) = self.w.borrow_mut().between.take() else {
            return;
        };
        let mine = self.w.borrow().clone();
        assert!(mine.touched.is_empty(), "the operation has written already");
        let k = Kernel {
            w: RefCell::new(World {
                base: None,
                request: None,
                delegated: false,
                secret_op: false,
                lag: Cell::new(0),
                ..mine.clone()
            }),
        };
        f(&k);
        let now = k.w.into_inner();
        *self.w.borrow_mut() = World {
            base: Some(Box::new(now.clone())),
            request: mine.request,
            delegated: mine.delegated,
            secret_op: mine.secret_op,
            lag: mine.lag,
            ..now
        };
    }

    /// The id of a transaction this handle may use for writing.
    fn tx(&self, id: &str) -> Result<(), String> {
        self.writable()?;
        tx::parse_id(id)
    }
}

impl Host for Handle<'_> {
    fn me(&self) -> String {
        self.me.clone()
    }
    fn get(&self, id: &str) -> Result<Value, String> {
        self.read(|v| v.get(id))
    }
    fn query(&self, t: &str, filter: &Value) -> Result<Value, String> {
        self.read(|v| v.query(t, filter))
    }
    fn ends(&self, id: &str, end: &str, offset: u32, limit: u32) -> Result<Vec<String>, String> {
        self.read(|v| v.ends(id, end, offset, limit))
    }
    fn order(&self, ops: &Value) -> Result<Value, String> {
        self.others_first();
        self.write(|w| {
            if let Some(id) = w.race.take()
                && let Some(o) = w.objs.get_mut(&id)
            {
                o.version += 1;
            }
            if let Some(theirs) = w.other_call.take() {
                let carrier = w.carrier.clone();
                w.apply(&carrier, &theirs).expect("the other call's order");
            }
            w.apply(&self.me, ops)
        })
    }
    fn text(&self, id: &str, text_type: &str) -> Result<String, String> {
        self.read(|v| v.text(id, text_type))
    }
    fn may(&self, id: &str, art: &str) -> Result<bool, String> {
        self.read(|v| v.may(id, art))
    }
    fn rooms(&self) -> Result<Value, String> {
        self.read(|v| v.rooms())
    }
    fn now_ms(&self) -> Result<i64, String> {
        self.read(|v| v.now_ms())
    }
    fn create_agent_account(&self, name: &str, room: &str) -> Result<String, String> {
        self.others_first();
        self.write(|w| w.create_agent_account(&self.me, name, room))
    }
    fn issue_redeem_code(&self, account: &str, ttl: u32) -> Result<Value, String> {
        self.write(|w| w.issue_code(&self.me, account, ttl))
    }
    fn revoke_tokens(&self, account: &str) -> Result<u32, String> {
        self.write(|w| w.revoke_tokens(&self.me, account))
    }
    fn deactivate_account(&self, account: &str) -> Result<(), String> {
        self.write(|w| w.deactivate_account(&self.me, account))
    }
    fn account_info(&self, account: &str) -> Result<Value, String> {
        self.read(|v| v.account_info(account))
    }
    fn blockers(&self, ids: &[String]) -> Result<Value, String> {
        self.read(|v| v.blockers(ids))
    }
    fn generator(&self, req: &Value) -> Result<Value, String> {
        self.read(|v| v.generator(req))
    }
    fn begin_transaction(&self, req: &Value) -> Result<Value, String> {
        self.writable()?;
        self.w.borrow_mut().tx_begin(&Owner::module(&self.me), req)
    }
    fn order_in(&self, tx: &str, ops: &Value) -> Result<Value, String> {
        self.writable()?;
        self.w.borrow_mut().race_outside();
        self.w.borrow_mut().tx_order(
            &Owner::module(&self.me),
            &crate::order_in(tx, ops),
            &|_, _| Ok(()),
        )
    }
    fn end_transaction(&self, tx: &str, req: &Value) -> Result<Value, String> {
        self.tx(tx)?;
        self.w
            .borrow_mut()
            .tx_end(&Owner::module(&self.me), tx, req)
    }
    fn rollback_transaction(&self, tx: &str) -> Result<Value, String> {
        self.tx(tx)?;
        self.w
            .borrow_mut()
            .tx_rollback(&Owner::module(&self.me), tx)
    }
    fn transaction_lock(&self, tx: &str, req: &Value) -> Result<Value, String> {
        self.tx(tx)?;
        self.w
            .borrow_mut()
            .tx_lock(&Owner::module(&self.me), tx, req)
    }
    fn transactions(&self, req: &Value) -> Result<Value, String> {
        self.read(|v| v.transactions(req))
    }
}

/// Whether a failure is still to be resolved: one that names a resolution is in no list.
fn open_failure(f: &Map<String, Value>) -> bool {
    f.get("resolution").is_none_or(Value::is_null)
}

/// The refusal of an order that would give or end rights, or end tokens, for an invited agent.
fn delegated_refusal(t: &str) -> String {
    error(
        "grant.reserved",
        404,
        "an order of an agent a person invited creates or ends no assignment, membership or token, also not through module code",
        "",
        json!({ "type": t, "reason": "delegated" }),
    )
}

/// The kernel's rights for each operation of an order of `caller`.
fn allowed(w: &World, caller: &str, list: &[Value]) -> Result<(), String> {
    for op in list {
        let s = |k: &str| op.get(k).and_then(Value::as_str).unwrap_or_default();
        w.check_visible(caller, op, [s("id"), s("from"), s("to")])?;
        let rooms = |id: &str| w.objs.get(id).map(|o| o.rooms.clone()).unwrap_or_default();
        let allowed = match s("op") {
            // write on the declaring type at the datum end; read at the lookup end, or
            // the caller's own account
            "link" => {
                w.may(
                    caller,
                    s("from"),
                    &format!("write@{}", ref_type(s("reference"))),
                ) && (s("to") == caller || w.reads(caller, s("to")))
            }
            "create" => op["types"].as_object().is_some_and(|t| {
                t.keys()
                    .all(|t| w.right(caller, "create", t, &[s("room").to_string()]))
            }),
            "attach" => {
                w.reads(caller, s("id")) && w.right(caller, "create", s("type"), &rooms(s("id")))
            }
            "detach" => w.may(caller, s("id"), &format!("delete@{}", s("type"))),
            "update" => op["types"].as_object().is_some_and(|t| {
                t.keys()
                    .all(|t| w.may(caller, s("id"), &format!("write@{t}")))
            }),
            "unlink" => w
                .end_reference(s("id"), s("end"), op["reference"].as_str())
                .is_ok_and(|r| w.may(caller, s("id"), &format!("write@{}", ref_type(r)))),
            // asked by the clone itself, after the hooks
            "clone" => w.reads(caller, s("id")),
            "delete" if w.one_type_deletes => w.objs.get(s("id")).is_some_and(|o| {
                o.types
                    .iter()
                    .any(|t| w.right(caller, "delete", t, &o.rooms))
            }),
            _ => w.may(caller, s("id"), "write"),
        };
        if !allowed {
            return Err(match s("op") {
                "create" => w.denied_at(caller, s("room")),
                _ => err("rights.denied", 404),
            });
        }
    }
    Ok(())
}

/// The kernel around the world: operations with their flags, the pane routes, the schedule,
/// direct writes through the object API, and filter events.
#[derive(Default)]
pub struct Kernel {
    pub w: RefCell<World>,
}

/// How an operation is reached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Via {
    /// a request of the account itself (`POST /v1/modules/flotte/ops/{op}`)
    Request,
    /// the kernel's pane routes (`GET /v1/agents/{account}/pane`, `POST …/pane/keys`)
    Pane,
    /// `call` from module code, a hook or a schedule
    Call,
}

impl Kernel {
    pub fn new() -> Kernel {
        Kernel {
            w: RefCell::new(World::new()),
        }
    }

    pub fn now(&self) -> i64 {
        self.w.borrow().clock
    }

    pub fn advance(&self, ms: i64) {
        self.w.borrow_mut().clock += ms;
    }

    fn account(&self, t: &str, login: &str) -> String {
        let mut w = self.w.borrow_mut();
        let root = w.root.clone();
        w.add(t, json!({ "login": login }), &[&root])
    }

    pub fn person(&self, login: &str) -> String {
        self.account("base:PersonAccount", login)
    }
    pub fn agent_account(&self, login: &str) -> String {
        self.account("base:AgentAccount", login)
    }
    pub fn drone_account(&self, login: &str) -> String {
        self.account("base:DroneAccount", login)
    }

    /// An agent account another module made (`origin` `module:<module>`) for `sponsor`, in the
    /// root room (that module's rooms are not modelled).
    pub fn module_agent_account(&self, login: &str, module: &str, sponsor: &str) -> String {
        let mut w = self.w.borrow_mut();
        let root = w.root.clone();
        w.add(
            "base:AgentAccount",
            json!({ "login": login, "origin": format!("module:{module}"), "sponsor": sponsor, "deactivated": false }),
            &[&root],
        )
    }

    /// A tenant administrator changes the sponsor of an agent account (`set-sponsor`); its
    /// assignments stay.
    pub fn set_sponsor(&self, account: &str, sponsor: &str) {
        let mut w = self.w.borrow_mut();
        if let Some(o) = w.objs.get_mut(account) {
            o.attrs.insert("sponsor".into(), json!(sponsor));
        }
    }

    /// A tenant administrator switches an account on again.
    pub fn switch_on(&self, account: &str) {
        let mut w = self.w.borrow_mut();
        if let Some(o) = w.objs.get_mut(account) {
            o.attrs.insert("deactivated".into(), json!(false));
            o.attrs.remove("deactivatedBy");
        }
    }

    /// Assigns a profile at a room, as a tenant administrator would (`root`, `flotte` or an id).
    pub fn assign(&self, profile: &str, holder: &str, room: &str) -> String {
        let mut w = self.w.borrow_mut();
        let room = match room {
            "root" => w.root.clone(),
            "flotte" => w.flotte.clone(),
            r => r.to_string(),
        };
        assert!(PROFILES.contains(&profile), "no profile {profile}");
        let a = w.add("base:Assignment", json!({ "profile": profile }), &[&room]);
        w.link("base:Assignment.holder", &a, holder);
        a
    }

    pub fn is_person(&self, account: &str) -> bool {
        self.w.borrow().is(account, "base:PersonAccount")
    }

    /// A tenant administrator switches an account off (`deactivatedBy: admin`). It still counts
    /// against its sponsor's limit of agent accounts for the module.
    pub fn switch_off(&self, account: &str) {
        let mut w = self.w.borrow_mut();
        if let Some(o) = w.objs.get_mut(account) {
            o.attrs.insert("deactivated".into(), json!(true));
            o.attrs.insert("deactivatedBy".into(), json!("admin"));
        }
    }

    /// A tenant administrator deletes an account (`DELETE /v1/objects/{id}`), outside the module:
    /// its assignments and the references to it end without the module's hook. A required
    /// reference to it would stop the deletion (`integrity.violated`), and so does any reference
    /// once references protect their target ([`World::protect`]); then nothing changes.
    pub fn delete_as_admin(&self, account: &str) -> Result<(), String> {
        let saved = self.w.borrow().clone();
        let mut w = self.w.borrow_mut();
        w.delete_account(account);
        if let Err(e) = w.end_state(None) {
            *w = saved;
            return Err(e);
        }
        w.commit();
        Ok(())
    }

    /// A tenant administrator ends an assignment, outside the module.
    pub fn unassign(&self, assignment: &str) {
        let mut w = self.w.borrow_mut();
        w.objs.remove(assignment);
        w.links
            .retain(|l| l.from != assignment && l.to != assignment);
        w.commit();
    }

    fn run(&self, caller: &str, def: &OpDef, params: &Value) -> Result<Value, String> {
        self.run_as(caller, def, params, None)
    }

    fn run_as(
        &self,
        caller: &str,
        def: &OpDef,
        params: &Value,
        request: Option<(String, bool)>,
    ) -> Result<Value, String> {
        self.run_code(caller, def, request, |c, s| {
            let sys = def.impersonates.then_some(s as &dyn Host);
            dispatch(def.name, c, sys, params)
        })
    }

    /// Runs code of the module as one operation of `caller` in an order of its own; it gets the
    /// caller's handle and the carrier's.
    pub fn module_code(
        &self,
        caller: &str,
        code: impl FnOnce(&Handle, &Handle) -> Result<Value, String>,
    ) -> Result<Value, String> {
        self.run_code(caller, op_def("tick").unwrap(), None, code)
    }

    fn run_code(
        &self,
        caller: &str,
        def: &OpDef,
        request: Option<(String, bool)>,
        code: impl FnOnce(&Handle, &Handle) -> Result<Value, String>,
    ) -> Result<Value, String> {
        let carrier = self.w.borrow().carrier.clone();
        {
            let mut w = self.w.borrow_mut();
            w.failed = None;
            // side requests write there too: what they did outlives a failure of the operation
            w.base = Some(Box::new(w.clone()));
            w.delegated = w.attr(caller, "delegated") == json!(true);
            w.request = request;
            w.secret_op = def.secret_result;
        }
        let c = Handle {
            w: &self.w,
            me: caller.to_string(),
            read_only: def.data_source,
        };
        let s = Handle {
            w: &self.w,
            me: carrier,
            read_only: def.data_source,
        };
        let r = code(&c, &s);
        let failed = self.w.borrow_mut().failed.take();
        let r = match (r, failed) {
            (Ok(v), None) => self.w.borrow().end_state(Some(caller)).map(|_| v),
            // the module caught the error and went on: the order is aborted all the same
            (Ok(_), Some(f)) => Err(module_status(&f)),
            // the module passed the error on: the caller gets it as the kernel gave it
            (Err(e), Some(f)) if crate::error_id(&e) == crate::error_id(&f) => {
                Err(module_status(&f))
            }
            (Err(e), _) => Err(module_status(&e)),
        };
        // the time the operation's reads took; past the kernel's limit the whole run is lost
        let spent = self.w.borrow().lag.replace(0);
        let r = if spent > OP_LIMIT_MS {
            Err(err("module.timeout", 400))
        } else {
            r
        };
        match &r {
            Ok(_) => {
                let mut w = self.w.borrow_mut();
                w.base = None;
                w.commit();
            }
            Err(_) => {
                // a lost run keeps the schedules' counts and the time that passed
                let mut w = self.w.borrow_mut();
                let mut back = *w.base.take().expect("the state before the operation");
                back.generators = w.generators.clone();
                back.race = w.race.clone();
                *w = back;
            }
        }
        let mut w = self.w.borrow_mut();
        w.clock += spent;
        w.delegated = false;
        w.request = None;
        w.secret_op = false;
        r
    }

    /// Runs an operation as `caller`, with the kernel's checks of its flags; the caller asks with
    /// a token of its own.
    pub fn call(&self, caller: &str, op: &str, params: Value, via: Via) -> Result<Value, String> {
        self.call_as(caller, op, params, via, false)
    }

    /// As [`Kernel::call`]; `browser`: the caller's token was made in a browser session.
    pub fn call_as(
        &self,
        caller: &str,
        op: &str,
        params: Value,
        via: Via,
        browser: bool,
    ) -> Result<Value, String> {
        let def = op_def(op).ok_or_else(|| err("module.unknown_operation", 404))?;
        if def.hook_only {
            return Err(err("module.hook_only", 400));
        }
        if def.direct_only && via == Via::Call {
            return Err(err("operation.direct_only", 409));
        }
        // the pane operations run only from the pane routes, and only they run from there
        if crate::PANE_OPS.contains(&op) != (via == Via::Pane) {
            return Err(err("operation.pane_only", 409));
        }
        if def.human_only && !self.is_person(caller) {
            return Err(err("operation.human_only", 409));
        }
        let request = (via != Via::Call).then(|| (caller.to_string(), browser));
        #[cfg(test)]
        if op == "overview" {
            let before = self.overview_before(caller, &params);
            let now = self.run_as(caller, def, &params, request);
            // a run past the time limit is lost, whatever it read
            let marked = self.w.borrow().objs.keys().any(|id| {
                let o = self.w.borrow().view(&self.w.borrow().carrier, id);
                o.is_some_and(|o| crate::foreign::at(&o))
            });
            if !marked && !matches!(&now, Err(e) if e.contains("module.timeout")) {
                assert_eq!(now, before, "overview answers {caller} as before");
            }
            return now;
        }
        self.run_as(caller, def, &params, request)
    }

    /// What `overview` of version 0.8.1 answers the caller; the time its reads take does not count.
    #[cfg(test)]
    fn overview_before(&self, caller: &str, params: &Value) -> Result<Value, String> {
        let h = Handle {
            w: &self.w,
            me: caller.to_string(),
            read_only: true,
        };
        let r = crate::ops::overview_before::overview(&h, params).map_err(|e| module_status(&e));
        self.w.borrow().lag.set(0);
        r
    }

    /// The lifecycle hook `upgrade` (`migrate`), as the kernel runs it: as the module's first
    /// carrier, again with the state it handed back while it answers `more`; the answer of the
    /// last section.
    pub fn upgrade(&self) -> Result<Value, String> {
        self.upgrade_from("0.5.0")
    }

    /// The same from a given version, which the kernel names in every section (`from`).
    pub fn upgrade_from(&self, from: &str) -> Result<Value, String> {
        let carrier = self.w.borrow().carrier.clone();
        let mut state = Value::Null;
        for _ in 0..100 {
            let r = self.run(
                &carrier,
                op_def("migrate").unwrap(),
                &json!({ "on": "upgrade", "module": "flotte", "from": from, "to": crate::VERSION, "state": state }),
            )?;
            if r.get("more") != Some(&json!(true)) {
                return Ok(r);
            }
            state = r["state"].clone();
        }
        Err(err("module.upgrade_failed", 500))
    }

    /// The minutely schedule `tick`, as the module's carrier.
    pub fn schedule(&self) -> Result<Value, String> {
        self.run_schedule("tick")
    }

    /// One run of a schedule of the module, as its carrier, counted as the kernel counts: a failed
    /// run adds one (a passing conflict, [`PASSING`], does not count, and after `order.retry` the
    /// kernel runs it once more at once), three in a row and the schedule rests; one that works sets the count back. A resting schedule does
    /// not run (`generator.resting`). The kernel sets the count to 0 in the run's own order when it
    /// begins, so module code sees 0 there; a failed run counts on from the committed value.
    pub fn run_schedule(&self, op: &str) -> Result<Value, String> {
        let (carrier, state, failures) = {
            let w = self.w.borrow();
            let Some(g) = w.generators.get(op) else {
                return Err(err("generator.not_found", 404));
            };
            (w.carrier.clone(), g.state.clone(), g.failures)
        };
        if state == "resting" {
            return Err(err("generator.resting", 409));
        }
        self.w.borrow_mut().generators.get_mut(op).unwrap().failures = 0;
        let params = json!({ "scheduled": crate::time::iso(self.now()) });
        let mut r = self.run(&carrier, op_def(op).unwrap(), &params);
        if r.as_ref()
            .is_err_and(|e| crate::error_id(e) == "order.retry")
        {
            r = self.run(&carrier, op_def(op).unwrap(), &params);
        }
        let mut w = self.w.borrow_mut();
        let g = w.generators.get_mut(op).unwrap();
        match &r {
            Ok(_) => g.failures = 0,
            Err(e) if PASSING.contains(&crate::error_id(e).as_str()) => g.failures = failures,
            Err(_) => {
                g.failures = failures + 1;
                if g.failures >= 3 {
                    g.state = "resting".into();
                }
            }
        }
        r
    }

    /// A tenant administrator resumes a resting schedule.
    pub fn resume(&self, op: &str) {
        let mut w = self.w.borrow_mut();
        if let Some(g) = w.generators.get_mut(op) {
            g.state = "active".into();
            g.failures = 0;
        }
    }

    /// The state and the failures in a row of a schedule.
    pub fn generator(&self, op: &str) -> (String, u32) {
        let w = self.w.borrow();
        let g = &w.generators[op];
        (g.state.clone(), g.failures)
    }

    /// An agent account a person invited (a delegation): the pane routes never let it type.
    pub fn delegated_agent_account(&self, login: &str) -> String {
        let mut w = self.w.borrow_mut();
        let root = w.root.clone();
        w.add(
            "base:AgentAccount",
            json!({ "login": login, "delegated": true }),
            &[&root],
        )
    }

    /// The pane object of `account` for `caller`, as the kernel finds it: the sessions the agent
    /// account linked to itself (its own write), of those the ones the caller reads.
    /// `pane.no_provider` when there is none, `pane.ambiguous` (409, with `objects`) when there are
    /// several.
    fn pane_target(&self, caller: &str, account: &str) -> Result<String, String> {
        let w = self.w.borrow();
        let mut found: Vec<String> = Vec::new();
        for l in &w.links {
            if l.reference == "flotte:Session.account"
                && l.to == account
                && l.by == account
                && w.is(&l.from, "flotte:Session")
                && w.reads(caller, &l.from)
                && !found.contains(&l.from)
            {
                found.push(l.from.clone());
            }
        }
        match found.len() {
            0 => Err(err("pane.no_provider", 404)),
            1 => Ok(found.remove(0)),
            _ => {
                found.sort();
                Err(json!({ "error_id": "pane.ambiguous", "description": "pane.ambiguous", "status": 409, "params": { "agent": account, "objects": found.join(", ") } }).to_string())
            }
        }
    }

    /// `POST /v1/orders` of an account: the kernel's rights for each operation, then the
    /// module's `before` hook for the module's types.
    /// With `"transaction"` it is a request of that transaction of the caller.
    pub fn order(&self, caller: &str, ops: &Value) -> Result<Value, String> {
        if ops.get("transaction").is_some() {
            return self.w.borrow_mut().tx_order(
                &Owner::client(caller),
                ops,
                &|w: &World, list: &[Value]| allowed(w, caller, list),
            );
        }
        let saved = self.w.borrow().clone();
        let list = ops
            .get("ops")
            .and_then(Value::as_array)
            .cloned()
            .or_else(|| ops.as_array().cloned())
            .ok_or_else(|| err("order.bad", 400))?;
        allowed(&self.w.borrow(), caller, &list)?;
        let r = self.w.borrow_mut().apply(caller, &json!(list));
        let r = r.and_then(|v| self.w.borrow().end_state(Some(caller)).map(|_| v));
        match &r {
            Ok(_) => self.w.borrow_mut().commit(),
            Err(_) => *self.w.borrow_mut() = saved,
        }
        r
    }

    /// `POST /v1/invitations/redeem`.
    pub fn redeem(&self, secret: &str) -> Result<Value, String> {
        self.w.borrow_mut().redeem(secret)
    }

    /// The account a bearer token names, while it is valid.
    pub fn token_account(&self, token: &str) -> Option<String> {
        self.w.borrow().token_account(token)
    }

    /// The tenant as a whole, for searching a marker: objects with their texts, every committed
    /// version, the audit trail.
    pub fn dump(&self) -> Value {
        let w = self.w.borrow();
        let objects: Vec<Value> = w
            .objs
            .iter()
            .map(|(id, o)| json!({ "id": id, "types": o.types, "attributes": o.attrs, "texts": o.texts, "rooms": o.rooms }))
            .collect();
        json!({ "objects": objects, "versions": w.history, "audit": w.audit })
    }

    /// `GET /v1/agents/{account}/pane`.
    pub fn pane_show(&self, caller: &str, account: &str) -> Result<Value, String> {
        let session = self.pane_target(caller, account)?;
        {
            let mut w = self.w.borrow_mut();
            let key = (caller.to_string(), account.to_string());
            let now = w.clock;
            if w.show_audit
                .get(&key)
                .is_none_or(|last| now - last >= 60_000)
            {
                w.show_audit.insert(key, now);
                let line = json!({ "at": crate::time::iso(now), "action": "pane.show", "account": caller, "agent": account });
                w.audit.push(line);
            }
        }
        self.call(
            caller,
            "showPane",
            json!({ "agent": account, "object": session }),
            Via::Pane,
        )
    }

    /// `POST /v1/agents/{account}/pane/keys`, with the kernel's order of checks after the token:
    /// the body, the length of the input, the pane object (`pane.no_provider`, `pane.ambiguous`),
    /// then `write` on the pane type (`rights.denied`).
    pub fn pane_keys(&self, caller: &str, account: &str, body: &Value) -> Result<Value, String> {
        let keys = body
            .get("keys")
            .and_then(Value::as_str)
            .ok_or_else(|| err("pane.bad_request", 400))?;
        let length = keys.chars().count();
        if length > PANE_KEYS_LIMIT {
            return Err(json!({ "error_id": "pane.keys_too_long", "description": "pane.keys_too_long", "status": 400, "params": { "max": PANE_KEYS_LIMIT, "length": length } }).to_string());
        }
        let session = self.pane_target(caller, account)?;
        // an agent account a person invited never types, whatever its rights
        if self.w.borrow().attr(caller, "delegated") == json!(true) {
            return Err(json!({ "error_id": "rights.denied", "description": "rights.denied", "status": 404, "params": { "reason": "delegated" } }).to_string());
        }
        // `write` on the type the module declares as its pane, whatever parts the session carries
        let asked = if self.w.borrow().untyped_panes {
            "write"
        } else {
            "write@flotte:Session"
        };
        if !self.w.borrow().may(caller, &session, asked) {
            return Err(err("rights.denied", 404));
        }
        let enter = body.get("enter").and_then(Value::as_bool).unwrap_or(false);
        let r = self.call(
            caller,
            "sendKeys",
            json!({ "agent": account, "object": session, "keys": keys, "enter": enter }),
            Via::Pane,
        )?;
        // in the operation's own order: an input that fails leaves no line
        let mut w = self.w.borrow_mut();
        // the length in characters, never the text
        let line = json!({ "at": crate::time::iso(w.clock), "action": "pane.keys", "account": caller, "agent": account, "length": length, "enter": enter });
        w.audit.push(line);
        Ok(r)
    }

    /// A direct write through the object API (`PATCH /v1/objects/{id}`): the kernel's rights,
    /// then the module's `before` hook.
    pub fn patch(&self, caller: &str, id: &str, t: &str, attrs: Value) -> Result<Value, String> {
        let saved = self.w.borrow().clone();
        if !self.w.borrow().may(caller, id, &format!("write@{t}")) {
            return Err(err("rights.denied", 404));
        }
        let r = self.w.borrow_mut().apply(
            caller,
            &json!([{ "op": "update", "id": id, "types": { t: attrs } }]),
        );
        match &r {
            Ok(_) => self.w.borrow_mut().commit(),
            Err(_) => *self.w.borrow_mut() = saved,
        }
        r
    }

    /// `POST /v1/locks {"filter", "limit", "mode": "write", "ttl"}`: a write lock on objects a named
    /// filter finds that are due and that the caller may lock (`write` on a type they carry). A
    /// paused drone, and whoever finds nothing, gets the empty answer; no lock exists then.
    pub fn lock_by_filter(
        &self,
        caller: &str,
        filter: &str,
        limit: usize,
        ttl_s: i64,
    ) -> Result<Value, String> {
        let mut w = self.w.borrow_mut();
        w.settle_locks();
        let name = filter.strip_prefix('@').unwrap_or(filter);
        let Some((_, t, wh)) = FILTERS.iter().find(|(n, _, _)| *n == name) else {
            return Err(err("filter.unknown", 404));
        };
        let work = RETRIES.iter().any(|(p, _, _)| p == t);
        let found: Vec<String> = if w.paused.contains(caller) {
            Vec::new()
        } else {
            w.objs
                .iter()
                .filter(|(id, o)| {
                    o.carries(t)
                        && w.reads(caller, id)
                        && w.reads_part(caller, id, t)
                        && matches(o, t, wh)
                        && w.due(id, t)
                        && o.types
                            .iter()
                            .any(|x| w.right(caller, "write", x, &o.rooms))
                })
                .map(|(id, _)| id.clone())
                .take(limit)
                .collect()
        };
        if found.is_empty() {
            return Ok(json!({ "lock": null, "mode": "write", "objects": [], "expires": null }));
        }
        let expires = w.clock + ttl_s * 1000;
        let lock = w.secret("lk_");
        w.locks.insert(
            lock.clone(),
            Lock {
                objects: found.clone(),
                holder: caller.into(),
                expires,
                work: work.then(|| t.to_string()),
            },
        );
        Ok(
            json!({ "lock": lock, "mode": "write", "objects": found, "expires": crate::time::iso(expires) }),
        )
    }

    /// `POST /v1/locks/{id}/refresh`: the lock expires `ttl_s` seconds from now.
    pub fn refresh_lock(&self, caller: &str, lock: &str, ttl_s: i64) -> Result<Value, String> {
        let mut w = self.w.borrow_mut();
        // the lock of a transaction lasts until its deadline, which nothing moves
        if lock.starts_with("tx_") {
            return Err(err("tx.unsupported", 400));
        }
        let clock = w.clock;
        let l = w
            .locks
            .get_mut(lock)
            .filter(|l| l.holder == caller && l.expires > clock)
            .ok_or_else(|| err("lock.unknown", 404))?;
        l.expires = clock + ttl_s * 1000;
        Ok(json!({ "lock": lock, "expires": crate::time::iso(l.expires) }))
    }

    /// `DELETE /v1/locks/{id}`.
    pub fn release_lock(&self, caller: &str, lock: &str) -> Result<Value, String> {
        let mut w = self.w.borrow_mut();
        w.settle_locks();
        if w.locks.get(lock).is_none_or(|l| l.holder != caller) {
            return Err(err("lock.unknown", 404));
        }
        w.locks.remove(lock);
        Ok(json!({ "released": true }))
    }

    /// [`Kernel::call`] with a lock of the caller presented (`I3cm-Lock`): module code writes with
    /// it.
    pub fn call_locked(
        &self,
        caller: &str,
        op: &str,
        params: Value,
        lock: &str,
    ) -> Result<Value, String> {
        if self
            .w
            .borrow()
            .locks
            .get(lock)
            .is_some_and(|l| l.holder == caller)
        {
            self.w.borrow_mut().presented = Some(lock.into());
        }
        let r = self.call(caller, op, params, Via::Request);
        self.w.borrow_mut().presented = None;
        r
    }

    /// `POST /v1/objects/{id}/fail {"type", "message", "final", "tool", "toolVersion", "log"}`, with
    /// the kernel's checks in its order.
    pub fn fail(&self, caller: &str, id: &str, body: &Value) -> Result<Value, String> {
        let mut w = self.w.borrow_mut();
        w.settle_locks();
        let s = |k: &str| body.get(k).and_then(Value::as_str).unwrap_or_default();
        let t = s("type").to_string();
        if !RETRIES.iter().any(|(p, _, _)| *p == t) {
            return Err(err("failure.not_processing", 409));
        }
        let n = s("message").trim().chars().count();
        if n == 0 || n > 1000 {
            return Err(err("failure.bad_message", 400));
        }
        if s("log").len() > 64 * 1024 {
            return Err(err("failure.log_too_large", 400));
        }
        let rooms = w.objs.get(id).map(|o| o.rooms.clone()).unwrap_or_default();
        if !w.reads(caller, id) || !w.right(caller, "write", &t, &rooms) {
            return Err(err("rights.denied", 404));
        }
        if w.lock_on(id)
            .is_some_and(|h| h.mode == "write" && h.holder != caller)
        {
            return Err(err("lock.held", 409));
        }
        if !w.is(id, &t) {
            return Err(err("failure.not_attached", 409));
        }
        if w.is(id, &failure_type(&t)) {
            return Err(err("failure.open", 409));
        }
        let mut report = body.clone();
        report["object"] = json!(id);
        report["by"] = json!(caller);
        w.reported.push(report);
        w.count_attempt(id, &t, body)
    }

    /// Whether an account may read (`read`) or resolve (`delete`) the failures of a processing
    /// type: only by a right at the root room, and never a drone.
    fn may_failures(&self, caller: &str, art: &str, t: &str) -> bool {
        let w = self.w.borrow();
        let root = [w.root.clone()];
        !w.is(caller, "base:DroneAccount") && w.right(caller, art, &failure_type(t), &root)
    }

    /// The failure list (`GET /v1/failures`) as the caller sees it: every open failure of the
    /// types it may read at the root room; whether it reads the object itself is `readable`.
    pub fn failures(&self, caller: &str) -> Vec<Value> {
        let mut out = Vec::new();
        for (t, _, context) in RETRIES {
            if !self.may_failures(caller, "read", t) {
                continue;
            }
            let w = self.w.borrow();
            for (id, o) in &w.objs {
                if let Some(f) = o.of(&failure_type(t)).filter(|f| open_failure(f)) {
                    out.push(json!({
                        "id": id, "processingType": t, "context": context, "message": f.get("message"),
                        "attempts": f.get("attempts"), "readable": w.reads(caller, id),
                    }));
                }
            }
        }
        out
    }

    /// Resolves a failure in the kernel's own order: `retry` notes it on the failure part, takes
    /// that off and sets the attempts back; `discard` takes the processing type off as well. The
    /// module's hooks run and may refuse; then nothing changes.
    pub fn resolve_failure(
        &self,
        caller: &str,
        id: &str,
        t: &str,
        discard: bool,
    ) -> Result<Value, String> {
        if !self.may_failures(caller, "delete", t) {
            return Err(err("rights.denied", 404));
        }
        let ft = failure_type(t);
        let open = {
            let w = self.w.borrow();
            let f = w.objs.get(id).and_then(|o| o.of(&ft));
            f.is_some_and(open_failure)
        };
        if !open {
            return Err(err("failure.not_found", 404));
        }
        let saved = self.w.borrow().clone();
        let resolution = if discard { "discarded" } else { "retried" };
        let mut ops = vec![
            json!({ "op": "update", "id": id, "types": { ft.as_str(): {
                "resolution": resolution, "resolvedAt": crate::time::iso(self.now()), "resolvedBy": caller } } }),
            json!({ "op": "detach", "id": id, "type": ft }),
        ];
        if discard {
            ops.push(json!({ "op": "detach", "id": id, "type": t }));
        }
        let r = self.w.borrow_mut().apply(KERNEL, &json!(ops));
        let mut w = self.w.borrow_mut();
        match r {
            Ok(_) => {
                w.attempts.remove(&(id.to_string(), t.to_string()));
                w.commit();
                Ok(json!({ "id": id, "type": t, "resolution": resolution }))
            }
            Err(e) => {
                *w = saved;
                Err(e)
            }
        }
    }

    /// Objects of a type as the caller reads them (`GET /v1/types/{t}/objects`).
    pub fn list(&self, caller: &str, t: &str, where_: &str) -> Result<Vec<Value>, String> {
        let h = Handle {
            w: &self.w,
            me: caller.to_string(),
            read_only: true,
        };
        crate::query_all(&h, t, json!({ "where": where_, "limit": 500 }))
    }

    pub fn get(&self, caller: &str, id: &str) -> Result<Value, String> {
        Handle {
            w: &self.w,
            me: caller.to_string(),
            read_only: true,
        }
        .get(id)
    }

    /// `GET /v1/filters/{name}/events?after=`: events after the cursor the caller may read, or
    /// only the head when `after` is none.
    pub fn events(
        &self,
        caller: &str,
        filter: &str,
        after: Option<u64>,
    ) -> Result<(Vec<Value>, u64), String> {
        let w = self.w.borrow();
        let Some((_, t, _)) = FILTERS.iter().find(|(n, _, _)| *n == filter) else {
            return Err(err("filter.unknown", 404));
        };
        let Some(after) = after else {
            return Ok((Vec::new(), w.seq));
        };
        if after < w.oldest {
            return Err(err("events.gone", 410));
        }
        let mut out = Vec::new();
        for e in w
            .events
            .iter()
            .filter(|e| e.seq > after && e.filter == filter)
        {
            let visible = if w.objs.contains_key(&e.id) {
                w.reads(caller, &e.id)
            } else {
                caller == w.carrier || w.right(caller, "read", t, &e.rooms)
            };
            if visible {
                out.push(json!({ "seq": e.seq, "kind": e.kind, "id": e.id, "filter": e.filter }));
            }
        }
        Ok((out, w.seq))
    }

    /// Drops every event up to now: a cursor from before gets `events.gone`.
    pub fn drop_events(&self) {
        let mut w = self.w.borrow_mut();
        w.events.clear();
        w.seq += 7;
        w.oldest = w.seq;
    }
}
