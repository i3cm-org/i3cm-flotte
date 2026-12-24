// SPDX-License-Identifier: Apache-2.0
//! The module's tasks: a part `tasks:Task` with the role `flotte:fleetOperator` at an agent or a
//! fleet, while something there needs a person. Only the module's carrier writes them, only in two
//! schedules of its own (`syncTasks` minutely, `syncAccountTasks` hourly): when the tasks module
//! refuses such a write, just that run is lost. Nobody ticks such a task off; it
//! goes when what asked for it is gone.
//!
//! A task's subject has a fixed form: a head (`Fleet <fleet>, agent <agent>: ` or
//! `Fleet <fleet>: `), then one piece per occasion in a fixed order, joined by `; `. The hourly
//! run writes the whole subject of the agents whose accounts the module made (with what the
//! kernel tells about those accounts); the minutely one keeps those pieces word for word in their
//! place.
//!
//! Each run first checks that the module's carrier runs it (any other caller gets `{}`), then its
//! phase by the kernel's clock: every third run is idle and does nothing, so that a schedule never
//! fails three times in a row and never comes to rest; the others write up to 20 orders, or
//! exactly one, from a place that moves with each run, so that one object the tasks module always
//! refuses holds up nobody else for long. A run stops after six seconds and leaves the rest to
//! the next; it ends reading before that, and writes at least one object, so that slow reads delay
//! tasks but never keep them away.

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

use crate::job::{self, Part};
use crate::ops::deactivated;
use crate::rules::JobState;
use crate::{
    AGENT, FLEET, Host, ORIGIN, SESSION, TASK, TASK_ROLE, attr, attr_str, attr_time, first_ref,
    has_type, id_of, query_all, refs, time, version_of,
};

/// The attributes of `tasks:Task` the module names empty when it attaches a task (all but
/// `subject`, `status`, `role` and `description`, which it never names).
pub const EMPTY_ATTRS: [&str; 11] = [
    "due",
    "dueDate",
    "deferredTo",
    "followUpAt",
    "plannedAt",
    "doneAt",
    "waitingFor",
    "origin",
    "recurrence",
    "advancedAt",
    "escalatedAt",
];
/// The ends of `tasks:Task`, all unlinked before the module detaches its task.
pub const ENDS: [&str; 10] = [
    "assignees",
    "editor",
    "parent",
    "subtasks",
    "series",
    "occurrences",
    "current",
    "currentOf",
    "concerns",
    "escalateTo",
];

/// A run stops writing and reading after this long and leaves the rest to the next.
pub const RUN_BUDGET_MS: i64 = 6_000;
/// The hourly run reads accounts at most this long: the rest of its time is for writing.
pub const ACCOUNT_READS_MS: i64 = 5_000;
/// Orders a normal run writes at most.
pub const MAX_ORDERS: usize = 20;
/// Characters of a subject at most.
pub const SUBJECT_MAX: usize = 200;
/// A prompt or an ended program counts after this long.
pub const SETTLE_MS: i64 = 60_000;
/// A running session whose agent has not registered its pane counts after this long.
pub const UNREGISTERED_MS: i64 = 10 * 60_000;
/// A code lives at most this long: until then no token is what is expected.
pub const CODE_LIFE_MS: i64 = 60 * 60_000;
/// A token that ends within this time is shown.
pub const TOKEN_WARN_MS: i64 = 14 * time::DAY_MS;
/// A fleet never started counts after this long.
pub const NEVER_STARTED_MS: i64 = time::DAY_MS;

/// The pieces the hourly run owns at an agent: the minutely run keeps them as they are.
const ACCOUNT_PIECES: [&str; 2] = ["code retried", "no token"];
const TOKEN_ENDS: &str = "token ends ";

/// Whether a piece is one the hourly run writes, in its exact form: a subject can be changed by
/// hand, and other text must not stay in it.
fn account_piece(p: &str) -> bool {
    ACCOUNT_PIECES.contains(&p)
        || p.strip_prefix(TOKEN_ENDS).is_some_and(|d| {
            d.len() == 10
                && d.bytes().enumerate().all(|(i, b)| match i {
                    4 | 7 => b == b'-',
                    _ => b.is_ascii_digit(),
                })
        })
}

/// The last piece of an agent's subject; the pieces of the hourly run stand before it.
const PROFILE_ENDED: &str = "profile ended";
/// An agent being removed that has no removal the drone could find, and gets none by itself.
const REMOVAL_MISSING: &str =
    "the order to remove it is missing, an administrator must check the agent";

// ---------------------------------------------------------------------------------------------
// The subject

/// A time on the minute (`2026-12-20T10:15Z`).
fn minute(ms: i64) -> String {
    format!("{}Z", &time::iso(ms)[..16])
}

