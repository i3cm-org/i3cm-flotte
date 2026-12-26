// SPDX-License-Identifier: Apache-2.0
//! Operations of the flotte module: fleets of agent sessions, whose panes are read and typed into
//! only through the kernel, with its rights and its audit. The kernel is reached through
//! [`Host`]; the WebAssembly component (`../component`) implements it on the kernel's
//! connection, and [`sim`] (feature `sim`) on an in-memory tenant for the tests.
//!
//! Rights come from rooms: the module's room `flotte`, below it one room per fleet, below that
//! one room per agent. `Fleet` and `Agent` lie in the fleet's room; `Session` and `Screen` in the
//! agent's room. A session carries its jobs as parts (`Job`, `ScreenJob`); agents and fleets carry
//! the module's tasks as parts (`tasks:Task`). Every write goes through the module's carrier.

pub mod blockers;
pub mod foreign;
pub mod job;
pub mod ops;
pub mod rules;
pub mod screen;
#[cfg(any(test, feature = "sim"))]
pub mod sim;
pub mod tasks;
pub mod time;
pub mod units;

use serde_json::{Value, json};

/// What the module needs from the kernel, on one identity (the caller, or the module's carrier).
pub trait Host {
    /// The account this handle acts as.
    fn me(&self) -> String;
    fn get(&self, id: &str) -> Result<Value, String>;
    fn query(&self, t: &str, filter: &Value) -> Result<Value, String>;
    fn ends(&self, id: &str, end: &str, offset: u32, limit: u32) -> Result<Vec<String>, String>;
    /// `ops` is a list of order operations, or `{"ops": [...], "expectVersions": {...}}`.
    fn order(&self, ops: &Value) -> Result<Value, String>;
    fn text(&self, id: &str, text_type: &str) -> Result<String, String>;
    fn may(&self, id: &str, art: &str) -> Result<bool, String>;
    /// The module's rooms in the tenant as `{name: id}`.
    fn rooms(&self) -> Result<Value, String>;
    /// Milliseconds since 1970-01-01 UTC by the kernel's clock.
    fn now_ms(&self) -> Result<i64, String>;

    // Agent accounts of the module (kernel 0.12.7). The writing functions need the carrier's
    // handle; creating one and issuing its code also the request of a person with a token of
    // their own. A failure aborts the whole order of the operation. An account the module made
    // is deleted like any object, with `{"op": "delete", "id": …}` in an `order` of the carrier.

    /// A new agent account for the person who asks, in a room of the module; its id.
    fn create_agent_account(&self, name: &str, room: &str) -> Result<String, String>;
    /// A redemption code for an agent account of the module, for its sponsor only:
    /// `{"invitation", "secret", "expires"}`. Only in an operation marked `secretResult`. It ends
    /// the account's open code, but none of its tokens.
    fn issue_redeem_code(&self, account: &str, ttl_minutes: u32) -> Result<Value, String>;
    /// Ends the valid tokens and the open code of an agent account of the module; the number of
    /// tokens it ended.
    fn revoke_tokens(&self, account: &str) -> Result<u32, String>;
    /// Switches an agent account of the module off; one that is off already stays as it is. Its
    /// tokens stop working while it is off but do not end: [`Host::revoke_tokens`] ends them.
    fn deactivate_account(&self, account: &str) -> Result<(), String>;
    /// The state of an agent account of the module: `{"account", "active", "sponsor",
    /// "redeemedAt", "attemptsAfterUse", "tokens", "tokenExpires", "lastUsed"}`. Never aborts.
    fn account_info(&self, account: &str) -> Result<Value, String>;
    /// What would stand in the way of deleting these objects now, in this order (kernel
    /// 0.13.0-beta.1): `{"blockers": [{"object", "type", "field", "target", "transaction"?}], "total",
    /// "more_hidden", "hidden_settings"?, "total_capped"?}`, by the rights of this handle. Deletes
    /// nothing; never aborts the open order. When the deletion would be refused for another reason,
    /// that is the error.
    fn blockers(&self, ids: &[String]) -> Result<Value, String>;
    /// The module's generators (`{"action": "list"}`: its schedules as `schedule:<op>` with
    /// `identity`, `state` and `failures`).
    fn generator(&self, request: &Value) -> Result<Value, String>;

