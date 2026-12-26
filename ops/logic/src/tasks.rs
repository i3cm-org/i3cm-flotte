// SPDX-License-Identifier: Apache-2.0
//! The module's tasks: a part `tasks:Task` with the role `flotte:fleetOperator` at an agent or a
//! fleet, while something there needs a person. Only the module's carrier writes them, only in two
//! schedules of its own (`syncTasks` minutely, `syncAccountTasks` hourly): when the tasks module
//! refuses such a write, just that one is lost. Nobody ticks such a task off; it
//! goes when what asked for it is gone.
//!
//! A task's subject has a fixed form: a head (`Fleet <fleet>, agent <agent>: ` or
//! `Fleet <fleet>: `), then one piece per occasion in a fixed order, joined by `; `. The hourly
//! run writes the whole subject of the agents whose accounts the module made (with what the
//! kernel tells about those accounts); the minutely one keeps those pieces word for word in their
//! place.
//!
//! Each run first checks that the module's carrier runs it (any other caller gets `{}`), then
//! plans every fleet and agent and writes what waits, each object in a transaction of its own
//! ([`crate::units`]): one the tasks module refuses holds up nobody else.

use std::collections::BTreeMap;

use serde_json::{Map, Value, json};

use crate::foreign;
use crate::job::{self, Part};
use crate::ops::deactivated;
use crate::rules::JobState;
use crate::units::{Notes, Objects, Run, Step, Unit, Work, first_look, look};
use crate::{
    AGENT, FLEET, Host, ORIGIN, SESSION, TASK, TASK_ROLE, attr, attr_str, attr_time, first_ref,
    has_type, id_of, query_all, refs, time, unlink_end,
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

/// Types a person may put at a task, the module's own too; each requires `tasks:Task`
/// (`@requires`). The kernel refuses an order that leaves one at an object without the task, and one
/// that deletes an object whose types the carrier has no `delete` on. The CI job `catalog` compares
/// the list with the pinned catalog.
pub const FACETS: [&str; 1] = ["tasks:Deadline"];

/// Those of them that are data of the object the task hangs at alone. A link at one of the others
/// (`parent`, `subtasks`, `occurrences`, `currentOf`) is data of the other task too, which may lie
/// where the module has no right: ending it could be refused. What becomes of them when the object is
/// deleted: see [`delete_with_task`].
const OWN_ENDS: [&str; 6] = [
    "assignees",
    "editor",
    "series",
    "current",
    "concerns",
    "escalateTo",
];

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

/// The pieces that tell of an agent's session, by what they begin with.
const SESSION_PIECES: [&str; 5] = [
    "waits at a trust prompt since ",
    "waits for a sign-in since ",
    "program ended ",
    "start failed ",
    "pane not registered",
];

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
    /// no drone has told of the fleet's sessions yet: none is registered, or it registered just now
    pub unheard: bool,
    /// what the agent's own task says of its session
    pub said: Vec<String>,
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
    // `exited` is then what the module wrote when it lost the drone, and the program may run on: nothing
    // new is said of the session, and what its task said before stands
    let unknown = f.unheard && f.session_state == "exited";
    if unknown {
        out.extend(f.said.iter().cloned());
    }
    match f.session_state.as_str() {
        _ if unknown => {}
        "trust_prompt" if settled => out.push(format!("waits at a trust prompt since {}", since())),
        "auth_prompt" if settled => out.push(format!("waits for a sign-in since {}", since())),
        "exited" if settled => out.push(format!("program ended {}", since())),
        _ => {}
    }
    if let Some((kind, state, closed)) = &f.job
        && !unknown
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
            // a drone taken off, or bound since: from then on, not from when the fleet was created
            let since = attr_time(fleet, FLEET, "waitsSince");
            let unbound = since.is_some() && first_ref(fleet, "drone").is_none();
            match since.or_else(|| attr_time(fleet, FLEET, "requestedAt")) {
                Some(a) if now - a <= NEVER_STARTED_MS => Vec::new(),
                Some(a) if unbound => vec![format!("no drone bound since {}", minute(a))],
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

/// The reference one of the [`ENDS`] belongs to: three of them are the far ends of others.
fn reference_of(end: &str) -> String {
    let declared = match end {
        "subtasks" => "parent",
        "occurrences" => "series",
        "currentOf" => "current",
        own => own,
    };
    format!("{TASK}.{declared}")
}

/// The order operations that take the task off `obj`: the ends named are unlinked, then what hangs at
/// the task goes ([`FACETS`]), then the task.
fn take_off(obj: &Value, ends: &[&str]) -> Vec<Value> {
    let id = id_of(obj);
    let unlink = |e: &&str| unlink_end(&id, &reference_of(e), e);
    let detach = |t: &str| json!({ "op": "detach", "id": id, "type": t });
    let mut ops: Vec<Value> = ends.iter().map(unlink).collect();
    ops.extend(
        FACETS
            .iter()
            .filter(|t| has_type(obj, t))
            .map(|t| detach(t)),
    );
    ops.push(detach(TASK));
    ops
}

/// The order operations that delete `obj`, with any task it carries, the module's or somebody
/// else's. Kernel 0.13.0-alpha.4 asks `delete` on every type of an object it deletes. From 0.8 on the tasks
/// module puts types of its own at a task (`tasks:Open`, `tasks:Escalation`), on which the
/// module's carrier holds no right; earlier versions do not know them, so its profile cannot name
/// them. They go with `tasks:Task`, so that is taken off first, in the same order. A task with the
/// role of another module only that module takes off, from 0.8 on (`tasks.part_reserved`).
///
/// The links with other tasks are left alone. Subtasks are parts: they go with the object. Its own
/// `parent` holds nothing up. An occurrence (`series`) or a series (`current`) elsewhere that points
/// here does, from kernel 0.13.0-beta.1 on: whoever may write that task ends it there.
pub fn delete_with_task(obj: &Value) -> Vec<Value> {
    let id = id_of(obj);
    let mut ops = if has_type(obj, TASK) {
        take_off(obj, &OWN_ENDS)
    } else {
        Vec::new()
    };
    ops.push(json!({ "op": "delete", "id": id }));
    ops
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
            p.ops = take_off(obj, &ENDS);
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
                let mut off = unlink_end(&id, &reference_of("assignees"), "assignees");
                off["target"] = json!(one);
                p.ops.push(off);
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
pub fn carrier_runs(h: &dyn Host, op: &str) -> bool {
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

/// The counts of a run, as its answer gives them.
#[derive(Debug, Default)]
struct Counts {
    attached: usize,
    updated: usize,
    detached: usize,
    foreign: usize,
    blocked: usize,
    denied: usize,
}

type Fresh = Box<dyn Fn(&dyn Host, &Value) -> Result<Plan, String>>;

/// An object that waits for a write.
struct Waiting {
    id: String,
    fleet: String,
    /// makes the whole plan anew from the object read under its lock, with whom it names
    fresh: Fresh,
}

impl Unit for Waiting {
    fn id(&self) -> &str {
        &self.id
    }
    fn fleet(&self) -> &str {
        &self.fleet
    }
}

/// What became of one waiting object: nothing, `denied`, or what the order did.
struct Outcome {
    what: &'static str,
    foreign: bool,
    blocked: bool,
}

impl Work for Counts {
    type Unit = Waiting;
    type Done = Outcome;

    fn objects(&self, w: &Waiting) -> Vec<String> {
        vec![w.id.clone()]
    }

    fn plan(
        &self,
        h: &dyn Host,
        w: &Waiting,
        now: &Objects,
    ) -> Result<Option<Step<Outcome>>, String> {
        // it came along since the run read the lists: the next run passes the object over
        if now.values().any(foreign::at) {
            return Ok(None);
        }
        let mut p = match now.get(&w.id) {
            Some(o) => (w.fresh)(h, o)?,
            None => Plan::default(),
        };
        if !p.ops.is_empty() && !h.may(&w.id, p.art)? {
            p.ops.clear();
            p.what = "denied";
        }
        Ok(Some(Step {
            ops: p.ops,
            done: Outcome {
                what: p.what,
                foreign: p.foreign,
                blocked: p.blocked,
            },
        }))
    }

    fn done(&mut self, _: &Waiting, o: Outcome, _: bool) {
        self.foreign += usize::from(o.foreign);
        self.blocked += usize::from(o.blocked);
        match o.what {
            "attached" => self.attached += 1,
            "updated" => self.updated += 1,
            "detached" => self.detached += 1,
            "denied" => self.denied += 1,
            _ => {}
        }
    }
}

/// Writes what waits, and the answer of the run.
fn write(
    mut run: Run,
    waiting: Vec<Waiting>,
    mut c: Counts,
    notes: &Notes,
) -> Result<Value, String> {
    run.finish(&mut c, waiting, notes)?;
    Ok(run.answer(json!({
        "attached": c.attached, "updated": c.updated, "detached": c.detached,
        "foreign": c.foreign, "blocked": c.blocked, "denied": c.denied, "tasksOutdated": false,
    })))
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
) -> Result<(Option<String>, Vec<String>), String> {
    // an account the carrier reads, with what it reads
    let read = |id: Option<String>| -> Result<Option<(String, Value)>, String> {
        match id.filter(|x| !x.is_empty()) {
            Some(id) => Ok(look(h, &id)?.map(|o| (id, o))),
            None => Ok(None),
        }
    };
    let active = |x: &Option<(String, Value)>| {
        x.as_ref()
            .filter(|(_, o)| !deactivated(o))
            .map(|(id, _)| id.clone())
    };
    let started = read(session.map(|s| attr_str(s, SESSION, "starter")))?;
    let starter = started
        .clone()
        .filter(|(_, o)| has_type(o, "base:PersonAccount"));
    let account =
        first_ref(agent, "account").or_else(|| session.map(|s| attr_str(s, SESSION, "accountId")));
    let sponsor = read(read(account)?.and_then(|(_, a)| first_ref(&a, "sponsor")))?;
    let linker = read(Some(attr_str(agent, AGENT, "linkedBy")))?;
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
    Ok((want, ours))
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
fn agent_facts(
    h: &dyn Host,
    agent: &Value,
    session: Option<&Value>,
    now: i64,
) -> Result<AgentFacts, String> {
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
        f.account_readable = unregistered(s, now) && look(h, &f.account_id)?.is_some();
        f.registered = first_ref(s, "account");
    }
    Ok(f)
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

/// The pieces of the subject of an agent's own task that `which` picks.
fn own_pieces(agent: &Value, which: impl Fn(&str) -> bool) -> Vec<String> {
    if !has_type(agent, TASK) || attr_str(agent, TASK, "role") != TASK_ROLE {
        return Vec::new();
    }
    pieces(&attr_str(agent, TASK, "subject"))
        .unwrap_or_default()
        .into_iter()
        .filter(|p| which(p))
        .collect()
}

/// What a run needs to plan an agent's task, without the reads that tell whom it names.
struct AgentWork {
    /// the fleet's name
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
            own_pieces(agent, account_piece)
        } else {
            Vec::new()
        };
        agent_wish(&self.fleet, agent, self.pieces.clone(), kept)
    }

    /// The plan with whom the task names, from single reads of accounts.
    fn full(&self, h: &dyn Host, agent: &Value) -> Result<Plan, String> {
        let wish = self.wish(agent);
        if wish.is_none() || own_task(agent).is_some_and(|t| t != (true, false)) {
            return Ok(plan(agent, wish.as_deref(), None, &[]));
        }
        let (want, ours) = agent_assignee(h, agent, self.session.as_ref(), self.from_session)?;
        Ok(plan(agent, wish.as_deref(), want.as_deref(), &ours))
    }

    /// Whether the agent waits for a write, with as few reads as possible: accounts are read only
    /// when nothing but the one assignee of the module's task could change. `None`: that has to
    /// wait, the time for reading is up.
    fn quick(&self, run: &mut Run, agent: &Value) -> Result<Option<Plan>, String> {
        let wish = self.wish(agent);
        let p = plan(agent, wish.as_deref(), None, &[]);
        let settled = !p.ops.is_empty() || p.foreign || p.blocked;
        if settled || wish.is_none() || refs(agent, "assignees").len() != 1 {
            return Ok(Some(p));
        }
        if !run.may_look() {
            return Ok(None);
        }
        self.full(run.h, agent).map(Some)
    }

    /// Puts the agent among those that wait for a write, if it does. `hourly`: the run asks the
    /// kernel about the account.
    fn enlist(
        self,
        run: &mut Run,
        agent: &Value,
        hourly: bool,
        waiting: &mut Vec<Waiting>,
        c: &mut Counts,
    ) {
        let (id, fleet) = (id_of(agent), first_ref(agent, "fleet").unwrap_or_default());
        match self.quick(run, agent) {
            Ok(Some(p)) => {
                let fresh = Box::new(move |h: &dyn Host, o: &Value| fresh_agent(h, o, hourly));
                push_waiting(run, waiting, c, Waiting { id, fleet, fresh }, &p);
            }
            Ok(None) => run.later(&id),
            Err(e) => run.error(&id, &fleet, &e),
        }
    }
}

/// The whole plan of an agent under its lock, from the agent `a` as it is now and from its session
/// and fleet read again; nothing of what the run read before goes in.
///
/// Session and fleet are read without a lock. Nothing is written to them, and the task states what
/// they were at a moment after the agent was locked: whoever changes the session later than that
/// changes it as if the task had been written just before, and the next minutely run follows. A
/// lock on the session would hold up the drone's claims and reports for nothing.
fn fresh_agent(h: &dyn Host, a: &Value, hourly: bool) -> Result<Plan, String> {
    // no agent of the hourly run any more: its task is the minutely run's alone
    if hourly && !own_account(a) {
        return Ok(Plan::default());
    }
    let info = match first_ref(a, "account").filter(|_| hourly) {
        Some(account) => Some(h.account_info(&account)?),
        None => None,
    };
    let read = |end: &str| match first_ref(a, end) {
        Some(id) => look(h, &id)?.map(foreign::clean).transpose(),
        None => Ok(None),
    };
    let session = read("session")?;
    let fleet = read("fleet")?;
    plan_agent(h, a, session, fleet.as_ref(), info, h.now_ms()?)?.full(h, a)
}

/// Minutely, as the module's carrier: the tasks of every fleet and agent from the module's own
/// attributes.
pub fn sync_tasks(h: &dyn Host, p: &Value) -> Result<Value, String> {
    if !carrier_runs(h, "syncTasks") {
        return Ok(json!({}));
    }
    if outdated(h) {
        return Ok(json!({ "tasksOutdated": true }));
    }
    let mut run = Run::new(h, "syncTasks", 60_000, p)?;
    let (fleets, sessions, mut agents) = lists(h)?;
    let mut c = Counts::default();
    let mut waiting: Vec<Waiting> = Vec::new();
    let unsure = foreign::unsure(&fleets, sessions.values(), &agents);
    for f in &fleets {
        if unsure.contains(&id_of(f)) {
            run.pass_over(&id_of(f));
            continue;
        }
        plan_fleet(&mut run, f, &mut waiting, &mut c);
    }
    let at = first_look(run.n, agents.len());
    agents.rotate_left(at);
    for a in &agents {
        if unsure.contains(&id_of(a)) {
            run.pass_over(&id_of(a));
            continue;
        }
        let session = first_ref(a, "session").and_then(|s| sessions.get(&s).cloned());
        let reads = session.as_ref().is_some_and(|s| unregistered(s, run.start));
        if reads && !run.may_look() {
            run.later(&id_of(a));
            continue;
        }
        match plan_agent(h, a, session, fleet_of(a, &fleets), None, run.start) {
            Ok(work) => work.enlist(&mut run, a, false, &mut waiting, &mut c),
            Err(e) => run.error(&id_of(a), &first_ref(a, "fleet").unwrap_or_default(), &e),
        }
    }
    let mut objects = members(&agents);
    objects.extend(fleets.iter().map(|f| (id_of(f), id_of(f))));
    write(run, waiting, c, &Notes::new(&fleets, objects))
}

/// All fleets, sessions (by id) and agents (in the order of their ids), read to the end.
type Lists = (Vec<Value>, BTreeMap<String, Value>, Vec<Value>);

fn lists(h: &dyn Host) -> Result<Lists, String> {
    let all = |t: &str| query_all(h, t, json!({ "references": true, "limit": 500 }));
    let fleets = all(FLEET)?;
    let sessions = all(SESSION)?.into_iter().map(|s| (id_of(&s), s)).collect();
    let mut agents = all(AGENT)?;
    agents.sort_by_key(id_of);
    Ok((fleets, sessions, agents))
}

/// The agents a schedule looks at, each with its fleet.
fn members(agents: &[Value]) -> BTreeMap<String, String> {
    agents
        .iter()
        .map(|a| (id_of(a), first_ref(a, "fleet").unwrap_or_default()))
        .collect()
}

/// The fleet of an agent among those read.
fn fleet_of<'a>(agent: &Value, fleets: &'a [Value]) -> Option<&'a Value> {
    let id = first_ref(agent, "fleet")?;
    fleets.iter().find(|f| id_of(f) == id)
}

/// Whether no drone can have told of the sessions of a fleet: none is registered, or it registered less
/// than a minute ago.
fn unheard(fleet: &Value, now: i64) -> bool {
    attr_str(fleet, FLEET, "state") == "requested"
        || attr_time(fleet, FLEET, "startedAt").is_some_and(|t| now - t < SETTLE_MS)
}

/// One fleet: puts it among those that wait for a write, if its task is not in step.
fn plan_fleet(run: &mut Run, f: &Value, waiting: &mut Vec<Waiting>, c: &mut Counts) {
    let wish = |f: &Value, now: i64| {
        let p = fleet_pieces(f, now);
        (!p.is_empty()).then(|| subject(&attr_str(f, FLEET, "name"), None, &p))
    };
    let p = plan(f, wish(f, run.start).as_deref(), None, &[]);
    let fresh = move |h: &dyn Host, o: &Value| {
        let bound = Some(attr_str(o, FLEET, "boundBy")).filter(|a| !a.is_empty());
        let bound = match bound {
            Some(a) => look(h, &a)?.filter(|x| !deactivated(x)).map(|_| a),
            None => None,
        };
        let wish = wish(o, h.now_ms()?);
        Ok(plan(o, wish.as_deref(), bound.as_deref(), &[]))
    };
    let w = Waiting {
        id: id_of(f),
        fleet: id_of(f),
        fresh: Box::new(fresh),
    };
    push_waiting(run, waiting, c, w, &p);
}

/// One agent: what is to be said about it now. `info`: what the kernel tells about its account
/// (the hourly run, which writes the whole subject).
fn plan_agent(
    h: &dyn Host,
    a: &Value,
    session: Option<Value>,
    fleet: Option<&Value>,
    info: Option<Value>,
    now: i64,
) -> Result<AgentWork, String> {
    let keep = info.is_none() && own_account(a);
    let mut facts = agent_facts(h, a, session.as_ref(), now)?;
    facts.info = info;
    facts.unheard = fleet.is_some_and(|f| unheard(f, now));
    facts.said = own_pieces(a, |p| SESSION_PIECES.iter().any(|s| p.starts_with(s)));
    let (pieces, from_session) = agent_pieces(&facts, now);
    Ok(AgentWork {
        fleet: fleet
            .map(|f| attr_str(f, FLEET, "name"))
            .unwrap_or_default(),
        session,
        pieces,
        from_session,
        keep,
    })
}

/// Counts what the first look found at an object, and puts it among those that wait for a write.
fn push_waiting(run: &mut Run, waiting: &mut Vec<Waiting>, c: &mut Counts, w: Waiting, p: &Plan) {
    if !p.ops.is_empty() {
        waiting.push(w);
        return;
    }
    c.foreign += usize::from(p.foreign);
    c.blocked += usize::from(p.blocked);
    run.fine(&w.id);
}

/// Hourly at minute 30, as the module's carrier: the whole subject of every active agent whose
/// account the module made, with what the kernel tells about the account (`account-info`).
pub fn sync_account_tasks(h: &dyn Host, p: &Value) -> Result<Value, String> {
    if !carrier_runs(h, "syncAccountTasks") {
        return Ok(json!({}));
    }
    if outdated(h) {
        return Ok(json!({ "tasksOutdated": true }));
    }
    let mut run = Run::new(h, "syncAccountTasks", 3_600_000, p)?;
    let (fleets, sessions, mut agents) = lists(h)?;
    let unsure = foreign::unsure(&fleets, sessions.values(), &agents);
    agents.retain(|a| own_account(a) || unsure.contains(&id_of(a)));
    let mut c = Counts::default();
    let mut waiting: Vec<Waiting> = Vec::new();
    let at = first_look(run.n, agents.len());
    agents.rotate_left(at);
    for a in &agents {
        if unsure.contains(&id_of(a)) {
            run.pass_over(&id_of(a));
            continue;
        }
        if !run.may_look() {
            run.later(&id_of(a));
            continue;
        }
        let session = first_ref(a, "session").and_then(|s| sessions.get(&s).cloned());
        // without the kernel's word on the account nothing is said about it: the task stays as
        // it is until a run gets an answer
        let work = h
            .account_info(&first_ref(a, "account").unwrap_or_default())
            .and_then(|info| {
                plan_agent(h, a, session, fleet_of(a, &fleets), Some(info), run.start)
            });
        match work {
            Ok(work) => work.enlist(&mut run, a, true, &mut waiting, &mut c),
            Err(e) => run.error(&id_of(a), &first_ref(a, "fleet").unwrap_or_default(), &e),
        }
    }
    let objects = members(&agents);
    write(run, waiting, c, &Notes::new(&fleets, objects))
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
}
