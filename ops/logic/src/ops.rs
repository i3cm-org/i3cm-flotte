// SPDX-License-Identifier: Apache-2.0
//! The operations. Each takes the caller's handle (`caller`, the kernel's identity of the
//! request) and, where it writes, the carrier's handle (`sys`). Every operation checks who asks
//! with the kernel (`get`, `may`) before it writes as the carrier; nothing of the drone's reports
//! is trusted without a check.

use serde_json::{Map, Value, json};

use crate::blockers;
use crate::foreign;
use crate::job::{self, Job, Part};
use crate::rules::{self, Fetch, JobState, Report, Standing};
use crate::tasks::delete_with_task;
use crate::units::{self, Notes, Objects, Run, Step, Unit, Work, first_look, look};
use crate::{
    ACCOUNTS_ROOM, ADMIN_RIGHT, AGENT, AGENT_PROFILE, CODE_MINUTES, DRONE, DRONE_RIGHT, FLEET,
    Host, JOB, MARKERS, MODULE_ORIGIN_PREFIX, MODULE_ROOM, OPERATOR, ORIGIN, PANE_OWNER,
    PANE_VIEWER, PANE_WRITER, SCREEN, SCREEN_JOB, SCREEN_TEXT, SESSION, SHARE_RIGHT, START_RIGHT,
    TASK, WIPE_FAILURE, WIPE_JOB, all_ends, attr, attr_i64, attr_list, attr_str, attr_time, denied,
    error, error_id, first_ref, has_type, id_of, query_all, refs, rooms_of, screen, time, unlink,
    version_of,
};

#[cfg(test)]
pub(crate) mod overview_before;

// ---------------------------------------------------------------------------------------------
// Parameters and small helpers

fn bad_parameters(what: &str, hint: &str) -> String {
    error(
        "flotte.bad_parameters",
        400,
        "a parameter is missing or malformed",
        hint,
        json!({ "parameter": what }),
    )
}

fn param<'a>(p: &'a Value, k: &str) -> Result<&'a str, String> {
    p.get(k)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| bad_parameters(k, &format!("Give `{k}` as a non-empty string.")))
}

fn opt_str<'a>(p: &'a Value, k: &str) -> Result<Option<&'a str>, String> {
    match p.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s)),
        Some(_) => Err(bad_parameters(k, &format!("Give `{k}` as a string."))),
    }
}

fn now(h: &dyn Host) -> Result<i64, String> {
    h.now_ms()
}

pub(crate) fn module_room(sys: &dyn Host) -> Result<String, String> {
    sys.rooms()?
        .get(MODULE_ROOM)
        .and_then(Value::as_str)
        .map(String::from)
        .ok_or_else(|| inconsistent("module room", MODULE_ROOM, &[]))
}

fn inconsistent(what: &str, id: &str, found: &[String]) -> String {
    error(
        "flotte.inconsistent",
        409,
        "the rooms or objects of the module are not as the module built them",
        "Ask a tenant administrator to undo changes made by hand; params name the object.",
        json!({ "what": what, "id": id, "found": found }),
    )
}

fn only_room(obj: &Value) -> Result<String, String> {
    let r = rooms_of(obj);
    match r.as_slice() {
        [one] => Ok(one.clone()),
        _ => Err(inconsistent("room", &id_of(obj), &r)),
    }
}

/// The object as the caller reads it; `rights.denied` when it cannot.
fn readable(caller: &dyn Host, id: &str, t: &str) -> Result<Value, String> {
    match caller.get(id) {
        Ok(o) if has_type(&o, t) => Ok(o),
        _ => Err(denied(t)),
    }
}

/// Whether an error says that an object is not there or not as the module built it, and not that
/// the kernel could not do what was asked now (a conflict, a time limit): only the first kind may be
/// passed over.
fn not_there(e: &str) -> bool {
    matches!(
        error_id(e).as_str(),
        "object.not_found"
            | "object.bad_id"
            | "rights.denied"
            | "flotte.inconsistent"
            | "flotte.foreign_type"
    )
}

/// The object as the carrier reads it, of the given type, for what it points to: one that carries a
/// type of another module is refused ([`foreign::foreign_type`]).
fn object(sys: &dyn Host, id: &str, t: &str) -> Result<Value, String> {
    part(sys, id, t).and_then(foreign::clean)
}

/// The object as the carrier reads it, of the given type, for its attributes alone; an error of the
/// kernel that says nothing about the object is passed on as it is.
fn part(sys: &dyn Host, id: &str, t: &str) -> Result<Value, String> {
    match sys.get(id) {
        Ok(o) if has_type(&o, t) => Ok(o),
        Err(e) if !not_there(&e) => Err(e),
        _ => Err(denied(t)),
    }
}

/// Whether the caller holds the marker right at `room` (a profile with `create` on the marker).
fn holds(caller: &dyn Host, room: &str, marker: &str) -> Result<bool, String> {
    caller.may(room, &format!("create@{marker}"))
}

/// Whether the caller may start an agent's session, stop it, or pass its pane on. `at` is the
/// agent's room, as the operations know it through the carrier, or the session itself: asked on an
/// object, the kernel decides for the room the object lies in, without telling it. The rooms in an
/// answer to the caller are no base for this: the kernel leaves out those the caller does not read.
fn may_start(caller: &dyn Host, at: &str) -> Result<bool, String> {
    holds(caller, at, START_RIGHT)
}

fn may_share(caller: &dyn Host, at: &str) -> Result<bool, String> {
    holds(caller, at, SHARE_RIGHT)
}

fn may_stop(caller: &dyn Host, at: &str) -> Result<bool, String> {
    Ok(may_start(caller, at)? || may_share(caller, at)?)
}

/// An agent account another module made never starts a session: the kernel would refuse it the pane
/// profile anyway (only its sponsor's own request assigns it one).
fn never_starts(account: &Value) -> bool {
    account_kind(account) == AccountKind::Agent && foreign_origin(&origin_of(account))
}

/// What the caller's own account keeps it from, whatever rights it holds. Every account reads its own
/// login parts; should one not, nothing is offered to it.
#[derive(Clone, Copy)]
struct Own {
    /// it can call the operations for people only (`humanOnly`)
    person: bool,
    /// it can start a session
    starts: bool,
}

fn own_account(caller: &dyn Host) -> Own {
    let me = caller.get(&caller.me());
    Own {
        person: me
            .as_ref()
            .is_ok_and(|a| account_kind(a) == AccountKind::Person),
        starts: me.is_ok_and(|a| !never_starts(&a)),
    }
}

fn require(caller: &dyn Host, room: &str, marker: &str) -> Result<(), String> {
    if holds(caller, room, marker)? {
        Ok(())
    } else {
        Err(denied(marker))
    }
}

/// Order operations that assign `profile` (`<module>:<name>`) to `holder` at `room`. The kernel
/// keeps the profile's name in the assignment's attribute `profile` (required); the assignment's
/// one reference is `holder`.
fn assignment_ops(local: &str, profile: &str, holder: &str, room: &str) -> Vec<Value> {
    vec![
        json!({ "op": "create", "ref": local, "room": room, "types": { "base:Assignment": { "profile": profile } } }),
        json!({ "op": "link", "reference": "base:Assignment.holder", "from": local, "to": holder }),
    ]
}

/// Creates one assignment and answers its id. It belongs to the operation's open order: a refusal
/// aborts the whole operation, and an error later takes the assignment back with everything else.
fn assign(sys: &dyn Host, profile: &str, holder: &str, room: &str) -> Result<String, String> {
    let r = sys.order(&json!(assignment_ops("asg", profile, holder, room)))?;
    r.get("asg")
        .and_then(Value::as_str)
        .map(String::from)
        .ok_or_else(|| inconsistent("assignment", holder, &[]))
}

/// Any attribute of any part (the base's account attributes lie in the part of `base:Account`).
fn any_attr<'a>(obj: &'a Value, name: &str) -> Option<&'a Value> {
    obj.get("parts")?
        .as_array()?
        .iter()
        .find_map(|p| p.get("attributes")?.get(name))
        .filter(|v| !v.is_null())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AccountKind {
    Person,
    Agent,
    Drone,
    Other,
}

fn account_kind(obj: &Value) -> AccountKind {
    if has_type(obj, "base:DroneAccount") {
        AccountKind::Drone
    } else if has_type(obj, "base:PersonAccount") {
        AccountKind::Person
    } else if has_type(obj, "base:AgentAccount") {
        AccountKind::Agent
    } else {
        AccountKind::Other
    }
}

pub(crate) fn deactivated(obj: &Value) -> bool {
    any_attr(obj, "deactivated")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// `origin` of an account as the carrier reads it (`module:<name>`), empty for an account a tenant
/// administrator made.
fn origin_of(obj: &Value) -> String {
    any_attr(obj, "origin")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// Whether `origin` names another module than this one.
pub fn foreign_origin(origin: &str) -> bool {
    origin.starts_with(MODULE_ORIGIN_PREFIX) && origin != ORIGIN
}

/// The way the drone redeems a code for an account of this origin: at the messaging module's
/// gateway for its own accounts, at the kernel for every other.
pub fn redeem_via(origin: &str) -> &'static str {
    if origin == "module:a2a" {
        "gateway"
    } else {
        "kernel"
    }
}

/// A parameter check of the operations of agent accounts and codes (status 422).
fn bad_value(what: &str, hint: &str, reason: Option<&str>) -> String {
    let mut params = json!({ "parameter": what });
    if let Some(r) = reason {
        params["reason"] = json!(r);
    }
    error(
        "flotte.bad_parameters",
        422,
        "a parameter is missing or malformed",
        hint,
        params,
    )
}

/// An optional id parameter in the form of a UUID.
fn opt_uuid<'a>(p: &'a Value, k: &str) -> Result<Option<&'a str>, String> {
    match p.get(k) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) if rules::uuid_ok(s) => Ok(Some(s)),
        Some(_) => Err(bad_value(k, &format!("Give `{k}` as an id (UUID)."), None)),
    }
}

/// The assignments at a room whose profile is not of this module: only whoever made one, or a
/// tenant administrator, ends it, and the room cannot be deleted before.
fn foreign_assignments_at(sys: &dyn Host, room: &str) -> Result<Vec<String>, String> {
    Ok(query_all(sys, "base:Assignment", json!({ "limit": 500 }))?
        .iter()
        .filter(|a| rooms_of(a).iter().any(|r| r == room))
        .filter(|a| !attr_str(a, "base:Assignment", "profile").starts_with("flotte:"))
        .map(id_of)
        .collect())
}

/// The ids of every assignment of `flotte:agent` at a room, whoever holds it.
fn agent_assignments_at(sys: &dyn Host, room: &str) -> Result<Vec<String>, String> {
    Ok(query_all(
        sys,
        "base:Assignment",
        json!({ "where": format!("profile = '{AGENT_PROFILE}'"), "limit": 500 }),
    )?
    .iter()
    .filter(|a| rooms_of(a).iter().any(|r| r == room))
    .map(id_of)
    .collect())
}

fn enroll_pending(agent_id: &str, session: &str, j: &Job) -> String {
    error(
        "flotte.enroll_pending",
        409,
        "a code is being redeemed for the agent",
        "Wait until the job has finished; it ends at the latest when the drone times out.",
        json!({ "agent": agent_id, "job": session, "seq": j.seq }),
    )
}

/// 409 `flotte.job_pending`: another job of the session is under way, with its kind and the
/// seconds until it ends at the latest.
fn job_pending(session: &str, j: &Job, until: i64, now: i64) -> String {
    let after = rules::retry_after(until, now);
    error(
        "flotte.job_pending",
        409,
        "another job of the session is under way",
        &format!(
            "Try again in about {after} seconds, once the job `{}` has ended.",
            j.kind
        ),
        json!({ "job": session, "seq": j.seq, "kind": j.kind, "retryAfter": after }),
    )
}

/// What a new job of `kind` does with the session's job part.
enum Over {
    /// write the new job
    Write,
    /// the job under way already does what is asked: answer it, write nothing
    Same(Job),
}

/// Whether a new job of `kind` may overwrite the job part of the session at `now`: an ended job
/// is overwritten; a running one blocks, except that a stop displaces a start or an input; an
/// enrolment that hovers (unknown, its redemption may still run) blocks start, input and stop, not
/// a new delivery.
fn over_run(ctx: &Ctx, kind: &str, now: i64) -> Result<Over, String> {
    let Some(j) = job::read(&ctx.session, Part::Run) else {
        return Ok(Over::Write);
    };
    let sid = ctx.session_id.as_str();
    match j.standing(now) {
        Standing::Ended => Ok(Over::Write),
        Standing::Hovering(until) => match kind {
            "enroll" => Ok(Over::Write),
            _ => Err(job_pending(sid, &j, until, now)),
        },
        Standing::Running(until) => match (kind, j.kind.as_str()) {
            ("keys", "keys") => Err(input_pending(sid, &j)),
            ("enroll", "enroll") => Err(enroll_pending(&ctx.agent_id, sid, &j)),
            ("stop", "start" | "keys") => Ok(Over::Write),
            ("stop", "stop") => Ok(Over::Same(j)),
            _ => Err(job_pending(sid, &j, until, now)),
        },
    }
}

fn input_pending(session: &str, j: &Job) -> String {
    error(
        "flotte.input_pending",
        409,
        "an earlier input to this pane is not finished",
        "Wait until it is done or has expired (30 seconds).",
        json!({ "job": session, "seq": j.seq }),
    )
}

/// Order operations that write a new job into a part of the agent's session, with the session's
/// pane; and the job's number.
fn write_job(
    ctx: &Ctx,
    part: Part,
    kind: &str,
    requested_by: &str,
    now: i64,
    extra: Map<String, Value>,
) -> (Vec<Value>, i64) {
    job::write(
        &ctx.session_id,
        &ctx.session,
        part,
        kind,
        requested_by,
        now,
        extra,
    )
}

/// Writes an order that touches a job part, with the version of the session it was decided on:
/// when another job came in between, the kernel refuses it (`version.changed`) and nothing is
/// overwritten unseen.
fn order_at_session(sys: &dyn Host, ctx: &Ctx, ops: &[Value]) -> Result<Value, String> {
    order_at(sys, &ctx.session, ops)
}

/// Writes an order decided on what `read` said, with the version it was read in: when someone else
/// wrote that object in between, the kernel refuses (`version.changed`) and ends the whole
/// operation. The kernel compares versions only of objects the order changes, one operation after
/// the other, so the first of `ops` changes `read`; and only the first order of an operation that
/// changes an object can expect a version of it, since that changes with the order itself.
fn order_at(sys: &dyn Host, read: &Value, ops: &[Value]) -> Result<Value, String> {
    sys.order(&json!({
        "ops": ops,
        "expectVersions": { id_of(read): version_of(read) },
    }))
}

/// Lets only one operation at a time go on from here to its end: for a rule no single object of the
/// module carries (a drone serves one fleet, an account one agent; the carrier does not write
/// accounts, so it cannot hold them). It holds the module's oldest fleet, whatever its state: none
/// is ever deleted, and a new one is never the oldest. What the rule rests on is read after this.
fn one_at_a_time(sys: &dyn Host) -> Result<(), String> {
    let fleets = query_all(sys, FLEET, json!({ "limit": 500 }))?;
    let oldest = fleets
        .iter()
        .map(|f| (attr_time(f, FLEET, "requestedAt"), id_of(f)))
        .min();
    match oldest {
        Some((_, id)) => sys.order(&json!([{ "op": "hold", "id": id }])).map(|_| ()),
        None => Ok(()),
    }
}

/// The update that empties `droneSilentSince` of the fleet, when it is set: the drone answered.
fn drone_heard(ctx: &Ctx) -> Option<Value> {
    attr(&ctx.fleet, FLEET, "droneSilentSince")
        .is_some()
        .then(|| update(&ctx.fleet_id, FLEET, json!({ "droneSilentSince": null })))
}

// ---------------------------------------------------------------------------------------------
// Pane rights recorded on the session

/// One assignment the module made at an agent's room: `owner`, `write` or `read`, the account
/// and the assignment's id, kept on the session as `<mode>:<account>:<assignment>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Holder {
    pub mode: String,
    pub account: String,
    pub assignment: String,
}

pub fn holders(session: &Value) -> Vec<Holder> {
    attr_list(session, SESSION, "holders")
        .iter()
        .filter_map(|h| {
            let mut it = h.splitn(3, ':');
            Some(Holder {
                mode: it.next()?.into(),
                account: it.next()?.into(),
                assignment: it.next()?.into(),
            })
        })
        .collect()
}

fn holder_strings(hs: &[Holder]) -> Vec<String> {
    hs.iter()
        .map(|h| format!("{}:{}:{}", h.mode, h.account, h.assignment))
        .collect()
}

/// Order operations that end the given assignments (those that still exist).
fn end_assignments(sys: &dyn Host, hs: &[Holder]) -> Vec<Value> {
    hs.iter()
        .filter(|h| sys.get(&h.assignment).is_ok())
        .map(|h| json!({ "op": "delete", "id": h.assignment }))
        .collect()
}

const PANE_PROFILES: [&str; 3] = [PANE_OWNER, PANE_WRITER, PANE_VIEWER];

/// An assignment as the kernel has it, whatever the module's objects say of it.
#[derive(Debug, Clone)]
struct PaneRight {
    profile: String,
    rooms: Vec<String>,
    holder: Holder,
    /// The kernel alone writes it: `module:<name>` for one a module made, `agentCopy`,
    /// `rule:<module>:<rule>`, or empty for one someone made by hand
    origin: String,
}

impl PaneRight {
    /// Made by this module.
    fn ours(&self) -> bool {
        self.origin == ORIGIN
    }
    fn by_hand(&self) -> bool {
        self.origin.is_empty()
    }
}

/// Every assignment of the three pane profiles that `h` reads.
fn pane_rights(h: &dyn Host) -> Result<Vec<PaneRight>, String> {
    rights_with(h, &PANE_PROFILES)
}

/// Every assignment of these profiles that `h` reads.
fn rights_with(h: &dyn Host, profiles: &[&str]) -> Result<Vec<PaneRight>, String> {
    let filter = format!("profile in ('{}')", profiles.join("', '"));
    Ok(query_all(
        h,
        "base:Assignment",
        json!({ "where": filter, "references": true, "limit": 500 }),
    )?
    .iter()
    .map(|a| {
        let of = |k: &str| attr_str(a, "base:Assignment", k);
        let profile = of("profile");
        let mode = match profile.as_str() {
            PANE_OWNER => "owner",
            PANE_WRITER => "write",
            PANE_VIEWER => "read",
            _ => "",
        };
        PaneRight {
            profile,
            rooms: rooms_of(a),
            holder: Holder {
                mode: mode.into(),
                // beside a type of another module the end may be that type's: nobody known
                account: first_ref(a, "holder")
                    .filter(|_| has_only_its_type(a))
                    .unwrap_or_default(),
                assignment: id_of(a),
            },
            origin: of("origin"),
        }
    })
    .collect())
}

/// Whether an assignment carries no type but its own.
fn has_only_its_type(a: &Value) -> bool {
    a.get("types")
        .and_then(Value::as_array)
        .is_none_or(|t| t.len() <= 1)
}

/// Whether `account` holds the assignment, as far as that can be told ([`has_only_its_type`]).
fn held_by(a: &Value, account: &str) -> bool {
    has_only_its_type(a) && refs(a, "holder").iter().any(|h| h == account)
}

/// Of `rights`, those that act at the session but are not among its `holders`.
fn unrecorded<'a>(rights: &'a [PaneRight], session: &Value) -> Vec<&'a PaneRight> {
    let (rooms, known) = (rooms_of(session), holders(session));
    rights
        .iter()
        .filter(|r| PANE_PROFILES.contains(&r.profile.as_str()))
        .filter(|r| r.rooms.iter().any(|x| rooms.contains(x)))
        .filter(|r| !known.iter().any(|h| h.assignment == r.holder.assignment))
        .collect()
}

/// The assignments the module made at the session's room that `holders` does not name, of one
/// account or of all: versions before 0.8.0 could leave some. Nothing else would end them.
fn strays(rights: &[PaneRight], session: &Value, account: Option<&str>) -> Vec<Holder> {
    unrecorded(rights, session)
        .into_iter()
        .filter(|r| r.ours() && account.is_none_or(|a| a == r.holder.account))
        .map(|r| r.holder.clone())
        .collect()
}

/// The assignments of `profile` the module made in `rooms` that act for another account than the one
/// bound. `bound`: what the module's objects say of that account; `kept`: the id of its assignment,
/// which counts too, since the carrier may be unable to read the account. Of an assignment whose
/// account it cannot read only `kept` tells whether it is the bound one; without `kept` it stays.
fn displaced(
    rights: &[PaneRight],
    profile: &str,
    rooms: &[String],
    bound: &[String],
    kept: &str,
) -> Vec<Holder> {
    rights
        .iter()
        .filter(|r| r.ours() && r.profile == profile)
        .filter(|r| r.rooms.iter().any(|x| rooms.contains(x)))
        .filter(|r| match r.holder.account.as_str() {
            "" => !kept.is_empty(),
            account => !bound.iter().any(|b| b == account),
        })
        .filter(|r| r.holder.assignment != kept)
        .map(|r| r.holder.clone())
        .collect()
}

/// At the agent's room: `flotte:agent` of an account that is not the agent's; none while its removal
/// waits, as they end with the room.
fn displaced_accounts(rights: &[PaneRight], agent: &Value, session: &Value) -> Vec<Holder> {
    if job::wipe(session).is_some() {
        return Vec::new();
    }
    let mut bound = refs(agent, "account");
    let copy = attr_str(session, SESSION, "accountId");
    if !copy.is_empty() {
        bound.push(copy);
    }
    let kept = attr_str(agent, AGENT, "accountAssignment");
    displaced(rights, AGENT_PROFILE, &rooms_of(session), &bound, &kept)
}

/// At the fleet's room: `flotte:drone` of a drone that is not the fleet's; a retired fleet has none.
fn displaced_drones(rights: &[PaneRight], fleet: &Value) -> Vec<Holder> {
    let (mut bound, mut kept) = (Vec::new(), String::new());
    if attr_str(fleet, FLEET, "state") != "retired" {
        bound = refs(fleet, "drone");
        kept = attr_str(fleet, FLEET, "droneAssignment");
    }
    displaced(rights, DRONE, &rooms_of(fleet), &bound, &kept)
}

// ---------------------------------------------------------------------------------------------
// Context of an agent: its fleet, rooms, session and screen

pub struct Ctx {
    pub fleet: Value,
    pub fleet_id: String,
    pub fleet_room: String,
    pub agent: Value,
    pub agent_id: String,
    pub agent_room: String,
    pub session: Value,
    pub session_id: String,
    pub screen_id: Option<String>,
}

