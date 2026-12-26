// SPDX-License-Identifier: Apache-2.0
//! A kernel mock for the integration tests of the fleet module.
//!
//! Answers in the kernel's forms. It is test code: it runs in CI and in test images only, never in
//! front of real users, and it has no real authentication (a token names an account; a token
//! marked as made in a browser session stands for the device cookie and such tokens).
//!
//! What it serves:
//! - `POST /v1/modules/flotte/ops/{op}`: the module's operations (data sources included), with
//!   `Idempotency-Key` replay, run through the module's own logic on an in-memory tenant. The
//!   answer of an operation marked `secretResult` is never kept: a repeat answers
//!   `409 idempotency.secret_result`. A token made in a browser session gets
//!   `agent.token_required` from the agent account functions.
//! - `POST /v1/orders {"ops"}`: an order of the caller with the kernel's rights and the module's
//!   `before` hook; the pane routes count a link of `flotte:Session.account` only when the agent
//!   account wrote it itself.
//! - `POST /v1/invitations/redeem {"secret"}` (no token, `X-I3cm-Request: 1`): a redemption
//!   code of an agent account of the module, once, for a token of 90 days.
//! - `GET /v1/filters/{ns:name}/events?after=&wait=`: filter events with long-poll; an old cursor
//!   gets `410 events.gone`; without `after` the poll starts at the head and waits like with it;
//!   a `wait` over 60 s gets `400 events.wait_too_long`, as the kernel answers; an account without
//!   any assignment, such as a drone taken off its fleet, gets `404 filter.unknown`.
//! - `GET /v1/agents/{account}/pane` and `POST /v1/agents/{account}/pane/keys`: the pane routes.
//!   They call `showPane` with `{agent, object}` and `sendKeys` with `{agent, object, keys,
//!   enter}` (`agent` the account, `object` the session), with the rights check of the table
//!   below and the error ids `pane.no_provider`, `pane.ambiguous`, `pane.token_required`,
//!   `pane.keys_too_long`, `pane.bad_request`, `rights.denied`. Called through
//!   `POST /v1/modules/flotte/ops/{op}`, the two operations answer `409 operation.pane_only`.
//!   Not mocked: `module.upgrade_pending` and `module.no_runtime`.
//! - `GET /v1/drones/me`, `GET /v1/objects/{id}`, `POST /v1/objects/batch`,
//!   `GET /v1/types/{t}/objects?where=&after=&limit=`, `PATCH /v1/objects/{id}` (a direct write,
//!   refused for the module's types), in the answer forms of the kernel: object reads without
//!   `references` except from the batch with `references: true`, lists as bare arrays of summaries.
//! - `POST /v1/locks {"filter", "limit", "mode", "ttl"}`, `POST /v1/locks/{id}/refresh {"ttl"}`,
//!   `DELETE /v1/locks/{id}` and the header `I3cm-Lock` on module operations: write locks on what a
//!   filter finds. `POST /v1/objects/{id}/fail {"type", "message", "final", …}` reports a failed
//!   attempt; the mock counts attempts, keeps the waiting times and attaches the failure type as the
//!   kernel does, also for a lock that runs out. `GET /v1/failures`,
//!   `POST /v1/failures/{id}/{type}/retry` and `…/discard`: the failure list.
//! - `POST /v1/transactions {"ttl", "expect"}`, `GET /v1/transactions?state=`,
//!   `GET /v1/transactions/{id}`, `POST /v1/transactions/{id}/locks`, `…/end`, `…/rollback`, and
//!   `"transaction"` in `POST /v1/orders`: explicit transactions of the caller, as the simulation
//!   keeps them (`flotte_logic::sim::tx`). Not mocked: `…/resume`, `…/objects` and breaking one.
//! - `GET /v1/ui/pages`: the module's pages as the kernel would list them for the caller.
//! - `/mock/...`: test control (accounts, assignments, clock, schedule, audit, events, a dump
//!   of the tenant with every version for the search of a marker, what a tenant administrator
//!   does outside the module: switch an agent account off, delete it, end an assignment, and
//!   `POST /mock/fail-lists {"type", "times"}`: the next lists of objects of that type answer
//!   `503 server.unavailable`).
//! - `/mock/...` for the drone's job protocol:
//!   - `POST /mock/before-op {"op", "times", "actions"}`: before each of the next `times` calls of
//!     the operation `op` (through `POST /v1/modules/flotte/ops/{op}`), the actions run in turn:
//!     `{"run": op, "as": account, "params"}` an operation, `{"pane": account, "as": account,
//!     "body"}` the pane keys route, `{"write": [ops]}` an order as the module's carrier,
//!     `{"mute": bool}` event delivery off or on, `{"advance": ms}` the clock moved forward.
//!     `{"hold": [object ids], "ttl": seconds}` a transaction of the module's carrier that locks
//!     the objects, as a run of a schedule does (whoever writes them gets `lock.held`).
//!     `times: 0` clears the hooks of `op`.
//!   - `POST /mock/fail-ops {"op", "error_id", "status", "times"}`: the next calls of `op` are
//!     refused with that error, without running.
//!   - `POST /mock/lose-answers {"op", "times"}`: the next successful calls of `op` run, but their
//!     answer gets lost on the way (`502`), so that the caller repeats them.
//!   - `POST /mock/delay-ops {"op", "ms", "times"}`: the next calls of `op` wait that long before
//!     they run (outside the lock: other requests go on meanwhile).
//!   - `fail-ops` with the `op` `fail` refuses `POST /v1/objects/{id}/fail` that way.
//!   - `POST /mock/pause {"account", "on"}`: a paused drone gets no lock by filter.
//!   - `GET /mock/locks`: every lock taken (not the empty answers), refreshed or released, and
//!     every attempt reported, in order, as `GET /mock/ops`.
//!   - `POST /mock/hold {"objects", "ttl"}`: that transaction at once; its answer names the `id`.
//!   - `POST /mock/busy {"objects", "noSlot"}`: another order is writing these objects, so that a
//!     request of a transaction gets `order.retry`; no slot is free for module code beside its
//!     order (`server.busy`). Replaces what was set before.
//!   - `POST /mock/protect {"on"}`: an order or the end of a transaction that deletes an object
//!     something else still points to is refused at its end (`object.referenced`), as from kernel
//!     0.13.0-beta.1 on.
//!   - `POST /mock/mute-events {"on"}`: long polls answer no events (their cursor stays).
//!   - `POST /mock/write {"ops"}`: an order as the module's carrier, past the rights.
//!   - `GET /mock/ops`: every operation called through HTTP, in order, with caller, parameters,
//!     `Idempotency-Key`, status and error id.
//!
//! As the kernel, only successful answers are kept for an `Idempotency-Key`: a refused call may
//! be repeated with the same key.
//!
//! Where the mock is simpler than the kernel's event stream:
//! - it does not check the token and the rights again while a long poll waits (the kernel
//!   does so every 30 s);
//! - `events.gone` comes only for a cursor the mock dropped itself (`POST /mock/drop-events`),
//!   not for a cursor that grew too old;
//! - while a poll waits, its cursor does not move on; this has no effect, as the poll answers
//!   with the first events it finds.
//!
//! Agent accounts the module makes behave as in kernel 0.12.7: a new code ends the open code but
//! no token; `revoke-tokens` ends every token (they answer `401` afterwards) and the open code;
//! the module's carrier deletes such an account with `{"op": "delete"}` (refused when it holds an
//! assignment outside the module's rooms), after which `account-info` answers `agent.not_found`.
//! Switched-off accounts count against the sponsor's limit of 20, deleted ones do not.
//!
//! Rights of the pane routes (caller's profiles on the session's room or above):
//!
//! | route | needs, in the order checked | otherwise |
//! |---|---|---|
//! | show | `read` on the session (a pane profile) | `404 pane.no_provider` |
//! | show | one such session | `409 pane.ambiguous` with `objects` |
//! | keys | a token of the caller's own, not one made in a browser session | `403 pane.token_required` |
//! | keys | at most 1,024 characters | `400 pane.keys_too_long` |
//! | keys | `read` on the session | `404 pane.no_provider` |
//! | keys | one such session | `409 pane.ambiguous` with `objects` |
//! | keys | `write` on `flotte:Session` there (`paneWriter`, `paneOwner`), whatever other parts it carries | `404 rights.denied` |
//!
//! Redeeming answers `401` for `invitation.used`, `invitation.revoked`, `invitation.expired`,
//! `invitation.unknown` and `invitation.inactive`, as the kernel does.
//!
//! The clock runs with real time; `POST /mock/advance` moves it forward on top. The minutely
//! schedule runs on its own every 60 s of mock time, and on `POST /mock/schedule`.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use flotte_logic::sim::{Kernel, Via};
use serde_json::{Value, json};