    // Explicit transactions (kernel 0.13, WIT 0.13.0). They belong to this module and the handle's
    // account. Each call is a database transaction of its own beside the open order: it does not
    // see what the open order wrote, its errors do not fail the open order, and what it did stays
    // when the operation fails later. An object the open order wrote is refused
    // (`tx.written_in_order`). Reads never show what a transaction holds pending.

    /// Opens a transaction: `{"ttl": seconds, "expect": {id: version}}`, both optional; answers
    /// `{"id", "state", "deadline", …}`. `tx.too_many` when the account has 16 open ones.
    fn begin_transaction(&self, request: &Value) -> Result<Value, String>;
    /// [`Host::order`] as a request of a transaction. A passing conflict (`lock.held`,
    /// `order.retry`) and `server.busy` leave the transaction open, any other error throws it away.
    fn order_in(&self, tx: &str, ops: &Value) -> Result<Value, String>;
    /// Makes the transaction valid: `{"expect": {id: version}, "dry_run": bool}`, both optional.
    /// An end that runs into a lock (`order.retry`) leaves the transaction open: end it again or roll
    /// it back. Any other error of the end throws it away.
    fn end_transaction(&self, tx: &str, request: &Value) -> Result<Value, String>;
    fn rollback_transaction(&self, tx: &str) -> Result<Value, String>;
    /// Locks objects for the transaction until it ends: `{"objects": [id], "mode": "write" |
    /// "read"}`, all or none. `lock.held` at once when another holds one of them. An error leaves
    /// the transaction open.
    fn transaction_lock(&self, tx: &str, request: &Value) -> Result<Value, String>;
    /// The transactions of this module and account, newest first: `{"state": "open"}` (optional);
    /// `{"items": […]}`. One past its deadline may still be listed as `open`.
    fn transactions(&self, request: &Value) -> Result<Value, String>;
}

/// The order `ops` (a list, or `{"ops", "expectVersions"}`) as a request of transaction `tx`.
pub fn order_in(tx: &str, ops: &Value) -> Value {
    let mut order = match ops {
        Value::Object(_) => ops.clone(),
        _ => json!({ "ops": ops }),
    };
    order["transaction"] = json!(tx);
    order
}

// ---------------------------------------------------------------------------------------------
// Names

pub const NS: &str = "flotte";
/// The module's version: a drone older than this cannot carry its jobs.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const MODULE_ROOM: &str = "flotte";

pub const FLEET: &str = "flotte:Fleet";
pub const AGENT: &str = "flotte:Agent";
pub const SESSION: &str = "flotte:Session";
pub const SCREEN: &str = "flotte:Screen";
/// The part of a session that carries its job for the drone (start, stop, keys, enroll).
pub const JOB: &str = "flotte:Job";
/// The part of a session that carries its snapshot job.
pub const SCREEN_JOB: &str = "flotte:ScreenJob";
/// The part of a session whose agent is being removed: the removal waits for the drone. The one
/// processing type of the module (`@retries`): the kernel counts its failed attempts.
pub const WIPE_JOB: &str = "flotte:WipeJob";
/// The failure type the kernel generates for [`WIPE_JOB`] and attaches when a removal failed for
/// good. Only the kernel writes it.
pub const WIPE_FAILURE: &str = "flotte:WipeJobFailure";
/// The task type of the tasks module, attached by the module's schedules to agents and fleets.
pub const TASK: &str = "tasks:Task";
/// The role of the module's tasks.
pub const TASK_ROLE: &str = "flotte:fleetOperator";
/// The text of a `Screen` that holds the snapshot.
pub const SCREEN_TEXT: &str = "flotte:screen";