fn cut(name: &str, n: usize) -> String {
    name.chars().take(n).collect()
}

/// The subject from its head names and pieces, within [`SUBJECT_MAX`] characters: the names are
/// shortened in steps (the fleet's to 16, then the agent's to 16, then both to 8), the pieces
/// stay whole.
pub fn subject(fleet: &str, agent: Option<&str>, pieces: &[String]) -> String {
    let body = pieces.join("; ");
    let make = |f: &str, a: Option<&str>| match a {
        Some(a) => format!("Fleet {f}, agent {a}: {body}"),
        None => format!("Fleet {f}: {body}"),
    };
    let steps: [(usize, usize); 4] = [(usize::MAX, usize::MAX), (16, usize::MAX), (16, 16), (8, 8)];
    let mut out = String::new();
    for (nf, na) in steps {
        out = make(&cut(fleet, nf), agent.map(|a| cut(a, na)).as_deref());
        if out.chars().count() <= SUBJECT_MAX {
            return out;
        }
    }
    cut(&out, SUBJECT_MAX)
}

/// The pieces of a subject: the text after the first `: `, split at `; `. A text without `: ` has
/// none.
pub fn pieces(subject: &str) -> Option<Vec<String>> {
    let (_, body) = subject.split_once(": ")?;
    Some(body.split("; ").map(String::from).collect())
}

// ---------------------------------------------------------------------------------------------
// Occasions

/// What the module knows of an agent for its occasions.
#[derive(Debug, Clone, Default)]
pub struct AgentFacts {
    pub removing: bool,
    pub session_state: String,
    pub state_since: Option<i64>,
    /// the session's job part: kind, state, closed
    pub job: Option<(String, JobState, Option<i64>)>,
    /// the removal waiting at the session
    pub wipe: Option<job::Wipe>,
    /// no removal waits, and the schedule `tick` will not add it
    pub wipe_missing: bool,
    /// the agent's account as the session keeps it (`accountId`)
    pub account_id: String,
    /// whether the carrier reads that account (asked only of a session that runs unregistered)
    pub account_readable: bool,
    /// the session's end `account`: the account that registered the pane
    pub registered: Option<String>,
    pub account_active: Option<bool>,
    pub enroll_error: bool,
    pub waker_stale: bool,
    pub sponsor_changed: bool,
    pub assignment: bool,
    pub code_at: Option<i64>,
    /// `account-info` of an account the module made (hourly run only)
    pub info: Option<Value>,
}

/// The pieces of an agent's occasions at `now`, in their order; whether one comes from its
/// session (that decides who is assigned).
pub fn agent_pieces(f: &AgentFacts, now: i64) -> (Vec<String>, bool) {
    let mut out = Vec::new();
    if f.removing {
        // only a removal that does not get on: one that failed for good stands in the kernel's
        // failure list, and no case stands in both for good
        if let Some(w) = f.wipe.as_ref().filter(|w| w.waiting(now)) {
            out.push(format!("removal waiting since {}", minute(w.requested)));
        }
        if f.wipe_missing {
            out.push(REMOVAL_MISSING.into());
        }
        return (out, false);
    }
    let settled = f.state_since.is_some_and(|s| now - s >= SETTLE_MS);
    let since = || f.state_since.map(minute).unwrap_or_default();
    match f.session_state.as_str() {
        "trust_prompt" if settled => out.push(format!("waits at a trust prompt since {}", since())),
        "auth_prompt" if settled => out.push(format!("waits for a sign-in since {}", since())),
        "exited" if settled => out.push(format!("program ended {}", since())),
        _ => {}
    }
    if let Some((kind, state, closed)) = &f.job
        && kind == "start"
        && matches!(state, JobState::Failed | JobState::Expired)
    {
        out.push(format!(
            "start failed {}",
            closed.map(minute).unwrap_or_default()
        ));
    }
    if f.session_state == "running"
        && f.state_since.is_some_and(|s| now - s >= UNREGISTERED_MS)
        && !f.account_id.is_empty()
        && f.account_readable
        && f.registered.as_deref() != Some(f.account_id.as_str())
    {
        out.push("pane not registered".into());
    }
    let from_session = !out.is_empty();
    if f.account_active == Some(false) {
        out.push("account off".into());
    }
    if f.enroll_error {
        out.push("enrolment failed".into());
    }
    if f.waker_stale {
        out.push("waker stale".into());
    }
    if f.sponsor_changed {
        out.push("sponsor changed".into());
    }
    if let Some(info) = &f.info {
        let tokens = info.get("tokens").and_then(Value::as_i64).unwrap_or(0);
        if info
            .get("attemptsAfterUse")
            .and_then(Value::as_i64)
            .unwrap_or(0)
            > 0
        {
            out.push("code retried".into());
        }
        if tokens == 0 && f.code_at.is_none_or(|c| now - c > CODE_LIFE_MS) {
            out.push("no token".into());
        }
        if tokens > 0
            && let Some(ends) = info
                .get("tokenExpires")
                .and_then(Value::as_str)
                .and_then(time::parse)
            && ends - now <= TOKEN_WARN_MS
        {
            out.push(format!("{TOKEN_ENDS}{}", time::day(ends)));
        }
    }
    if !f.assignment && !f.account_id.is_empty() {
        out.push(PROFILE_ENDED.into());
    }
    (out, from_session)
}