const MAX_BODY: usize = 1 << 20;
const MAX_WAIT_S: u64 = 60;

struct State {
    k: Kernel,
    /// token → account
    tokens: BTreeMap<String, String>,
    /// tokens made in a browser session (they read the pane, but do not type)
    browser: BTreeSet<String>,
    /// (account, key) → (status, body)
    replay: BTreeMap<(String, String), (u16, Value)>,
    /// mock time at the start, real time at the start, extra offset
    start_clock: i64,
    started: Instant,
    offset: i64,
    last_tick: i64,
    /// answer every long poll with `409 events.too_many` (test control)
    streams_full: bool,
    /// answer this many lists of objects of a type with `503 server.unavailable` (test control)
    fail_lists: Option<(String, u32)>,
    /// actions before the next calls of an operation (test control)
    hooks: Vec<Hook>,
    /// refusals of the next calls of an operation: op → (error id, status, times)
    fail_ops: BTreeMap<String, (String, u16, u32)>,
    /// answers of the next calls of an operation that get lost after it ran: op → times
    lose_answers: BTreeMap<String, u32>,
    /// waits before the next calls of an operation: op → (ms, times)
    delays: BTreeMap<String, (u64, u32)>,
    /// long polls answer no events
    mute_events: bool,
    /// every operation called through HTTP
    ops_log: Vec<Value>,
    /// every lock taken, refreshed or released and every failed attempt reported
    locks_log: Vec<Value>,
}

struct Hook {
    op: String,
    times: u32,
    actions: Vec<Value>,
}

/// An order as the module's carrier, past the rights (test control).
fn carrier_write(s: &mut State, ops: &Value) -> Result<Value, String> {
    let carrier = s.k.w.borrow().carrier.clone();
    let saved = s.k.w.borrow().clone();
    let r = s.k.w.borrow_mut().apply(&carrier, ops);
    match &r {
        Ok(_) => s.k.w.borrow_mut().commit(),
        Err(_) => *s.k.w.borrow_mut() = saved,
    }
    r
}