/// Marker types: no object of them ever exists. `create` on one, in a profile, means "may call
/// these operations here"; the operations ask the kernel with `may`, so the kernel's own rules
/// (rooms, assignments, groups) decide.
pub const ADMIN_RIGHT: &str = "flotte:AdminRight";
pub const START_RIGHT: &str = "flotte:StartRight";
pub const SHARE_RIGHT: &str = "flotte:ShareRight";
pub const DRONE_RIGHT: &str = "flotte:DroneRight";
pub const MARKERS: &[&str] = &[ADMIN_RIGHT, START_RIGHT, SHARE_RIGHT, DRONE_RIGHT];
/// The types of the module that objects carry (the last three as parts of a session).
pub const TYPES: &[&str] = &[FLEET, AGENT, SESSION, SCREEN, JOB, SCREEN_JOB, WIPE_JOB];

pub const VIEWER: &str = "flotte:viewer";
pub const OPERATOR: &str = "flotte:operator";
pub const FLEET_ADMIN: &str = "flotte:fleetAdmin";
pub const PANE_VIEWER: &str = "flotte:paneViewer";
pub const PANE_WRITER: &str = "flotte:paneWriter";
pub const PANE_OWNER: &str = "flotte:paneOwner";
pub const DRONE: &str = "flotte:drone";
pub const FLEET_OPERATOR: &str = "flotte:fleetOperator";
/// The profile of an agent's own account at its agent's room: registers the pane.
pub const AGENT_PROFILE: &str = "flotte:agent";

/// The room below each fleet's room that holds the agent accounts the module makes.
pub const ACCOUNTS_ROOM: &str = "_accounts";
/// `origin` of an agent account the module made.
pub const ORIGIN: &str = "module:flotte";
/// The prefix of `origin` of an agent account a module made (`module:<name>`).
pub const MODULE_ORIGIN_PREFIX: &str = "module:";
/// Minutes a redemption code of `issueCode` lives.
pub const CODE_MINUTES: u32 = 60;

/// Flags of an operation, as `i3cm/module.ts` declares them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpDef {
    pub name: &'static str,
    /// runs (part of) its work as the carrier `system`
    pub impersonates: bool,
    /// only when an account called it itself, never through `call`, a hook or a schedule
    pub direct_only: bool,
    /// only for person accounts
    pub human_only: bool,
    pub data_source: bool,
    pub hook_only: bool,
    /// the answer carries a secret: the kernel never keeps it
    pub secret_result: bool,
}

const fn op(name: &'static str, impersonates: bool, direct_only: bool, human_only: bool) -> OpDef {
    OpDef {
        name,
        impersonates,
        direct_only,
        human_only,
        data_source: false,
        hook_only: false,
        secret_result: false,
    }
}

/// Every operation of the module. A test checks this table against `i3cm/module.ts`.
pub const OPERATIONS: &[OpDef] = &[
    op("createFleet", true, true, true),
    op("bindDrone", true, true, true),
    op("unbindDrone", true, true, true),
    op("retireFleet", true, true, true),
    op("registerDrone", true, true, false),
    op("addAgent", true, true, true),
    op("createAccount", true, true, true),
    OpDef {
        secret_result: true,
        ..op("issueCode", true, true, true)
    },
    op("linkAccount", true, true, true),
    op("unlinkAccount", true, true, true),
    op("deliverCode", true, true, true),
    op("removeAgent", true, true, true),
    op("startSession", true, true, false),
    op("stopSession", true, true, false),
    op("showPane", true, true, false),
    op("sendKeys", true, true, false),
    op("sharePane", true, true, true),
    op("unsharePane", true, true, true),
    OpDef {
        // the answer carries the input or the sealed code: the kernel never keeps it
        secret_result: true,
        ..op("claimJob", true, true, false)
    },
    op("reportJob", true, true, false),
    op("reportWipe", true, true, false),
    op("reportState", true, true, false),
    OpDef {
        // the carrier sees the types of other modules at the objects
        name: "overview",
        impersonates: true,
        direct_only: false,
        human_only: false,
        data_source: true,
        hook_only: false,
        secret_result: false,
    },
    OpDef {
        name: "jobs",
        impersonates: false,
        direct_only: false,
        human_only: false,
        data_source: true,
        hook_only: false,
        secret_result: false,
    },
    OpDef {
        name: "guard",
        impersonates: true,
        direct_only: false,
        human_only: false,
        data_source: false,
        hook_only: true,
        secret_result: false,
    },
    op("tick", false, false, false),
    op("syncTasks", false, false, false),
    op("syncAccountTasks", false, false, false),
    op("endRights", false, false, false),
    OpDef {
        hook_only: true,
        ..op("migrate", false, false, false)
    },
];