impl Ctx {
    fn session_state(&self) -> String {
        attr_str(&self.session, SESSION, "state")
    }
    fn drone(&self) -> Option<String> {
        first_ref(&self.fleet, "drone")
    }
}

pub fn ctx_of_agent(sys: &dyn Host, agent_id: &str) -> Result<Ctx, String> {
    let agent = object(sys, agent_id, AGENT)?;
    let fleet_id = first_ref(&agent, "fleet")
        .ok_or_else(|| inconsistent("agent without fleet", agent_id, &[]))?;
    let fleet = object(sys, &fleet_id, FLEET)?;
    let session_id = first_ref(&agent, "session")
        .ok_or_else(|| inconsistent("agent without session", agent_id, &[]))?;
    let session = object(sys, &session_id, SESSION)?;
    foreign::account_of(sys, &agent, &session)?;
    Ok(Ctx {
        fleet_room: only_room(&fleet)?,
        agent_room: only_room(&session)?,
        screen_id: first_ref(&session, "screen"),
        fleet,
        fleet_id,
        agent,
        agent_id: agent_id.into(),
        session,
        session_id,
    })
}

pub fn ctx_of_session(sys: &dyn Host, session_id: &str) -> Result<Ctx, String> {
    let session = object(sys, session_id, SESSION)?;
    let agent_id = first_ref(&session, "agent")
        .ok_or_else(|| inconsistent("session without agent", session_id, &[]))?;
    ctx_of_agent(sys, &agent_id)
}

/// The drone's checks: the caller is the drone bound to the object's fleet and holds the drone's
/// profile at the fleet's room. A drone of another fleet cannot read the object at all.
fn drone_ctx(caller: &dyn Host, sys: &dyn Host, ctx: Ctx) -> Result<Ctx, String> {
    if ctx.drone().as_deref() != Some(caller.me().as_str())
        || !holds(caller, &ctx.fleet_room, DRONE_RIGHT)?
    {
        return Err(denied("flotte:drone"));
    }
    let _ = sys;
    Ok(ctx)
}

fn created(r: &Value, local: &str) -> String {
    r.get(local)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

fn update(id: &str, t: &str, attrs: Value) -> Value {
    json!({ "op": "update", "id": id, "types": { t: attrs } })
}

// ---------------------------------------------------------------------------------------------
// Fleets

pub fn create_fleet(caller: &dyn Host, sys: &dyn Host, p: &Value) -> Result<Value, String> {
    let name = param(p, "name")?;
    if !rules::name_ok(name) {
        return Err(error(
            "flotte.bad_name",
            400,
            "a name is 1 to 40 characters of a-z, 0-9 and -, starting with a letter or digit",
            "Choose a name such as `team-a`.",
            json!({ "name": name }),
        ));
    }
    let max = match p.get("maxAgents") {
        None | Some(Value::Null) => rules::DEFAULT_MAX_AGENTS,
        Some(v) => v
            .as_i64()
            .filter(|n| (1..=rules::MAX_AGENTS_LIMIT).contains(n))
            .ok_or_else(|| bad_parameters("maxAgents", "Give a number from 1 to 20."))?,
    };
    let room = module_room(sys)?;
    require(caller, &room, ADMIN_RIGHT)?;
    let t = now(sys)?;
    let taken = sys.query(FLEET, &json!({ "equals": { "name": name } }))?;
    if taken.as_array().is_some_and(|a| !a.is_empty()) {
        return Err(error(
            "flotte.name_taken",
            409,
            "a fleet of this name exists",
            "Choose another name.",
            json!({ "name": name }),
        ));
    }
    let mut ops = vec![
        json!({ "op": "create", "ref": "room", "room": room, "types": { "base:Room": { "name": name } } }),
        json!({ "op": "create", "ref": "fleet", "room": "room", "types": { FLEET: { "name": name, "state": "requested", "maxAgents": max, "profiles": [], "requestedAt": time::iso(t) } } }),
    ];
    ops.extend(assignment_ops("operator", OPERATOR, &caller.me(), "room"));
    // the agent accounts the module makes for the fleet lie in a room of their own: the kernel
    // never deletes an account, and the agent's room must stay deletable
    ops.push(json!({ "op": "create", "ref": "accounts", "room": "room", "types": { "base:Room": { "name": ACCOUNTS_ROOM } } }));
    let r = sys.order(&json!(ops))?;
    let (fleet, accounts) = (created(&r, "fleet"), created(&r, "accounts"));
    sys.order(&json!([update(
        &fleet,
        FLEET,
        json!({ "accountsRoom": accounts })
    )]))?;
    Ok(
        json!({ "fleet": fleet, "room": created(&r, "room"), "accounts": accounts, "state": "requested" }),
    )
}

/// The room `_accounts` of the agent's fleet; created now for a fleet made before it existed.
fn accounts_room(sys: &dyn Host, ctx: &Ctx) -> Result<String, String> {
    let known = attr_str(&ctx.fleet, FLEET, "accountsRoom");
    if !known.is_empty() && sys.get(&known).is_ok() {
        return Ok(known);
    }
    let r = sys.order(&json!([
        { "op": "create", "ref": "accounts", "room": ctx.fleet_room, "types": { "base:Room": { "name": ACCOUNTS_ROOM } } },
    ]))?;
    let accounts = created(&r, "accounts");
    order_at(
        sys,
        &ctx.fleet,
        &[update(
            &ctx.fleet_id,
            FLEET,
            json!({ "accountsRoom": accounts }),
        )],
    )?;
    Ok(accounts)
}

fn admin_fleet(
    caller: &dyn Host,
    sys: &dyn Host,
    fleet_id: &str,
) -> Result<(Value, String), String> {
    let room = module_room(sys)?;
    require(caller, &room, ADMIN_RIGHT)?;
    readable(caller, fleet_id, FLEET)?;
    let fleet = object(sys, fleet_id, FLEET)?;
    if attr_str(&fleet, FLEET, "state") == "retired" {
        return Err(error(
            "flotte.fleet_retired",
            409,
            "the fleet is retired",
            "Create a new fleet.",
            json!({ "fleet": fleet_id }),
        ));
    }
    let fleet_room = only_room(&fleet)?;
    Ok((fleet, fleet_room))
}

pub fn bind_drone(caller: &dyn Host, sys: &dyn Host, p: &Value) -> Result<Value, String> {
    let fleet_id = param(p, "fleet")?;
    let drone = param(p, "drone")?;
    let (fleet, fleet_room) = admin_fleet(caller, sys, fleet_id)?;
    // one answer for every reason, so that the answer tells nothing about accounts
    let bad = || {
        error(
            "flotte.bad_drone",
            422,
            "this account cannot be the fleet's drone",
            "Name an active drone account that you can see and that serves no other fleet.",
            json!({ "drone": drone }),
        )
    };
    let theirs = caller.get(drone).map_err(|_| bad())?;
    let d = sys.get(drone).map_err(|_| bad())?;
    if account_kind(&d) != AccountKind::Drone
        || account_kind(&theirs) != AccountKind::Drone
        || deactivated(&d)
    {
        return Err(bad());
    }
    if refs(&d, "flotteFleet").iter().any(|f| f != fleet_id) {
        return Err(bad());
    }
    let (stale, marks) = stale_wakers(sys, fleet_id, drone)?;
    let me = caller.me();
    if first_ref(&fleet, "drone").as_deref() == Some(drone) {
        let mut ops = marks;
        if attr_str(&fleet, FLEET, "boundBy") != me {
            ops.push(update(fleet_id, FLEET, json!({ "boundBy": me })));
        }
        if !ops.is_empty() {
            sys.order(&json!(ops))?;
        }
        return Ok(
            json!({ "fleet": fleet_id, "drone": drone, "unchanged": true, "staleWakers": stale }),
        );
    }
    // the same drone may be bound to another fleet at this moment
    one_at_a_time(sys)?;
    let d = sys.get(drone).map_err(|_| bad())?;
    if refs(&d, "flotteFleet").iter().any(|f| f != fleet_id) {
        return Err(bad());
    }
    // the fleet first, in the version read: another binding in between would leave its assignment
    let mut bound = json!({ "boundBy": me });
    if attr_str(&fleet, FLEET, "state") == "requested" {
        // this drone has its time to register from now on
        bound["waitsSince"] = json!(time::iso(now(sys)?));
    }
    let mut ops = vec![update(fleet_id, FLEET, bound)];
    ops.extend(marks);
    let old = attr_str(&fleet, FLEET, "droneAssignment");
    if !old.is_empty() && sys.get(&old).is_ok() {
        ops.push(json!({ "op": "delete", "id": old }));
    }
    ops.push(unlink(fleet_id, "flotte:Fleet.drone"));
    ops.push(
        json!({ "op": "link", "reference": "flotte:Fleet.drone", "from": fleet_id, "to": drone }),
    );
    order_at(sys, &fleet, &ops)?;
    let asg = assign(sys, DRONE, drone, &fleet_room)?;
    sys.order(&json!([update(
        fleet_id,
        FLEET,
        json!({ "droneAssignment": asg })
    )]))?;
    Ok(json!({ "fleet": fleet_id, "drone": drone, "staleWakers": stale }))
}

/// The active agents of a fleet whose sponsor named another drone than `drone` as their waker,
/// and the updates of `wakerStale` for the fleet's agents where it changes. Only that mark is
/// written: the sponsor changes the waker in the messaging module and tells `linkAccount`.
fn stale_wakers(
    sys: &dyn Host,
    fleet_id: &str,
    drone: &str,
) -> Result<(Vec<String>, Vec<Value>), String> {
    let mut out = Vec::new();
    let mut marks = Vec::new();
    for a in all_ends(sys, fleet_id, "agents")? {
        let agent = part(sys, &a, AGENT)?;
        let waker = attr_str(&agent, AGENT, "wakerDrone");
        let stale = waker_stale(&waker, Some(drone));
        if attr_str(&agent, AGENT, "state") == "active" && stale {
            out.push(a.clone());
        }
        if marked_stale(&agent) != stale {
            marks.push(update(&a, AGENT, json!({ "wakerStale": stale })));
        }
    }
    Ok((out, marks))
}

/// Whether the waker an agent's sponsor named is not the fleet's drone: computed by the carrier,
/// which reads the fleet's drone, and kept on the agent as `wakerStale`, so that everyone who
/// sees the agent sees the mark, also without reading the drone's account.
fn waker_stale(waker: &str, fleet_drone: Option<&str>) -> bool {
    !waker.is_empty() && fleet_drone.is_some_and(|d| d != waker)
}

fn marked_stale(agent: &Value) -> bool {
    attr(agent, AGENT, "wakerStale")
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// Takes the drone off a fleet: ends its assignment and the reference to its account, and leaves the
/// fleet as before `bindDrone`, its agents with it. The account can be deleted then, or bound to another
/// fleet. Refused while an agent of the fleet is being removed: the removal needs the drone.
///
/// Every session that counts as running becomes `exited` in the same order, and every job that waits is
/// ended ([`left_alone`]). The programs on the host run on: the next drone reports what is there. A session
/// at which a type of another module hangs is passed over (`passedOver`); `tick` does the same once the
/// type is off, and whenever a report of the old drone came in between.
pub fn unbind_drone(caller: &dyn Host, sys: &dyn Host, p: &Value) -> Result<Value, String> {
    let fleet_id = param(p, "fleet")?;
    let (fleet, room) = admin_fleet(caller, sys, fleet_id)?;
    let drone = first_ref(&fleet, "drone");
    drone_sure(sys, drone.as_deref(), fleet_id)?;
    let t = now(sys)?;
    let needed = |agent: &Value, id: &str| {
        if attr_str(agent, AGENT, "state") == "active" {
            return Ok(());
        }
        Err(error(
            "flotte.agent_removed",
            409,
            "an agent of the fleet is being removed, which needs the drone",
            "Wait until the removal has finished, or see its error on the fleet page. To replace the drone, bind the new one with bindDrone.",
            json!({ "agent": id, "fleet": fleet_id }),
        ))
    };
    let mut ops = Vec::new();
    let mut expect = json!({ fleet_id: version_of(&fleet) });
    // whether nothing of the agents is to be changed
    let mut idle = true;
    let (mut exited, mut passed) = (Vec::new(), Vec::new());
    for id in all_ends(sys, fleet_id, "agents")? {
        needed(&part(sys, &id, AGENT)?, &id)?;
        let ctx = match ctx_of_agent(sys, &id) {
            Ok(c) => c,
            Err(e) if error_id(&e) == "flotte.foreign_type" => {
                passed.push(id);
                continue;
            }
            Err(e) => return Err(e),
        };
        needed(&ctx.agent, &id)?;
        let mut left = left_alone(&ctx.session_id, &ctx.session, Some(&ctx.agent), t);
        if left.exited {
            exited.push(ctx.session_id);
        }
        idle &= left.ops.is_empty() && left.agent.is_empty();
        ops.extend(left.ops);
        // every agent is written, in the version read: a removal that began in between is told
        expect[id.as_str()] = json!(version_of(&ctx.agent));
        left.agent.insert("state".into(), json!("active"));
        ops.push(update(&id, AGENT, Value::Object(left.agent)));
    }
    // every assignment the module made for a drone here, also one whose id the fleet no longer keeps
    let kept = attr_str(&fleet, FLEET, "droneAssignment");
    let mut ends: Vec<String> = rights_with(sys, &[DRONE])?
        .into_iter()
        .filter(|r| r.ours() && r.rooms.contains(&room))
        .map(|r| r.holder.assignment)
        .collect();
    if !kept.is_empty() && !ends.contains(&kept) && sys.get(&kept).is_ok() {
        ends.push(kept);
    }
    let mut r = json!({ "fleet": fleet_id, "drone": drone, "state": "requested", "sessionsExited": exited, "passedOver": passed });
    if drone.is_none() && idle && ends.is_empty() && attr_str(&fleet, FLEET, "state") == "requested"
    {
        r["unchanged"] = json!(true);
        return Ok(r);
    }
    // the fleet first, in the version read: no drone was bound and no agent added in between
    let mut all = vec![update(
        fleet_id,
        FLEET,
        json!({
            "state": "requested", "droneAssignment": null, "droneVersion": null, "sealKey": null,
            "startedAt": null, "droneSilentSince": null, "boundBy": null,
            "waitsSince": time::iso(t),
        }),
    )];
    all.extend(ends.iter().map(|a| json!({ "op": "delete", "id": a })));
    all.push(unlink(fleet_id, "flotte:Fleet.drone"));
    all.extend(ops);
    sys.order(&json!({ "ops": all, "expectVersions": expect }))?;
    Ok(r)
}

/// Before the drone of a fleet is taken off: an error when the accounts say something else than the
/// fleet, as [`foreign::sure_of`] has it for the account of an agent.
fn drone_sure(sys: &dyn Host, drone: Option<&str>, fleet_id: &str) -> Result<(), String> {
    let ours = |d: &Value| refs(d, "flotteFleet").iter().any(|f| f == fleet_id);
    let sure = match drone {
        Some(d) => look(sys, d)?.is_none_or(|d| ours(&d)),
        None => {
            let all = json!({ "references": true, "limit": 500 });
            !query_all(sys, "base:DroneAccount", all)?.iter().any(ours)
        }
    };
    if sure {
        return Ok(());
    }
    Err(foreign::foreign_type(fleet_id, &[]))
}

/// What becomes of a session whose fleet has no drone any more.
#[derive(Default)]
struct LeftAlone {
    ops: Vec<Value>,
    /// changes to the agent, one update
    agent: Map<String, Value>,
    exited: bool,
}

/// A session that counts as running becomes `exited`: nobody reports it any more. The jobs that wait end.
/// A code sealed for the drone goes with it, since no other can open it; of one the drone had taken
/// nobody knows whether it was used.
fn left_alone(sid: &str, s: &Value, agent: Option<&Value>, t: i64) -> LeftAlone {
    let mut out = LeftAlone::default();
    if job::wipe(s).is_some() {
        return out;
    }
    if !["stopped", "exited"].contains(&attr_str(s, SESSION, "state").as_str()) {
        out.exited = true;
        out.ops.push(update(
            sid,
            SESSION,
            json!({ "state": "exited", "stateSince": time::iso(t) }),
        ));
    }
    let run = job::read(s, Part::Run).filter(|j| j.kind == "enroll");
    let e = match run.map(|j| j.state) {
        Some(JobState::Open) => Some("stale_key"),
        Some(JobState::Claimed) => Some("outcome_unknown"),
        _ => None,
    };
    out.ops.extend(job::end_run(sid, s, t));
    out.ops.extend(job::end_screen(sid, s, t));
    let Some(a) = agent else {
        return out;
    };
    if let Some(e) = e {
        out.agent.insert("enroll".into(), json!("failed"));
        out.agent.insert("enrollError".into(), json!(e));
    }
    if e.is_some() || !attr_str(a, AGENT, "sealedCode").is_empty() {
        out.agent.insert("sealedCode".into(), Value::Null);
        out.agent.insert("sealedAt".into(), Value::Null);
    }
    out
}

pub fn retire_fleet(caller: &dyn Host, sys: &dyn Host, p: &Value) -> Result<Value, String> {
    let fleet_id = param(p, "fleet")?;
    let (fleet, room) = admin_fleet(caller, sys, fleet_id)?;
    if !all_ends(sys, fleet_id, "agents")?.is_empty() {
        return Err(error(
            "flotte.fleet_not_empty",
            409,
            "the fleet still has agents",
            "Remove its agents first.",
            json!({ "fleet": fleet_id }),
        ));
    }
    // the fleet names none: a type nobody sees may hide them, so the agents are asked as well
    let all = json!({ "references": true, "limit": 500 });
    let here = |a: &Value| {
        first_ref(a, "fleet").as_deref() == Some(fleet_id) || rooms_of(a).contains(&room)
    };
    if query_all(sys, AGENT, all)?.iter().any(here) {
        return Err(foreign::foreign_type(fleet_id, &[]));
    }
    // the fleet first, in the version read: no drone was bound and no agent added in between
    let mut ops = vec![update(
        fleet_id,
        FLEET,
        json!({ "state": "retired", "droneAssignment": null }),
    )];
    let asg = attr_str(&fleet, FLEET, "droneAssignment");
    if !asg.is_empty() && sys.get(&asg).is_ok() {
        ops.push(json!({ "op": "delete", "id": asg }));
    }
    ops.push(unlink(fleet_id, "flotte:Fleet.drone"));
    order_at(sys, &fleet, &ops)?;
    Ok(json!({ "fleet": fleet_id, "state": "retired" }))
}

/// 409 `flotte.drone_outdated`: the drone is older than the protocol of the module's jobs.
fn drone_outdated(version: Option<&str>) -> String {
    error(
        "flotte.drone_outdated",
        409,
        "the drone is too old for the module and cannot carry its jobs",
        "Update the fleet's drone to the module's version.",
        json!({ "droneVersion": version, "needs": rules::OLDEST_DRONE }),
    )
}

pub fn register_drone(caller: &dyn Host, sys: &dyn Host, p: &Value) -> Result<Value, String> {
    let fleet_id = param(p, "fleet")?;
    let fleet = readable(caller, fleet_id, FLEET).and_then(|_| object(sys, fleet_id, FLEET))?;
    if first_ref(&fleet, "drone").as_deref() != Some(caller.me().as_str()) {
        return Err(error(
            "flotte.not_bound",
            409,
            "this account is not the fleet's drone",
            "Ask a fleet administrator to bind the drone account to the fleet.",
            json!({ "fleet": fleet_id }),
        ));
    }
    let fleet_room = only_room(&fleet)?;
    require(caller, &fleet_room, DRONE_RIGHT)?;
    if attr_str(&fleet, FLEET, "state") == "retired" {
        return Err(error(
            "flotte.fleet_retired",
            409,
            "the fleet is retired",
            "Stop the drone.",
            json!({ "fleet": fleet_id }),
        ));
    }
    let profiles: Vec<String> = match p.get("profiles") {
        Some(Value::Array(a)) if a.len() <= rules::MAX_PROFILES => a
            .iter()
            .map(|x| x.as_str().filter(|s| rules::name_ok(s)).map(String::from))
            .collect::<Option<_>>()
            .ok_or_else(|| {
                bad_parameters(
                    "profiles",
                    "Profile names are 1 to 40 characters of a-z, 0-9 and -.",
                )
            })?,
        _ => {
            return Err(bad_parameters(
                "profiles",
                "Give the pane host's profile names, at most 32.",
            ));
        }
    };
    let seal_key = opt_str(p, "sealKey")?.unwrap_or("");
    if seal_key.len() > 200
        || !seal_key
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"+/=".contains(&c))
    {
        return Err(bad_parameters("sealKey", "Give the public key in Base64."));
    }
    let version = opt_str(p, "droneVersion")?.unwrap_or("");
    if version.len() > 64 || !version.bytes().all(|c| c.is_ascii_graphic()) {
        return Err(bad_parameters(
            "droneVersion",
            "Give a version of at most 64 visible characters.",
        ));
    }
    // an older drone would read jobs it cannot claim
    if !rules::drone_current(version) {
        return Err(drone_outdated(Some(version)));
    }
    let t = now(sys)?;
    let mut f = json!({ "state": "running", "startedAt": time::iso(t), "profiles": profiles, "sealKey": seal_key, "droneVersion": version });
    for k in ["droneSilentSince", "waitsSince"] {
        if attr(&fleet, FLEET, k).is_some() {
            f[k] = Value::Null;
        }
    }
    let mut ops = vec![update(fleet_id, FLEET, f)];
    let (mut sessions, mut passed) = (Vec::new(), Vec::new());
    for agent_id in all_ends(sys, fleet_id, "agents")? {
        let ctx = match ctx_of_agent(sys, &agent_id) {
            Ok(c) => c,
            // an agent being removed that is not as the module built it does not keep the fleet
            // from running, nor does one with a type of another module: until that is off, every
            // operation at that agent refuses
            Err(e) if error_id(&e) == "flotte.foreign_type" => {
                passed.push(agent_id);
                continue;
            }
            Err(e) if not_there(&e) && is_removing(sys, &agent_id) => continue,
            Err(e) => return Err(e),
        };
        let mut state = ctx.session_state();
        // the drone starts anew: whatever ran is unknown until it reports again. A session with a
        // removal is left as it is: the drone that ended may still hold its lock, which would
        // refuse the whole order, and nobody asks for its state any more
        if state != "stopped" && state != "exited" && job::wipe(&ctx.session).is_none() {
            ops.push(update(
                &ctx.session_id,
                SESSION,
                json!({ "state": "exited", "stateSince": time::iso(t) }),
            ));
            state = "exited".into();
        }
        sessions.push(json!({
            "agent": agent_id, "session": ctx.session_id,
            "name": attr_str(&ctx.agent, AGENT, "name"), "slot": attr_i64(&ctx.agent, AGENT, "slot"),
            "profile": attr_str(&ctx.agent, AGENT, "profile"), "agentState": attr_str(&ctx.agent, AGENT, "state"),
            "state": state, "paneRef": attr_str(&ctx.session, SESSION, "paneRef"),
        }));
    }
    // in the version of the fleet read: it was not retired or given another drone in between
    order_at(sys, &fleet, &ops)?;
    Ok(json!({ "fleet": fleet_id, "state": "running", "sessions": sessions, "passedOver": passed }))
}

// ---------------------------------------------------------------------------------------------
// Agents

pub fn add_agent(caller: &dyn Host, sys: &dyn Host, p: &Value) -> Result<Value, String> {
    let fleet_id = param(p, "fleet")?;
    let name = param(p, "name")?;
    let profile = param(p, "profile")?;
    let (fleet, fleet_room) = admin_fleet(caller, sys, fleet_id)?;
    if !rules::name_ok(name) {
        return Err(error(
            "flotte.bad_name",
            400,
            "a name is 1 to 40 characters of a-z, 0-9 and -, starting with a letter or digit",
            "Choose a name such as `builder-1`.",
            json!({ "name": name }),
        ));
    }
    if !attr_list(&fleet, FLEET, "profiles")
        .iter()
        .any(|x| x == profile)
    {
        return Err(error(
            "flotte.unknown_profile",
            422,
            "the fleet's drone offers no such start profile",
            "Choose one of the fleet's profiles; they are known once its drone has started.",
            json!({ "profile": profile, "profiles": attr_list(&fleet, FLEET, "profiles") }),
        ));
    }
    let mut used = Vec::new();
    for a in all_ends(sys, fleet_id, "agents")? {
        let agent = object(sys, &a, AGENT)?;
        if attr_str(&agent, AGENT, "name") == name {
            return Err(error(
                "flotte.name_taken",
                409,
                "the fleet has an agent of this name",
                "Choose another name.",
                json!({ "name": name }),
            ));
        }
        used.extend(attr_i64(&agent, AGENT, "slot"));
    }
    let max = attr_i64(&fleet, FLEET, "maxAgents").unwrap_or(rules::DEFAULT_MAX_AGENTS);
    let slot = (0..max).find(|s| !used.contains(s)).ok_or_else(|| {
        error(
            "flotte.no_slot",
            409,
            "every slot of the fleet is taken",
            "Remove an agent first, or create the fleet with more slots.",
            json!({ "maxAgents": max }),
        )
    })?;
    let t = time::iso(now(sys)?);
    let ops = vec![
        // unchanged, but in the version read: two agents added at once would get the same slot
        update(fleet_id, FLEET, json!({ "maxAgents": max })),
        json!({ "op": "create", "ref": "room", "room": fleet_room, "types": { "base:Room": { "name": name } } }),
        json!({ "op": "create", "ref": "agent", "room": fleet_room, "types": { AGENT: { "name": name, "slot": slot, "profile": profile, "state": "active" } } }),
        json!({ "op": "link", "reference": "flotte:Agent.fleet", "from": "agent", "to": fleet_id }),
        json!({ "op": "create", "ref": "session", "room": "room", "types": { SESSION: { "state": "stopped", "stateSince": t, "paneRef": "", "holders": [], "reportCount": 0, "agentName": name } } }),
        json!({ "op": "link", "reference": "flotte:Session.agent", "from": "session", "to": "agent" }),
        json!({ "op": "create", "ref": "screen", "room": "room", "types": { SCREEN: { "paneRef": "" } } }),
        json!({ "op": "link", "reference": "flotte:Screen.session", "from": "screen", "to": "session" }),
    ];
    let r = order_at(sys, &fleet, &ops)?;
    Ok(
        json!({ "agent": created(&r, "agent"), "session": created(&r, "session"), "screen": created(&r, "screen"), "room": created(&r, "room"), "slot": slot }),
    )
}

/// Whether an agent account was made by this module: the kernel answers `account-info` to the
/// carrier only for those, and `agent.not_found` for any other account (also one already
/// deleted). Any other error is passed on.
fn module_account(sys: &dyn Host, account: &str) -> Result<bool, String> {
    match sys.account_info(account) {
        Ok(_) => Ok(true),
        Err(e) if error_id(&e) == "agent.not_found" => Ok(false),
        Err(e) => Err(e),
    }
}

/// Deletes an account the module made, once it is no agent's account any more: first its tokens
/// and its open code end, then the carrier deletes it (with its assignments). A deleted account
/// no longer counts against the sponsor's limit of agent accounts for the module, a switched-off
/// one would. An account the module did not make (one a tenant administrator made and
/// `linkAccount` bound) is left as it is. The carrier's right to delete reaches every agent
/// account below the room `flotte`, so the check with `account-info` comes first, always.
///
/// The operation is one order: when ending the tokens or deleting fails, the kernel aborts the
/// whole operation, and nothing of it stays. A refused deletion (the account holds assignments or
/// memberships outside the module's rooms, another object points to it, or a hook of another module
/// refuses) is answered with
/// `flotte.account_not_deleted`, the kernel's own error id in `params.kernelError`, so that the
/// caller can tell it from a missing right of its own; it is still an error, and still aborts. What the
/// kernel judges only at the end of the order (the minimum of a reference, a hook of another module
/// there, and from kernel 0.13.0-beta.1 on a reference from outside to the account,
/// `object.referenced`) comes after this code: the caller gets that error as the kernel gives it.
fn delete_module_account(sys: &dyn Host, account: &str) -> Result<(), String> {
    if module_account(sys, account)? {
        sys.revoke_tokens(account)?;
        sys.order(&json!(deletion(sys, account)?))
            .map_err(|e| account_not_deleted(account, e))?;
    }
    Ok(())
}

/// The order operations that delete an object, with a task it carries ([`delete_with_task`]). One the
/// carrier does not read is left to the kernel to refuse.
fn deletion(sys: &dyn Host, id: &str) -> Result<Vec<Value>, String> {
    Ok(match look(sys, id)? {
        Some(o) => delete_with_task(&o),
        None => vec![json!({ "op": "delete", "id": id })],
    })
}

/// Whether the account the module made is kept, switched off, instead of deleted: the parameter `k`
/// is `keep` or `delete` (the default).
fn keeps_account(p: &Value, k: &str) -> Result<bool, String> {
    match p.get(k) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::String(s)) if s == "delete" => Ok(false),
        Some(Value::String(s)) if s == "keep" => Ok(true),
        Some(_) => Err(bad_value(
            k,
            &format!("Give `{k}` as `delete` or `keep`, or leave it out."),
            None,
        )),
    }
}