/// The strings of a list in a request.
fn strings(b: &Value, key: &str) -> Vec<String> {
    let list = b.get(key).and_then(Value::as_array).into_iter().flatten();
    list.filter_map(|x| x.as_str().map(String::from)).collect()
}

/// Runs the actions of a hook; their outcomes for the log.
fn run_actions(s: &mut State, actions: &[Value]) -> Vec<Value> {
    let empty = json!({});
    let mut out = Vec::new();
    for a in actions {
        let who = a
            .get("as")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let r = if let Some(on) = a.get("mute").and_then(Value::as_bool) {
            s.mute_events = on;
            Ok(json!({ "mute": on }))
        } else if let Some(ms) = a.get("advance").and_then(Value::as_i64) {
            s.offset += ms.max(0);
            s.sync_clock();
            Ok(json!({ "advance": ms }))
        } else if let Some(account) = a.get("pane").and_then(Value::as_str) {
            s.k.pane_keys(&who, account, a.get("body").unwrap_or(&empty))
        } else if let Some(op) = a.get("run").and_then(Value::as_str) {
            let params = a.get("params").cloned().unwrap_or_else(|| json!({}));
            s.k.call(&who, op, params, Via::Request)
        } else if let Some(ops) = a.get("write") {
            carrier_write(s, ops)
        } else if a.get("hold").is_some() {
            let ttl = a.get("ttl").and_then(Value::as_i64).unwrap_or(30);
            s.k.hold(&strings(a, "hold"), ttl)
        } else {
            Err("unknown action".to_string())
        };
        out.push(match r {
            Ok(v) => json!({ "ok": v }),
            Err(e) => json!({ "error": e }),
        });
    }
    out
}

/// Fires the hooks of an operation that are due.
fn fire_hooks(s: &mut State, op: &str) -> Vec<Value> {
    let mut actions = Vec::new();
    for h in s.hooks.iter_mut().filter(|h| h.op == op && h.times > 0) {
        h.times -= 1;
        actions.extend(h.actions.iter().cloned());
    }
    s.hooks.retain(|h| h.times > 0);
    if actions.is_empty() {
        return Vec::new();
    }
    run_actions(s, &actions)
}

impl State {
    fn sync_clock(&mut self) {
        let want = self.start_clock + self.started.elapsed().as_millis() as i64 + self.offset;
        let now = self.k.now();
        if want > now {
            self.k.advance(want - now);
        }
        if self.k.now() - self.last_tick >= 60_000 {
            self.last_tick = self.k.now();
            self.k.w.borrow_mut().sweep_transactions();
            let _ = self.k.schedule();
            let _ = self.k.run_schedule("syncTasks");
            let _ = self.k.run_schedule("endRights");
            // hourly at minute 30
            if (self.k.now() / 60_000) % 60 == 30 {
                let _ = self.k.run_schedule("syncAccountTasks");
            }
        }
    }
}

type Shared = Arc<Mutex<State>>;

struct Request {
    method: String,
    path: String,
    query: BTreeMap<String, String>,
    headers: BTreeMap<String, String>,
    body: Value,
}

struct Response {
    status: u16,
    body: Value,
    replay: bool,
}

fn ok(body: Value) -> Response {
    Response {
        status: 200,
        body,
        replay: false,
    }
}

fn fail(e: &str) -> Response {
    let v: Value = serde_json::from_str(e)
        .unwrap_or_else(|_| json!({ "error_id": "server.error", "description": e }));
    let status = v.get("status").and_then(Value::as_u64).unwrap_or(400) as u16;
    Response {
        status,
        body: v,
        replay: false,
    }
}

fn refuse(status: u16, id: &str, description: &str) -> Response {
    Response {
        status,
        body: json!({ "error_id": id, "description": description, "status": status }),
        replay: false,
    }
}

fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let hex = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match (
            b[i],
            b.get(i + 1).and_then(|c| hex(*c)),
            b.get(i + 2).and_then(|c| hex(*c)),
        ) {
            (b'+', _, _) => out.push(b' '),
            (b'%', Some(h), Some(l)) => {
                out.push(h * 16 + l);
                i += 2;
            }
            (c, _, _) => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn read_request(stream: &mut TcpStream) -> Option<Request> {
    let mut r = BufReader::new(stream.try_clone().ok()?);
    let mut line = String::new();
    r.read_line(&mut line).ok()?;
    let mut parts = line.split_whitespace();
    let method = parts.next()?.to_string();
    let target = parts.next()?.to_string();
    let mut headers = BTreeMap::new();
    loop {
        let mut h = String::new();
        r.read_line(&mut h).ok()?;
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    let len: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    if len > MAX_BODY {
        return None;
    }
    let mut buf = vec![0; len];
    r.read_exact(&mut buf).ok()?;
    let body = if buf.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&buf).unwrap_or(Value::Null)
    };
    let (path, q) = target.split_once('?').unwrap_or((&target, ""));
    let query = q.split('&').filter(|p| !p.is_empty()).map(|p| {
        let (k, v) = p.split_once('=').unwrap_or((p, ""));
        (decode(k), decode(v))
    });
    Some(Request {
        method,
        path: decode(path),
        query: query.collect(),
        headers,
        body,
    })
}

fn write_response(stream: &mut TcpStream, r: &Response) {
    let text = r.body.to_string();
    let reason = match r.status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        410 => "Gone",
        503 => "Service Unavailable",
        _ => "Status",
    };
    let replay = if r.replay {
        "Idempotent-Replay: true\r\n"
    } else {
        ""
    };
    let head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{}Connection: close\r\n\r\n",
        r.status,
        reason,
        text.len(),
        replay
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(text.as_bytes());
    let _ = stream.flush();
}