/// The operations the kernel calls only from its pane routes (`pane` in `i3cm/module.ts`): `show`
/// with `{agent, object}`, `keys` with `{agent, object, keys, enter}`.
pub const PANE_OPS: &[&str] = &["showPane", "sendKeys"];

pub fn op_def(name: &str) -> Option<&'static OpDef> {
    OPERATIONS.iter().find(|o| o.name == name)
}

/// Runs an operation by name. `sys` is the carrier's handle for operations that impersonate it.
pub fn dispatch(
    op: &str,
    caller: &dyn Host,
    sys: Option<&dyn Host>,
    p: &Value,
) -> Result<Value, String> {
    run(op, caller, sys, p).map_err(|e| foreign::told(caller, sys, e))
}

fn run(op: &str, caller: &dyn Host, sys: Option<&dyn Host>, p: &Value) -> Result<Value, String> {
    let need = || {
        sys.ok_or_else(|| {
            error(
                "flotte.internal",
                500,
                "the operation needs the module's carrier",
                "Report this as a bug.",
                json!({ "op": op }),
            )
        })
    };
    match op {
        "createFleet" => ops::create_fleet(caller, need()?, p),
        "bindDrone" => ops::bind_drone(caller, need()?, p),
        "unbindDrone" => ops::unbind_drone(caller, need()?, p),
        "retireFleet" => ops::retire_fleet(caller, need()?, p),
        "registerDrone" => ops::register_drone(caller, need()?, p),
        "addAgent" => ops::add_agent(caller, need()?, p),
        "createAccount" => ops::create_account(caller, need()?, p),
        "issueCode" => ops::issue_code(caller, need()?, p),
        "linkAccount" => ops::link_account(caller, need()?, p),
        "unlinkAccount" => ops::unlink_account(caller, need()?, p),
        "deliverCode" => ops::deliver_code(caller, need()?, p),
        "removeAgent" => ops::remove_agent(caller, need()?, p),
        "startSession" => ops::start_session(caller, need()?, p),
        "stopSession" => ops::stop_session(caller, need()?, p),
        "showPane" => ops::show_pane(caller, need()?, p),
        "sendKeys" => ops::send_keys(caller, need()?, p),
        "sharePane" => ops::share_pane(caller, need()?, p),
        "unsharePane" => ops::unshare_pane(caller, need()?, p),
        "claimJob" => ops::claim_job(caller, need()?, p),
        "reportJob" => ops::report_job(caller, need()?, p),
        "reportWipe" => ops::report_wipe(caller, need()?, p),
        "reportState" => ops::report_state(caller, need()?, p),
        "overview" => ops::overview(caller, need()?, p),
        "jobs" => ops::jobs(caller, p),
        "guard" => ops::guard(caller, need()?, p),
        "tick" => ops::tick(caller, p),
        "syncTasks" => tasks::sync_tasks(caller, p),
        "syncAccountTasks" => tasks::sync_account_tasks(caller, p),
        "endRights" => ops::end_rights(caller, p),
        "migrate" => ops::migrate(caller, p),
        other => Err(error(
            "flotte.unknown_operation",
            404,
            "no such operation",
            "See the operations in the module's documentation.",
            json!({ "op": other }),
        )),
    }
}

// ---------------------------------------------------------------------------------------------
// Errors

/// An error as the kernel expects it from module code.
pub fn error(id: &str, status: u16, description: &str, hint: &str, params: Value) -> String {
    json!({ "error_id": id, "description": description, "hint": hint, "params": params, "status": status }).to_string()
}

/// The kernel's answer for an object the caller may not see or a right it lacks.
pub fn denied(what: &str) -> String {
    error(
        "rights.denied",
        404,
        "no such object, or no right for this",
        "Ask whoever runs the fleet for the right profile.",
        json!({ "what": what }),
    )
}