/// Instead of [`delete_module_account`]: the tokens and the open code of an account the module made
/// end, and it is switched off, both in this operation, so that nobody can use it. It stays because
/// something outside the module needs it, and still counts against its sponsor's limit. Whether it
/// did: any other account is left as it is.
fn keep_module_account(sys: &dyn Host, account: &str) -> Result<bool, String> {
    if !module_account(sys, account)? {
        return Ok(false);
    }
    sys.revoke_tokens(account)?;
    sys.deactivate_account(account)?;
    Ok(true)
}

/// Writes into an answer that `account` was kept, and what it still holds at the agent's room
/// through profiles that are not the module's. Such an assignment stays (the module may not end it)
/// and later stops the deletion of the room. Named are those the caller reads; of the others only
/// that there are more. The account is kept by now: what cannot be looked up aborts nothing, it is told
/// as if there were more.
fn tell_kept(r: &mut Value, caller: &dyn Host, sys: &dyn Host, account: &str, room: &str) {
    let found = foreign_assignments_at(sys, room);
    let (mut named, mut more) = (Vec::new(), found.is_err());
    for a in found.unwrap_or_default() {
        match sys.get(&a) {
            Ok(x) if has_only_its_type(&x) && !held_by(&x, account) => continue,
            Ok(_) => {}
            Err(_) => {
                more = true;
                continue;
            }
        }
        match caller.get(&a) {
            Ok(x) => named.push(json!({
                "assignment": a, "profile": attr_str(&x, "base:Assignment", "profile"),
            })),
            Err(_) => more = true,
        }
    }
    r["accountKept"] = json!(account);
    r["foreignAssignments"] = json!(named);
    r["moreForeignAssignments"] = json!(more);
}

/// The error of a refused deletion of the module's account. Passed on as they are: `agent.not_found`,
/// and what passes by itself, such as someone's delete lock on the account or on an assignment that
/// ends with it (`lock.held`): nobody has to end anything, and the caller repeats the call.
fn account_not_deleted(account: &str, e: String) -> String {
    let id = error_id(&e);
    if id == "agent.not_found" || crate::units::passing(&e) {
        return e;
    }
    error(
        "flotte.account_not_deleted",
        409,
        "the agent's account could not be deleted, so nothing was changed",
        "The account may hold assignments or memberships outside this module's rooms, or another module may refuse, for the reason in `params.kernelError`: its sponsor or a tenant administrator ends that, or a tenant administrator deletes the account; then try again. Or keep the account, switched off: `account: \"keep\"` for removeAgent and unlinkAccount, `oldAccount: \"keep\"` for linkAccount.",
        json!({ "account": account, "kernelError": if id.is_empty() { e } else { id } }),
    )
}

/// Order operations that make `account` the agent's account: the reference, the copy of its id
/// on the session, and the end of an earlier registration. The profile `flotte:agent` is
/// assigned apart, since its id is kept on the agent.
fn bind_account_ops(ctx: &Ctx, account: &str) -> Vec<Value> {
    let mut ops = Vec::new();
    // an end is unlinked also when this handle sees none: it may name an account the carrier does
    // not read, and unlinking an empty end does nothing
    let old = first_ref(&ctx.agent, "account");
    if old.as_deref() != Some(account) {
        ops.push(unlink(&ctx.agent_id, "flotte:Agent.account"));
    }
    // only the carrier ends a registration; the agent registers anew with its own token
    if first_ref(&ctx.session, "account").as_deref() != Some(account) {
        ops.push(unlink(&ctx.session_id, "flotte:Session.account"));
    }
    if old.as_deref() != Some(account) {
        ops.push(json!({ "op": "link", "reference": "flotte:Agent.account", "from": ctx.agent_id, "to": account }));
    }
    // the id as an attribute too: holders of a pane profile may not read the account itself
    ops.push(update(
        &ctx.session_id,
        SESSION,
        json!({ "accountId": account }),
    ));
    ops
}

/// The checks every account operation shares: the right to administer, a readable agent that is
/// active in a fleet that is not retired.
fn admin_agent(caller: &dyn Host, sys: &dyn Host, agent_id: &str) -> Result<Ctx, String> {
    let room = module_room(sys)?;
    require(caller, &room, ADMIN_RIGHT)?;
    readable(caller, agent_id, AGENT)?;
    let ctx = ctx_of_agent(sys, agent_id)?;
    if attr_str(&ctx.fleet, FLEET, "state") == "retired" {
        return Err(error(
            "flotte.fleet_retired",
            409,
            "the fleet is retired",
            "Create a new fleet.",
            json!({ "fleet": ctx.fleet_id }),
        ));
    }
    if attr_str(&ctx.agent, AGENT, "state") != "active" {
        return Err(agent_removed(agent_id));
    }
    Ok(ctx)
}

/// Makes the agent account of the module for an agent: in the room `_accounts` of its fleet, the
/// caller its sponsor, with the profile `flotte:agent` at the agent's room. The kernel takes this
/// only from a person with a token of their own (`agent.token_required` from a browser session).
/// An agent whose earlier account was deleted outside the module (the kernel ended the reference
/// with it) gets a new one; the ids kept on the agent and the session are overwritten.
pub fn create_account(caller: &dyn Host, sys: &dyn Host, p: &Value) -> Result<Value, String> {
    let agent_id = param(p, "agent")?;
    let ctx = admin_agent(caller, sys, agent_id)?;
    if let Some(account) = first_ref(&ctx.agent, "account") {
        return Err(error(
            "flotte.account_exists",
            409,
            "the agent has an account",
            "Issue a code for it with issueCode, or remove the agent and add it anew.",
            json!({ "agent": agent_id, "account": account }),
        ));
    }
    // never a second one beside one that is only hidden
    foreign::sure_of(sys, None, &ctx.agent)?;
    let accounts = accounts_room(sys, &ctx)?;
    let name = format!(
        "{}/{}",
        attr_str(&ctx.fleet, FLEET, "name"),
        attr_str(&ctx.agent, AGENT, "name")
    );
    let account = sys.create_agent_account(&name, &accounts)?;
    let asg = assign(sys, AGENT_PROFILE, &account, &ctx.agent_room)?;
    // the agent first, in the version read: another binding in between would leave its assignment
    let mut ops = vec![update(
        agent_id,
        AGENT,
        json!({
            "accountAssignment": asg, "accountOrigin": ORIGIN, "accountActive": true,
            "sponsorChanged": false, "enroll": "none", "enrollError": null,
            "sealedCode": null, "sealedAt": null,
            "a2aAgent": null, "a2aMember": null, "wakerDrone": null, "wakerStale": null,
            "linkedBy": null, "codeAt": time::iso(now(sys)?),
        }),
    )];
    ops.extend(bind_account_ops(&ctx, &account));
    order_at(sys, &ctx.agent, &ops)?;
    Ok(json!({ "agent": agent_id, "account": account, "name": name }))
}

/// A redemption code for the agent's account: 60 minutes, once. Only the account's sponsor gets
/// one (the kernel checks it), only with a token of their own; the answer is never kept.
///
/// A new code ends the account's tokens: the kernel ends only the open code when it issues one,
/// and each redemption adds a token, so the operation first ends every token and the open code
/// (`revoke-tokens`), then issues the code. At most one token per account is valid that way, and
/// a lost or stolen one ends with the next code. `revoked` in the answer is the number of tokens
/// ended. Every check of the module comes before the two calls to the kernel, among them that
/// the module made the account (`flotte.foreign_account` otherwise) and that the caller is its
/// sponsor (`flotte.not_sponsor`). When the kernel still refuses the code (a switched-off
/// account, a browser session), it aborts the whole operation, the revocation included, and the
/// tokens stay valid.
///
/// A soft lock: while the agent's session runs or starts, the operation refuses with
/// `flotte.session_running`, ends no token and issues no code, unless `force: true` is given. The
/// usual way is to stop the agent, issue the code, enroll and start again. `force` is for an
/// emergency (a lost or stolen token while the agent runs): the running agent loses its access to
/// the kernel at once, until the new code is redeemed.
pub fn issue_code(caller: &dyn Host, sys: &dyn Host, p: &Value) -> Result<Value, String> {
    let agent_id = param(p, "agent")?;
    let force = match p.get("force") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(bad_parameters("force", "Give true or false.")),
    };
    readable(caller, agent_id, AGENT)?;
    let ctx = ctx_of_agent(sys, agent_id)?;
    if attr_str(&ctx.fleet, FLEET, "state") == "retired" {
        return Err(error(
            "flotte.fleet_retired",
            409,
            "the fleet is retired",
            "Create a new fleet.",
            json!({ "fleet": ctx.fleet_id }),
        ));
    }
    if attr_str(&ctx.agent, AGENT, "state") != "active" {
        return Err(agent_removed(agent_id));
    }
    let state = ctx.session_state();
    if !force && state != "stopped" && state != "exited" {
        return Err(error(
            "flotte.session_running",
            409,
            "the agent's session runs or is starting",
            "Stop the agent first, then issue the code. In an emergency call again with `force: true`: a new code ends the agent's current token at once.",
            json!({ "agent": agent_id, "sessionState": state }),
        ));
    }
    let account = first_ref(&ctx.agent, "account").ok_or_else(|| {
        error(
            "flotte.no_account",
            409,
            "the agent has no account yet",
            "Create one with createAccount first.",
            json!({ "agent": agent_id }),
        )
    })?;
    // a code ends the account's tokens: never those of another agent's account
    foreign::sure_of(sys, Some(&account), &ctx.agent)?;
    // the kernel answers `account-info` to the carrier only for an account the module made; one
    // a tenant administrator made and `linkAccount` bound gets its code elsewhere
    let info = match sys.account_info(&account) {
        Ok(v) => v,
        Err(e) if error_id(&e) == "agent.not_found" => {
            let origin = attr_str(&ctx.agent, AGENT, "accountOrigin");
            let hint = if foreign_origin(&origin) {
                "Another module made this account; its code comes from that module (for the a2a module: `i3cm op a2a issueCode`), then deliver it with deliverCode."
            } else {
                "A tenant administrator made this account; the code for it comes from them, not from issueCode."
            };
            return Err(error(
                "flotte.foreign_account",
                409,
                "the agent's account was not made by this module",
                hint,
                json!({ "agent": agent_id, "account": account, "origin": origin }),
            ));
        }
        Err(e) => return Err(e),
    };
    // only the sponsor: checked here before any token ends, not left to the kernel's refusal of
    // the code (which would undo the revocation only by aborting the whole operation)
    let me = caller.me();
    if info.get("sponsor").and_then(Value::as_str) != Some(me.as_str()) {
        return Err(error(
            "flotte.not_sponsor",
            404,
            "only the account's sponsor gets a code for it",
            "Ask the account's sponsor (whoever made it with createAccount) to issue the code.",
            json!({ "agent": agent_id, "account": account }),
        ));
    }
    let revoked = sys.revoke_tokens(&account)?;
    let code = sys.issue_redeem_code(&account, CODE_MINUTES)?;
    // until this code's time is over, no token is what is expected of the account
    let at = json!({ "codeAt": time::iso(now(sys)?) });
    // the agent still has this account
    order_at(sys, &ctx.agent, &[update(agent_id, AGENT, at)])?;
    Ok(json!({
        "agent": agent_id, "agentName": attr_str(&ctx.agent, AGENT, "name"), "account": account,
        "code": code.get("secret").cloned().unwrap_or(Value::Null),
        "expires": code.get("expires").cloned().unwrap_or(Value::Null),
        "revoked": revoked,
    }))
}

/// `flotte.bad_account`: `reason` says why; `account` stands for every check of the module itself
/// (one answer, so that it tells nothing about accounts), any other reason is the kernel's, with
/// its error id in `kernelError`.
fn bad_account(account: &str, reason: &str, kernel_error: Option<&str>) -> String {
    let hint = match reason {
        "account" => {
            "Name an active agent account (not a drone, not one a person invited, not one this module made) that you can see and that no other agent of a fleet uses."
        }
        "notA2aAccount" => {
            "Ids of the a2a module (a2aAgent, a2aMember, waker) belong to accounts another module made; leave them out for this account."
        }
        "notSponsorRequest" => {
            "Only the account's sponsor binds an account another module made, from the command line (`i3cm op`) with a token of their own, not from a browser session."
        }
        "notSponsor" => "Only the account's sponsor binds an account another module made.",
        "delegated" | "assign" => "An agent a person invited cannot be an agent of a fleet.",
        _ => "The kernel refused to give the account the agent's profile; params name the reason.",
    };
    let mut params = json!({ "account": account, "reason": reason });
    if let Some(k) = kernel_error {
        params["kernelError"] = json!(k);
    }
    error(
        "flotte.bad_account",
        422,
        "this account cannot be the agent's account",
        hint,
        params,
    )
}

/// The kernel's refusal of an assignment to an account as `(error id, reason)`: every `grant.*`
/// error (for an account of another module `grant.agent_reserved` with the condition that failed,
/// `notSponsorRequest`, `notSponsor`, `profileGrants`, `foreignRoom`, `admin`, `guardian`,
/// `reserved`, or a reason this module does not know), and `rights.denied` for an agent a person
/// invited. `None` for any other error, which is passed on as it is.
fn kernel_refusal(e: &str) -> Option<(String, String)> {
    let v: Value = serde_json::from_str(e).ok()?;
    let id = v.get("error_id")?.as_str()?.to_string();
    let reason = v
        .pointer("/params/reason")
        .or_else(|| v.get("reason"))
        .and_then(Value::as_str)
        .map(String::from);
    if id.starts_with("grant.") || (id == "rights.denied" && reason.as_deref() == Some("delegated"))
    {
        Some((id, reason.unwrap_or_else(|| "assign".into())))
    } else {
        None
    }
}

/// Assigns `flotte:agent` to `account` at the agent's room, the first write of `linkAccount`. A
/// refusal of the kernel aborts the operation: everything stays as it was.
fn assign_agent_profile(sys: &dyn Host, ctx: &Ctx, account: &str) -> Result<String, String> {
    assign(sys, AGENT_PROFILE, account, &ctx.agent_room).map_err(|e| match kernel_refusal(&e) {
        Some((id, reason)) => bad_account(account, &reason, Some(&id)),
        None => e,
    })
}