fn token(req: &Request) -> Option<&str> {
    Some(
        req.headers
            .get("authorization")?
            .strip_prefix("Bearer ")?
            .trim(),
    )
}

fn caller(s: &State, req: &Request) -> Option<String> {
    let t = token(req)?;
    s.tokens.get(t).cloned().or_else(|| s.k.token_account(t))
}

fn split(path: &str) -> Vec<&str> {
    path.trim_matches('/').split('/').collect()
}

/// Pages as `GET /v1/ui/pages` lists them for the module, in the kernel's form (a bare array in
/// declaration order): `main` when the caller holds one of the module's profiles at any room,
/// `fleets` when the caller has `create` on `flotte:AdminRight` at the module's room.
fn pages(s: &State, who: &str) -> Value {
    let w = s.k.w.borrow();
    let held: Vec<String> = w.assignments(who).into_iter().map(|(_, p, _)| p).collect();
    let mut out = Vec::new();
    let main = [
        "flotte:viewer",
        "flotte:operator",
        "flotte:fleetAdmin",
        "flotte:paneViewer",
        "flotte:paneWriter",
        "flotte:paneOwner",
    ];
    if held.iter().any(|p| main.contains(&p.as_str())) {
        out.push(json!({ "module": "flotte", "moduleTitle": "flotte", "name": "main", "level": "work", "title": "Fleets", "titleKey": "flotte-page-main" }));
    }
    let module_room = w.flotte.clone();
    if w.may(who, &module_room, "create@flotte:AdminRight") {
        out.push(json!({ "module": "flotte", "moduleTitle": "flotte", "name": "fleets", "level": "moduleadmin", "title": "Manage fleets", "titleKey": "flotte-page-fleets" }));
    }
    Value::Array(out)
}