/// The `error_id` of an error string (module or kernel).
pub fn error_id(e: &str) -> String {
    serde_json::from_str::<Value>(e)
        .ok()
        .and_then(|v| v.get("error_id").and_then(Value::as_str).map(String::from))
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------------------------
// Reading objects as the kernel answers them

/// An attribute of an object as `get` answers it (`parts[].attributes`).
pub fn attr<'a>(obj: &'a Value, t: &str, name: &str) -> Option<&'a Value> {
    obj.get("parts")?
        .as_array()?
        .iter()
        .find(|p| p.get("type").and_then(Value::as_str) == Some(t))?
        .get("attributes")?
        .get(name)
        .filter(|v| !v.is_null())
}

pub fn attr_str(obj: &Value, t: &str, name: &str) -> String {
    attr(obj, t, name)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

pub fn attr_i64(obj: &Value, t: &str, name: &str) -> Option<i64> {
    attr(obj, t, name).and_then(|v| {
        v.as_i64()
            .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
    })
}

pub fn attr_time(obj: &Value, t: &str, name: &str) -> Option<i64> {
    attr(obj, t, name)
        .and_then(Value::as_str)
        .and_then(time::parse)
}

pub fn attr_list(obj: &Value, t: &str, name: &str) -> Vec<String> {
    attr(obj, t, name)
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

/// The ids at a reference end of an object as `get` answers it (at most 100 per end).
pub fn refs(obj: &Value, end: &str) -> Vec<String> {
    obj.get("references")
        .and_then(|r| r.get(end))
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

/// The order operation that ends every link at one end of an object, seen or not: `end` of
/// `reference`. The reference is always named. The bare name of an end is ambiguous for the kernel
/// (`path.ambiguous`) as soon as the object carries two types with an end of that name, and anyone who
/// may create a type at one of the module's objects can attach it there, such as `dms:Document` with
/// its `concerns` beside `tasks:Task`.
pub fn unlink_end(id: &str, reference: &str, end: &str) -> Value {
    json!({ "op": "unlink", "reference": reference, "id": id, "end": end })
}

/// [`unlink_end`] where `reference` is declared: its last name is the end.
pub fn unlink(id: &str, reference: &str) -> Value {
    let end = reference.rsplit('.').next().unwrap_or_default();
    unlink_end(id, reference, end)
}

pub fn first_ref(obj: &Value, end: &str) -> Option<String> {
    refs(obj, end).into_iter().next()
}

pub fn has_type(obj: &Value, t: &str) -> bool {
    obj.get("types")
        .and_then(Value::as_array)
        .is_some_and(|ts| {
            ts.iter()
                .any(|x| x.get("type").and_then(Value::as_str) == Some(t) || x.as_str() == Some(t))
        })
}

/// The rooms an object lies in, as `get` answers them.
pub fn rooms_of(obj: &Value) -> Vec<String> {
    obj.get("rooms")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

pub fn version_of(obj: &Value) -> Value {
    obj.get("_version").cloned().unwrap_or(Value::Null)
}

pub fn id_of(obj: &Value) -> String {
    obj.get("id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// All objects of a query with a `where` expression, paged by key.
pub fn query_all(h: &dyn Host, t: &str, filter: Value) -> Result<Vec<Value>, String> {
    let mut out = Vec::new();
    let mut f = filter;
    loop {
        let page = h.query(t, &f)?;
        out.extend(
            page.get("items")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
        );
        match page.get("next").and_then(Value::as_str) {
            Some(next) => f["after"] = json!(next),
            None => return Ok(out),
        }
    }
}

/// All ids at a reference end, paged through until a page is empty. The kernel fills a page with
/// objects that are not deleted and leaves out of it afterwards those the caller does not read: a page
/// can be short, but empty before the end only when it held nothing the caller reads. The module's
/// carrier reads every agent of a fleet, and a fleet has 20 at most.
pub fn all_ends(h: &dyn Host, id: &str, end: &str) -> Result<Vec<String>, String> {
    const PAGE: u32 = 500;
    let mut out = Vec::new();
    let mut offset = 0u32;
    loop {
        let page = h.ends(id, end, offset, PAGE)?;
        if page.is_empty() {
            return Ok(out);
        }
        out.extend(page);
        offset += PAGE;
    }
}
#[cfg(test)]
mod tests;