/// Makes an agent account the module did not make the agent's account: one a tenant
/// administrator made, or one another module made (`origin` `module:<m>`). For the latter the
/// kernel takes the profile `flotte:agent` only at the request of the account's sponsor, with a
/// token of their own; it checks that when the module assigns it, the first write of the
/// operation, so a refusal changes nothing. It does not register the pane: the agent does that
/// itself, with its own token.
///
/// The ids `a2aAgent`, `a2aMember` and `waker` (of the messaging module, as the sponsor got them)
/// are kept as given, never checked against that module, and only for an account another module
/// made (`notA2aAccount` otherwise). On such an account every change goes through a new
/// assignment, which the kernel takes only at the request of the account's sponsor of today:
/// the caller becomes `linkedBy` (a new sponsor takes the binding over, `relinked`), and the
/// earlier assignment ends; when the kernel refuses, nothing changes and the answer is its
/// reason. Whether the assignment stands is read from the kernel, not from the id the agent keeps.
pub fn link_account(caller: &dyn Host, sys: &dyn Host, p: &Value) -> Result<Value, String> {
    let agent_id = param(p, "agent")?;
    let account = param(p, "account")?;
    let a2a_agent = opt_uuid(p, "a2aAgent")?;
    let a2a_member = opt_uuid(p, "a2aMember")?;
    let waker = opt_uuid(p, "waker")?;
    let keep = keeps_account(p, "oldAccount")?;
    let ctx = admin_agent(caller, sys, agent_id)?;
    let bad = || bad_account(account, "account", None);
    let theirs = caller.get(account).map_err(|_| bad())?;
    let a = sys.get(account).map_err(|_| bad())?;
    let origin = origin_of(&a);
    if account_kind(&a) != AccountKind::Agent
        || account_kind(&theirs) != AccountKind::Agent
        || deactivated(&a)
        || origin == ORIGIN
    {
        return Err(bad());
    }
    let used = |a: &Value| refs(a, "flotteAgent").iter().any(|x| x != agent_id);
    if used(&a) {
        return Err(bad());
    }
    // a member of the messaging module wakes one agent of a fleet
    if let Some(m) = a2a_member {
        for other in all_ends(sys, &ctx.fleet_id, "agents")? {
            if other == agent_id {
                continue;
            }
            let o = part(sys, &other, AGENT)?;
            if attr_str(&o, AGENT, "state") == "active" && attr_str(&o, AGENT, "a2aMember") == m {
                return Err(bad_value(
                    "a2aMember",
                    "Another agent of this fleet has this member; check the ids from the messaging module.",
                    Some("memberTaken"),
                ));
            }
        }
    }
    // the ids of the messaging module belong to accounts another module made
    if !foreign_origin(&origin) && (a2a_agent.is_some() || a2a_member.is_some() || waker.is_some())
    {
        return Err(bad_account(account, "notA2aAccount", None));
    }
    let stored_origin = if origin.is_empty() {
        "tenant".to_string()
    } else {
        origin.clone()
    };
    let me = caller.me();
    let old = first_ref(&ctx.agent, "account");
    foreign::sure_of(sys, old.as_deref(), &ctx.agent)?;
    let same = old.as_deref() == Some(account);
    // whether the assignment stands is the kernel's state, not the id kept on the agent
    let at_room = agent_assignments_at(sys, &ctx.agent_room)?;
    let held: Vec<String> = at_room
        .iter()
        .filter(|asg| sys.get(asg).is_ok_and(|x| held_by(&x, account)))
        .cloned()
        .collect();
    let ids = [
        ("a2aAgent", a2a_agent),
        ("a2aMember", a2a_member),
        ("wakerDrone", waker),
    ];
    let differs: Vec<(&str, &str)> = ids
        .iter()
        .filter_map(|(k, v)| v.map(|v| (*k, v)))
        .filter(|(k, v)| attr_str(&ctx.agent, AGENT, k) != *v)
        .collect();
    let linker = attr_str(&ctx.agent, AGENT, "linkedBy");
    let answer = |asg: &str| json!({ "agent": agent_id, "account": account, "accountOrigin": stored_origin, "assignment": asg, "accountKept": null });
    if same && !held.is_empty() {
        let current = attr_str(&ctx.agent, AGENT, "accountAssignment");
        let current = if held.contains(&current) {
            current
        } else {
            held[0].clone()
        };
        let kept = attr_str(&ctx.agent, AGENT, "accountAssignment") == current;
        let foreign = foreign_origin(&origin);
        // nothing to change for whoever linked it; nothing to take over for anyone else on an
        // account whose sponsor the kernel does not check
        if differs.is_empty() && kept && (linker == me || !foreign) {
            let mut r = answer(&current);
            r["unchanged"] = json!(true);
            return Ok(r);
        }
        if !foreign {
            // an account of a tenant administrator carries no ids: only the id of its
            // assignment, if the agent lost it
            order_at(
                sys,
                &ctx.agent,
                &[update(
                    agent_id,
                    AGENT,
                    json!({ "accountAssignment": current }),
                )],
            )?;
            return Ok(answer(&current));
        }
        // an account of another module: every change goes through a new assignment, which the
        // kernel takes only at the request of the account's sponsor of today; its refusal is the
        // operation's error, and the earlier assignment stands
        let asg = assign_agent_profile(sys, &ctx, account)?;
        let mut ops: Vec<Value> = at_room
            .iter()
            .filter(|x| **x != asg)
            .map(|x| json!({ "op": "delete", "id": x }))
            .collect();
        let mut attrs = json!({
            "accountAssignment": asg, "linkedBy": me, "accountOrigin": stored_origin,
            "accountActive": true, "sponsorChanged": false,
        });
        for (k, v) in &differs {
            attrs[*k] = json!(v);
        }
        mark_waker(&ctx, &mut attrs);
        // the agent first, in the version read
        ops.insert(0, update(agent_id, AGENT, attrs));
        order_at(sys, &ctx.agent, &ops)?;
        let mut r = answer(&asg);
        r["relinked"] = json!(true);
        return Ok(r);
    }
    // another account: a code being redeemed for the earlier one is waited for, an open one is
    // closed (it was sealed for the earlier account)
    let enrolment = if same {
        None
    } else {
        job::read(&ctx.session, Part::Run)
            .filter(|j| j.kind == "enroll" && matches!(j.state, JobState::Open | JobState::Claimed))
    };
    if let Some(j) = enrolment.as_ref().filter(|j| j.state != JobState::Open) {
        return Err(enroll_pending(agent_id, &ctx.session_id, j));
    }
    // the old account, before anything is written
    if !same && !keep {
        account_free(caller, sys, &ctx, old.as_deref(), "oldAccount")?;
    }
    // the same account may be linked to another agent at this moment
    if !same {
        one_at_a_time(sys)?;
        if sys.get(account).map_or(true, |a| used(&a)) {
            return Err(bad());
        }
    }
    // a new assignment: first the assignment, then the binding, last an old account the module
    // made is deleted
    let asg = assign_agent_profile(sys, &ctx, account)?;
    // every other assignment of the profile at the agent's room ends: an earlier account's, and
    // one that outlived a lost id on the agent
    let mut ops: Vec<Value> = at_room
        .iter()
        .filter(|x| **x != asg)
        .map(|x| json!({ "op": "delete", "id": x }))
        .collect();
    ops.extend(bind_account_ops(&ctx, account));
    let (pane, left) = pane_ends(sys, &ctx, old.as_deref().filter(|_| !same))?;
    if !pane.is_empty() {
        let holders = json!({ "holders": holder_strings(&left) });
        ops.push(update(&ctx.session_id, SESSION, holders));
        ops.extend(end_assignments(sys, &pane));
    }
    if enrolment.is_some() {
        let t = now(sys)?;
        ops.push(job::update(
            &ctx.session_id,
            Part::Run,
            json!({ "state": "failed", "error": "rejected", "closedAt": time::iso(t) }),
        ));
    }
    let mut attrs = json!({
        "accountAssignment": asg, "linkedBy": me, "accountOrigin": stored_origin,
        "accountActive": true, "sponsorChanged": false,
    });
    for (k, v) in ids {
        match v {
            Some(v) => attrs[k] = json!(v),
            // the same binding keeps ids not named; another account starts without them
            None if !same => attrs[k] = Value::Null,
            None => {}
        }
    }
    if !same {
        attrs["enroll"] = json!("none");
        attrs["enrollError"] = Value::Null;
        attrs["sealedCode"] = Value::Null;
        attrs["sealedAt"] = Value::Null;
    }
    mark_waker(&ctx, &mut attrs);
    // the agent first, in the version read: another binding in between would leave its assignment.
    // An enrolment that is closed was read at the session, and so were the pane rights that end
    ops.insert(0, update(agent_id, AGENT, attrs));
    let mut expect = json!({ agent_id: version_of(&ctx.agent) });
    if enrolment.is_some() || !pane.is_empty() {
        expect[ctx.session_id.as_str()] = json!(version_of(&ctx.session));
    }
    sys.order(&json!({ "ops": ops, "expectVersions": expect }))?;
    // last, an old account the module made ends its tokens and is deleted (or kept, switched off),
    // once the new one is bound. The operation is one order: when ending the tokens or deleting fails, the kernel
    // aborts the whole order, the binding above included, so nothing is left half done and a
    // repeated call does it all.
    let mut r = answer(&asg);
    if let Some(o) = old.filter(|o| o != account) {
        r["replaced"] = json!(o);
        if !keep {
            delete_module_account(sys, &o)?;
        } else if keep_module_account(sys, &o)? {
            tell_kept(&mut r, caller, sys, &o, &ctx.agent_room);
        }
    }
    Ok(r)
}

/// Sets `wakerStale` along with a `wakerDrone` that an update of the agent writes.
fn mark_waker(ctx: &Ctx, attrs: &mut Value) {
    if let Some(w) = attrs.get("wakerDrone") {
        let waker = w.as_str().unwrap_or("").to_string();
        let drone = first_ref(&ctx.fleet, "drone");
        attrs["wakerStale"] = json!(waker_stale(&waker, drone.as_deref()));
    }
}

/// Delivers a redemption code to the agent: `sealed` is the code sealed in the browser for the
/// fleet's drone (its `sealKey`), with the agent's id as associated data; the module keeps only
/// that text and leaves a job `enroll` for the drone, which opens it and has the pane host redeem
/// it in the agent's home. Without `sealed` a code still waiting (after the pane host was down,
/// the home not writable or the gateway busy) is delivered again. It calls no account function
/// of the kernel, so it runs from the page too.
pub fn deliver_code(caller: &dyn Host, sys: &dyn Host, p: &Value) -> Result<Value, String> {
    let agent_id = param(p, "agent")?;
    let sealed = opt_str(p, "sealed")?;
    if let Some(x) = sealed
        && !rules::sealed_ok(x)
    {
        return Err(bad_value(
            "sealed",
            "Give the code as the page seals it: Base64, at most 512 characters.",
            None,
        ));
    }
    let ctx = admin_agent(caller, sys, agent_id)?;
    let t = now(sys)?;
    if first_ref(&ctx.agent, "account").is_none() {
        return Err(error(
            "flotte.no_account",
            409,
            "the agent has no account yet",
            "Bind its account first (linkAccount or createAccount).",
            json!({ "agent": agent_id }),
        ));
    }
    if attr_str(&ctx.fleet, FLEET, "state") != "running"
        || attr_str(&ctx.fleet, FLEET, "sealKey").is_empty()
    {
        return Err(error(
            "flotte.fleet_not_running",
            409,
            "the fleet's drone does not run, so no code can be sealed for it",
            "Start the fleet's drone and seal the code anew.",
            json!({ "fleet": ctx.fleet_id }),
        ));
    }
    let state = ctx.session_state();
    if state != "stopped" && state != "exited" {
        return Err(error(
            "flotte.session_busy",
            409,
            "the agent's session runs or is starting",
            "Stop the agent first, then deliver the code.",
            json!({ "agent": agent_id, "sessionState": state }),
        ));
    }
    // a delivery under way blocks, one that hovers is overtaken (its late report comes too late)
    let Over::Write = over_run(&ctx, "enroll", t)? else {
        return Err(inconsistent("job", &ctx.session_id, &[]));
    };
    let waiting = attr_str(&ctx.agent, AGENT, "sealedCode");
    let fresh =
        attr_time(&ctx.agent, AGENT, "sealedAt").is_some_and(|at| t - at <= rules::SEALED_TTL_MS);
    let mut attrs = json!({ "enroll": "delivered", "enrollError": null });
    match sealed {
        Some(x) => {
            attrs["sealedCode"] = json!(x);
            attrs["sealedAt"] = json!(time::iso(t));
        }
        None if !waiting.is_empty() && fresh => {}
        None => {
            return Err(error(
                "flotte.no_code",
                409,
                "no code waits for the agent",
                "Paste a new code into the page and deliver it.",
                json!({ "agent": agent_id }),
            ));
        }
    }
    let mut ops = vec![update(agent_id, AGENT, attrs)];
    let account = first_ref(&ctx.agent, "account").unwrap_or_default();
    // the job keeps the account it is for (an id, no secret): a report on it writes the agent
    // only while that account is still bound
    let mut extra = Map::new();
    extra.insert("payload".into(), json!(account));
    let (w, seq) = write_job(&ctx, Part::Run, "enroll", &caller.me(), t, extra);
    ops.extend(w);
    order_at_session(sys, &ctx, &ops)?;
    Ok(json!({ "agent": agent_id, "job": ctx.session_id, "seq": seq, "enroll": "delivered" }))
}

/// The assignments of `flotte:agent` at the agent's room, also one whose id the agent no longer keeps,
/// and the one it keeps wherever that is.
fn account_ends(sys: &dyn Host, ctx: &Ctx) -> Result<Vec<String>, String> {
    let kept = attr_str(&ctx.agent, AGENT, "accountAssignment");
    let mut ends = agent_assignments_at(sys, &ctx.agent_room)?;
    if !kept.is_empty() && !ends.contains(&kept) && sys.get(&kept).is_ok() {
        ends.push(kept);
    }
    Ok(ends)
}

/// The pane rights this module gave `account` for the agent's session, also one that `holders` does not
/// name, and the holders that are left: whoever is no longer the agent's account neither sees its pane nor
/// types into it. Rights at other agents, and those somebody made by hand, are not among them.
fn pane_ends(
    sys: &dyn Host,
    ctx: &Ctx,
    account: Option<&str>,
) -> Result<(Vec<Holder>, Vec<Holder>), String> {
    let all = holders(&ctx.session);
    let Some(account) = account else {
        return Ok((Vec::new(), all));
    };
    let (mut ends, left): (Vec<_>, Vec<_>) = all.into_iter().partition(|h| h.account == account);
    ends.extend(strays(&pane_rights(sys)?, &ctx.session, Some(account)));
    Ok((ends, left))
}

/// What an answer says of an agent's account another module made: it stays as it is, and that module
/// ends it. `None` for any other.
fn foreign_account(sys: &dyn Host, ctx: &Ctx, account: Option<&str>) -> Option<Value> {
    let acc = account?;
    let mut origin = attr_str(&ctx.agent, AGENT, "accountOrigin");
    if origin.is_empty() || origin == "tenant" {
        origin = sys.get(acc).map(|a| origin_of(&a)).unwrap_or_default();
    }
    let a2a = attr_str(&ctx.agent, AGENT, "a2aAgent");
    let a2a = Some(a2a).filter(|x| !x.is_empty());
    foreign_origin(&origin).then(|| json!({ "account": acc, "origin": origin, "a2aAgent": a2a }))
}

/// Before the account of an agent is deleted: an error while something else points to it. Only an
/// account the module made is deleted. `keep`: the parameter that has it kept.
fn account_free(
    caller: &dyn Host,
    sys: &dyn Host,
    ctx: &Ctx,
    account: Option<&str>,
    keep: &str,
) -> Result<(), String> {
    match account {
        Some(a) if module_account(sys, a)? => blockers::account(caller, sys, ctx, a, keep),
        _ => Ok(()),
    }
}

/// Unbinds the account of an agent and leaves the agent without one, as before `createAccount`: ends
/// every assignment of `flotte:agent` at its room, the pane rights the account was given for the agent's
/// session and the references of the agent and its session, and forgets what the two kept of the account. Refused while the session runs or starts, and while a code
/// is being redeemed; one that still waits is closed. An account the module made ends its tokens and is
/// deleted, or with `account: "keep"` kept, switched off. Any other stays as it is, and so does its token
/// in the agent's home: that is for whoever the account belongs to.
pub fn unlink_account(caller: &dyn Host, sys: &dyn Host, p: &Value) -> Result<Value, String> {
    let agent_id = param(p, "agent")?;
    let keep = keeps_account(p, "account")?;
    let ctx = admin_agent(caller, sys, agent_id)?;
    let account = first_ref(&ctx.agent, "account");
    foreign::sure_of(sys, account.as_deref(), &ctx.agent)?;
    let mut r = json!({ "agent": agent_id, "account": account, "foreignAccount": null, "accountKept": null });
    let ends = account_ends(sys, &ctx)?;
    if account.is_none()
        && ends.is_empty()
        && attr_str(&ctx.session, SESSION, "accountId").is_empty()
        && attr_str(&ctx.agent, AGENT, "accountOrigin").is_empty()
    {
        r["unchanged"] = json!(true);
        return Ok(r);
    }
    let state = ctx.session_state();
    let job = job::read(&ctx.session, Part::Run)
        .filter(|j| matches!(j.state, JobState::Open | JobState::Claimed));
    if (state != "stopped" && state != "exited") || job.as_ref().is_some_and(|j| j.kind == "start")
    {
        return Err(error(
            "flotte.session_running",
            409,
            "the agent's session runs or is starting",
            "Stop the agent first, then unlink its account.",
            json!({ "agent": agent_id, "sessionState": state }),
        ));
    }
    let enrolment = job.filter(|j| j.kind == "enroll");
    if let Some(j) = enrolment.as_ref().filter(|j| j.state != JobState::Open) {
        return Err(enroll_pending(agent_id, &ctx.session_id, j));
    }
    if !keep {
        account_free(caller, sys, &ctx, account.as_deref(), "account")?;
    }
    r["foreignAccount"] = json!(foreign_account(sys, &ctx, account.as_deref()));
    // the agent first: it carries, with the session, the versions this rests on
    let mut ops = vec![update(
        agent_id,
        AGENT,
        json!({
            "accountAssignment": null, "accountOrigin": null, "accountActive": null,
            "sponsorChanged": null, "enroll": "none", "enrollError": null,
            "sealedCode": null, "sealedAt": null, "codeAt": null,
            "a2aAgent": null, "a2aMember": null, "wakerDrone": null, "wakerStale": null,
            "linkedBy": null,
        }),
    )];
    ops.extend(ends.iter().map(|a| json!({ "op": "delete", "id": a })));
    ops.push(unlink(agent_id, "flotte:Agent.account"));
    ops.push(unlink(&ctx.session_id, "flotte:Session.account"));
    let (pane, left) = pane_ends(sys, &ctx, account.as_deref())?;
    ops.push(update(
        &ctx.session_id,
        SESSION,
        json!({ "accountId": null, "holders": holder_strings(&left) }),
    ));
    ops.extend(end_assignments(sys, &pane));
    if enrolment.is_some() {
        let t = now(sys)?;
        ops.push(job::update(
            &ctx.session_id,
            Part::Run,
            json!({ "state": "failed", "error": "rejected", "closedAt": time::iso(t) }),
        ));
    }
    sys.order(&json!({ "ops": ops, "expectVersions": {
        ctx.session_id.as_str(): version_of(&ctx.session), agent_id: version_of(&ctx.agent),
    } }))?;
    if let Some(a) = account {
        if !keep {
            delete_module_account(sys, &a)?;
        } else if keep_module_account(sys, &a)? {
            tell_kept(&mut r, caller, sys, &a, &ctx.agent_room);
        }
    }
    Ok(r)
}

fn agent_removed(agent_id: &str) -> String {
    error(
        "flotte.agent_removed",
        409,
        "the agent is being removed",
        "Wait until the removal has finished, or see its error on the fleet page.",
        json!({ "agent": agent_id }),
    )
}

/// Whether the agent, as far as the carrier reads it, is being removed.
fn is_removing(sys: &dyn Host, agent_id: &str) -> bool {
    sys.get(agent_id)
        .is_ok_and(|a| attr_str(&a, AGENT, "state") == "removing")
}

/// 409 `flotte.agent_removed` for an agent that is being removed: its session takes no new job.
fn not_removed(ctx: &Ctx) -> Result<(), String> {
    if attr_str(&ctx.agent, AGENT, "state") != "active" {
        return Err(agent_removed(&ctx.agent_id));
    }
    Ok(())
}

/// Removes an agent: ends every assignment at its room, unbinds its account, ends the job under
/// way and puts the removal (`flotte:WipeJob`) at its session for the drone, all in one order; the
/// drone's report (`reportWipe`) deletes the objects once the home is gone. Called again, it writes
/// nothing and says where the removal stands: `wiping`, or `failed` once the kernel gave it up
/// (trying again is done in the kernel's failure list, not here). An account the
/// module made for the agent ends its tokens and is deleted in the same operation; one a tenant
/// administrator made stays as it is, only unbound. With `account: "keep"` the module's account is
/// switched off instead of deleted ([`keep_module_account`]). When the kernel refuses to delete the account
/// (it holds assignments or memberships outside the module's rooms), the whole operation is
/// aborted and the agent stays.
pub fn remove_agent(caller: &dyn Host, sys: &dyn Host, p: &Value) -> Result<Value, String> {
    let agent_id = param(p, "agent")?;
    let keep = keeps_account(p, "account")?;
    let probe = match p.get("probe") {
        None | Some(Value::Null) => true,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(bad_parameters("probe", "Give true or false.")),
    };
    let room = module_room(sys)?;
    require(caller, &room, ADMIN_RIGHT)?;
    readable(caller, agent_id, AGENT)?;
    let ctx = ctx_of_agent(sys, agent_id)?;
    let t = now(sys)?;
    if let Some(w) = job::wipe(&ctx.session) {
        let state = if w.failed.is_some() {
            "failed"
        } else {
            "wiping"
        };
        return Ok(
            json!({ "agent": agent_id, "job": ctx.session_id, "seq": null, "state": state, "foreignAccount": null, "accountKept": null }),
        );
    }
    // nothing is said to be gone that was not read for sure, and what could not be deleted later is
    // refused now
    foreign::sure_of(sys, first_ref(&ctx.agent, "account").as_deref(), &ctx.agent)?;
    if let Some(screen) = &ctx.screen_id {
        object(sys, screen, SCREEN)?;
    }
    // refused before anything is written: a code being redeemed would leave a token in a home that
    // is about to go, and a start being carried out would make the home again after it went. Any
    // other job is ended
    if let Some(j) = job::read(&ctx.session, Part::Run).filter(|j| j.state == JobState::Claimed) {
        match (j.kind.as_str(), j.standing(t)) {
            ("enroll", _) => return Err(enroll_pending(agent_id, &ctx.session_id, &j)),
            ("start", Standing::Running(until)) => {
                return Err(job_pending(&ctx.session_id, &j, until, t));
            }
            _ => {}
        }
    }
    // after every check, before anything is written: what would hold up the deletion of the agent
    // when its home is gone, and of the account at the end of this order
    if probe {
        blockers::agent(caller, sys, &ctx)?;
    }
    let account = first_ref(&ctx.agent, "account");
    if !keep {
        account_free(caller, sys, &ctx, account.as_deref(), "account")?;
    }
    // the session first: it carries the version this rests on
    let mut ops = vec![update(&ctx.session_id, SESSION, json!({ "holders": [] }))];
    let mut hs = holders(&ctx.session);
    hs.extend(strays(&pane_rights(sys)?, &ctx.session, None));
    ops.extend(end_assignments(sys, &hs));
    for a in account_ends(sys, &ctx)? {
        ops.push(json!({ "op": "delete", "id": a }));
    }
    let foreign = foreign_account(sys, &ctx, account.as_deref());
    ops.push(unlink(agent_id, "flotte:Agent.account"));
    ops.push(unlink(&ctx.session_id, "flotte:Session.account"));
    // what the agent and the session say of the account from now on: nothing of one that goes with
    // this operation or is gone already, and that one the module keeps is switched off. Any other
    // stays as it is
    let left = match &account {
        Some(a) if module_account(sys, a)? => keep.then_some(false),
        Some(a) => Some(!sys.get(a).is_ok_and(|a| deactivated(&a))),
        None => None,
    };
    ops.push(update(
        agent_id,
        AGENT,
        json!({ "state": "removing", "accountAssignment": null, "accountActive": left, "sealedCode": null, "sealedAt": null }),
    ));
    if left.is_none() {
        ops.push(update(
            &ctx.session_id,
            SESSION,
            json!({ "accountId": null }),
        ));
    }
    ops.extend(job::end_run(&ctx.session_id, &ctx.session, t));
    ops.push(job::ask_wipe(
        &ctx.session_id,
        &time::iso(t),
        Some(&caller.me()),
    ));
    // both as read: a job at the session, or a new link at the agent, may have come in between
    sys.order(&json!({ "ops": ops, "expectVersions": {
        ctx.session_id.as_str(): version_of(&ctx.session), agent_id: version_of(&ctx.agent),
    } }))?;
    let mut r = json!({ "agent": agent_id, "job": ctx.session_id, "seq": null, "state": "wiping", "foreignAccount": foreign, "accountKept": null });
    // an account the module made ends its tokens and is deleted: it no longer counts against
    // its sponsor's limit. Or it is kept, switched off
    if let Some(a) = account {
        if !keep {
            delete_module_account(sys, &a)?;
        } else if keep_module_account(sys, &a)? {
            tell_kept(&mut r, caller, sys, &a, &ctx.agent_room);
        }
    }
    Ok(r)
}