fn control(s: &mut State, req: &Request, p: &[&str]) -> Response {
    let b = &req.body;
    let str_of = |k: &str| b.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    match (req.method.as_str(), p.get(1).copied().unwrap_or("")) {
        ("POST", "accounts") => {
            let login = str_of("login");
            let id = match str_of("kind").as_str() {
                "person" => s.k.person(&login),
                "agent" => s.k.agent_account(&login),
                "drone" => s.k.drone_account(&login),
                _ => return refuse(400, "mock.bad_kind", "kind: person, agent or drone"),
            };
            let token = format!("mock-{login}-{id}");
            s.tokens.insert(token.clone(), id.clone());
            ok(json!({ "id": id, "token": token }))
        }
        // a token for an existing account, as made in a browser session
        ("POST", "browser-token") => {
            let id = str_of("account");
            if !s.tokens.values().any(|a| *a == id) {
                return refuse(404, "mock.unknown_account", "no such account");
            }
            let token = format!("mock-browser-{id}-{}", s.browser.len());
            s.tokens.insert(token.clone(), id);
            s.browser.insert(token.clone());
            ok(json!({ "token": token }))
        }
        ("POST", "assign") => {
            let id =
                s.k.assign(&str_of("profile"), &str_of("holder"), &str_of("room"));
            ok(json!({ "id": id }))
        }
        ("POST", "advance") => {
            let ms = b.get("ms").and_then(Value::as_i64).unwrap_or(0).max(0);
            s.offset += ms;
            s.sync_clock();
            ok(json!({ "now": flotte_logic::time::iso(s.k.now()) }))
        }
        // the schedule named by `op` (default `tick`), as the kernel runs it
        ("POST", "schedule") => match s
            .k
            .run_schedule(b.get("op").and_then(Value::as_str).unwrap_or("tick"))
        {
            Ok(v) => ok(v),
            Err(e) => fail(&e),
        },
        ("POST", "drop-events") => {
            s.k.drop_events();
            ok(json!({}))
        }
        ("POST", "fail-lists") => {
            let times = b.get("times").and_then(Value::as_u64).unwrap_or(1) as u32;
            s.fail_lists = Some((str_of("type"), times));
            ok(json!({ "type": str_of("type"), "times": times }))
        }
        ("POST", "before-op") => {
            let op = str_of("op");
            let times = b.get("times").and_then(Value::as_u64).unwrap_or(1) as u32;
            if times == 0 {
                s.hooks.retain(|h| h.op != op);
            } else {
                let actions = b
                    .get("actions")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                s.hooks.push(Hook {
                    op: op.clone(),
                    times,
                    actions,
                });
            }
            ok(json!({ "op": op, "times": times }))
        }
        ("POST", "fail-ops") => {
            let op = str_of("op");
            let times = b.get("times").and_then(Value::as_u64).unwrap_or(1) as u32;
            let status = b.get("status").and_then(Value::as_u64).unwrap_or(409) as u16;
            s.fail_ops
                .insert(op.clone(), (str_of("error_id"), status, times));
            ok(json!({ "op": op, "times": times }))
        }
        ("POST", "lose-answers") => {
            let op = str_of("op");
            let times = b.get("times").and_then(Value::as_u64).unwrap_or(1) as u32;
            s.lose_answers.insert(op.clone(), times);
            ok(json!({ "op": op, "times": times }))
        }
        ("POST", "delay-ops") => {
            let op = str_of("op");
            let times = b.get("times").and_then(Value::as_u64).unwrap_or(1) as u32;
            let ms = b.get("ms").and_then(Value::as_u64).unwrap_or(0);
            s.delays.insert(op.clone(), (ms, times));
            ok(json!({ "op": op, "ms": ms, "times": times }))
        }
        ("POST", "mute-events") => {
            s.mute_events = b.get("on").and_then(Value::as_bool).unwrap_or(true);
            ok(json!({ "on": s.mute_events }))
        }
        ("POST", "write") => {
            let ops = b.get("ops").cloned().unwrap_or_else(|| json!([]));
            match carrier_write(s, &ops) {
                Ok(v) => ok(v),
                Err(e) => fail(&e),
            }
        }
        ("POST", "hold") => {
            let ttl = b.get("ttl").and_then(Value::as_i64).unwrap_or(30);
            match s.k.hold(&strings(b, "objects"), ttl) {
                Ok(v) => ok(v),
                Err(e) => fail(&e),
            }
        }
        ("POST", "busy") => {
            let mut w = s.k.w.borrow_mut();
            w.busy_rows = strings(b, "objects").into_iter().collect();
            w.no_slot = b.get("noSlot").and_then(Value::as_bool).unwrap_or(false);
            ok(json!({}))
        }
        ("POST", "protect") => {
            let on = b.get("on").and_then(Value::as_bool).unwrap_or(true);
            s.k.w.borrow_mut().protect = on;
            ok(json!({ "on": on }))
        }
        ("GET", "ops") => ok(json!({ "ops": s.ops_log.clone() })),
        ("GET", "locks") => ok(json!({ "locks": s.locks_log.clone() })),
        ("POST", "pause") => {
            let on = b.get("on").and_then(Value::as_bool).unwrap_or(true);
            let mut w = s.k.w.borrow_mut();
            if on {
                w.paused.insert(str_of("account"));
            } else {
                w.paused.remove(&str_of("account"));
            }
            ok(json!({ "on": on }))
        }
        ("POST", "streams-full") => {
            s.streams_full = b.get("on").and_then(Value::as_bool).unwrap_or(true);
            ok(json!({ "on": s.streams_full }))
        }
        // a tenant administrator switches an account off, or deletes it
        ("POST", "switch-off") => {
            s.k.switch_off(&str_of("account"));
            ok(json!({}))
        }
        ("POST", "switch-on") => {
            s.k.switch_on(&str_of("account"));
            ok(json!({}))
        }
        // an agent account another module made, for a sponsor (`origin` `module:<module>`)
        ("POST", "module-agent") => {
            let login = str_of("login");
            let module = match str_of("module") {
                m if m.is_empty() => "otheragents".to_string(),
                m => m,
            };
            let id =
                s.k.module_agent_account(&login, &module, &str_of("sponsor"));
            let token = format!("mock-{login}-{id}");
            s.tokens.insert(token.clone(), id.clone());
            ok(json!({ "id": id, "token": token }))
        }
        // a tenant administrator changes the sponsor of an agent account
        ("POST", "set-sponsor") => {
            s.k.set_sponsor(&str_of("account"), &str_of("sponsor"));
            ok(json!({}))
        }
        // the kernel refuses the next assignment to an account of another module with `reason`
        ("POST", "refuse-grant") => {
            s.k.w.borrow_mut().refuse_grant = Some(str_of("reason"));
            ok(json!({ "reason": str_of("reason") }))
        }
        // the module's carrier does not see the sponsor of agent accounts
        ("POST", "hide-sponsor") => {
            let on = b.get("on").and_then(Value::as_bool).unwrap_or(true);
            s.k.w.borrow_mut().hide_sponsor = on;
            ok(json!({ "on": on }))
        }
        ("POST", "unassign") => {
            s.k.unassign(&str_of("assignment"));
            ok(json!({}))
        }
        ("POST", "delete-account") => match s.k.delete_as_admin(&str_of("account")) {
            Ok(()) => ok(json!({})),
            Err(e) => fail(&e),
        },
        ("POST", "revoke") => {
            let token = str_of("token");
            s.tokens.remove(&token);
            ok(json!({}))
        }
        ("GET", "audit") => ok(json!({ "audit": s.k.w.borrow().audit.clone() })),
        ("GET", "dump") => ok(s.k.dump()),
        ("GET", "rooms") => {
            let w = s.k.w.borrow();
            ok(json!({ "root": w.root, "flotte": w.flotte, "carrier": w.carrier }))
        }
        ("GET", "now") => ok(json!({ "now": flotte_logic::time::iso(s.k.now()), "ms": s.k.now() })),
        _ => refuse(404, "mock.unknown", "unknown control route"),
    }
}

