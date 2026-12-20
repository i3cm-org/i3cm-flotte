// SPDX-License-Identifier: Apache-2.0
//! The operations. Each takes the caller's handle (`caller`, the kernel's identity of the
//! request) and, where it writes, the carrier's handle (`sys`). Every operation checks who asks
//! with the kernel (`get`, `may`) before it writes as the carrier; nothing of the drone's reports
//! is trusted without a check.

use serde_json::{Map, Value, json};

use crate::rules::{self, Fetch, JobState, JobTimes, Report};
use crate::{
    ACCOUNTS_ROOM, ADMIN_RIGHT, AGENT, AGENT_PROFILE, CODE_MINUTES, DRONE, DRONE_RIGHT, FLEET,
    Host, JOB, MARKERS, MODULE_ORIGIN_PREFIX, MODULE_ROOM, OPERATOR, ORIGIN, PANE_OWNER,
    PANE_VIEWER, PANE_WRITER, SCREEN, SCREEN_TEXT, SESSION, SHARE_RIGHT, START_RIGHT, all_ends,
    attr, attr_i64, attr_list, attr_str, attr_time, denied, error, error_id, first_ref, has_type,
    id_of, query_all, refs, rooms_of, screen, time, version_of,
};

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

fn module_room(sys: &dyn Host) -> Result<String, String> {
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

/// The object as the carrier reads it, of the given type.
fn object(sys: &dyn Host, id: &str, t: &str) -> Result<Value, String> {
    match sys.get(id) {
        Ok(o) if has_type(&o, t) => Ok(o),
        _ => Err(denied(t)),
    }
}

/// Whether the caller holds the marker right at `room` (a profile with `create` on the marker).
fn holds(caller: &dyn Host, room: &str, marker: &str) -> Result<bool, String> {
    caller.may(room, &format!("create@{marker}"))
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

/// Creates one assignment in its own order and answers its id.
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

fn deactivated(obj: &Value) -> bool {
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

/// Jobs `enroll` of a session that are open or claimed. One claimed and never reported becomes
/// `unknown` after two minutes (the schedule), and the agent's enrolment `failed`.
fn pending_enrolments(sys: &dyn Host, session_id: &str) -> Result<Vec<Value>, String> {
    Ok(session_jobs(sys, session_id)?
        .into_iter()
        .filter(|j| {
            attr_str(j, JOB, "kind") == "enroll"
                && matches!(job_state(j), JobState::Open | JobState::Claimed)
        })
        .collect())
}

fn enroll_pending(agent_id: &str, job: &str) -> String {
    error(
        "flotte.enroll_pending",
        409,
        "a code is being redeemed for the agent",
        "Wait until the job has finished; it ends at the latest when the drone times out.",
        json!({ "agent": agent_id, "job": job }),
    )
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

fn job_times(job: &Value) -> JobTimes {
    JobTimes {
        requested: attr_time(job, JOB, "requestedAt").unwrap_or(0),
        claimed: attr_time(job, JOB, "claimedAt"),
        closed: attr_time(job, JOB, "closedAt"),
    }
}

fn job_state(job: &Value) -> JobState {
    JobState::parse(&attr_str(job, JOB, "state")).unwrap_or(JobState::Failed)
}

/// Order operations that create a job of `kind` for a session.
fn job_ops(
    local: &str,
    ctx: &Ctx,
    kind: &str,
    requested_by: &str,
    now: i64,
    extra: Value,
) -> Vec<Value> {
    let mut attrs = json!({ "kind": kind, "state": "open", "requestedAt": time::iso(now), "paneRef": attr_str(&ctx.session, SESSION, "paneRef") });
    if let (Some(a), Some(e)) = (attrs.as_object_mut(), extra.as_object()) {
        a.extend(e.clone());
    }
    vec![
        json!({ "op": "create", "ref": local, "room": ctx.agent_room, "types": { JOB: attrs } }),
        json!({ "op": "link", "reference": "flotte:Job.session", "from": local, "to": ctx.session_id }),
        json!({ "op": "link", "reference": "flotte:Job.requestedBy", "from": local, "to": requested_by }),
    ]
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

/// The jobs of a session as the given handle reads them.
fn session_jobs(h: &dyn Host, session_id: &str) -> Result<Vec<Value>, String> {
    let mut out = Vec::new();
    for id in all_ends(h, session_id, "jobs")? {
        if let Ok(j) = h.get(&id) {
            out.push(j);
        }
    }
    Ok(out)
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
        json!({ "op": "create", "ref": "fleet", "room": "room", "types": { FLEET: { "name": name, "state": "requested", "maxAgents": max, "profiles": [] } } }),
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
    sys.order(&json!([update(
        &ctx.fleet_id,
        FLEET,
        json!({ "accountsRoom": accounts })
    )]))?;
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
    if first_ref(&fleet, "drone").as_deref() == Some(drone) {
        if !marks.is_empty() {
            sys.order(&json!(marks))?;
        }
        return Ok(
            json!({ "fleet": fleet_id, "drone": drone, "unchanged": true, "staleWakers": stale }),
        );
    }
    let mut ops = marks;
    let old = attr_str(&fleet, FLEET, "droneAssignment");
    if !old.is_empty() && sys.get(&old).is_ok() {
        ops.push(json!({ "op": "delete", "id": old }));
    }
    if first_ref(&fleet, "drone").is_some() {
        ops.push(json!({ "op": "unlink", "id": fleet_id, "end": "drone" }));
    }
    ops.push(
        json!({ "op": "link", "reference": "flotte:Fleet.drone", "from": fleet_id, "to": drone }),
    );
    sys.order(&json!(ops))?;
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
        let agent = object(sys, &a, AGENT)?;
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

pub fn retire_fleet(caller: &dyn Host, sys: &dyn Host, p: &Value) -> Result<Value, String> {
    let fleet_id = param(p, "fleet")?;
    let (fleet, _) = admin_fleet(caller, sys, fleet_id)?;
    if !all_ends(sys, fleet_id, "agents")?.is_empty() {
        return Err(error(
            "flotte.fleet_not_empty",
            409,
            "the fleet still has agents",
            "Remove its agents first.",
            json!({ "fleet": fleet_id }),
        ));
    }
    let mut ops = Vec::new();
    let asg = attr_str(&fleet, FLEET, "droneAssignment");
    if !asg.is_empty() && sys.get(&asg).is_ok() {
        ops.push(json!({ "op": "delete", "id": asg }));
    }
    if first_ref(&fleet, "drone").is_some() {
        ops.push(json!({ "op": "unlink", "id": fleet_id, "end": "drone" }));
    }
    ops.push(update(
        fleet_id,
        FLEET,
        json!({ "state": "retired", "droneAssignment": null }),
    ));
    sys.order(&json!(ops))?;
    Ok(json!({ "fleet": fleet_id, "state": "retired" }))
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
    let t = now(sys)?;
    let mut ops = vec![update(
        fleet_id,
        FLEET,
        json!({ "state": "running", "startedAt": time::iso(t), "profiles": profiles, "sealKey": seal_key, "droneVersion": version }),
    )];
    let mut sessions = Vec::new();
    for agent_id in all_ends(sys, fleet_id, "agents")? {
        let ctx = ctx_of_agent(sys, &agent_id)?;
        let mut state = ctx.session_state();
        // the drone starts anew: whatever ran is unknown until it reports again
        if state != "stopped" && state != "exited" {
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
    sys.order(&json!(ops))?;
    Ok(json!({ "fleet": fleet_id, "state": "running", "sessions": sessions }))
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
        json!({ "op": "create", "ref": "room", "room": fleet_room, "types": { "base:Room": { "name": name } } }),
        json!({ "op": "create", "ref": "agent", "room": fleet_room, "types": { AGENT: { "name": name, "slot": slot, "profile": profile, "state": "active" } } }),
        json!({ "op": "link", "reference": "flotte:Agent.fleet", "from": "agent", "to": fleet_id }),
        json!({ "op": "create", "ref": "session", "room": "room", "types": { SESSION: { "state": "stopped", "stateSince": t, "paneRef": "", "holders": [], "reportCount": 0, "agentName": name } } }),
        json!({ "op": "link", "reference": "flotte:Session.agent", "from": "session", "to": "agent" }),
        json!({ "op": "create", "ref": "screen", "room": "room", "types": { SCREEN: { "paneRef": "" } } }),
        json!({ "op": "link", "reference": "flotte:Screen.session", "from": "screen", "to": "session" }),
    ];
    let r = sys.order(&json!(ops))?;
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
/// whole operation, and nothing of it stays. A refused deletion (the kernel refuses to delete an
/// account that holds assignments or memberships outside the module's rooms) is answered with
/// `flotte.account_not_deleted`, the kernel's own error id in `params.kernelError`, so that the
/// caller can tell it from a missing right of its own; it is still an error, and still aborts.
fn delete_module_account(sys: &dyn Host, account: &str) -> Result<(), String> {
    if module_account(sys, account)? {
        sys.revoke_tokens(account)?;
        sys.order(&json!([{ "op": "delete", "id": account }]))
            .map_err(|e| account_not_deleted(account, e))?;
    }
    Ok(())
}

/// The error of a refused deletion of the module's account; `agent.not_found` is passed on as it is.
fn account_not_deleted(account: &str, e: String) -> String {
    let id = error_id(&e);
    if id == "agent.not_found" {
        return e;
    }
    error(
        "flotte.account_not_deleted",
        409,
        "the agent's account could not be deleted, so nothing was changed",
        "The account holds assignments or memberships outside this module's rooms: its sponsor or a tenant administrator ends them, or a tenant administrator deletes the account; then try again.",
        json!({ "account": account, "kernelError": if id.is_empty() { e } else { id } }),
    )
}

/// Order operations that make `account` the agent's account: the reference, the copy of its id
/// on the session, and the end of an earlier registration. The profile `flotte:agent` is
/// assigned apart, since its id is kept on the agent.
fn bind_account_ops(ctx: &Ctx, account: &str) -> Vec<Value> {
    let mut ops = Vec::new();
    let old = first_ref(&ctx.agent, "account");
    if old.is_some() && old.as_deref() != Some(account) {
        ops.push(json!({ "op": "unlink", "id": ctx.agent_id, "end": "account" }));
    }
    // only the carrier ends a registration; the agent registers anew with its own token
    if first_ref(&ctx.session, "account").is_some_and(|x| x != account) {
        ops.push(json!({ "op": "unlink", "id": ctx.session_id, "end": "account" }));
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
    let accounts = accounts_room(sys, &ctx)?;
    let name = format!(
        "{}/{}",
        attr_str(&ctx.fleet, FLEET, "name"),
        attr_str(&ctx.agent, AGENT, "name")
    );
    let account = sys.create_agent_account(&name, &accounts)?;
    let asg = assign(sys, AGENT_PROFILE, &account, &ctx.agent_room)?;
    let mut ops = bind_account_ops(&ctx, &account);
    ops.push(update(
        agent_id,
        AGENT,
        json!({
            "accountAssignment": asg, "accountOrigin": ORIGIN, "accountActive": true,
            "sponsorChanged": false, "enroll": "none", "enrollError": null,
            "sealedCode": null, "sealedAt": null,
            "a2aAgent": null, "a2aMember": null, "wakerDrone": null, "wakerStale": null,
            "linkedBy": null,
        }),
    ));
    sys.order(&json!(ops))?;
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

/// Assigns `flotte:agent` to `account` at the agent's room in an order of its own, the first
/// write of `linkAccount`: a refusal of the kernel leaves everything as it was.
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
    if refs(&a, "flotteAgent").iter().any(|x| x != agent_id) {
        return Err(bad());
    }
    // a member of the messaging module wakes one agent of a fleet
    if let Some(m) = a2a_member {
        for other in all_ends(sys, &ctx.fleet_id, "agents")? {
            if other == agent_id {
                continue;
            }
            let o = object(sys, &other, AGENT)?;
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
    let same = old.as_deref() == Some(account);
    // whether the assignment stands is the kernel's state, not the id kept on the agent
    let at_room = agent_assignments_at(sys, &ctx.agent_room)?;
    let held: Vec<String> = at_room
        .iter()
        .filter(|asg| {
            sys.get(asg)
                .is_ok_and(|x| refs(&x, "holder").iter().any(|h| h == account))
        })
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
    let answer = |asg: &str| json!({ "agent": agent_id, "account": account, "accountOrigin": stored_origin, "assignment": asg });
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
            sys.order(&json!([update(
                agent_id,
                AGENT,
                json!({ "accountAssignment": current })
            )]))?;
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
        ops.push(update(agent_id, AGENT, attrs));
        if let Err(e) = sys.order(&json!(ops)) {
            let _ = sys.order(&json!([{ "op": "delete", "id": asg }]));
            return Err(e);
        }
        let mut r = answer(&asg);
        r["relinked"] = json!(true);
        return Ok(r);
    }
    // another account: a code being redeemed for the earlier one is waited for, an open one is
    // closed (it was sealed for the earlier account)
    let enrolments = if same {
        Vec::new()
    } else {
        pending_enrolments(sys, &ctx.session_id)?
    };
    if let Some(j) = enrolments.iter().find(|j| job_state(j) != JobState::Open) {
        return Err(enroll_pending(agent_id, &id_of(j)));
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
    if !enrolments.is_empty() {
        let t = now(sys)?;
        for j in &enrolments {
            ops.push(update(
                &id_of(j),
                JOB,
                json!({ "state": "failed", "error": "rejected", "closedAt": time::iso(t) }),
            ));
        }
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
    ops.push(update(agent_id, AGENT, attrs));
    if let Err(e) = sys.order(&json!(ops)) {
        let _ = sys.order(&json!([{ "op": "delete", "id": asg }]));
        return Err(e);
    }
    // last, an old account the module made ends its tokens and is deleted, once the new one is
    // bound. The operation is one order: when ending the tokens or deleting fails, the kernel
    // aborts the whole order, the binding above included, so nothing is left half done and a
    // repeated call does it all.
    let mut r = answer(&asg);
    if let Some(o) = old.filter(|o| o != account) {
        delete_module_account(sys, &o)?;
        r["replaced"] = json!(o);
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
    if let Some(j) = pending_enrolments(sys, &ctx.session_id)?.first() {
        return Err(enroll_pending(agent_id, &id_of(j)));
    }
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
    ops.extend(job_ops(
        "job",
        &ctx,
        "enroll",
        &caller.me(),
        t,
        json!({ "payload": account }),
    ));
    let r = sys.order(&json!(ops))?;
    Ok(json!({ "agent": agent_id, "job": created(&r, "job"), "enroll": "delivered" }))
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

/// Removes an agent: ends every assignment at its room, unbinds its account, and leaves a job
/// `wipe` for the drone; the schedule deletes the objects once the wipe is done. An account the
/// module made for the agent ends its tokens and is deleted in the same operation; one a tenant
/// administrator made stays as it is, only unbound. When the kernel refuses to delete the account
/// (it holds assignments or memberships outside the module's rooms), the whole operation is
/// aborted and the agent stays.
pub fn remove_agent(caller: &dyn Host, sys: &dyn Host, p: &Value) -> Result<Value, String> {
    let agent_id = param(p, "agent")?;
    let room = module_room(sys)?;
    require(caller, &room, ADMIN_RIGHT)?;
    readable(caller, agent_id, AGENT)?;
    let ctx = ctx_of_agent(sys, agent_id)?;
    if attr_str(&ctx.agent, AGENT, "state") == "removing" {
        // a wipe that has not failed is still under way
        let pending = session_jobs(sys, &ctx.session_id)?
            .into_iter()
            .find(|j| attr_str(j, JOB, "kind") == "wipe" && attr_str(j, JOB, "state") != "failed");
        if let Some(j) = pending {
            return Ok(
                json!({ "agent": agent_id, "job": id_of(&j), "state": attr_str(&j, JOB, "state"), "foreignAccount": null }),
            );
        }
    }
    let t = now(sys)?;
    // a code being redeemed would leave a token in a home that is about to go: refused before
    // anything is written; an open job is closed
    let pending = pending_enrolments(sys, &ctx.session_id)?;
    if let Some(j) = pending.iter().find(|j| job_state(j) != JobState::Open) {
        return Err(enroll_pending(agent_id, &id_of(j)));
    }
    let hs = holders(&ctx.session);
    let mut ops = end_assignments(sys, &hs);
    for j in &pending {
        ops.push(update(
            &id_of(j),
            JOB,
            json!({ "state": "failed", "error": "rejected", "closedAt": time::iso(t) }),
        ));
    }
    // every assignment of `flotte:agent` at the agent's room ends, also one whose id the agent
    // no longer keeps
    let asg = attr_str(&ctx.agent, AGENT, "accountAssignment");
    let mut ends = agent_assignments_at(sys, &ctx.agent_room)?;
    if !asg.is_empty() && !ends.contains(&asg) && sys.get(&asg).is_ok() {
        ends.push(asg);
    }
    for a in ends {
        ops.push(json!({ "op": "delete", "id": a }));
    }
    let account = first_ref(&ctx.agent, "account");
    // an account another module made stays as it is: that module ends it
    let foreign = match &account {
        Some(acc) => {
            let mut origin = attr_str(&ctx.agent, AGENT, "accountOrigin");
            if origin.is_empty() || origin == "tenant" {
                origin = sys.get(acc).map(|a| origin_of(&a)).unwrap_or_default();
            }
            foreign_origin(&origin).then(|| {
                let a2a = attr_str(&ctx.agent, AGENT, "a2aAgent");
                json!({ "account": acc, "origin": origin, "a2aAgent": if a2a.is_empty() { Value::Null } else { json!(a2a) } })
            })
        }
        None => None,
    };
    if account.is_some() {
        ops.push(json!({ "op": "unlink", "id": agent_id, "end": "account" }));
    }
    if first_ref(&ctx.session, "account").is_some() {
        ops.push(json!({ "op": "unlink", "id": ctx.session_id, "end": "account" }));
    }
    ops.push(update(
        agent_id,
        AGENT,
        json!({ "state": "removing", "accountAssignment": null, "sealedCode": null, "sealedAt": null }),
    ));
    ops.push(update(&ctx.session_id, SESSION, json!({ "holders": [] })));
    ops.extend(job_ops("job", &ctx, "wipe", &caller.me(), t, json!({})));
    let r = sys.order(&json!(ops))?;
    // an account the module made ends its tokens and is deleted: it no longer counts against
    // its sponsor's limit
    if let Some(a) = account {
        delete_module_account(sys, &a)?;
    }
    Ok(
        json!({ "agent": agent_id, "job": created(&r, "job"), "state": "open", "foreignAccount": foreign }),
    )
}

// ---------------------------------------------------------------------------------------------
// Sessions

pub fn start_session(caller: &dyn Host, sys: &dyn Host, p: &Value) -> Result<Value, String> {
    let agent_id = param(p, "agent")?;
    readable(caller, agent_id, AGENT)?;
    let ctx = ctx_of_agent(sys, agent_id)?;
    require(caller, &ctx.agent_room, START_RIGHT)?;
    // an agent account another module made never starts a session: the kernel would refuse it
    // the pane profile anyway (only its sponsor's own request assigns it one)
    let me = caller.me();
    if sys
        .get(&me)
        .is_ok_and(|a| account_kind(&a) == AccountKind::Agent && foreign_origin(&origin_of(&a)))
    {
        return Err(error(
            "flotte.bad_starter",
            422,
            "an agent account another module made does not start sessions",
            "A person, or an agent account a tenant administrator made, starts the session.",
            json!({ "reason": "moduleAgent", "agent": agent_id }),
        ));
    }
    if attr_str(&ctx.fleet, FLEET, "state") != "running" {
        return Err(error(
            "flotte.fleet_not_running",
            409,
            "the fleet's drone has not reported yet",
            "Start the fleet's drone, or wait until it has registered.",
            json!({ "fleet": ctx.fleet_id }),
        ));
    }
    if attr_str(&ctx.agent, AGENT, "state") != "active" {
        return Err(agent_removed(agent_id));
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
    // rights of an earlier run end with the new one
    let mut ops = end_assignments(sys, &holders(&ctx.session));
    if !ops.is_empty() {
        sys.order(&json!(ops))?;
    }
    let owner = assign(sys, PANE_OWNER, &me, &ctx.agent_room)?;
    let hs = vec![Holder {
        mode: "owner".into(),
        account: me.clone(),
        assignment: owner,
    }];
    ops = Vec::new();
    if first_ref(&ctx.session, "startedBy").is_some() {
        ops.push(json!({ "op": "unlink", "id": ctx.session_id, "end": "startedBy" }));
    }
    ops.push(json!({ "op": "link", "reference": "flotte:Session.startedBy", "from": ctx.session_id, "to": me }));
    ops.push(update(&ctx.session_id, SESSION, json!({ "state": "starting", "stateSince": time::iso(t), "startedAt": time::iso(t), "holders": holder_strings(&hs) })));
    ops.extend(job_ops("job", &ctx, "start", &me, t, json!({})));
    let r = sys.order(&json!(ops))?;
    Ok(json!({ "session": ctx.session_id, "state": "starting", "job": created(&r, "job") }))
}

pub fn stop_session(caller: &dyn Host, sys: &dyn Host, p: &Value) -> Result<Value, String> {
    let agent_id = param(p, "agent")?;
    readable(caller, agent_id, AGENT)?;
    let ctx = ctx_of_agent(sys, agent_id)?;
    if !holds(caller, &ctx.agent_room, START_RIGHT)?
        && !holds(caller, &ctx.agent_room, SHARE_RIGHT)?
    {
        return Err(denied(START_RIGHT));
    }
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
    let mut ops = end_assignments(sys, &holders(&ctx.session));
    ops.push(update(&ctx.session_id, SESSION, json!({ "holders": [] })));
    ops.extend(job_ops("job", &ctx, "stop", &caller.me(), t, json!({})));
    let r = sys.order(&json!(ops))?;
    Ok(json!({ "session": ctx.session_id, "job": created(&r, "job") }))
}

fn share_check(caller: &dyn Host, sys: &dyn Host, agent_id: &str) -> Result<Ctx, String> {
    readable(caller, agent_id, AGENT)?;
    let ctx = ctx_of_agent(sys, agent_id)?;
    require(caller, &ctx.agent_room, SHARE_RIGHT)?;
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
    if hs
        .iter()
        .any(|h| h.account == to && (h.mode == mode || h.mode == "owner"))
    {
        return Ok(json!({ "agent": agent_id, "to": to, "mode": mode, "unchanged": true }));
    }
    let old: Vec<Holder> = hs.iter().filter(|h| h.account == to).cloned().collect();
    let ops = end_assignments(sys, &old);
    if !ops.is_empty() {
        sys.order(&json!(ops))?;
    }
    hs.retain(|h| h.account != to);
    let asg = assign(sys, profile, to, &ctx.agent_room)?;
    hs.push(Holder {
        mode: mode.into(),
        account: to.into(),
        assignment: asg,
    });
    sys.order(&json!([update(
        &ctx.session_id,
        SESSION,
        json!({ "holders": holder_strings(&hs) })
    )]))?;
    Ok(json!({ "agent": agent_id, "to": to, "mode": mode }))
}

pub fn unshare_pane(caller: &dyn Host, sys: &dyn Host, p: &Value) -> Result<Value, String> {
    let agent_id = param(p, "agent")?;
    let to = param(p, "to")?;
    let ctx = share_check(caller, sys, agent_id)?;
    let mut hs = holders(&ctx.session);
    let gone: Vec<Holder> = hs
        .iter()
        .filter(|h| h.account == to && h.mode != "owner")
        .cloned()
        .collect();
    if gone.is_empty() {
        return Ok(json!({ "agent": agent_id, "to": to, "unchanged": true }));
    }
    let mut ops = end_assignments(sys, &gone);
    hs.retain(|h| !(h.account == to && h.mode != "owner"));
    ops.push(update(
        &ctx.session_id,
        SESSION,
        json!({ "holders": holder_strings(&hs) }),
    ));
    sys.order(&json!(ops))?;
    Ok(json!({ "agent": agent_id, "to": to }))
}

/// Screen jobs created today, for the session and for its whole fleet.
fn screen_jobs_today(sys: &dyn Host, ctx: &Ctx, now: i64) -> Result<(usize, usize, bool), String> {
    let today = time::day(now);
    let (mut mine, mut fleet, mut open) = (0, 0, false);
    // counted per session over its own jobs, never across the tenant
    for a in all_ends(sys, &ctx.fleet_id, "agents")? {
        let Some(sid) = sys
            .get(&a)
            .ok()
            .and_then(|agent| first_ref(&agent, "session"))
        else {
            continue;
        };
        for j in session_jobs(sys, &sid)? {
            if attr_str(&j, JOB, "kind") != "screen" {
                continue;
            }
            let is_today =
                attr_time(&j, JOB, "requestedAt").map(time::day).as_deref() == Some(today.as_str());
            if is_today {
                fleet += 1;
            }
            if sid == ctx.session_id {
                if is_today {
                    mine += 1;
                }
                if job_state(&j) == JobState::Open {
                    open = true;
                }
            }
        }
    }
    Ok((mine, fleet, open))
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
    Ok(ctx)
}

pub fn show_pane(caller: &dyn Host, sys: &dyn Host, p: &Value) -> Result<Value, String> {
    let ctx = pane_target(caller, sys, p, &["agent", "object"])?;
    let session_id = ctx.session_id.as_str();
    let state = ctx.session_state();
    let since = attr_str(&ctx.session, SESSION, "stateSince");
    let screen_id = ctx
        .screen_id
        .clone()
        .ok_or_else(|| inconsistent("session without screen", session_id, &[]))?;
    if readable(caller, &screen_id, SCREEN).is_err() {
        return Ok(
            json!({ "session": session_id, "state": state, "stateSince": since, "reason": "no_screen_right" }),
        );
    }
    let shot = object(sys, &screen_id, SCREEN)?;
    let at = attr_time(&shot, SCREEN, "at");
    let text = if at.is_some() {
        sys.text(&screen_id, SCREEN_TEXT).unwrap_or_default()
    } else {
        String::new()
    };
    let t = now(sys)?;
    let (mine, fleet, open) = screen_jobs_today(sys, &ctx, t)?;
    let mut out = json!({
        "session": session_id, "state": state, "stateSince": since,
        "text": text, "at": at.map(time::iso), "ageSeconds": at.map(|a| (t - a) / 1000),
        "paneRef": attr_str(&shot, SCREEN, "paneRef"),
    });
    match rules::fetch(&state, at, open, mine, fleet, t) {
        Fetch::Yes => {
            let r = sys.order(&json!(job_ops(
                "job",
                &ctx,
                "screen",
                &caller.me(),
                t,
                json!({})
            )))?;
            out["job"] = json!(created(&r, "job"));
        }
        Fetch::Budget => out["budget"] = json!(true),
        Fetch::No => {}
    }
    Ok(out)
}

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
    if !caller.may(session_id, "write")? {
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
    let pending = session_jobs(sys, session_id)?.into_iter().find(|j| {
        attr_str(j, JOB, "kind") == "keys"
            && match job_state(j) {
                JobState::Claimed => true,
                JobState::Open => t - job_times(j).requested <= rules::KEYS_TTL_MS,
                _ => false,
            }
    });
    if let Some(j) = pending {
        return Err(error(
            "flotte.input_pending",
            409,
            "an earlier input to this pane is not finished",
            "Wait until it is done or has expired (30 seconds).",
            json!({ "job": id_of(&j) }),
        ));
    }
    let r = sys.order(&json!(job_ops(
        "job",
        &ctx,
        "keys",
        &caller.me(),
        t,
        json!({ "payload": keys, "enter": enter })
    )))?;
    Ok(json!({ "job": created(&r, "job"), "state": "open" }))
}

// ---------------------------------------------------------------------------------------------
// The drone

fn job_ctx(caller: &dyn Host, sys: &dyn Host, job_id: &str) -> Result<(Value, Ctx), String> {
    readable(caller, job_id, JOB)?;
    let job = object(sys, job_id, JOB)?;
    let session = first_ref(&job, "session")
        .ok_or_else(|| inconsistent("job without session", job_id, &[]))?;
    let ctx = drone_ctx(caller, sys, ctx_of_session(sys, &session)?)?;
    Ok((job, ctx))
}

fn refusal(r: rules::JobRefusal, job: &str) -> String {
    let (desc, hint) = match r {
        rules::JobRefusal::Taken => (
            "the job is no longer open",
            "Another drone took it; do nothing.",
        ),
        rules::JobRefusal::Expired => (
            "the input came too long ago and is not typed",
            "Do nothing; the caller sees it as expired.",
        ),
        rules::JobRefusal::NotClaimable => (
            "jobs of this kind are reported without a claim",
            "Report it with reportJob.",
        ),
        rules::JobRefusal::NotClaimed => (
            "the job must be claimed before it is reported",
            "Call claimJob first.",
        ),
        rules::JobRefusal::Closed => ("the job is closed", "Do nothing."),
    };
    error(r.error_id(), 409, desc, hint, json!({ "job": job }))
}

pub fn claim_job(caller: &dyn Host, sys: &dyn Host, p: &Value) -> Result<Value, String> {
    let job_id = param(p, "job")?;
    let (job, ctx) = job_ctx(caller, sys, job_id)?;
    let kind = attr_str(&job, JOB, "kind");
    let t = now(sys)?;
    rules::claim(&kind, job_state(&job), job_times(&job), t).map_err(|r| refusal(r, job_id))?;
    sys.order(&json!({
        "ops": [update(job_id, JOB, json!({ "state": "claimed", "claimedAt": time::iso(t) }))],
        "expectVersions": { job_id: version_of(&job) },
    }))?;
    let mut extra = json!({});
    if kind == "enroll" {
        // the sealed code and the way to redeem it; the drone alone can open it
        extra = json!({
            "sealed": attr_str(&ctx.agent, AGENT, "sealedCode"),
            "via": redeem_via(&attr_str(&ctx.agent, AGENT, "accountOrigin")),
        });
    }
    // the account an enrolment is for is the agent's; every other job keeps the session's copy
    let account = match kind.as_str() {
        "enroll" => first_ref(&ctx.agent, "account")
            .unwrap_or_else(|| attr_str(&ctx.session, SESSION, "accountId")),
        _ => attr_str(&ctx.session, SESSION, "accountId"),
    };
    let mut out = json!({
        "job": job_id, "kind": kind, "state": "claimed", "session": ctx.session_id,
        "account": account,
        "paneRef": attr_str(&job, JOB, "paneRef"),
        "payload": attr(&job, JOB, "payload").cloned().unwrap_or(Value::Null),
        "enter": attr(&job, JOB, "enter").and_then(Value::as_bool).unwrap_or(false),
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
    let job_id = param(p, "job")?;
    let (job, ctx) = job_ctx(caller, sys, job_id)?;
    let done = match param(p, "outcome").map_err(|_| bad_report("outcome", json!({})))? {
        "done" => true,
        "failed" => false,
        o => return Err(bad_report("outcome", json!({ "outcome": o }))),
    };
    let err = opt_str(p, "error").map_err(|_| bad_report("error", json!({})))?;
    let kind = attr_str(&job, JOB, "kind");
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
    let to = rules::report(&kind, job_state(&job), job_times(&job), t, done)
        .map_err(|r| refusal(r, job_id))?;
    let mut ops = vec![update(
        job_id,
        JOB,
        json!({ "state": to.as_str(), "closedAt": time::iso(t), "error": err }),
    )];
    let old = ctx.session_state();
    let mut new_state = state.clone();
    let mut new_ref = pane_ref.clone();
    match (kind.as_str(), done) {
        ("start", true) if new_state.is_none() => new_state = Some("running".into()),
        ("start", false) if old == "starting" && new_state.is_none() => {
            new_state = Some("stopped".into())
        }
        ("stop", true) | ("wipe", true) if new_state.is_none() => {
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
        ops.push(update(&ctx.session_id, SESSION, Value::Object(s)));
    }
    if let Some(text) = &shot {
        let r = new_ref
            .clone()
            .unwrap_or_else(|| attr_str(&ctx.session, SESSION, "paneRef"));
        ops.extend(screen_ops(&ctx, text, &r, t));
    }
    if kind == "enroll" && writes_agent(sys, &job, &ctx)? {
        // a code redeemed for an account of the messaging module without a word on joining was
        // not redeemed at its gateway: the agent is no member
        let joined = match joined {
            None if attr_str(&ctx.agent, AGENT, "accountOrigin") == "module:a2a" => Some(false),
            j => j,
        };
        ops.push(update(
            &ctx.agent_id,
            AGENT,
            enroll_outcome(done, err, joined, job_state(&job) == JobState::Unknown),
        ));
    }
    sys.order(&json!({ "ops": ops, "expectVersions": { job_id: version_of(&job) } }))?;
    Ok(
        json!({ "job": job_id, "state": to.as_str(), "session": ctx.session_id, "sessionState": new_state.unwrap_or(old) }),
    )
}

/// Whether the report on a job `enroll` writes the agent: only while it is active, still bound to
/// the account the job was for, and this is its newest job `enroll`. A late report on a job the
/// schedule set `unknown` closes the job and leaves a newer delivery alone.
fn writes_agent(sys: &dyn Host, job: &Value, ctx: &Ctx) -> Result<bool, String> {
    if attr_str(&ctx.agent, AGENT, "state") != "active" {
        return Ok(false);
    }
    let for_account = attr_str(job, JOB, "payload");
    if !for_account.is_empty()
        && first_ref(&ctx.agent, "account").as_deref() != Some(for_account.as_str())
    {
        return Ok(false);
    }
    let key = |j: &Value| (job_times(j).requested, id_of(j));
    let mine = key(job);
    Ok(!session_jobs(sys, &ctx.session_id)?
        .iter()
        .any(|j| attr_str(j, JOB, "kind") == "enroll" && key(j) > mine))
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
    // a start under way is finished by its job, not by a listing
    if old == "starting" && state == "stopped" {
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

/// The session part of an overview entry, with the actions the caller may take.
fn session_entry(caller: &dyn Host, entry: &mut Value, sid: &str, s: &Value, t: i64) {
    let state = attr_str(s, SESSION, "state");
    let since = attr_time(s, SESSION, "stateSince");
    let room = rooms_of(s).into_iter().next().unwrap_or_default();
    let can_share = holds(caller, &room, SHARE_RIGHT).unwrap_or(false);
    let screen_ok = first_ref(s, "screen").is_some_and(|sc| caller.get(&sc).is_ok());
    entry["session"] = json!({
        "id": sid, "state": state, "stateSince": since.map(time::iso),
        "mailSince": attr(s, SESSION, "mailSince"), "startedBy": first_ref(s, "startedBy"),
        "startedAt": attr(s, SESSION, "startedAt"),
        // a start still pending after 30 s: the drone does not answer
        "droneSilent": state == "starting" && since.is_some_and(|x| t - x > rules::KEYS_TTL_MS),
        "holders": if can_share { json!(holders(s).iter().map(|h| json!({ "mode": h.mode, "account": h.account })).collect::<Vec<_>>()) } else { Value::Null },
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
    } else if caller.me() == id || caller.get(&id).is_ok() {
        json!(false)
    } else {
        Value::Null
    };
    entry["canStart"] = json!(holds(caller, &room, START_RIGHT).unwrap_or(false));
    entry["canShare"] = json!(can_share);
    entry["canWrite"] = json!(caller.may(sid, "write").unwrap_or(false));
    entry["canScreen"] = json!(screen_ok);
}

pub fn overview(caller: &dyn Host, p: &Value) -> Result<Value, String> {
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
    let mut seen = std::collections::BTreeSet::new();
    let mut fleets = Vec::new();
    for f in query_all(caller, FLEET, json!({ "references": true, "limit": 100 }))? {
        let fid = id_of(&f);
        if only.is_some_and(|o| o != fid) {
            continue;
        }
        let mut agents = Vec::new();
        for aid in refs(&f, "agents") {
            let Ok(a) = caller.get(&aid) else { continue };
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
            });
            // the state of an account the module made, for its sponsor (token expiry, use of
            // the code); never a code or a token. The sponsor does not read the account itself,
            // so the reference stays hidden from them: its id comes from the copy on the session.
            let account = first_ref(&a, "account").or_else(|| {
                first_ref(&a, "session")
                    .and_then(|sid| caller.get(&sid).ok())
                    .map(|s| attr_str(&s, SESSION, "accountId"))
                    .filter(|x| !x.is_empty())
            });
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
            if let Some(sid) = first_ref(&a, "session")
                && let Ok(s) = caller.get(&sid)
            {
                seen.insert(sid.clone());
                session_entry(caller, &mut entry, &sid, &s, t);
            }
            agents.push(entry);
        }
        agents.sort_by_key(|a| a["slot"].as_i64().unwrap_or(0));
        fleets.push(json!({
            "id": fid, "name": attr_str(&f, FLEET, "name"), "state": attr_str(&f, FLEET, "state"),
            "maxAgents": attr_i64(&f, FLEET, "maxAgents"), "profiles": attr_list(&f, FLEET, "profiles"),
            "drone": first_ref(&f, "drone"), "sealKey": attr_str(&f, FLEET, "sealKey"),
            "droneVersion": attr_str(&f, FLEET, "droneVersion"), "startedAt": attr(&f, FLEET, "startedAt"),
            "agents": agents,
        }));
    }
    fleets.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    // sessions shared with the caller (pane profiles only) whose fleet it cannot see
    let mut shared = Vec::new();
    if only.is_none() {
        for s in query_all(caller, SESSION, json!({ "references": true, "limit": 100 }))? {
            let sid = id_of(&s);
            if seen.contains(&sid) {
                continue;
            }
            // the agent may not be readable: the session stands in for it
            let id = first_ref(&s, "agent").unwrap_or_else(|| sid.clone());
            let mut entry = json!({ "id": id, "name": attr_str(&s, SESSION, "agentName"), "account": first_ref(&s, "account") });
            session_entry(caller, &mut entry, &sid, &s, t);
            shared.push(entry);
        }
        shared.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    }
    Ok(json!({ "fleets": fleets, "shared": shared, "canAdmin": can_admin, "now": time::iso(t) }))
}

/// The last jobs of a session (inputs with their outcome), for readers of the session's jobs.
pub fn jobs(caller: &dyn Host, p: &Value) -> Result<Value, String> {
    let session = param(p, "session")?;
    readable(caller, session, SESSION)?;
    let limit = p
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(20)
        .clamp(1, 50) as usize;
    let mut items: Vec<Value> = session_jobs(caller, session)?
        .iter()
        .map(|j| {
            json!({
                "id": id_of(j), "kind": attr_str(j, JOB, "kind"), "state": attr_str(j, JOB, "state"),
                "error": attr(j, JOB, "error"), "payload": attr(j, JOB, "payload"), "enter": attr(j, JOB, "enter"),
                "requestedAt": attr(j, JOB, "requestedAt"), "requestedBy": first_ref(j, "requestedBy"),
                "closedAt": attr(j, JOB, "closedAt"),
            })
        })
        .collect();
    items.sort_by(|a, b| b["requestedAt"].as_str().cmp(&a["requestedAt"].as_str()));
    items.truncate(limit);
    Ok(json!({ "session": session, "jobs": items }))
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

/// Refuses every write to the module's objects that its carrier does not make, and every object
/// of a marker type. One exception: the agent registers its own pane (`registers_own_pane`).
pub fn guard(caller: &dyn Host, sys: &dyn Host, p: &Value) -> Result<Value, String> {
    let t = p.get("type").and_then(Value::as_str).unwrap_or_default();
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
/// session whose start failed, deletes closed jobs after their time, forgets the id of an agent's
/// account that was deleted outside the module, and removes an agent whose home was wiped
/// (objects, room, slot). It also shows what changed outside the module, on the agent and only on
/// a change: an assignment of `flotte:agent` that ended (`accountAssignment` emptied), an account
/// switched off or on (`accountActive`), a sponsor who is no longer `linkedBy`
/// (`sponsorChanged`, for accounts of another module, only while it reads the sponsor), and it
/// drops a sealed code older than its code. It ends or removes nothing because of these.
pub fn tick(h: &dyn Host, _p: &Value) -> Result<Value, String> {
    let t = now(h)?;
    let mut ops = Vec::new();
    let mut changed = 0;
    let mut deleted = Vec::<String>::new();
    let mut wiped = Vec::new();
    // changes to agents, one update per agent
    let mut agents: std::collections::BTreeMap<String, Map<String, Value>> = Default::default();
    for j in query_all(h, JOB, json!({ "references": true, "limit": 500 }))? {
        let id = id_of(&j);
        let kind = attr_str(&j, JOB, "kind");
        let state = job_state(&j);
        let times = job_times(&j);
        if kind == "wipe" && state == JobState::Done {
            wiped.extend(first_ref(&j, "session"));
            continue;
        }
        match rules::tick(&kind, state, times, t) {
            rules::Tick::Keep => {}
            rules::Tick::Set(to, err) => {
                changed += 1;
                ops.push(update(
                    &id,
                    JOB,
                    json!({ "state": to.as_str(), "error": err, "closedAt": time::iso(t) }),
                ));
                if kind == "start"
                    && matches!(to, JobState::Failed | JobState::Expired)
                    && let Some(s) = first_ref(&j, "session").and_then(|s| h.get(&s).ok())
                    && attr_str(&s, SESSION, "state") == "starting"
                {
                    ops.push(update(
                        &id_of(&s),
                        SESSION,
                        json!({ "state": "stopped", "stateSince": time::iso(t) }),
                    ));
                }
                // an enrolment the drone never took, or never reported: nobody knows whether
                // the code was used, so it goes
                if kind == "enroll"
                    && let Some(agent) = first_ref(&j, "session")
                        .and_then(|s| h.get(&s).ok())
                        .and_then(|s| first_ref(&s, "agent"))
                {
                    let e = err.unwrap_or(match to {
                        JobState::Unknown => "outcome_unknown",
                        _ => "drone_timeout",
                    });
                    let m = agents.entry(agent).or_default();
                    m.insert("enroll".into(), json!("failed"));
                    m.insert("enrollError".into(), json!(e));
                    m.insert("sealedCode".into(), Value::Null);
                    m.insert("sealedAt".into(), Value::Null);
                }
            }
            rules::Tick::Delete => {
                deleted.push(id.clone());
                ops.push(json!({ "op": "delete", "id": id }));
            }
        }
    }
    let mut cleared = 0;
    let mut shown = 0;
    for a in query_all(h, AGENT, json!({ "references": true, "limit": 500 }))? {
        if attr_str(&a, AGENT, "state") != "active" {
            continue;
        }
        let aid = id_of(&a);
        let Some(account) = first_ref(&a, "account") else {
            // an agent whose account was deleted outside the module (the kernel ended the
            // references with it, without a hook): the copy of the account's id on the session
            // and the id of the assignment on the agent go too, so that no page shows the
            // account as the agent's
            let Some(s) = first_ref(&a, "session").and_then(|sid| h.get(&sid).ok()) else {
                continue;
            };
            if attr_str(&s, SESSION, "accountId").is_empty() {
                continue;
            }
            cleared += 1;
            ops.push(update(&id_of(&s), SESSION, json!({ "accountId": null })));
            if !attr_str(&a, AGENT, "accountAssignment").is_empty() {
                agents
                    .entry(aid)
                    .or_default()
                    .insert("accountAssignment".into(), Value::Null);
            }
            continue;
        };
        let mut m = Map::new();
        // 1. the assignment of `flotte:agent` ended outside the module
        let asg = attr_str(&a, AGENT, "accountAssignment");
        if !asg.is_empty() && h.get(&asg).is_err() {
            m.insert("accountAssignment".into(), Value::Null);
        }
        let acc = h.get(&account).ok();
        // an agent bound before the origin was kept: once, from the account
        let mut origin = attr_str(&a, AGENT, "accountOrigin");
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
            let was = attr(&a, AGENT, "accountActive")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            if was != active {
                m.insert("accountActive".into(), json!(active));
            }
        }
        // 3. a sealed code older than the code inside
        let sealed_at = attr_time(&a, AGENT, "sealedAt");
        if !attr_str(&a, AGENT, "sealedCode").is_empty()
            && sealed_at.is_none_or(|at| t - at > rules::SEALED_TTL_MS)
        {
            m.insert("sealedCode".into(), Value::Null);
            m.insert("sealedAt".into(), Value::Null);
            // a job this run ended already named the reason (drone_timeout, outcome_unknown)
            if attr_str(&a, AGENT, "enroll") == "delivered"
                && !agents
                    .get(&aid)
                    .is_some_and(|x| x.contains_key("enrollError"))
            {
                m.insert("enroll".into(), json!("failed"));
                m.insert("enrollError".into(), json!("code_expired"));
            }
        }
        // 5. the sponsor of an account of another module is no longer whoever linked it; only
        // while the carrier reads the account's sponsor, otherwise nothing is written
        let linker = attr_str(&a, AGENT, "linkedBy");
        if !linker.is_empty()
            && foreign_origin(&origin)
            && let Some(sponsor) = acc.as_ref().and_then(|x| first_ref(x, "sponsor"))
        {
            let now_changed = sponsor != linker;
            let was = attr(&a, AGENT, "sponsorChanged")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if was != now_changed {
                m.insert("sponsorChanged".into(), json!(now_changed));
            }
        }
        // 6. the waker the sponsor named is not (or again) the fleet's drone: kept up to date
        // here too, should the fleet's drone change other than by `bindDrone`
        let fleet_drone = first_ref(&a, "fleet")
            .and_then(|fid| h.get(&fid).ok())
            .and_then(|f| first_ref(&f, "drone"));
        let stale = waker_stale(&attr_str(&a, AGENT, "wakerDrone"), fleet_drone.as_deref());
        if marked_stale(&a) != stale {
            m.insert("wakerStale".into(), json!(stale));
        }
        if !m.is_empty() {
            shown += 1;
            agents.entry(aid).or_default().extend(m);
        }
    }
    for (id, m) in agents {
        ops.push(update(&id, AGENT, Value::Object(m)));
    }
    let mut removed = 0;
    for session_id in wiped {
        let Ok(ctx) = ctx_of_session(h, &session_id) else {
            continue;
        };
        if attr_str(&ctx.agent, AGENT, "state") != "removing" {
            continue;
        }
        removed += 1;
        for j in all_ends(h, &session_id, "jobs")? {
            if !deleted.contains(&j) {
                deleted.push(j.clone());
                ops.push(json!({ "op": "delete", "id": j }));
            }
        }
        if let Some(s) = &ctx.screen_id {
            ops.push(json!({ "op": "delete", "id": s }));
        }
        ops.push(json!({ "op": "delete", "id": ctx.session_id }));
        ops.push(json!({ "op": "delete", "id": ctx.agent_id }));
        ops.push(json!({ "op": "delete", "id": ctx.agent_room }));
    }
    if !ops.is_empty() {
        h.order(&json!(ops))?;
    }
    Ok(
        json!({ "changed": changed, "deleted": deleted.len(), "removedAgents": removed, "accountsGone": cleared, "agentsShown": shown }),
    )
}