/// The order operations that delete an agent whose home is gone: its snapshot, its session with
/// every part (also a failure that hangs there), the agent with its task, and its room. The kernel
/// ends every assignment at the room with it, each as if the carrier ended it by hand: one with a
/// right the carrier does not hold refuses the whole order. Its slot is free then.
///
/// From kernel 0.13.0-beta.1 on, a reference from outside to any of them refuses the order as a whole
/// (`object.referenced`), at its end, where this code no longer runs: the caller gets the kernel's error.
///
/// The agent is held before it is read: `syncTasks` attaches and takes off its task while the
/// removal waits, and an order made for the other state is refused. The others carry a task only
/// when somebody with the rights for it put one there.
fn delete_agent(sys: &dyn Host, ctx: &Ctx) -> Result<Vec<Value>, String> {
    sys.order(&json!([{ "op": "hold", "id": ctx.agent_id }]))?;
    if let Some(screen) = &ctx.screen_id {
        object(sys, screen, SCREEN)?;
    }
    let mut ops = Vec::new();
    for id in ctx
        .screen_id
        .iter()
        .chain([&ctx.session_id, &ctx.agent_id, &ctx.agent_room])
    {
        ops.extend(deletion(sys, id)?);
    }
    Ok(ops)
}

/// The fleet's drone removed the agent's home: deletes the agent. The drone calls it with its lock
/// on the session (`I3cm-Lock`), which the kernel lets the module write with; called again after it
/// worked, the session is gone (404).
pub fn report_wipe(caller: &dyn Host, sys: &dyn Host, p: &Value) -> Result<Value, String> {
    let session_id = param(p, "session")?;
    readable(caller, session_id, SESSION)?;
    let ctx = drone_ctx(caller, sys, ctx_of_session(sys, session_id)?)?;
    if attr_str(&ctx.agent, AGENT, "state") != "removing" || job::wipe(&ctx.session).is_none() {
        return Err(error(
            "flotte.job_closed",
            409,
            "no removal waits at the session",
            "Do nothing; release the lock.",
            json!({ "job": session_id }),
        ));
    }
    sys.order(&json!(delete_agent(sys, &ctx)?))?;
    Ok(json!({ "agent": ctx.agent_id, "removed": true }))
}

// ---------------------------------------------------------------------------------------------
// Sessions

pub fn start_session(caller: &dyn Host, sys: &dyn Host, p: &Value) -> Result<Value, String> {
    let agent_id = param(p, "agent")?;
    readable(caller, agent_id, AGENT)?;
    let ctx = ctx_of_agent(sys, agent_id)?;
    if !may_start(caller, &ctx.agent_room)? {
        return Err(denied(START_RIGHT));
    }
    let me = caller.me();
    if sys.get(&me).is_ok_and(|a| never_starts(&a)) {
        return Err(error(
            "flotte.bad_starter",
            422,
            "an agent account another module made does not start sessions",
            "A person, or an agent account a tenant administrator made, starts the session.",
            json!({ "reason": "moduleAgent", "agent": agent_id }),
        ));
    }
    not_removed(&ctx)?;
    if attr_str(&ctx.fleet, FLEET, "state") != "running" {
        return Err(error(
            "flotte.fleet_not_running",
            409,
            "the fleet's drone has not reported yet",
            "Start the fleet's drone, or wait until it has registered.",
            json!({ "fleet": ctx.fleet_id }),
        ));
    }
    let state = ctx.session_state();
    if state != "stopped" && state != "exited" {
        return Err(error(
            "flotte.session_running",
            409,
            "the session runs or is starting",
            "Stop the session first.",
            json!({ "state": state }),
        ));
    }
    let t = now(sys)?;
    let Over::Write = over_run(&ctx, "start", t)? else {
        return Err(inconsistent("job", &ctx.session_id, &[]));
    };
    let owner = assign(sys, PANE_OWNER, &me, &ctx.agent_room)?;
    let hs = vec![Holder {
        mode: "owner".into(),
        account: me.clone(),
        assignment: owner,
    }];
    let mut ops = vec![update(
        &ctx.session_id,
        SESSION,
        json!({ "state": "starting", "stateSince": time::iso(t), "startedAt": time::iso(t), "starter": me, "holders": holder_strings(&hs) }),
    )];
    // rights of an earlier run end with the new one, recorded or not
    let mut old = holders(&ctx.session);
    old.extend(strays(&pane_rights(sys)?, &ctx.session, None));
    old.retain(|h| h.assignment != hs[0].assignment);
    ops.extend(end_assignments(sys, &old));
    let (w, seq) = write_job(&ctx, Part::Run, "start", &me, t, Map::new());
    ops.extend(w);
    order_at_session(sys, &ctx, &ops)?;
    Ok(json!({ "session": ctx.session_id, "state": "starting", "job": ctx.session_id, "seq": seq }))
}

pub fn stop_session(caller: &dyn Host, sys: &dyn Host, p: &Value) -> Result<Value, String> {
    let agent_id = param(p, "agent")?;
    readable(caller, agent_id, AGENT)?;
    let ctx = ctx_of_agent(sys, agent_id)?;
    if !may_stop(caller, &ctx.agent_room)? {
        return Err(denied(START_RIGHT));
    }
    not_removed(&ctx)?;
    if ctx.session_state() == "stopped" {
        return Err(error(
            "flotte.session_not_running",
            409,
            "the session does not run",
            "Start it first.",
            json!({ "state": "stopped" }),
        ));
    }
    let t = now(sys)?;
    // a stop under way already does what is asked
    if let Over::Same(j) = over_run(&ctx, "stop", t)? {
        return Ok(json!({ "session": ctx.session_id, "job": ctx.session_id, "seq": j.seq }));
    }
    let mut ops = vec![update(&ctx.session_id, SESSION, json!({ "holders": [] }))];
    let mut old = holders(&ctx.session);
    old.extend(strays(&pane_rights(sys)?, &ctx.session, None));
    ops.extend(end_assignments(sys, &old));
    let (w, seq) = write_job(&ctx, Part::Run, "stop", &caller.me(), t, Map::new());
    ops.extend(w);
    order_at_session(sys, &ctx, &ops).map_err(|e| invited_stops_nothing(agent_id, e))?;
    Ok(json!({ "session": ctx.session_id, "job": ctx.session_id, "seq": seq }))
}

/// The kernel's refusal of a stop that would end pane rights in an order of an agent a person
/// invited, in the module's own words. The module cannot ask beforehand who is such an agent. Any
/// other error is passed on as it is.
fn invited_stops_nothing(agent: &str, e: String) -> String {
    match kernel_refusal(&e) {
        Some((id, reason)) if id == "grant.reserved" && reason == "delegated" => error(
            "flotte.invited_agent",
            422,
            "an agent a person invited cannot stop this session: a stop ends the pane rights of the run",
            "A person, or an agent account that was not invited, stops the session.",
            json!({ "reason": reason, "agent": agent, "kernelError": id }),
        ),
        _ => e,
    }
}

fn share_check(caller: &dyn Host, sys: &dyn Host, agent_id: &str) -> Result<Ctx, String> {
    readable(caller, agent_id, AGENT)?;
    let ctx = ctx_of_agent(sys, agent_id)?;
    if !may_share(caller, &ctx.agent_room)? {
        return Err(denied(SHARE_RIGHT));
    }
    Ok(ctx)
}

pub fn share_pane(caller: &dyn Host, sys: &dyn Host, p: &Value) -> Result<Value, String> {
    let agent_id = param(p, "agent")?;
    let to = param(p, "to")?;
    let mode = param(p, "mode")?;
    let profile = match mode {
        "write" => PANE_WRITER,
        "read" => PANE_VIEWER,
        _ => return Err(bad_parameters("mode", "Give `read` or `write`.")),
    };
    let ctx = share_check(caller, sys, agent_id)?;
    not_removed(&ctx)?;
    let person = sys
        .get(to)
        .ok()
        .filter(|a| account_kind(a) == AccountKind::Person && !deactivated(a));
    if person.is_none() {
        return Err(error(
            "flotte.human_required",
            422,
            "the right to a pane is passed on to people only",
            "Name the account of a person.",
            json!({ "to": to }),
        ));
    }
    let mut hs = holders(&ctx.session);
    let astray = strays(&pane_rights(sys)?, &ctx.session, Some(to));
    if hs
        .iter()
        .any(|h| h.account == to && (h.mode == "owner" || (h.mode == mode && astray.is_empty())))
    {
        return Ok(json!({ "agent": agent_id, "to": to, "mode": mode, "unchanged": true }));
    }
    let mut old: Vec<Holder> = hs.iter().filter(|h| h.account == to).cloned().collect();
    old.extend(astray);
    hs.retain(|h| h.account != to);
    let asg = assign(sys, profile, to, &ctx.agent_room)?;
    hs.push(Holder {
        mode: mode.into(),
        account: to.into(),
        assignment: asg,
    });
    // a removal (or another share) that came in between is not written over: the kernel then rolls
    // the whole operation back, the assignment made above with it
    let mut ops = vec![update(
        &ctx.session_id,
        SESSION,
        json!({ "holders": holder_strings(&hs) }),
    )];
    ops.extend(end_assignments(sys, &old));
    order_at_session(sys, &ctx, &ops)?;
    Ok(json!({ "agent": agent_id, "to": to, "mode": mode }))
}

/// Ends the rights to the pane the module gave a person, also one that `holders` does not name. The
/// right of whoever started the run stays. So does one this module did not make; to a caller who
/// reads that assignment the answer then says `byHand`, or `otherOrigin` with its origin, since the
/// person still has access.
pub fn unshare_pane(caller: &dyn Host, sys: &dyn Host, p: &Value) -> Result<Value, String> {
    let agent_id = param(p, "agent")?;
    let to = param(p, "to")?;
    let ctx = share_check(caller, sys, agent_id)?;
    let mut hs = holders(&ctx.session);
    let rights = pane_rights(sys)?;
    let mut gone: Vec<Holder> = hs
        .iter()
        .filter(|h| h.account == to && h.mode != "owner")
        .cloned()
        .collect();
    gone.extend(strays(&rights, &ctx.session, Some(to)));
    let mut answer = json!({ "agent": agent_id, "to": to });
    for r in unrecorded(&rights, &ctx.session) {
        // the module reads them all; what the caller cannot read is not told, as in `overview`
        if r.ours() || r.holder.account != to || caller.get(&r.holder.assignment).is_err() {
            continue;
        }
        if r.by_hand() {
            answer["byHand"] = json!(true);
        } else {
            answer["otherOrigin"] = json!(r.origin);
        }
    }
    if gone.is_empty() {
        answer["unchanged"] = json!(true);
        return Ok(answer);
    }
    hs.retain(|h| !(h.account == to && h.mode != "owner"));
    // a share, a stop or a start that came in between is not written over
    let mut ops = vec![update(
        &ctx.session_id,
        SESSION,
        json!({ "holders": holder_strings(&hs) }),
    )];
    ops.extend(end_assignments(sys, &gone));
    order_at_session(sys, &ctx, &ops)?;
    Ok(answer)
}

/// Snapshot jobs written on `today` for a session (the day's counter on its snapshot part).
fn screen_jobs(session: &Value, today: &str) -> usize {
    if job::value(session, Part::Screen, "day").and_then(Value::as_str) != Some(today) {
        return 0;
    }
    job::value(session, Part::Screen, "count")
        .and_then(Value::as_u64)
        .unwrap_or(0) as usize
}

/// Snapshot jobs written on `today` for the whole fleet: one query over the sessions that had
/// one, not a read of every agent.
fn fleet_screen_jobs(sys: &dyn Host, ctx: &Ctx, today: &str) -> Result<usize, String> {
    let agents: std::collections::BTreeSet<String> = all_ends(sys, &ctx.fleet_id, "agents")?
        .into_iter()
        .collect();
    Ok(query_all(
        sys,
        SESSION,
        json!({ "where": format!("screenDay = '{today}'"), "references": true, "limit": 500 }),
    )?
    .iter()
    .filter(|s| first_ref(s, "agent").is_some_and(|a| agents.contains(&a)))
    .map(|s| screen_jobs(s, today))
    .sum())
}

/// The session the kernel resolved for a pane route: `object` is the session, `agent` the agent
/// account the route names, which must be the session's account. Nothing else reaches the
/// operation; any other parameter is refused.
fn pane_target(
    caller: &dyn Host,
    sys: &dyn Host,
    p: &Value,
    allowed: &[&str],
) -> Result<Ctx, String> {
    if let Some(m) = p.as_object()
        && let Some(k) = m.keys().find(|k| !allowed.contains(&k.as_str()))
    {
        return Err(bad_parameters(
            k,
            "The kernel passes only `agent` and `object` (and `keys`, `enter` for input).",
        ));
    }
    let agent = param(p, "agent")?;
    let session_id = param(p, "object")?;
    readable(caller, session_id, SESSION)?;
    let ctx = ctx_of_session(sys, session_id)?;
    if attr_str(&ctx.session, SESSION, "accountId") != agent {
        return Err(bad_parameters(
            "agent",
            "`agent` must be the account of the session named by `object`.",
        ));
    }
    not_removed(&ctx)?;
    Ok(ctx)
}

/// What `showPane` finds at a session: the answer without a new job, and whether to ask for one.
struct Shown {
    ctx: Ctx,
    out: Value,
    fetch: Fetch,
    t: i64,
    /// today's snapshot jobs of the session
    mine: usize,
}

/// `fleet`: today's snapshot jobs of the fleet, counted once per call.
fn shown_pane(
    caller: &dyn Host,
    sys: &dyn Host,
    p: &Value,
    fleet: &mut Option<usize>,
) -> Result<Shown, String> {
    let ctx = pane_target(caller, sys, p, &["agent", "object"])?;
    let session_id = ctx.session_id.as_str();
    let state = ctx.session_state();
    let since = attr_str(&ctx.session, SESSION, "stateSince");
    let screen_id = ctx
        .screen_id
        .clone()
        .ok_or_else(|| inconsistent("session without screen", session_id, &[]))?;
    if readable(caller, &screen_id, SCREEN).is_err() {
        let out = json!({ "session": session_id, "state": state, "stateSince": since, "reason": "no_screen_right" });
        return Ok(Shown {
            ctx,
            out,
            fetch: Fetch::No,
            t: 0,
            mine: 0,
        });
    }
    let shot = object(sys, &screen_id, SCREEN)?;
    let at = attr_time(&shot, SCREEN, "at");
    let text = if at.is_some() {
        sys.text(&screen_id, SCREEN_TEXT).unwrap_or_default()
    } else {
        String::new()
    };
    let t = now(sys)?;
    let today = time::day(t);
    let mine = screen_jobs(&ctx.session, &today);
    let open = job::read(&ctx.session, Part::Screen)
        .is_some_and(|j| j.state == JobState::Open && j.running(t));
    let out = json!({
        "session": session_id, "state": state, "stateSince": since,
        "text": text, "at": at.map(time::iso), "ageSeconds": at.map(|a| (t - a) / 1000),
        "paneRef": attr_str(&shot, SCREEN, "paneRef"),
    });
    // the fleet's budget is counted only when a job would be written: a page that follows a pane
    // asks every few seconds
    let mut fetch = rules::fetch(&state, at, open, mine, 0, t);
    if matches!(fetch, Fetch::Yes) {
        let fleet = match *fleet {
            Some(n) => n,
            None => *fleet.insert(fleet_screen_jobs(sys, &ctx, &today)?),
        };
        fetch = rules::fetch(&state, at, open, mine, fleet, t);
    }
    Ok(Shown {
        ctx,
        out,
        fetch,
        t,
        mine,
    })
}

pub fn show_pane(caller: &dyn Host, sys: &dyn Host, p: &Value) -> Result<Value, String> {
    let mut fleet = None;
    let mut seen = shown_pane(caller, sys, p, &mut fleet)?;
    // someone else may ask for a snapshot at the same moment. The kernel would refuse the second
    // job (`type.already_attached`) and with it the whole answer. So the session is held first and
    // read anew: whoever comes second finds the job open
    if matches!(seen.fetch, Fetch::Yes) {
        sys.order(&json!([{ "op": "hold", "id": seen.ctx.session_id }]))?;
        seen = shown_pane(caller, sys, p, &mut fleet)?;
    }
    let Shown {
        ctx,
        mut out,
        fetch,
        t,
        mine,
    } = seen;
    match fetch {
        Fetch::Yes => {
            let mut extra = Map::new();
            extra.insert("day".into(), json!(time::day(t)));
            extra.insert("count".into(), json!(mine + 1));
            let (w, seq) = write_job(&ctx, Part::Screen, "screen", &caller.me(), t, extra);
            // the session is held: nobody wrote it since it was read
            sys.order(&json!(w))?;
            out["job"] = json!(ctx.session_id);
            out["seq"] = json!(seq);
        }
        Fetch::Budget => out["budget"] = json!(true),
        Fetch::No => {}
    }
    Ok(out)
}

/// What typing into a pane takes: `write` on the type the module declares as its pane.
const WRITE_SESSION: &str = "write@flotte:Session";

pub fn send_keys(caller: &dyn Host, sys: &dyn Host, p: &Value) -> Result<Value, String> {
    let ctx = pane_target(caller, sys, p, &["agent", "object", "keys", "enter"])?;
    let session_id = ctx.session_id.as_str();
    // the agent account holds `write` on its session only to register its pane; it never types
    // into its own pane through the kernel
    if caller.me() == attr_str(&ctx.session, SESSION, "accountId") {
        return Err(error(
            "flotte.own_pane",
            422,
            "an agent account does not type into its own pane",
            "A person or another agent with a pane profile types into this pane.",
            json!({ "agent": attr_str(&ctx.session, SESSION, "accountId") }),
        ));
    }
    let keys = p
        .get("keys")
        .and_then(Value::as_str)
        .ok_or_else(|| bad_parameters("keys", "Give the input as a string."))?;
    let enter = match p.get("enter") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => return Err(bad_parameters("enter", "Give true or false.")),
    };
    // as the kernel's input route asks: the pane type alone, whatever else the session carries
    if !caller.may(session_id, WRITE_SESSION)? {
        return Err(denied("write on the session"));
    }
    if let Err(b) = rules::check_keys(keys) {
        let (reason, params) = match b {
            rules::BadText::TooLong(n) => (
                "too_long",
                json!({ "reason": "too_long", "chars": n, "limit": rules::MAX_KEYS }),
            ),
            rules::BadText::Control { at, code } => (
                "control",
                json!({ "reason": "control", "at": at, "code": code }),
            ),
        };
        let _ = reason;
        return Err(error(
            "flotte.bad_text",
            400,
            "the input is too long or has control characters",
            "Send at most 1,024 characters without control characters; use `enter` for Enter.",
            params,
        ));
    }
    if keys.is_empty() && !enter {
        return Err(bad_parameters("keys", "Give some input, or `enter: true`."));
    }
    let state = ctx.session_state();
    if !rules::TYPABLE.contains(&state.as_str()) {
        return Err(error(
            "flotte.session_not_running",
            409,
            "the program in the pane does not run",
            "Start the session first.",
            json!({ "state": state }),
        ));
    }
    let t = now(sys)?;
    let Over::Write = over_run(&ctx, "keys", t)? else {
        return Err(inconsistent("job", session_id, &[]));
    };
    let (w, seq) = write_job(
        &ctx,
        Part::Run,
        "keys",
        &caller.me(),
        t,
        job::input(keys, enter, t),
    );
    order_at_session(sys, &ctx, &w)?;
    Ok(json!({ "job": session_id, "seq": seq, "state": "open" }))
}

// ---------------------------------------------------------------------------------------------
// The drone

/// The drone's job: the session named by `job`, with the part's job of number `seq`. Without
/// `seq` the drone is older than the module's jobs.
fn job_ctx(
    caller: &dyn Host,
    sys: &dyn Host,
    p: &Value,
    part: Part,
) -> Result<(Ctx, Option<Job>, i64), String> {
    let session_id = param(p, "job")?;
    let seq = match p.get("seq") {
        None | Some(Value::Null) => return Err(drone_outdated(None)),
        Some(v) => v.as_i64().filter(|n| *n >= 1).ok_or_else(|| {
            bad_parameters("seq", "Give the job's number as read from the session.")
        })?,
    };
    readable(caller, session_id, SESSION)?;
    let ctx = drone_ctx(caller, sys, ctx_of_session(sys, session_id)?)?;
    let j = job::read(&ctx.session, part).filter(|j| j.seq == seq);
    Ok((ctx, j, seq))
}

fn refusal(r: rules::JobRefusal, job: &str, seq: i64) -> String {
    let (desc, hint) = match r {
        rules::JobRefusal::Taken => (
            "the job is no longer open, or another job took its place",
            "Read the session again and carry out what is open there.",
        ),
        rules::JobRefusal::Expired => (
            "the input came too long ago and is not typed",
            "Do nothing; the caller sees it as expired.",
        ),
        rules::JobRefusal::NotClaimed => (
            "the job must be claimed before it is reported",
            "Call claimJob first.",
        ),
        rules::JobRefusal::Closed => ("the job is closed", "Do nothing."),
    };
    error(
        r.error_id(),
        409,
        desc,
        hint,
        json!({ "job": job, "seq": seq }),
    )
}