/// Everything but the long poll, under the lock.
fn handle(s: &mut State, req: &Request) -> Response {
    s.sync_clock();
    let p = split(&req.path);
    if p.first() == Some(&"mock") {
        return control(s, req, &p);
    }
    // redeeming takes no token; the kernel asks `X-I3cm-Request: 1` only of requests signed in
    // by the device cookie, so the mock does not refuse a request without it
    if req.method == "POST" && p.as_slice() == ["v1", "invitations", "redeem"] {
        let Some(secret) = req.body.get("secret").and_then(Value::as_str) else {
            return refuse(400, "invitation.bad_request", "{\"secret\"} expected");
        };
        return match s.k.redeem(secret) {
            Ok(v) => ok(v),
            Err(e) => fail(&e),
        };
    }
    let Some(who) = caller(s, req) else {
        return refuse(401, "auth.invalid_token", "no or unknown bearer token");
    };
    match (req.method.as_str(), p.as_slice()) {
        ("POST", ["v1", "modules", "flotte", "ops", op]) => {
            let op: &str = op;
            let key = req.headers.get("idempotency-key").cloned();
            let hooks = fire_hooks(s, op);
            let mut entry = json!({ "op": op, "caller": who, "params": req.body, "key": key });
            if !hooks.is_empty() {
                entry["hooks"] = json!(hooks);
            }
            let r = run_op(s, req, &who, op, key);
            entry["status"] = json!(r.status);
            if r.status != 200 {
                entry["error_id"] = r.body.get("error_id").cloned().unwrap_or(Value::Null);
            }
            s.ops_log.push(entry);
            r
        }
        ("POST", ["v1", "orders"]) => match s.k.order(&who, &req.body) {
            Ok(mut v) => {
                // the list `conflicts` is part of the answer to module code only
                if let Some(o) = v.as_object_mut() {
                    o.remove("conflicts");
                }
                ok(json!({ "created": v }))
            }
            Err(e) => fail(&e),
        },
        (_, ["v1", "transactions", rest @ ..]) => match handle_transaction(s, req, &who, rest) {
            Ok(v) => ok(v),
            Err(e) => fail(&e),
        },
        _ => match handle_work(s, req, &who, &p) {
            Some(r) => r,
            None => handle_rest(s, req, &who, &p),
        },
    }
}

/// The routes below `/v1/transactions`.
fn handle_transaction(
    s: &mut State,
    req: &Request,
    who: &str,
    rest: &[&str],
) -> Result<Value, String> {
    let empty = json!({});
    let b = if req.body.is_null() {
        &empty
    } else {
        &req.body
    };
    match (req.method.as_str(), rest) {
        ("POST", []) => s.k.begin_transaction(who, b),
        ("GET", []) => {
            s.k.transactions(who, &json!({ "state": req.query.get("state") }))
        }
        ("GET", [id]) => s.k.transaction(who, id),
        ("POST", [id, "locks"]) => s.k.transaction_lock(who, id, b),
        ("POST", [id, "end"]) => s.k.end_transaction(who, id, b),
        ("POST", [id, "rollback"]) => s.k.rollback_transaction(who, id),
        _ => Err(
            json!({ "error_id": "http.not_found", "status": 404, "description": "no such route" })
                .to_string(),
        ),
    }
}

/// Locks, failed attempts and the failure list; `None` for any other route.
fn handle_work(s: &mut State, req: &Request, who: &str, p: &[&str]) -> Option<Response> {
    let b = &req.body;
    let ttl = b.get("ttl").and_then(Value::as_i64).unwrap_or(300);
    let (what, r) = match (req.method.as_str(), p) {
        ("POST", ["v1", "locks"]) => {
            let filter = b.get("filter").and_then(Value::as_str).unwrap_or("");
            let limit = b.get("limit").and_then(Value::as_u64).unwrap_or(1) as usize;
            ("lock", s.k.lock_by_filter(who, filter, limit, ttl))
        }
        ("POST", ["v1", "locks", id, "refresh"]) => ("refresh", s.k.refresh_lock(who, id, ttl)),
        ("DELETE", ["v1", "locks", id]) => ("release", s.k.release_lock(who, id)),
        ("POST", ["v1", "objects", id, "fail"]) => match refusal(s, "fail") {
            Some(e) => ("fail", Err(e)),
            None => ("fail", s.k.fail(who, id, b)),
        },
        ("GET", ["v1", "failures"]) => {
            return Some(ok(json!({ "failures": s.k.failures(who), "more": false })));
        }
        ("POST", ["v1", "failures", id, t, how @ ("retry" | "discard")]) => {
            return Some(match s.k.resolve_failure(who, id, t, *how == "discard") {
                Ok(v) => ok(v),
                Err(e) => fail(&e),
            });
        }
        _ => return None,
    };
    let r = match r {
        Ok(v) => ok(v),
        Err(e) => fail(&e),
    };
    if what != "lock" || r.status != 200 || !r.body["lock"].is_null() {
        s.locks_log.push(json!({
            "what": what, "caller": who, "path": req.path, "params": b, "status": r.status,
            "answer": r.body, "key": req.headers.get("idempotency-key"),
        }));
    }
    Some(r)
}

/// The refusal the test control asked for at the next call of `op`, as an error of the kernel.
fn refusal(s: &mut State, op: &str) -> Option<String> {
    let (error_id, status, times) = s.fail_ops.get_mut(op)?;
    if *times == 0 {
        return None;
    }
    *times -= 1;
    Some(
        json!({ "error_id": error_id, "status": status,
            "description": "refused by the mock (test control)" })
        .to_string(),
    )
}