/// The pieces of a fleet's occasions at `now`.
pub fn fleet_pieces(fleet: &Value, now: i64) -> Vec<String> {
    match attr_str(fleet, FLEET, "state").as_str() {
        "retired" => Vec::new(),
        "requested" => {
            let at = attr_time(fleet, FLEET, "requestedAt");
            match at {
                Some(a) if now - a <= NEVER_STARTED_MS => Vec::new(),
                Some(a) => vec![format!("not started since {}", minute(a))],
                None => vec!["not started".into()],
            }
        }
        _ => attr_time(fleet, FLEET, "droneSilentSince")
            .map(|s| vec![format!("the drone does not answer since {}", minute(s))])
            .unwrap_or_default(),
    }
}

// ---------------------------------------------------------------------------------------------
// Writing one object's task

/// What a run found at one object.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Plan {
    pub ops: Vec<Value>,
    /// `attached`, `updated`, `detached`, or empty for nothing to write
    pub what: &'static str,
    /// the right `may` is asked for (`create@tasks:Task` and so on)
    pub art: &'static str,
    /// a task of another role, or one the module must not touch (parent, subtasks, recurrence)
    pub foreign: bool,
    pub blocked: bool,
}

/// The module's own task at an object, as the carrier reads it: `None` without a task part, else
/// whether it is the module's (its role) and whether it may be written (no parent, no subtasks,
/// no recurrence).
fn own_task(obj: &Value) -> Option<(bool, bool)> {
    if !has_type(obj, TASK) {
        return None;
    }
    let own = attr_str(obj, TASK, "role") == TASK_ROLE;
    let blocked = first_ref(obj, "parent").is_some()
        || !refs(obj, "subtasks").is_empty()
        || attr(obj, TASK, "recurrence").is_some();
    Some((own, blocked))
}

/// The order operations that bring an object's task in step with the wished subject (`None`: no
/// task). `assignee` is whom the task should name; `ours` the accounts the module itself puts
/// there (only one of them is replaced by the wished one, and only at agents).
pub fn plan(obj: &Value, wish: Option<&str>, assignee: Option<&str>, ours: &[String]) -> Plan {
    let id = id_of(obj);
    let mut p = Plan::default();
    match (own_task(obj), wish) {
        (None, None) => {}
        (None, Some(subject)) => {
            let mut values = Map::new();
            values.insert("subject".into(), json!(subject));
            values.insert("status".into(), json!("open"));
            values.insert("role".into(), json!(TASK_ROLE));
            for a in EMPTY_ATTRS {
                values.insert(a.into(), Value::Null);
            }
            p.ops
                .push(json!({ "op": "attach", "id": id, "type": TASK, "values": values }));
            if let Some(a) = assignee {
                p.ops.push(json!({ "op": "link", "reference": format!("{TASK}.assignees"), "from": id, "to": a }));
            }
            p.what = "attached";
            p.art = "create@tasks:Task";
        }
        (Some((false, _)), _) => p.foreign = true,
        (Some((true, true)), _) => p.blocked = true,
        (Some((true, false)), None) => {
            for e in ENDS {
                p.ops.push(json!({ "op": "unlink", "id": id, "end": e }));
            }
            p.ops
                .push(json!({ "op": "detach", "id": id, "type": TASK }));
            p.what = "detached";
            p.art = "delete@tasks:Task";
        }
        (Some((true, false)), Some(subject)) => {
            let mut set = Map::new();
            if attr_str(obj, TASK, "subject") != subject {
                set.insert("subject".into(), json!(subject));
            }
            // a task of the module that stands at `done` (an earlier state): open again
            let status = attr_str(obj, TASK, "status");
            if status == "done" || status == "cancelled" {
                set.insert("status".into(), json!("open"));
            }
            if !set.is_empty() {
                p.ops
                    .push(json!({ "op": "update", "id": id, "types": { TASK: set } }));
            }
            // one assignee the module put there, not the wished one: replaced
            let now = refs(obj, "assignees");
            if let (Some(want), [one]) = (assignee, now.as_slice())
                && one != want
                && ours.contains(one)
            {
                p.ops
                    .push(json!({ "op": "unlink", "id": id, "end": "assignees", "target": one }));
                p.ops.push(json!({ "op": "link", "reference": format!("{TASK}.assignees"), "from": id, "to": want }));
            }
            if !p.ops.is_empty() {
                p.what = "updated";
                p.art = "write@tasks:Task";
            }
        }
    }
    p
}