pub fn claim_job(caller: &dyn Host, sys: &dyn Host, p: &Value) -> Result<Value, String> {
    let (ctx, j, seq) = job_ctx(caller, sys, p, Part::Run)?;
    let sid = ctx.session_id.clone();
    let j = j.ok_or_else(|| refusal(rules::JobRefusal::Taken, &sid, seq))?;
    let t = now(sys)?;
    rules::claim(&j.kind, j.state, j.times, t).map_err(|r| refusal(r, &sid, seq))?;
    // the answer carries the input; the part keeps it no longer than this order
    let input = job::input_of(&ctx.session);
    let mut claimed = json!({ "state": "claimed", "claimedAt": time::iso(t) });
    if j.kind == "keys"
        && let Some(c) = claimed.as_object_mut()
    {
        c.extend(job::input_taken());
    }
    let mut ops = vec![job::update(&sid, Part::Run, claimed)];
    ops.extend(drone_heard(&ctx));
    sys.order(&json!({
        "ops": ops,
        "expectVersions": { sid.as_str(): version_of(&ctx.session) },
    }))?;
    let mut extra = json!({});
    if j.kind == "enroll" {
        // the sealed code and the way to redeem it; the drone alone can open it
        extra = json!({
            "sealed": attr_str(&ctx.agent, AGENT, "sealedCode"),
            "via": redeem_via(&attr_str(&ctx.agent, AGENT, "accountOrigin")),
        });
    }
    // the account an enrolment is for is the agent's; every other job keeps the session's copy
    let account = match j.kind.as_str() {
        "enroll" => first_ref(&ctx.agent, "account")
            .unwrap_or_else(|| attr_str(&ctx.session, SESSION, "accountId")),
        _ => attr_str(&ctx.session, SESSION, "accountId"),
    };
    let mut out = json!({
        "job": sid, "seq": seq, "kind": j.kind, "state": "claimed", "session": sid,
        "account": account,
        "paneRef": j.pane_ref,
        "payload": if j.kind == "keys" { input } else { Value::Null },
        "enter": job::value(&ctx.session, Part::Run, "enter").and_then(Value::as_bool).unwrap_or(false),
        "agent": { "id": ctx.agent_id, "name": attr_str(&ctx.agent, AGENT, "name"), "slot": attr_i64(&ctx.agent, AGENT, "slot"), "profile": attr_str(&ctx.agent, AGENT, "profile") },
    });
    if let (Some(o), Some(e)) = (out.as_object_mut(), extra.as_object()) {
        o.extend(e.clone());
    }
    Ok(out)
}

fn bad_report(reason: &str, params: Value) -> String {
    let mut p = params;
    p["reason"] = json!(reason);
    error(
        "flotte.bad_report",
        400,
        "the report does not fit the job, the session or the snapshot grammar",
        "Report a known state, a valid paneRef and a snapshot within the grammar.",
        p,
    )
}

fn check_screen(p: &Value) -> Result<Option<String>, String> {
    match p.get("screen") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => match screen::check(s) {
            Ok(()) => Ok(Some(s.clone())),
            Err(r) => Err(bad_report(
                r.reason(),
                json!({ "refusal": format!("{r:?}") }),
            )),
        },
        Some(_) => Err(bad_report("screen", json!({}))),
    }
}

fn check_state(p: &Value) -> Result<Option<String>, String> {
    match opt_str(p, "state").map_err(|_| bad_report("state", json!({})))? {
        None => Ok(None),
        Some(s) if rules::REPORTED_STATES.contains(&s) => Ok(Some(s.into())),
        Some(s) => Err(bad_report("state", json!({ "state": s }))),
    }
}

fn check_pane_ref(p: &Value) -> Result<Option<String>, String> {
    match opt_str(p, "paneRef").map_err(|_| bad_report("paneRef", json!({})))? {
        None => Ok(None),
        Some("") => Ok(Some(String::new())),
        Some(r) if rules::pane_ref_ok(r) => Ok(Some(r.into())),
        Some(r) => Err(bad_report("paneRef", json!({ "paneRef": r }))),
    }
}

fn screen_ops(ctx: &Ctx, text: &str, pane_ref: &str, t: i64) -> Vec<Value> {
    let Some(id) = &ctx.screen_id else {
        return Vec::new();
    };
    vec![
        update(
            id,
            SCREEN,
            json!({ "at": time::iso(t), "paneRef": pane_ref }),
        ),
        json!({ "op": "text", "id": id, "textType": SCREEN_TEXT, "content": text }),
    ]
}

pub fn report_job(caller: &dyn Host, sys: &dyn Host, p: &Value) -> Result<Value, String> {
    let part = match opt_str(p, "part").map_err(|_| bad_report("part", json!({})))? {
        None => Part::Run,
        Some(x) => Part::parse(x).ok_or_else(|| bad_report("part", json!({ "part": x })))?,
    };
    let (ctx, j, seq) = job_ctx(caller, sys, p, part)?;
    let sid = ctx.session_id.clone();
    let j = j.ok_or_else(|| refusal(rules::JobRefusal::Closed, &sid, seq))?;
    let done = match param(p, "outcome").map_err(|_| bad_report("outcome", json!({})))? {
        "done" => true,
        "failed" => false,
        o => return Err(bad_report("outcome", json!({ "outcome": o }))),
    };
    let err = opt_str(p, "error").map_err(|_| bad_report("error", json!({})))?;
    let kind = j.kind.as_str();
    let known = if kind == "enroll" {
        rules::ENROLL_ERRORS
    } else {
        rules::JOB_ERRORS
    };
    match (done, err) {
        (false, Some(e)) if known.contains(&e) => {}
        (true, None) => {}
        _ => return Err(bad_report("error", json!({ "error": err }))),
    }
    let joined = match p.get("joined") {
        None | Some(Value::Null) => None,
        Some(Value::Bool(b)) if kind == "enroll" && done => Some(*b),
        Some(_) => return Err(bad_report("joined", json!({}))),
    };
    let state = check_state(p)?;
    let pane_ref = check_pane_ref(p)?;
    let shot = check_screen(p)?;
    let t = now(sys)?;
    let to = rules::report(kind, j.state, j.times, t, done).map_err(|r| refusal(r, &sid, seq))?;
    let mut closed = json!({ "state": to.as_str(), "closedAt": time::iso(t), "error": err });
    if part == Part::Run
        && kind == "keys"
        && let Some(c) = closed.as_object_mut()
    {
        c.extend(job::input_taken());
    }
    let mut ops = vec![job::update(&sid, part, closed)];
    ops.extend(drone_heard(&ctx));
    let old = ctx.session_state();
    let mut new_state = state.clone();
    let mut new_ref = pane_ref.clone();
    match (kind, done) {
        ("start", true) if new_state.is_none() => new_state = Some("running".into()),
        ("start", false) if old == "starting" && new_state.is_none() => {
            new_state = Some("stopped".into())
        }
        ("stop", true) if new_state.is_none() => {
            new_state = Some("stopped".into());
            new_ref = new_ref.or(Some(String::new()));
        }
        _ => {}
    }
    let mut s = Map::new();
    if let Some(ns) = &new_state
        && *ns != old
    {
        s.insert("state".into(), json!(ns));
        s.insert("stateSince".into(), json!(time::iso(t)));
    }
    if let Some(r) = &new_ref {
        s.insert("paneRef".into(), json!(r));
    }
    if !s.is_empty() {
        ops.push(update(&sid, SESSION, Value::Object(s)));
    }
    if let Some(text) = &shot {
        let r = new_ref
            .clone()
            .unwrap_or_else(|| attr_str(&ctx.session, SESSION, "paneRef"));
        ops.extend(screen_ops(&ctx, text, &r, t));
    }
    if kind == "enroll" && writes_agent(&ctx) {
        // a code redeemed for an account of the messaging module without a word on joining was
        // not redeemed at its gateway: the agent is no member
        let joined = match joined {
            None if attr_str(&ctx.agent, AGENT, "accountOrigin") == "module:a2a" => Some(false),
            j => j,
        };
        ops.push(update(
            &ctx.agent_id,
            AGENT,
            enroll_outcome(done, err, joined, j.state == JobState::Unknown),
        ));
    }
    sys.order(
        &json!({ "ops": ops, "expectVersions": { sid.as_str(): version_of(&ctx.session) } }),
    )?;
    Ok(
        json!({ "job": sid, "part": part.name(), "seq": seq, "state": to.as_str(), "session": sid, "sessionState": new_state.unwrap_or(old) }),
    )
}

/// Whether the report on the session's job `enroll` writes the agent: only while it is active and
/// still bound to the account the job was for. A report on an older delivery never comes this far:
/// its number is no longer the part's (`flotte.job_closed`).
fn writes_agent(ctx: &Ctx) -> bool {
    if attr_str(&ctx.agent, AGENT, "state") != "active" {
        return false;
    }
    let for_account = job::enroll_account(&ctx.session);
    for_account.is_empty()
        || first_ref(&ctx.agent, "account").as_deref() == Some(for_account.as_str())
}

/// The agent's enrolment after its job: enrolled (with `not_joined` when the gateway redeemed the
/// code but the member did not join), or failed with the job's error; the sealed code goes unless
/// it was surely not used.
fn enroll_outcome(done: bool, err: Option<&str>, joined: Option<bool>, late: bool) -> Value {
    if done {
        let e = (joined == Some(false)).then_some("not_joined");
        return json!({ "enroll": "enrolled", "enrollError": e, "sealedCode": null, "sealedAt": null });
    }
    // the enroller ran out of time: whether the code was used is not known, as for a job that
    // ended unknown
    let e = match err.unwrap_or("rejected") {
        "redeem_timeout" => "outcome_unknown",
        e => e,
    };
    let mut v = json!({ "enroll": "failed", "enrollError": e });
    // a late report comes after the schedule dropped the code: it stays dropped
    if late || !rules::code_stays(e) {
        v["sealedCode"] = Value::Null;
        v["sealedAt"] = Value::Null;
    }
    v
}