/// A module operation through HTTP: an injected refusal, a replay, or the operation itself.
fn run_op(s: &mut State, req: &Request, who: &str, op: &str, key: Option<String>) -> Response {
    let who = who.to_string();
    if let Some(e) = refusal(s, op) {
        return fail(&e);
    }
    let secret = flotte_logic::op_def(op).is_some_and(|d| d.secret_result);
    if let Some(k) = &key
        && let Some((status, body)) = s.replay.get(&(who.clone(), k.clone()))
    {
        if secret {
            return refuse(
                409,
                "idempotency.secret_result",
                "the answer carried a secret and is not kept",
            );
        }
        return Response {
            status: *status,
            body: body.clone(),
            replay: true,
        };
    }
    let params = if req.body.is_null() {
        json!({})
    } else {
        req.body.clone()
    };
    let browser = token(req).is_some_and(|t| s.browser.contains(t));
    let r = match req.headers.get("i3cm-lock") {
        Some(lock) => s.k.call_locked(&who, op, params, lock),
        None => s.k.call_as(&who, op, params, Via::Request, browser),
    };
    let r = match r {
        Ok(v) => ok(v),
        Err(e) => fail(&e),
    };
    // as the kernel: only a successful answer is kept; a secret one never, only that the key
    // was used
    if let Some(k) = key
        && r.status == 200
    {
        let kept = if secret { Value::Null } else { r.body.clone() };
        s.replay.insert((who, k), (r.status, kept));
    }
    if r.status == 200
        && let Some(n) = s.lose_answers.get_mut(op)
        && *n > 0
    {
        *n -= 1;
        return refuse(502, "gateway.lost", "the answer got lost (test control)");
    }
    r
}

/// The kernel's other routes.
fn handle_rest(s: &mut State, req: &Request, who: &str, p: &[&str]) -> Response {
    let who = who.to_string();
    match (req.method.as_str(), p) {
        ("POST", ["v1", "modules", _, "ops", _]) => {
            refuse(404, "module.unknown", "only the fleet module is mocked")
        }
        ("GET", ["v1", "agents", account, "pane"]) => match s.k.pane_show(&who, account) {
            Ok(v) => ok(v),
            Err(e) => fail(&e),
        },
        // the kernel's order: the body, the token, the length of the input, the pane object,
        // then `write` (the kernel looks at an `Idempotency-Key` only after these; the mock
        // looks at it before the pane object)
        ("POST", ["v1", "agents", account, "pane", "keys"]) => {
            if !req.body.is_object() {
                return refuse(400, "pane.bad_request", "JSON object expected");
            }
            if token(req).is_some_and(|t| s.browser.contains(t)) {
                return refuse(
                    403,
                    "pane.token_required",
                    "typing into a pane takes a token of the caller's own",
                );
            }
            let key = req.headers.get("idempotency-key");
            let key = key.map(|k| (who.clone(), k.clone()));
            if let Some((status, body)) = key.as_ref().and_then(|k| s.replay.get(k)) {
                return Response {
                    status: *status,
                    body: body.clone(),
                    replay: true,
                };
            }
            match s.k.pane_keys(&who, account, &req.body) {
                Ok(v) => {
                    // a refused input keeps no answer: the same key may be sent again
                    if let Some(k) = key {
                        s.replay.insert(k, (200, v.clone()));
                    }
                    ok(v)
                }
                Err(e) => fail(&e),
            }
        }
        ("GET", ["v1", "drones", "me"]) => {
            if !s.k.w.borrow().is(&who, "base:DroneAccount") {
                return refuse(404, "drone.not_a_drone", "not a drone account");
            }
            let login = s.k.w.borrow().attr(&who, "login");
            let name = login
                .as_str()
                .unwrap_or("")
                .trim_start_matches("drone:")
                .to_string();
            ok(
                json!({ "id": who, "name": name, "profiles": [], "state": "active", "deactivated": false }),
            )
        }
        // as the kernel: the readable parts, without references
        ("GET", ["v1", "objects", id]) => match s.k.get(&who, id) {
            Ok(mut v) => {
                if let Some(m) = v.as_object_mut() {
                    m.remove("references");
                }
                ok(v)
            }
            Err(e) => fail(&e),
        },
        ("POST", ["v1", "objects", "batch"]) => {
            let ids: Vec<String> = req
                .body
                .get("ids")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            let with_refs = req
                .body
                .get("references")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if ids.len() > if with_refs { 50 } else { 200 } {
                return refuse(400, "objects.too_many", "too many ids");
            }
            let (mut objects, mut missing) = (Vec::new(), Vec::new());
            for id in ids {
                match s.k.get(&who, &id) {
                    Ok(mut v) => {
                        if !with_refs && let Some(m) = v.as_object_mut() {
                            m.remove("references");
                        }
                        objects.push(v);
                    }
                    Err(_) => missing.push(id),
                }
            }
            ok(json!({ "objects": objects, "missing": missing }))
        }
        ("PATCH", ["v1", "objects", id]) => {
            let Some((t, attrs)) = req
                .body
                .get("types")
                .and_then(Value::as_object)
                .and_then(|m| m.iter().next())
            else {
                return refuse(
                    400,
                    "object.bad_request",
                    "{\"types\": {type: attributes}} expected",
                );
            };
            match s.k.patch(&who, id, t, attrs.clone()) {
                Ok(v) => ok(v),
                Err(e) => fail(&e),
            }
        }
        // as the kernel: a bare array of summaries, ordered by id, paged with after and limit
        ("GET", ["v1", "types", t, "objects"])
            if s.fail_lists
                .as_ref()
                .is_some_and(|(ty, n)| ty.as_str() == *t && *n > 0) =>
        {
            if let Some((_, n)) = s.fail_lists.as_mut() {
                *n -= 1;
            }
            refuse(
                503,
                "server.unavailable",
                "the object list is not available (mock)",
            )
        }
        ("GET", ["v1", "types", t, "objects"]) => {
            let where_ = req.query.get("where").cloned().unwrap_or_default();
            let after = req.query.get("after").cloned().unwrap_or_default();
            let limit = req
                .query
                .get("limit")
                .and_then(|l| l.parse::<usize>().ok())
                .unwrap_or(100)
                .clamp(1, 500);
            match s.k.list(&who, t, &where_) {
                Ok(v) => {
                    let mut items: Vec<Value> = v
                        .iter()
                        .map(|o| {
                            let id = o
                                .get("id")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .to_string();
                            let name = o
                                .pointer("/parts/0/attributes/name")
                                .and_then(Value::as_str)
                                .unwrap_or(&id)
                                .to_string();
                            json!({ "id": id, "displayName": name, "types": [t] })
                        })
                        .filter(|o| {
                            after.is_empty() || o["id"].as_str().unwrap_or("") > after.as_str()
                        })
                        .collect();
                    items.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
                    items.truncate(limit);
                    ok(json!(items))
                }
                Err(e) => fail(&e),
            }
        }
        ("GET", ["v1", "ui", "pages"]) => ok(pages(s, &who)),
        _ => refuse(404, "route.unknown", "no such route in the mock"),
    }
}