// ---------------------------------------------------------------------------------------------
// The runs

/// Whether the tasks module is too old for the module's tasks (it does not know `role`): the
/// query fails.
pub fn outdated(h: &dyn Host) -> bool {
    h.query(TASK, &json!({ "where": "role.exists()", "limit": 1 }))
        .is_err()
}

/// Whether the module's carrier runs this schedule: the identity of the module's generator
/// `schedule:<op>`. Any other caller (an account that called the operation itself) is not.
fn carrier_runs(h: &dyn Host, op: &str) -> bool {
    schedule_text(h, op, "identity").is_some_and(|id| id == h.me())
}

/// A text the kernel keeps of the module's generator `schedule:<op>`.
fn schedule_text(h: &dyn Host, op: &str, key: &str) -> Option<String> {
    let name = format!("schedule:{op}");
    h.generator(&json!({ "action": "list" }))
        .ok()?
        .as_array()?
        .iter()
        .find(|g| g.get("name").and_then(Value::as_str) == Some(name.as_str()))
        .and_then(|g| g.get(key).and_then(Value::as_str).map(String::from))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Idle,
    Normal,
    Single,
}

impl Phase {
    pub fn of(n: i64) -> Phase {
        match n.rem_euclid(3) {
            0 => Phase::Idle,
            1 => Phase::Normal,
            _ => Phase::Single,
        }
    }
    fn name(self) -> &'static str {
        match self {
            Phase::Idle => "idle",
            Phase::Normal => "normal",
            Phase::Single => "single",
        }
    }
}

/// The places a run writes, of `k` waiting objects: up to [`MAX_ORDERS`] from `c mod k` round,
/// or the one at `c mod k`.
pub fn chosen(phase: Phase, c: i64, k: usize) -> Vec<usize> {
    if k == 0 {
        return Vec::new();
    }
    let start = c.rem_euclid(k as i64) as usize;
    let n = match phase {
        Phase::Idle => 0,
        Phase::Normal => MAX_ORDERS.min(k),
        Phase::Single => 1,
    };
    (0..n).map(|i| (start + i) % k).collect()
}

/// The counts of a run, as its answer gives them.
#[derive(Debug, Default)]
struct Counts {
    attached: usize,
    updated: usize,
    detached: usize,
    foreign: usize,
    blocked: usize,
    denied: usize,
    deferred: usize,
}

struct Run<'a> {
    h: &'a dyn Host,
    start: i64,
    /// when the reads that decide what to write end; what is left is for writing
    reads_end: i64,
}

impl Run<'_> {
    /// Whether the run's time is up (checked before each read and each order).
    fn spent(&self) -> bool {
        self.h
            .now_ms()
            .map(|t| t - self.start >= RUN_BUDGET_MS)
            .unwrap_or(true)
    }
    /// Whether the time for reading is up.
    fn read_up(&self) -> bool {
        self.h.now_ms().map(|t| t >= self.reads_end).unwrap_or(true)
    }
}

type Fresh = Box<dyn Fn(&dyn Host, &Value) -> Plan>;

/// An object that waits for a write.
struct Waiting {
    id: String,
    /// recomputes the plan from the object read afresh, with whom it names
    fresh: Fresh,
}

fn answer(phase: Phase, c: &Counts) -> Value {
    json!({
        "phase": phase.name(), "attached": c.attached, "updated": c.updated,
        "detached": c.detached, "foreign": c.foreign, "blocked": c.blocked,
        "denied": c.denied, "deferred": c.deferred, "tasksOutdated": false,
    })
}

/// Writes the chosen waiting objects, each in an order of its own with the version it read; the
/// others wait for a later run (`deferred`). The first is written however long the reads took.
fn write(
    run: &Run,
    phase: Phase,
    cycle: i64,
    waiting: Vec<Waiting>,
    c: &mut Counts,
) -> Result<(), String> {
    let places = chosen(phase, cycle, waiting.len());
    c.deferred += waiting.len() - places.len();
    let mut written = 0;
    for (done, i) in places.iter().enumerate() {
        if done > 0 && run.spent() {
            c.deferred += places.len() - done;
            break;
        }
        match write_one(run, &waiting[*i], written > 0)? {
            Wrote::Nothing => {}
            Wrote::Foreign => c.foreign += 1,
            Wrote::Blocked => c.blocked += 1,
            Wrote::Denied => c.denied += 1,
            Wrote::TimeUp => {
                c.deferred += places.len() - done;
                break;
            }
            Wrote::Order(what) => {
                written += 1;
                match what {
                    "attached" => c.attached += 1,
                    "updated" => c.updated += 1,
                    _ => c.detached += 1,
                }
            }
        }
    }
    Ok(())
}