pub fn report_state(caller: &dyn Host, sys: &dyn Host, p: &Value) -> Result<Value, String> {
    let session_id = param(p, "session")?;
    readable(caller, session_id, SESSION)?;
    let ctx = drone_ctx(caller, sys, ctx_of_session(sys, session_id)?)?;
    let state = check_state(p)?.ok_or_else(|| bad_report("state", json!({})))?;
    let pane_ref = check_pane_ref(p)?.unwrap_or_default();
    if pane_ref.is_empty() != (state == "stopped") {
        return Err(bad_report("paneRef", json!({ "state": state })));
    }
    // the drone answers: a fleet marked silent is no longer, whatever comes of the report
    if let Some(heard) = drone_heard(&ctx) {
        sys.order(&json!([heard]))?;
    }
    let old_mail = attr(&ctx.session, SESSION, "mailSince")
        .and_then(Value::as_str)
        .map(String::from);
    // missing: unchanged; null: cleared
    let mail = match p.get("mailSince") {
        None => old_mail.clone(),
        Some(Value::Null) => None,
        Some(Value::String(m)) if time::parse(m).is_some() => Some(m.clone()),
        Some(_) => return Err(bad_report("mailSince", json!({}))),
    };
    let shot = check_screen(p)?;
    let old = ctx.session_state();
    // a start under way is finished by its job, not by a listing; and at an agent being removed
    // nothing is written: the session may be locked for the removal. Both are taken as heard, so
    // the drone does not repeat them
    if (old == "starting" && state == "stopped") || not_removed(&ctx).is_err() {
        return Ok(json!({ "session": session_id, "state": old, "unchanged": true }));
    }
    if shot.is_some() && (state == old || !rules::notable(&state)) {
        return Err(bad_report("screen_not_allowed", json!({ "state": state })));
    }
    let old_ref = attr_str(&ctx.session, SESSION, "paneRef");
    let counters = rules::Counters {
        day: attr_str(&ctx.session, SESSION, "reportDay"),
        count: attr_i64(&ctx.session, SESSION, "reportCount").unwrap_or(0),
        last: attr_time(&ctx.session, SESSION, "lastReportAt"),
    };
    let t = now(sys)?;
    let other = old_mail != mail || old_ref != pane_ref;
    match rules::report_state(&old, &state, other, &counters, t) {
        Report::Unchanged => Ok(json!({ "session": session_id, "state": old, "unchanged": true })),
        Report::Budget { retry_after } => Err(error(
            "flotte.report_budget",
            409,
            "the session's report budget is used up for now",
            "Keep only the newest state and report it once after retryAfter seconds.",
            json!({ "retryAfter": retry_after }),
        )),
        Report::Accept(c) => {
            let mut s = json!({ "paneRef": pane_ref, "mailSince": mail, "reportDay": c.day, "reportCount": c.count, "lastReportAt": c.last.map(time::iso) });
            if state != old {
                s["state"] = json!(state);
                s["stateSince"] = json!(time::iso(t));
            }
            let mut ops = vec![update(session_id, SESSION, s)];
            if let Some(text) = &shot {
                ops.extend(screen_ops(&ctx, text, &pane_ref, t));
            }
            sys.order(&json!(ops))?;
            Ok(json!({ "session": session_id, "state": state }))
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Data sources for the pages (as the caller)

/// The session part of an overview entry, with the actions the caller may take, each asked as its
/// operation asks.
///
/// `rights`: the pane assignments the caller reads (tenant administrators do), asked for once and
/// only when a session's holders are shown. One that acts here without a place in `holders` is
/// listed too: `recorded` false, and `byHand`, or `origin` for one the kernel or another module made;
/// the module ends neither.
fn session_entry(
    caller: &dyn Host,
    own: Own,
    rights: &std::cell::OnceCell<Vec<PaneRight>>,
    entry: &mut Value,
    sid: &str,
    s: &Value,
    t: i64,
) {
    // the kernel names only objects the caller reads as targets of a reference: what is named here
    // need not be read to know that
    let known_account = entry["account"].as_str().map(String::from);
    let state = attr_str(s, SESSION, "state");
    let since = attr_time(s, SESSION, "stateSince");
    let shares = may_share(caller, sid).unwrap_or(false);
    // the operations on an agent refuse a caller who does not read it
    let agent = first_ref(s, "agent").is_some();
    let screen_ok = first_ref(s, "screen").is_some();
    let held = shares.then(|| {
        let mut out: Vec<Value> = holders(s)
            .iter()
            .map(|h| json!({ "mode": h.mode, "account": h.account }))
            .collect();
        // whoever may not list assignments sees the recorded ones
        let rights = rights.get_or_init(|| pane_rights(caller).unwrap_or_default());
        let seen = unrecorded(rights, s);
        let seen = seen.iter().filter(|r| !r.holder.account.is_empty());
        out.extend(seen.map(|r| {
            let mut e = json!({ "mode": r.holder.mode, "account": r.holder.account, "recorded": false, "byHand": r.by_hand() });
            if !r.ours() && !r.by_hand() {
                e["origin"] = json!(r.origin);
            }
            e
        }));
        out
    });
    entry["session"] = json!({
        "id": sid, "state": state, "stateSince": since.map(time::iso),
        "mailSince": attr(s, SESSION, "mailSince"), "startedBy": attr(s, SESSION, "starter"),
        "startedAt": attr(s, SESSION, "startedAt"),
        // a start still pending after 30 s: the drone does not answer
        "droneSilent": state == "starting" && since.is_some_and(|x| t - x > rules::KEYS_TTL_MS),
        "holders": held,
    });
    let id = attr_str(s, SESSION, "accountId");
    if entry.get("account").is_none_or(Value::is_null) {
        entry["account"] = if id.is_empty() {
            Value::Null
        } else {
            json!(id)
        };
    }
    // registered: the agent linked its session itself. The link shows only to a caller who
    // reads the account; for others it stays unknown (null).
    entry["registered"] = if id.is_empty() {
        json!(false)
    } else if first_ref(s, "account").as_deref() == Some(id.as_str()) {
        json!(true)
    } else if caller.me() == id || known_account.as_ref() == Some(&id) || caller.get(&id).is_ok() {
        json!(false)
    } else {
        Value::Null
    };
    // as `may_stop` decides, from the two answers already here
    let starts = if agent {
        may_start(caller, sid)
    } else {
        Ok(false)
    };
    entry["canStart"] = json!(own.starts && starts == Ok(true));
    entry["canStop"] = json!(agent && starts.is_ok_and(|starts| starts || shares));
    entry["canShare"] = json!(agent && own.person && shares);
    // asked as `sendKeys` asks: `write` on the session's own type, and never the agent's account
    // at its own pane (it holds that right only to register the pane)
    let own_pane = caller.me() == attr_str(s, SESSION, "accountId");
    entry["canWrite"] = json!(!own_pane && caller.may(sid, WRITE_SESSION).unwrap_or(false));
    // kept for callers of earlier versions: no part on the session blocks typing any more
    entry["writeBlockedBy"] = json!([]);
    entry["canScreen"] = json!(screen_ok);
    // the job under way or the last one, for readers of the session's job part
    entry["job"] = match job::read(s, Part::Run) {
        Some(j) => json!({
            "kind": j.kind, "state": j.state.as_str(), "seq": j.seq,
            "requestedAt": j.requested_at,
            "closedAt": j.times.closed.map(time::iso),
            "error": if j.error.is_empty() { Value::Null } else { json!(j.error) },
            "inputLength": job::value(s, Part::Run, "inputLength"),
        }),
        None => Value::Null,
    };
    // where the removal of the agent stands, for readers of that part (fleet administrators)
    entry["wipe"] = match job::wipe(s) {
        Some(w) => json!({
            "requestedAt": w.requested_at,
            "waiting": w.waiting(t),
            "failed": w.failed.map(|f| json!({
                "failedAt": f.failed_at, "attempts": f.attempts, "message": f.message,
            })),
        }),
        None => Value::Null,
    };
}

/// The module's task at an object (agent or fleet), for a caller who reads it: `{subject,
/// status}`, else `null`.
fn task_of(obj: &Value) -> Value {
    if !has_type(obj, TASK) || attr_str(obj, TASK, "role") != crate::TASK_ROLE {
        return Value::Null;
    }
    json!({ "subject": attr(obj, TASK, "subject"), "status": attr(obj, TASK, "status") })
}

/// The state of the module's schedules and of the tasks module, for fleet administrators.
fn health(caller: &dyn Host) -> Value {
    let mut schedules = Vec::new();
    if let Ok(list) = caller.generator(&json!({ "action": "list" })) {
        for g in list.as_array().into_iter().flatten() {
            let name = g.get("name").and_then(Value::as_str).unwrap_or_default();
            let Some(op) = name.strip_prefix("schedule:") else {
                continue;
            };
            schedules.push(json!({
                "op": op, "id": g.get("id"), "state": g.get("state"), "failures": g.get("failures"),
            }));
        }
    }
    schedules.sort_by(|a, b| a["op"].as_str().cmp(&b["op"].as_str()));
    json!({ "schedules": schedules, "tasksOutdated": crate::tasks::outdated(caller) })
}

/// What the caller reads, by id.
type ById = std::collections::BTreeMap<String, Value>;

/// All objects of a type the caller reads, with their references.
fn list_of(caller: &dyn Host, t: &str) -> Result<ById, String> {
    let all = query_all(caller, t, json!({ "references": true, "limit": 100 }))?;
    Ok(all.into_iter().map(|o| (id_of(&o), o)).collect())
}

/// An object from a list read before, or read alone when the list does not have it: a list has only
/// objects whose part of its type the caller reads, and the object may have come after it.
fn find<'a>(caller: &dyn Host, list: &'a ById, id: &str) -> Option<std::borrow::Cow<'a, Value>> {
    use std::borrow::Cow;
    match list.get(id) {
        Some(o) => Some(Cow::Borrowed(o)),
        None => caller.get(id).ok().map(Cow::Owned),
    }
}

/// The types of other modules at the module's objects, by the id of the object.
type Marks = std::collections::BTreeMap<String, Vec<String>>;

/// The marks at every agent and session, as the carrier sees them. What cannot be read leaves no
/// mark: the page loads all the same, and the operations refuse without it.
fn foreign_marks(sys: &dyn Host) -> Marks {
    [AGENT, SESSION]
        .into_iter()
        .flat_map(|t| query_all(sys, t, json!({ "limit": 500 })).unwrap_or_default())
        .map(|o| (id_of(&o), foreign::types_at(&o)))
        .filter(|(_, types)| !types.is_empty())
        .collect()
}

/// The objects of a type that name `id` at `end`, from the list read before or, without one, from the
/// kernel: for when `id` itself does not name them, because another module's type hides them.
fn lost(caller: &dyn Host, list: &ById, t: &str, end: &str, id: &str) -> Vec<Value> {
    let read;
    let list = if list.is_empty() {
        read = list_of(caller, t).unwrap_or_default();
        &read
    } else {
        list
    };
    let names = |o: &&Value| first_ref(o, end).as_deref() == Some(id);
    list.values().filter(names).cloned().collect()
}

/// Agents and sessions are read as one list each. For each agent there remain three questions about rights
/// and at most two about its account: its state (administrators), and whether the caller reads it, unless a
/// reference tells. With `fleet` the agents of that fleet are read one by one: the lists would be longer. A
/// profile of the tenant's own that reads agents everywhere but few fleets gets a longer list than it needs;
/// the module's profiles always give both together.
///
/// The types of other modules at a fleet, an agent or its session (`foreignTypes`, left out where there
/// are none) come from the carrier (`sys`), which sees them, and only for a fleet administrator: the kernel
/// names a type to nobody who may not read it. For anybody else the carrier is not asked. It costs one more
/// list of agents and one of sessions, both without references, and a look at each fleet; with `fleet` a look
/// at each object instead of the lists.
pub fn overview(caller: &dyn Host, sys: &dyn Host, p: &Value) -> Result<Value, String> {
    let only = opt_str(p, "fleet")?;
    let t = now(caller)?;
    let module = caller
        .rooms()?
        .get(MODULE_ROOM)
        .and_then(Value::as_str)
        .map(String::from);
    let can_admin = match &module {
        Some(r) => holds(caller, r, ADMIN_RIGHT).unwrap_or(false),
        None => false,
    };
    let own = own_account(caller);
    let rights = std::cell::OnceCell::new();
    let mut seen = std::collections::BTreeSet::new();
    let mut fleets = Vec::new();
    // in this order: an agent a fleet names is in the later lists, unless it went meanwhile
    let all_fleets = query_all(caller, FLEET, json!({ "references": true, "limit": 100 }))?;
    let (listed_agents, sessions) = if only.is_some() {
        (ById::new(), ById::new())
    } else {
        let agents = if all_fleets.is_empty() {
            ById::new()
        } else {
            // without the list each agent is read alone
            list_of(caller, AGENT).unwrap_or_default()
        };
        (agents, list_of(caller, SESSION)?)
    };
    let marks = if can_admin && only.is_none() && !all_fleets.is_empty() {
        foreign_marks(sys)
    } else {
        Marks::new()
    };
    let looked = |id: &str| sys.get(id).map_or(Vec::new(), |o| foreign::types_at(&o));
    let marks_of = |id: &str| match only {
        _ if !can_admin || id.is_empty() => Vec::new(),
        Some(_) => looked(id),
        None => marks.get(id).cloned().unwrap_or_default(),
    };
    for f in all_fleets {
        let fid = id_of(&f);
        if only.is_some_and(|o| o != fid) {
            continue;
        }
        let mut agents = Vec::new();
        let mut overdue = false;
        let fleet_marks = if can_admin { looked(&fid) } else { Vec::new() };
        let mut ids = refs(&f, "agents");
        // a type of another module may hide them: each agent names its fleet too
        if !fleet_marks.is_empty() {
            let more = lost(caller, &listed_agents, AGENT, "fleet", &fid);
            ids.extend(more.into_iter().map(|a| id_of(&a)));
            ids.sort();
            ids.dedup();
        }
        for aid in ids {
            let Some(a) = find(caller, &listed_agents, &aid).filter(|a| has_type(a, AGENT)) else {
                continue;
            };
            let session = first_ref(&a, "session")
                .and_then(|sid| Some((find(caller, &sessions, &sid)?, sid)))
                .filter(|(s, _)| has_type(s, SESSION));
            let mut agent_marks = marks_of(&aid);
            let session = match session {
                None if !agent_marks.is_empty() => {
                    let s = lost(caller, &sessions, SESSION, "agent", &aid).pop();
                    s.map(|s| (id_of(&s), s))
                        .map(|(sid, s)| (std::borrow::Cow::Owned(s), sid))
                }
                s => s,
            };
            let sid = session.as_ref().map_or("", |(_, sid)| sid.as_str());
            agent_marks.extend(marks_of(sid));
            agent_marks.sort();
            agent_marks.dedup();
            let text = |k: &str| {
                let v = attr_str(&a, AGENT, k);
                if v.is_empty() { Value::Null } else { json!(v) }
            };
            let mut entry = json!({
                "id": aid, "name": attr_str(&a, AGENT, "name"), "slot": attr_i64(&a, AGENT, "slot"),
                "profile": attr_str(&a, AGENT, "profile"), "state": attr_str(&a, AGENT, "state"),
                "account": first_ref(&a, "account"),
                "accountOrigin": text("accountOrigin"), "a2aAgent": text("a2aAgent"),
                "assigned": !attr_str(&a, AGENT, "accountAssignment").is_empty(),
                "accountActive": attr(&a, AGENT, "accountActive"),
                "enroll": text("enroll"), "enrollError": text("enrollError"),
                "codeWaiting": !attr_str(&a, AGENT, "sealedCode").is_empty(),
                "sponsorChanged": attr(&a, AGENT, "sponsorChanged"),
                // kept by the carrier, which reads the fleet's drone: the same for every caller
                "wakerStale": marked_stale(&a),
                "linkedByMe": attr_str(&a, AGENT, "linkedBy") == caller.me(),
                "task": task_of(&a),
            });
            // the state of an account the module made, for its sponsor (token expiry, use of
            // the code); never a code or a token. The sponsor does not read the account itself,
            // so the reference stays hidden from them: its id comes from the copy on the session.
            let copy = || {
                session
                    .as_ref()
                    .map(|(s, _)| attr_str(s, SESSION, "accountId"))
                    .filter(|x| !x.is_empty())
            };
            // the copy is the one of the two that no type of another module hides
            let account = if agent_marks.is_empty() {
                first_ref(&a, "account").or_else(copy)
            } else {
                entry["account"] = json!(copy());
                copy()
            };
            if can_admin
                && let Some(acc) = account
                && let Ok(info) = caller.account_info(&acc)
            {
                entry["accountInfo"] = json!({
                    "active": info.get("active"), "tokens": info.get("tokens"),
                    "tokenExpires": info.get("tokenExpires"), "redeemedAt": info.get("redeemedAt"),
                    "attemptsAfterUse": info.get("attemptsAfterUse"), "lastUsed": info.get("lastUsed"),
                });
            }
            if let Some((s, sid)) = &session {
                seen.insert(sid.clone());
                session_entry(caller, own, &rights, &mut entry, sid, s, t);
                overdue |= job_overdue(s, t);
            }
            // the session may keep the id of an account that was deleted while the agent is being
            // removed: the agent says so by saying nothing of it
            if attr_str(&a, AGENT, "state") == "removing" && entry["accountActive"].is_null() {
                entry["account"] = Value::Null;
                entry["registered"] = json!(false);
            }
            if entry["account"].is_null() {
                entry["accountActive"] = Value::Null;
            }
            // the operations refuse there, whatever the caller may do
            if !(agent_marks.is_empty() && fleet_marks.is_empty()) {
                for k in ["canStart", "canStop", "canShare", "canWrite"] {
                    entry[k] = json!(false);
                }
            }
            if !agent_marks.is_empty() {
                entry["registered"] = Value::Null;
                entry["foreignTypes"] = json!(agent_marks);
            }
            agents.push(entry);
        }
        agents.sort_by_key(|a| a["slot"].as_i64().unwrap_or(0));
        let mut fleet = json!({
            "id": fid, "name": attr_str(&f, FLEET, "name"), "state": attr_str(&f, FLEET, "state"),
            "maxAgents": attr_i64(&f, FLEET, "maxAgents"), "profiles": attr_list(&f, FLEET, "profiles"),
            "drone": first_ref(&f, "drone"), "sealKey": attr_str(&f, FLEET, "sealKey"),
            "droneVersion": attr_str(&f, FLEET, "droneVersion"), "startedAt": attr(&f, FLEET, "startedAt"),
            "droneSilentSince": attr(&f, FLEET, "droneSilentSince"),
            "task": task_of(&f),
            "scheduleErrors": Some(units::stored(&f)).filter(|m| !m.is_empty()),
            "scheduleOverdue": overdue,
            "agents": agents,
        });
        if !fleet_marks.is_empty() {
            fleet["foreignTypes"] = json!(fleet_marks);
        }
        fleets.push(fleet);
    }
    fleets.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    // sessions shared with the caller (pane profiles only) whose fleet it cannot see
    let mut shared = Vec::new();
    for (sid, s) in &sessions {
        if seen.contains(sid) {
            continue;
        }
        // the agent may not be readable: the session stands in for it
        let id = first_ref(s, "agent").unwrap_or_else(|| sid.clone());
        let mut entry = json!({ "id": id, "name": attr_str(s, SESSION, "agentName"), "account": first_ref(s, "account") });
        session_entry(caller, own, &rights, &mut entry, sid, s, t);
        shared.push(entry);
    }
    shared.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    let health = if can_admin {
        health(caller)
    } else {
        Value::Null
    };
    Ok(
        json!({ "fleets": fleets, "shared": shared, "canAdmin": can_admin && own.person, "health": health, "now": time::iso(t) }),
    )
}

/// Whether `tick` should have ended a job of the session at least five minutes ago: that schedule
/// rests or cannot write the session. Told from what the caller reads.
fn job_overdue(s: &Value, now: i64) -> bool {
    [Part::Run, Part::Screen]
        .into_iter()
        .filter_map(|p| job::read(s, p))
        .any(|j| {
            let then = rules::tick(&j.kind, j.state, j.times, now - rules::SCHEDULE_BEHIND_MS);
            matches!(then, rules::Tick::Set(..))
        })
}

/// The jobs of a session, for readers of its job parts: `{session, job, screen}`, each the part
/// with its attributes, or `null`.
pub fn jobs(caller: &dyn Host, p: &Value) -> Result<Value, String> {
    let session = param(p, "session")?;
    let s = readable(caller, session, SESSION)?;
    if !caller.may(session, &format!("read@{JOB}"))? {
        return Err(denied(JOB));
    }
    Ok(json!({
        "session": session,
        "job": job::shown(&s, Part::Run),
        "screen": job::shown(&s, Part::Screen),
    }))
}

// ---------------------------------------------------------------------------------------------
// Hook and schedule

/// Whether a hook event is the one write an account other than the carrier may make: an agent
/// links `account` of its own session to its own account, and it is the account the module
/// bound to that session's agent (`Agent.account`). Unlinking is never one of them.
fn registers_own_pane(caller: &dyn Host, sys: &dyn Host, p: &Value) -> bool {
    let s = |k: &str| p.get(k).and_then(Value::as_str).unwrap_or_default();
    let me = caller.me();
    if s("on") != "link" || s("type") != SESSION || s("end") != "account" || s("other") != me {
        return false;
    }
    let Ok(ctx) = ctx_of_session(sys, s("id")) else {
        return false;
    };
    first_ref(&ctx.agent, "account").as_deref() == Some(me.as_str())
        && attr_str(&ctx.agent, AGENT, "state") == "active"
}

/// Whether a hook event is an `update` of an agent or fleet that names `tasks:Task` and nothing
/// else. The kernel runs the `update` hooks of every type an object carries, whatever types the
/// operation names, so `guard` also sees people working on a task there. Whether they may is for
/// the kernel's rights and the hooks of the tasks module; no value of this module is written. A
/// session is left out: the module puts no task there, and each write would give it a new version,
/// which the jobs and the schedule `tick` give way to.
fn writes_only_the_task(p: &Value) -> bool {
    let on_task_holder = p
        .get("type")
        .and_then(Value::as_str)
        .is_some_and(|t| t == AGENT || t == FLEET);
    on_task_holder
        && p.get("on").and_then(Value::as_str) == Some("update")
        && p.pointer("/op/op").and_then(Value::as_str) == Some("update")
        && p.pointer("/op/types")
            .and_then(Value::as_object)
            .is_some_and(|t| t.len() == 1 && t.contains_key(crate::TASK))
}

/// Whether a hook event is an `update` of a session that names the failure type of its removal and
/// nothing else. Only the kernel writes that type (it refuses anyone else with
/// `failure.kernel_only`): when a person has a failed removal tried again, it first notes who and
/// how, then takes the part off. The hooks of every type of the session see that update.
fn writes_only_the_failure(p: &Value) -> bool {
    let at_session = p
        .get("type")
        .and_then(Value::as_str)
        .is_some_and(|t| [SESSION, JOB, SCREEN_JOB, WIPE_JOB].contains(&t));
    at_session
        && p.get("on").and_then(Value::as_str) == Some("update")
        && p.pointer("/op/op").and_then(Value::as_str) == Some("update")
        && p.pointer("/op/types")
            .and_then(Value::as_object)
            .is_some_and(|t| t.len() == 1 && t.contains_key(WIPE_FAILURE))
}

/// Refuses every write to the module's objects that its carrier does not make, every object of a marker
/// type, and every type of another module at the module's objects but a task ([`foreign::refused`]). Three exceptions: the agent registers its own pane (`registers_own_pane`), an
/// update of the task an object carries is not the module's to refuse (`writes_only_the_task`), and
/// neither is the kernel's note on a failed removal (`writes_only_the_failure`). Taking
/// `flotte:WipeJob` off (which discarding the failure would do) gets an answer of its own: the
/// agent would stay `removing` for good and its home, with its token, on the host.
pub fn guard(caller: &dyn Host, sys: &dyn Host, p: &Value) -> Result<Value, String> {
    let t = p.get("type").and_then(Value::as_str).unwrap_or_default();
    if writes_only_the_task(p) || writes_only_the_failure(p) {
        return Ok(json!({}));
    }
    let on = p.get("on").and_then(Value::as_str).unwrap_or_default();
    // whoever attaches it, the carrier too; taking a type off is no matter of this module's
    if on == "attach" {
        let name = p.get("typeName").and_then(Value::as_str);
        let object = || p["id"].as_str().and_then(|id| sys.get(id).ok());
        let has_task = || object().is_some_and(|o| has_type(&o, TASK));
        let refusal = foreign::refused(t, name.unwrap_or_default(), &p["id"], has_task);
        // from 0.8 on the tasks module lets another module take its own task off only while a type of
        // that module hangs at the object
        let its_task = || {
            let role = attr_str(&object()?, TASK, "role");
            let module = role.split_once(':')?.0.to_string();
            Some(name?.split_once(':')?.0 == module)
        };
        return match refusal {
            Err(e) if its_task() != Some(true) => Err(e),
            _ => Ok(json!({})),
        };
    }
    // the hooks of this type are create, update and delete
    if t == WIPE_JOB && !["create", "update"].contains(&on) && caller.me() != sys.me() {
        return Err(error(
            "flotte.wipe_required",
            422,
            "the agent's home still has to be removed",
            "Use \"Try again\" in the failure list; the removal cannot be discarded.",
            json!({ "on": on, "type": t, "id": p.get("id") }),
        ));
    }
    if MARKERS.contains(&t) || (caller.me() != sys.me() && !registers_own_pane(caller, sys, p)) {
        return Err(error(
            "flotte.managed",
            422,
            "objects of the flotte module are written only by its operations",
            "Use the module's operations or its pages.",
            json!({ "on": p.get("on"), "type": t, "id": p.get("id") }),
        ));
    }
    Ok(json!({}))
}

/// Minutely, as the module's carrier: ages jobs (expired, failed by timeout, unknown), resets a
/// session whose start failed, deletes closed jobs after their time, and forgets the id of an
/// agent's account that was deleted outside the module. A session with a removal waiting is the
/// drone's and the kernel's: the schedule writes nothing there; an agent `removing` whose session
/// lacks the removal gets it, whatever way led there. It also shows what changed outside the module, on the agent and only on
/// a change: an assignment of `flotte:agent` that ended (`accountAssignment` emptied), an account
/// switched off or on (`accountActive`), a sponsor who is no longer `linkedBy`
/// (`sponsorChanged`, for accounts of another module, only while it reads the sponsor), and it
/// drops a sealed code older than its code. It ends or removes nothing because of these.
/// Each session is written with its agent, in a transaction of its own ([`crate::units`]); an agent
/// whose session has a removal waiting alone, so that the drone's lock and the schedule's never
/// meet at the session.
pub fn tick(h: &dyn Host, p: &Value) -> Result<Value, String> {
    let mut run = Run::new(h, "tick", 60_000, p)?;
    let sessions = query_all(h, SESSION, json!({ "references": true, "limit": 500 }))?;
    let mut agents = query_all(h, AGENT, json!({ "references": true, "limit": 500 }))?;
    let fleets = query_all(h, FLEET, json!({ "limit": 500 }))?;
    agents.sort_by_key(id_of);
    let mut sessions: std::collections::BTreeMap<String, Value> =
        sessions.into_iter().map(|s| (id_of(&s), s)).collect();
    let unsure = foreign::unsure(&fleets, sessions.values(), &agents);
    let mut work = TickWork {
        silent: fleets
            .iter()
            .filter(|f| attr(f, FLEET, "droneSilentSince").is_some())
            .map(id_of)
            .collect(),
        unbound: fleets.iter().filter(|f| unbound(f)).map(id_of).collect(),
        count: TickCount::default(),
    };
    // each agent with its session, from another agent each run; then the sessions without one
    let at = first_look(run.n, agents.len());
    agents.rotate_left(at);
    let mut found: Vec<(Option<Value>, Option<Value>)> = agents
        .into_iter()
        .map(|a| {
            let s = first_ref(&a, "session").and_then(|s| sessions.remove(&s));
            (s, Some(a))
        })
        .collect();
    found.extend(sessions.into_values().map(|s| (Some(s), None)));
    let mut waiting = Vec::new();
    let mut members = std::collections::BTreeMap::new();
    for (s, a) in &found {
        let mut u = TickUnit {
            session: s.as_ref().map(id_of),
            agent: a.as_ref().map(id_of),
            fleet: a
                .as_ref()
                .and_then(|a| first_ref(a, "fleet"))
                .unwrap_or_default(),
            silent: false,
            wiped: a
                .as_ref()
                .is_some_and(|a| attr_str(a, AGENT, "state") == "removing")
                && s.as_ref().is_some_and(|s| job::wipe(s).is_some()),
        };
        if [&u.session, &u.agent]
            .into_iter()
            .flatten()
            .any(|id| unsure.contains(id))
        {
            run.pass_over(u.id());
            continue;
        }
        members.insert(u.id().to_string(), u.fleet.clone());
        // jobs age without a single read; only what changed at the account takes some
        let reads = a.as_ref().is_some_and(|a| {
            let copy = |s: &Value| !attr_str(s, SESSION, "accountId").is_empty();
            let account = first_ref(a, "account").is_some() || s.as_ref().is_some_and(copy);
            (attr_str(a, AGENT, "state") == "active" && account)
                || account_left(a, s.as_ref()).is_some()
        });
        let account = !reads || run.may_look();
        match plan_unit(
            h,
            s.as_ref(),
            a.as_ref().filter(|_| account),
            a.as_ref(),
            work.unbound.contains(&u.fleet),
            run.start,
        ) {
            Ok(plan) if !plan.is_empty() => {
                u.silent = plan.silent;
                waiting.push(u);
            }
            Ok(_) if account => run.fine(u.id()),
            Ok(_) => run.later(u.id()),
            Err(e) => run.error(u.id(), &u.fleet, &e),
        }
    }
    run.finish(&mut work, waiting, &Notes::new(&fleets, members))?;
    let c = &work.count;
    Ok(run.answer(json!({
        "changed": c.changed, "detached": c.detached, "wipesAdded": c.wipes,
        "accountsGone": c.cleared, "agentsShown": c.shown,
    })))
}

/// A session with its agent, or one of them alone: what `tick` writes in one transaction.
struct TickUnit {
    session: Option<String>,
    agent: Option<String>,
    fleet: String,
    /// a job the drone never took ends: the fleet's drone is silent since now
    silent: bool,
    /// the agent is being removed and its session carries the removal: the session is the drone's,
    /// and only the agent is locked and written
    wiped: bool,
}

impl Unit for TickUnit {
    fn id(&self) -> &str {
        self.session
            .as_deref()
            .or(self.agent.as_deref())
            .unwrap_or_default()
    }
    fn fleet(&self) -> &str {
        &self.fleet
    }
}

/// What a run of `tick` counts.
#[derive(Default, Clone, Copy)]
struct TickCount {
    changed: usize,
    detached: usize,
    wipes: usize,
    cleared: usize,
    shown: usize,
}

/// Whether a fleet waits for a drone to register: none was bound yet, or `unbindDrone` took it off.
fn unbound(fleet: &Value) -> bool {
    attr_str(fleet, FLEET, "state") == "requested"
}

struct TickWork {
    /// the fleets whose drone is marked silent, also by this run
    silent: std::collections::BTreeSet<String>,
    /// the fleets without a drone, as the run read them
    unbound: std::collections::BTreeSet<String>,
    count: TickCount,
}

impl Work for TickWork {
    type Unit = TickUnit;
    type Done = (TickCount, bool);

    /// With the fleet when its mark is due: the job ends and the mark is set together, or neither.
    /// A later run would not set the mark, since it finds no open job any more.
    /// A session the drone may hold for the removal is not locked: its lock would refuse the
    /// unit, and the unit's lock would stand in the drone's way.
    fn objects(&self, u: &TickUnit) -> Vec<String> {
        if u.wiped {
            return u.agent.iter().cloned().collect();
        }
        let mut ids: Vec<String> = u.session.iter().chain(&u.agent).cloned().collect();
        if u.silent && !u.fleet.is_empty() && !self.silent.contains(&u.fleet) {
            ids.push(u.fleet.clone());
        }
        ids
    }

    fn plan(
        &self,
        h: &dyn Host,
        u: &TickUnit,
        now: &Objects,
    ) -> Result<Option<Step<Self::Done>>, String> {
        // it came along since the run read the lists: the next run passes the unit over
        if now.values().any(foreign::at) {
            return Ok(None);
        }
        let t = h.now_ms()?;
        let get = |id: &Option<String>| id.as_ref().and_then(|id| now.get(id));
        let (s, a) = (get(&u.session), get(&u.agent));
        let mut plan = if u.wiped {
            plan_wiped(h, u, a)?
        } else {
            // a drone may have registered since the run read the fleets
            let alone =
                self.unbound.contains(&u.fleet) && look(h, &u.fleet)?.is_some_and(|f| unbound(&f));
            plan_unit(h, s, a, a, alone, t)?
        };
        if plan.silent && !u.fleet.is_empty() && !self.silent.contains(&u.fleet) {
            match now.get(&u.fleet) {
                Some(f) if attr(f, FLEET, "droneSilentSince").is_none() => plan.ops.push(update(
                    &u.fleet,
                    FLEET,
                    json!({ "droneSilentSince": time::iso(t) }),
                )),
                Some(_) => {}
                // the job's time ran out only now, and the fleet is not locked: the next run
                None => return Ok(None),
            }
        }
        if !plan.agent.is_empty()
            && let Some(a) = &u.agent
        {
            plan.ops.push(update(a, AGENT, Value::Object(plan.agent)));
        }
        Ok(Some(Step {
            ops: plan.ops,
            done: (plan.count, plan.silent),
        }))
    }

    fn done(&mut self, u: &TickUnit, (c, silent): Self::Done, wrote: bool) {
        if !wrote {
            return;
        }
        if silent {
            self.silent.insert(u.fleet.clone());
        }
        let sum = &mut self.count;
        sum.changed += c.changed;
        sum.detached += c.detached;
        sum.wipes += c.wipes;
        sum.cleared += c.cleared;
        sum.shown += c.shown;
    }
}

/// Every minute, as the module's carrier: ends the assignments the module made that its objects do
/// not name. Versions before 0.8.0 could leave some. Pane rights are the session's ([`strays`]),
/// `flotte:agent` of another account the agent's, `flotte:drone` of another drone the fleet's
/// ([`displaced`]); a retired fleet also gives its drone free.
///
/// The kernel takes no change of assignments inside a transaction, and an order that fails outside of
/// one takes the whole run with it. So this is a schedule of its own, apart from `tick`, and a run
/// writes one object, in one order: the object first, in the version its rights were judged by, as
/// every operation does that gives such a right. Which one, chance decides anew each minute, so that
/// others get their turn beside one that fails. After three failed runs in a row the kernel rests the
/// schedule; the rights still left then stay until a tenant administrator resumes it.
pub fn end_rights(h: &dyn Host, p: &Value) -> Result<Value, String> {
    if !crate::tasks::carrier_runs(h, "endRights") {
        return Ok(json!({}));
    }
    let start = now(h)?;
    let passed = std::cell::Cell::new(0);
    let answer = |ended: usize, left: usize, e: Option<String>| {
        Ok(
            json!({ "rightsEnded": ended, "objectsLeft": left, "rightsError": e, "passedOver": passed.get() }),
        )
    };
    let (rights, found) = match left_behind(h, &passed) {
        Ok(x) => x,
        Err(e) => return answer(0, 0, Some(error_id(&e))),
    };
    if found.is_empty() {
        return answer(0, 0, None);
    }
    // an order may wait five seconds for an object, and the kernel ends the run after ten
    if now(h)? - start >= crate::units::UNIT_START_MS {
        return answer(0, found.len(), Some("too_slow".into()));
    }
    let due = p.get("scheduled").and_then(Value::as_str);
    let minute = due.and_then(time::parse).unwrap_or(start) / 60_000;
    let (t, id) = &found[any_of(minute, found.len())];
    // judged again on the object as it is now: a right given since then is named there
    let Some(o) = crate::units::look(h, id)? else {
        return answer(0, found.len() - 1, None);
    };
    if foreign::at(&o) {
        return answer(0, found.len() - 1, None);
    }
    let ends = match *t {
        SESSION => session_strays(&rights, &o),
        AGENT => match first_ref(&o, "session") {
            Some(s) => crate::units::look(h, &s)?
                .map_or(Vec::new(), |s| displaced_accounts(&rights, &o, &s)),
            None => Vec::new(),
        },
        _ => displaced_drones(&rights, &o),
    };
    let ends = end_assignments(h, &ends);
    if ends.is_empty() {
        return answer(0, found.len() - 1, None);
    }
    // the same value again: the object gets a new version, so an operation that read it before and
    // means to end the same assignments is told so
    let key = match *t {
        SESSION => "holders",
        AGENT => "accountAssignment",
        _ => "droneAssignment",
    };
    let mut ops = vec![update(id, t, json!({ key: attr(&o, t, key) }))];
    if *t == FLEET && attr_str(&o, FLEET, "state") == "retired" {
        ops = vec![
            update(id, FLEET, json!({ "droneAssignment": null })),
            unlink(id, "flotte:Fleet.drone"),
        ];
    }
    let n = ends.len();
    ops.extend(ends);
    order_at(h, &o, &ops)?;
    answer(n, found.len() - 1, None)
}

/// The assignments of the module's profiles, and the objects with some that they do not name, each
/// with its type.
type LeftBehind = (Vec<PaneRight>, Vec<(&'static str, String)>);

/// Objects with a type of another module ([`foreign::unsure`]) are left out and counted in `passed`:
/// what such an object does not name may only be hidden.
fn left_behind(h: &dyn Host, passed: &std::cell::Cell<usize>) -> Result<LeftBehind, String> {
    let [o, w, v] = PANE_PROFILES;
    // read before the objects: one given in between is not among them
    let rights = rights_with(h, &[o, w, v, AGENT_PROFILE, DRONE])?;
    let mut found = Vec::new();
    if !rights.iter().any(PaneRight::ours) {
        return Ok((rights, found));
    }
    let all = |t| query_all(h, t, json!({ "references": true, "limit": 500 }));
    let sessions: std::collections::BTreeMap<String, Value> =
        all(SESSION)?.into_iter().map(|s| (id_of(&s), s)).collect();
    let (agents, fleets) = (all(AGENT)?, all(FLEET)?);
    let unsure = foreign::unsure(&fleets, sessions.values(), &agents);
    passed.set(unsure.len());
    let sure = |o: &&Value| !unsure.contains(&id_of(o));
    for (id, s) in sessions.iter().filter(|(_, s)| sure(s)) {
        if !session_strays(&rights, s).is_empty() {
            found.push((SESSION, id.clone()));
        }
    }
    for a in agents.iter().filter(sure) {
        let s = first_ref(a, "session").and_then(|s| sessions.get(&s));
        if s.is_some_and(|s| !displaced_accounts(&rights, a, s).is_empty()) {
            found.push((AGENT, id_of(a)));
        }
    }
    for f in fleets.iter().filter(sure) {
        if !displaced_drones(&rights, f).is_empty() {
            found.push((FLEET, id_of(f)));
        }
    }
    Ok((rights, found))
}

/// The pane rights at the session that `holders` does not name; none while the agent's removal waits,
/// as they end with its room.
fn session_strays(rights: &[PaneRight], s: &Value) -> Vec<Holder> {
    if job::wipe(s).is_some() {
        return Vec::new();
    }
    strays(rights, s, None)
}

/// One of `len` places by chance (splitmix64 of `n`), the same for the same `n`.
fn any_of(n: i64, len: usize) -> usize {
    let mut x = (n as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    ((x ^ (x >> 31)) % len.max(1) as u64) as usize
}

/// What `tick` writes at one unit.
#[derive(Default)]
struct TickPlan {
    ops: Vec<Value>,
    /// changes to the agent, one update
    agent: Map<String, Value>,
    silent: bool,
    count: TickCount,
}

impl TickPlan {
    fn is_empty(&self) -> bool {
        self.ops.is_empty() && self.agent.is_empty()
    }
}

/// Plans a session, whose agent is `owner`, and an agent, if its account is to be read. `alone`: the
/// fleet has no drone.
fn plan_unit(
    h: &dyn Host,
    s: Option<&Value>,
    a: Option<&Value>,
    owner: Option<&Value>,
    alone: bool,
    t: i64,
) -> Result<TickPlan, String> {
    let mut out = TickPlan::default();
    if let Some(s) = s {
        plan_session(s, owner, alone, t, &mut out);
    }
    if let Some(a) = a {
        plan_agent(h, a, s, t, &mut out)?;
    }
    Ok(out)
}

/// Plans an agent whose session is the drone's: the agent alone. The session is not locked, so it is
/// read anew for the id of the account, and nothing is written there; that id never changes again
/// once the removal began, it only goes.
fn plan_wiped(h: &dyn Host, u: &TickUnit, a: Option<&Value>) -> Result<TickPlan, String> {
    let mut out = TickPlan::default();
    let s = match &u.session {
        Some(id) => look(h, id)?,
        None => None,
    };
    if let Some(a) = a {
        plan_removing(h, a, s.as_ref(), &mut out)?;
    }
    Ok(out)
}

/// One session: ages its jobs, and settles a start that nothing dates any more. A session whose
/// agent is being removed only gets the removal it may lack. One that counts as running without a
/// drone (`alone`) is what `unbindDrone` did not see: it is settled as there.
fn plan_session(s: &Value, agent: Option<&Value>, alone: bool, t: i64, out: &mut TickPlan) {
    let sid = id_of(s);
    if job::wipe(s).is_some() {
        return;
    }
    if agent.is_some_and(|a| attr_str(a, AGENT, "state") == "removing") {
        // every agent being removed has its removal at the session
        out.count.wipes += 1;
        out.ops.extend(job::end_run(&sid, s, t));
        out.ops.push(job::ask_wipe(&sid, &time::iso(t), None));
        return;
    }
    if alone {
        let left = left_alone(&sid, s, agent, t);
        if left.exited {
            out.count.changed += 1;
            out.ops.extend(left.ops);
            out.agent.extend(left.agent);
            return;
        }
    }
    let mut session_set = Map::new();
    for part in [Part::Run, Part::Screen] {
        let Some(j) = job::read(s, part) else {
            continue;
        };
        let kind = j.kind.as_str();
        match rules::tick(kind, j.state, j.times, t) {
            rules::Tick::Keep => {}
            rules::Tick::Set(to, err) => {
                out.count.changed += 1;
                let mut set =
                    json!({ "state": to.as_str(), "error": err, "closedAt": time::iso(t) });
                if kind == "keys"
                    && let Some(m) = set.as_object_mut()
                {
                    m.extend(job::input_taken());
                }
                out.ops.push(job::update(&sid, part, set));
                // a job the drone never took: the fleet's drone is silent since now
                out.silent |= err == Some("drone_timeout") && !alone;
                if kind == "start"
                    && matches!(to, JobState::Failed | JobState::Expired)
                    && attr_str(s, SESSION, "state") == "starting"
                {
                    session_set.insert("state".into(), json!("stopped"));
                    session_set.insert("stateSince".into(), json!(time::iso(t)));
                }
                // an enrolment the drone never took, or never reported: nobody knows whether
                // the code was used, so it goes
                if kind == "enroll" && agent.is_some() {
                    let e = err.unwrap_or(match to {
                        JobState::Unknown => "outcome_unknown",
                        _ => "drone_timeout",
                    });
                    let m = &mut out.agent;
                    m.insert("enroll".into(), json!("failed"));
                    m.insert("enrollError".into(), json!(e));
                    m.insert("sealedCode".into(), Value::Null);
                    m.insert("sealedAt".into(), Value::Null);
                }
            }
            rules::Tick::Detach => {
                out.count.detached += 1;
                out.ops.extend(job::detach(&sid, part));
            }
        }
    }
    // a session starting with no start under way (a stop displaced it and was never
    // reported): nothing dates it any more
    let start_running = job::read(s, Part::Run).is_some_and(|j| {
        j.kind == "start" && matches!(j.state, JobState::Open | JobState::Claimed)
    });
    if attr_str(s, SESSION, "state") == "starting"
        && !start_running
        && attr_time(s, SESSION, "stateSince")
            .is_none_or(|since| t - since > rules::STARTING_ORPHAN_MS)
    {
        session_set.insert("state".into(), json!("stopped"));
        session_set.insert("stateSince".into(), json!(time::iso(t)));
    }
    if !session_set.is_empty() {
        out.ops
            .push(update(&sid, SESSION, Value::Object(session_set)));
    }
}

/// The id of the account an agent being removed had, while the agent says that it is still there.
/// It is unbound; only the session keeps the id.
fn account_left(a: &Value, s: Option<&Value>) -> Option<String> {
    (attr_str(a, AGENT, "state") == "removing" && attr(a, AGENT, "accountActive").is_some())
        .then(|| s.map(|s| attr_str(s, SESSION, "accountId")))?
        .filter(|id| !id.is_empty())
}

/// One agent being removed: whether the account it had is on, off, or deleted since. Written on the
/// agent alone, since the drone may hold the session.
fn plan_removing(
    h: &dyn Host,
    a: &Value,
    s: Option<&Value>,
    out: &mut TickPlan,
) -> Result<(), String> {
    let Some(account) = account_left(a, s) else {
        return Ok(());
    };
    let now = match look(h, &account)? {
        Some(acc) => {
            let active = json!(!deactivated(&acc));
            out.count.shown += usize::from(attr(a, AGENT, "accountActive") != Some(&active));
            active
        }
        // the carrier reads every account the module made; one of someone else it may just not see
        None if attr_str(a, AGENT, "accountOrigin") == ORIGIN => {
            out.count.cleared += 1;
            Value::Null
        }
        None => return Ok(()),
    };
    if attr(a, AGENT, "accountActive") != Some(&now) {
        out.agent.insert("accountActive".into(), now);
    }
    Ok(())
}

/// One active agent: what changed at its account outside the module. `s`: its session.
fn plan_agent(
    h: &dyn Host,
    a: &Value,
    s: Option<&Value>,
    t: i64,
    out: &mut TickPlan,
) -> Result<(), String> {
    if attr_str(a, AGENT, "state") == "removing" {
        return plan_removing(h, a, s, out);
    }
    if attr_str(a, AGENT, "state") != "active" {
        return Ok(());
    }
    let account = match s {
        Some(s) => foreign::account_of(h, a, s)?,
        None => first_ref(a, "account"),
    };
    let Some(account) = account else {
        // an agent whose account was deleted outside the module (the kernel ended the
        // references with it, without a hook): the copy of the account's id on the session
        // and the id of the assignment on the agent go too, so that no page shows the
        // account as the agent's
        let Some(s) = s.filter(|s| !attr_str(s, SESSION, "accountId").is_empty()) else {
            return Ok(());
        };
        out.count.cleared += 1;
        out.ops
            .push(update(&id_of(s), SESSION, json!({ "accountId": null })));
        if !attr_str(a, AGENT, "accountAssignment").is_empty() {
            out.agent.insert("accountAssignment".into(), Value::Null);
        }
        return Ok(());
    };
    let mut m = Map::new();
    // 1. the assignment of `flotte:agent` ended outside the module
    let asg = attr_str(a, AGENT, "accountAssignment");
    if !asg.is_empty() && look(h, &asg)?.is_none() {
        m.insert("accountAssignment".into(), Value::Null);
    }
    let acc = look(h, &account)?;
    // an agent bound before the origin was kept: once, from the account
    let mut origin = attr_str(a, AGENT, "accountOrigin");
    if origin.is_empty()
        && let Some(acc) = &acc
    {
        origin = match origin_of(acc) {
            o if o.is_empty() => "tenant".into(),
            o => o,
        };
        m.insert("accountOrigin".into(), json!(origin));
    }
    // 2. the account switched off or on
    if let Some(acc) = &acc {
        let active = !deactivated(acc);
        let was = attr(a, AGENT, "accountActive")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        if was != active {
            m.insert("accountActive".into(), json!(active));
        }
    }
    // 3. a sealed code older than the code inside
    let sealed_at = attr_time(a, AGENT, "sealedAt");
    if !attr_str(a, AGENT, "sealedCode").is_empty()
        && sealed_at.is_none_or(|at| t - at > rules::SEALED_TTL_MS)
    {
        m.insert("sealedCode".into(), Value::Null);
        m.insert("sealedAt".into(), Value::Null);
        // a job this run ended already named the reason (drone_timeout, outcome_unknown)
        if attr_str(a, AGENT, "enroll") == "delivered" && !out.agent.contains_key("enrollError") {
            m.insert("enroll".into(), json!("failed"));
            m.insert("enrollError".into(), json!("code_expired"));
        }
    }
    // 5. the sponsor of an account of another module is no longer whoever linked it; only
    // while the carrier reads the account's sponsor, otherwise nothing is written
    let linker = attr_str(a, AGENT, "linkedBy");
    if !linker.is_empty()
        && foreign_origin(&origin)
        && let Some(sponsor) = acc.as_ref().and_then(|x| first_ref(x, "sponsor"))
    {
        let now_changed = sponsor != linker;
        let was = attr(a, AGENT, "sponsorChanged")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if was != now_changed {
            m.insert("sponsorChanged".into(), json!(now_changed));
        }
    }
    // 6. the waker the sponsor named is not (or again) the fleet's drone: kept up to date
    // here too, should the fleet's drone change other than by `bindDrone`
    let waker = attr_str(a, AGENT, "wakerDrone");
    let fleet_drone = match first_ref(a, "fleet") {
        Some(f) if !waker.is_empty() => look(h, &f)?.and_then(|f| first_ref(&f, "drone")),
        _ => None,
    };
    let stale = waker_stale(&waker, fleet_drone.as_deref());
    if marked_stale(a) != stale {
        m.insert("wakerStale".into(), json!(stale));
    }
    if !m.is_empty() {
        out.count.shown += 1;
        out.agent.extend(m);
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Upgrade

/// Orders one section of the upgrade hook writes at most; the kernel calls the hook again for
/// the rest.
const MIGRATE_ORDERS: usize = 10;

/// The counts the upgrade hook answers with, over all its sections.
const MIGRATE_COUNTS: [&str; 7] = [
    "deletedJobs",
    "sessionsStopped",
    "enrolmentsFailed",
    "wipesMoved",
    "wipesAdded",
    "fleetsStopped",
    "accountIdsMoved",
];

/// One order of the upgrade, with the count it adds one to, and how many ids of accounts it moves
/// into texts.
type Move = (&'static str, Vec<Value>, i64);

/// The upgrade hook, as the module's carrier, in sections: deletes the jobs of versions before
/// 0.5.0 (objects of their own, which the job part's host requirement no longer allows), settles
/// what they left as the schedule would have (a start under way stops, a delivery under way
/// fails), gives every agent being removed its removal ([`settle_removal`]: before 0.7.0 that was a
/// job `wipe`; an agent that is not as the module built it is passed over and counted,
/// `removingInconsistent`), and stops every running fleet whose drone is older than the protocol
/// ([`rules::OLDEST_DRONE`]) until a newer one registers. Each of these steps finds its work
/// afresh. The last step walks every session once and turns the references of versions before
/// 0.6.0 that only noted who did something into texts ([`job::references_to_text`]): a reference
/// to an account may stop the deletion of that account. An end can name an account the carrier
/// does not read, so nothing tells which sessions are done; the walk hands on how far it came
/// (`state.after`, the id of the last session). A section may run twice, and a second run changes
/// no data; the counts go from section to section (`state.counts`). Unlinking gives a session a new
/// version even where the end is empty, so ends that show nothing are unlinked only when the
/// upgrade comes from a version before 0.6.0 (`from`, which the kernel gives in every section;
/// missing or unreadable counts as before).
pub fn migrate(h: &dyn Host, p: &Value) -> Result<Value, String> {
    let t = now(h)?;
    let state = p.get("state");
    let mut after = state
        .and_then(|s| s.get("after"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let mut counts: std::collections::BTreeMap<&str, i64> = MIGRATE_COUNTS
        .iter()
        .map(|k| {
            let n = state
                .and_then(|s| s.pointer(&format!("/counts/{k}")))
                .and_then(Value::as_i64);
            (*k, n.unwrap_or(0))
        })
        .collect();
    let from = p.get("from").and_then(Value::as_str).unwrap_or_default();
    let had_references = !rules::at_least(from, "0.6.0");
    // the orders of the first steps, each with the count it adds to
    let mut work: Vec<Move> = Vec::new();
    // 1. old jobs: objects of the job type that are not sessions
    for j in query_all(h, JOB, json!({ "limit": 500 }))? {
        if !has_type(&j, SESSION) {
            work.push(("deletedJobs", delete_with_task(&j), 0));
        }
    }
    let agents = query_all(h, AGENT, json!({ "references": true, "limit": 500 }))?;
    let removing = |a: &Value| attr_str(a, AGENT, "state") == "removing";
    let going: std::collections::BTreeSet<String> = agents
        .iter()
        .filter(|a| removing(a))
        .filter_map(|a| first_ref(a, "session"))
        .collect();
    // 2. what the old jobs under way leave: only where no job part of this version stands
    // (so that a later upgrade touches nothing that runs), and no removal waits already
    let sessions: std::collections::BTreeMap<String, Value> =
        query_all(h, SESSION, json!({ "references": true, "limit": 500 }))?
            .into_iter()
            .map(|s| (id_of(&s), s))
            .collect();
    for (id, s) in &sessions {
        if attr_str(s, SESSION, "state") == "starting"
            && job::read(s, Part::Run).is_none()
            && job::wipe(s).is_none()
        {
            work.push((
                "sessionsStopped",
                vec![update(
                    id,
                    SESSION,
                    json!({ "state": "stopped", "stateSince": time::iso(t) }),
                )],
                0,
            ));
        }
    }
    let (mut without_session, mut inconsistent) = (0, 0);
    for a in &agents {
        // one with a type of another module may hide its session: `tick` sees to it once that is off
        if foreign::at(a) {
            inconsistent += usize::from(removing(a));
            continue;
        }
        let session = first_ref(a, "session");
        let read = session.as_ref().and_then(|s| sessions.get(s));
        if attr_str(a, AGENT, "enroll") == "delivered"
            && read.is_none_or(|s| job::read(s, Part::Run).is_none() && job::wipe(s).is_none())
        {
            work.push((
                "enrolmentsFailed",
                vec![update(
                    &id_of(a),
                    AGENT,
                    json!({ "enroll": "failed", "enrollError": "drone_timeout", "sealedCode": null, "sealedAt": null }),
                )],
                0,
            ));
        }
        if removing(a) {
            match session {
                Some(sid) => match settle_removal(h, &sid, t, had_references) {
                    Ok(w) => work.extend(w),
                    // one agent that is not as the module built it does not stop the upgrade
                    Err(e) if not_there(&e) => inconsistent += 1,
                    Err(e) => return Err(e),
                },
                None => without_session += 1,
            }
        }
    }
    // 3. running fleets whose drone does not speak this version's protocol wait for a new drone
    for f in query_all(h, FLEET, json!({ "limit": 500 }))? {
        if attr_str(&f, FLEET, "state") == "running"
            && !rules::drone_current(&attr_str(&f, FLEET, "droneVersion"))
        {
            work.push((
                "fleetsStopped",
                vec![update(&id_of(&f), FLEET, json!({ "state": "stopped" }))],
                0,
            ));
        }
    }
    let mut more = work.len() > MIGRATE_ORDERS;
    let mut left = MIGRATE_ORDERS.saturating_sub(work.len());
    for (count, ops, moved) in work.into_iter().take(MIGRATE_ORDERS) {
        h.order(&json!(ops))?;
        *counts.entry(count).or_default() += 1;
        *counts.entry("accountIdsMoved").or_default() += moved;
    }
    // 4. references that only noted who did something become texts, session by session in the
    // order of their ids
    let start = after.clone();
    for (id, s) in sessions.iter().filter(|(id, _)| **id > start) {
        // step 2 may have changed the session of an agent being removed
        let fresh = if going.contains(id) {
            h.get(id).ok()
        } else {
            None
        };
        let s = match &fresh {
            Some(s) => s,
            None if going.contains(id) => continue,
            None => s,
        };
        // a removal came with these texts in one order; from then on a drone may hold the session
        if job::wipe(s).is_some() {
            continue;
        }
        let (ops, n) = job::references_to_text(id, s, had_references);
        if ops.is_empty() {
            continue;
        }
        if left == 0 {
            more = true;
            break;
        }
        left -= 1;
        h.order(&json!(ops))?;
        *counts.entry("accountIdsMoved").or_default() += n;
        after = id.clone();
    }
    if more {
        return Ok(json!({ "more": true, "state": { "after": after, "counts": counts } }));
    }
    let mut out = json!(counts);
    out["removingWithoutSession"] = json!(without_session);
    out["removingInconsistent"] = json!(inconsistent);
    Ok(out)
}

/// The order that gives the session of an agent being removed its removal, with the count it adds
/// to, or nothing when the session has it (read here, in the section that writes: a second section
/// or a second upgrade never attaches it twice). A job `wipe` of a version before 0.7.0 becomes
/// the removal, with its time and who asked for it, also one that is done: the drone finds the home
/// gone and reports that. Deleted here, an agent the kernel does not let go would end the whole
/// upgrade, past any check of this code; reported, it lands in the failure list. Otherwise (another
/// job took its place, or none is there) the removal is asked for now, by nobody known. The
/// references of the session become texts in the same order (the third value counts them), since
/// nothing but the drone writes a session once its removal hangs there.
fn settle_removal(
    h: &dyn Host,
    session_id: &str,
    t: i64,
    had_references: bool,
) -> Result<Option<Move>, String> {
    let s = object(h, session_id, SESSION)?;
    if job::wipe(&s).is_some() {
        return Ok(None);
    }
    let (mut ops, moved) = job::references_to_text(session_id, &s, had_references);
    let Some(j) = job::read(&s, Part::Run).filter(|j| j.kind == "wipe") else {
        ops.extend(job::end_run(session_id, &s, t));
        ops.push(job::ask_wipe(session_id, &time::iso(t), None));
        return Ok(Some(("wipesAdded", ops, moved)));
    };
    // before 0.6.0 a reference named the account
    let requester = Some(attr_str(&s, JOB, &Part::Run.requester()))
        .filter(|x| !x.is_empty())
        .or_else(|| first_ref(&s, &Part::Run.requested_by()));
    ops.extend(job::detach(session_id, Part::Run));
    ops.push(job::ask_wipe(
        session_id,
        &j.requested_at,
        requester.as_deref(),
    ));
    Ok(Some(("wipesMoved", ops, moved)))
}