/// `GET /v1/filters/{name}/events`: long poll without holding the lock.
fn events(shared: &Shared, req: &Request, name: &str) -> Response {
    let after = match req.query.get("after") {
        None => None,
        Some(a) => match a.parse::<u64>() {
            Ok(n) => Some(n),
            Err(_) => return refuse(400, "events.bad_cursor", "after: a number expected"),
        },
    };
    let wait = req
        .query
        .get("wait")
        .and_then(|w| w.parse::<u64>().ok())
        .unwrap_or(0);
    let until = Instant::now() + Duration::from_secs(wait);
    // as the kernel: without `after` the poll starts at the head and waits for what comes next
    let mut cursor = after;
    loop {
        let r = {
            let mut s = shared.lock().unwrap_or_else(|p| p.into_inner());
            s.sync_clock();
            let Some(who) = caller(&s, req) else {
                return refuse(401, "auth.invalid_token", "no or unknown bearer token");
            };
            if wait > MAX_WAIT_S {
                return Response {
                    status: 400,
                    body: json!({
                        "error_id": "events.wait_too_long",
                        "description": "the wait of a long poll is too long",
                        "status": 400,
                        "params": { "limit": format!("{MAX_WAIT_S} s") },
                    }),
                    replay: false,
                };
            }
            if s.k.w.borrow().assignments(&who).is_empty() {
                return refuse(404, "filter.unknown", "no such filter");
            }
            if s.streams_full {
                return refuse(
                    409,
                    "events.too_many",
                    "too many open event streams in this tenant",
                );
            }
            if cursor.is_none() {
                match s.k.events(&who, name, None) {
                    Ok((_, head)) => cursor = Some(head),
                    Err(e) => return fail(&e),
                }
            }
            (s.k.events(&who, name, cursor), s.mute_events)
        };
        match r {
            (Err(e), _) => return fail(&e),
            // muted: no events, and the cursor stays where it was
            (Ok(_), true) => {
                if Instant::now() >= until {
                    return ok(json!({ "events": [], "next": cursor }));
                }
            }
            (Ok((list, next)), false) => {
                if !list.is_empty() || Instant::now() >= until {
                    return ok(json!({ "events": list, "next": next }));
                }
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn serve(shared: Shared, mut stream: TcpStream) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let Some(req) = read_request(&mut stream) else {
        write_response(
            &mut stream,
            &refuse(400, "request.bad", "malformed request"),
        );
        return;
    };
    let p = split(&req.path);
    if let ("POST", ["v1", "modules", "flotte", "ops", op]) = (req.method.as_str(), p.as_slice()) {
        // a wait asked for by the test control, outside the lock
        let ms = {
            let mut s = shared.lock().unwrap_or_else(|e| e.into_inner());
            match s.delays.get_mut(*op) {
                Some((ms, n)) if *n > 0 => {
                    *n -= 1;
                    *ms
                }
                _ => 0,
            }
        };
        if ms > 0 {
            std::thread::sleep(Duration::from_millis(ms));
        }
    }
    let r = match (req.method.as_str(), p.as_slice()) {
        ("GET", ["v1", "filters", name, "events"]) => events(&shared, &req, name),
        _ => handle(&mut shared.lock().unwrap_or_else(|e| e.into_inner()), &req),
    };
    write_response(&mut stream, &r);
}

fn main() {
    let mut listen = "127.0.0.1:8640".to_string();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--listen" => listen = args.next().unwrap_or_else(|| usage()),
            _ => usage(),
        }
    }
    let k = Kernel::new();
    let start_clock = k.now();
    let shared: Shared = Arc::new(Mutex::new(State {
        k,
        tokens: BTreeMap::new(),
        browser: BTreeSet::new(),
        replay: BTreeMap::new(),
        start_clock,
        started: Instant::now(),
        offset: 0,
        last_tick: start_clock,
        streams_full: false,
        fail_lists: None,
        hooks: Vec::new(),
        fail_ops: BTreeMap::new(),
        lose_answers: BTreeMap::new(),
        delays: BTreeMap::new(),
        mute_events: false,
        ops_log: Vec::new(),
        locks_log: Vec::new(),
    }));
    let listener = TcpListener::bind(&listen).unwrap_or_else(|e| {
        eprintln!("cannot listen on {listen}: {e}");
        std::process::exit(1)
    });
    eprintln!("flotte mock kernel listening on {listen}");
    for stream in listener.incoming().flatten() {
        let shared = shared.clone();
        std::thread::spawn(move || serve(shared, stream));
    }
}

fn usage() -> ! {
    eprintln!("usage: flotte-mock-kernel [--listen ADDR:PORT]");
    std::process::exit(2)
}