/// What became of one waiting object.
enum Wrote {
    Nothing,
    Foreign,
    Blocked,
    Denied,
    /// the time was up before its order
    TimeUp,
    /// an order: `attached`, `updated` or `detached`
    Order(&'static str),
}

/// Writes one waiting object: reads it afresh, plans, asks for the right and orders with the
/// version it read. `timed`: only while the run has time left.
fn write_one(run: &Run, w: &Waiting, timed: bool) -> Result<Wrote, String> {
    let Ok(obj) = run.h.get(&w.id) else {
        return Ok(Wrote::Nothing);
    };
    let p = (w.fresh)(run.h, &obj);
    if p.ops.is_empty() {
        return Ok(match (p.foreign, p.blocked) {
            (true, _) => Wrote::Foreign,
            (_, true) => Wrote::Blocked,
            _ => Wrote::Nothing,
        });
    }
    if !run.h.may(&w.id, p.art)? {
        return Ok(Wrote::Denied);
    }
    if timed && run.spent() {
        return Ok(Wrote::TimeUp);
    }
    run.h
        .order(&json!({ "ops": p.ops, "expectVersions": { w.id.as_str(): version_of(&obj) } }))?;
    Ok(Wrote::Order(p.what))
}

/// Whom an agent's task names: while an occasion of its session holds, whoever started the
/// session (kept as a text, so the account may be gone: only a person the carrier reads now is
/// linked), else the sponsor of the bound account (as the carrier reads it), else whoever bound
/// it; never an account that is switched off. And the accounts the module itself puts there,
/// switched off or not, so that such a one gives way.
fn agent_assignee(
    h: &dyn Host,
    agent: &Value,
    session: Option<&Value>,
    from_session: bool,
) -> (Option<String>, Vec<String>) {
    // an account the carrier reads, with what it reads
    let read = |id: String| h.get(&id).ok().map(|o| (id, o));
    let active = |x: &Option<(String, Value)>| {
        x.as_ref()
            .filter(|(_, o)| !deactivated(o))
            .map(|(id, _)| id.clone())
    };
    let started = session
        .map(|s| attr_str(s, SESSION, "starter"))
        .filter(|x| !x.is_empty())
        .and_then(read);
    let starter = started
        .clone()
        .filter(|(_, o)| has_type(o, "base:PersonAccount"));
    let account = first_ref(agent, "account").or_else(|| {
        session
            .map(|s| attr_str(s, SESSION, "accountId"))
            .filter(|x| !x.is_empty())
    });
    let sponsor = account
        .and_then(|a| h.get(&a).ok())
        .and_then(|a| first_ref(&a, "sponsor"))
        .and_then(read);
    let linker = Some(attr_str(agent, AGENT, "linkedBy"))
        .filter(|x| !x.is_empty())
        .and_then(read);
    let godparent = active(&sponsor).or_else(|| active(&linker));
    let want = if from_session {
        active(&starter).or(godparent)
    } else {
        godparent
    };
    // an earlier version also named a starter that is no person
    let ours = [started, sponsor, linker]
        .into_iter()
        .flatten()
        .map(|(a, _)| a)
        .collect();
    (want, ours)
}

/// Whether a session has run long enough without the registration of its agent's account: only
/// then the account is read.
fn unregistered(s: &Value, now: i64) -> bool {
    let account = attr_str(s, SESSION, "accountId");
    attr_str(s, SESSION, "state") == "running"
        && attr_time(s, SESSION, "stateSince").is_some_and(|t| now - t >= UNREGISTERED_MS)
        && !account.is_empty()
        && first_ref(s, "account").as_deref() != Some(account.as_str())
}

/// What an agent's facts are, from the agent and its session as the carrier reads them.
fn agent_facts(h: &dyn Host, agent: &Value, session: Option<&Value>, now: i64) -> AgentFacts {
    let mut f = AgentFacts {
        removing: attr_str(agent, AGENT, "state") == "removing",
        account_active: attr(agent, AGENT, "accountActive").and_then(Value::as_bool),
        enroll_error: attr(agent, AGENT, "enrollError").is_some(),
        waker_stale: attr(agent, AGENT, "wakerStale")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        sponsor_changed: attr(agent, AGENT, "sponsorChanged")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        assignment: attr(agent, AGENT, "accountAssignment").is_some(),
        code_at: attr_time(agent, AGENT, "codeAt"),
        ..AgentFacts::default()
    };
    // No attribute of the agent says since when it is being removed, and none is needed. A session
    // the carrier does not read never gets a removal: said at once. One it reads gets it at the
    // next run of `tick`, within a minute, unless that schedule rests: only then is it said, so
    // that no task comes and goes between two runs.
    f.wipe_missing = f.removing
        && match session {
            None => true,
            Some(s) => {
                job::wipe(s).is_none()
                    && schedule_text(h, "tick", "state").as_deref() == Some("resting")
            }
        };
    if let Some(s) = session {
        f.session_state = attr_str(s, SESSION, "state");
        f.state_since = attr_time(s, SESSION, "stateSince");
        f.job = job::read(s, Part::Run).map(|j| (j.kind, j.state, j.times.closed));
        f.wipe = job::wipe(s);
        f.account_id = attr_str(s, SESSION, "accountId");
        f.account_readable = unregistered(s, now) && h.get(&f.account_id).is_ok();
        f.registered = first_ref(s, "account");
    }
    f
}

/// Whether an agent's account was made by this module (and the agent is active).
fn own_account(agent: &Value) -> bool {
    attr_str(agent, AGENT, "state") == "active"
        && attr_str(agent, AGENT, "accountOrigin") == ORIGIN
        && first_ref(agent, "account").is_some()
}

/// The subject a run wishes at an agent, from its pieces and the ones it keeps: both runs give
/// the same order, else they would rewrite each other's subject.
fn agent_wish(
    fleet: &str,
    agent: &Value,
    mut pieces: Vec<String>,
    kept: Vec<String>,
) -> Option<String> {
    let at = pieces
        .iter()
        .position(|p| p == PROFILE_ENDED)
        .unwrap_or(pieces.len());
    pieces.splice(at..at, kept);
    (!pieces.is_empty()).then(|| subject(fleet, Some(&attr_str(agent, AGENT, "name")), &pieces))
}

/// The pieces of the hourly run in the subject of an agent's own task.
fn kept_pieces(agent: &Value) -> Vec<String> {
    if !has_type(agent, TASK) || attr_str(agent, TASK, "role") != TASK_ROLE {
        return Vec::new();
    }
    pieces(&attr_str(agent, TASK, "subject"))
        .unwrap_or_default()
        .into_iter()
        .filter(|p| account_piece(p))
        .collect()
}

/// What a run needs to plan an agent's task, without the reads that tell whom it names.
struct AgentWork {
    fleet: String,
    session: Option<Value>,
    pieces: Vec<String>,
    from_session: bool,
    /// keep the pieces of the hourly run
    keep: bool,
}

impl AgentWork {
    fn wish(&self, agent: &Value) -> Option<String> {
        let kept = if self.keep {
            kept_pieces(agent)
        } else {
            Vec::new()
        };
        agent_wish(&self.fleet, agent, self.pieces.clone(), kept)
    }

    /// The plan with whom the task names, from single reads of accounts.
    fn full(&self, h: &dyn Host, agent: &Value) -> Plan {
        let wish = self.wish(agent);
        if wish.is_none() || own_task(agent).is_some_and(|t| t != (true, false)) {
            return plan(agent, wish.as_deref(), None, &[]);
        }
        let (want, ours) = agent_assignee(h, agent, self.session.as_ref(), self.from_session);
        plan(agent, wish.as_deref(), want.as_deref(), &ours)
    }

    /// Whether the agent waits for a write, with as few reads as possible: accounts are read only
    /// when nothing but the one assignee of the module's task could change. `None`: that has to
    /// wait, the time for reading is up.
    fn quick(&self, run: &Run, agent: &Value) -> Option<Plan> {
        let wish = self.wish(agent);
        let p = plan(agent, wish.as_deref(), None, &[]);
        let settled = !p.ops.is_empty() || p.foreign || p.blocked;
        if settled || wish.is_none() || refs(agent, "assignees").len() != 1 {
            return Some(p);
        }
        (!run.read_up()).then(|| self.full(run.h, agent))
    }

    /// Puts the agent among those that wait for a write, if it does.
    fn enlist(self, run: &Run, agent: &Value, waiting: &mut Vec<Waiting>, c: &mut Counts) {
        match self.quick(run, agent) {
            Some(p) => push_waiting(
                waiting,
                c,
                agent,
                p,
                // read afresh: the hourly pieces as they stand now
                Box::new(move |h: &dyn Host, o: &Value| self.full(h, o)),
            ),
            None => c.deferred += 1,
        }
    }
}

/// Minutely, as the module's carrier: the tasks of every fleet and agent from the module's own
/// attributes.
pub fn sync_tasks(h: &dyn Host, _p: &Value) -> Result<Value, String> {
    if !carrier_runs(h, "syncTasks") {
        return Ok(json!({}));
    }
    let start = h.now_ms()?;
    let n = start.div_euclid(60_000);
    let phase = Phase::of(n);
    if phase == Phase::Idle {
        return Ok(json!({ "phase": "idle" }));
    }
    if outdated(h) {
        return Ok(json!({ "phase": phase.name(), "tasksOutdated": true }));
    }
    let mut run = Run {
        h,
        start,
        reads_end: start + RUN_BUDGET_MS,
    };
    let cycle = n.div_euclid(3);
    let mut c = Counts::default();
    let mut names = BTreeMap::new();
    let mut waiting: Vec<Waiting> = Vec::new();
    let fleets = query_all(h, FLEET, json!({ "references": true, "limit": 500 }))?;
    for f in &fleets {
        names.insert(id_of(f), attr_str(f, FLEET, "name"));
    }
    if run.spent() {
        return Ok(
            json!({ "phase": phase.name(), "deferred": fleets.len(), "tasksOutdated": false }),
        );
    }
    let sessions: BTreeMap<String, Value> =
        query_all(h, SESSION, json!({ "references": true, "limit": 500 }))?
            .into_iter()
            .map(|s| (id_of(&s), s))
            .collect();
    if run.spent() {
        return Ok(
            json!({ "phase": phase.name(), "deferred": fleets.len(), "tasksOutdated": false }),
        );
    }
    let mut agents = query_all(h, AGENT, json!({ "references": true, "limit": 500 }))?;
    agents.sort_by_key(id_of);
    for f in fleets {
        plan_fleet(&f, start, &mut waiting, &mut c);
    }
    // single reads take at most half of what is left; the agents that miss them wait, and each
    // run begins at another agent. Minute 30, in which the hourly run writes the agents whose
    // accounts the module made, is always an idle one here.
    let now = h.now_ms()?;
    run.reads_end = now + (start + RUN_BUDGET_MS - now) / 2;
    let m = agents.len();
    for i in 0..m {
        let a = &agents[(cycle.rem_euclid(m as i64) as usize + i) % m];
        let session = first_ref(a, "session").and_then(|s| sessions.get(&s).cloned());
        if session.as_ref().is_some_and(|s| unregistered(s, start)) && run.read_up() {
            c.deferred += 1;
            continue;
        }
        let work = plan_agent(h, a, session, &names, None, start);
        work.enlist(&run, a, &mut waiting, &mut c);
    }
    // a fixed order, so that the places of the rotation stay put
    waiting.sort_by(|a, b| a.id.cmp(&b.id));
    write(&run, phase, cycle, waiting, &mut c)?;
    Ok(answer(phase, &c))
}

/// One fleet: puts it among those that wait for a write, if its task is not in step.
fn plan_fleet(f: &Value, now: i64, waiting: &mut Vec<Waiting>, c: &mut Counts) {
    let wish = {
        let p = fleet_pieces(f, now);
        (!p.is_empty()).then(|| subject(&attr_str(f, FLEET, "name"), None, &p))
    };
    let bound = attr_str(f, FLEET, "boundBy");
    let p = plan(f, wish.as_deref(), None, &[]);
    push_waiting(
        waiting,
        c,
        f,
        p,
        Box::new(move |h: &dyn Host, o: &Value| {
            let bound = Some(bound.as_str())
                .filter(|a| !a.is_empty() && h.get(a).is_ok_and(|x| !deactivated(&x)));
            plan(o, wish.as_deref(), bound, &[])
        }),
    );
}

/// One agent: what is to be said about it now. `info`: what the kernel tells about its account
/// (the hourly run, which writes the whole subject).
fn plan_agent(
    h: &dyn Host,
    a: &Value,
    session: Option<Value>,
    names: &BTreeMap<String, String>,
    info: Option<Value>,
    now: i64,
) -> AgentWork {
    let keep = info.is_none() && own_account(a);
    let mut facts = agent_facts(h, a, session.as_ref(), now);
    facts.info = info;
    let (pieces, from_session) = agent_pieces(&facts, now);
    AgentWork {
        fleet: first_ref(a, "fleet")
            .and_then(|f| names.get(&f).cloned())
            .unwrap_or_default(),
        session,
        pieces,
        from_session,
        keep,
    }
}

fn push_waiting(waiting: &mut Vec<Waiting>, c: &mut Counts, obj: &Value, p: Plan, fresh: Fresh) {
    if p.foreign {
        c.foreign += 1;
    }
    if p.blocked {
        c.blocked += 1;
    }
    if !p.ops.is_empty() {
        waiting.push(Waiting {
            id: id_of(obj),
            fresh,
        });
    }
}

/// Hourly at minute 30, as the module's carrier: the whole subject of every active agent whose
/// account the module made, with what the kernel tells about the account (`account-info`).
pub fn sync_account_tasks(h: &dyn Host, _p: &Value) -> Result<Value, String> {
    if !carrier_runs(h, "syncAccountTasks") {
        return Ok(json!({}));
    }
    let start = h.now_ms()?;
    let n = start.div_euclid(3_600_000);
    let phase = Phase::of(n);
    if phase == Phase::Idle {
        return Ok(json!({ "phase": "idle" }));
    }
    if outdated(h) {
        return Ok(json!({ "phase": phase.name(), "tasksOutdated": true }));
    }
    let run = Run {
        h,
        start,
        reads_end: start + ACCOUNT_READS_MS,
    };
    let cycle = n.div_euclid(3);
    let mut c = Counts::default();
    let names: BTreeMap<String, String> = query_all(h, FLEET, json!({ "limit": 500 }))?
        .iter()
        .map(|f| (id_of(f), attr_str(f, FLEET, "name")))
        .collect();
    let sessions: BTreeMap<String, Value> =
        query_all(h, SESSION, json!({ "references": true, "limit": 500 }))?
            .into_iter()
            .map(|s| (id_of(&s), s))
            .collect();
    let mut agents: Vec<Value> = query_all(h, AGENT, json!({ "references": true, "limit": 500 }))?
        .into_iter()
        .filter(own_account)
        .collect();
    agents.sort_by_key(id_of);
    let m = agents.len();
    let mut waiting: Vec<Waiting> = Vec::new();
    let first = if m == 0 {
        0
    } else {
        (10 * cycle).rem_euclid(m as i64) as usize
    };
    for i in 0..m {
        if run.read_up() {
            c.deferred += m - i;
            break;
        }
        let a = &agents[(first + i) % m];
        let Some(account) = first_ref(a, "account") else {
            continue;
        };
        // without the kernel's word on the account nothing is said about it: the task stays as
        // it is until a run gets an answer
        let Ok(info) = h.account_info(&account) else {
            c.deferred += 1;
            continue;
        };
        let session = first_ref(a, "session").and_then(|s| sessions.get(&s).cloned());
        let work = plan_agent(h, a, session, &names, Some(info), start);
        work.enlist(&run, a, &mut waiting, &mut c);
    }
    waiting.sort_by(|a, b| a.id.cmp(&b.id));
    write(&run, phase, cycle, waiting, &mut c)?;
    Ok(answer(phase, &c))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_exact_pieces_of_the_hourly_run_are_kept() {
        for p in ["code retried", "no token", "token ends 2027-01-03"] {
            assert!(account_piece(p), "{p}");
        }
        for p in [
            "code retried twice",
            "no tokens",
            "token ends soon",
            "token ends 2027-01-03 or so",
            "token ends ",
            "account off",
        ] {
            assert!(!account_piece(p), "{p}");
        }
    }

    #[test]
    fn subjects_shorten_names_in_steps() {
        let long = "a".repeat(40);
        let eight: Vec<String> = [
            "waits at a trust prompt since 2026-12-20T10:15Z",
            "account off",
            "enrolment failed",
            "waker stale",
            "sponsor changed",
            "code retried",
            "token ends 2027-01-03",
            "profile ended",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let s = subject(&long, Some(&long), &eight);
        assert!(s.chars().count() <= SUBJECT_MAX, "{s}");
        assert!(s.ends_with(&eight.join("; ")));
        let two = &eight[..2];
        let s2 = subject(&long, Some(&long), two);
        assert_eq!(
            s2,
            format!("Fleet {long}, agent {long}: {}", two.join("; "))
        );
        assert_eq!(pieces(&s2).unwrap(), two.to_vec());
        assert_eq!(pieces("no head here"), None);
        assert_eq!(
            subject("build", None, &["not started".into()]),
            "Fleet build: not started"
        );
    }

    #[test]
    fn phases_and_places() {
        assert_eq!(Phase::of(0), Phase::Idle);
        assert_eq!(Phase::of(4), Phase::Normal);
        assert_eq!(Phase::of(5), Phase::Single);
        assert_eq!(chosen(Phase::Normal, 7, 30).len(), 20);
        assert_eq!(chosen(Phase::Normal, 7, 30)[0], 7);
        assert_eq!(chosen(Phase::Normal, 35, 30)[0], 5);
        assert_eq!(chosen(Phase::Single, 35, 30), vec![5]);
        assert!(chosen(Phase::Idle, 1, 3).is_empty());
        assert!(chosen(Phase::Normal, 1, 0).is_empty());
    }
}
