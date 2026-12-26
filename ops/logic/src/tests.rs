// SPDX-License-Identifier: Apache-2.0
//! Acceptance cases of the module against the simulated tenant ([`crate::sim`]). The kernel's own
//! parts (rights at rooms, `directOnly`, `humanOnly`, the pane routes, the audit) are the
//! simulation's; whether the real kernel behaves the same is checked against it.

use serde_json::{Value, json};

use crate::job::Part;
use crate::sim::{Handle, Kernel, Via};
use crate::{Host, OPERATIONS, error_id, job, screen};

mod clone;
mod foreign_types;
mod overview;
mod probe;
mod references;
mod task_marks;
mod unbind;

fn eid(r: Result<Value, String>) -> String {
    match r {
        Ok(v) => panic!("expected an error, got {v}"),
        Err(e) => error_id(&e),
    }
}

fn ok(r: Result<Value, String>) -> Value {
    r.unwrap_or_else(|e| panic!("unexpected error {e}"))
}

/// The agent account links `account` of the session to itself, with its own token.
fn claim_as(k: &Kernel, drone: &str, j: &J) -> Result<Value, String> {
    k.call(
        drone,
        "claimJob",
        json!({ "job": j.0, "seq": j.1 }),
        Via::Request,
    )
}

fn report_as(k: &Kernel, drone: &str, j: &J, p: Value) -> Result<Value, String> {
    let mut p = p;
    p["job"] = json!(j.0);
    p["seq"] = json!(j.1);
    k.call(drone, "reportJob", p, Via::Request)
}

fn register(k: &Kernel, account: &str, session: &str) -> Result<Value, String> {
    k.order(
        account,
        &json!([{ "op": "link", "reference": "flotte:Session.account", "from": session, "to": account }]),
    )
}

/// The drone's lock on one waiting removal: (lock, session), or nothing.
fn lock_wipe(k: &Kernel, drone: &str) -> Option<(String, String)> {
    let r = ok(k.lock_by_filter(drone, "@flotte:wipes", 1, 300));
    Some((
        r["lock"].as_str()?.to_string(),
        r["objects"][0].as_str()?.to_string(),
    ))
}

fn report_wipe(k: &Kernel, drone: &str, lock: &str, session: &str) -> Result<Value, String> {
    k.call_locked(drone, "reportWipe", json!({ "session": session }), lock)
}

/// The drone removes every home that waits, and reports it.
fn wipe_all(k: &Kernel, drone: &str) -> usize {
    let mut n = 0;
    while let Some((lock, session)) = lock_wipe(k, drone) {
        ok(report_wipe(k, drone, &lock, &session));
        n += 1;
    }
    n
}

/// A job as the answers name it: the session and the job's number.
type J = (String, i64);

fn jid(v: &Value) -> J {
    (
        s(v, "job"),
        v["seq"].as_i64().unwrap_or_else(|| panic!("no seq in {v}")),
    )
}

fn s(v: &Value, k: &str) -> String {
    v[k].as_str()
        .unwrap_or_else(|| panic!("no {k} in {v}"))
        .to_string()
}

const REF1: &str = "4711:$0:1767268800:%0";
const REF2: &str = "4712:$0:1767268900:%0";

/// A tenant with one fleet `alpha` (drone bound and registered), one agent `builder` linked to an
/// agent account that registered its pane, a fleet administrator and an operator.
struct T {
    k: Kernel,
    admin: String,
    op: String,
    drone: String,
    fleet: String,
    fleet_room: String,
    agent: String,
    session: String,
    account: String,
}

impl T {
    fn new() -> T {
        let k = Kernel::new();
        let admin = k.person("admin");
        k.assign("flotte:fleetAdmin", &admin, "flotte");
        k.assign("test:accountReader", &admin, "root");
        let drone = k.drone_account("drone-alpha");
        let r = ok(k.call(
            &admin,
            "createFleet",
            json!({ "name": "alpha" }),
            Via::Request,
        ));
        let (fleet, fleet_room) = (s(&r, "fleet"), s(&r, "room"));
        ok(k.call(
            &admin,
            "bindDrone",
            json!({ "fleet": fleet, "drone": drone }),
            Via::Request,
        ));
        ok(k.call(
            &drone,
            "registerDrone",
            json!({ "fleet": fleet, "profiles": ["shell", "demo-agent"], "droneVersion": crate::VERSION }),
            Via::Request,
        ));
        let r = ok(k.call(
            &admin,
            "addAgent",
            json!({ "fleet": fleet, "name": "builder", "profile": "demo-agent" }),
            Via::Request,
        ));
        let (agent, session) = (s(&r, "agent"), s(&r, "session"));
        let account = k.agent_account("builder-account");
        ok(k.call(
            &admin,
            "linkAccount",
            json!({ "agent": agent, "account": account }),
            Via::Request,
        ));
        ok(register(&k, &account, &session));
        let op = k.person("operator");
        k.assign("flotte:operator", &op, &fleet_room);
        T {
            k,
            admin,
            op,
            drone,
            fleet,
            fleet_room,
            agent,
            session,
            account,
        }
    }

    fn agent_room(&self) -> String {
        self.k.w.borrow().objs[&self.session].rooms[0].clone()
    }

    fn state(&self) -> String {
        self.k
            .w
            .borrow()
            .attr(&self.session, "state")
            .as_str()
            .unwrap_or_default()
            .to_string()
    }

    /// Sessions with an open job (`screen`: an open snapshot job), as the drone lists them.
    fn open_jobs_of(&self, part: crate::job::Part) -> Vec<Value> {
        let w = match part {
            crate::job::Part::Run => "jobState = 'open'",
            crate::job::Part::Screen => "screenState = 'open'",
        };
        self.k.list(&self.drone, "flotte:Session", w).unwrap()
    }

    fn open_jobs(&self) -> Vec<Value> {
        self.open_jobs_of(crate::job::Part::Run)
    }

    /// An attribute of a session's job part by its bare name (`state` is `jobState`); for a
    /// snapshot job prefix it: `screenState`.
    fn job_attr(&self, session: &str, a: &str) -> Value {
        let w = self.k.w.borrow();
        let o = &w.objs[session];
        let (t, name) = if a.starts_with("screen") {
            ("flotte:ScreenJob", a.to_string())
        } else {
            ("flotte:Job", crate::job::Part::Run.key(a))
        };
        o.of(t)
            .and_then(|m| m.get(&name).cloned())
            .unwrap_or(Value::Null)
    }

    /// The job of the session's job part now.
    fn current(&self, session: &str) -> J {
        (
            session.to_string(),
            self.job_attr(session, "seq").as_i64().unwrap_or(0),
        )
    }

    fn claim(&self, j: &J) -> Result<Value, String> {
        claim_as(&self.k, &self.drone, j)
    }

    fn report(&self, j: &J, p: Value) -> Result<Value, String> {
        report_as(&self.k, &self.drone, j, p)
    }

    /// The drone works off every open job of the kind given, as the pane host would answer.
    fn drone_does(&self, kind: &str, pane_ref: &str, screen: Option<&str>) -> Vec<String> {
        let mut done = Vec::new();
        let part = if kind == "screen" {
            crate::job::Part::Screen
        } else {
            crate::job::Part::Run
        };
        for j in self.open_jobs_of(part) {
            let id = s(&j, "id");
            let seq = crate::job::value(&j, part, "seq")
                .and_then(Value::as_i64)
                .unwrap();
            if kind != "screen" && crate::attr_str(&j, "flotte:Job", "jobKind") != kind {
                continue;
            }
            if kind != "screen" {
                ok(self.claim(&(id.clone(), seq)));
            }
            let state = match kind {
                "start" | "keys" | "screen" => json!("running"),
                _ => Value::Null,
            };
            let mut report = json!({ "job": id, "seq": seq, "part": part.name(), "outcome": "done", "state": state, "paneRef": if kind == "stop" { "" } else { pane_ref } });
            if let Some(sc) = screen {
                report["screen"] = json!(sc);
            }
            ok(self.k.call(&self.drone, "reportJob", report, Via::Request));
            done.push(id);
        }
        done
    }

    /// `who` starts the session; the drone starts it.
    fn start(&self, who: &str, pane_ref: &str) {
        ok(self.k.call(
            who,
            "startSession",
            json!({ "agent": self.agent }),
            Via::Request,
        ));
        assert_eq!(self.drone_does("start", pane_ref, None).len(), 1);
        assert_eq!(self.state(), "running");
    }

    fn stop(&self, who: &str) {
        ok(self.k.call(
            who,
            "stopSession",
            json!({ "agent": self.agent }),
            Via::Request,
        ));
        assert_eq!(self.drone_does("stop", "", None).len(), 1);
        assert_eq!(self.state(), "stopped");
    }

    fn keys(&self, who: &str, text: &str) -> Result<Value, String> {
        self.k
            .pane_keys(who, &self.account, &json!({ "keys": text, "enter": true }))
    }

    fn remove(&self) -> Value {
        ok(self.k.call(
            &self.admin,
            "removeAgent",
            json!({ "agent": self.agent }),
            Via::Request,
        ))
    }

    /// The attributes of a part of the session, or `null`.
    fn part(&self, t: &str) -> Value {
        self.k
            .w
            .borrow()
            .objs
            .get(&self.session)
            .and_then(|o| o.of(t).cloned())
            .map_or(Value::Null, Value::Object)
    }

    /// One attempt of the drone that fails: it locks the session, reports and lets go.
    fn wipe_fails(&self, is_final: bool) -> Value {
        let (lock, session) = lock_wipe(&self.k, &self.drone).expect("a removal is due");
        let r = ok(self.k.fail(
            &self.drone,
            &session,
            &json!({ "type": "flotte:WipeJob", "message": "pane host unreachable", "final": is_final }),
        ));
        ok(self.k.release_lock(&self.drone, &lock));
        r
    }

    fn version(&self, id: &str) -> u64 {
        self.k.w.borrow().objs[id].version
    }
}

// ---------------------------------------------------------------------------------------------
// Declarations

/// The rights of the profiles the simulated kernel uses are exactly those `i3cm/module.ts`
/// declares (the module's own account `system` included), read from the file, not copied.
#[test]
fn simulated_profiles_match_module_ts() {
    use std::collections::BTreeSet;
    let ts = include_str!("../../../i3cm/module.ts");
    let start = ts
        .find("export const profiles")
        .expect("profiles in module.ts");
    let end = start + ts[start..].find("\n];").unwrap();
    let list = |line: &str, key: &str| -> Vec<String> {
        let i = line.find(&format!("{key}: [")).unwrap() + key.len() + 3;
        line[i..]
            .split(']')
            .next()
            .unwrap()
            .split(',')
            .map(|x| x.trim().trim_matches('"').to_string())
            .filter(|x| !x.is_empty())
            .collect()
    };
    let mut declared: Vec<(String, BTreeSet<(String, String)>)> = Vec::new();
    for line in ts[start..end].lines() {
        if let Some(i) = line.find("{ name: \"") {
            let name = line[i + 9..].split('"').next().unwrap();
            declared.push((format!("flotte:{name}"), BTreeSet::new()));
        }
        if line.contains("sign: \"+\"") {
            let (_, rights) = declared.last_mut().unwrap();
            for art in list(line, "art") {
                for t in list(line, "types") {
                    rights.insert((art.clone(), t));
                }
            }
        }
    }
    let mut checked = 0;
    for (name, rights) in &declared {
        let sim: BTreeSet<(String, String)> = crate::sim::profile_rights(name)
            .into_iter()
            .flat_map(|(arts, types)| {
                arts.iter()
                    .flat_map(move |a| types.iter().map(move |t| (a.to_string(), t.to_string())))
            })
            .collect();
        assert_eq!(&sim, rights, "{name}");
        checked += 1;
    }
    assert_eq!(checked, 11);
}

/// Every error of the module that a page can meet has a text of the page's own in both languages:
/// the server's texts are English only.
#[test]
fn the_pages_explain_the_errors_they_meet() {
    // only drones, the kernel, the command line or a direct write meet these
    const ELSEWHERE: &[&str] = &[
        "account_exists",
        "bad_report",
        "bad_text",
        "internal",
        "job_closed",
        "managed",
        "not_bound",
        "not_sponsor",
        "report_budget",
        "type_refused",
        "unknown_operation",
        "wipe_required",
    ];
    let page = include_str!("../../../i3cm/ui/flotte.ts");
    let texts = [
        include_str!("../../../i3cm/i18n/en.ftl"),
        include_str!("../../../i3cm/i18n/de.ftl"),
    ];
    let mut met = 0;
    let code = concat!(
        include_str!("ops.rs"),
        include_str!("lib.rs"),
        include_str!("foreign.rs")
    );
    for id in code.split("\"flotte.").skip(1) {
        let id = id.split('"').next().unwrap();
        if ELSEWHERE.contains(&id)
            || !id
                .chars()
                .all(|c| c.is_ascii_lowercase() || "_0123456789".contains(c))
        {
            continue;
        }
        met += 1;
        assert!(
            page.contains(&format!("\"flotte.{id}\"")),
            "flotte.{id} in the page"
        );
        let key = if id == "account_not_deleted" {
            "flotte-ui-delete-account-failed".to_string()
        } else {
            format!("flotte-ui-error-flotte-{id}")
        };
        for t in texts {
            assert!(
                t.lines().any(|l| l.starts_with(&format!("{key} = "))),
                "{key}"
            );
        }
    }
    assert!(met > 20, "{met}");
}

/// The operations as `i3cm/module.ts` declares them match the table the code dispatches on, and
/// the expected typecat warnings are exactly the operations that impersonate a carrier with
/// `grant` and lack `humanOnly` (the part that can be checked without the kernel).
#[test]
fn declarations_match_the_code() {
    let ts = include_str!("../../../i3cm/module.ts");
    let start = ts
        .find("export const operations")
        .expect("operations in module.ts");
    let end = start + ts[start..].find("];").unwrap();
    let block = &ts[start..end];
    let mut declared = Vec::new();
    for line in block.lines() {
        let Some(i) = line.find("name: \"") else {
            continue;
        };
        let name = line[i + 7..].split('"').next().unwrap();
        let flag = |f: &str| line.contains(&format!("{f}: true"));
        declared.push((
            name.to_string(),
            line.contains("impersonates: [\"system\"]"),
            flag("directOnly"),
            flag("humanOnly"),
            flag("dataSource"),
            flag("hookOnly"),
            flag("secretResult"),
        ));
    }
    let table: Vec<_> = OPERATIONS
        .iter()
        .map(|o| {
            (
                o.name.to_string(),
                o.impersonates,
                o.direct_only,
                o.human_only,
                o.data_source,
                o.hook_only,
                o.secret_result,
            )
        })
        .collect();
    assert_eq!(declared, table);
    let pane = ts.find("export const pane").expect("pane declaration");
    assert!(ts[pane..].starts_with(
        "export const pane = { type: \"flotte:Session\", show: \"showPane\", keys: \"sendKeys\" }"
    ));
    assert_eq!(crate::PANE_OPS, &["showPane", "sendKeys"]);
    for o in crate::PANE_OPS {
        assert!(crate::op_def(o).unwrap().direct_only, "{o} is directOnly");
    }
    let expected: Vec<String> = include_str!("../../../tests/typecat/expected-warnings.txt")
        .lines()
        .filter(|l| l.starts_with("operation.grants_without_human"))
        .map(String::from)
        .collect();
    // typecat does not warn about an operation marked `hookOnly` (kernel 0.12.7): no account
    // starts it, and it cannot be `humanOnly`
    let derived: Vec<String> = OPERATIONS
        .iter()
        .filter(|o| o.impersonates && !o.human_only && !o.hook_only)
        .map(|o| format!("operation.grants_without_human {}", o.name))
        .collect();
    assert_eq!(expected, derived);
    assert_eq!(derived.len(), 10);
}

/// Only the module's own account deletes, and of the kernel's types only agent accounts, only in
/// the room `flotte` (and so below it, in every fleet's `_accounts`). The one other profile of the
/// module with `delete` resolves failures: it names nothing but the generated failure type.
#[test]
fn only_the_carrier_deletes_agent_accounts() {
    let ts = include_str!("../../../i3cm/module.ts");
    let start = ts
        .find("export const profiles")
        .expect("profiles in module.ts");
    let end = start + ts[start..].find("\n];").unwrap();
    let mut profile = String::new();
    let mut base_deletes = Vec::new();
    for line in ts[start..end].lines() {
        if let Some(i) = line.find("{ name: \"") {
            profile = line[i + 9..].split('"').next().unwrap().to_string();
        }
        if !line.contains("sign: \"+\"") || !line.contains("\"delete\"") {
            continue;
        }
        if profile == "failureAdmin" {
            assert_eq!(
                line.trim(),
                "{ sign: \"+\", art: [\"read\", \"delete\"], types: [\"flotte:WipeJobFailure\"], room: \"root\" },"
            );
            continue;
        }
        assert_eq!(profile, "system", "only the carrier deletes: {line}");
        if line.contains("base:AgentAccount") {
            base_deletes.push(line.trim().to_string());
        }
    }
    assert_eq!(
        base_deletes,
        vec![
            "{ sign: \"+\", art: [\"delete\"], types: [\"base:AgentAccount\"], room: \"flotte\" },"
                .to_string()
        ]
    );
}

// ---------------------------------------------------------------------------------------------
// Acceptance cases, as far as they hold against the simulated kernel

#[test]
fn direct_writes_are_refused() {
    let t = T::new();
    t.start(&t.op, REF1);
    // the starter holds write on the session, and still cannot write it directly
    assert_eq!(
        eid(t.k.patch(
            &t.op,
            &t.session,
            "flotte:Session",
            json!({ "state": "stopped" })
        )),
        "flotte.managed"
    );
    assert_eq!(
        eid(t.k.patch(
            &t.admin,
            &t.fleet,
            "flotte:Fleet",
            json!({ "maxAgents": 64 })
        )),
        "rights.denied"
    );
}

#[test]
fn create_fleet() {
    let t = T::new();
    assert_eq!(
        eid(t.k.call(
            &t.admin,
            "createFleet",
            json!({ "name": "alpha" }),
            Via::Request
        )),
        "flotte.name_taken"
    );
    assert_eq!(
        eid(t.k.call(
            &t.op,
            "createFleet",
            json!({ "name": "beta" }),
            Via::Request
        )),
        "rights.denied"
    );
    assert_eq!(
        eid(t.k.call(
            &t.admin,
            "createFleet",
            json!({ "name": "Bad Name" }),
            Via::Request
        )),
        "flotte.bad_name"
    );
    let r = ok(t.k.call(
        &t.admin,
        "createFleet",
        json!({ "name": "beta", "maxAgents": 3 }),
        Via::Request,
    ));
    // the creator may operate the new fleet
    assert!(
        t.k.w
            .borrow()
            .holds_at(&t.admin, "flotte:operator", &s(&r, "room"))
    );
    assert_eq!(
        t.k.w.borrow().attr(&s(&r, "fleet"), "state"),
        json!("requested")
    );
}

#[test]
fn bind_drone_refusals_look_alike() {
    let t = T::new();
    let r = ok(t.k.call(
        &t.admin,
        "createFleet",
        json!({ "name": "beta" }),
        Via::Request,
    ));
    let beta = s(&r, "fleet");
    let person = t.k.person("someone");
    let unreadable = {
        // a drone account the administrator cannot read
        let mut w = t.k.w.borrow_mut();
        let room = w.add("base:Room", json!({ "name": "hidden" }), &[]);
        w.add("base:DroneAccount", json!({ "login": "hidden" }), &[&room])
    };
    let answers: Vec<String> = [&t.drone, &person, &unreadable, &t.account]
        .iter()
        .map(|d| {
            t.k.call(
                &t.admin,
                "bindDrone",
                json!({ "fleet": beta, "drone": d }),
                Via::Request,
            )
            .unwrap_err()
        })
        .collect();
    for a in &answers {
        assert_eq!(error_id(a), "flotte.bad_drone");
    }
    let strip = |a: &str| {
        let mut v: Value = serde_json::from_str(a).unwrap();
        v["params"] = Value::Null;
        v
    };
    assert!(
        answers.iter().all(|a| strip(a) == strip(&answers[0])),
        "no difference in the answer"
    );
}

#[test]
fn slots() {
    let t = T::new();
    let r = ok(t.k.call(
        &t.admin,
        "createFleet",
        json!({ "name": "small", "maxAgents": 2 }),
        Via::Request,
    ));
    let f = s(&r, "fleet");
    let d = t.k.drone_account("drone-small");
    ok(t.k.call(
        &t.admin,
        "bindDrone",
        json!({ "fleet": f, "drone": d }),
        Via::Request,
    ));
    ok(t.k.call(
        &d,
        "registerDrone",
        json!({ "fleet": f, "profiles": ["shell"], "droneVersion": crate::VERSION }),
        Via::Request,
    ));
    let a0 = ok(t.k.call(
        &t.admin,
        "addAgent",
        json!({ "fleet": f, "name": "a0", "profile": "shell" }),
        Via::Request,
    ));
    ok(t.k.call(
        &t.admin,
        "addAgent",
        json!({ "fleet": f, "name": "a1", "profile": "shell" }),
        Via::Request,
    ));
    assert_eq!(
        eid(t.k.call(
            &t.admin,
            "addAgent",
            json!({ "fleet": f, "name": "a2", "profile": "shell" }),
            Via::Request
        )),
        "flotte.no_slot"
    );
    assert_eq!(
        eid(t.k.call(
            &t.admin,
            "addAgent",
            json!({ "fleet": f, "name": "a1", "profile": "shell" }),
            Via::Request
        )),
        "flotte.name_taken"
    );
    assert_eq!(
        eid(t.k.call(
            &t.admin,
            "addAgent",
            json!({ "fleet": f, "name": "x", "profile": "clock" }),
            Via::Request
        )),
        "flotte.unknown_profile"
    );
    // removing a0: the slot is free once the drone has removed the home and said so
    ok(t.k.call(
        &t.admin,
        "removeAgent",
        json!({ "agent": s(&a0, "agent") }),
        Via::Request,
    ));
    ok(t.k.schedule());
    assert_eq!(
        eid(t.k.call(
            &t.admin,
            "addAgent",
            json!({ "fleet": f, "name": "a2", "profile": "shell" }),
            Via::Request
        )),
        "flotte.no_slot"
    );
    assert_eq!(wipe_all(&t.k, &d), 1);
    let r = ok(t.k.call(
        &t.admin,
        "addAgent",
        json!({ "fleet": f, "name": "a2", "profile": "shell" }),
        Via::Request,
    ));
    assert_eq!(r["slot"], json!(0));
}

#[test]
fn who_reads_what() {
    let t = T::new();
    t.start(&t.op, REF1);
    let r = ok(t.k.call(
        &t.admin,
        "createFleet",
        json!({ "name": "beta" }),
        Via::Request,
    ));
    let beta = s(&r, "fleet");
    let viewer = t.k.person("viewer");
    t.k.assign("flotte:viewer", &viewer, &t.fleet_room);
    let screen = t.k.w.borrow().targets(&t.session, "screen")[0].clone();
    let parts = |who: &str| -> Vec<String> {
        ok(t.k.get(who, &t.session))["parts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| s(p, "type"))
            .collect()
    };
    for who in [&viewer, &t.op, &t.admin] {
        for id in [&t.fleet, &t.agent, &t.session] {
            assert!(t.k.get(who, id).is_ok(), "{who} reads {id}");
        }
        if *who != t.op {
            assert!(
                t.k.get(who, &screen).is_err(),
                "no snapshot without a pane profile"
            );
            assert!(
                !parts(who).contains(&"flotte:Job".to_string()),
                "no jobs without a pane profile"
            );
        }
    }
    // the operator started the session and holds the owner's profile: it reads both
    assert!(t.k.get(&t.op, &screen).is_ok());
    assert!(parts(&t.op).contains(&"flotte:Job".to_string()));
    assert!(t.k.get(&viewer, &beta).is_err(), "nothing of another fleet");
    let ov = ok(t.k.call(&viewer, "overview", json!({}), Via::Request));
    assert_eq!(ov["fleets"].as_array().unwrap().len(), 1);
    assert_eq!(ov["fleets"][0]["agents"][0]["canScreen"], json!(false));
}

/// What `overview` offers is what the operations allow, for every profile, before the first start,
/// in a run and after a stop: a field is `true` exactly when its operation does not fail for the
/// caller's rights.
#[test]
fn the_overview_offers_what_the_operations_allow() {
    // the profiles of the caller, each with the room it is assigned at
    let cases: &[&[(&str, &str)]] = &[
        &[],
        &[("flotte:viewer", "fleet")],
        &[("flotte:operator", "fleet")],
        &[("flotte:operator", "flotte")],
        &[("flotte:fleetOperator", "fleet")],
        &[("flotte:fleetAdmin", "flotte")],
        &[("flotte:paneViewer", "agent")],
        &[("flotte:paneWriter", "agent")],
        &[("flotte:paneOwner", "agent")],
        &[("flotte:viewer", "fleet"), ("flotte:paneViewer", "agent")],
        &[("flotte:viewer", "fleet"), ("flotte:paneWriter", "agent")],
        &[("flotte:viewer", "fleet"), ("flotte:paneOwner", "agent")],
        &[("flotte:operator", "fleet"), ("flotte:paneOwner", "agent")],
    ];
    let mut offered = std::collections::BTreeSet::new();
    for phase in ["new", "running", "stopped"] {
        for case in cases.iter().map(Some).chain([None]) {
            for kind in ["person", "agent", "agent of another module"] {
                // a world of its own for each question, as the operations change it
                let world = || {
                    let t = T::new();
                    if phase != "new" {
                        t.start(&t.op, REF1);
                    }
                    if phase == "stopped" {
                        t.stop(&t.op);
                    }
                    let who = match case {
                        // the agent's own account, with `flotte:agent` from the module
                        None => t.account.clone(),
                        Some(_) if kind == "agent" => t.k.agent_account("caller"),
                        Some(_) if kind != "person" => {
                            t.k.module_agent_account("caller", "other", &t.admin)
                        }
                        Some(_) => t.k.person("caller"),
                    };
                    for (profile, at) in case.into_iter().copied().flatten() {
                        let room = match *at {
                            "fleet" => t.fleet_room.clone(),
                            "agent" => t.agent_room(),
                            r => r.to_string(),
                        };
                        t.k.assign(profile, &who, &room);
                    }
                    (t, who)
                };
                let (t, who) = world();
                let ov = ok(t.k.call(&who, "overview", json!({}), Via::Request));
                let mut entries = ov["fleets"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .flat_map(|f| f["agents"].as_array().unwrap())
                    .chain(ov["shared"].as_array().unwrap());
                let entry = entries
                    .find(|e| e["session"]["id"] == json!(t.session))
                    .cloned()
                    .unwrap_or(Value::Null);
                let allowed = |r: &Result<Value, String>| match r {
                    Ok(v) => v["reason"] != "no_screen_right",
                    Err(e) => ![
                        "rights.denied",
                        "operation.human_only",
                        "flotte.own_pane",
                        "flotte.bad_starter",
                        // the route: the caller reads no session of the account
                        "pane.no_provider",
                    ]
                    .contains(&error_id(e).as_str()),
                };
                let call = |op: &str, p: Value| {
                    let (t, who) = world();
                    let mut p = p;
                    if op != "createFleet" {
                        p["agent"] = json!(t.agent);
                    }
                    if op == "sharePane" {
                        p["to"] = json!(t.k.person("other"));
                    }
                    t.k.call(&who, op, p, Via::Request)
                };
                let pane = |keys: bool| {
                    let (t, who) = world();
                    if keys {
                        t.keys(&who, "x")
                    } else {
                        t.k.pane_show(&who, &t.account)
                    }
                };
                for (field, seen, r) in [
                    (
                        "canStart",
                        &entry["canStart"],
                        call("startSession", json!({})),
                    ),
                    ("canStop", &entry["canStop"], call("stopSession", json!({}))),
                    (
                        "canShare",
                        &entry["canShare"],
                        call("sharePane", json!({ "mode": "read" })),
                    ),
                    ("canWrite", &entry["canWrite"], pane(true)),
                    ("canScreen", &entry["canScreen"], pane(false)),
                    (
                        "canAdmin",
                        &ov["canAdmin"],
                        call("createFleet", json!({ "name": "beta" })),
                    ),
                ] {
                    assert_eq!(
                        *seen == json!(true),
                        allowed(&r),
                        "{field} is {seen}, {phase}, {case:?}, {kind}: {r:?}"
                    );
                    if allowed(&r) {
                        offered.insert(field);
                    }
                }
            }
        }
    }
    assert_eq!(offered.len(), 6, "every field was true once: {offered:?}");
}

/// Whoever cannot read their own account is offered nothing that depends on what it is.
#[test]
fn an_account_that_does_not_read_itself_counts_as_no_person() {
    let t = T::new();
    let who = t.k.person("caller");
    t.k.assign("flotte:operator", &who, &t.fleet_room);
    t.k.assign("flotte:paneOwner", &who, &t.agent_room());
    t.k.assign("flotte:fleetAdmin", &who, "flotte");
    for reads in [true, false] {
        if !reads {
            t.k.w.borrow_mut().unseen.insert(who.clone());
        }
        let ov = ok(t.k.call(&who, "overview", json!({}), Via::Request));
        let e = &ov["fleets"][0]["agents"][0];
        assert_eq!(ov["canAdmin"], json!(reads));
        for field in ["canStart", "canShare"] {
            assert_eq!(e[field], json!(reads), "{field}");
        }
        assert_eq!(e["canStop"], json!(true), "whatever the account is");
    }
}

/// The page offers "Start" by this field; an operator never reads the agent's room.
#[test]
fn an_operator_is_offered_the_first_start() {
    let t = T::new();
    let ov = ok(t.k.call(&t.op, "overview", json!({}), Via::Request));
    let e = &ov["fleets"][0]["agents"][0];
    assert_eq!(e["canStart"], json!(true), "{e}");
    let seen = t.k.w.borrow().view(&t.op, &t.session).unwrap();
    assert_eq!(
        seen["rooms"],
        json!([]),
        "the kernel does not name the room"
    );
    assert!(
        !ov.to_string().contains(&t.agent_room()),
        "nor does the overview"
    );
}

#[test]
fn start_by_operator() {
    let t = T::new();
    let admin2 = t.k.person("admin-2");
    t.k.assign("flotte:fleetAdmin", &admin2, "flotte");
    assert_eq!(
        eid(t.k.call(
            &admin2,
            "startSession",
            json!({ "agent": t.agent }),
            Via::Request
        )),
        "rights.denied",
        "a fleet administrator does not operate every fleet"
    );
    t.start(&t.op, REF1);
    assert_eq!(t.k.w.borrow().attr(&t.session, "paneRef"), json!(REF1));
    assert!(
        t.k.w
            .borrow()
            .holds_at(&t.op, "flotte:paneOwner", &t.agent_room())
    );
    assert_eq!(
        eid(t.k.call(
            &t.op,
            "startSession",
            json!({ "agent": t.agent }),
            Via::Request
        )),
        "flotte.session_running"
    );
}

#[test]
fn showpane() {
    let t = T::new();
    t.start(&t.op, REF1);
    let r = ok(t.k.pane_show(&t.op, &t.account));
    assert!(r["job"].is_string(), "no snapshot yet: a job asks for one");
    t.drone_does("screen", REF1, Some("$ hello"));
    let r = ok(t.k.pane_show(&t.op, &t.account));
    assert_eq!(r["text"], json!("$ hello"));
    assert_eq!(r["ageSeconds"], json!(0));
    assert!(r.get("job").is_none(), "fresh: no new job");
    t.k.advance(5_000);
    assert!(
        ok(t.k.pane_show(&t.op, &t.account)).get("job").is_none(),
        "within 10 s: no new job"
    );
    {
        let w = t.k.w.borrow();
        let shows: Vec<&Value> = w
            .audit
            .iter()
            .filter(|l| l["action"] == "pane.show")
            .collect();
        assert_eq!(shows.len(), 1, "one audit line per minute");
        assert!(
            shows[0].get("screen").is_none() && shows[0].get("keys").is_none(),
            "without content"
        );
    }
    let viewer = t.k.person("viewer");
    t.k.assign("flotte:viewer", &viewer, &t.fleet_room);
    let jobs_before = t.k.w.borrow().of_type("flotte:Job").len();
    t.k.advance(20_000);
    let r = ok(t.k.pane_show(&viewer, &t.account));
    assert!(
        r.get("text").is_none(),
        "no snapshot without a pane profile"
    );
    assert_eq!(r["reason"], json!("no_screen_right"));
    assert_eq!(
        t.k.w.borrow().of_type("flotte:Job").len(),
        jobs_before,
        "no job for a viewer"
    );
    ok(t.k.call(
        &t.op,
        "sharePane",
        json!({ "agent": t.agent, "to": viewer, "mode": "read" }),
        Via::Request,
    ));
    let r = ok(t.k.pane_show(&viewer, &t.account));
    assert_eq!(r["text"], json!("$ hello"));
    assert_eq!(eid(t.keys(&viewer, "ls")), "rights.denied");
}

/// Two readers ask for a snapshot at the same moment: one job is written, and the second is
/// answered as at an open job, neither with an error nor with a job of its own.
#[test]
fn two_snapshots_at_once_make_one_job() {
    for again in [false, true] {
        let t = T::new();
        t.start(&t.op, REF1);
        if again {
            // the part is attached already, its job closed
            ok(t.k.pane_show(&t.op, &t.account));
            t.drone_does("screen", REF1, Some("$ hello"));
            t.k.advance(20_000);
        }
        // the order the other call writes from the same state
        let other = crate::sim::Kernel {
            w: std::cell::RefCell::new(t.k.w.borrow().clone()),
        };
        let theirs = ok(other.pane_show(&t.op, &t.account));
        assert_eq!(theirs["seq"], json!(if again { 2 } else { 1 }));
        let order = other.w.borrow().orders.last().unwrap().1.clone();
        t.k.w.borrow_mut().other_call = Some(order);
        let mine = ok(t.k.pane_show(&t.op, &t.account));
        assert!(t.k.w.borrow().other_call.is_none(), "it came in between");
        let open = ok(t.k.pane_show(&t.op, &t.account));
        assert!(mine.get("job").is_none(), "{mine}");
        assert_eq!(mine, open, "the answer at an open job");
        let part = t.part("flotte:ScreenJob");
        assert_eq!(
            (
                &part["screenSeq"],
                &part["screenCount"],
                &part["screenState"]
            ),
            (&theirs["seq"], &theirs["seq"], &json!("open"))
        );
    }
}

#[test]
fn no_read_no_provider() {
    let t = T::new();
    let stranger = t.k.person("stranger");
    assert_eq!(
        eid(t.k.pane_show(&stranger, &t.account)),
        "pane.no_provider"
    );
    assert_eq!(eid(t.keys(&stranger, "x")), "pane.no_provider");
    let unknown = t.k.agent_account("not-in-a-fleet");
    assert_eq!(eid(t.k.pane_show(&t.op, &unknown)), "pane.no_provider");
}

#[test]
fn keys_by_the_starter() {
    let t = T::new();
    t.start(&t.op, REF1);
    let r = ok(t.keys(&t.op, "echo hi"));
    assert_eq!(r["state"], json!("open"));
    let job = jid(&r);
    // the audit has a line before the drone claims the job, with the length and not the wording
    {
        let w = t.k.w.borrow();
        let line = w
            .audit
            .iter()
            .rev()
            .find(|l| l["action"] == "pane.keys")
            .unwrap();
        assert_eq!(line["length"], json!(7));
        assert_eq!(line["account"], json!(t.op));
        assert!(line.get("keys").is_none(), "{line}");
    }
    assert_eq!(t.job_attr(&job.0, "state"), json!("open"));
    t.drone_does("keys", REF1, Some("$ echo hi\nhi"));
    assert_eq!(t.job_attr(&job.0, "state"), json!("done"));
    let r = ok(t.k.pane_show(&t.op, &t.account));
    assert_eq!(r["text"], json!("$ echo hi\nhi"));
    // the input is gone from the job once the drone took it; its length and time stay
    let jobs =
        ok(t.k.call(&t.op, "jobs", json!({ "session": t.session }), Via::Request));
    assert_eq!(jobs["job"]["jobKind"], json!("keys"));
    assert_eq!(jobs["job"]["jobState"], json!("done"));
    assert_eq!(jobs["job"]["jobPayload"], Value::Null);
    assert_eq!(jobs["job"]["jobInputLength"], json!(7));
    assert!(jobs["job"]["jobInputAt"].is_string());
}

#[test]
fn operator_who_did_not_start() {
    let t = T::new();
    t.start(&t.op, REF1);
    let other = t.k.person("other-operator");
    t.k.assign("flotte:operator", &other, &t.fleet_room);
    assert_eq!(eid(t.keys(&other, "x")), "rights.denied");
    ok(t.k.call(
        &t.op,
        "sharePane",
        json!({ "agent": t.agent, "to": other, "mode": "write" }),
        Via::Request,
    ));
    ok(t.keys(&other, "x"));
    t.drone_does("keys", REF1, None);
    ok(t.k.call(
        &t.op,
        "unsharePane",
        json!({ "agent": t.agent, "to": other }),
        Via::Request,
    ));
    assert_eq!(eid(t.keys(&other, "y")), "rights.denied");
}

#[test]
fn passing_on() {
    let t = T::new();
    t.start(&t.op, REF1);
    let writer = t.k.person("writer");
    let third = t.k.person("third");
    ok(t.k.call(
        &t.op,
        "sharePane",
        json!({ "agent": t.agent, "to": writer, "mode": "write" }),
        Via::Request,
    ));
    assert_eq!(
        eid(t.k.call(
            &writer,
            "sharePane",
            json!({ "agent": t.agent, "to": third, "mode": "read" }),
            Via::Request
        )),
        "rights.denied"
    );
    let robot = t.k.agent_account("robot");
    assert_eq!(
        eid(t.k.call(
            &t.op,
            "sharePane",
            json!({ "agent": t.agent, "to": robot, "mode": "read" }),
            Via::Request
        )),
        "flotte.human_required"
    );
    assert_eq!(
        eid(t.k.call(
            &t.op,
            "sharePane",
            json!({ "agent": t.agent, "to": t.drone, "mode": "read" }),
            Via::Request
        )),
        "flotte.human_required"
    );
    // an agent account that started holds paneOwner, and still cannot pass the right on
    t.stop(&t.op);
    let starter = t.k.agent_account("starter-agent");
    t.k.assign("flotte:operator", &starter, &t.fleet_room);
    t.start(&starter, REF2);
    assert_eq!(
        eid(t.k.call(
            &starter,
            "sharePane",
            json!({ "agent": t.agent, "to": third, "mode": "read" }),
            Via::Request
        )),
        "operation.human_only"
    );
}

#[test]
fn rights_end_with_the_run() {
    let t = T::new();
    t.start(&t.op, REF1);
    let friend = t.k.person("friend");
    ok(t.k.call(
        &t.op,
        "sharePane",
        json!({ "agent": t.agent, "to": friend, "mode": "write" }),
        Via::Request,
    ));
    t.stop(&t.op);
    let other = t.k.person("other-operator");
    t.k.assign("flotte:operator", &other, &t.fleet_room);
    t.start(&other, REF2);
    assert_eq!(eid(t.keys(&t.op, "x")), "rights.denied");
    let e = eid(t.keys(&friend, "x"));
    assert!(e == "rights.denied" || e == "pane.no_provider", "{e}");
    ok(t.keys(&other, "x"));
}

#[test]
fn input_limits() {
    let t = T::new();
    t.start(&t.op, REF1);
    assert_eq!(eid(t.keys(&t.op, &"x".repeat(1025))), "pane.keys_too_long");
    assert_eq!(eid(t.keys(&t.op, "a\u{7}b")), "flotte.bad_text");
    assert_eq!(eid(t.keys(&t.op, "a\nb")), "flotte.bad_text");
    ok(t.keys(&t.op, &"x".repeat(1024)));
    assert_eq!(eid(t.keys(&t.op, "second")), "flotte.input_pending");
    // the operation checks the length itself, behind the kernel's limit
    assert_eq!(
        eid(t.k.call(
            &t.op,
            "sendKeys",
            json!({ "agent": t.account, "object": t.session, "keys": "y".repeat(1025) }),
            Via::Pane
        )),
        "flotte.bad_text"
    );
    // an input that fails leaves no audit line
    let lines = |t: &T| {
        t.k.w
            .borrow()
            .audit
            .iter()
            .filter(|l| l["action"] == "pane.keys")
            .count()
    };
    let before = lines(&t);
    assert_eq!(eid(t.keys(&t.op, "third")), "flotte.input_pending");
    assert_eq!(lines(&t), before);
}

#[test]
fn pane_parameters() {
    let t = T::new();
    t.start(&t.op, REF1);
    let call = |op: &str, p: Value| t.k.call(&t.op, op, p, Via::Pane);
    // `agent` must be the session's account
    let other = t.k.agent_account("someone-else");
    for (op, p) in [
        ("showPane", json!({ "agent": other, "object": t.session })),
        (
            "sendKeys",
            json!({ "agent": other, "object": t.session, "keys": "x" }),
        ),
        ("showPane", json!({ "object": t.session })),
        ("sendKeys", json!({ "agent": t.account, "keys": "x" })),
        // nothing but the four parameters
        (
            "showPane",
            json!({ "agent": t.account, "object": t.session, "session": t.session }),
        ),
        (
            "sendKeys",
            json!({ "agent": t.account, "object": t.session, "keys": "x", "job": "j" }),
        ),
    ] {
        assert_eq!(
            eid(call(op, p.clone())),
            "flotte.bad_parameters",
            "{op} {p}"
        );
    }
    let r = ok(call(
        "showPane",
        json!({ "agent": t.account, "object": t.session }),
    ));
    assert_eq!(r["state"], json!("running"));
    let r = ok(call(
        "sendKeys",
        json!({ "agent": t.account, "object": t.session, "keys": "x", "enter": true }),
    ));
    assert_eq!(r["state"], json!("open"));
}

#[test]
fn direct_only() {
    let t = T::new();
    t.start(&t.op, REF1);
    for (op, p) in [
        (
            "sendKeys",
            json!({ "agent": t.account, "object": t.session, "keys": "x" }),
        ),
        (
            "showPane",
            json!({ "agent": t.account, "object": t.session }),
        ),
    ] {
        assert_eq!(
            eid(t.k.call(&t.op, op, p.clone(), Via::Call)),
            "operation.direct_only"
        );
        // past the pane routes, as `POST /v1/modules/flotte/ops/{op}`
        assert_eq!(
            eid(t.k.call(&t.op, op, p, Via::Request)),
            "operation.pane_only"
        );
    }
    // and only the pane operations run from the pane routes
    assert_eq!(
        eid(t
            .k
            .call(&t.op, "stopSession", json!({ "agent": t.agent }), Via::Pane)),
        "operation.pane_only"
    );
    assert_eq!(
        eid(t.k.call(&t.op, "guard", json!({}), Via::Request)),
        "module.hook_only"
    );
}

#[test]
fn pane_changed_is_reported_as_failed() {
    let t = T::new();
    t.start(&t.op, REF1);
    let job = jid(&ok(t.keys(&t.op, "x")));
    let claimed = ok(t.claim(&job));
    assert_eq!(
        claimed["paneRef"],
        json!(REF1),
        "the job carries the pane of the call"
    );
    // the drone finds another pane and types nothing
    ok(t.k.call(&t.drone, "reportJob", json!({ "job": job.0, "seq": job.1, "outcome": "failed", "error": "pane_changed", "state": "running", "paneRef": REF2 }), Via::Request));
    assert_eq!(t.job_attr(&job.0, "state"), json!("failed"));
    assert_eq!(t.job_attr(&job.0, "error"), json!("pane_changed"));
}

#[test]
fn keys_expire_and_are_claimed_once() {
    let t = T::new();
    t.start(&t.op, REF1);
    let job = jid(&ok(t.keys(&t.op, "late")));
    t.k.advance(30_001);
    assert_eq!(eid(t.claim(&job)), "flotte.job_expired");
    ok(t.k.schedule());
    assert_eq!(t.job_attr(&job.0, "state"), json!("expired"));
    assert_eq!(eid(t.claim(&job)), "flotte.job_expired");
    // an expired input does not block the next one
    let job2 = jid(&ok(t.keys(&t.op, "now")));
    ok(t.claim(&job2));
    assert_eq!(
        eid(t.claim(&job2)),
        "flotte.job_taken",
        "a second drone with the same account"
    );
}

/// While another transaction holds the session, nothing is typed, started or delivered, and the
/// refusal is the kernel's own; a repeat afterwards takes effect once.
#[test]
fn a_held_session_refuses_and_a_repeat_takes_effect_once() {
    let t = T::new();
    t.start(&t.op, REF1);
    let hold = |ids: &[&String]| {
        let ids: Vec<String> = ids.iter().map(|s| s.to_string()).collect();
        ok(t.k.hold(&ids, 30))
    };
    let before = t.part("flotte:Job");
    hold(&[&t.session]);
    assert_eq!(eid(t.keys(&t.op, "x")), "lock.held");
    assert_eq!(t.part("flotte:Job"), before, "no job");
    t.k.advance(30_000);
    let job = jid(&ok(t.keys(&t.op, "x")));
    assert_eq!(ok(t.claim(&job))["payload"], json!("x"));
    ok(t.report(&job, json!({ "outcome": "done" })));

    t.stop(&t.op);
    let before = t.part("flotte:Job");
    let start = || {
        t.k.call(
            &t.op,
            "startSession",
            json!({ "agent": t.agent }),
            Via::Request,
        )
    };
    hold(&[&t.session]);
    assert_eq!(eid(start()), "lock.held");
    assert_eq!(t.part("flotte:Job"), before);
    t.k.advance(30_000);
    ok(start());
    assert_eq!(eid(start()), "flotte.session_running", "one start");
}

#[test]
fn unknown_outcome_and_late_reports() {
    let t = T::new();
    t.start(&t.op, REF1);
    let job = jid(&ok(t.keys(&t.op, "x")));
    assert_eq!(
        eid(t.report(&job, json!({ "outcome": "done" }))),
        "flotte.job_not_claimed"
    );
    ok(t.claim(&job));
    t.k.advance(crate::rules::CLAIM_TIMEOUT_MS + 1);
    ok(t.k.schedule());
    assert_eq!(t.job_attr(&job.0, "state"), json!("unknown"), "not failed");
    // a late report within 10 minutes of the claim is taken, once
    ok(t.report(&job, json!({ "outcome": "done" })));
    assert_eq!(t.job_attr(&job.0, "state"), json!("done"));
    assert_eq!(
        eid(t.report(&job, json!({ "outcome": "done" }))),
        "flotte.job_closed"
    );
    // a report 11 minutes after the claim changes nothing
    let job2 = jid(&ok(t.keys(&t.op, "z")));
    assert_eq!(job2.1, job.1 + 1);
    ok(t.claim(&job2));
    t.k.advance(crate::rules::CLAIM_TIMEOUT_MS + 1);
    ok(t.k.schedule());
    t.k.advance(9 * 60_000);
    let v = t.version(&job2.0);
    assert_eq!(
        eid(t.report(&job2, json!({ "outcome": "done" }))),
        "flotte.job_closed"
    );
    assert_eq!(t.version(&job2.0), v);
    assert_eq!(t.job_attr(&job2.0, "state"), json!("unknown"));
    // the old job's number is closed for good
    assert_eq!(
        eid(t.report(&job, json!({ "outcome": "done" }))),
        "flotte.job_closed"
    );
}

#[test]
fn drone_of_another_fleet_and_bad_snapshots() {
    let t = T::new();
    t.start(&t.op, REF1);
    let r = ok(t.k.call(
        &t.admin,
        "createFleet",
        json!({ "name": "beta" }),
        Via::Request,
    ));
    let other = t.k.drone_account("drone-beta");
    ok(t.k.call(
        &t.admin,
        "bindDrone",
        json!({ "fleet": s(&r, "fleet"), "drone": other }),
        Via::Request,
    ));
    let job = jid(&ok(t.keys(&t.op, "x")));
    assert_eq!(
        eid(t.k.call(
            &other,
            "claimJob",
            json!({ "job": job.0, "seq": job.1 }),
            Via::Request
        )),
        "rights.denied"
    );
    assert_eq!(
        eid(t.k.call(
            &other,
            "reportJob",
            json!({ "job": job.0, "seq": job.1, "outcome": "done" }),
            Via::Request
        )),
        "rights.denied"
    );
    assert_eq!(
        eid(t.k.call(
            &other,
            "reportState",
            json!({ "session": t.session, "state": "exited", "paneRef": REF1 }),
            Via::Request
        )),
        "rights.denied"
    );
    // every refused vector is refused by reportState too, and nothing is written
    let v = t.version(&t.session);
    for (name, shot, refused, _) in screen::tests_vectors() {
        let r = t.k.call(&t.drone, "reportState", json!({ "session": t.session, "state": "trust_prompt", "paneRef": REF1, "screen": shot }), Via::Request);
        match refused {
            Some(_) => assert_eq!(eid(r), "flotte.bad_report", "{name}"),
            None => {
                ok(r);
                // back to running for the next vector
                t.k.advance(1_000);
                ok(t.k.call(
                    &t.drone,
                    "reportState",
                    json!({ "session": t.session, "state": "running", "paneRef": REF1 }),
                    Via::Request,
                ));
            }
        }
    }
    assert!(t.version(&t.session) > v);
}

#[test]
fn write_rate() {
    let t = T::new();
    t.start(&t.op, REF1);
    let v0 = t.version(&t.session);
    // a quiet day writes nothing
    for _ in 0..(24 * 60) {
        t.k.advance(60_000);
        ok(t.k.call(
            &t.drone,
            "reportState",
            json!({ "session": t.session, "state": "running", "paneRef": REF1 }),
            Via::Request,
        ));
    }
    assert_eq!(t.version(&t.session), v0);
    // flapping every second for an hour, reported without debounce
    let mut accepted = 0;
    let mut budget = 0;
    for i in 0..3600 {
        t.k.advance(1_000);
        let state = if i % 2 == 0 {
            "trust_prompt"
        } else {
            "running"
        };
        match t.k.call(
            &t.drone,
            "reportState",
            json!({ "session": t.session, "state": state, "paneRef": REF1 }),
            Via::Request,
        ) {
            Ok(v) if v.get("unchanged").is_none() => accepted += 1,
            Ok(_) => {}
            Err(e) => {
                assert_eq!(error_id(&e), "flotte.report_budget");
                let v: Value = serde_json::from_str(&e).unwrap();
                assert!(v["params"]["retryAfter"].as_i64().unwrap() > 0);
                budget += 1;
            }
        }
    }
    assert!(accepted <= 200 + 7, "{accepted}");
    assert!(budget > 0);
    assert!(t.version(&t.session) - v0 <= 207);
    // the counter starts at 1 on the next UTC day
    t.k.advance(crate::time::DAY_MS);
    ok(t.k.call(
        &t.drone,
        "reportState",
        json!({ "session": t.session, "state": "exited", "paneRef": REF1 }),
        Via::Request,
    ));
    assert_eq!(t.k.w.borrow().attr(&t.session, "reportCount"), json!(1));
}

#[test]
fn attention_with_snapshot() {
    let t = T::new();
    t.start(&t.op, REF1);
    let (_, head) = t.k.events(&t.op, "flotte:attention", None).unwrap();
    ok(t.k.call(&t.drone, "reportState", json!({ "session": t.session, "state": "trust_prompt", "paneRef": REF1, "screen": "Do you trust this folder? [y/N]" }), Via::Request));
    let in_filter =
        t.k.list(&t.op, "flotte:Session", "@flotte:attention")
            .unwrap();
    assert_eq!(in_filter.len(), 1);
    let (events, _) = t.k.events(&t.op, "flotte:attention", Some(head)).unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["kind"], json!("enter"));
    let r = ok(t.k.pane_show(&t.op, &t.account));
    assert_eq!(r["text"], json!("Do you trust this folder? [y/N]"));
    // a snapshot comes only with a notable change
    assert_eq!(
        eid(t.k.call(
            &t.drone,
            "reportState",
            json!({ "session": t.session, "state": "running", "paneRef": REF1, "screen": "x" }),
            Via::Request
        )),
        "flotte.bad_report"
    );
}

#[test]
fn drone_restart_marks_sessions_exited() {
    let t = T::new();
    t.start(&t.op, REF1);
    let r = ok(t.k.call(
        &t.drone,
        "registerDrone",
        json!({ "droneVersion": crate::VERSION, "fleet": t.fleet, "profiles": ["shell", "demo-agent"] }),
        Via::Request,
    ));
    assert_eq!(t.state(), "exited");
    assert_eq!(r["sessions"][0]["state"], json!("exited"));
    // the drone then reports what really runs
    ok(t.k.call(
        &t.drone,
        "reportState",
        json!({ "session": t.session, "state": "running", "paneRef": REF2 }),
        Via::Request,
    ));
    assert_eq!(t.state(), "running");
    assert_eq!(t.k.w.borrow().attr(&t.session, "paneRef"), json!(REF2));
}

#[test]
fn agent_account_as_starter() {
    let t = T::new();
    let robot = t.k.agent_account("robot");
    t.k.assign("flotte:operator", &robot, &t.fleet_room);
    t.start(&robot, REF1);
    assert!(
        t.k.w
            .borrow()
            .holds_at(&robot, "flotte:paneOwner", &t.agent_room())
    );
    ok(t.k.pane_show(&robot, &t.account));
    ok(t.keys(&robot, "make test"));
    assert!(
        t.k.w
            .borrow()
            .audit
            .iter()
            .any(|l| l["action"] == "pane.keys" && l["account"] == json!(robot))
    );
    // a second agent of the fleet: no write there
    let r = ok(t.k.call(
        &t.admin,
        "addAgent",
        json!({ "fleet": t.fleet, "name": "second", "profile": "shell" }),
        Via::Request,
    ));
    let acc2 = t.k.agent_account("second-account");
    ok(t.k.call(
        &t.admin,
        "linkAccount",
        json!({ "agent": s(&r, "agent"), "account": acc2 }),
        Via::Request,
    ));
    ok(register(&t.k, &acc2, &s(&r, "session")));
    ok(t.k.call(
        &t.op,
        "startSession",
        json!({ "agent": s(&r, "agent") }),
        Via::Request,
    ));
    t.drone_does("start", REF2, None);
    assert_eq!(
        eid(t.k.pane_keys(&robot, &acc2, &json!({ "keys": "x" }))),
        "rights.denied"
    );
}

#[test]
fn stop_ends_rights_exit_keeps_them() {
    let t = T::new();
    t.start(&t.op, REF1);
    let friend = t.k.person("friend");
    ok(t.k.call(
        &t.op,
        "sharePane",
        json!({ "agent": t.agent, "to": friend, "mode": "write" }),
        Via::Request,
    ));
    // the program ends by itself: rights stay, nothing is typed into an ended pane
    ok(t.k.call(
        &t.drone,
        "reportState",
        json!({ "session": t.session, "state": "exited", "paneRef": REF1 }),
        Via::Request,
    ));
    assert!(
        t.k.w
            .borrow()
            .holds_at(&friend, "flotte:paneWriter", &t.agent_room())
    );
    assert_eq!(eid(t.keys(&t.op, "x")), "flotte.session_not_running");
    // stopSession ends them in the same order
    ok(t.k.call(
        &t.op,
        "stopSession",
        json!({ "agent": t.agent }),
        Via::Request,
    ));
    assert!(
        !t.k.w
            .borrow()
            .holds_at(&friend, "flotte:paneWriter", &t.agent_room())
    );
    assert!(
        !t.k.w
            .borrow()
            .holds_at(&t.op, "flotte:paneOwner", &t.agent_room())
    );
}

#[test]
fn failed_wipe_keeps_the_slot() {
    let t = T::new();
    t.remove();
    t.wipe_fails(true);
    ok(t.k.schedule());
    assert!(
        t.k.w.borrow().objs.contains_key(&t.agent),
        "the agent stays while its home is not gone"
    );
    let r = ok(t.k.call(
        &t.admin,
        "addAgent",
        json!({ "fleet": t.fleet, "name": "next", "profile": "shell" }),
        Via::Request,
    ));
    assert_eq!(r["slot"], json!(1), "slot 0 is not given out again");
    // a second removal is no second way to try again
    let from = t.order_count();
    assert_eq!(t.remove()["state"], json!("failed"));
    assert!(t.orders_since(from).is_empty());
}

#[test]
fn schedule_resets_a_start_that_never_came() {
    let t = T::new();
    ok(t.k.call(
        &t.op,
        "startSession",
        json!({ "agent": t.agent }),
        Via::Request,
    ));
    assert_eq!(t.state(), "starting");
    let ov = ok(t.k.call(&t.op, "overview", json!({}), Via::Request));
    assert_eq!(
        ov["fleets"][0]["agents"][0]["session"]["droneSilent"],
        json!(false)
    );
    t.k.advance(31_000);
    let ov = ok(t.k.call(&t.op, "overview", json!({}), Via::Request));
    assert_eq!(
        ov["fleets"][0]["agents"][0]["session"]["droneSilent"],
        json!(true),
        "the page shows that the drone does not answer"
    );
    t.k.advance(5 * 60_000);
    ok(t.k.schedule());
    assert_eq!(t.state(), "stopped");
}

#[test]
fn filter_events_for_the_drone() {
    let t = T::new();
    let (_, head) = t.k.events(&t.drone, "flotte:jobs", None).unwrap();
    ok(t.k.call(
        &t.op,
        "startSession",
        json!({ "agent": t.agent }),
        Via::Request,
    ));
    let (ev, next) = t.k.events(&t.drone, "flotte:jobs", Some(head)).unwrap();
    assert_eq!(ev.len(), 1);
    assert_eq!(ev[0]["kind"], json!("enter"));
    // another fleet's drone sees nothing of it
    let r = ok(t.k.call(
        &t.admin,
        "createFleet",
        json!({ "name": "beta" }),
        Via::Request,
    ));
    let other = t.k.drone_account("drone-beta");
    ok(t.k.call(
        &t.admin,
        "bindDrone",
        json!({ "fleet": s(&r, "fleet"), "drone": other }),
        Via::Request,
    ));
    assert!(
        t.k.events(&other, "flotte:jobs", Some(head))
            .unwrap()
            .0
            .is_empty()
    );
    t.k.drop_events();
    assert_eq!(
        eid(t
            .k
            .events(&t.drone, "flotte:jobs", Some(next))
            .map(|_| json!({}))),
        "events.gone"
    );
    let (_, head2) = t.k.events(&t.drone, "flotte:jobs", None).unwrap();
    assert!(t.k.events(&t.drone, "flotte:jobs", Some(head2)).is_ok());
}

#[test]
fn retire_and_rebind() {
    let t = T::new();
    assert_eq!(
        eid(t.k.call(
            &t.admin,
            "retireFleet",
            json!({ "fleet": t.fleet }),
            Via::Request
        )),
        "flotte.fleet_not_empty"
    );
    let r = ok(t.k.call(
        &t.admin,
        "createFleet",
        json!({ "name": "beta" }),
        Via::Request,
    ));
    let beta = s(&r, "fleet");
    let d = t.k.drone_account("drone-beta");
    ok(t.k.call(
        &t.admin,
        "bindDrone",
        json!({ "fleet": beta, "drone": d }),
        Via::Request,
    ));
    ok(t.k.call(
        &t.admin,
        "retireFleet",
        json!({ "fleet": beta }),
        Via::Request,
    ));
    assert_eq!(
        eid(t.k.call(
            &d,
            "registerDrone",
            json!({ "droneVersion": crate::VERSION, "fleet": beta, "profiles": [] }),
            Via::Request
        )),
        "rights.denied",
        "the drone's profile ended with the fleet"
    );
    // the drone is free for another fleet
    let r = ok(t.k.call(
        &t.admin,
        "createFleet",
        json!({ "name": "gamma" }),
        Via::Request,
    ));
    ok(t.k.call(
        &t.admin,
        "bindDrone",
        json!({ "fleet": s(&r, "fleet"), "drone": d }),
        Via::Request,
    ));
}

// ---------------------------------------------------------------------------------------------
// Agent accounts and the registration of the pane

/// A second agent `second` of the fleet with an account linked by the administrator (not yet
/// registered): `(agent, session, account)`.
fn second_agent(t: &T) -> (String, String, String) {
    let r = ok(t.k.call(
        &t.admin,
        "addAgent",
        json!({ "fleet": t.fleet, "name": "second", "profile": "shell" }),
        Via::Request,
    ));
    let acc = t.k.agent_account("second-account");
    ok(t.k.call(
        &t.admin,
        "linkAccount",
        json!({ "agent": s(&r, "agent"), "account": acc }),
        Via::Request,
    ));
    (s(&r, "agent"), s(&r, "session"), acc)
}

fn linked(t: &T, session: &str) -> Vec<String> {
    t.k.w.borrow().targets(session, "account")
}

#[test]
fn the_route_counts_only_a_registration_by_the_agent_itself() {
    let t = T::new();
    let (agent, session, acc) = second_agent(&t);
    ok(t.k.call(
        &t.op,
        "startSession",
        json!({ "agent": agent }),
        Via::Request,
    ));
    t.drone_does("start", REF2, None);
    // linked by the administrator, not by the agent: no pane
    assert_eq!(eid(t.k.pane_show(&t.op, &acc)), "pane.no_provider");
    assert!(
        linked(&t, &session).is_empty(),
        "linkAccount registers nothing"
    );
    // a link the carrier wrote is not counted by the kernel (made here as only a module could)
    t.k.w
        .borrow_mut()
        .link("flotte:Session.account", &session, &acc);
    assert_eq!(eid(t.k.pane_show(&t.op, &acc)), "pane.no_provider");
    t.k.w
        .borrow_mut()
        .links
        .retain(|l| l.from != session || l.reference != "flotte:Session.account");
    // the agent registers itself: now the route finds the session
    let before = t.version(&session);
    ok(register(&t.k, &acc, &session));
    assert!(
        t.version(&session) > before,
        "the link gives the session a version"
    );
    ok(t.k.pane_show(&t.op, &acc));
    // a second registration is refused by the kernel, not by the module
    assert_ne!(eid(register(&t.k, &acc, &session)), "flotte.managed");
    let view = ok(t.k.call(&t.admin, "overview", json!({}), Via::Request));
    let entry = view["fleets"][0]["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == json!(agent))
        .cloned()
        .unwrap();
    assert_eq!(entry["registered"], json!(true));
}

/// What `guard` answers `who` for a hook event, as the kernel would call it.
fn guard_says(t: &T, who: &str, params: Value) -> String {
    let w = t.k.w.borrow();
    let caller = crate::sim::View {
        w: &w,
        me: who.to_string(),
    };
    let sys = crate::sim::View {
        w: &w,
        me: w.carrier.clone(),
    };
    match crate::ops::guard(&caller, &sys, &params) {
        Ok(_) => "ok".into(),
        Err(e) => error_id(&e),
    }
}

fn link_event(id: &str, end: &str, other: &str) -> Value {
    json!({ "phase": "before", "on": "link", "type": "flotte:Session", "id": id, "end": end, "other": other, "reference": format!("flotte:Session.{end}") })
}

/// A link of `Session.account` through the kernel is refused (by rights or by the module).
fn link_refused(t: &T, who: &str, session: &str, to: &str) {
    let e = eid(t.k.order(
        who,
        &json!([{ "op": "link", "reference": "flotte:Session.account", "from": session, "to": to }]),
    ));
    let refusals = ["flotte.managed", "rights.denied", "object.not_found"];
    assert!(refusals.contains(&e.as_str()), "{who}: {e}");
}

#[test]
fn guard_lets_exactly_the_registration_through() {
    let t = T::new();
    let (_, session2, acc2) = second_agent(&t);
    // the builder's account unregisters first, so that a new link is the event under test
    t.k.w
        .borrow_mut()
        .links
        .retain(|l| l.reference != "flotte:Session.account");
    let tenant_admin = t.k.person("tenant-admin");
    t.k.assign("test:tenantAdmin", &tenant_admin, "root");
    // the one write that passes
    assert_eq!(
        guard_says(
            &t,
            &t.account,
            link_event(&t.session, "account", &t.account)
        ),
        "ok"
    );
    // the same link by anybody else
    for who in [&t.admin, &tenant_admin, &t.drone, &acc2, &t.op] {
        assert_eq!(
            guard_says(&t, who, link_event(&t.session, "account", who)),
            "flotte.managed",
            "{who}"
        );
        assert_eq!(
            guard_says(&t, who, link_event(&t.session, "account", &t.account)),
            "flotte.managed",
            "{who}"
        );
    }
    // the agent: at a foreign session, to a foreign account, unlinking, other ends, attributes
    assert_eq!(
        guard_says(&t, &t.account, link_event(&session2, "account", &t.account)),
        "flotte.managed"
    );
    assert_eq!(
        guard_says(&t, &t.account, link_event(&t.session, "account", &acc2)),
        "flotte.managed"
    );
    assert_eq!(
        guard_says(&t, &t.account, link_event(&t.session, "agent", &t.agent)),
        "flotte.managed"
    );
    assert_eq!(
        guard_says(
            &t,
            &t.account,
            link_event(&t.session, "startedBy", &t.account)
        ),
        "flotte.managed"
    );
    let screen = t.k.w.borrow().targets(&t.session, "screen")[0].clone();
    for (ty, id, on, end, other) in [
        (
            "flotte:Session",
            t.session.as_str(),
            "unlink",
            "account",
            t.account.as_str(),
        ),
        (
            "flotte:Session",
            t.session.as_str(),
            "unlink",
            "agent",
            t.agent.as_str(),
        ),
        (
            "flotte:Screen",
            screen.as_str(),
            "link",
            "session",
            t.session.as_str(),
        ),
        (
            "flotte:Screen",
            screen.as_str(),
            "unlink",
            "session",
            t.session.as_str(),
        ),
        ("flotte:Job", "", "link", "session", t.session.as_str()),
        ("flotte:Job", "", "unlink", "session", t.session.as_str()),
    ] {
        let p = json!({ "phase": "before", "on": on, "type": ty, "id": id, "end": end, "other": other });
        assert_eq!(
            guard_says(&t, &t.account, p),
            "flotte.managed",
            "{ty} {on} {end}"
        );
    }
    for on in ["create", "update", "delete", "text"] {
        let p = json!({ "phase": "before", "on": on, "type": "flotte:Session", "id": t.session });
        assert_eq!(guard_says(&t, &t.account, p), "flotte.managed", "{on}");
    }
    // the same through the kernel: rights first, then the hook; nothing gets linked
    link_refused(&t, &tenant_admin, &t.session, &t.account);
    link_refused(&t, &tenant_admin, &t.session, &tenant_admin);
    link_refused(&t, &t.admin, &t.session, &t.account);
    link_refused(&t, &t.drone, &t.session, &t.drone);
    link_refused(&t, &acc2, &t.session, &acc2);
    link_refused(&t, &t.account, &session2, &t.account);
    link_refused(&t, &t.account, &t.session, &acc2);
    assert_eq!(
        eid(t.k.order(&tenant_admin, &json!([{ "op": "link", "reference": "flotte:Session.account", "from": t.session, "to": t.account }]))),
        "flotte.managed",
        "a tenant administrator with every right still cannot"
    );
    assert!(linked(&t, &t.session).is_empty() && linked(&t, &session2).is_empty());
    // the agent registers, but never unregisters nor writes anything else
    ok(register(&t.k, &t.account, &t.session));
    assert_eq!(
        eid(t.k.order(
            &t.account,
            &json!([{ "op": "unlink", "id": t.session, "end": "account" }])
        )),
        "flotte.managed"
    );
    assert_eq!(
        eid(t.k.patch(
            &t.account,
            &t.session,
            "flotte:Session",
            json!({ "state": "running" })
        )),
        "flotte.managed"
    );
    assert_eq!(linked(&t, &t.session), vec![t.account.clone()]);
}

#[test]
fn accounts_of_the_module() {
    let t = T::new();
    let r = ok(t.k.call(
        &t.admin,
        "addAgent",
        json!({ "fleet": t.fleet, "name": "made", "profile": "shell" }),
        Via::Request,
    ));
    let (agent, session) = (s(&r, "agent"), s(&r, "session"));
    let module_accounts = || {
        let w = t.k.w.borrow();
        w.objs.keys().filter(|id| w.module_agent(id)).count()
    };
    // from a browser session the kernel refuses, and nothing is made
    assert_eq!(
        eid(t.k.call_as(
            &t.admin,
            "createAccount",
            json!({ "agent": agent }),
            Via::Request,
            true
        )),
        "agent.token_required"
    );
    assert_eq!(module_accounts(), 0);
    let robot = t.k.agent_account("robot");
    t.k.assign("flotte:fleetAdmin", &robot, "flotte");
    assert_eq!(
        eid(t.k.call(
            &robot,
            "createAccount",
            json!({ "agent": agent }),
            Via::Request
        )),
        "operation.human_only"
    );
    let r = ok(t.k.call(
        &t.admin,
        "createAccount",
        json!({ "agent": agent }),
        Via::Request,
    ));
    let acc = s(&r, "account");
    assert_eq!(r["name"], json!("alpha/made"));
    {
        let w = t.k.w.borrow();
        let room = w.objs[&acc].rooms[0].clone();
        assert_eq!(w.attr(&room, "name"), json!("_accounts"));
        assert_eq!(
            w.objs[&room].rooms[0], t.fleet_room,
            "below the fleet's room"
        );
        assert_eq!(w.attr(&acc, "origin"), json!("module:flotte"));
        assert_eq!(w.attr(&acc, "sponsor"), json!(t.admin));
        assert_eq!(w.targets(&agent, "account"), vec![acc.clone()]);
        assert_eq!(w.attr(&session, "accountId"), json!(acc));
        let agent_room = w.objs[&session].rooms[0].clone();
        assert!(w.holds_at(&acc, "flotte:agent", &agent_room));
        assert!(
            w.targets(&session, "account").is_empty(),
            "the module does not register"
        );
    }
    assert_eq!(
        eid(t.k.call(
            &t.admin,
            "createAccount",
            json!({ "agent": agent }),
            Via::Request
        )),
        "flotte.account_exists"
    );
    // the code: for the sponsor only, with a token of their own, never kept
    let admin2 = t.k.person("admin-2");
    t.k.assign("flotte:fleetAdmin", &admin2, "flotte");
    assert_eq!(
        eid(t.k.call(
            &admin2,
            "issueCode",
            json!({ "agent": agent }),
            Via::Request
        )),
        "flotte.not_sponsor"
    );
    assert_eq!(
        eid(t.k.call_as(
            &t.admin,
            "issueCode",
            json!({ "agent": agent }),
            Via::Request,
            true
        )),
        "agent.token_required"
    );
    assert_eq!(
        eid(t.k.call(
            &t.admin,
            "issueCode",
            json!({ "agent": t.agent }),
            Via::Request
        )),
        "flotte.foreign_account",
        "an account the module did not make gets no code"
    );
    let c = ok(t.k.call(
        &t.admin,
        "issueCode",
        json!({ "agent": agent }),
        Via::Request,
    ));
    let code = s(&c, "code");
    let expires = crate::time::parse(&s(&c, "expires")).unwrap();
    assert_eq!(expires - t.k.now(), 60 * 60_000, "60 minutes");
    let red = ok(t.k.redeem(&code));
    assert_eq!(red["account"], json!(acc));
    assert_eq!(eid(t.k.redeem(&code)), "invitation.used", "once");
    let token = s(&red, "token");
    let until = crate::time::parse(&s(&red, "expires")).unwrap();
    assert_eq!(until - t.k.now(), 90 * 86_400_000, "a token of 90 days");
    assert_eq!(t.k.token_account(&token), Some(acc.clone()));
    // neither code nor token lies anywhere in the tenant
    let dump = t.k.dump().to_string();
    assert!(
        !dump.contains(&code) && !dump.contains(&token),
        "no secret in the tenant"
    );
    // the agent registers with its token, and the pane route finds it
    ok(register(&t.k, &acc, &session));
    ok(t.k.call(
        &t.op,
        "startSession",
        json!({ "agent": agent }),
        Via::Request,
    ));
    t.drone_does("start", REF2, None);
    ok(t.k.pane_show(&t.op, &acc));
    // the sponsor sees the token's end on the overview, and never a code or a token
    let view = ok(t.k.call(&t.admin, "overview", json!({}), Via::Request));
    let entry = view["fleets"][0]["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == json!(agent))
        .cloned()
        .unwrap();
    assert_eq!(entry["accountInfo"]["tokens"], json!(1));
    assert_eq!(
        entry["accountInfo"]["tokenExpires"],
        json!(crate::time::iso(until))
    );
    assert!(!view.to_string().contains(&token));
    // linkAccount does not take an account the module made
    let r = ok(t.k.call(
        &t.admin,
        "addAgent",
        json!({ "fleet": t.fleet, "name": "other", "profile": "shell" }),
        Via::Request,
    ));
    assert_eq!(
        eid(t.k.call(
            &t.admin,
            "linkAccount",
            json!({ "agent": s(&r, "agent"), "account": acc }),
            Via::Request
        )),
        "flotte.bad_account"
    );
    // removing the agent ends the account's token and deletes the account
    ok(t.k.call(
        &t.op,
        "stopSession",
        json!({ "agent": agent }),
        Via::Request,
    ));
    t.drone_does("stop", "", None);
    ok(t.k.call(
        &t.admin,
        "removeAgent",
        json!({ "agent": agent }),
        Via::Request,
    ));
    assert_eq!(t.k.token_account(&token), None);
    assert_eq!(eid(info(&t.k, &acc)), "agent.not_found");
    assert!(
        !t.k.w.borrow().objs.contains_key(&acc),
        "the account is deleted, not switched off"
    );
    assert!(!audited(&t.k, "agent.deactivate"));
    assert_eq!(wipe_all(&t.k, &t.drone), 1);
    let w = t.k.w.borrow();
    assert!(
        !w.objs.contains_key(&session),
        "the agent's objects are gone"
    );
}

#[test]
fn twenty_accounts_per_sponsor_and_twenty_slots() {
    let t = T::new();
    assert_eq!(
        eid(t.k.call(
            &t.admin,
            "createFleet",
            json!({ "name": "huge", "maxAgents": 21 }),
            Via::Request
        )),
        "flotte.bad_parameters"
    );
    let mut made = 0;
    for (fleet, n) in [("big", 20), ("more", 1)] {
        let r = ok(t.k.call(
            &t.admin,
            "createFleet",
            json!({ "name": fleet, "maxAgents": 20 }),
            Via::Request,
        ));
        let f = s(&r, "fleet");
        let d = t.k.drone_account(&format!("drone-{fleet}"));
        ok(t.k.call(
            &t.admin,
            "bindDrone",
            json!({ "fleet": f, "drone": d }),
            Via::Request,
        ));
        ok(t.k.call(
            &d,
            "registerDrone",
            json!({ "fleet": f, "profiles": ["shell"], "droneVersion": crate::VERSION }),
            Via::Request,
        ));
        for i in 0..n {
            let a = ok(t.k.call(
                &t.admin,
                "addAgent",
                json!({ "fleet": f, "name": format!("a{i}"), "profile": "shell" }),
                Via::Request,
            ));
            let r = t.k.call(
                &t.admin,
                "createAccount",
                json!({ "agent": s(&a, "agent") }),
                Via::Request,
            );
            if made < 20 {
                ok(r);
                made += 1;
            } else {
                assert_eq!(eid(r), "agent.module_limit");
            }
        }
    }
    assert_eq!(made, 20);
    // a switched-off account still counts
    let mine: Vec<(String, String)> = {
        let w = t.k.w.borrow();
        w.of_type("flotte:Agent")
            .into_iter()
            .filter_map(|a| w.targets(&a, "account").first().map(|acc| (a, acc.clone())))
            .filter(|(_, acc)| w.module_agent(acc))
            .collect()
    };
    assert_eq!(mine.len(), 20);
    let more =
        t.k.w
            .borrow()
            .of_type("flotte:Agent")
            .into_iter()
            .find(|a| t.k.w.borrow().targets(a, "account").is_empty() && *a != t.agent)
            .expect("an agent without an account");
    let create = || {
        t.k.call(
            &t.admin,
            "createAccount",
            json!({ "agent": more }),
            Via::Request,
        )
    };
    t.k.switch_off(&mine[0].1);
    assert_eq!(
        eid(create()),
        "agent.module_limit",
        "switched off still counts"
    );
    // a removed agent's account is deleted and no longer counts
    ok(t.k.call(
        &t.admin,
        "removeAgent",
        json!({ "agent": mine[1].0 }),
        Via::Request,
    ));
    ok(create());
}

#[test]
fn link_account_moves_the_registration() {
    let t = T::new();
    let room = t.agent_room();
    assert!(t.k.w.borrow().holds_at(&t.account, "flotte:agent", &room));
    let other = t.k.agent_account("replacement");
    let r = ok(t.k.call(
        &t.admin,
        "linkAccount",
        json!({ "agent": t.agent, "account": other }),
        Via::Request,
    ));
    assert_eq!(r["account"], json!(other));
    {
        let w = t.k.w.borrow();
        assert!(
            !w.holds_at(&t.account, "flotte:agent", &room),
            "the old assignment ends"
        );
        assert!(w.holds_at(&other, "flotte:agent", &room));
        assert!(
            w.targets(&t.session, "account").is_empty(),
            "the old registration ends"
        );
        assert_eq!(w.attr(&t.session, "accountId"), json!(other));
    }
    assert_eq!(eid(t.k.pane_show(&t.op, &t.account)), "pane.no_provider");
    assert!(register(&t.k, &t.account, &t.session).is_err());
    assert!(
        linked(&t, &t.session).is_empty(),
        "the old account cannot register again"
    );
    ok(register(&t.k, &other, &t.session));
    assert_eq!(
        ok(t.k.call(
            &t.admin,
            "linkAccount",
            json!({ "agent": t.agent, "account": other }),
            Via::Request
        ))["unchanged"],
        json!(true)
    );
    // the drone learns the account with the job it claims
    ok(t.k.call(
        &t.op,
        "startSession",
        json!({ "agent": t.agent }),
        Via::Request,
    ));
    let job = t.current(&s(&t.open_jobs()[0], "id"));
    let c = ok(t.claim(&job));
    assert_eq!(
        (c["account"].clone(), c["session"].clone()),
        (json!(other), json!(t.session))
    );
}

/// Every hook `i3cm/module.ts` declares, read from the file, not copied: the agent's own account
/// as caller (and `other` its own account at a reference) gets `flotte.managed` for each, except
/// the one registration; so do the fleet administrator, the operator and the drone. Every
/// reference of the module's types (`Ref<…>` in `i3cm/types/flotte.ts`, the datum ends) has a
/// `link` and an `unlink` hook, and every type of objects one for create, update and delete.
#[test]
fn every_hook_of_module_ts_refuses_all_but_the_registration() {
    let t = T::new();
    t.k.w
        .borrow_mut()
        .links
        .retain(|l| l.reference != "flotte:Session.account");
    t.start(&t.op, REF1);
    let screen = t.k.w.borrow().targets(&t.session, "screen")[0].clone();
    // the jobs are parts of the session
    let job = t.session.clone();
    let ts = include_str!("../../../i3cm/module.ts");
    let start = ts.find("export const hooks").expect("hooks in module.ts");
    let block = &ts[start..start + ts[start..].find("\n];").unwrap()];
    let field = |line: &str, key: &str| -> Option<String> {
        let i = line.find(&format!("{key}: \""))? + key.len() + 3;
        Some(line[i..].split('"').next()?.to_string())
    };
    let mut hooks: Vec<(String, String, Option<String>)> = Vec::new();
    for line in block.lines() {
        if let (Some(ty), Some(on)) = (field(line, "type"), field(line, "on")) {
            hooks.push((ty, on, field(line, "end")));
        }
    }
    assert!(
        hooks.len() > 30,
        "hooks read from module.ts: {}",
        hooks.len()
    );
    let id_of_type = |ty: &str| -> Value {
        match ty {
            "flotte:Fleet" => json!(t.fleet),
            "flotte:Agent" => json!(t.agent),
            "flotte:Session" => json!(t.session),
            "flotte:Screen" => json!(screen),
            "flotte:Job" | "flotte:ScreenJob" | "flotte:WipeJob" => json!(job),
            _ => Value::Null,
        }
    };
    let mut passed = 0;
    for (ty, on, end) in &hooks {
        for who in [&t.account, &t.admin, &t.op, &t.drone] {
            let mut p = json!({ "phase": "before", "on": on, "type": ty, "id": id_of_type(ty) });
            if on == "attach" {
                p["typeName"] = json!("aaa:Twin");
            }
            if let Some(e) = end {
                p["end"] = json!(e);
                p["other"] = json!(who);
                p["reference"] = json!(format!("{ty}.{e}"));
            }
            let registration = who == &t.account
                && ty == "flotte:Session"
                && on == "link"
                && end.as_deref() == Some("account");
            // taking the removal off has an answer of its own
            let want = match (registration, ty.as_str(), on.as_str()) {
                (true, _, _) => "ok",
                (_, "flotte:WipeJob", "delete") => "flotte.wipe_required",
                (_, _, "attach") => "flotte.type_refused",
                _ => "flotte.managed",
            };
            assert_eq!(guard_says(&t, who, p), want, "{who}: {ty} {on} {end:?}");
            if registration {
                passed += 1;
            }
        }
    }
    assert_eq!(passed, 1, "exactly one event passes");
    let types = include_str!("../../../i3cm/types/flotte.ts");
    let mut class = String::new();
    let mut ends: Vec<(String, String)> = Vec::new();
    for line in types.lines() {
        if let Some(rest) = line.strip_prefix("export class ") {
            class = rest.split_whitespace().next().unwrap().to_string();
        } else if line.contains(": Ref<") {
            let name = line.trim().split(['?', '!', ':']).next().unwrap().trim();
            ends.push((format!("flotte:{class}"), name.to_string()));
        }
    }
    assert_eq!(ends.len(), 11, "{ends:?}");
    for (ty, end) in &ends {
        for on in ["link", "unlink"] {
            assert!(
                hooks
                    .iter()
                    .any(|(h, o, e)| h == ty && o == on && e.as_deref() == Some(end.as_str())),
                "no {on} hook for {ty}.{end}"
            );
        }
    }
    for ty in [
        "flotte:Fleet",
        "flotte:Agent",
        "flotte:Session",
        "flotte:Screen",
        "flotte:Job",
        "flotte:ScreenJob",
        "flotte:WipeJob",
    ] {
        for on in ["create", "update", "delete"] {
            assert!(
                hooks
                    .iter()
                    .any(|(h, o, e)| h == ty && o == on && e.is_none()),
                "no {on} hook for {ty}"
            );
        }
    }
}

/// An agent that is being removed cannot register, through the hook or through the kernel.
#[test]
fn no_registration_while_the_agent_is_removed() {
    let t = T::new();
    t.k.w
        .borrow_mut()
        .links
        .retain(|l| l.reference != "flotte:Session.account");
    t.k.w
        .borrow_mut()
        .objs
        .get_mut(&t.agent)
        .unwrap()
        .attrs
        .insert("state".into(), json!("removing"));
    assert_eq!(
        guard_says(
            &t,
            &t.account,
            link_event(&t.session, "account", &t.account)
        ),
        "flotte.managed"
    );
    assert!(register(&t.k, &t.account, &t.session).is_err());
    assert!(linked(&t, &t.session).is_empty());
}

/// The agent account holds `write` on its session only to register its pane: through the pane
/// route it never types into it, and no job is made.
#[test]
fn the_agent_does_not_type_into_its_own_pane() {
    let t = T::new();
    t.start(&t.op, REF1);
    let before = t.open_jobs().len();
    assert_eq!(
        eid(t.k.pane_keys(
            &t.account,
            &t.account,
            &json!({ "keys": "ls", "enter": true })
        )),
        "flotte.own_pane"
    );
    assert_eq!(t.open_jobs().len(), before, "no job");
    assert!(
        !t.k.w
            .borrow()
            .audit
            .iter()
            .any(|l| l["action"] == json!("pane.keys")),
        "no audit line for a refused input"
    );
    ok(t.keys(&t.op, "ls"));
}

/// `issueCode` while the agent's session runs: refused without a code, unless `force: true`.
#[test]
fn issue_code_waits_for_a_stopped_agent_unless_forced() {
    let t = T::new();
    let r = ok(t.k.call(
        &t.admin,
        "addAgent",
        json!({ "fleet": t.fleet, "name": "made", "profile": "shell" }),
        Via::Request,
    ));
    let agent = s(&r, "agent");
    ok(t.k.call(
        &t.admin,
        "createAccount",
        json!({ "agent": agent }),
        Via::Request,
    ));
    ok(t.k.call(
        &t.op,
        "startSession",
        json!({ "agent": agent }),
        Via::Request,
    ));
    let codes = || t.k.w.borrow().codes.len();
    assert_eq!(
        eid(t.k.call(
            &t.admin,
            "issueCode",
            json!({ "agent": agent }),
            Via::Request
        )),
        "flotte.session_running",
        "starting"
    );
    t.drone_does("start", REF2, None);
    assert_eq!(
        eid(t.k.call(
            &t.admin,
            "issueCode",
            json!({ "agent": agent }),
            Via::Request
        )),
        "flotte.session_running",
        "running"
    );
    assert_eq!(codes(), 0, "no code is made");
    assert_eq!(
        eid(t.k.call(
            &t.admin,
            "issueCode",
            json!({ "agent": agent, "force": "yes" }),
            Via::Request
        )),
        "flotte.bad_parameters"
    );
    let c = ok(t.k.call(
        &t.admin,
        "issueCode",
        json!({ "agent": agent, "force": true }),
        Via::Request,
    ));
    assert!(c["code"].is_string(), "force passes the lock");
    assert_eq!(c["revoked"], json!(0), "no token was redeemed yet");
    ok(t.k.call(
        &t.op,
        "stopSession",
        json!({ "agent": agent }),
        Via::Request,
    ));
    t.drone_does("stop", "", None);
    let c = ok(t.k.call(
        &t.admin,
        "issueCode",
        json!({ "agent": agent }),
        Via::Request,
    ));
    assert!(c["code"].is_string(), "a stopped agent gets a code");
}

/// `linkAccount` binds the new account first: when the kernel refuses it the profile, the old
/// account stays bound, assigned and switched on.
#[test]
fn link_account_keeps_the_old_account_when_the_new_one_is_refused() {
    let t = T::new();
    let r = ok(t.k.call(
        &t.admin,
        "addAgent",
        json!({ "fleet": t.fleet, "name": "made", "profile": "shell" }),
        Via::Request,
    ));
    let (agent, session) = (s(&r, "agent"), s(&r, "session"));
    let acc = s(
        &ok(t.k.call(
            &t.admin,
            "createAccount",
            json!({ "agent": agent }),
            Via::Request,
        )),
        "account",
    );
    // an account another module made: the kernel refuses it the profile `flotte:agent`
    let foreign = t.k.agent_account("foreign");
    t.k.w
        .borrow_mut()
        .objs
        .get_mut(&foreign)
        .unwrap()
        .attrs
        .insert("origin".into(), json!("module:other"));
    assert_eq!(
        eid(t.k.call(
            &t.admin,
            "linkAccount",
            json!({ "agent": agent, "account": foreign }),
            Via::Request
        )),
        "flotte.bad_account"
    );
    let w = t.k.w.borrow();
    let room = w.objs[&session].rooms[0].clone();
    assert!(!w.deactivated(&acc), "the old account stays switched on");
    assert!(w.holds_at(&acc, "flotte:agent", &room));
    assert!(!w.holds_at(&foreign, "flotte:agent", &room));
    assert_eq!(w.targets(&agent, "account"), vec![acc.clone()]);
    assert_eq!(w.attr(&session, "accountId"), json!(acc));
}

/// When the earlier account's tokens cannot be ended after the new one is bound, the whole
/// operation fails and nothing stays changed: the earlier account is still bound, assigned and
/// switched on, its code still open. A repeated call then does it all, the earlier account
/// deleted; it never answers `unchanged` with the earlier account left active.
#[test]
fn link_account_leaves_nothing_half_done_when_the_old_account_stays_on() {
    let t = T::new();
    let r = ok(t.k.call(
        &t.admin,
        "addAgent",
        json!({ "fleet": t.fleet, "name": "made", "profile": "shell" }),
        Via::Request,
    ));
    let (agent, session) = (s(&r, "agent"), s(&r, "session"));
    let acc = s(
        &ok(t.k.call(
            &t.admin,
            "createAccount",
            json!({ "agent": agent }),
            Via::Request,
        )),
        "account",
    );
    ok(t.k.call(
        &t.admin,
        "issueCode",
        json!({ "agent": agent }),
        Via::Request,
    ));
    let open_codes = |a: &str| {
        let w = t.k.w.borrow();
        w.codes
            .values()
            .filter(|c| c.account == a && !c.ended)
            .count()
    };
    assert_eq!(open_codes(&acc), 1);
    let other = t.k.agent_account("replacement");
    let room = t.k.w.borrow().objs[&session].rooms[0].clone();
    t.k.w.borrow_mut().fail_revoke = true;
    assert_eq!(
        eid(t.k.call(
            &t.admin,
            "linkAccount",
            json!({ "agent": agent, "account": other }),
            Via::Request
        )),
        "kernel.unavailable"
    );
    {
        let w = t.k.w.borrow();
        assert_eq!(
            w.targets(&agent, "account"),
            vec![acc.clone()],
            "the earlier account stays bound"
        );
        assert!(w.holds_at(&acc, "flotte:agent", &room));
        assert!(!w.holds_at(&other, "flotte:agent", &room));
        assert!(!w.deactivated(&acc));
        assert_eq!(w.attr(&session, "accountId"), json!(acc));
    }
    assert_eq!(open_codes(&acc), 1);
    t.k.w.borrow_mut().fail_revoke = false;
    let r = ok(t.k.call(
        &t.admin,
        "linkAccount",
        json!({ "agent": agent, "account": other }),
        Via::Request,
    ));
    assert!(
        r.get("unchanged").is_none(),
        "the repeat does the work: {r}"
    );
    let w = t.k.w.borrow();
    assert_eq!(w.targets(&agent, "account"), vec![other.clone()]);
    assert!(w.holds_at(&other, "flotte:agent", &room));
    assert!(!w.holds_at(&acc, "flotte:agent", &room));
    assert!(!w.objs.contains_key(&acc), "the earlier account is deleted");
    drop(w);
    assert_eq!(open_codes(&acc), 0, "and its code is ended");
    assert_eq!(eid(info(&t.k, &acc)), "agent.not_found");
}

/// The kernel finds one pane object per agent and caller; two the agent registered and the
/// caller reads answer `pane.ambiguous` with their ids. Input checks its length before the pane.
#[test]
fn ambiguous_pane_and_order_of_the_input_checks() {
    let t = T::new();
    let (_, session2, _) = second_agent(&t);
    // a second registration of the builder's account, as only a broken kernel state could make
    t.k.w
        .borrow_mut()
        .link_by("flotte:Session.account", &session2, &t.account, &t.account);
    let tenant_admin = t.k.person("tenant-admin");
    t.k.assign("test:tenantAdmin", &tenant_admin, "root");
    let e = t.k.pane_show(&tenant_admin, &t.account).unwrap_err();
    assert_eq!(error_id(&e), "pane.ambiguous");
    let v: Value = serde_json::from_str(&e).unwrap();
    let objects = v["params"]["objects"].as_str().unwrap();
    assert!(
        objects.contains(&t.session) && objects.contains(&session2),
        "{v}"
    );
    // without the second link: one pane again
    t.k.w
        .borrow_mut()
        .links
        .retain(|l| !(l.from == session2 && l.reference == "flotte:Session.account"));
    ok(t.k.pane_show(&tenant_admin, &t.account));
    // too long goes before the pane and the right
    let long = "x".repeat(1025);
    let stranger = t.k.person("stranger");
    assert_eq!(
        eid(t
            .k
            .pane_keys(&stranger, &t.account, &json!({ "keys": long }))),
        "pane.keys_too_long"
    );
    assert_eq!(
        eid(t
            .k
            .pane_keys(&stranger, &t.account, &json!({ "keys": "ls" }))),
        "pane.no_provider"
    );
}

// ---------------------------------------------------------------------------------------------
// Tokens and deletion of the module's agent accounts (kernel 0.12.7)

/// The module's carrier, as the kernel hands it to an operation.
fn carrier(k: &Kernel) -> Handle<'_> {
    let me = k.w.borrow().carrier.clone();
    Handle {
        w: &k.w,
        me,
        read_only: false,
    }
}

/// `account-info` as the carrier asks it.
fn info(k: &Kernel, account: &str) -> Result<Value, String> {
    carrier(k).account_info(account)
}

/// Whether the audit has a line of this action.
fn audited(k: &Kernel, action: &str) -> bool {
    k.w.borrow()
        .audit
        .iter()
        .any(|l| l["action"] == json!(action))
}

fn audit_count(k: &Kernel, action: &str) -> usize {
    k.w.borrow()
        .audit
        .iter()
        .filter(|l| l["action"] == json!(action))
        .count()
}

/// A second agent `made` with an account the module made (the fleet administrator its sponsor),
/// its code redeemed and its pane registered: (agent, session, account, token).
fn made_agent(t: &T) -> (String, String, String, String) {
    made_agent_named(t, "made")
}

fn made_agent_named(t: &T, name: &str) -> (String, String, String, String) {
    let r = ok(t.k.call(
        &t.admin,
        "addAgent",
        json!({ "fleet": t.fleet, "name": name, "profile": "shell" }),
        Via::Request,
    ));
    let (agent, session) = (s(&r, "agent"), s(&r, "session"));
    let acc = s(
        &ok(t.k.call(
            &t.admin,
            "createAccount",
            json!({ "agent": agent }),
            Via::Request,
        )),
        "account",
    );
    let c = ok(t.k.call(
        &t.admin,
        "issueCode",
        json!({ "agent": agent }),
        Via::Request,
    ));
    let token = s(&ok(t.k.redeem(&s(&c, "code"))), "token");
    ok(register(&t.k, &acc, &session));
    (agent, session, acc, token)
}

/// The kernel's own behaviour, which `issueCode` builds on: a new code ends the open code, but no
/// token; each redemption adds one more. `revoke-tokens` ends the tokens and the open code, and
/// answers how many tokens it ended.
///
/// This checks the simulation only: it is an assumption taken from the kernel's documentation,
/// and only a run against the real kernel shows that the kernel behaves so.
#[test]
fn a_code_alone_ends_no_token() {
    let t = T::new();
    let (_, _, acc, token_a) = made_agent(&t);
    let sys = carrier(&t.k);
    {
        let mut w = t.k.w.borrow_mut();
        w.request = Some((t.admin.clone(), false));
        w.secret_op = true;
    }
    let first = sys.issue_redeem_code(&acc, 60).unwrap();
    let second = sys.issue_redeem_code(&acc, 60).unwrap();
    assert_eq!(
        t.k.token_account(&token_a),
        Some(acc.clone()),
        "a new code leaves the token"
    );
    assert_eq!(
        eid(t.k.redeem(first["secret"].as_str().unwrap())),
        "invitation.revoked",
        "a new code ends the open code"
    );
    let token_b = s(&ok(t.k.redeem(second["secret"].as_str().unwrap())), "token");
    assert_eq!(t.k.token_account(&token_a), Some(acc.clone()));
    assert_eq!(t.k.token_account(&token_b), Some(acc.clone()));
    assert_eq!(info(&t.k, &acc).unwrap()["tokens"], json!(2), "both valid");
    let third = sys.issue_redeem_code(&acc, 60).unwrap();
    assert_eq!(sys.revoke_tokens(&acc).unwrap(), 2);
    assert_eq!(t.k.token_account(&token_a), None);
    assert_eq!(t.k.token_account(&token_b), None);
    assert_eq!(
        eid(t.k.redeem(third["secret"].as_str().unwrap())),
        "invitation.revoked",
        "revoke-tokens ends the open code too"
    );
    let mut w = t.k.w.borrow_mut();
    w.request = None;
    w.secret_op = false;
}

/// `issueCode` ends the account's tokens before it issues the code: the old token answers no
/// more before the new code is redeemed, and after it only the new one is valid.
#[test]
fn issue_code_ends_the_tokens_first() {
    let t = T::new();
    let (agent, _, acc, token_a) = made_agent(&t);
    let c = ok(t.k.call(
        &t.admin,
        "issueCode",
        json!({ "agent": agent }),
        Via::Request,
    ));
    assert_eq!(c["revoked"], json!(1));
    assert_eq!(
        t.k.token_account(&token_a),
        None,
        "ended before the redemption"
    );
    assert_eq!(info(&t.k, &acc).unwrap()["tokens"], json!(0));
    // a second code without a redemption in between ends the first code, and no token
    let c2 = ok(t.k.call(
        &t.admin,
        "issueCode",
        json!({ "agent": agent }),
        Via::Request,
    ));
    assert_eq!(c2["revoked"], json!(0));
    assert_eq!(eid(t.k.redeem(&s(&c, "code"))), "invitation.revoked");
    let token_b = s(&ok(t.k.redeem(&s(&c2, "code"))), "token");
    assert_eq!(t.k.token_account(&token_b), Some(acc.clone()));
    assert_eq!(t.k.token_account(&token_a), None);
    assert_eq!(info(&t.k, &acc).unwrap()["tokens"], json!(1));
    // the answer carries the number only; nothing of it is kept
    assert!(!t.k.dump().to_string().contains(&s(&c2, "code")));
}

/// When the module refuses, no token ends and no code is made; when the kernel refuses the code,
/// it aborts the whole operation, the revocation included: the token stays valid, and no audit
/// line of a revocation is left.
///
/// For the kernel's refusals (a browser session, a switched-off account) this shows only that the
/// module does not catch the error: that nothing of the revocation stays is the simulation's
/// rollback of the whole operation. Whether the real kernel aborts the revocation with it is for
/// the run against the real kernel to show.
#[test]
fn issue_code_refused_leaves_the_token() {
    let t = T::new();
    let (agent, _, acc, token_a) = made_agent(&t);
    let revocations = audit_count(&t.k, "agent.revoke_tokens");
    let still = |why: &str| {
        assert_eq!(t.k.token_account(&token_a), Some(acc.clone()), "{why}");
        assert_eq!(
            audit_count(&t.k, "agent.revoke_tokens"),
            revocations,
            "{why}: no revocation"
        );
    };
    // refused by the module
    assert_eq!(
        eid(t.k.call(
            &t.admin,
            "issueCode",
            json!({ "agent": agent, "force": 1 }),
            Via::Request
        )),
        "flotte.bad_parameters"
    );
    still("bad parameters");
    ok(t.k.call(
        &t.op,
        "startSession",
        json!({ "agent": agent }),
        Via::Request,
    ));
    assert_eq!(
        eid(t.k.call(
            &t.admin,
            "issueCode",
            json!({ "agent": agent }),
            Via::Request
        )),
        "flotte.session_running"
    );
    still("running");
    t.drone_does("start", REF2, None);
    ok(t.k.call(
        &t.op,
        "stopSession",
        json!({ "agent": agent }),
        Via::Request,
    ));
    t.drone_does("stop", "", None);
    // refused by the module: not the sponsor (with the right to read the agent); refused by the
    // kernel: a browser session
    let admin2 = t.k.person("admin-2");
    t.k.assign("flotte:fleetAdmin", &admin2, "flotte");
    for force in [false, true] {
        assert_eq!(
            eid(t.k.call(
                &admin2,
                "issueCode",
                json!({ "agent": agent, "force": force }),
                Via::Request
            )),
            "flotte.not_sponsor"
        );
        still("not the sponsor");
        assert_eq!(
            eid(t.k.call_as(
                &t.admin,
                "issueCode",
                json!({ "agent": agent, "force": force }),
                Via::Request,
                true
            )),
            "agent.token_required"
        );
        still("browser session");
    }
    // a switched-off account
    t.k.switch_off(&acc);
    assert_eq!(
        eid(t.k.call(
            &t.admin,
            "issueCode",
            json!({ "agent": agent, "force": true }),
            Via::Request
        )),
        "agent.inactive"
    );
    assert_eq!(
        audit_count(&t.k, "agent.revoke_tokens"),
        revocations,
        "no revocation"
    );
}

/// Someone who reads the agent but is not the account's sponsor gets no code, and the module ends
/// no token: it checks the sponsor (`account-info`) before `revoke-tokens`. The operation runs here
/// without the simulation's rollback of a failed operation, so what stays is what the module did.
#[test]
fn a_reader_who_is_not_the_sponsor_ends_no_token() {
    let t = T::new();
    let (agent, _, acc, token_a) = made_agent(&t);
    let revocations = audit_count(&t.k, "agent.revoke_tokens");
    let admin2 = t.k.person("admin-2");
    t.k.assign("flotte:fleetAdmin", &admin2, "flotte");
    for who in [&t.op, &admin2] {
        {
            let mut w = t.k.w.borrow_mut();
            w.request = Some((who.clone(), false));
            w.secret_op = true;
        }
        let caller = Handle {
            w: &t.k.w,
            me: who.clone(),
            read_only: false,
        };
        let r = crate::ops::issue_code(
            &caller,
            &carrier(&t.k),
            &json!({ "agent": agent, "force": true }),
        );
        {
            let mut w = t.k.w.borrow_mut();
            w.request = None;
            w.secret_op = false;
        }
        let e = r.expect_err("not the sponsor");
        assert_eq!(error_id(&e), "flotte.not_sponsor");
        assert_eq!(
            serde_json::from_str::<Value>(&e).unwrap()["status"],
            json!(404),
            "a status the kernel passes on"
        );
        assert_eq!(
            t.k.token_account(&token_a),
            Some(acc.clone()),
            "the token stays valid"
        );
        assert_eq!(
            audit_count(&t.k, "agent.revoke_tokens"),
            revocations,
            "no revocation"
        );
    }
    // the sponsor still gets one
    let c = ok(t.k.call(
        &t.admin,
        "issueCode",
        json!({ "agent": agent }),
        Via::Request,
    ));
    assert_eq!(c["revoked"], json!(1));
}

/// `issueCode` for an account a tenant administrator made and `linkAccount` bound: the module
/// says so with its own error, before anything is asked of the kernel that could end a token.
#[test]
fn issue_code_for_a_foreign_account() {
    let t = T::new();
    let revocations = audit_count(&t.k, "agent.revoke_tokens");
    let r = t.k.call(
        &t.admin,
        "issueCode",
        json!({ "agent": t.agent }),
        Via::Request,
    );
    let e = r.expect_err("not the module's account");
    assert_eq!(error_id(&e), "flotte.foreign_account");
    let v: Value = serde_json::from_str(&e).unwrap();
    assert_eq!(v["status"], json!(409));
    assert_eq!(v["params"]["account"], json!(t.account));
    assert_eq!(audit_count(&t.k, "agent.revoke_tokens"), revocations);
}

/// `force` while the agent runs: its token ends at once; the pane stays registered, snapshot and
/// input through the kernel go on.
#[test]
fn issue_code_with_force_ends_the_running_agents_token() {
    let t = T::new();
    let (agent, session, acc, token_a) = made_agent(&t);
    ok(t.k.call(
        &t.op,
        "startSession",
        json!({ "agent": agent }),
        Via::Request,
    ));
    t.drone_does("start", REF2, None);
    let c = ok(t.k.call(
        &t.admin,
        "issueCode",
        json!({ "agent": agent, "force": true }),
        Via::Request,
    ));
    assert_eq!(c["revoked"], json!(1));
    assert_eq!(t.k.token_account(&token_a), None);
    assert_eq!(linked(&t, &session), vec![acc.clone()], "still registered");
    ok(t.k.pane_show(&t.op, &acc));
    ok(t.k.pane_keys(&t.op, &acc, &json!({ "keys": "ls", "enter": true })));
}

/// `removeAgent` deletes an account the module made, after ending its tokens; one a tenant
/// administrator made stays as it is, only unbound. No operation of the module switches an
/// account off.
#[test]
fn remove_agent_deletes_the_modules_account() {
    let t = T::new();
    let (agent, _, acc, token) = made_agent(&t);
    let accounts_room = t.k.w.borrow().objs[&acc].rooms[0].clone();
    ok(t.k.call(
        &t.admin,
        "removeAgent",
        json!({ "agent": agent }),
        Via::Request,
    ));
    {
        let w = t.k.w.borrow();
        assert!(!w.objs.contains_key(&acc));
        assert!(
            !w.objs
                .values()
                .any(|o| o.rooms.contains(&accounts_room) && o.types[0] == "base:AgentAccount"),
            "nothing left in _accounts"
        );
        assert!(w.assignments(&acc).is_empty());
    }
    assert_eq!(eid(info(&t.k, &acc)), "agent.not_found");
    assert_eq!(eid(t.k.get(&t.admin, &acc)), "object.not_found");
    assert_eq!(t.k.token_account(&token), None);
    assert!(audited(&t.k, "agent.revoke_tokens"));
    assert!(!audited(&t.k, "agent.deactivate"));
    // the agent with an account a tenant administrator made: unbound, still active, no profile
    let room = t.agent_room();
    ok(t.k.call(
        &t.admin,
        "removeAgent",
        json!({ "agent": t.agent }),
        Via::Request,
    ));
    let w = t.k.w.borrow();
    assert!(w.objs.contains_key(&t.account));
    assert!(!w.deactivated(&t.account));
    assert!(!w.holds_at(&t.account, "flotte:agent", &room));
}

/// What the overview says of the account of an agent being removed is what is left of it: nothing of
/// a deleted one, a kept one switched off, and one the module did not make as it stands. The
/// schedule keeps it right while the removal waits, also for an agent an earlier version left with
/// the id of its deleted account, and never writes the session, which the drone may hold.
#[test]
fn an_agent_being_removed_names_no_account_that_is_gone() {
    let said = |t: &T, agent: &str| {
        let e = overview_entry(t, &t.admin, agent);
        (e["account"].clone(), e["accountActive"].clone())
    };
    let gone = (Value::Null, Value::Null);
    let remove = |t: &T, agent: &str, how: &str| {
        let p = json!({ "agent": agent, "account": how });
        ok(t.k.call(&t.admin, "removeAgent", p, Via::Request));
    };
    // deleted with the removal
    let t = T::new();
    let (agent, session, acc, _) = made_agent(&t);
    assert_eq!(said(&t, &agent), (json!(acc), json!(true)));
    remove(&t, &agent, "delete");
    assert_eq!(said(&t, &agent), gone);
    assert!(t.k.w.borrow().attr(&session, "accountId").is_null());
    // deleted before the removal, outside the module, on a kernel before 0.13.0-beta.1 (which protects no
    // target of a reference), and no schedule ran in between
    let t = T::new();
    let (agent, _, acc, _) = made_agent(&t);
    t.k.w.borrow_mut().protect = false;
    t.k.delete_as_admin(&acc).unwrap();
    remove(&t, &agent, "delete");
    assert_eq!(said(&t, &agent), gone);
    // kept: switched off, on again, and deleted later
    let t = T::new();
    let (agent, session, acc, _) = made_agent(&t);
    remove(&t, &agent, "keep");
    assert_eq!(said(&t, &agent), (json!(acc), json!(false)));
    let version = t.version(&session);
    assert_eq!(ok(t.k.schedule())["agentsShown"], json!(0), "nothing new");
    t.k.switch_on(&acc);
    assert_eq!(ok(t.k.schedule())["agentsShown"], json!(1));
    assert_eq!(said(&t, &agent), (json!(acc), json!(true)));
    t.k.delete_as_admin(&acc).unwrap();
    assert_eq!(ok(t.k.schedule())["accountsGone"], json!(1));
    assert_eq!(said(&t, &agent), gone);
    assert_eq!(ok(t.k.schedule())["accountsGone"], json!(0), "once");
    assert_eq!(t.version(&session), version, "the session is the drone's");
    // left by an earlier version
    let t = T::new();
    let (agent, session, acc, _) = made_agent(&t);
    remove(&t, &agent, "delete");
    t.set(&agent, json!({ "accountActive": true }));
    t.set(&session, json!({ "accountId": acc }));
    ok(t.k.schedule());
    assert_eq!(said(&t, &agent), gone);
    // one a tenant administrator made stays as it is, on or off, also when the carrier does not
    // see it
    for off in [false, true] {
        let t = T::new();
        if off {
            t.k.switch_off(&t.account);
        }
        remove(&t, &t.agent, "delete");
        let stays = (json!(t.account), json!(!off));
        assert_eq!(said(&t, &t.agent), stays);
        t.k.w.borrow_mut().unseen.insert(t.account.clone());
        ok(t.k.schedule());
        assert_eq!(said(&t, &t.agent), stays);
    }
}

/// While the drone holds the session for the removal, the schedule still says at the agent what
/// became of its account: it neither locks the session nor writes it, and the drone goes on.
#[test]
fn the_schedule_and_the_drones_lock_on_a_removal_never_meet() {
    let t = T::new();
    let (agent, session, acc, _) = made_agent(&t);
    let p = json!({ "agent": agent, "account": "keep" });
    ok(t.k.call(&t.admin, "removeAgent", p, Via::Request));
    let active = || t.k.w.borrow().attr(&agent, "accountActive");
    let (lock, held) = lock_wipe(&t.k, &t.drone).unwrap();
    assert_eq!(held, session);
    let version = t.version(&session);
    let before = t.k.w.borrow().tx_locks.len();
    let run = |what: &str| {
        let r = ok(t.k.schedule());
        (r["deferred"].clone(), r["failed"].clone(), r[what].clone())
    };
    t.k.switch_on(&acc);
    assert_eq!(run("agentsShown"), (json!(0), json!(0), json!(1)));
    assert_eq!(active(), json!(true));
    // the session as it is when the transaction runs, not as the run found it: here its id of
    // the account went in between, and nothing is written of an account nobody names
    t.k.switch_off(&acc);
    t.k.w.borrow_mut().meanwhile = Some((
        session.clone(),
        "flotte:Session",
        json!({ "accountId": null }),
    ));
    assert_eq!(run("agentsShown"), (json!(0), json!(0), json!(0)));
    assert_eq!(active(), json!(true));
    t.k.w
        .borrow_mut()
        .objs
        .get_mut(&session)
        .unwrap()
        .attrs
        .insert("accountId".into(), json!(acc));
    t.k.delete_as_admin(&acc).unwrap();
    assert_eq!(run("accountsGone"), (json!(0), json!(0), json!(1)));
    assert!(active().is_null());
    assert_eq!(
        t.k.w.borrow().tx_locks[before..],
        [[agent.clone()], [agent.clone()], [agent.clone()]],
        "the session stays free for the drone"
    );
    // one write came from the test itself
    assert_eq!(t.version(&session), version + 1);
    ok(report_wipe(&t.k, &t.drone, &lock, &session));
    // a removal whose session lacks its part is still written there
    let t = T::new();
    let p = json!({ "agent": t.agent });
    ok(t.k.call(&t.admin, "removeAgent", p, Via::Request));
    {
        let mut w = t.k.w.borrow_mut();
        let o = w.objs.get_mut(&t.session).unwrap();
        o.parts.remove("flotte:WipeJob");
        o.types.retain(|x| x != "flotte:WipeJob");
    }
    assert_eq!(ok(t.k.schedule())["wipesAdded"], json!(1));
}

/// An agent account below `flotte` that the module did not make is never deleted by the module,
/// even where the carrier's right would reach it: here one a tenant administrator placed in the
/// room `_accounts` of a fleet made in this run. The carrier's `account-info` answers
/// `agent.not_found` for it, and nothing is deleted.
///
/// The simulation does not read the carrier's profile `system` when it deletes an account: it
/// lets the carrier delete anywhere below `flotte`. So the counter-check below does not show that
/// the right reaches into an `_accounts` room made at run time; only a run against the real
/// kernel shows that.
#[test]
fn the_module_deletes_only_its_own_accounts() {
    let t = T::new();
    let accounts =
        t.k.w
            .borrow()
            .attr(&t.fleet, "accountsRoom")
            .as_str()
            .expect("the fleet's _accounts")
            .to_string();
    let r = ok(t.k.call(
        &t.admin,
        "addAgent",
        json!({ "fleet": t.fleet, "name": "placed", "profile": "shell" }),
        Via::Request,
    ));
    let agent = s(&r, "agent");
    // a tenant administrator's account placed in the fleet's room, bound with linkAccount
    let placed = t.k.agent_account("placed");
    t.k.w.borrow_mut().objs.get_mut(&placed).unwrap().rooms = vec![accounts];
    assert_eq!(eid(info(&t.k, &placed)), "agent.not_found");
    ok(t.k.call(
        &t.admin,
        "linkAccount",
        json!({ "agent": agent, "account": placed }),
        Via::Request,
    ));
    ok(t.k.call(
        &t.admin,
        "removeAgent",
        json!({ "agent": agent }),
        Via::Request,
    ));
    let w = t.k.w.borrow();
    assert!(w.objs.contains_key(&placed), "not the module's: it stays");
    assert!(!w.deactivated(&placed));
    drop(w);
    // the counter-check in the same fresh fleet: an account the module made there is deleted
    let (agent, _, acc, _) = made_agent(&t);
    ok(t.k.call(
        &t.admin,
        "removeAgent",
        json!({ "agent": agent }),
        Via::Request,
    ));
    assert_eq!(eid(info(&t.k, &acc)), "agent.not_found");
    assert!(!t.k.w.borrow().objs.contains_key(&acc));
}

/// An account of the module that holds an assignment outside the module's rooms (its sponsor
/// gave it one) cannot be deleted by the carrier: `removeAgent` fails as a whole with
/// `flotte.account_not_deleted` (the kernel's refusal in `params.kernelError`), and nothing is
/// changed. Once that assignment is gone, it runs.
///
/// Against the simulation only: that nothing stays is its rollback of the failed operation, and
/// it knows assignments outside the module's rooms, no memberships. That the real kernel refuses
/// the deletion for both and aborts the whole operation is for the run against it to show.
#[test]
fn remove_agent_fails_as_a_whole_when_the_account_cannot_be_deleted() {
    let t = T::new();
    let (agent, session, acc, token) = made_agent(&t);
    let outside = t.k.assign("test:accountReader", &acc, "root");
    let room = t.k.w.borrow().objs[&session].rooms[0].clone();
    let e =
        t.k.call(
            &t.admin,
            "removeAgent",
            json!({ "agent": agent }),
            Via::Request,
        )
        .expect_err("the account cannot be deleted");
    assert_eq!(error_id(&e), "flotte.account_not_deleted");
    let v: Value = serde_json::from_str(&e).unwrap();
    assert_eq!(v["status"], json!(409));
    assert_eq!(v["params"]["kernelError"], json!("rights.denied"));
    assert_eq!(v["params"]["account"], json!(acc));
    // a missing right of the caller's own stays `rights.denied`, told apart from the above
    assert_eq!(
        eid(t.k.call(
            &t.op,
            "removeAgent",
            json!({ "agent": agent }),
            Via::Request
        )),
        "rights.denied"
    );
    {
        let w = t.k.w.borrow();
        assert_eq!(w.attr(&agent, "state"), json!("active"));
        assert_eq!(w.targets(&agent, "account"), vec![acc.clone()]);
        assert!(w.holds_at(&acc, "flotte:agent", &room));
        assert_eq!(linked(&t, &session), vec![acc.clone()]);
        assert!(w.objs.contains_key(&acc));
    }
    assert_eq!(
        t.k.token_account(&token),
        Some(acc.clone()),
        "the token is not ended"
    );
    let mut w = t.k.w.borrow_mut();
    w.objs.remove(&outside);
    w.links.retain(|l| l.from != outside);
    drop(w);
    ok(t.k.call(
        &t.admin,
        "removeAgent",
        json!({ "agent": agent }),
        Via::Request,
    ));
    assert!(!t.k.w.borrow().objs.contains_key(&acc));
}

/// An account of the module deleted outside the module (by a tenant administrator, on a kernel before
/// 0.13.0-beta.1, which protects no target of a reference): the agent has
/// no account then; `issueCode` says so, the pane route finds nothing, `createAccount` makes a new
/// one over the old ids, and `removeAgent` runs without one.
#[test]
fn an_account_deleted_outside_the_module() {
    let t = T::new();
    t.k.w.borrow_mut().protect = false;
    let (agent, session, acc, token) = made_agent(&t);
    let v = t.version(&agent);
    t.k.delete_as_admin(&acc).unwrap();
    assert_eq!(t.k.token_account(&token), None);
    {
        let w = t.k.w.borrow();
        assert!(w.targets(&agent, "account").is_empty());
        assert!(w.targets(&session, "account").is_empty());
        assert_eq!(
            w.attr(&session, "accountId"),
            json!(acc),
            "the old id stays"
        );
    }
    assert!(t.version(&agent) > v, "the agent has a new version");
    assert_eq!(
        eid(t.k.call(
            &t.admin,
            "issueCode",
            json!({ "agent": agent }),
            Via::Request
        )),
        "flotte.no_account"
    );
    assert_eq!(eid(t.k.pane_show(&t.op, &acc)), "pane.no_provider");
    let view = ok(t.k.call(&t.admin, "overview", json!({}), Via::Request));
    let entry = view["fleets"][0]["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == json!(agent))
        .cloned()
        .unwrap();
    assert!(entry["accountInfo"].is_null(), "{entry}");
    // the schedule forgets the old id: the overview no longer shows the account as the agent's
    let r = ok(t.k.schedule());
    assert_eq!(r["accountsGone"], json!(1));
    {
        let w = t.k.w.borrow();
        assert!(w.attr(&session, "accountId").is_null(), "the copy goes");
        assert!(w.attr(&agent, "accountAssignment").is_null());
    }
    assert_eq!(ok(t.k.schedule())["accountsGone"], json!(0), "once");
    let entry = overview_entry(&t, &t.admin, &agent);
    assert!(entry["account"].is_null(), "{entry}");
    assert_eq!(entry["registered"], json!(false), "{entry}");
    let fresh = s(
        &ok(t.k.call(
            &t.admin,
            "createAccount",
            json!({ "agent": agent }),
            Via::Request,
        )),
        "account",
    );
    assert_ne!(fresh, acc);
    {
        let w = t.k.w.borrow();
        let room = w.objs[&session].rooms[0].clone();
        assert_eq!(w.attr(&session, "accountId"), json!(fresh));
        let asg = w.attr(&agent, "accountAssignment");
        assert!(w.holds_at(&fresh, "flotte:agent", &room));
        assert!(w.objs.contains_key(asg.as_str().unwrap()));
    }
    // and once more without an account at all
    t.k.delete_as_admin(&fresh).unwrap();
    ok(t.k.call(
        &t.admin,
        "removeAgent",
        json!({ "agent": agent }),
        Via::Request,
    ));
}

/// Someone's delete lock on an assignment that ends with the account, or with the agent's room, is
/// a refusal of a moment: `lock.held` as it is, and nothing changed. Once released, it runs.
#[test]
fn a_delete_lock_puts_the_removal_off() {
    let t = T::new();
    let (agent, session, acc, token) = made_agent(&t);
    let outside = t.k.assign("flotte:viewer", &acc, &t.fleet_room);
    let hold = |id: &str| t.k.w.borrow_mut().delete_locks = [id.to_string()].into();
    let remove = || {
        let agent = json!({ "agent": agent });
        t.k.call(&t.admin, "removeAgent", agent, Via::Request)
    };
    hold(&outside);
    let e = remove().unwrap_err();
    assert_eq!(
        (error_id(&e).as_str(), params(&e)["mode"].clone()),
        ("lock.held", json!("delete"))
    );
    assert_eq!(t.k.token_account(&token), Some(acc.clone()));
    assert!(!t.k.w.borrow().is(&session, WIPE));
    t.k.w.borrow_mut().delete_locks.clear();
    ok(remove());
    assert!(!t.k.w.borrow().objs.contains_key(&acc));
    // the report of the removal: the room ends an assignment somebody made by hand
    let room = t.k.w.borrow().objs[&session].rooms[0].clone();
    let by_hand = t.k.assign("flotte:paneViewer", &t.op, &room);
    let (lock, due) = lock_wipe(&t.k, &t.drone).unwrap();
    assert_eq!(due, session);
    hold(&by_hand);
    let report = || report_wipe(&t.k, &t.drone, &lock, &session);
    assert_eq!(eid(report()), "lock.held");
    assert!(t.k.w.borrow().objs.contains_key(&session));
    t.k.w.borrow_mut().delete_locks.clear();
    ok(report());
    assert!(!t.k.w.borrow().objs.contains_key(&by_hand));
}

/// The references an order names that hold what it deletes, as (type and end, object, target).
fn held_by(e: &str) -> Vec<(String, String, String)> {
    let ids = [
        "object.referenced",
        "flotte.account_referenced",
        "flotte.agent_referenced",
    ];
    assert!(ids.contains(&error_id(e).as_str()), "{e}");
    let of = |r: &Value| {
        let end = format!("{}.{}", s(r, "type"), s(r, "field"));
        (end, s(r, "object"), s(r, "target"))
    };
    let list = params(e)["blockers"].clone();
    list.as_array().unwrap().iter().map(of).collect()
}

/// Where references protect their target, the kernel asks at the end of the order, after the
/// module's code: what the code ends, before or after the deletion, and what goes with the target
/// does not count, and the code cannot catch the refusal.
#[test]
fn references_are_checked_at_the_end_of_an_order() {
    let t = T::new();
    let (agent, session, acc, _) = made_agent(&t);
    t.k.w.borrow_mut().protect = true;
    let by = |id: &str, r: &str| (format!("flotte:{r}.account"), id.to_string(), acc.clone());
    let delete = json!([{ "op": "delete", "id": acc }]);
    let e = t.k.module_code(&t.admin, |_, s| {
        s.order(&delete).expect("the order itself is taken");
        Ok(Value::Null)
    });
    let held = held_by(&e.unwrap_err());
    assert_eq!(held.len(), 2, "{held:?}");
    assert!(held.contains(&by(&agent, "Agent")) && held.contains(&by(&session, "Session")));
    assert!(t.k.w.borrow().objs.contains_key(&acc), "nothing changed");
    ok(t.k.module_code(&t.admin, |_, s| {
        s.order(&delete)?;
        s.order(&json!([
            { "op": "unlink", "id": agent, "end": "account" },
            { "op": "unlink", "id": session, "end": "account" },
        ]))
    }));
    assert!(!t.k.w.borrow().objs.contains_key(&acc));
    // the target first, then what points to it: both go
    let (agent, session, _, _) = made_agent_named(&t, "both");
    let screen = t.k.w.borrow().targets(&session, "screen").remove(0);
    ok(t.k.module_code(&t.admin, |_, s| {
        s.order(&json!([
            { "op": "delete", "id": agent },
            { "op": "delete", "id": session },
            { "op": "delete", "id": screen },
        ]))
    }));
    // outside the module: the account of a bound drone and of a bound agent
    let held = held_by(&t.k.delete_as_admin(&t.drone).unwrap_err());
    let fleet = (
        "flotte:Fleet.drone".into(),
        t.fleet.clone(),
        t.drone.clone(),
    );
    assert_eq!(held, [fleet]);
    assert_eq!(
        held_by(&t.k.delete_as_admin(&t.account).unwrap_err()).len(),
        2
    );
}

/// Where references protect their target: `removeAgent` and `reportWipe` hold themselves up
/// nowhere; an object of someone else that points to the account, or to the agent, makes them fail
/// as a whole: the module asks for the first beforehand, for the second the kernel refuses the report.
#[test]
fn someone_elses_reference_stops_the_removal() {
    let t = T::new();
    let (agent, session, acc, token) = made_agent(&t);
    t.k.assign("tasks:reader", &t.admin, "root");
    t.k.w.borrow_mut().protect = true;
    // a task someone attached elsewhere, assigned to the agent's account
    let elsewhere = {
        let mut w = t.k.w.borrow_mut();
        let root = w.root.clone();
        let id = w.add("tasks:Task", json!({ "subject": "theirs" }), &[&root]);
        w.link("tasks:Task.assignees", &id, &acc);
        id
    };
    let remove = || {
        let agent = json!({ "agent": agent });
        t.k.call(&t.admin, "removeAgent", agent, Via::Request)
    };
    let held = held_by(&remove().unwrap_err());
    assert_eq!(
        held,
        [(
            "tasks:Task.assignees".into(),
            elsewhere.clone(),
            acc.clone()
        )]
    );
    assert_eq!(t.k.token_account(&token), Some(acc.clone()));
    assert!(!t.k.w.borrow().is(&session, WIPE));
    t.k.w.borrow_mut().links.retain(|l| l.from != elsewhere);
    ok(remove());
    assert!(!t.k.w.borrow().objs.contains_key(&acc));
    // the same at the end of the removal
    t.k.w
        .borrow_mut()
        .link("tasks:Task.concerns", &elsewhere, &agent);
    let (lock, due) = lock_wipe(&t.k, &t.drone).unwrap();
    assert_eq!(due, session);
    let report = || report_wipe(&t.k, &t.drone, &lock, &session);
    // the drone does not read that task
    let e = report().unwrap_err();
    assert!(held_by(&e).is_empty());
    assert_eq!(params(&e)["more_hidden"], json!(true));
    assert!(t.k.w.borrow().objs.contains_key(&agent));
    t.k.w.borrow_mut().links.retain(|l| l.from != elsewhere);
    ok(report());
    assert!(!t.k.w.borrow().objs.contains_key(&agent));
}

/// `deactivate-account` as the kernel has it: for the carrier, for accounts of the module only; the
/// tokens stop working but do not end, and an account that is off already keeps who did it.
#[test]
fn the_carrier_switches_only_the_modules_accounts_off() {
    let t = T::new();
    let (_, _, acc, token) = made_agent(&t);
    let off = |as_caller: bool, account: &str| {
        t.k.module_code(&t.admin, |c, s| {
            let h = if as_caller { c } else { s };
            h.deactivate_account(account).map(|()| Value::Null)
        })
    };
    assert_eq!(eid(off(true, &acc)), "module.not_carrier");
    assert_eq!(eid(off(false, &t.account)), "agent.not_found");
    assert!(!t.k.w.borrow().deactivated(&t.account));
    ok(off(false, &acc));
    assert_eq!(t.k.token_account(&token), None);
    assert_eq!(t.k.w.borrow().attr(&acc, "deactivatedBy"), json!("module"));
    t.k.switch_on(&acc);
    assert_eq!(t.k.token_account(&token), Some(acc.clone()), "not ended");
    t.k.switch_off(&acc);
    ok(off(false, &acc));
    assert_eq!(t.k.w.borrow().attr(&acc, "deactivatedBy"), json!("admin"));
}

/// `linkAccount` deletes an earlier account of the module once the new one is bound; when that
/// deletion fails, the whole operation is aborted: the old account active, bound and registered,
/// the new one without the profile. As above, the abort is the simulation's rollback here.
#[test]
fn link_account_deletes_the_earlier_modules_account() {
    let t = T::new();
    let (agent, session, acc, token) = made_agent(&t);
    let room = t.k.w.borrow().objs[&session].rooms[0].clone();
    let other = t.k.agent_account("replacement");
    let outside = t.k.assign("test:accountReader", &acc, "root");
    assert_eq!(
        eid(t.k.call(
            &t.admin,
            "linkAccount",
            json!({ "agent": agent, "account": other }),
            Via::Request
        )),
        "flotte.account_not_deleted"
    );
    {
        let w = t.k.w.borrow();
        assert_eq!(w.targets(&agent, "account"), vec![acc.clone()]);
        assert!(w.holds_at(&acc, "flotte:agent", &room));
        assert!(!w.holds_at(&other, "flotte:agent", &room));
        assert!(!w.deactivated(&acc));
        assert_eq!(linked(&t, &session), vec![acc.clone()]);
    }
    assert_eq!(t.k.token_account(&token), Some(acc.clone()));
    {
        let mut w = t.k.w.borrow_mut();
        w.objs.remove(&outside);
        w.links.retain(|l| l.from != outside);
    }
    ok(t.k.call(
        &t.admin,
        "linkAccount",
        json!({ "agent": agent, "account": other }),
        Via::Request,
    ));
    assert_eq!(eid(info(&t.k, &acc)), "agent.not_found");
    assert_eq!(t.k.token_account(&token), None);
    assert!(t.k.w.borrow().holds_at(&other, "flotte:agent", &room));
}

/// What an account may still do: whether a valid token names it, whether it is on, and the module's
/// profile at a room.
fn powers(t: &T, acc: &str, token: &str, room: &str) -> (bool, bool, bool) {
    let w = t.k.w.borrow();
    (
        w.token_account(token).is_some(),
        !w.deactivated(acc),
        w.holds_at(acc, "flotte:agent", room),
    )
}

/// `account: "keep"`: the module's account stays, switched off, and all its tokens and the open code
/// end in the same operation, so that not even switching it on again gives anyone access. It works
/// the same whether references protect their target or not, and whatever points to the account
/// outside the module still does.
#[test]
fn remove_agent_can_keep_the_account_switched_off() {
    for protect in [false, true] {
        let t = T::new();
        let (agent, session, acc, token) = made_agent(&t);
        let room = t.k.w.borrow().objs[&session].rooms[0].clone();
        // beside the valid token, a code not yet redeemed
        let open = {
            let mut w = t.k.w.borrow_mut();
            let expires = w.clock + 60_000;
            let code = crate::sim::Code {
                account: acc.clone(),
                expires,
                used: false,
                ended: false,
            };
            w.codes.insert(crate::sim::hash("inv_open"), code);
            "inv_open"
        };
        assert_eq!(powers(&t, &acc, &token, &room), (true, true, true));
        let task = {
            let mut w = t.k.w.borrow_mut();
            w.protect = protect;
            let root = w.root.clone();
            let id = w.add("tasks:Task", json!({ "subject": "theirs" }), &[&root]);
            w.link("tasks:Task.assignees", &id, &acc);
            id
        };
        // an assignment outside the module's rooms, which stops the deletion, does not stop this
        t.k.assign("test:accountReader", &acc, "root");
        let r = ok(t.k.call(
            &t.admin,
            "removeAgent",
            json!({ "agent": agent, "account": "keep" }),
            Via::Request,
        ));
        assert_eq!(
            (&r["accountKept"], &r["foreignAccount"], &r["state"]),
            (&json!(acc), &Value::Null, &json!("wiping"))
        );
        assert_eq!(r["foreignAssignments"], json!([]));
        assert_eq!(r["moreForeignAssignments"], json!(false));
        assert_eq!(powers(&t, &acc, &token, &room), (false, false, false));
        assert_eq!(eid(t.k.redeem(open)), "invitation.revoked");
        let i = ok(info(&t.k, &acc));
        assert_eq!((&i["active"], &i["tokens"]), (&json!(false), &json!(0)));
        {
            let w = t.k.w.borrow();
            assert!(w.targets(&agent, "account").is_empty());
            assert!(w.targets(&session, "account").is_empty());
            assert_eq!(w.targets(&task, "assignees"), vec![acc.clone()]);
            assert_eq!(w.attr(&agent, "state"), json!("removing"));
            assert_eq!(w.attr(&acc, "deactivatedBy"), json!("module"));
        }
        // switched on again by an administrator: no token and no right came back
        t.k.switch_on(&acc);
        assert_eq!(powers(&t, &acc, &token, &room), (false, true, false));
        t.k.switch_off(&acc);
        // the removal ends as any other, and the account stays
        let (lock, _) = lock_wipe(&t.k, &t.drone).unwrap();
        ok(report_wipe(&t.k, &t.drone, &lock, &session));
        let w = t.k.w.borrow();
        assert!(!w.objs.contains_key(&agent) && w.objs.contains_key(&acc));
    }
}

/// The tokens end and the account goes off together or not at all: when either fails, nothing of
/// the removal stays. A value the parameter does not know changes nothing either.
#[test]
fn keeping_an_account_is_all_or_nothing() {
    let t = T::new();
    let (agent, session, acc, token) = made_agent(&t);
    let room = t.k.w.borrow().objs[&session].rooms[0].clone();
    let remove = |account: Value| {
        let p = json!({ "agent": agent, "account": account });
        eid(t.k.call(&t.admin, "removeAgent", p, Via::Request))
    };
    let unchanged = || {
        assert_eq!(powers(&t, &acc, &token, &room), (true, true, true));
        assert!(!t.k.w.borrow().is(&session, WIPE));
    };
    t.k.w.borrow_mut().fail_deactivate = true;
    assert_eq!(remove(json!("keep")), "kernel.unavailable");
    unchanged();
    t.k.w.borrow_mut().fail_deactivate = false;
    t.k.w.borrow_mut().fail_revoke = true;
    assert_eq!(remove(json!("keep")), "kernel.unavailable");
    unchanged();
    t.k.w.borrow_mut().fail_revoke = false;
    for bad in [json!("off"), json!("Keep"), json!(true), json!("")] {
        assert_eq!(remove(bad), "flotte.bad_parameters");
        unchanged();
    }
    let other = t.k.agent_account("other");
    let p = json!({ "agent": agent, "account": other, "oldAccount": "off" });
    let e = t.k.call(&t.admin, "linkAccount", p, Via::Request);
    assert_eq!(eid(e), "flotte.bad_parameters");
    unchanged();
    // the default, given by its name
    let p = json!({ "agent": agent, "account": "delete" });
    let r = ok(t.k.call(&t.admin, "removeAgent", p, Via::Request));
    assert_eq!(r["accountKept"], Value::Null);
    assert!(r.get("foreignAssignments").is_none());
    assert!(!t.k.w.borrow().objs.contains_key(&acc));
}

/// `keep` changes nothing for an account the module did not make: it is unbound, and neither
/// deleted nor switched off, and none of its tokens ends. The same in `linkAccount`.
#[test]
fn keep_leaves_a_foreign_account_alone() {
    for link in [false, true] {
        for foreign in [false, true] {
            let t = T::new();
            let acc = if foreign {
                let acc = t.k.module_agent_account("theirs", "other", &t.admin);
                ok(t.k.call(
                    &t.admin,
                    "linkAccount",
                    json!({ "agent": t.agent, "account": acc }),
                    Via::Request,
                ));
                acc
            } else {
                t.account.clone()
            };
            let audit = t.k.w.borrow().audit.len();
            let (op, p) = if link {
                let new = t.k.agent_account("new");
                let p = json!({ "agent": t.agent, "account": new, "oldAccount": "keep" });
                ("linkAccount", p)
            } else {
                let p = json!({ "agent": t.agent, "account": "keep" });
                ("removeAgent", p)
            };
            let r = ok(t.k.call(&t.admin, op, p, Via::Request));
            assert_eq!(r["accountKept"], Value::Null, "{op}");
            if link {
                assert_eq!(r["replaced"], json!(acc));
            } else {
                assert_eq!(r["foreignAccount"].is_null(), !foreign);
            }
            let w = t.k.w.borrow();
            assert!(w.objs.contains_key(&acc) && !w.deactivated(&acc), "{op}");
            assert!(w.targets(&t.agent, "account") != vec![acc.clone()]);
            assert!(!w.audit[audit..].iter().any(|l| l["target"] == json!(acc)));
        }
    }
}

/// An assignment somebody made for the kept account at the agent's room stays and later stops the
/// deletion of the room. The answer names it to whoever reads it; everyone else learns only that
/// there is one. Assignments of others, elsewhere or of the module's profiles are not told.
#[test]
fn a_kept_account_names_only_the_assignments_the_caller_reads() {
    for reads in [false, true] {
        let t = T::new();
        let (agent, session, acc, _) = made_agent(&t);
        let room = t.k.w.borrow().objs[&session].rooms[0].clone();
        if reads {
            t.k.assign("test:assignmentReader", &t.admin, "root");
        }
        let by_hand = t.k.assign("test:tenantAdmin", &acc, &room);
        t.k.assign("flotte:paneViewer", &acc, &room);
        t.k.assign("test:accountReader", &acc, &t.fleet_room);
        let p = json!({ "agent": agent, "account": "keep" });
        let r = ok(t.k.call(&t.admin, "removeAgent", p, Via::Request));
        let named = json!([{ "assignment": by_hand, "profile": "test:tenantAdmin" }]);
        let want = if reads { named } else { json!([]) };
        assert_eq!(r["foreignAssignments"], want);
        assert_eq!(r["moreForeignAssignments"], json!(!reads));
        if !reads {
            assert!(!r.to_string().contains(&by_hand), "{r}");
        }
        let (lock, _) = lock_wipe(&t.k, &t.drone).unwrap();
        let report = || report_wipe(&t.k, &t.drone, &lock, &session);
        assert_eq!(eid(report()), "grant.beyond_own");
        t.k.unassign(&by_hand);
        ok(report());
    }
    // one of somebody else at the same room is not the account's
    let t = T::new();
    let (agent, session, _, _) = made_agent(&t);
    let room = t.k.w.borrow().objs[&session].rooms[0].clone();
    t.k.assign("test:accountReader", &t.op, &room);
    let p = json!({ "agent": agent, "account": "keep" });
    let r = ok(t.k.call(&t.admin, "removeAgent", p, Via::Request));
    assert_eq!(r["moreForeignAssignments"], json!(false));
}

/// What the account still holds is looked up after it was kept: when that fails, the removal goes on
/// and the answer says that there may be more.
#[test]
fn a_failed_look_at_the_assignments_stops_no_removal() {
    for list in [false, true] {
        let t = T::new();
        let (agent, session, acc, token) = made_agent(&t);
        let room = t.k.w.borrow().objs[&session].rooms[0].clone();
        t.k.assign("test:assignmentReader", &t.admin, "root");
        let by_hand = t.k.assign("test:tenantAdmin", &acc, &room);
        let what = if list {
            "all of base:Assignment".into()
        } else {
            by_hand
        };
        t.k.w
            .borrow_mut()
            .unreadable
            .insert(what, "db.trouble".into());
        let p = json!({ "agent": agent, "account": "keep" });
        let r = ok(t.k.call(&t.admin, "removeAgent", p, Via::Request));
        assert_eq!(r["accountKept"], json!(acc), "{list}");
        assert_eq!(r["foreignAssignments"], json!([]));
        assert_eq!(r["moreForeignAssignments"], json!(true));
        assert!(!powers(&t, &acc, &token, &room).0);
    }
}

/// `linkAccount` with `oldAccount: "keep"`: the new account is bound, the module's earlier one is
/// switched off with its tokens ended, and what it holds at the agent's room is told.
#[test]
fn link_account_can_keep_the_earlier_account_switched_off() {
    let t = T::new();
    let (agent, session, acc, token) = made_agent(&t);
    let room = t.k.w.borrow().objs[&session].rooms[0].clone();
    t.k.w.borrow_mut().protect = true;
    let other = t.k.agent_account("replacement");
    // these stop the deletion of the account
    t.k.assign("test:accountReader", &acc, "root");
    t.k.assign("test:accountReader", &acc, &room);
    let link = |old: Value| {
        let p = json!({ "agent": agent, "account": other, "oldAccount": old });
        t.k.call(&t.admin, "linkAccount", p, Via::Request)
    };
    assert_eq!(eid(link(Value::Null)), "flotte.account_not_deleted");
    assert_eq!(powers(&t, &acc, &token, &room), (true, true, true));
    let r = ok(link(json!("keep")));
    assert_eq!(
        (&r["replaced"], &r["accountKept"]),
        (&json!(acc), &json!(acc))
    );
    assert_eq!(r["moreForeignAssignments"], json!(true));
    assert_eq!(powers(&t, &acc, &token, &room), (false, false, false));
    {
        let w = t.k.w.borrow();
        assert_eq!(w.targets(&agent, "account"), vec![other.clone()]);
        assert!(w.targets(&session, "account").is_empty());
        assert!(w.holds_at(&other, "flotte:agent", &room) && !w.deactivated(&other));
    }
    // the kept one cannot be bound again, and binding the same account once more keeps nothing
    let p = json!({ "agent": agent, "account": acc });
    let e = t.k.call(&t.admin, "linkAccount", p, Via::Request);
    assert_eq!(eid(e), "flotte.bad_account");
    let r = ok(link(json!("keep")));
    assert_eq!(
        (&r["unchanged"], &r["accountKept"]),
        (&json!(true), &Value::Null)
    );
    assert!(!t.k.w.borrow().deactivated(&other));
}

/// Another module does not let the account go. A refusal by its hook on the deletion becomes
/// `flotte.account_not_deleted` with its error id and the way out; one judged only at the end of the
/// order (the minimum of a reference, say) reaches the caller as it is, since no code of this module
/// runs any more. Either way nothing is changed, `keep` goes through, and the refusal does not touch
/// the end of the removal, which deletes no account.
#[test]
fn another_module_refuses_the_deletion() {
    let own = json!({ "error_id": "other.account_bound", "status": 409, "description": "bound", "params": {} });
    let ends = json!({ "error_id": "integrity.violated", "status": 409, "description": "end state",
        "params": { "violations": [{ "error_id": "cardinality.violated", "reference": "other:Member.account" }] } });
    for (at_end, refusal) in [(false, &own), (true, &own), (true, &ends)] {
        let t = T::new();
        let (agent, session, acc, token) = made_agent(&t);
        let room = t.k.w.borrow().objs[&session].rooms[0].clone();
        let other = t.k.agent_account("replacement");
        {
            let mut w = t.k.w.borrow_mut();
            let at = if at_end {
                &mut w.refused_at_end
            } else {
                &mut w.refused_before
            };
            at.insert(acc.clone(), refusal.to_string());
        }
        for (op, p) in [
            ("removeAgent", json!({ "agent": agent })),
            ("linkAccount", json!({ "agent": agent, "account": other })),
        ] {
            let e = t.k.call(&t.admin, op, p, Via::Request).unwrap_err();
            let v: Value = serde_json::from_str(&e).unwrap();
            if at_end {
                assert_eq!(&v, refusal, "{op}");
            } else {
                assert_eq!(v["error_id"], json!("flotte.account_not_deleted"));
                assert_eq!(v["params"]["kernelError"], json!("other.account_bound"));
                assert!(s(&v, "hint").contains("another module may refuse"));
                assert!(s(&v, "hint").contains("`account: \"keep\"` for removeAgent"));
            }
            let w = t.k.w.borrow();
            assert_eq!(w.targets(&agent, "account"), vec![acc.clone()], "{op}");
            assert_eq!(w.attr(&agent, "state"), json!("active"));
            assert!(!w.is(&session, WIPE) && !w.holds_at(&other, "flotte:agent", &room));
            drop(w);
            assert_eq!(powers(&t, &acc, &token, &room), (true, true, true), "{op}");
        }
        let p = json!({ "agent": agent, "account": "keep" });
        let r = ok(t.k.call(&t.admin, "removeAgent", p, Via::Request));
        assert_eq!(r["accountKept"], json!(acc));
        let (lock, _) = lock_wipe(&t.k, &t.drone).unwrap();
        ok(report_wipe(&t.k, &t.drone, &lock, &session));
        let w = t.k.w.borrow();
        assert!(!w.objs.contains_key(&agent) && w.deactivated(&acc));
    }
}

/// A kept account counts against its sponsor's 20 until somebody deletes it.
#[test]
fn a_kept_account_counts_against_the_limit() {
    let t = T::new();
    let (agent, _, acc, _) = made_agent(&t);
    let count = || {
        let w = t.k.w.borrow();
        let sponsor = json!(t.admin);
        w.objs
            .iter()
            .filter(|(id, o)| w.module_agent(id) && o.attrs.get("sponsor") == Some(&sponsor))
            .count()
    };
    let before = count();
    let p = json!({ "agent": agent, "account": "keep" });
    ok(t.k.call(&t.admin, "removeAgent", p, Via::Request));
    assert_eq!(count(), before);
    t.k.delete_as_admin(&acc).unwrap();
    assert_eq!(count(), before - 1);
}

/// `linkAccount` over an earlier account the module did not make (a tenant administrator made it
/// and it was linked before): that account is only unbound, never deleted, and none of its tokens
/// ends.
#[test]
fn link_account_leaves_a_foreign_earlier_account_standing() {
    let t = T::new();
    let room = t.agent_room();
    // a token of that account, as a tenant administrator's invitation would have given it
    let token = "i3cm_foreign-account-token".to_string();
    {
        let mut w = t.k.w.borrow_mut();
        let expires = w.clock + 86_400_000;
        w.tokens.insert(
            crate::sim::hash(&token),
            crate::sim::Token {
                account: t.account.clone(),
                expires,
                revoked: false,
            },
        );
    }
    let revoked_before: Vec<Value> = t.k.w.borrow().audit.clone();
    let other = t.k.agent_account("replacement");
    ok(t.k.call(
        &t.admin,
        "linkAccount",
        json!({ "agent": t.agent, "account": other }),
        Via::Request,
    ));
    let w = t.k.w.borrow();
    assert_eq!(w.targets(&t.agent, "account"), vec![other.clone()]);
    assert!(
        w.objs.contains_key(&t.account),
        "not the module's: it stays"
    );
    assert!(!w.deactivated(&t.account));
    assert!(
        !w.holds_at(&t.account, "flotte:agent", &room),
        "only unbound"
    );
    assert!(w.holds_at(&other, "flotte:agent", &room));
    assert!(
        !w.audit[revoked_before.len()..]
            .iter()
            .any(|l| l["target"] == json!(t.account)),
        "nothing of the kernel's account functions touched it"
    );
    drop(w);
    assert_eq!(
        t.k.token_account(&token),
        Some(t.account.clone()),
        "its token stays valid"
    );
}

/// An account is deleted at exactly one place of the module's code: the helper that checks with
/// `account-info` and ends the tokens first. `removeAgent` and `linkAccount` both use it.
///
/// A text check, no parser. Every source file of the module's code (the logic without its
/// simulation and tests, and the component) is cut into its top-level functions; comment lines are
/// dropped and all white space removed, so that a delete written in any spacing or across lines is
/// found. Every `"delete"` there must be an order operation (`"op":"delete"`), and every such
/// operation must stand in [`DELETES`], by file, function and the expression of its id, every use of
/// the helpers `deletion` and `delete_with_task` in [`CALLS`]. An object is told from an account by
/// these lists: only the entry of `delete_module_account` deletes an account; every other entry names, in its function, the id of an assignment or of one of the
/// module's own objects (job, screen, session, agent, agent room). A new delete anywhere, or one
/// moved or renamed, makes this test fail until it is added to the list with what it deletes.
#[test]
fn one_place_deletes_an_account() {
    /// (file, function, id expression, what it deletes)
    const DELETES: &[(&str, &str, &str, &str)] = &[
        (
            "ops.rs",
            "end_assignments",
            "h.assignment",
            "assignment of a pane holder",
        ),
        (
            "ops.rs",
            "bind_drone",
            "old",
            "the drone's earlier assignment",
        ),
        ("ops.rs", "retire_fleet", "asg", "the drone's assignment"),
        (
            "ops.rs",
            "unbind_drone",
            "a",
            "the assignments of `flotte:drone` the module made at the fleet's room",
        ),
        (
            "ops.rs",
            "unlink_account",
            "a",
            "the assignments of `flotte:agent` at the agent's room",
        ),
        (
            "ops.rs",
            "deletion",
            "id",
            "what its callers name, see CALLS",
        ),
        (
            "tasks.rs",
            "delete_with_task",
            "id",
            "what its callers name, see CALLS",
        ),
        (
            "ops.rs",
            "link_account",
            "x",
            "every other assignment of the agent's profile at its room (new binding)",
        ),
        (
            "ops.rs",
            "link_account",
            "x",
            "every other assignment of the agent's profile at its room (taken over)",
        ),
        (
            "ops.rs",
            "remove_agent",
            "a",
            "every assignment of the agent's profile at its room",
        ),
    ];
    /// (file, function, call, what it deletes): who uses the two helpers that delete an object
    /// with the task at it
    const CALLS: &[(&str, &str, &str, &str)] = &[
        (
            "ops.rs",
            "delete_agent",
            "deletion(sys,id)",
            "screen, session, agent and room of an agent whose home is gone",
        ),
        (
            "ops.rs",
            "delete_module_account",
            "deletion(sys,account)",
            "THE agent account the module made",
        ),
        (
            "ops.rs",
            "deletion",
            "delete_with_task(&o)",
            "the object read",
        ),
        (
            "ops.rs",
            "migrate",
            "delete_with_task(&j)",
            "a job object of the earlier versions",
        ),
    ];
    let files: &[(&str, &str)] = &[
        ("lib.rs", include_str!("lib.rs")),
        ("ops.rs", include_str!("ops.rs")),
        ("blockers.rs", include_str!("blockers.rs")),
        ("foreign.rs", include_str!("foreign.rs")),
        ("rules.rs", include_str!("rules.rs")),
        ("screen.rs", include_str!("screen.rs")),
        ("time.rs", include_str!("time.rs")),
        ("job.rs", include_str!("job.rs")),
        ("tasks.rs", include_str!("tasks.rs")),
        ("units.rs", include_str!("units.rs")),
        ("notes.rs", include_str!("units/notes.rs")),
        ("component", include_str!("../../component/src/lib.rs")),
    ];
    // every source file of the logic is in the list: a new one must be added above
    let listed: Vec<&str> = files.iter().map(|(f, _)| *f).collect();
    for f in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/src")).unwrap() {
        let name = f.unwrap().file_name().into_string().unwrap();
        if name.ends_with(".rs") && name != "sim.rs" && name != "tests.rs" {
            assert!(listed.contains(&name.as_str()), "{name} is not checked");
        }
    }
    /// The top-level functions of a source as (name, code without comments and white space).
    fn functions(src: &str) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = vec![(String::new(), String::new())];
        for line in src.lines() {
            let head = line
                .strip_prefix("pub fn ")
                .or_else(|| line.strip_prefix("fn "))
                .or_else(|| line.strip_prefix("pub(crate) fn "));
            if let Some(h) = head {
                let name: String = h
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                out.push((name, String::new()));
            }
            if line.trim_start().starts_with("//") {
                continue;
            }
            let code: String = line.chars().filter(|c| !c.is_whitespace()).collect();
            out.last_mut().unwrap().1.push_str(&code);
        }
        out
    }
    let mut found: Vec<(String, String, String)> = Vec::new();
    let mut callers: Vec<String> = Vec::new();
    let mut calls: Vec<(String, String, String)> = Vec::new();
    for (file, src) in files {
        for (name, code) in functions(src) {
            // the value of a parameter, no operation
            if name == "keeps_account" {
                assert!(!code.contains("\"op\""));
                continue;
            }
            let mut rest = code.as_str();
            while let Some(i) = rest.find("\"delete\"") {
                assert!(
                    rest[..i].ends_with("\"op\":"),
                    "a delete not written as an order operation in {file} {name}: {}",
                    &rest[i.saturating_sub(40)..(i + 40).min(rest.len())]
                );
                let after = &rest[i + "\"delete\"".len()..];
                let id = after
                    .strip_prefix(",\"id\":")
                    .unwrap_or_else(|| panic!("a delete without its id first in {file} {name}"));
                let end = id.find(['}', ',']).unwrap();
                found.push((file.to_string(), name.clone(), id[..end].to_string()));
                rest = after;
            }
            for helper in ["deletion(", "delete_with_task("] {
                for (i, _) in code.match_indices(helper) {
                    // the head of the helper itself
                    if code[..i].ends_with("fn") {
                        continue;
                    }
                    let end = i + code[i..].find(')').unwrap() + 1;
                    calls.push((file.to_string(), name.clone(), code[i..end].to_string()));
                }
            }
            if name != "delete_module_account" && code.contains("delete_module_account(") {
                callers.push(format!("{file} {name}"));
            }
        }
    }
    let mut want: Vec<(String, String, String)> = DELETES
        .iter()
        .map(|(f, n, id, _)| (f.to_string(), n.to_string(), id.to_string()))
        .collect();
    want.sort();
    found.sort();
    assert_eq!(
        found, want,
        "every delete of the module's code, by place and id"
    );
    let want: Vec<(String, String, String)> = CALLS
        .iter()
        .map(|(f, n, call, _)| (f.to_string(), n.to_string(), call.to_string()))
        .collect();
    calls.sort();
    assert_eq!(calls, want, "every use of the helpers that delete");
    callers.sort();
    assert_eq!(
        callers,
        vec![
            "ops.rs link_account",
            "ops.rs remove_agent",
            "ops.rs unlink_account"
        ]
    );
    // inside the helper: account-info, revoke-tokens, delete, in this order
    let src = include_str!("ops.rs");
    let (_, body) = functions(src)
        .into_iter()
        .find(|(n, _)| n == "delete_module_account")
        .expect("the helper");
    let (info, revoke, delete) = (
        body.find("module_account(sys,account)").unwrap(),
        body.find("revoke_tokens(account)").unwrap(),
        body.find("deletion(sys,account)").unwrap(),
    );
    assert!(
        info < revoke && revoke < delete,
        "account-info, revoke-tokens, delete"
    );
}

/// The agent's entry in the overview as `who` sees it.
fn overview_entry(t: &T, who: &str, agent: &str) -> Value {
    let view = ok(t.k.call(who, "overview", json!({}), Via::Request));
    view["fleets"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|f| f["agents"].as_array().cloned().unwrap_or_default())
        .find(|a| a["id"] == json!(agent))
        .unwrap_or_else(|| panic!("no entry for {agent} in {view}"))
}

/// The required references the simulated kernel checks at the end of an order are exactly the
/// `!` references of `i3cm/types/flotte.ts`, read from the file; no reference to an account or a
/// person is among them, so no job, session or agent stops deleting one.
#[test]
fn required_references_match_flotte_ts() {
    let ts = include_str!("../../../i3cm/types/flotte.ts");
    let mut class = String::new();
    let mut found = Vec::new();
    for line in ts.lines() {
        if let Some(rest) = line.trim_start().strip_prefix("export class ") {
            class = format!("flotte:{}", rest.split([' ', '{']).next().unwrap());
        }
        let l = line.trim();
        if let Some((name, ty)) = l.split_once("!: Ref<") {
            found.push((class.clone(), name.to_string()));
            let target = ty.split([',', '>']).next().unwrap().trim();
            assert!(
                !target.contains("Account"),
                "{class}.{name}: a required reference to an account would stop its deletion"
            );
        }
    }
    let want: Vec<(String, String)> = crate::sim::REQUIRED
        .iter()
        .map(|(t, e)| (t.to_string(), e.to_string()))
        .collect();
    assert_eq!(found, want);
}

/// An assignment names its profile in its attribute `profile`; the kernel defines no reference
/// from an assignment to a profile, and an assignment without a profile is refused.
#[test]
fn assignments_name_their_profile() {
    let t = T::new();
    let sys = carrier(&t.k);
    {
        let w = t.k.w.borrow();
        let (asg, profile, room) = w
            .assignments(&t.admin)
            .into_iter()
            .find(|(_, p, _)| p == "flotte:operator")
            .expect("createFleet assigns operator to its caller");
        assert_eq!(room, t.fleet_room);
        assert_eq!(w.attr(&asg, "profile"), json!(profile));
        assert_eq!(w.targets(&asg, "holder"), vec![t.admin.clone()]);
    }
    let room = t.agent_room();
    assert_eq!(
        eid(sys.order(&json!([
            { "op": "create", "ref": "a", "room": room, "types": { "base:Assignment": {} } },
            { "op": "link", "reference": "base:Assignment.holder", "from": "a", "to": t.op },
        ]))),
        "value.required"
    );
    t.k.w.borrow_mut().commit();
    assert_eq!(
        eid(sys.order(&json!([
            { "op": "create", "ref": "b", "room": room, "types": { "base:Assignment": { "profile": "flotte:paneViewer" } } },
            { "op": "link", "reference": "base:Assignment.profile", "from": "b", "to": t.op },
        ]))),
        "reference.unknown"
    );
    t.k.w.borrow_mut().commit();
}

/// The carrier hands on only rights it holds itself (`grant.beyond_own`): every profile the
/// module assigns is within its profile `system`, the markers included; `fleetAdmin` (with the
/// marker `AdminRight`, which the carrier does not hold) is not, and the module never assigns it.
#[test]
fn the_carrier_hands_on_only_what_it_holds() {
    let t = T::new();
    let room = t.agent_room();
    for profile in [
        "flotte:operator",
        "flotte:paneViewer",
        "flotte:paneWriter",
        "flotte:paneOwner",
        "flotte:drone",
        "flotte:agent",
    ] {
        let k = Kernel::new();
        let sys = carrier(&k);
        let flotte = k.w.borrow().flotte.clone();
        let holder = k.person("p");
        ok(sys.order(&json!([
            { "op": "create", "ref": "a", "room": flotte, "types": { "base:Assignment": { "profile": profile } } },
            { "op": "link", "reference": "base:Assignment.holder", "from": "a", "to": holder },
        ])));
    }
    let sys = carrier(&t.k);
    let e = sys
        .order(&json!([
            { "op": "create", "ref": "a", "room": room, "types": { "base:Assignment": { "profile": "flotte:fleetAdmin" } } },
            { "op": "link", "reference": "base:Assignment.holder", "from": "a", "to": t.op },
        ]))
        .expect_err("beyond the carrier's own rights");
    assert_eq!(error_id(&e), "grant.beyond_own");
    let v: Value = serde_json::from_str(&e).unwrap();
    assert_eq!(v["params"]["type"], json!("flotte:AdminRight"));
    t.k.w.borrow_mut().commit();
}

/// The kernel passes on only 400, 404, 409 and 422 from module code: the module's refusals of an
/// agent typing into its own pane and of a code for someone who is not the sponsor use statuses
/// that arrive as set; any other status of the module's own errors arrives as 400.
#[test]
fn module_errors_keep_their_status() {
    let t = T::new();
    t.start(&t.op, REF1);
    let e = t.keys(&t.account, "ls").expect_err("own pane");
    let v: Value = serde_json::from_str(&e).unwrap();
    assert_eq!(
        (v["error_id"].clone(), v["status"].clone()),
        (json!("flotte.own_pane"), json!(422))
    );
    let (agent, _, _, _) = made_agent(&t);
    let admin2 = t.k.person("admin-2");
    t.k.assign("flotte:fleetAdmin", &admin2, "flotte");
    let e =
        t.k.call(
            &admin2,
            "issueCode",
            json!({ "agent": agent }),
            Via::Request,
        )
        .expect_err("not the sponsor");
    let v: Value = serde_json::from_str(&e).unwrap();
    assert_eq!(
        (v["error_id"].clone(), v["status"].clone()),
        (json!("flotte.not_sponsor"), json!(404))
    );
    let forbidden = crate::error("flotte.x", 403, "x", "", json!({}));
    let v: Value = serde_json::from_str(&crate::sim::module_status(&forbidden)).unwrap();
    assert_eq!(v["status"], json!(400));
    let kernel = crate::sim::err("agent.token_required", 403);
    let v: Value = serde_json::from_str(&crate::sim::module_status(&kernel)).unwrap();
    assert_eq!(v["status"], json!(403), "kernel errors keep theirs");
}

/// An agent account of the module that started another agent's session (so it requested a job)
/// is deleted with its agent; a person who requested jobs is deleted by a tenant administrator.
/// Jobs keep no account from being deleted: they name whoever asked by a text, which stays.
#[test]
fn an_account_that_requested_jobs_can_be_deleted() {
    let t = T::new();
    let (agent, _, acc, _) = made_agent(&t);
    t.k.assign("flotte:operator", &acc, &t.fleet_room);
    ok(t.k.call(
        &acc,
        "startSession",
        json!({ "agent": t.agent }),
        Via::Request,
    ));
    let job = t.session.clone();
    assert_eq!(
        t.job_attr(&job, "requester"),
        json!(acc),
        "a job the agent's account asked for"
    );
    ok(t.k.call(
        &t.admin,
        "removeAgent",
        json!({ "agent": agent }),
        Via::Request,
    ));
    {
        let w = t.k.w.borrow();
        assert!(!w.objs.contains_key(&acc), "the account is deleted");
        assert!(w.objs[&job].carries("flotte:Job"), "the job stays");
        assert_eq!(
            w.objs[&job].of("flotte:Job").unwrap()["jobRequester"],
            json!(acc)
        );
    }
    // a person who started sessions, deleted outside the module
    t.drone_does("start", REF1, None);
    t.stop(&t.op);
    t.k.delete_as_admin(&t.op).unwrap();
    assert!(!t.k.w.borrow().objs.contains_key(&t.op));
}

/// The sponsor of an account the module made does not read the account (it lies in `_accounts`,
/// which only the account itself, the carrier and a tenant administrator read): the overview
/// still gives the sponsor its state, by the id on the session; nobody else gets it.
#[test]
fn the_sponsor_sees_the_state_of_the_account() {
    let t = T::new();
    let fa = t.k.person("fleet-admin");
    t.k.assign("flotte:fleetAdmin", &fa, "flotte");
    let r = ok(t.k.call(
        &fa,
        "addAgent",
        json!({ "fleet": t.fleet, "name": "made", "profile": "shell" }),
        Via::Request,
    ));
    let agent = s(&r, "agent");
    let acc = s(
        &ok(t.k.call(
            &fa,
            "createAccount",
            json!({ "agent": agent }),
            Via::Request,
        )),
        "account",
    );
    assert_eq!(eid(t.k.get(&fa, &acc)), "object.not_found", "not read");
    let entry = overview_entry(&t, &fa, &agent);
    assert_eq!(entry["account"], json!(acc));
    assert_eq!(entry["accountInfo"]["tokens"], json!(0), "{entry}");
    assert_eq!(entry["accountInfo"]["active"], json!(true));
    let fb = t.k.person("other-admin");
    t.k.assign("flotte:fleetAdmin", &fb, "flotte");
    assert!(overview_entry(&t, &fb, &agent)["accountInfo"].is_null());
}

// ---------------------------------------------------------------------------------------------
// Accounts of another module, delivered codes, enrolment

/// A tenant with the fleet of [`T`], a second fleet administrator who reads accounts but is
/// sponsor of nothing, and an agent `ext` without account; `acc` is an agent account another
/// module made for the first administrator.
struct F {
    t: T,
    admin2: String,
    agent: String,
    session: String,
    acc: String,
}

const MEMBER: &str = "0aaaaaaa-0000-4000-8000-00000000000a";
const MEMBER2: &str = "0bbbbbbb-0000-4000-8000-00000000000b";
const A2A_AGENT: &str = "0ccccccc-0000-4000-8000-00000000000c";
const SEALED: &str = "QUJDREVGR0hJSktMTU5PUFFSU1RVVldYWVo=";

impl F {
    fn new() -> F {
        let t = T::new();
        let admin2 = t.k.person("admin2");
        t.k.assign("flotte:fleetAdmin", &admin2, "flotte");
        t.k.assign("test:accountReader", &admin2, "root");
        let r = ok(t.k.call(
            &t.admin,
            "addAgent",
            json!({ "fleet": t.fleet, "name": "ext", "profile": "shell" }),
            Via::Request,
        ));
        let (agent, session) = (s(&r, "agent"), s(&r, "session"));
        let acc = t.k.module_agent_account("ext", "otheragents", &t.admin);
        F {
            t,
            admin2,
            agent,
            session,
            acc,
        }
    }

    fn room(&self) -> String {
        self.t.k.w.borrow().objs[&self.session].rooms[0].clone()
    }

    fn link(&self, who: &str, extra: Value) -> Result<Value, String> {
        let mut p = json!({ "agent": self.agent, "account": self.acc });
        if let (Some(o), Some(e)) = (p.as_object_mut(), extra.as_object()) {
            o.extend(e.clone());
        }
        self.t.k.call(who, "linkAccount", p, Via::Request)
    }

    fn attr(&self, a: &str) -> Value {
        self.t.k.w.borrow().attr(&self.agent, a)
    }

    fn agent_assignments(&self) -> Vec<String> {
        let w = self.t.k.w.borrow();
        let room = self.room();
        w.of_type("base:Assignment")
            .into_iter()
            .filter(|a| w.attr(a, "profile") == json!("flotte:agent") && w.objs[a].rooms[0] == room)
            .collect()
    }

    /// The drone registers again with a key for sealed codes.
    fn with_seal_key(&self) {
        ok(self.t.k.call(
            &self.t.drone,
            "registerDrone",
            json!({ "droneVersion": crate::VERSION, "fleet": self.t.fleet, "profiles": ["shell", "demo-agent"], "sealKey": "QkFTRTY0S0VZ" }),
            Via::Request,
        ));
    }

    fn deliver(&self, sealed: Option<&str>) -> Result<Value, String> {
        let mut p = json!({ "agent": self.agent });
        if let Some(x) = sealed {
            p["sealed"] = json!(x);
        }
        self.t.k.call(&self.t.admin, "deliverCode", p, Via::Request)
    }

    fn claim(&self, job: &J) -> Value {
        ok(self.t.k.call(
            &self.t.drone,
            "claimJob",
            json!({ "job": job.0, "seq": job.1 }),
            Via::Request,
        ))
    }

    fn report(&self, job: &J, outcome: Value) -> Result<Value, String> {
        let mut p = json!({ "job": job.0, "seq": job.1 });
        if let (Some(o), Some(e)) = (p.as_object_mut(), outcome.as_object()) {
            o.extend(e.clone());
        }
        self.t.k.call(&self.t.drone, "reportJob", p, Via::Request)
    }
}

fn reason(e: &str) -> (String, Value, Value) {
    let v: Value = serde_json::from_str(e).unwrap();
    (
        v["error_id"].as_str().unwrap_or_default().to_string(),
        v["params"]["reason"].clone(),
        v["params"]["kernelError"].clone(),
    )
}

fn err_of(r: Result<Value, String>) -> String {
    match r {
        Ok(v) => panic!("expected an error, got {v}"),
        Err(e) => e,
    }
}

#[test]
fn the_sponsor_links_an_account_of_another_module() {
    let f = F::new();
    let r = ok(f.link(
        &f.t.admin,
        json!({ "a2aAgent": A2A_AGENT, "a2aMember": MEMBER, "waker": f.t.drone }),
    ));
    assert_eq!(r["accountOrigin"], json!("module:otheragents"));
    let asg = s(&r, "assignment");
    let w = f.t.k.w.borrow();
    assert!(w.holds_at(&f.acc, "flotte:agent", &f.room()));
    assert_eq!(w.attr(&asg, "profile"), json!("flotte:agent"));
    drop(w);
    assert_eq!(f.attr("accountOrigin"), json!("module:otheragents"));
    assert_eq!(f.attr("linkedBy"), json!(f.t.admin));
    assert_eq!(f.attr("a2aAgent"), json!(A2A_AGENT));
    assert_eq!(f.attr("a2aMember"), json!(MEMBER));
    assert_eq!(f.attr("wakerDrone"), json!(f.t.drone));
    assert_eq!(f.attr("enroll"), json!("none"));
    assert_eq!(f.attr("accountActive"), json!(true));
}

#[test]
fn the_kernels_reason_reaches_the_caller_and_nothing_changes() {
    let f = F::new();
    let v = f.t.version(&f.agent);
    // from a browser session
    let e = err_of(f.t.k.call_as(
        &f.t.admin,
        "linkAccount",
        json!({ "agent": f.agent, "account": f.acc }),
        Via::Request,
        true,
    ));
    assert_eq!(
        reason(&e),
        (
            "flotte.bad_account".into(),
            json!("notSponsorRequest"),
            json!("grant.agent_reserved")
        )
    );
    // a fleet administrator who is not the sponsor
    let e = err_of(f.link(&f.admin2, json!({})));
    assert_eq!(reason(&e).1, json!("notSponsorRequest"));
    for why in [
        "notSponsor",
        "profileGrants",
        "foreignRoom",
        "admin",
        "guardian",
        "reserved",
        "somethingNew",
    ] {
        f.t.k.w.borrow_mut().refuse_grant = Some(why.into());
        let e = err_of(f.link(&f.t.admin, json!({})));
        assert_eq!(
            reason(&e),
            (
                "flotte.bad_account".into(),
                json!(why),
                json!("grant.agent_reserved")
            ),
            "{why}"
        );
    }
    f.t.k.w.borrow_mut().refuse_grant = None;
    assert_eq!(f.t.version(&f.agent), v, "no new version");
    assert!(f.agent_assignments().is_empty());
    assert!(f.t.k.w.borrow().targets(&f.agent, "account").is_empty());
    // an account the caller cannot read: the module's own reason, no kernel error
    let unread =
        f.t.k
            .module_agent_account("hidden", "otheragents", &f.t.admin);
    let op = f.t.op.clone();
    f.t.k.assign("flotte:fleetAdmin", &op, "flotte");
    let e = err_of(f.t.k.call(
        &op,
        "linkAccount",
        json!({ "agent": f.agent, "account": unread }),
        Via::Request,
    ));
    assert_eq!(
        reason(&e),
        ("flotte.bad_account".into(), json!("account"), Value::Null)
    );
}

#[test]
fn linking_again_and_after_the_assignment_ended() {
    let f = F::new();
    ok(f.link(&f.t.admin, json!({ "a2aMember": MEMBER })));
    let v = f.t.version(&f.agent);
    let r = ok(f.link(&f.t.admin, json!({ "a2aMember": MEMBER })));
    assert_eq!(r["unchanged"], json!(true));
    let r = ok(f.link(&f.t.admin, json!({})));
    assert_eq!(r["unchanged"], json!(true));
    // anyone else asks the kernel to assign anew, which refuses whoever is not the sponsor
    let e = err_of(f.link(&f.admin2, json!({ "a2aMember": MEMBER })));
    assert_eq!(reason(&e).1, json!("notSponsorRequest"));
    assert_eq!(f.t.version(&f.agent), v);
    assert_eq!(f.agent_assignments().len(), 1);
    // the linker changes an id
    let r = ok(f.link(&f.t.admin, json!({ "a2aMember": MEMBER2 })));
    assert!(r.get("unchanged").is_none());
    assert_eq!(f.attr("a2aMember"), json!(MEMBER2));
    // the assignment ended outside the module: a new one, the same binding
    let asg = f.agent_assignments()[0].clone();
    f.t.k.unassign(&asg);
    let r = ok(f.link(&f.t.admin, json!({})));
    assert!(r.get("unchanged").is_none());
    assert_ne!(s(&r, "assignment"), asg);
    assert_eq!(f.agent_assignments().len(), 1);
    assert_eq!(f.attr("a2aMember"), json!(MEMBER2), "an id not named stays");
    // the agent lost the id of its assignment, which still stands: afterwards exactly one
    f.t.k
        .w
        .borrow_mut()
        .objs
        .get_mut(&f.agent)
        .unwrap()
        .attrs
        .remove("accountAssignment");
    let before = f.agent_assignments();
    let r = ok(f.link(&f.t.admin, json!({})));
    assert!(r.get("unchanged").is_none(), "the id is written again");
    // on an account of another module through a new assignment, which ends the earlier one
    assert_eq!(r["relinked"], json!(true));
    let after = f.agent_assignments();
    assert_eq!(after.len(), 1, "the kernel's state decides");
    assert_ne!(after, before);
    assert_eq!(f.attr("accountAssignment"), json!(after[0]));
    // an assignment made outside the module for the same account counts as standing: the
    // binding moves to a new one, and exactly one remains
    let _outside = f.t.k.assign("flotte:agent", &f.acc, &f.room());
    f.t.k.unassign(&after[0]);
    let r = ok(f.link(&f.t.admin, json!({})));
    assert_eq!(r["relinked"], json!(true));
    let one = f.agent_assignments();
    assert_eq!(one.len(), 1);
    assert_eq!(f.attr("accountAssignment"), json!(one[0]));
    let extra = one[0].clone();
    // one for another account at the room ends when the account is bound anew
    let stray = f.t.k.agent_account("stray");
    let stray_asg = f.t.k.assign("flotte:agent", &stray, &f.room());
    f.t.k.unassign(&extra);
    ok(f.link(&f.t.admin, json!({})));
    let now = f.agent_assignments();
    assert_eq!(now.len(), 1);
    assert!(!now.contains(&stray_asg));
    assert_eq!(f.attr("accountAssignment"), json!(now[0]));
}

#[test]
fn ids_must_look_like_ids() {
    let f = F::new();
    let v = f.t.version(&f.agent);
    for (k, bad) in [
        ("a2aAgent", json!("agent-1")),
        ("a2aMember", json!("x")),
        ("waker", json!(42)),
    ] {
        let e = err_of(f.link(&f.t.admin, json!({ k: bad })));
        let v2: Value = serde_json::from_str(&e).unwrap();
        assert_eq!(v2["error_id"], json!("flotte.bad_parameters"));
        assert_eq!(v2["status"], json!(422));
    }
    assert_eq!(f.t.version(&f.agent), v);
    assert!(f.agent_assignments().is_empty());
}

#[test]
fn the_schedule_shows_what_changed_outside() {
    let f = F::new();
    ok(f.link(&f.t.admin, json!({})));
    ok(f.t.k.schedule());
    let v = f.t.version(&f.agent);
    ok(f.t.k.schedule());
    assert_eq!(f.t.version(&f.agent), v, "no change, no version");
    let asg = f.agent_assignments()[0].clone();
    f.t.k.unassign(&asg);
    ok(f.t.k.schedule());
    assert_eq!(f.attr("accountAssignment"), Value::Null);
    let e = overview_entry(&f.t, &f.t.admin, &f.agent);
    assert_eq!(e["assigned"], json!(false));
    f.t.k.switch_off(&f.acc);
    ok(f.t.k.schedule());
    assert_eq!(f.attr("accountActive"), json!(false));
    f.t.k.switch_on(&f.acc);
    ok(f.t.k.schedule());
    assert_eq!(f.attr("accountActive"), json!(true));
    // the existing agent of S1 gets its origin once
    assert_eq!(
        f.t.k.w.borrow().attr(&f.t.agent, "accountOrigin"),
        json!("tenant")
    );
}

#[test]
fn removing_an_agent_with_an_account_of_another_module() {
    let f = F::new();
    ok(f.link(&f.t.admin, json!({ "a2aAgent": A2A_AGENT })));
    let audit = f.t.k.w.borrow().audit.len();
    let r = ok(f.t.k.call(
        &f.admin2,
        "removeAgent",
        json!({ "agent": f.agent }),
        Via::Request,
    ));
    assert_eq!(
        r["foreignAccount"],
        json!({ "account": f.acc, "origin": "module:otheragents", "a2aAgent": A2A_AGENT })
    );
    assert!(f.agent_assignments().is_empty());
    let w = f.t.k.w.borrow();
    assert!(w.objs.contains_key(&f.acc), "the account stays");
    assert!(!w.deactivated(&f.acc));
    assert_eq!(w.audit.len(), audit, "no token ended, nothing deleted");
    assert!(w.targets(&f.agent, "account").is_empty());
    drop(w);
    // an agent without account
    let r = ok(f.t.k.call(
        &f.t.admin,
        "addAgent",
        json!({ "fleet": f.t.fleet, "name": "bare", "profile": "shell" }),
        Via::Request,
    ));
    let r = ok(f.t.k.call(
        &f.t.admin,
        "removeAgent",
        json!({ "agent": s(&r, "agent") }),
        Via::Request,
    ));
    assert_eq!(r["foreignAccount"], Value::Null);
}

#[test]
fn an_account_of_another_module_starts_no_session() {
    let f = F::new();
    ok(f.link(&f.t.admin, json!({})));
    f.t.k.assign("flotte:operator", &f.acc, &f.t.fleet_room);
    f.t.start(&f.t.op, REF1);
    let before = f.t.k.w.borrow().attr(&f.t.session, "holders");
    let e = err_of(f.t.k.call(
        &f.acc,
        "startSession",
        json!({ "agent": f.t.agent }),
        Via::Request,
    ));
    assert_eq!(
        reason(&e),
        (
            "flotte.bad_starter".into(),
            json!("moduleAgent"),
            Value::Null
        )
    );
    assert_eq!(f.t.k.w.borrow().attr(&f.t.session, "holders"), before);
    assert!(
        !f.t.k
            .w
            .borrow()
            .holds_at(&f.acc, "flotte:paneOwner", &f.t.agent_room())
    );
}

#[test]
fn deliver_code_checks() {
    let f = F::new();
    // no account
    assert_eq!(eid(f.deliver(Some(SEALED))), "flotte.no_account");
    ok(f.link(&f.t.admin, json!({})));
    // no key for sealed codes yet
    assert_eq!(eid(f.deliver(Some(SEALED))), "flotte.fleet_not_running");
    f.with_seal_key();
    for bad in ["A".repeat(513), "not base64!".into(), "QUJD".repeat(129)] {
        assert_eq!(eid(f.deliver(Some(&bad))), "flotte.bad_parameters", "{bad}");
    }
    assert_eq!(eid(f.deliver(None)), "flotte.no_code");
    let r = ok(f.deliver(Some(SEALED)));
    let job = jid(&r);
    assert_eq!(f.attr("sealedCode"), json!(SEALED));
    assert_eq!(f.attr("enroll"), json!("delivered"));
    assert_eq!(f.t.job_attr(&job.0, "kind"), json!("enroll"));
    assert_eq!(eid(f.deliver(Some(SEALED))), "flotte.enroll_pending");
    // a running session
    let (_, _, _) = (0, 0, 0);
    ok(f.t.k.call(
        &f.t.admin,
        "removeAgent",
        json!({ "agent": f.t.agent }),
        Via::Request,
    ));
    let t2 = &f.t;
    let r = ok(t2.k.call(
        &t2.admin,
        "addAgent",
        json!({ "fleet": t2.fleet, "name": "runner", "profile": "shell" }),
        Via::Request,
    ));
    let runner = s(&r, "agent");
    let acc2 =
        t2.k.module_agent_account("runner", "otheragents", &t2.admin);
    ok(t2.k.call(
        &t2.admin,
        "linkAccount",
        json!({ "agent": runner, "account": acc2 }),
        Via::Request,
    ));
    ok(t2.k.call(
        &t2.admin,
        "startSession",
        json!({ "agent": runner }),
        Via::Request,
    ));
    assert_eq!(
        eid(t2.k.call(
            &t2.admin,
            "deliverCode",
            json!({ "agent": runner, "sealed": SEALED }),
            Via::Request
        )),
        "flotte.session_busy"
    );
    // only the sealed text anywhere
    let w = f.t.k.w.borrow();
    let all = format!("{:?}{:?}", w.history, w.audit);
    assert!(all.contains(SEALED));
}

#[test]
fn enrolment_outcomes() {
    // (outcome, error, joined) → (enroll, enrollError, code stays)
    let rows: &[(Value, (&str, Value, bool))] = &[
        (
            json!({ "outcome": "done", "joined": true }),
            ("enrolled", Value::Null, false),
        ),
        (
            json!({ "outcome": "done" }),
            ("enrolled", Value::Null, false),
        ),
        (
            json!({ "outcome": "done", "joined": false }),
            ("enrolled", json!("not_joined"), false),
        ),
        (
            json!({ "outcome": "failed", "error": "stale_key" }),
            ("failed", json!("stale_key"), false),
        ),
        (
            json!({ "outcome": "failed", "error": "code_expired" }),
            ("failed", json!("code_expired"), false),
        ),
        (
            json!({ "outcome": "failed", "error": "host_down" }),
            ("failed", json!("host_down"), true),
        ),
        (
            json!({ "outcome": "failed", "error": "wrong_account" }),
            ("failed", json!("wrong_account"), false),
        ),
        (
            json!({ "outcome": "failed", "error": "not_writable" }),
            ("failed", json!("not_writable"), true),
        ),
        (
            json!({ "outcome": "failed", "error": "token_lost" }),
            ("failed", json!("token_lost"), false),
        ),
        (
            json!({ "outcome": "failed", "error": "rate_limited" }),
            ("failed", json!("rate_limited"), true),
        ),
        (
            json!({ "outcome": "failed", "error": "rejected" }),
            ("failed", json!("rejected"), true),
        ),
        (
            json!({ "outcome": "failed", "error": "redeem_timeout" }),
            ("failed", json!("outcome_unknown"), false),
        ),
        // the claim's answer got lost: the drone never had the code
        (
            json!({ "outcome": "failed", "error": "not_delivered" }),
            ("failed", json!("not_delivered"), true),
        ),
    ];
    for (outcome, (enroll, err, stays)) in rows {
        let f = F::new();
        ok(f.link(&f.t.admin, json!({})));
        f.with_seal_key();
        let job = jid(&ok(f.deliver(Some(SEALED))));
        let c = f.claim(&job);
        assert_eq!(c["sealed"], json!(SEALED));
        assert_eq!(c["via"], json!("kernel"));
        assert_eq!(c["account"], json!(f.acc));
        ok(f.report(&job, outcome.clone()));
        assert_eq!(f.attr("enroll"), json!(enroll), "{outcome}");
        assert_eq!(f.attr("enrollError"), *err, "{outcome}");
        assert_eq!(!f.attr("sealedCode").is_null(), *stays, "{outcome}");
        if *stays {
            // delivered again without a new code
            let job2 = jid(&ok(f.deliver(None)));
            assert_eq!(f.claim(&job2)["sealed"], json!(SEALED));
        }
    }
    // an error of another kind of job is no outcome of an enrolment
    let f = F::new();
    ok(f.link(&f.t.admin, json!({})));
    f.with_seal_key();
    let job = jid(&ok(f.deliver(Some(SEALED))));
    f.claim(&job);
    assert_eq!(
        eid(f.report(
            &job,
            json!({ "outcome": "failed", "error": "pane_changed" })
        )),
        "flotte.bad_report"
    );
    // a sealed code older than its code goes
    ok(f.report(&job, json!({ "outcome": "failed", "error": "host_down" })));
    f.t.k.advance(crate::rules::SEALED_TTL_MS + 60_000);
    ok(f.t.k.schedule());
    assert_eq!(f.attr("sealedCode"), Value::Null);
    assert_eq!(eid(f.deliver(None)), "flotte.no_code");
    let job = jid(&ok(f.deliver(Some(SEALED))));
    let _ = job;
    f.t.k.advance(crate::rules::SEALED_TTL_MS + 60_000);
    ok(f.t.k.schedule());
    assert_eq!(f.attr("enroll"), json!("failed"));
}

#[test]
fn the_way_to_redeem_follows_the_origin() {
    for (origin, via) in [
        ("module:a2a", "gateway"),
        ("module:otheragents", "kernel"),
        ("module:flotte", "kernel"),
        ("tenant", "kernel"),
    ] {
        assert_eq!(crate::ops::redeem_via(origin), via, "{origin}");
    }
    // an account a tenant administrator made, end to end
    let t = T::new();
    ok(t.k.call(
        &t.drone,
        "registerDrone",
        json!({ "droneVersion": crate::VERSION, "fleet": t.fleet, "profiles": ["shell"], "sealKey": "QkFTRTY0S0VZ" }),
        Via::Request,
    ));
    let job = jid(&ok(t.k.call(
        &t.admin,
        "deliverCode",
        json!({ "agent": t.agent, "sealed": SEALED }),
        Via::Request,
    )));
    let c = ok(t.claim(&job));
    assert_eq!(c["via"], json!("kernel"));
    // an account of the messaging module
    let f = F::new();
    let a2a = f.t.k.module_agent_account("mail", "a2a", &f.t.admin);
    ok(f.t.k.call(
        &f.t.admin,
        "linkAccount",
        json!({ "agent": f.agent, "account": a2a }),
        Via::Request,
    ));
    f.with_seal_key();
    let job = jid(&ok(f.deliver(Some(SEALED))));
    assert_eq!(f.claim(&job)["via"], json!("gateway"));
}

#[test]
fn the_ids_change_only_through_the_sponsor() {
    let f = F::new();
    ok(f.link(
        &f.t.admin,
        json!({ "a2aAgent": A2A_AGENT, "a2aMember": MEMBER, "waker": f.t.drone }),
    ));
    let v = f.t.version(&f.agent);
    let before = f.agent_assignments();
    // someone who is not the sponsor: the kernel refuses, with or without other ids
    for extra in [
        json!({}),
        json!({ "a2aMember": MEMBER2 }),
        json!({ "waker": MEMBER2 }),
    ] {
        let e = err_of(f.link(&f.admin2, extra.clone()));
        assert_eq!(reason(&e).0, "flotte.bad_account");
        assert_eq!(reason(&e).1, json!("notSponsorRequest"), "{extra}");
    }
    assert_eq!(f.t.version(&f.agent), v);
    assert_eq!(f.agent_assignments(), before);
    // the sponsor who linked it changes ids through a new assignment
    let r = ok(f.link(
        &f.t.admin,
        json!({ "a2aAgent": MEMBER2, "a2aMember": MEMBER2, "waker": MEMBER2 }),
    ));
    assert_eq!(r["relinked"], json!(true));
    assert_eq!(f.attr("a2aAgent"), json!(MEMBER2));
    assert_eq!(f.attr("a2aMember"), json!(MEMBER2));
    assert_eq!(f.attr("wakerDrone"), json!(MEMBER2));
    assert_eq!(f.agent_assignments().len(), 1);
    assert_ne!(f.agent_assignments(), before);
    // the same call again changes nothing
    let r = ok(f.link(
        &f.t.admin,
        json!({ "a2aAgent": MEMBER2, "a2aMember": MEMBER2, "waker": MEMBER2 }),
    ));
    assert_eq!(r["unchanged"], json!(true));
}

#[test]
fn ids_of_the_messaging_module_only_for_accounts_of_another_module() {
    let f = F::new();
    // an account of a tenant administrator
    let tenant = f.t.k.agent_account("tenant-made");
    let v = f.t.version(&f.agent);
    let e = err_of(f.t.k.call(
        &f.t.admin,
        "linkAccount",
        json!({ "agent": f.agent, "account": tenant, "a2aMember": MEMBER }),
        Via::Request,
    ));
    assert_eq!(reason(&e).1, json!("notA2aAccount"));
    assert_eq!(f.t.version(&f.agent), v);
}

#[test]
fn a_member_wakes_one_agent_of_a_fleet() {
    let f = F::new();
    ok(f.link(&f.t.admin, json!({ "a2aMember": MEMBER })));
    let r = ok(f.t.k.call(
        &f.t.admin,
        "addAgent",
        json!({ "fleet": f.t.fleet, "name": "twin", "profile": "shell" }),
        Via::Request,
    ));
    let twin = s(&r, "agent");
    let acc2 =
        f.t.k
            .module_agent_account("twin", "otheragents", &f.t.admin);
    let link2 = || {
        f.t.k.call(
            &f.t.admin,
            "linkAccount",
            json!({ "agent": twin, "account": acc2, "a2aMember": MEMBER }),
            Via::Request,
        )
    };
    let e = err_of(link2());
    assert_eq!(reason(&e).0, "flotte.bad_parameters");
    assert_eq!(reason(&e).1, json!("memberTaken"));
    assert!(f.t.k.w.borrow().targets(&twin, "account").is_empty());
    // the agent being removed no longer holds the member
    ok(f.t.k.call(
        &f.t.admin,
        "removeAgent",
        json!({ "agent": f.agent }),
        Via::Request,
    ));
    ok(link2());
    // another fleet may have it too
    let r = ok(f.t.k.call(
        &f.t.admin,
        "createFleet",
        json!({ "name": "beta" }),
        Via::Request,
    ));
    let beta = s(&r, "fleet");
    let drone2 = f.t.k.drone_account("drone-beta");
    ok(f.t.k.call(
        &f.t.admin,
        "bindDrone",
        json!({ "fleet": beta, "drone": drone2 }),
        Via::Request,
    ));
    ok(f.t.k.call(
        &drone2,
        "registerDrone",
        json!({ "droneVersion": crate::VERSION, "fleet": beta, "profiles": ["shell"] }),
        Via::Request,
    ));
    let r = ok(f.t.k.call(
        &f.t.admin,
        "addAgent",
        json!({ "fleet": beta, "name": "far", "profile": "shell" }),
        Via::Request,
    ));
    let acc3 = f.t.k.module_agent_account("far", "otheragents", &f.t.admin);
    ok(f.t.k.call(
        &f.t.admin,
        "linkAccount",
        json!({ "agent": s(&r, "agent"), "account": acc3, "a2aMember": MEMBER }),
        Via::Request,
    ));
}

#[test]
fn removing_during_an_enrolment() {
    let f = F::new();
    ok(f.link(&f.t.admin, json!({})));
    f.with_seal_key();
    let job = jid(&ok(f.deliver(Some(SEALED))));
    f.claim(&job);
    let v = f.t.version(&f.agent);
    assert_eq!(
        eid(f.t.k.call(
            &f.t.admin,
            "removeAgent",
            json!({ "agent": f.agent }),
            Via::Request
        )),
        "flotte.enroll_pending"
    );
    assert_eq!(f.t.version(&f.agent), v);
    ok(f.report(&job, json!({ "outcome": "failed", "error": "host_down" })));
    let job = jid(&ok(f.deliver(None)));
    let r = ok(f.t.k.call(
        &f.t.admin,
        "removeAgent",
        json!({ "agent": f.agent }),
        Via::Request,
    ));
    // the open delivery ends, and the removal waits beside it
    assert_eq!(
        (r["job"].clone(), r["seq"].clone(), r["state"].clone()),
        (json!(job.0), Value::Null, json!("wiping"))
    );
    assert_eq!(f.t.job_attr(&job.0, "kind"), json!("enroll"));
    assert_eq!(f.t.job_attr(&job.0, "state"), json!("expired"));
    assert_eq!(f.t.job_attr(&job.0, "payload"), Value::Null);
    assert_eq!(f.attr("sealedCode"), Value::Null);
    assert!(f.t.k.w.borrow().is(&job.0, "flotte:WipeJob"));
}

#[test]
fn a_claimed_enrolment_that_is_never_reported() {
    let f = F::new();
    ok(f.link(&f.t.admin, json!({})));
    f.with_seal_key();
    let job = jid(&ok(f.deliver(Some(SEALED))));
    f.claim(&job);
    f.t.k.advance(crate::rules::CLAIM_TIMEOUT_MS + 1_000);
    ok(f.t.k.schedule());
    assert_eq!(f.t.job_attr(&job.0, "state"), json!("unknown"));
    assert_eq!(f.attr("enroll"), json!("failed"));
    assert_eq!(f.attr("enrollError"), json!("outcome_unknown"));
    assert_eq!(f.attr("sealedCode"), Value::Null);
    // a late report closes the job and writes the agent: it is the newest enrolment
    // a late report keeps no code, even for an error after which a code would stay
    ok(f.t.k.call(
        &f.t.drone,
        "reportJob",
        json!({ "job": job.0, "seq": job.1, "outcome": "failed", "error": "host_down" }),
        Via::Request,
    ));
    assert_eq!(f.attr("enrollError"), json!("host_down"));
    assert_eq!(f.attr("sealedCode"), Value::Null);
    // a late report that it was done writes the agent: it is the newest enrolment
    let job = jid(&ok(f.deliver(Some(SEALED))));
    f.claim(&job);
    f.t.k.advance(crate::rules::CLAIM_TIMEOUT_MS + 1_000);
    ok(f.t.k.schedule());
    ok(f.t.k.call(
        &f.t.drone,
        "reportJob",
        json!({ "job": job.0, "seq": job.1, "outcome": "done" }),
        Via::Request,
    ));
    assert_eq!(f.attr("enroll"), json!("enrolled"));
    // a late report on an older job leaves a newer delivery alone
    let older = jid(&ok(f.deliver(Some(SEALED))));
    f.claim(&older);
    f.t.k.advance(crate::rules::CLAIM_TIMEOUT_MS + 1_000);
    ok(f.t.k.schedule());
    let newer = jid(&ok(f.deliver(Some(SEALED))));
    assert_eq!(f.attr("enroll"), json!("delivered"));
    assert_eq!(
        newer.1,
        older.1 + 1,
        "the new delivery overtakes the hovering one"
    );
    assert_eq!(
        eid(f.t.k.call(
            &f.t.drone,
            "reportJob",
            json!({ "job": older.0, "seq": older.1, "outcome": "failed", "error": "code_expired" }),
            Via::Request,
        )),
        "flotte.job_closed"
    );
    assert_eq!(f.attr("enroll"), json!("delivered"));
    assert_eq!(f.t.job_attr(&newer.0, "state"), json!("open"));
    // an open one the drone never takes ends as drone_timeout, with the code dropped
    f.t.k.advance(crate::rules::ENROLL_OPEN_TIMEOUT_MS + 1_000);
    ok(f.t.k.schedule());
    assert_eq!(f.t.job_attr(&newer.0, "state"), json!("failed"));
    assert_eq!(f.attr("enrollError"), json!("drone_timeout"));
    assert_eq!(f.attr("sealedCode"), Value::Null);
}

#[test]
fn the_reason_of_the_job_wins_over_the_age_of_the_code() {
    let f = F::new();
    ok(f.link(&f.t.admin, json!({})));
    f.with_seal_key();
    let job = jid(&ok(f.deliver(Some(SEALED))));
    f.claim(&job);
    // no schedule ran for longer than a sealed code lives
    f.t.k.advance(crate::rules::SEALED_TTL_MS + 1_000);
    ok(f.t.k.schedule());
    assert_eq!(f.attr("enroll"), json!("failed"));
    assert_eq!(f.attr("enrollError"), json!("outcome_unknown"));
    assert_eq!(f.attr("sealedCode"), Value::Null);
}

#[test]
fn a_new_sponsor_is_shown_and_takes_over() {
    let f = F::new();
    ok(f.link(&f.t.admin, json!({ "a2aMember": MEMBER })));
    ok(f.t.k.schedule());
    assert_eq!(f.attr("sponsorChanged"), json!(false));
    f.t.k.set_sponsor(&f.acc, &f.admin2);
    ok(f.t.k.schedule());
    assert_eq!(f.attr("sponsorChanged"), json!(true));
    let old = f.agent_assignments();
    let r = ok(f.link(&f.admin2, json!({})));
    assert_eq!(r["relinked"], json!(true));
    assert_eq!(f.attr("linkedBy"), json!(f.admin2));
    assert_eq!(f.attr("sponsorChanged"), json!(false));
    let now = f.agent_assignments();
    assert_eq!(now.len(), 1);
    assert_ne!(now, old);
    // the old sponsor no longer changes the ids
    let v = f.t.version(&f.agent);
    let e = err_of(f.link(&f.t.admin, json!({ "a2aMember": MEMBER2 })));
    assert_eq!(reason(&e).1, json!("notSponsorRequest"));
    let e = err_of(f.link(&f.t.admin, json!({})));
    assert_eq!(reason(&e).1, json!("notSponsorRequest"));
    assert_eq!(f.t.version(&f.agent), v);
    assert_eq!(f.agent_assignments(), now);
    // the carrier that cannot read the sponsor writes nothing
    f.t.k.w.borrow_mut().hide_sponsor = true;
    f.t.k.set_sponsor(&f.acc, &f.t.admin);
    let v = f.t.version(&f.agent);
    ok(f.t.k.schedule());
    assert_eq!(f.t.version(&f.agent), v);
}

#[test]
fn a_new_drone_names_the_stale_wakers() {
    let f = F::new();
    ok(f.link(&f.t.admin, json!({ "waker": f.t.drone })));
    assert_eq!(
        overview_entry(&f.t, &f.t.admin, &f.agent)["wakerStale"],
        json!(false)
    );
    let drone2 = f.t.k.drone_account("drone-two");
    let r = ok(f.t.k.call(
        &f.t.admin,
        "bindDrone",
        json!({ "fleet": f.t.fleet, "drone": drone2 }),
        Via::Request,
    ));
    assert_eq!(r["staleWakers"], json!([f.agent]));
    assert_eq!(
        overview_entry(&f.t, &f.t.admin, &f.agent)["wakerStale"],
        json!(true)
    );
    // a caller who does not read the drone's account sees the mark all the same
    let view = ok(f.t.k.call(&f.t.op, "overview", json!({}), Via::Request));
    assert_eq!(view["fleets"][0]["drone"], Value::Null, "{view}");
    assert_eq!(
        overview_entry(&f.t, &f.t.op, &f.agent)["wakerStale"],
        json!(true)
    );
    ok(f.link(&f.t.admin, json!({ "waker": drone2 })));
    for who in [&f.t.admin, &f.t.op] {
        assert_eq!(
            overview_entry(&f.t, who, &f.agent)["wakerStale"],
            json!(false)
        );
    }
    // the schedule keeps the mark when the fleet's drone changes otherwise
    ok(f.link(&f.t.admin, json!({ "waker": f.t.drone })));
    assert_eq!(f.attr("wakerStale"), json!(true));
    f.t.k
        .w
        .borrow_mut()
        .objs
        .get_mut(&f.agent)
        .unwrap()
        .attrs
        .remove("wakerStale");
    ok(f.t.k.schedule());
    assert_eq!(f.attr("wakerStale"), json!(true));
    assert_eq!(
        overview_entry(&f.t, &f.t.op, &f.agent)["wakerStale"],
        json!(true)
    );
}

// ---------------------------------------------------------------------------------------------
// Declarations of the job parts and of the hooks

/// The rights of `i3cm/module.ts` as (profile, art, type), read from the file.
fn declared_rights() -> Vec<(String, String, String)> {
    let ts = include_str!("../../../i3cm/module.ts");
    let start = ts.find("export const profiles").unwrap();
    let end = start + ts[start..].find("\n];").unwrap();
    let list = |line: &str, key: &str| -> Vec<String> {
        let i = line.find(&format!("{key}: [")).unwrap() + key.len() + 3;
        line[i..]
            .split(']')
            .next()
            .unwrap()
            .split(',')
            .map(|x| x.trim().trim_matches('"').to_string())
            .filter(|x| !x.is_empty())
            .collect()
    };
    let mut out = Vec::new();
    let mut profile = String::new();
    for line in ts[start..end].lines() {
        if let Some(i) = line.find("{ name: \"") {
            profile = line[i + 9..].split('"').next().unwrap().to_string();
        }
        if line.contains("sign: \"+\"") {
            for art in list(line, "art") {
                for t in list(line, "types") {
                    out.push((profile.clone(), art.clone(), t));
                }
            }
        }
    }
    out
}

/// The hooks of `i3cm/module.ts` as (type, on, end, op).
fn declared_hooks() -> Vec<(String, String, Option<String>, String)> {
    let ts = include_str!("../../../i3cm/module.ts");
    let start = ts.find("export const hooks").unwrap();
    let block = &ts[start..start + ts[start..].find("\n];").unwrap()];
    let field = |line: &str, key: &str| -> Option<String> {
        let i = line.find(&format!("{key}: \""))? + key.len() + 3;
        Some(line[i..].split('"').next()?.to_string())
    };
    block
        .lines()
        .filter_map(|l| {
            Some((
                field(l, "type")?,
                field(l, "on")?,
                field(l, "end"),
                field(l, "op").unwrap_or_default(),
            ))
        })
        .collect()
}

/// The classes of `i3cm/types/flotte.ts` with their attributes and ends, as
/// (type, name, is an end).
fn declared_fields() -> Vec<(String, String, bool)> {
    let types = include_str!("../../../i3cm/types/flotte.ts");
    let mut class = String::new();
    let mut out = Vec::new();
    for line in types.lines() {
        if let Some(rest) = line.strip_prefix("export class ") {
            class = format!("flotte:{}", rest.split_whitespace().next().unwrap());
            continue;
        }
        let l = line.trim();
        if class.is_empty() || l.starts_with("//") || l.starts_with('*') || l.starts_with("/*") {
            continue;
        }
        // `@indexed name?: T;` and `name!: T;`
        if !(l.contains(':') && l.ends_with(';')) {
            continue;
        }
        let decl = l
            .split_whitespace()
            .find(|w| w.contains(':') && !w.starts_with('@'))
            .unwrap_or(l);
        let name = decl.split(['?', '!', ':']).next().unwrap().trim();
        if name.is_empty() || !name.chars().all(|c| c.is_alphanumeric()) {
            continue;
        }
        out.push((class.clone(), name.to_string(), line.contains(": Ref<")));
    }
    out
}

/// Every type of the module some profile other than `system` may write has the hooks `create`,
/// `update` and `delete`, and one `link` and one `unlink` per end it declares, all on `guard`;
/// the session (written by the pane holders and the agent) and the removal (by the drone) are
/// all of them. The two job parts nobody but the carrier writes; they have the hooks all the same,
/// for whoever holds rights from outside the module.
#[test]
fn every_written_type_has_its_hooks() {
    let hooks = declared_hooks();
    let fields = declared_fields();
    let written: std::collections::BTreeSet<String> = declared_rights()
        .into_iter()
        .filter(|(p, a, t)| p != "system" && a == "write" && t.starts_with("flotte:"))
        .map(|(_, _, t)| t)
        .collect();
    assert_eq!(
        written.iter().map(String::as_str).collect::<Vec<_>>(),
        ["flotte:Session", "flotte:WipeJob"]
    );
    let guarded = written
        .into_iter()
        .chain(["flotte:Job".to_string(), "flotte:ScreenJob".to_string()]);
    let has = |t: &str, on: &str, end: Option<&str>| {
        hooks
            .iter()
            .any(|(h, o, e, op)| h == t && o == on && e.as_deref() == end && op == "guard")
    };
    for t in guarded {
        let t = &t;
        for on in ["create", "update", "delete"] {
            assert!(has(t, on, None), "no {on} hook on guard for {t}");
        }
        for (_, end, _) in fields.iter().filter(|(c, _, is_end)| c == t && *is_end) {
            for on in ["link", "unlink"] {
                assert!(has(t, on, Some(end)), "no {on} hook on guard for {t}.{end}");
            }
        }
    }
    // the ends of the job parts, the legacy ones included
    let ends: Vec<&str> = fields
        .iter()
        .filter(|(c, _, e)| *e && (c == "flotte:Job" || c == "flotte:ScreenJob"))
        .map(|(_, n, _)| n.as_str())
        .collect();
    for e in [
        "jobRequestedBy",
        "session",
        "requestedBy",
        "screenRequestedBy",
    ] {
        assert!(ends.contains(&e), "{e} in {ends:?}");
    }
}

/// No profile gives `history` on a job part, neither by name nor through `*`: the versions of a
/// job carry what was typed.
#[test]
fn no_profile_reads_the_history_of_jobs() {
    let ts = include_str!("../../../i3cm/module.ts");
    for (p, a, t) in declared_rights() {
        let on_job = t == "flotte:Job" || t == "flotte:ScreenJob" || t == "*" || t == "flotte:*";
        assert!(
            !(on_job && (a == "history" || a == "*")),
            "{p} gives {a} on {t}"
        );
    }
    assert!(
        !ts.contains("\"history\""),
        "history is named nowhere in module.ts"
    );
}

/// The names of the job parts: every attribute and end but the legacy ones carries its type's
/// prefix, and none is a name of the session, of the other part or of `tasks:Task` (the
/// attributes and ends the module's task writes name, which the CI checks against the catalog).
#[test]
fn the_names_of_the_job_parts_do_not_collide() {
    const LEGACY: &[&str] = &[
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
    ];
    let fields = declared_fields();
    let names = |t: &str| -> Vec<String> {
        fields
            .iter()
            .filter(|(c, _, _)| c == t)
            .map(|(_, n, _)| n.clone())
            .collect()
    };
    let session = names("flotte:Session");
    assert!(session.contains(&"state".to_string()) && session.contains(&"paneRef".to_string()));
    let mut task: Vec<String> = crate::tasks::EMPTY_ATTRS
        .iter()
        .chain(crate::tasks::ENDS.iter())
        .map(|s| s.to_string())
        .collect();
    task.extend(["subject", "status", "role", "description"].map(String::from));
    let parts = [
        ("flotte:Job", "job", 6),
        ("flotte:ScreenJob", "screen", 6),
        ("flotte:WipeJob", "wipe", 2),
    ];
    for (t, prefix, least) in parts {
        let own = names(t);
        assert!(own.len() >= least, "{t}: {own:?}");
        let others: Vec<String> = parts
            .iter()
            .filter(|(o, _, _)| *o != t)
            .flat_map(|(o, _, _)| names(o))
            .collect();
        for n in own
            .iter()
            .filter(|n| !(t == "flotte:Job" && LEGACY.contains(&n.as_str())))
        {
            assert!(
                n.starts_with(prefix) && n[prefix.len()..].starts_with(char::is_uppercase),
                "{t}.{n} without the prefix {prefix}"
            );
            assert!(!session.contains(n), "{t}.{n} is a name of the session");
            assert!(!others.contains(n), "{t}.{n} is a name of another part");
            assert!(!task.contains(n), "{t}.{n} is a name of tasks:Task");
        }
    }
    // the code names the attributes as the types declare them
    for part in [crate::job::Part::Run, crate::job::Part::Screen] {
        let own = names(part.ty());
        for bare in [
            "state",
            "seq",
            "requestedAt",
            "closedAt",
            "paneRef",
            "error",
        ] {
            assert!(
                own.contains(&part.key(bare)),
                "{} has {}",
                part.ty(),
                part.key(bare)
            );
        }
    }
    // the simulated kernel's names are the declared ones
    for (t, sim) in crate::sim::SESSION_PARTS {
        let mut want: Vec<String> = names(t);
        let mut have: Vec<String> = sim.iter().map(|s| s.to_string()).collect();
        want.sort();
        have.sort();
        assert_eq!(have, want, "{t}");
    }
    // red counter-check: a bare `seq` at both part types makes a filter at the session that names
    // it ambiguous; the prefixed names resolve to one type each
    let parts: &[(&str, &[&str])] = &[("flotte:Job", &["seq"]), ("flotte:ScreenJob", &["seq"])];
    assert_eq!(
        error_id(&crate::sim::resolve("flotte:Session", "seq", &[], parts).unwrap_err()),
        "path.ambiguous"
    );
    assert_eq!(
        crate::sim::resolve("flotte:Session", "jobSeq", &[], crate::sim::SESSION_PARTS).unwrap(),
        Some("flotte:Job".to_string())
    );
    let t = T::new();
    assert!(
        t.k.list(
            &t.drone,
            "flotte:Session",
            "jobState = 'open' or screenState = 'open'"
        )
        .is_ok()
    );
}

// ---------------------------------------------------------------------------------------------
// Tasks of the module (role flotte:fleetOperator)

impl T {
    /// Sets attributes of an object's own type directly, as a test arranges a state.
    fn set(&self, id: &str, values: Value) {
        let mut w = self.k.w.borrow_mut();
        let o = w.objs.get_mut(id).unwrap();
        for (k, v) in values.as_object().unwrap() {
            if v.is_null() {
                o.attrs.remove(k);
            } else {
                o.attrs.insert(k.clone(), v.clone());
            }
        }
    }

    /// The session has stood in `state` for `ago` milliseconds.
    fn session_in(&self, state: &str, ago: i64) {
        let since = crate::time::iso(self.k.now() - ago);
        self.set(
            &self.session,
            json!({ "state": state, "stateSince": since }),
        );
    }

    /// The module's task at an object, if one hangs there.
    fn task(&self, id: &str) -> Option<serde_json::Map<String, Value>> {
        self.k.w.borrow().objs[id].of("tasks:Task").cloned()
    }

    fn subject(&self, id: &str) -> String {
        self.task(id)
            .and_then(|t| t.get("subject").and_then(Value::as_str).map(String::from))
            .unwrap_or_default()
    }

    fn assignees(&self, id: &str) -> Vec<String> {
        self.k.w.borrow().targets(id, "assignees")
    }

    /// Moves the clock to the next full minute.
    fn next_minute(&self) {
        self.k.advance(60_000 - self.k.now().rem_euclid(60_000));
    }

    /// A run of `syncTasks` in the next minute. A run takes the time its reads took; the next one
    /// is in another minute.
    fn sync(&self) -> Value {
        if self.k.now().rem_euclid(60_000) != 0 {
            self.next_minute();
        }
        let r = ok(self.k.run_schedule("syncTasks"));
        self.next_minute();
        r
    }

    /// The session is gone past the module, with its snapshots.
    fn forget_session(&self, session: &str) {
        let mut w = self.k.w.borrow_mut();
        let mut gone = vec![session.to_string()];
        gone.extend(
            w.links
                .iter()
                .filter(|l| l.to == session && w.is(&l.from, "flotte:Screen"))
                .map(|l| l.from.clone()),
        );
        w.links
            .retain(|l| !gone.contains(&l.from) && !gone.contains(&l.to));
        for id in gone {
            w.objs.remove(&id);
        }
    }

    /// A run of `syncAccountTasks` at the next minute 30.
    fn sync_accounts(&self) -> Value {
        let now = self.k.now();
        let step = (30 * 60_000 - now.rem_euclid(3_600_000)).rem_euclid(3_600_000);
        self.k.advance(step);
        let r = ok(self.k.run_schedule("syncAccountTasks"));
        self.next_minute();
        r
    }

    /// Moves the clock to a minute `sync` runs in and dates the waiting removal `minutes` back from
    /// there; its new time.
    fn aged(&self, minutes: i64) -> String {
        self.next_minute();
        let at = crate::time::iso(self.k.now() - minutes * 60_000);
        let mut w = self.k.w.borrow_mut();
        let o = w.objs.get_mut(&self.session).unwrap();
        o.parts
            .get_mut("flotte:WipeJob")
            .unwrap()
            .insert("wipeRequestedAt".into(), json!(at));
        at
    }

    /// A person with `flotte:failureAdmin` at the root room.
    fn failure_admin(&self) -> String {
        let p = self.k.person("failure-admin");
        self.k.assign("flotte:failureAdmin", &p, "root");
        p
    }

    fn orders_since(&self, from: usize) -> Vec<Value> {
        self.k.w.borrow().orders[from..]
            .iter()
            .map(|(_, o)| o.clone())
            .collect()
    }

    fn order_count(&self) -> usize {
        self.k.w.borrow().orders.len()
    }
}

/// A further fleet with its own drone, bound and registered.
fn fleet_with_drone(t: &T, name: &str, max: u32) -> String {
    let r = ok(t.k.call(
        &t.admin,
        "createFleet",
        json!({ "name": name, "maxAgents": max }),
        Via::Request,
    ));
    let fleet = s(&r, "fleet");
    let drone = t.k.drone_account(&format!("drone-{name}"));
    ok(t.k.call(
        &t.admin,
        "bindDrone",
        json!({ "fleet": fleet, "drone": drone }),
        Via::Request,
    ));
    ok(t.k.call(
        &drone,
        "registerDrone",
        json!({ "fleet": fleet, "profiles": ["shell"], "droneVersion": crate::VERSION }),
        Via::Request,
    ));
    fleet
}

/// The ops of an order, whether it came as a list or with `expectVersions`.
fn ops_of(order: &Value) -> Vec<Value> {
    order
        .get("ops")
        .and_then(Value::as_array)
        .or(order.as_array())
        .cloned()
        .unwrap_or_default()
}

#[test]
fn a_session_at_a_prompt_gets_a_task_at_its_agent() {
    let t = T::new();
    t.start(&t.op, REF1);
    t.session_in("trust_prompt", 59_000 - 60_000);
    // just come: nothing yet (the run moves the clock into its minute, less than a minute)
    t.set(
        &t.session,
        json!({ "stateSince": crate::time::iso(t.k.now() + 120_000) }),
    );
    t.sync();
    assert!(t.task(&t.agent).is_none(), "not settled: no task");
    t.session_in("trust_prompt", 61_000);
    let from = t.order_count();
    let r = t.sync();
    assert_eq!(r["attached"], json!(1), "{r}");
    let task = t.task(&t.agent).expect("a task at the agent");
    assert_eq!(task["role"], json!("flotte:fleetOperator"));
    assert_eq!(task["status"], json!("open"));
    assert!(
        task["subject"]
            .as_str()
            .unwrap()
            .contains("waits at a trust prompt since")
    );
    assert!(t.task(&t.session).is_none(), "never at the session");
    assert_eq!(t.assignees(&t.agent), vec![t.op.clone()], "the starter");
    // the attach names the eleven other attributes empty, never `description`
    let orders = t.orders_since(from);
    let attach = orders
        .iter()
        .flat_map(ops_of)
        .find(|o| o["op"] == "attach")
        .unwrap();
    let values = attach["values"].as_object().unwrap();
    assert_eq!(values.len(), 14);
    assert!(!values.contains_key("description"));
    assert_eq!(values.values().filter(|v| v.is_null()).count(), 11);
    // a second run without a change writes nothing
    let v = t.version(&t.agent);
    let from = t.order_count();
    t.sync();
    assert_eq!(t.version(&t.agent), v);
    assert!(t.orders_since(from).is_empty(), "no order");
    // running again: the next run unlinks the ten ends and detaches, in one order
    t.session_in("running", 1_000);
    let from = t.order_count();
    let r = t.sync();
    assert_eq!(r["detached"], json!(1), "{r}");
    assert!(t.task(&t.agent).is_none());
    let orders = t.orders_since(from);
    assert_eq!(orders.len(), 1);
    let ops = ops_of(&orders[0]);
    assert_eq!(ops.iter().filter(|o| o["op"] == "unlink").count(), 10);
    assert_eq!(ops.last().unwrap()["op"], json!("detach"));
    assert!(orders[0]["transaction"].is_string(), "{}", orders[0]);
}

#[test]
fn every_state_of_a_session_has_its_piece() {
    for (state, piece) in [
        ("auth_prompt", Some("waits for a sign-in since")),
        ("exited", Some("program ended")),
        ("starting", None),
        ("running", None),
        ("stopped", None),
    ] {
        let t = T::new();
        // the drone has had its minute to tell
        t.k.advance(61_000);
        t.session_in(state, 61_000);
        t.sync();
        match piece {
            Some(p) => assert!(t.subject(&t.agent).contains(p), "{state}"),
            None => assert!(t.task(&t.agent).is_none(), "{state}"),
        }
    }
}

#[test]
fn a_start_that_failed_is_a_task_until_the_next_start() {
    let t = T::new();
    ok(t.k.call(
        &t.op,
        "startSession",
        json!({ "agent": t.agent }),
        Via::Request,
    ));
    t.k.advance(crate::rules::OPEN_TIMEOUT_MS + 1_000);
    ok(t.k.schedule());
    assert_eq!(t.state(), "stopped");
    assert_eq!(t.job_attr(&t.session, "kind"), json!("start"));
    assert_eq!(t.job_attr(&t.session, "state"), json!("failed"));
    t.sync();
    assert!(
        t.subject(&t.agent).contains("start failed"),
        "{}",
        t.subject(&t.agent)
    );
    ok(t.k.call(
        &t.op,
        "startSession",
        json!({ "agent": t.agent }),
        Via::Request,
    ));
    t.sync();
    assert!(t.task(&t.agent).is_none());
}

#[test]
fn several_occasions_make_one_task_in_their_order() {
    let t = T::new();
    t.set(
        &t.agent,
        json!({ "wakerStale": true, "sponsorChanged": true }),
    );
    t.sync();
    let s1 = t.subject(&t.agent);
    assert!(s1.ends_with(": waker stale; sponsor changed"), "{s1}");
    t.set(&t.agent, json!({ "wakerStale": false }));
    let from = t.order_count();
    let r = t.sync();
    assert_eq!(r["updated"], json!(1));
    assert!(t.subject(&t.agent).ends_with(": sponsor changed"));
    // only the subject changes
    let ops: Vec<Value> = t.orders_since(from).iter().flat_map(ops_of).collect();
    assert_eq!(ops.len(), 1);
    assert_eq!(
        ops[0]["types"]["tasks:Task"]
            .as_object()
            .unwrap()
            .keys()
            .collect::<Vec<_>>(),
        vec!["subject"]
    );
    // an occasion of the session comes first, in the same task
    t.start(&t.op, REF1);
    t.session_in("trust_prompt", 61_000);
    t.sync();
    let s = t.subject(&t.agent);
    assert!(
        s.contains(": waits at a trust prompt since") && s.ends_with("; sponsor changed"),
        "{s}"
    );
    assert_eq!(
        t.k.w.borrow().objs[&t.agent]
            .types
            .iter()
            .filter(|x| *x == "tasks:Task")
            .count(),
        1
    );
}

#[test]
fn the_drone_silent_is_a_task_at_the_fleet() {
    let t = T::new();
    ok(t.k.call(
        &t.op,
        "startSession",
        json!({ "agent": t.agent }),
        Via::Request,
    ));
    t.k.advance(crate::rules::OPEN_TIMEOUT_MS + 1_000);
    ok(t.k.schedule());
    let since = t.k.w.borrow().attr(&t.fleet, "droneSilentSince");
    assert!(since.is_string(), "set by tick");
    assert_eq!(t.k.w.borrow().attr(&t.fleet, "boundBy"), json!(t.admin));
    t.sync();
    assert!(
        t.subject(&t.fleet)
            .contains("the drone does not answer since")
    );
    assert_eq!(
        t.assignees(&t.fleet),
        vec![t.admin.clone()],
        "who bound the drone"
    );
    // a second timeout does not write the fleet
    let v = t.version(&t.fleet);
    ok(t.k.call(
        &t.op,
        "startSession",
        json!({ "agent": t.agent }),
        Via::Request,
    ));
    t.k.advance(crate::rules::OPEN_TIMEOUT_MS + 1_000);
    ok(t.k.schedule());
    assert_eq!(t.k.w.borrow().attr(&t.fleet, "droneSilentSince"), since);
    let _ = v;
    // the drone answers: emptied, and the next run detaches
    ok(t.k.call(
        &t.drone,
        "reportState",
        json!({ "session": t.session, "state": "stopped", "paneRef": "" }),
        Via::Request,
    ));
    assert_eq!(
        t.k.w.borrow().attr(&t.fleet, "droneSilentSince"),
        Value::Null
    );
    t.sync();
    assert!(t.task(&t.fleet).is_none());
}

#[test]
fn a_task_without_anyone_to_name() {
    let t = T::new();
    let r = ok(t.k.call(
        &t.admin,
        "addAgent",
        json!({ "fleet": t.fleet, "name": "lone", "profile": "shell" }),
        Via::Request,
    ));
    let agent = s(&r, "agent");
    t.set(&agent, json!({ "wakerStale": true }));
    t.sync();
    assert!(t.task(&agent).is_some());
    assert!(t.assignees(&agent).is_empty());
}

#[test]
fn foreign_and_blocked_tasks_are_left_alone() {
    let t = T::new();
    // a task of another role and one without a role
    for role in [json!("other:role"), Value::Null] {
        let t = T::new();
        {
            let mut w = t.k.w.borrow_mut();
            let o = w.objs.get_mut(&t.agent).unwrap();
            o.types.push("tasks:Task".into());
            let mut m = serde_json::Map::new();
            m.insert("subject".into(), json!("someone else's"));
            m.insert("status".into(), json!("open"));
            if !role.is_null() {
                m.insert("role".into(), role.clone());
            }
            o.parts.insert("tasks:Task".into(), m);
        }
        t.set(&t.agent, json!({ "wakerStale": true }));
        let r = t.sync();
        assert_eq!(r["foreign"], json!(1), "{r}");
        assert_eq!(t.subject(&t.agent), "someone else's");
        t.set(&t.agent, json!({ "wakerStale": false }));
        t.sync();
        assert_eq!(t.subject(&t.agent), "someone else's", "never detached");
    }
    // an own task with a parent: unchanged, blocked
    t.set(&t.agent, json!({ "wakerStale": true }));
    t.sync();
    let parent = t.k.person("parent-holder");
    t.k.w
        .borrow_mut()
        .link("tasks:Task.parent", &t.agent, &parent);
    t.set(
        &t.agent,
        json!({ "wakerStale": false, "sponsorChanged": true }),
    );
    let before = t.subject(&t.agent);
    let r = t.sync();
    assert_eq!(r["blocked"], json!(1), "{r}");
    assert_eq!(t.subject(&t.agent), before);
}

#[test]
fn a_task_the_tasks_module_refuses_costs_only_itself() {
    let t = T::new();
    t.set(&t.agent, json!({ "wakerStale": true }));
    t.k.w.borrow_mut().poison.insert(t.agent.clone());
    let r = t.sync();
    assert_eq!(
        (&r["failed"], &r["attached"]),
        (&json!(1), &json!(0)),
        "{r}"
    );
    assert!(r["firstError"].is_string());
    assert_eq!(t.k.generator("syncTasks").1, 0);
}

#[test]
fn a_task_in_work_or_done_by_hand() {
    let t = T::new();
    t.set(&t.agent, json!({ "wakerStale": true }));
    t.sync();
    {
        let mut w = t.k.w.borrow_mut();
        let m = w
            .objs
            .get_mut(&t.agent)
            .unwrap()
            .parts
            .get_mut("tasks:Task")
            .unwrap();
        m.insert("status".into(), json!("in_progress"));
    }
    let editor = t.k.person("editor");
    t.k.w
        .borrow_mut()
        .link("tasks:Task.editor", &t.agent, &editor);
    t.set(&t.agent, json!({ "sponsorChanged": true }));
    t.sync();
    assert!(
        t.subject(&t.agent)
            .ends_with("waker stale; sponsor changed")
    );
    assert_eq!(t.task(&t.agent).unwrap()["status"], json!("in_progress"));
    assert_eq!(t.k.w.borrow().targets(&t.agent, "editor"), vec![editor]);
    // an own task left `done` (earlier state): open again when the subject changes
    {
        let mut w = t.k.w.borrow_mut();
        let m = w
            .objs
            .get_mut(&t.agent)
            .unwrap()
            .parts
            .get_mut("tasks:Task")
            .unwrap();
        m.insert("status".into(), json!("done"));
    }
    t.set(&t.agent, json!({ "sponsorChanged": false }));
    t.sync();
    assert_eq!(t.task(&t.agent).unwrap()["status"], json!("open"));
}

#[test]
fn as_many_tasks_a_run_as_there_is_time_for() {
    let t = T::new();
    let mut agents = Vec::new();
    for f in 0..3 {
        let fleet = fleet_with_drone(&t, &format!("big{f}"), 20);
        for i in 0..20 {
            let a = ok(t.k.call(
                &t.admin,
                "addAgent",
                json!({ "fleet": fleet, "name": format!("a{i}"), "profile": "shell" }),
                Via::Request,
            ));
            agents.push(s(&a, "agent"));
        }
    }
    for a in &agents {
        t.set(a, json!({ "wakerStale": true }));
    }
    // five calls of 20 ms each: 35 units begin in 3.5 s
    t.k.w.borrow_mut().side_delay = 25;
    let r = t.sync();
    let first = r["attached"].as_u64().unwrap();
    assert!(first > 20 && first < 60, "{r}");
    assert_eq!(r["deferred"].as_u64().unwrap(), 60 - first, "{r}");
    assert!(r.get("phase").is_none());
    let r = t.sync();
    assert_eq!(r["attached"].as_u64().unwrap(), 60 - first, "{r}");
    assert!(agents.iter().all(|a| t.task(a).is_some()));
}

#[test]
fn the_subject_never_carries_a_secret_and_stays_short() {
    let t = T::new();
    t.start(&t.op, REF1);
    ok(t.keys(&t.op, "SECRET-INPUT-4711"));
    t.session_in("trust_prompt", 61_000);
    let long = "n".repeat(40);
    t.set(&t.fleet, json!({ "name": long }));
    t.set(&t.agent, json!({ "name": long, "wakerStale": true, "sponsorChanged": true, "accountActive": false, "enrollError": "host_down" }));
    t.sync();
    let s = t.subject(&t.agent);
    assert!(s.chars().count() <= 200, "{s}");
    assert!(!s.contains('\n'));
    for bad in ["SECRET-INPUT-4711", t.account.as_str(), t.op.as_str()] {
        assert!(!s.contains(bad), "{s} contains {bad}");
    }
}

#[test]
fn a_removed_agent_has_no_occasion_but_a_removal_that_does_not_get_on() {
    let t = T::new();
    t.set(&t.agent, json!({ "wakerStale": true }));
    t.sync();
    assert!(t.task(&t.agent).is_some());
    t.remove();
    t.sync();
    assert!(t.task(&t.agent).is_none(), "removed: the task goes");
    let silent = t.k.w.borrow().attr(&t.fleet, "droneSilentSince");
    // 29 minutes: a working drone may still be at it
    t.aged(29);
    t.sync();
    assert!(t.task(&t.agent).is_none(), "29 minutes");
    let asked = t.aged(31);
    t.sync();
    assert_eq!(
        t.subject(&t.agent),
        format!(
            "Fleet alpha, agent builder: removal waiting since {}Z",
            &asked[..16]
        )
    );
    assert_eq!(
        t.k.w.borrow().attr(&t.fleet, "droneSilentSince"),
        silent,
        "the drone's silence is another matter"
    );
    // once the kernel gave the removal up, the case stands in its failure list, not here
    t.wipe_fails(true);
    t.sync();
    assert!(t.task(&t.agent).is_none(), "failed for good: no task");
    // tried again, it is old and has no failure: the task is back
    let admin = t.failure_admin();
    ok(t.k.resolve_failure(&admin, &t.session, "flotte:WipeJob", false));
    t.sync();
    assert!(t.subject(&t.agent).contains("removal waiting since"));
    // and goes with the agent
    assert_eq!(wipe_all(&t.k, &t.drone), 1);
    t.sync();
    assert!(!t.k.w.borrow().objs.contains_key(&t.agent));
}

/// A task of 0.6.0 (`removal failed`) is taken off, or gets the new subject when the removal does
/// not get on.
#[test]
fn a_task_of_the_earlier_failed_removal_goes_or_is_rewritten() {
    for (minutes, stays) in [(1, false), (31, true)] {
        let t = T::new();
        t.set(&t.agent, json!({ "wakerStale": true }));
        t.sync();
        t.remove();
        t.k.w
            .borrow_mut()
            .objs
            .get_mut(&t.agent)
            .unwrap()
            .parts
            .get_mut("tasks:Task")
            .unwrap()
            .insert(
                "subject".into(),
                json!("Fleet alpha, agent builder: removal failed 2026-12-20T10:15Z"),
            );
        t.aged(minutes);
        t.sync();
        assert_eq!(t.task(&t.agent).is_some(), stays, "{minutes} minutes");
        if stays {
            assert!(!t.subject(&t.agent).contains("removal failed"));
            assert!(t.subject(&t.agent).contains("removal waiting since"));
        }
    }
}

#[test]
fn bind_drone_writes_who_bound_and_the_overview_shows_tasks_to_their_readers() {
    let t = T::new();
    assert_eq!(t.k.w.borrow().attr(&t.fleet, "boundBy"), json!(t.admin));
    t.set(&t.agent, json!({ "wakerStale": true }));
    t.sync();
    let ov = ok(t.k.call(&t.admin, "overview", json!({}), Via::Request));
    assert!(
        ov["fleets"][0]["agents"][0]["task"]["subject"]
            .as_str()
            .unwrap()
            .contains("waker stale")
    );
    let ov = ok(t.k.call(&t.op, "overview", json!({}), Via::Request));
    assert_eq!(
        ov["fleets"][0]["agents"][0]["task"],
        Value::Null,
        "the operator does not read tasks"
    );
    let fo = t.k.person("fleet-operator");
    t.k.assign("flotte:fleetOperator", &fo, &t.fleet_room);
    let ov = ok(t.k.call(&fo, "overview", json!({}), Via::Request));
    assert!(ov["fleets"][0]["agents"][0]["task"].is_object());
    // the named filter lists it
    let l =
        t.k.list(
            &fo,
            "tasks:Task",
            "role = 'flotte:fleetOperator' and @tasks:open",
        )
        .unwrap();
    assert_eq!(l.len(), 1);
}

/// The kernel runs the `update` hooks of every type an object carries: `guard` lets the update of
/// the task through, and nothing else with it.
#[test]
fn people_work_on_the_task_and_write_nothing_of_the_module_with_it() {
    let t = T::new();
    t.set(&t.agent, json!({ "wakerStale": true }));
    t.set(
        &t.fleet,
        json!({ "droneSilentSince": crate::time::iso(t.k.now()) }),
    );
    t.sync();
    let fo = t.k.person("fleet-operator");
    t.k.assign("flotte:fleetOperator", &fo, &t.fleet_room);
    for id in [&t.agent, &t.fleet] {
        assert!(t.task(id).is_some(), "a task at {id}");
        for (who, status) in [(&fo, "in_progress"), (&t.admin, "waiting")] {
            ok(t.k.patch(who, id, "tasks:Task", json!({ "status": status })));
            assert_eq!(t.task(id).unwrap()["status"], json!(status));
        }
        // the tasks module still refuses to tick it off
        assert_eq!(
            eid(t
                .k
                .patch(&fo, id, "tasks:Task", json!({ "status": "done" }))),
            "tasks.status_reserved"
        );
    }
    let tenant_admin = t.k.person("tenant-admin");
    t.k.assign("test:tenantAdmin", &tenant_admin, "root");
    let task = json!({ "status": "open" });
    for types in [
        json!({ "flotte:Agent": { "wakerStale": false } }),
        json!({ "tasks:Task": task, "flotte:Agent": { "wakerStale": false } }),
        json!({ "tasks:Task": task, "base:Object": {} }),
        json!({ "other:Part": {} }),
        json!({}),
    ] {
        let p = json!({ "phase": "before", "on": "update", "type": "flotte:Agent", "id": t.agent,
            "op": { "op": "update", "id": t.agent, "types": types } });
        assert_eq!(
            guard_says(&t, &tenant_admin, p),
            "flotte.managed",
            "{types}"
        );
    }
    // only the event `update` passes, only with the operation it names, and only at the types the
    // module puts tasks on: a task someone put on a session is not written, or its versions would
    // hold up the jobs
    let types = json!({ "tasks:Task": task });
    for (ty, on, op) in [
        ("flotte:Agent", "create", "attach"),
        ("flotte:Agent", "delete", "update"),
        ("flotte:Agent", "update", "create"),
        ("flotte:Agent", "text", "update"),
        ("flotte:Session", "update", "update"),
        ("flotte:Job", "update", "update"),
        ("flotte:Screen", "update", "update"),
    ] {
        let p = json!({ "phase": "before", "on": on, "type": ty, "id": t.agent,
            "op": { "op": op, "id": t.agent, "types": types } });
        assert_eq!(
            guard_says(&t, &t.admin, p),
            "flotte.managed",
            "{ty} {on} {op}"
        );
    }
}

/// The simulator runs hooks as the kernel does: those of every type the object carries, also when
/// the operation names a type of another module only.
#[test]
fn an_update_runs_the_hooks_of_every_type_of_the_object() {
    let t = T::new();
    let tenant_admin = t.k.person("tenant-admin");
    t.k.assign("test:tenantAdmin", &tenant_admin, "root");
    {
        let mut w = t.k.w.borrow_mut();
        let o = w.objs.get_mut(&t.agent).unwrap();
        o.types.push("other:Part".into());
        o.parts.insert("other:Part".into(), serde_json::Map::new());
    }
    let order = json!([{ "op": "update", "id": t.agent, "types": { "other:Part": {} } }]);
    let r = t.k.w.borrow_mut().apply(&tenant_admin, &order);
    assert_eq!(eid(r), "flotte.managed");
}

/// A known limit: the hooks of the tasks module run in every write of an object that carries a
/// task. When it refuses one, the operation that writes the agent or fleet is lost with it.
#[test]
fn a_refusing_tasks_module_stops_writes_of_the_object_with_the_task() {
    let t = T::new();
    t.set(
        &t.fleet,
        json!({ "droneSilentSince": crate::time::iso(t.k.now()) }),
    );
    t.sync();
    assert!(t.task(&t.fleet).is_some());
    ok(t.k.call(
        &t.op,
        "startSession",
        json!({ "agent": t.agent }),
        Via::Request,
    ));
    let job = t.current(&s(&t.open_jobs()[0], "id"));
    t.k.w.borrow_mut().poison.insert(t.fleet.clone());
    assert_eq!(eid(t.claim(&job)), "tasks.refused");
    t.k.w.borrow_mut().poison.clear();
    ok(t.claim(&job));
}

/// Writing a job keeps who asked for it as a text and touches no end, whether the part is there
/// or not.
#[test]
fn the_requester_of_a_job_is_a_text() {
    let session = json!({ "id": "s", "types": ["flotte:Session", "flotte:Job", "flotte:ScreenJob"],
        "parts": [
            { "type": "flotte:Job", "attributes": { "jobKind": "keys", "jobState": "done", "jobSeq": 3 } },
            { "type": "flotte:ScreenJob", "attributes": { "screenState": "done", "screenSeq": 3 } },
        ] });
    let bare = json!({ "id": "s", "types": ["flotte:Session"], "parts": [] });
    for (part, name) in [
        (Part::Run, "jobRequester"),
        (Part::Screen, "screenRequester"),
    ] {
        let (ops, seq) = job::write("s", &session, part, "stop", "p", 0, Default::default());
        assert_eq!((ops.len(), seq), (1, 4), "{ops:?}");
        assert_eq!(ops[0]["types"][part.ty()][name], json!("p"));
        let (ops, seq) = job::write("s", &bare, part, "stop", "p", 0, Default::default());
        assert_eq!((ops.len(), seq), (1, 1), "{ops:?}");
        assert_eq!(ops[0]["values"][name], json!("p"));
        // taking the part off ends the end of 0.5.0 unseen: a link left there would stop it
        assert_eq!(
            job::detach("s", part),
            [
                json!({ "op": "unlink", "id": "s", "end": part.requested_by(),
                    "reference": format!("{}.{}", part.ty(), part.requested_by()) }),
                json!({ "op": "detach", "id": "s", "type": part.ty() })
            ]
        );
    }
}

#[test]
fn an_account_that_calls_the_sync_itself_gets_nothing() {
    let t = T::new();
    t.set(&t.agent, json!({ "wakerStale": true }));
    let tenant_admin = t.k.person("tenant-admin");
    t.k.assign("test:tenantAdmin", &tenant_admin, "root");
    for who in [&t.admin, &tenant_admin] {
        for op in ["syncTasks", "syncAccountTasks"] {
            let from = t.order_count();
            let r = t.k.call(who, op, json!({}), Via::Request);
            match r {
                Ok(v) => assert_eq!(v, json!({}), "{op}"),
                Err(e) => assert_eq!(error_id(&e), "rights.denied", "{op}"),
            }
            assert!(t.orders_since(from).is_empty());
        }
    }
    assert!(t.task(&t.agent).is_none());
}

#[test]
fn subjects_name_every_piece_and_split_back() {
    let pieces: Vec<String> = [
        "waits at a trust prompt since 2026-12-20T10:15Z",
        "account off",
        "enrolment failed",
        "waker stale",
        "sponsor changed",
        "code retried",
        "token ends 2027-01-03",
        "profile ended",
    ]
    .map(String::from)
    .to_vec();
    let long = "x".repeat(40);
    let s = crate::tasks::subject(&long, Some(&long), &pieces);
    assert!(s.chars().count() <= 200, "{s}");
    assert_eq!(
        crate::tasks::pieces(&s).unwrap(),
        pieces,
        "the pieces stay whole"
    );
    let two = crate::tasks::subject(&long, Some(&long), &pieces[3..5]);
    assert!(two.contains(&long), "two pieces: names unshortened");
    assert_eq!(
        crate::tasks::subject("f", Some("a"), &pieces[3..5]),
        "Fleet f, agent a: waker stale; sponsor changed"
    );
}

#[test]
fn a_slow_run_stops_in_time_and_keeps_what_it_wrote() {
    let t = T::new();
    let slow = fleet_with_drone(&t, "slow", 20);
    let mut agents = Vec::new();
    // each with an account whose sponsor the run has to read before it names anyone
    for i in 0..15 {
        let a = ok(t.k.call(
            &t.admin,
            "addAgent",
            json!({ "fleet": slow, "name": format!("s{i}"), "profile": "shell" }),
            Via::Request,
        ));
        let acc =
            t.k.module_agent_account(&format!("s{i}"), "otheragents", &t.admin);
        ok(t.k.call(
            &t.admin,
            "linkAccount",
            json!({ "agent": a["agent"], "account": acc }),
            Via::Request,
        ));
        agents.push(s(&a, "agent"));
    }
    for a in &agents {
        t.set(a, json!({ "wakerStale": true }));
    }
    t.k.w.borrow_mut().read_delay = 400;
    let r = t.sync();
    assert!(r["deferred"].as_u64().unwrap() > 0, "{r}");
    let done = agents.iter().filter(|a| t.task(a).is_some()).count();
    assert!(done > 0 && done < agents.len(), "{done}");
    assert_eq!(t.k.generator("syncTasks").1, 0, "no failure");
    // at least one more each run
    for _ in 0..agents.len() {
        t.sync();
    }
    assert!(agents.iter().all(|a| t.task(a).is_some()));
    assert!(agents.iter().all(|a| t.assignees(a) == [t.admin.clone()]));
    // reads so slow that the lists alone take most of the time: still one task a run
    let t = T::new();
    t.set(&t.agent, json!({ "wakerStale": true }));
    t.k.w.borrow_mut().read_delay = 1_000;
    let r = t.sync();
    assert_eq!(r["attached"], json!(1), "{r}");
    // slower still: nothing can begin, and the run says so
    let t = T::new();
    t.set(&t.agent, json!({ "wakerStale": true }));
    t.k.w.borrow_mut().read_delay = 1_300;
    assert_eq!(eid(t.k.run_schedule("syncTasks")), "flotte.schedule_slow");
    assert_eq!(t.k.generator("syncTasks").1, 1);
}

#[test]
fn a_tasks_module_without_role_stops_the_runs_and_is_reported() {
    let t = T::new();
    t.set(&t.agent, json!({ "wakerStale": true }));
    t.k.w.borrow_mut().tasks_role = false;
    let from = t.order_count();
    let r = t.sync();
    assert_eq!(r["tasksOutdated"], json!(true), "{r}");
    assert_eq!(t.sync(), json!({ "tasksOutdated": true }));
    assert!(t.orders_since(from).is_empty());
    assert_eq!(t.k.generator("syncTasks").1, 0);
    let ov = ok(t.k.call(&t.admin, "overview", json!({}), Via::Request));
    assert_eq!(ov["health"]["tasksOutdated"], json!(true));
    t.k.w.borrow_mut().tasks_role = true;
    let ov = ok(t.k.call(&t.admin, "overview", json!({}), Via::Request));
    assert_eq!(ov["health"]["tasksOutdated"], json!(false));
    t.sync();
    assert!(t.task(&t.agent).is_some());
}

#[test]
fn the_module_never_names_the_description_and_keeps_a_note() {
    let src = include_str!("tasks.rs");
    let code: String = src
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    let tests_at = code.find("#[cfg(test)]").unwrap_or(code.len());
    assert!(!code[..tests_at].contains("\"description\""));
    let t = T::new();
    t.set(&t.agent, json!({ "wakerStale": true }));
    t.sync();
    t.k.w
        .borrow_mut()
        .objs
        .get_mut(&t.agent)
        .unwrap()
        .parts
        .get_mut("tasks:Task")
        .unwrap()
        .insert("description".into(), json!("a note by hand"));
    t.set(&t.agent, json!({ "sponsorChanged": true }));
    let from = t.order_count();
    t.sync();
    assert_eq!(
        t.task(&t.agent).unwrap()["description"],
        json!("a note by hand")
    );
    for o in t.orders_since(from).iter().flat_map(ops_of) {
        assert!(!o.to_string().contains("description"), "{o}");
    }
}

#[test]
fn the_overview_tells_fleet_administrators_the_state_of_the_schedules() {
    let t = T::new();
    let ov = ok(t.k.call(&t.admin, "overview", json!({}), Via::Request));
    let ops: Vec<&str> = ov["health"]["schedules"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| g["op"].as_str().unwrap())
        .collect();
    assert_eq!(
        ops,
        vec!["endRights", "syncAccountTasks", "syncTasks", "tick"]
    );
    t.k.w
        .borrow_mut()
        .generators
        .get_mut("syncTasks")
        .unwrap()
        .state = "resting".into();
    let ov = ok(t.k.call(&t.admin, "overview", json!({}), Via::Request));
    let g = ov["health"]["schedules"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["op"] == "syncTasks")
        .unwrap()
        .clone();
    assert_eq!(g["state"], json!("resting"));
    assert!(g["id"].is_string());
    let viewer = t.k.person("viewer");
    t.k.assign("flotte:viewer", &viewer, &t.fleet_room);
    for who in [&t.op, &viewer] {
        let ov = ok(t.k.call(who, "overview", json!({}), Via::Request));
        assert_eq!(ov["health"], Value::Null);
    }
}

#[test]
fn a_poisoned_object_holds_up_no_other_and_never_makes_the_schedule_rest() {
    for k in [1usize, 2, 21] {
        for poison_at in [0, k / 2, k - 1] {
            let t = T::new();
            let mut agents = Vec::new();
            for i in 0..k {
                if i % 20 == 0 {
                    fleet_with_drone(&t, &format!("p{i}"), 20);
                }
                let fleets = ok(t.k.call(&t.admin, "overview", json!({}), Via::Request));
                let fleet = fleets["fleets"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|f| f["name"] == format!("p{}", i / 20 * 20))
                    .unwrap()["id"]
                    .clone();
                let a = ok(t.k.call(
                    &t.admin,
                    "addAgent",
                    json!({ "fleet": fleet, "name": format!("p{i}"), "profile": "shell" }),
                    Via::Request,
                ));
                agents.push(s(&a, "agent"));
            }
            for a in &agents {
                t.set(a, json!({ "wakerStale": true }));
            }
            agents.sort();
            let poison = agents.remove(poison_at);
            t.k.w.borrow_mut().poison.insert(poison.clone());
            for n in 0..15 {
                let r = t.sync();
                let first = if n == 0 { k - 1 } else { 0 };
                assert_eq!(r["attached"], json!(first), "k {k}, {poison_at}: {r}");
                assert_eq!(r["failed"], json!(1));
                assert_eq!(t.k.generator("syncTasks"), ("active".to_string(), 0));
            }
            assert!(agents.iter().all(|a| t.task(a).is_some()));
            t.k.w.borrow_mut().poison.clear();
            assert_eq!(t.sync()["attached"], json!(1));
        }
    }
}

/// An object that changes between the run's reading and its lock: planned again as it is then.
#[test]
fn a_change_under_a_run_is_planned_again() {
    let t = T::new();
    t.set(&t.agent, json!({ "wakerStale": true }));
    t.sync();
    t.set(&t.agent, json!({ "sponsorChanged": true }));
    // someone finishes the task by hand meanwhile: open again, in the same order
    t.k.w.borrow_mut().meanwhile = Some((
        t.agent.clone(),
        "tasks:Task",
        json!({ "status": "done", "subject": "by hand" }),
    ));
    let from = t.order_count();
    assert_eq!(t.sync()["updated"], json!(1));
    assert_eq!(t.orders_since(from).len(), 1);
    let task = t.task(&t.agent).unwrap();
    assert_eq!(task["status"], json!("open"));
    assert!(
        t.subject(&t.agent)
            .ends_with("waker stale; sponsor changed")
    );
}

/// Whoever holds an object makes the run neither fail nor run again at once.
#[test]
fn a_passing_conflict_is_no_failure() {
    let t = T::new();
    t.set(&t.agent, json!({ "wakerStale": true }));
    ok(t.k.hold(std::slice::from_ref(&t.agent), 600));
    let runs = |t: &T| {
        let r = t.sync();
        assert_eq!(
            (&r["deferred"], &r["failed"]),
            (&json!(1), &json!(0)),
            "{r}"
        );
        assert!(t.task(&t.agent).is_none());
        assert_eq!(t.k.generator("syncTasks"), ("active".to_string(), 0));
    };
    (0..4).for_each(|_| runs(&t));
    t.k.advance(600_000);
    // a row another order writes: `order.retry` after five seconds, and no second run
    t.k.w.borrow_mut().busy_rows.insert(t.agent.clone());
    t.next_minute();
    let from = t.k.now();
    ok(t.k.run_schedule("syncTasks"));
    assert_eq!(t.k.now() - from, 5_000);
    (0..4).for_each(|_| runs(&t));
    t.k.w.borrow_mut().busy_rows.clear();
    assert_eq!(t.sync()["attached"], json!(1));
}

/// The one assignee the module named follows the occasion; whom a person named stays.
#[test]
fn the_assignee_follows_the_occasion() {
    let t = T::new();
    t.set(&t.agent, json!({ "wakerStale": true }));
    t.sync();
    assert_eq!(
        t.assignees(&t.agent),
        vec![t.admin.clone()],
        "who linked it"
    );
    // an occasion of the session joins: the starter, in one order with the subject
    t.start(&t.op, REF1);
    t.session_in("trust_prompt", 61_000);
    let from = t.order_count();
    t.sync();
    assert_eq!(t.assignees(&t.agent), vec![t.op.clone()]);
    assert_eq!(t.orders_since(from).len(), 1);
    // it goes again: whoever linked the account is back
    t.session_in("running", 1_000);
    t.sync();
    assert_eq!(t.assignees(&t.agent), vec![t.admin.clone()]);
    let from = t.order_count();
    t.sync();
    assert!(t.orders_since(from).is_empty(), "nothing changed: no order");
    // a second assignee by hand: neither is touched
    let other = t.k.person("other");
    t.k.w
        .borrow_mut()
        .link("tasks:Task.assignees", &t.agent, &other);
    t.session_in("trust_prompt", 61_000);
    t.sync();
    let mut both = vec![t.admin.clone(), other.clone()];
    both.sort();
    let mut now = t.assignees(&t.agent);
    now.sort();
    assert_eq!(now, both);
    // the one replaced by hand: it stays
    t.k.w
        .borrow_mut()
        .links
        .retain(|l| !(l.reference == "tasks:Task.assignees" && l.to == t.admin));
    t.session_in("running", 1_000);
    t.sync();
    assert_eq!(t.assignees(&t.agent), [other]);
}

/// A new sponsor replaces whoever linked the account, once: the sponsor after that is no account
/// the module put there.
#[test]
fn a_new_sponsor_becomes_the_assignee_once() {
    let f = F::new();
    let t = &f.t;
    ok(f.link(&t.admin, json!({})));
    t.set(&f.agent, json!({ "wakerStale": true }));
    t.sync();
    assert_eq!(t.assignees(&f.agent), vec![t.admin.clone()]);
    t.k.set_sponsor(&f.acc, &f.admin2);
    t.set(&f.agent, json!({ "sponsorChanged": true }));
    let from = t.order_count();
    t.sync();
    assert_eq!(t.assignees(&f.agent), vec![f.admin2.clone()]);
    assert!(t.subject(&f.agent).ends_with("; sponsor changed"));
    assert_eq!(t.orders_since(from).len(), 1);
    let third = t.k.person("third");
    t.k.set_sponsor(&f.acc, &third);
    t.sync();
    assert_eq!(t.assignees(&f.agent), vec![f.admin2.clone()]);
}

#[test]
fn a_running_agent_that_never_registered_its_pane() {
    let t = T::new();
    t.start(&t.op, REF1);
    t.k.w
        .borrow_mut()
        .links
        .retain(|l| !(l.reference == "flotte:Session.account" && l.from == t.session));
    // a run moves the clock by up to three minutes
    t.session_in("running", 6 * 60_000);
    t.sync();
    assert!(t.task(&t.agent).is_none(), "within ten minutes");
    t.session_in("running", 11 * 60_000);
    t.sync();
    assert!(t.subject(&t.agent).ends_with(": pane not registered"));
    assert_eq!(t.assignees(&t.agent), vec![t.op.clone()], "the starter");
    ok(register(&t.k, &t.account, &t.session));
    t.sync();
    assert!(t.task(&t.agent).is_none(), "registered");
    // without an account nobody registers
    t.k.w
        .borrow_mut()
        .links
        .retain(|l| !(l.reference == "flotte:Session.account" && l.from == t.session));
    t.set(&t.session, json!({ "accountId": null }));
    t.sync();
    assert!(t.task(&t.agent).is_none());
}

#[test]
fn a_profile_that_ended_and_the_order_both_runs_keep() {
    let t = T::new();
    t.set(&t.agent, json!({ "accountAssignment": null }));
    t.sync();
    assert!(t.subject(&t.agent).ends_with(": profile ended"));
    assert_eq!(t.assignees(&t.agent), vec![t.admin.clone()]);
    ok(t.k.call(
        &t.admin,
        "linkAccount",
        json!({ "agent": t.agent, "account": t.account }),
        Via::Request,
    ));
    t.sync();
    assert!(t.task(&t.agent).is_none(), "assigned again");
    // beside a piece of the hourly run: both runs write the same subject
    let (agent, _, acc, _) = made_agent(&t);
    {
        let mut w = t.k.w.borrow_mut();
        let now = w.clock;
        for tok in w.tokens.values_mut().filter(|x| x.account == acc) {
            tok.expires = now + 13 * crate::time::DAY_MS;
        }
    }
    t.set(&agent, json!({ "accountAssignment": null }));
    t.sync_accounts();
    let subject = t.subject(&agent);
    let pieces = crate::tasks::pieces(&subject).unwrap();
    assert!(pieces[0].starts_with("token ends "), "{subject}");
    assert_eq!(pieces[1..], ["profile ended"]);
    let from = t.order_count();
    t.sync();
    t.sync_accounts();
    t.sync();
    assert_eq!(t.subject(&agent), subject);
    assert!(t.orders_since(from).is_empty(), "no run rewrites the other");
}

#[test]
fn a_fleet_that_never_started() {
    let t = T::new();
    let hours = |h: i64| json!({ "requestedAt": crate::time::iso(t.k.now() - h * 3_600_000) });
    let create = |name: &str| {
        s(
            &ok(t.k.call(
                &t.admin,
                "createFleet",
                json!({ "name": name }),
                Via::Request,
            )),
            "fleet",
        )
    };
    let fleet = create("never");
    assert!(t.k.w.borrow().attr(&fleet, "requestedAt").is_string());
    t.set(&fleet, hours(23));
    t.sync();
    assert!(t.task(&fleet).is_none(), "23 hours");
    t.set(&fleet, hours(25));
    t.sync();
    assert!(t.subject(&fleet).contains(": not started since "));
    assert!(t.assignees(&fleet).is_empty(), "nobody bound a drone");
    t.set(&fleet, json!({ "requestedAt": null }));
    t.sync();
    assert!(t.subject(&fleet).ends_with(": not started"));
    ok(t.k.call(
        &t.admin,
        "retireFleet",
        json!({ "fleet": fleet }),
        Via::Request,
    ));
    t.sync();
    assert!(t.task(&fleet).is_none(), "retired");
    // a drone bound, but never registered: whoever bound it, until it registers
    let fleet = create("bound");
    let drone = t.k.drone_account("drone-bound");
    ok(t.k.call(
        &t.admin,
        "bindDrone",
        json!({ "fleet": fleet, "drone": drone }),
        Via::Request,
    ));
    // it has a day from the binding on, however old the fleet is
    t.set(&fleet, hours(1000));
    t.sync();
    assert!(t.task(&fleet).is_none(), "just bound");
    t.k.advance(25 * 3_600_000);
    t.sync();
    assert!(t.subject(&fleet).contains(": not started since "));
    assert_eq!(t.assignees(&fleet), vec![t.admin.clone()]);
    ok(t.k.call(
        &drone,
        "registerDrone",
        json!({ "fleet": fleet, "profiles": ["shell"], "droneVersion": crate::VERSION }),
        Via::Request,
    ));
    t.sync();
    assert!(t.task(&fleet).is_none(), "registered");
}

/// `n` agents with accounts of the module that never redeemed their code: each has the piece
/// `no token`.
fn agents_without_token(t: &T, n: usize) -> Vec<String> {
    let mut agents = Vec::new();
    let mut fleet = String::new();
    for i in 0..n {
        if i % 20 == 0 {
            fleet = fleet_with_drone(t, &format!("h{i}"), 20);
        }
        // the kernel limits the accounts of one sponsor
        let sponsor = t.k.person(&format!("sponsor{i}"));
        t.k.assign("flotte:fleetAdmin", &sponsor, "flotte");
        let a = ok(t.k.call(
            &sponsor,
            "addAgent",
            json!({ "fleet": fleet, "name": format!("h{i}"), "profile": "shell" }),
            Via::Request,
        ));
        ok(t.k.call(
            &sponsor,
            "createAccount",
            json!({ "agent": a["agent"] }),
            Via::Request,
        ));
        agents.push(s(&a, "agent"));
    }
    t.k.advance(2 * 3_600_000);
    agents
}

#[test]
fn the_hourly_run_reaches_every_agent_however_slow() {
    let t = T::new();
    let agents = agents_without_token(&t, 40);
    t.k.w.borrow_mut().info_delay = 500;
    let mut runs = 0;
    while agents.iter().any(|a| t.task(a).is_none()) {
        let r = t.sync_accounts();
        let deferred = r["deferred"].as_u64().unwrap();
        assert!((36..40).contains(&deferred), "four in two seconds: {r}");
        runs += 1;
        assert!(runs <= 40, "each agent comes first at some time");
    }
    assert!(agents.iter().all(|a| t.subject(a).ends_with(": no token")));
    assert_eq!(t.k.generator("syncAccountTasks").1, 0);
    // an account the kernel says nothing about: its task stays as it is, and the run says so
    let a = &agents[0];
    let acc = t.k.w.borrow().targets(a, "account")[0].clone();
    t.k.w.borrow_mut().info_delay = 0;
    let origin = t.k.w.borrow().attr(&acc, "origin");
    t.set(&acc, json!({ "origin": "module:elsewhere" }));
    let v = t.version(a);
    assert_eq!(t.sync_accounts()["failed"], json!(1));
    assert_eq!(t.version(a), v);
    t.set(&acc, json!({ "origin": origin }));
    for a in &agents {
        t.set(a, json!({ "wakerStale": true }));
    }
    let r = t.sync_accounts();
    assert_eq!(
        (&r["updated"], &r["failed"]),
        (&json!(40), &json!(0)),
        "{r}"
    );
}

/// Another order changes the session between the run's reading and the agent's lock: the task says
/// what is, not what was.
#[test]
fn a_task_follows_what_changed_while_the_run_waited() {
    let t = T::new();
    let meanwhile = |id: &str, part: &'static str, set: Value| {
        t.k.w.borrow_mut().meanwhile = Some((id.to_string(), part, set));
    };
    // the session goes on: no task, though the run had planned one
    t.session_in("trust_prompt", 61_000);
    meanwhile(&t.session, "flotte:Session", json!({ "state": "running" }));
    let r = t.sync();
    assert_eq!((&r["attached"], &r["deferred"]), (&json!(0), &json!(0)));
    assert!(t.task(&t.agent).is_none(), "{}", t.subject(&t.agent));
    // it waits for something else
    t.session_in("trust_prompt", 61_000);
    meanwhile(
        &t.session,
        "flotte:Session",
        json!({ "state": "auth_prompt" }),
    );
    assert_eq!(t.sync()["attached"], json!(1));
    let subject = t.subject(&t.agent);
    assert!(subject.contains("waits for a sign-in since"), "{subject}");
    // the agent itself, and the name of its fleet
    t.session_in("running", 1_000);
    t.set(&t.agent, json!({ "wakerStale": true }));
    meanwhile(
        &t.agent,
        "flotte:Agent",
        json!({ "wakerStale": false, "sponsorChanged": true }),
    );
    t.sync();
    assert!(t.subject(&t.agent).ends_with(": sponsor changed"));
    t.set(&t.agent, json!({ "wakerStale": true }));
    meanwhile(&t.fleet, "flotte:Fleet", json!({ "name": "renamed" }));
    t.sync();
    let subject = t.subject(&t.agent);
    assert!(subject.starts_with("Fleet renamed, agent "), "{subject}");
}

#[test]
fn the_hourly_run_plans_anew_under_the_lock_too() {
    let t = T::new();
    let agents = agents_without_token(&t, 1);
    let a = &agents[0];
    let now = crate::time::iso(t.k.now() + 3_600_000);
    // a new code came meanwhile: no token is what is expected
    t.k.w.borrow_mut().meanwhile = Some((a.clone(), "flotte:Agent", json!({ "codeAt": now })));
    assert_eq!(t.sync_accounts()["attached"], json!(0));
    assert!(t.task(a).is_none(), "{}", t.subject(a));
    t.set(a, json!({ "codeAt": null }));
    // it got an account the module did not make: the hourly run leaves it alone
    t.k.w.borrow_mut().meanwhile = Some((
        a.clone(),
        "flotte:Agent",
        json!({ "accountOrigin": "linked" }),
    ));
    let r = t.sync_accounts();
    assert_eq!((&r["attached"], &r["failed"]), (&json!(0), &json!(0)));
    assert!(t.task(a).is_none(), "{}", t.subject(a));
    t.set(a, json!({ "accountOrigin": crate::ORIGIN }));
    assert_eq!(t.sync_accounts()["attached"], json!(1));
    assert!(t.subject(a).ends_with(": no token"));
}

#[test]
fn a_poisoned_agent_never_makes_the_hourly_run_rest() {
    let t = T::new();
    let agents = agents_without_token(&t, 10);
    let poison = agents[5].clone();
    t.k.w.borrow_mut().poison.insert(poison.clone());
    for _ in 0..12 {
        assert_eq!(t.sync_accounts()["failed"], json!(1));
        assert_eq!(t.k.generator("syncAccountTasks").1, 0);
        for a in agents.iter().filter(|a| **a != poison) {
            assert!(t.task(a).is_some(), "{a}");
        }
    }
}

#[test]
fn the_hourly_run_reads_the_accounts_the_module_made() {
    let t = T::new();
    let (agent, _, acc, _) = made_agent(&t);
    // a token that ends in 13 days: A7
    {
        let mut w = t.k.w.borrow_mut();
        let now = w.clock;
        for tok in w.tokens.values_mut().filter(|x| x.account == acc) {
            tok.expires = now + 13 * crate::time::DAY_MS;
        }
    }
    let r = t.sync_accounts();
    assert_eq!(r["attached"], json!(1), "{r}");
    assert!(
        t.subject(&agent).contains("token ends "),
        "{}",
        t.subject(&agent)
    );
    // syncTasks keeps the piece of the hourly run
    t.set(&agent, json!({ "wakerStale": true }));
    t.sync();
    let s = t.subject(&agent);
    assert!(
        s.contains("waker stale") && s.contains("token ends "),
        "{s}"
    );
    t.set(&agent, json!({ "wakerStale": false }));
    t.sync();
    assert!(t.subject(&agent).ends_with(&format!(
        ": {}",
        crate::tasks::pieces(&t.subject(&agent)).unwrap().join("; ")
    )));
    assert!(
        t.task(&agent).is_some(),
        "the piece of the hourly run keeps the task"
    );
    // 15 days: nothing; the hourly run detaches
    {
        let mut w = t.k.w.borrow_mut();
        let now = w.clock;
        for tok in w.tokens.values_mut().filter(|x| x.account == acc) {
            tok.expires = now + 15 * crate::time::DAY_MS;
        }
    }
    t.sync_accounts();
    assert!(t.task(&agent).is_none(), "{}", t.subject(&agent));
}

#[test]
fn no_token_counts_only_after_the_code_lived() {
    let t = T::new();
    let r = ok(t.k.call(
        &t.admin,
        "addAgent",
        json!({ "fleet": t.fleet, "name": "fresh", "profile": "shell" }),
        Via::Request,
    ));
    let agent = s(&r, "agent");
    ok(t.k.call(
        &t.admin,
        "createAccount",
        json!({ "agent": agent }),
        Via::Request,
    ));
    let first = t.k.w.borrow().attr(&agent, "codeAt");
    assert!(first.is_string(), "createAccount writes codeAt");
    t.k.advance(60_000);
    ok(t.k.call(
        &t.admin,
        "issueCode",
        json!({ "agent": agent }),
        Via::Request,
    ));
    let second = t.k.w.borrow().attr(&agent, "codeAt");
    assert!(
        second.is_string() && second != first,
        "issueCode writes codeAt"
    );
    // the thresholds, on the facts as the hourly run reads them
    let now = 10 * crate::time::DAY_MS;
    let info = json!({ "tokens": 0, "attemptsAfterUse": 0 });
    let facts = |code_at: Option<i64>| crate::tasks::AgentFacts {
        account_id: "x".into(),
        assignment: true,
        code_at,
        info: Some(info.clone()),
        ..Default::default()
    };
    let no_token = |code_at| {
        crate::tasks::agent_pieces(&facts(code_at), now)
            .0
            .contains(&"no token".to_string())
    };
    assert!(!no_token(Some(now - 10 * 60_000)), "a code 10 minutes old");
    assert!(no_token(Some(now - 61 * 60_000)), "a code 61 minutes old");
    assert!(no_token(None), "no codeAt (earlier versions)");
    // attempts with a used code
    let mut f = facts(None);
    f.info = Some(
        json!({ "tokens": 1, "attemptsAfterUse": 2, "tokenExpires": crate::time::iso(now + 30 * crate::time::DAY_MS) }),
    );
    assert_eq!(
        crate::tasks::agent_pieces(&f, now).0,
        vec!["code retried".to_string()]
    );
}

// ---------------------------------------------------------------------------------------------
// Jobs as parts of the session

fn params(e: &str) -> Value {
    serde_json::from_str::<Value>(e).unwrap()["params"].clone()
}

#[test]
fn a_job_is_attached_then_overwritten_naming_every_attribute() {
    let t = T::new();
    let from = t.order_count();
    let r = ok(t.k.call(
        &t.op,
        "startSession",
        json!({ "agent": t.agent }),
        Via::Request,
    ));
    assert_eq!(jid(&r), (t.session.clone(), 1));
    assert_eq!(t.job_attr(&t.session, "kind"), json!("start"));
    assert_eq!(t.job_attr(&t.session, "state"), json!("open"));
    let attach = t
        .orders_since(from)
        .iter()
        .flat_map(ops_of)
        .find(|o| o["op"] == "attach" && o["type"] == "flotte:Job")
        .expect("attach of the job part");
    let names: Vec<String> = attach["values"]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    for n in [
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
    ] {
        assert!(names.contains(&n.to_string()), "{n} in {names:?}");
    }
    t.drone_does("start", REF1, None);
    let from = t.order_count();
    let r = ok(t.k.call(
        &t.op,
        "stopSession",
        json!({ "agent": t.agent }),
        Via::Request,
    ));
    assert_eq!(jid(&r), (t.session.clone(), 2));
    let update = t
        .orders_since(from)
        .iter()
        .flat_map(ops_of)
        .find(|o| o["op"] == "update" && o["types"].get("flotte:Job").is_some())
        .unwrap();
    assert_eq!(
        update["types"]["flotte:Job"].as_object().unwrap().len(),
        13,
        "{update}"
    );
    // no order of the module names a legacy attribute
    const LEGACY: [&str; 9] = [
        "kind",
        "state",
        "requestedAt",
        "claimedAt",
        "closedAt",
        "paneRef",
        "payload",
        "enter",
        "error",
    ];
    for (_, order) in t.k.w.borrow().orders.iter() {
        for o in ops_of(order) {
            for ty in ["flotte:Job"] {
                let values = o
                    .get("values")
                    .filter(|_| o["type"] == ty)
                    .or(o.get("types").and_then(|x| x.get(ty)));
                if let Some(v) = values.and_then(Value::as_object) {
                    for l in LEGACY {
                        assert!(!v.contains_key(l), "{o}");
                    }
                }
            }
            if o["op"] == "link" || o["op"] == "unlink" {
                let r = o["reference"].as_str().unwrap_or_default();
                assert!(
                    r != "flotte:Job.session" && r != "flotte:Job.requestedBy",
                    "{o}"
                );
                // nor an end that only noted who did something (before 0.6.0)
                let end = o["end"].as_str().unwrap_or_default();
                for e in ["startedBy", "jobRequestedBy", "screenRequestedBy"] {
                    assert!(end != e && !r.ends_with(&format!(".{e}")), "{o}");
                }
            }
        }
    }
}

#[test]
fn input_rules_over_the_job_part() {
    let t = T::new();
    t.start(&t.op, REF1);
    let k1 = jid(&ok(t.keys(&t.op, "first")));
    // open or claimed keys: input_pending
    assert_eq!(eid(t.keys(&t.op, "second")), "flotte.input_pending");
    ok(t.claim(&k1));
    assert_eq!(
        t.job_attr(&t.session, "payload"),
        Value::Null,
        "cleared at the claim"
    );
    assert_eq!(t.job_attr(&t.session, "inputLength"), json!(5));
    assert!(t.job_attr(&t.session, "inputAt").is_string());
    assert_eq!(eid(t.keys(&t.op, "second")), "flotte.input_pending");
    ok(t.report(&k1, json!({ "outcome": "done", "part": "run" })));
    let k2 = jid(&ok(t.keys(&t.op, "second")));
    assert_eq!(k2.1, k1.1 + 1);
    assert_eq!(
        t.job_attr(&t.session, "payload"),
        json!("second"),
        "the old input is overwritten"
    );
    // a stop over open keys: the keys are displaced, the payload goes
    let st = jid(&ok(t.k.call(
        &t.op,
        "stopSession",
        json!({ "agent": t.agent }),
        Via::Request,
    )));
    assert_eq!(st.1, k2.1 + 1);
    assert_eq!(t.job_attr(&t.session, "payload"), Value::Null);
    assert_eq!(t.job_attr(&t.session, "kind"), json!("stop"));
    // keys over an open stop: the stop has ended the pane rights of the run, so the route
    // refuses before the module looks at the job
    assert_eq!(eid(t.keys(&t.op, "x")), "rights.denied");
    // a report on the displaced keys: job_closed, nothing written
    let v = t.version(&t.session);
    assert_eq!(
        eid(t.report(&k2, json!({ "outcome": "done", "part": "run" }))),
        "flotte.job_closed"
    );
    assert_eq!(t.version(&t.session), v);
}

#[test]
fn a_stop_displaces_claimed_keys() {
    let t = T::new();
    t.start(&t.op, REF1);
    let k = jid(&ok(t.keys(&t.op, "x")));
    ok(t.claim(&k));
    let st = jid(&ok(t.k.call(
        &t.op,
        "stopSession",
        json!({ "agent": t.agent }),
        Via::Request,
    )));
    assert_eq!(st.1, k.1 + 1);
    assert_eq!(t.job_attr(&t.session, "state"), json!("open"));
    let v = t.version(&t.session);
    assert_eq!(
        eid(t.report(&k, json!({ "outcome": "done" }))),
        "flotte.job_closed"
    );
    assert_eq!(t.version(&t.session), v);
}

#[test]
fn claims_need_the_right_number() {
    let t = T::new();
    t.start(&t.op, REF1);
    let k = jid(&ok(t.keys(&t.op, "x")));
    assert_eq!(eid(t.claim(&(k.0.clone(), k.1 + 1))), "flotte.job_taken");
    assert_eq!(
        eid(t
            .k
            .call(&t.drone, "claimJob", json!({ "job": k.0 }), Via::Request)),
        "flotte.drone_outdated"
    );
    assert_eq!(
        eid(t.k.call(
            &t.drone,
            "reportJob",
            json!({ "job": k.0, "outcome": "done" }),
            Via::Request
        )),
        "flotte.drone_outdated"
    );
    let c = ok(t.claim(&k));
    assert_eq!(
        (c["job"].clone(), c["seq"].clone()),
        (json!(k.0), json!(k.1))
    );
    assert_eq!(c["payload"], json!("x"), "the answer carries the input");
}

#[test]
fn a_code_waits_for_a_start() {
    let f = F::new();
    ok(f.link(&f.t.admin, json!({})));
    f.with_seal_key();
    ok(f.t.k.call(
        &f.t.op,
        "startSession",
        json!({ "agent": f.agent }),
        Via::Request,
    ));
    let e = f.deliver(Some(SEALED)).unwrap_err();
    assert!(
        ["flotte.job_pending", "flotte.session_busy"].contains(&error_id(&e).as_str()),
        "{e}"
    );
}

#[test]
fn a_snapshot_job_hangs_beside_an_input() {
    let t = T::new();
    t.start(&t.op, REF1);
    ok(t.keys(&t.op, "x"));
    t.k.advance(11_000);
    let r = ok(t.k.pane_show(&t.op, &t.account));
    assert!(r["job"].is_string(), "{r}");
    let w = t.k.w.borrow();
    let o = &w.objs[&t.session];
    assert!(o.carries("flotte:Job") && o.carries("flotte:ScreenJob"));
    assert_eq!(
        o.of("flotte:ScreenJob").unwrap()["screenPaneRef"],
        json!(REF1)
    );
}

#[test]
fn the_snapshot_budget_counts_per_day() {
    let t = T::new();
    t.start(&t.op, REF1);
    let w = &t.k.w;
    // 200 snapshots today already
    {
        let mut w = w.borrow_mut();
        let now = w.clock;
        let o = w.objs.get_mut(&t.session).unwrap();
        let m = o.parts.get_mut("flotte:ScreenJob");
        let day = crate::time::day(now);
        match m {
            Some(m) => {
                m.insert("screenDay".into(), json!(day));
                m.insert("screenCount".into(), json!(200));
            }
            None => {
                o.types.push("flotte:ScreenJob".into());
                let mut m = serde_json::Map::new();
                m.insert("screenState".into(), json!("done"));
                m.insert("screenSeq".into(), json!(1));
                m.insert("screenDay".into(), json!(day));
                m.insert("screenCount".into(), json!(200));
                o.parts.insert("flotte:ScreenJob".into(), m);
            }
        }
    }
    t.k.advance(11_000);
    let r = t.k.pane_show(&t.op, &t.account);
    let refused = match &r {
        Ok(v) => v.get("job").is_none(),
        Err(_) => true,
    };
    assert!(refused, "the 201st snapshot of a day: {r:?}");
    // the next day starts at 1
    t.k.advance(crate::time::DAY_MS);
    let r = ok(t.k.pane_show(&t.op, &t.account));
    assert!(r["job"].is_string(), "{r}");
    assert_eq!(t.job_attr(&t.session, "screenCount"), json!(1));
}

#[test]
fn tick_keeps_an_ended_part_a_day() {
    let t = T::new();
    t.start(&t.op, REF1);
    let k = jid(&ok(t.keys(&t.op, "x")));
    ok(t.claim(&k));
    ok(t.report(&k, json!({ "outcome": "done" })));
    t.k.advance(crate::time::DAY_MS - 60_000);
    ok(t.k.schedule());
    assert!(t.k.w.borrow().objs[&t.session].carries("flotte:Job"));
    t.k.advance(2 * 60_000);
    ok(t.k.schedule());
    assert!(
        !t.k.w.borrow().objs[&t.session].carries("flotte:Job"),
        "detached after a day"
    );
}

#[test]
fn the_jobs_data_source() {
    let t = T::new();
    t.start(&t.op, REF1);
    let r =
        ok(t.k.call(&t.op, "jobs", json!({ "session": t.session }), Via::Request));
    assert_eq!(r["session"], json!(t.session));
    assert_eq!(r["job"]["jobKind"], json!("start"));
    assert!(r.get("screen").is_some());
    let viewer = t.k.person("viewer");
    t.k.assign("flotte:viewer", &viewer, &t.fleet_room);
    assert_eq!(
        eid(t.k.call(
            &viewer,
            "jobs",
            json!({ "session": t.session }),
            Via::Request
        )),
        "rights.denied"
    );
}

#[test]
fn an_older_drone_is_refused() {
    let t = T::new();
    let v = t.version(&t.fleet);
    let e =
        t.k.call(
            &t.drone,
            "registerDrone",
            json!({ "fleet": t.fleet, "profiles": ["shell"], "droneVersion": "0.4.3" }),
            Via::Request,
        )
        .unwrap_err();
    assert_eq!(error_id(&e), "flotte.drone_outdated");
    assert_eq!(params(&e)["needs"], json!(crate::rules::OLDEST_DRONE));
    assert_eq!(t.version(&t.fleet), v);
}

/// The protocol decides whether a drone registers, not the module's version: one that speaks it
/// registers, and the upgrade leaves its fleet and what runs there alone; one of 0.6.0, which knows
/// nothing of the removals under a lock, is refused, and its fleet stops until a newer one comes.
#[test]
fn the_protocol_not_the_version_decides_about_a_drone() {
    let t = T::new();
    let register = |version: &str| {
        t.k.call(
            &t.drone,
            "registerDrone",
            json!({ "fleet": t.fleet, "profiles": ["shell", "demo-agent"], "droneVersion": version }),
            Via::Request,
        )
    };
    ok(register("0.7.0"));
    t.start(&t.op, REF1);
    let r = ok(t.k.upgrade_from("0.7.0"));
    assert_eq!(r["fleetsStopped"], json!(0), "{r}");
    assert_eq!(t.k.w.borrow().attr(&t.fleet, "state"), json!("running"));
    assert_eq!(t.state(), "running", "the session goes on");
    let k = jid(&ok(t.keys(&t.op, "x")));
    ok(t.claim(&k));
    ok(t.report(&k, json!({ "outcome": "done" })));

    assert_eq!(eid(register("0.6.0")), "flotte.drone_outdated");
    t.set(&t.fleet, json!({ "droneVersion": "0.6.0" }));
    let r = ok(t.k.upgrade_from("0.6.0"));
    assert_eq!(r["fleetsStopped"], json!(1), "{r}");
    assert_eq!(t.k.w.borrow().attr(&t.fleet, "state"), json!("stopped"));
}

#[test]
fn deadlines_not_states_block() {
    let t = T::new();
    t.start(&t.op, REF1);
    ok(t.keys(&t.op, "x"));
    t.k.advance(29_000);
    assert_eq!(eid(t.keys(&t.op, "y")), "flotte.input_pending");
    t.k.advance(2_000);
    ok(t.keys(&t.op, "y"));
    // a start open for more than five minutes no longer blocks
    let t = T::new();
    ok(t.k.call(
        &t.op,
        "startSession",
        json!({ "agent": t.agent }),
        Via::Request,
    ));
    t.k.advance(crate::rules::OPEN_TIMEOUT_MS + 1_000);
    t.set(&t.session, json!({ "state": "stopped" }));
    let r = ok(t.k.call(
        &t.op,
        "startSession",
        json!({ "agent": t.agent }),
        Via::Request,
    ));
    assert_eq!(r["seq"], json!(2));
}

#[test]
fn a_hovering_enrolment() {
    let f = F::new();
    ok(f.link(&f.t.admin, json!({})));
    f.with_seal_key();
    let job = jid(&ok(f.deliver(Some(SEALED))));
    f.claim(&job);
    f.t.k.advance(crate::rules::CLAIM_TIMEOUT_MS + 1_000);
    ok(f.t.k.schedule());
    assert_eq!(f.t.job_attr(&job.0, "state"), json!("unknown"));
    // three minutes after the claim
    f.t.k.advance(60_000 - 1_000);
    // a stop finds the session stopped first; the start meets the job
    let e =
        f.t.k
            .call(
                &f.t.op,
                "startSession",
                json!({ "agent": f.agent }),
                Via::Request,
            )
            .unwrap_err();
    assert_eq!(error_id(&e), "flotte.job_pending");
    assert_eq!(params(&e)["kind"], json!("enroll"));
    assert_eq!(params(&e)["retryAfter"], json!(420));
    // a new delivery is written over it; the late report of the old one is closed
    let newer = jid(&ok(f.deliver(Some(SEALED))));
    assert_eq!(newer.1, job.1 + 1);
    let before = f.attr("enroll");
    assert_eq!(
        eid(f.report(&job, json!({ "outcome": "done" }))),
        "flotte.job_closed"
    );
    assert_eq!(f.attr("enroll"), before);
}

#[test]
fn removing_twice_writes_nothing_more() {
    let t = T::new();
    let first = t.remove();
    assert_eq!(
        first,
        json!({ "agent": t.agent, "job": t.session, "seq": null, "state": "wiping", "foreignAccount": null, "accountKept": null })
    );
    let from = t.order_count();
    assert_eq!(t.remove(), first);
    // also while the drone holds the session
    let (lock, _) = lock_wipe(&t.k, &t.drone).unwrap();
    assert_eq!(t.remove(), first);
    ok(t.k.release_lock(&t.drone, &lock));
    assert!(t.orders_since(from).is_empty(), "nothing written");
}

/// A job written between an operation's reading and its order is never overwritten unseen.
#[test]
fn a_job_that_came_in_between_is_not_overwritten() {
    let t = T::new();
    let race = || t.k.w.borrow_mut().race = Some(t.session.clone());
    let agent = json!({ "agent": t.agent });
    race();
    assert_eq!(
        eid(t.k.call(&t.op, "startSession", agent.clone(), Via::Request)),
        "version.changed"
    );
    assert_eq!(t.state(), "stopped", "nothing written");
    t.start(&t.op, REF1);
    let before = t.current(&t.session);
    race();
    assert_eq!(eid(t.keys(&t.op, "x")), "version.changed");
    race();
    assert_eq!(
        eid(t.k.call(&t.op, "stopSession", agent.clone(), Via::Request)),
        "version.changed"
    );
    race();
    assert_eq!(
        eid(t.k.call(&t.admin, "removeAgent", agent, Via::Request)),
        "version.changed"
    );
    assert_eq!(t.current(&t.session), before);
    ok(t.keys(&t.op, "again"));
    // a delivery
    let f = F::new();
    ok(f.link(&f.t.admin, json!({})));
    f.with_seal_key();
    f.t.k.w.borrow_mut().race = Some(f.session.clone());
    assert_eq!(eid(f.deliver(Some(SEALED))), "version.changed");
    ok(f.deliver(Some(SEALED)));
}

/// What a page that follows a pane costs does not grow with the fleet, and the budget of the
/// fleet counts over its sessions.
#[test]
fn following_a_pane_does_not_read_the_fleet() {
    let t = T::new();
    t.start(&t.op, REF1);
    ok(t.k.pane_show(&t.op, &t.account));
    t.drone_does("screen", REF1, Some("text"));
    let cost = |fresh: bool| {
        if !fresh {
            t.k.advance(60_000);
        }
        t.k.w.borrow_mut().read_delay = 1;
        let from = t.k.now();
        let r = ok(t.k.pane_show(&t.op, &t.account));
        let spent = t.k.now() - from;
        t.k.w.borrow_mut().read_delay = 0;
        assert_eq!(r.get("job").is_none(), fresh, "{r}");
        if !fresh {
            t.drone_does("screen", REF1, Some("text"));
        }
        spent
    };
    let (fresh, stale) = (cost(true), cost(false));
    let mut other = String::new();
    for i in 0..5 {
        let a = ok(t.k.call(
            &t.admin,
            "addAgent",
            json!({ "fleet": t.fleet, "name": format!("more{i}"), "profile": "shell" }),
            Via::Request,
        ));
        other = s(&a, "session");
    }
    assert_eq!((cost(true), cost(false)), (fresh, stale));
    {
        let mut w = t.k.w.borrow_mut();
        let day = crate::time::day(w.clock);
        let o = w.objs.get_mut(&other).unwrap();
        o.types.push("flotte:ScreenJob".into());
        let part =
            json!({ "screenState": "done", "screenSeq": 1, "screenDay": day, "screenCount": 500 });
        o.parts
            .insert("flotte:ScreenJob".into(), part.as_object().unwrap().clone());
    }
    t.k.advance(60_000);
    let r = ok(t.k.pane_show(&t.op, &t.account));
    assert_eq!(r["budget"], json!(true), "{r}");
}

#[test]
fn a_stop_over_a_running_stop() {
    let t = T::new();
    t.start(&t.op, REF1);
    let st = jid(&ok(t.k.call(
        &t.op,
        "stopSession",
        json!({ "agent": t.agent }),
        Via::Request,
    )));
    t.k.advance(10_000);
    let v = t.version(&t.session);
    let again = jid(&ok(t.k.call(
        &t.op,
        "stopSession",
        json!({ "agent": t.agent }),
        Via::Request,
    )));
    assert_eq!(again, st);
    assert_eq!(t.version(&t.session), v);
    ok(t.claim(&st));
    assert_eq!(
        jid(&ok(t.k.call(
            &t.op,
            "stopSession",
            json!({ "agent": t.agent }),
            Via::Request
        ))),
        st
    );
}

#[test]
fn a_stop_over_a_claimed_start_that_ends_unknown() {
    let t = T::new();
    ok(t.k.call(
        &t.op,
        "startSession",
        json!({ "agent": t.agent }),
        Via::Request,
    ));
    let start = t.current(&t.session);
    ok(t.claim(&start));
    let st = jid(&ok(t.k.call(
        &t.op,
        "stopSession",
        json!({ "agent": t.agent }),
        Via::Request,
    )));
    ok(t.claim(&st));
    t.k.advance(crate::rules::CLAIM_TIMEOUT_MS + 1_000);
    ok(t.k.schedule());
    assert_eq!(t.job_attr(&t.session, "state"), json!("unknown"));
    assert_eq!(t.state(), "starting");
    // seven minutes after stateSince, not before
    let since = crate::time::parse(
        t.k.w
            .borrow()
            .attr(&t.session, "stateSince")
            .as_str()
            .unwrap(),
    )
    .unwrap();
    let until = since + crate::rules::STARTING_ORPHAN_MS;
    t.k.advance(until - t.k.now() - 1_000);
    ok(t.k.schedule());
    assert_eq!(t.state(), "starting");
    t.k.advance(2_000);
    ok(t.k.schedule());
    assert_eq!(t.state(), "stopped");
}

#[test]
fn the_payload_is_empty_at_every_end() {
    for end in ["done", "failed", "expired", "unknown"] {
        let t = T::new();
        t.start(&t.op, REF1);
        let k = jid(&ok(t.keys(&t.op, "secret-ish")));
        match end {
            "done" | "failed" => {
                ok(t.claim(&k));
                let mut p = json!({ "outcome": end });
                if end == "failed" {
                    p["error"] = json!("host_down");
                }
                ok(t.report(&k, p));
            }
            "expired" => {
                t.k.advance(31_000);
                ok(t.k.schedule());
            }
            _ => {
                ok(t.claim(&k));
                t.k.advance(crate::rules::CLAIM_TIMEOUT_MS + 1_000);
                ok(t.k.schedule());
            }
        }
        assert_eq!(t.job_attr(&t.session, "state"), json!(end));
        assert_eq!(t.job_attr(&t.session, "payload"), Value::Null, "{end}");
        assert_eq!(t.job_attr(&t.session, "kind"), json!("keys"));
        assert!(t.job_attr(&t.session, "closedAt").is_string(), "{end}");
    }
}

#[test]
fn the_filters_of_the_job_parts() {
    let t = T::new();
    let jobs = |t: &T| {
        t.k.list(&t.drone, "flotte:Session", "jobState = 'open'")
            .unwrap()
            .len()
    };
    let screens = |t: &T| {
        t.k.list(&t.drone, "flotte:Session", "screenState = 'open'")
            .unwrap()
            .len()
    };
    assert_eq!((jobs(&t), screens(&t)), (0, 0), "no part: in none");
    ok(t.k.call(
        &t.op,
        "startSession",
        json!({ "agent": t.agent }),
        Via::Request,
    ));
    assert_eq!((jobs(&t), screens(&t)), (1, 0));
    t.drone_does("start", REF1, None);
    ok(t.keys(&t.op, "x"));
    t.k.advance(11_000);
    ok(t.k.pane_show(&t.op, &t.account));
    assert_eq!((jobs(&t), screens(&t)), (1, 1), "both open: in both");
    // the module's filters as declared
    let ts = include_str!("../../../i3cm/module.ts");
    assert!(ts.contains("jobs: { type: \"flotte:Session\", where: \"jobState = 'open'\" }"));
    assert!(
        ts.contains("screenJobs: { type: \"flotte:Session\", where: \"screenState = 'open'\" }")
    );
    assert!(!ts.contains("where: \"state = 'open'\""));
}

/// A session with both job parts and a part of another module the pane holders do not write; the
/// starter, and someone the pane is shared with to write.
fn a_session_with_a_foreign_part() -> (T, String) {
    let t = T::new();
    t.start(&t.op, REF1);
    let writer = t.k.person("writer");
    ok(t.k.call(
        &t.op,
        "sharePane",
        json!({ "agent": t.agent, "to": writer, "mode": "write" }),
        Via::Request,
    ));
    let k = jid(&ok(t.keys(&t.op, "x")));
    ok(t.claim(&k));
    ok(t.report(&k, json!({ "outcome": "done" })));
    t.k.advance(11_000);
    ok(t.k.pane_show(&t.op, &t.account));
    {
        let mut w = t.k.w.borrow_mut();
        let o = w.objs.get_mut(&t.session).unwrap();
        o.types.push("tasks:Task".into());
        o.parts.insert("tasks:Task".into(), serde_json::Map::new());
    }
    for who in [&t.op, &writer] {
        let w = t.k.w.borrow();
        for part in ["flotte:Job", "flotte:ScreenJob", "tasks:Task"] {
            assert!(w.is(&t.session, part), "{part} is on the session");
            assert!(!w.may(who, &t.session, &format!("write@{part}")), "{part}");
        }
    }
    (t, writer)
}

/// The entry of the agent in the overview, among the fleets or the sessions shared with the caller.
fn entry_seen_by(t: &T, who: &str) -> Value {
    let ov = ok(t.k.call(who, "overview", json!({}), Via::Request));
    let shared = ov["shared"].as_array().and_then(|s| s.first()).cloned();
    shared.unwrap_or_else(|| ov["fleets"][0]["agents"][0].clone())
}

#[test]
fn parts_on_the_session_do_not_stop_its_holders_from_typing() {
    let (t, writer) = a_session_with_a_foreign_part();
    for who in [&t.op, &writer] {
        let e = entry_seen_by(&t, who);
        assert_eq!(e["canWrite"], json!(true), "{e}");
        assert_eq!(e["writeBlockedBy"], json!([]));
        ok(t.keys(who, "y"));
        t.k.advance(31_000);
        t.tick();
    }
    // who only reads the pane types nothing
    let reader = t.k.person("reader");
    ok(t.k.call(
        &t.op,
        "sharePane",
        json!({ "agent": t.agent, "to": reader, "mode": "read" }),
        Via::Request,
    ));
    assert_eq!(eid(t.keys(&reader, "z")), "rights.denied");
    let e = entry_seen_by(&t, &reader);
    assert_eq!(e["canWrite"], json!(false));
    assert_eq!(e["writeBlockedBy"], json!([]));
}

/// The profiles need a kernel with the feature `pane-typed`: one that asks `write` on every type
/// takes the first input, and none once a job is on the session. Nothing is typed or audited then.
#[test]
fn a_kernel_that_asks_for_every_type_stops_all_typing() {
    let t = T::new();
    t.start(&t.op, REF1);
    t.k.w.borrow_mut().untyped_panes = true;
    assert!(t.k.w.borrow().is(&t.session, "flotte:Job"), "the start");
    let before = (t.part("flotte:Job"), t.k.w.borrow().audit.len());
    assert_eq!(eid(t.keys(&t.op, "x")), "rights.denied");
    assert_eq!((t.part("flotte:Job"), t.k.w.borrow().audit.len()), before);
    t.k.w.borrow_mut().untyped_panes = false;
    ok(t.keys(&t.op, "x"));
}

/// The agent's account writes its session only to register its pane: the overview offers it no
/// typing, the route refuses it, and it may register again.
#[test]
fn the_agent_is_offered_no_typing_at_its_own_pane() {
    let t = T::new();
    t.start(&t.op, REF1);
    let me = &t.account;
    assert!(t.k.w.borrow().may(me, &t.session, "write@flotte:Session"));
    let e = entry_seen_by(&t, me);
    assert_eq!(e["session"]["id"], json!(t.session), "{e}");
    assert_eq!(e["canWrite"], json!(false));
    assert_eq!(eid(t.keys(me, "ls")), "flotte.own_pane");
    assert_eq!(entry_seen_by(&t, &t.op)["canWrite"], json!(true));
    // it registers anew with its own token
    t.k.w
        .borrow_mut()
        .links
        .retain(|l| !(l.reference == "flotte:Session.account" && l.from == t.session));
    ok(t.k.order(
        me,
        &json!([{ "op": "link", "reference": "flotte:Session.account", "from": t.session, "to": me }]),
    ));
    ok(t.keys(&t.op, "ls"));
}

/// An agent a person invited gives and ends no rights, also not through the module. A start gives
/// the starter a pane profile, and a stop ends it: the kernel refuses both, and nothing stays.
#[test]
fn an_invited_account_neither_starts_nor_stops_a_session() {
    let t = T::new();
    let invited = t.k.delegated_agent_account("invited");
    t.k.assign("flotte:operator", &invited, &t.fleet_room);
    let call = |op: &str, id: &str| {
        let agent = json!({ "agent": t.agent });
        let e = t.k.call(&invited, op, agent, Via::Request).unwrap_err();
        assert_eq!(error_id(&e), id, "{op}");
        assert_eq!(params(&e)["reason"], json!("delegated"));
        e
    };
    let version = t.version(&t.session);
    call("startSession", "grant.reserved");
    assert_eq!(t.version(&t.session), version);
    t.start(&t.op, REF1);
    let version = t.version(&t.session);
    // the module's own error, which says who can stop it
    let e = call("stopSession", "flotte.invited_agent");
    assert_eq!(params(&e)["kernelError"], json!("grant.reserved"));
    let e: Value = serde_json::from_str(&e).unwrap();
    assert_eq!(e["status"], json!(422));
    assert!(e["hint"].as_str().unwrap().contains("A person"), "{e}");
    assert_eq!(t.version(&t.session), version);
    assert!(
        t.k.w
            .borrow()
            .holds_at(&t.op, "flotte:paneOwner", &t.agent_room())
    );
    // nor does it end a token
    let r = t.k.module_code(&invited, |_, s| {
        s.revoke_tokens(&t.account).map(|n| json!(n))
    });
    assert_eq!(eid(r), "grant.reserved");
    // the person who starts and stops is not affected
    ok(t.k.call(
        &t.op,
        "stopSession",
        json!({ "agent": t.agent }),
        Via::Request,
    ));
}

#[test]
fn an_invited_account_is_refused_by_the_route_though_it_may_write() {
    let t = T::new();
    t.start(&t.op, REF1);
    let invited = t.k.delegated_agent_account("invited");
    // pane rights pass on to people only; the test assigns them as an administrator would
    t.k.assign("flotte:paneWriter", &invited, &t.agent_room());
    t.k.assign("flotte:drone", &invited, &t.fleet_room);
    assert!(
        t.k.w
            .borrow()
            .may(&invited, &t.session, "write@flotte:Session")
    );
    let e = t.keys(&invited, "x").unwrap_err();
    assert_eq!(error_id(&e), "rights.denied");
    assert_eq!(params(&e)["reason"], json!("delegated"));
    // expected deviation: the overview cannot tell (the module does not ask the kernel's input check)
    let ov = ok(t.k.call(&invited, "overview", json!({}), Via::Request));
    let a = ov["shared"]
        .as_array()
        .and_then(|s| s.first())
        .cloned()
        .unwrap_or(ov["fleets"][0]["agents"][0].clone());
    assert_eq!(a["canWrite"], json!(true));
}

#[test]
fn guard_refuses_pane_holders_writing_the_job_parts() {
    let t = T::new();
    t.start(&t.op, REF1);
    ok(t.keys(&t.op, "x"));
    t.k.advance(11_000);
    ok(t.k.pane_show(&t.op, &t.account));
    let writer = t.k.person("writer");
    ok(t.k.call(
        &t.op,
        "sharePane",
        json!({ "agent": t.agent, "to": writer, "mode": "write" }),
        Via::Request,
    ));
    // past the rights, as a tenant administrator's write would come: the hook refuses it
    let past = |who: &str, ops: &Value| {
        let saved = t.k.w.borrow().clone();
        let r = t.k.w.borrow_mut().apply(who, ops);
        *t.k.w.borrow_mut() = saved;
        eid(r)
    };
    for who in [&t.op, &writer] {
        for (ty, attrs) in [
            ("flotte:Job", json!({ "jobKind": "stop" })),
            ("flotte:Job", json!({ "jobState": "done" })),
            ("flotte:Job", json!({ "jobPayload": "rm -rf /" })),
            ("flotte:ScreenJob", json!({ "screenState": "done" })),
        ] {
            assert_eq!(
                eid(t.k.patch(who, &t.session, ty, attrs.clone())),
                "rights.denied",
                "{ty} {attrs}"
            );
            let order = json!([{ "op": "update", "id": t.session, "types": { ty: attrs } }]);
            assert_eq!(past(who, &order), "flotte.managed", "{order}");
        }
        // the one type they may write
        assert_eq!(
            eid(t.k.patch(
                who,
                &t.session,
                "flotte:Session",
                json!({ "state": "stopped" })
            )),
            "flotte.managed"
        );
        for order in [
            json!([{ "op": "detach", "id": t.session, "type": "flotte:Job" }]),
            json!([{ "op": "detach", "id": t.session, "type": "flotte:ScreenJob" }]),
            json!([{ "op": "unlink", "id": t.session, "end": "jobRequestedBy" }]),
            json!([{ "op": "unlink", "id": t.session, "end": "screenRequestedBy" }]),
            json!([{ "op": "link", "reference": "flotte:Job.jobRequestedBy", "from": t.session, "to": who }]),
            json!([{ "op": "link", "reference": "flotte:ScreenJob.screenRequestedBy", "from": t.session, "to": who }]),
            json!([{ "op": "link", "reference": "flotte:Job.requestedBy", "from": t.session, "to": who }]),
            json!([{ "op": "link", "reference": "flotte:Job.session", "from": t.session, "to": t.session }]),
        ] {
            assert_eq!(eid(t.k.order(who, &order)), "rights.denied", "{order}");
            assert_eq!(past(who, &order), "flotte.managed", "{order}");
        }
    }
}

#[test]
fn the_upgrade_from_the_earlier_versions() {
    let t = T::new();
    t.start(&t.op, REF1);
    // the state an earlier version leaves: job objects of their own, a start under way at a
    // second agent, a delivered enrolment, an agent being removed without a wipe part
    let (agent2, session2, _) = second_agent(&t);
    let old_jobs: Vec<String> = {
        let mut w = t.k.w.borrow_mut();
        let room = w.objs[&t.session].rooms.clone();
        let rooms: Vec<&str> = room.iter().map(String::as_str).collect();
        (0..12)
            .map(|i| {
                w.add(
                    "flotte:Job",
                    json!({ "kind": "keys", "state": if i % 2 == 0 { "done" } else { "open" } }),
                    &rooms,
                )
            })
            .collect()
    };
    t.set(&session2, json!({ "state": "starting" }));
    t.set(
        &t.agent,
        json!({ "enroll": "delivered", "sealedCode": "x" }),
    );
    t.set(&agent2, json!({ "state": "removing" }));
    // an earlier version has no job parts, and its drone is older
    {
        let mut w = t.k.w.borrow_mut();
        for sid in [&session2, &t.session] {
            let o = w.objs.get_mut(sid).unwrap();
            o.types.retain(|x| x != "flotte:Job");
            o.parts.remove("flotte:Job");
        }
    }
    t.set(&t.fleet, json!({ "droneVersion": "0.4.3" }));
    assert_eq!(t.k.w.borrow().attr(&t.fleet, "state"), json!("running"));
    let r = ok(t.k.upgrade());
    // the counts add up over the sections of ten orders
    assert_eq!(
        r,
        json!({ "deletedJobs": 12, "sessionsStopped": 1, "enrolmentsFailed": 1,
            "wipesMoved": 0, "wipesAdded": 1, "fleetsStopped": 1, "accountIdsMoved": 0,
            "removingWithoutSession": 0, "removingInconsistent": 0 })
    );
    {
        let w = t.k.w.borrow();
        for j in &old_jobs {
            assert!(!w.objs.contains_key(j), "old job deleted");
        }
        assert!(
            w.of_type("flotte:Job")
                .iter()
                .all(|j| w.objs[j].carries("flotte:Session")),
            "no job without a session"
        );
    }
    assert_eq!(t.k.w.borrow().attr(&session2, "state"), json!("stopped"));
    assert_eq!(t.k.w.borrow().attr(&t.agent, "enroll"), json!("failed"));
    assert_eq!(
        t.k.w.borrow().attr(&t.agent, "enrollError"),
        json!("drone_timeout")
    );
    assert_eq!(t.k.w.borrow().attr(&t.agent, "sealedCode"), Value::Null);
    {
        let w = t.k.w.borrow();
        assert!(w.is(&session2, "flotte:WipeJob") && !w.is(&session2, "flotte:Job"));
    }
    assert_eq!(t.k.w.borrow().attr(&t.fleet, "state"), json!("stopped"));
    // a second run changes no data: it only ends the ends of the sessions again, unseen
    let from = t.order_count();
    ok(t.k.upgrade());
    assert!(
        t.orders_since(from)
            .iter()
            .flat_map(ops_of)
            .all(|o| o["op"] == "unlink"),
        "{:?}",
        t.orders_since(from)
    );
    // until the new drone registers, nothing starts
    assert_eq!(
        eid(t.k.call(
            &t.op,
            "startSession",
            json!({ "agent": t.agent }),
            Via::Request
        )),
        "flotte.fleet_not_running"
    );
    ok(t.k.call(&t.drone, "registerDrone", json!({ "fleet": t.fleet, "profiles": ["shell", "demo-agent"], "droneVersion": crate::VERSION }), Via::Request));
    assert_eq!(t.k.w.borrow().attr(&t.fleet, "state"), json!("running"));
}

// ---------------------------------------------------------------------------------------------
// Accounts that only did something are named by a text (0.6.0)

/// The references of versions before 0.6.0 that only noted who did something.
const WHO_ENDS: [&str; 3] = [
    "flotte:Session.startedBy",
    "flotte:Job.jobRequestedBy",
    "flotte:ScreenJob.screenRequestedBy",
];

impl T {
    fn who_links(&self) -> usize {
        let w = self.k.w.borrow();
        w.links
            .iter()
            .filter(|l| WHO_ENDS.contains(&l.reference.as_str()))
            .count()
    }

    /// The three texts of a session: starter, who asked for the job, who asked for the snapshot.
    fn who(&self, session: &str) -> [Value; 3] {
        [
            self.k.w.borrow().attr(session, "starter"),
            self.job_attr(session, "requester"),
            self.job_attr(session, "screenRequester"),
        ]
    }

    /// Puts a session into the state of 0.5.0: the accounts at the ends, no texts.
    fn as_in_050(&self, session: &str, who: [Option<&str>; 3]) {
        let mut w = self.k.w.borrow_mut();
        let o = w.objs.get_mut(session).unwrap();
        o.attrs.remove("starter");
        for t in ["flotte:Job", "flotte:ScreenJob"] {
            if !o.carries(t) {
                o.types.push(t.into());
            }
        }
        let done = |v: Value| v.as_object().cloned().unwrap();
        o.parts.insert(
            "flotte:Job".into(),
            done(json!({ "jobKind": "stop", "jobState": "done", "jobSeq": 3 })),
        );
        o.parts.insert(
            "flotte:ScreenJob".into(),
            done(json!({ "screenState": "done", "screenSeq": 2 })),
        );
        for (reference, account) in WHO_ENDS.iter().zip(who) {
            if let Some(a) = account {
                w.link(reference, session, a);
            }
        }
    }
}

/// A start, an input and a snapshot name the caller by a text and link nothing; the answers keep
/// their fields; and the account can be deleted where references protect their target.
#[test]
fn starts_and_jobs_name_the_caller_by_a_text() {
    let t = T::new();
    t.k.w.borrow_mut().protect = true;
    t.start(&t.op, REF1);
    ok(t.keys(&t.op, "x"));
    t.k.advance(11_000);
    ok(t.k.pane_show(&t.op, &t.account));
    assert_eq!(t.who_links(), 0, "no reference to whoever did it");
    let op = json!(t.op);
    assert_eq!(t.who(&t.session), [op.clone(), op.clone(), op.clone()]);
    let answers = |who: &str| {
        let ov = overview_entry(&t, who, &t.agent)["session"]["startedBy"].clone();
        let jobs =
            ok(t.k.call(who, "jobs", json!({ "session": t.session }), Via::Request));
        for (part, name) in [("job", "jobRequester"), ("screen", "screenRequester")] {
            assert!(jobs[part].get(name).is_none(), "one name in the answer");
        }
        (
            ov,
            jobs["job"]["jobRequestedBy"].clone(),
            jobs["screen"]["screenRequestedBy"].clone(),
        )
    };
    assert_eq!(answers(&t.op), (op.clone(), op.clone(), op.clone()));
    t.k.delete_as_admin(&t.op).unwrap();
    assert_eq!(t.who(&t.session), [op.clone(), op.clone(), op], "it stays");
}

/// The starter's account is gone when the session needs a person: the run works, and the task
/// names whom it names without a starter, or nobody.
#[test]
fn a_deleted_starter_is_no_assignee() {
    for linked in [true, false] {
        let t = T::new();
        t.k.w.borrow_mut().protect = true;
        t.start(&t.op, REF1);
        if !linked {
            t.set(&t.agent, json!({ "linkedBy": null }));
        }
        t.k.delete_as_admin(&t.op).unwrap();
        t.session_in("trust_prompt", 61_000);
        let r = t.sync();
        assert_eq!(r["attached"], json!(1), "{r}");
        let want = if linked {
            vec![t.admin.clone()]
        } else {
            vec![]
        };
        assert_eq!(t.assignees(&t.agent), want);
        // the next run has nothing to do either
        let from = t.order_count();
        t.sync();
        assert!(t.orders_since(from).is_empty());
    }
}

/// A starter the carrier does not read, or that is no person, is not linked; one an earlier
/// version linked although it is an agent gives way to a person.
#[test]
fn only_a_readable_person_becomes_the_assignee_as_starter() {
    let t = T::new();
    t.set(&t.agent, json!({ "linkedBy": null }));
    t.start(&t.op, REF1);
    t.k.w.borrow_mut().unseen.insert(t.op.clone());
    t.session_in("trust_prompt", 61_000);
    t.sync();
    assert!(t.task(&t.agent).is_some());
    assert!(t.assignees(&t.agent).is_empty(), "not readable");

    let t = T::new();
    let starter = t.k.agent_account("starter-agent");
    t.k.assign("flotte:operator", &starter, &t.fleet_room);
    t.set(&t.agent, json!({ "linkedBy": null }));
    t.start(&starter, REF1);
    t.session_in("trust_prompt", 61_000);
    t.sync();
    assert!(t.task(&t.agent).is_some());
    assert!(t.assignees(&t.agent).is_empty(), "an agent account");
    t.k.w
        .borrow_mut()
        .link("tasks:Task.assignees", &t.agent, &starter);
    t.set(&t.agent, json!({ "linkedBy": t.admin }));
    t.sync();
    assert_eq!(t.assignees(&t.agent), vec![t.admin.clone()]);
}

/// The upgrade from 0.5.0: in every session, over several sections, the ids move into the texts
/// and every reference ends, also one to an account the carrier does not read; a second run
/// changes nothing; then the accounts can be deleted.
#[test]
fn the_upgrade_turns_references_to_accounts_into_texts() {
    let t = T::new();
    let fleet = fleet_with_drone(&t, "many", 20);
    let mut sessions = vec![t.session.clone()];
    for i in 0..13 {
        let r = ok(t.k.call(
            &t.admin,
            "addAgent",
            json!({ "fleet": fleet, "name": format!("a{i}"), "profile": "shell" }),
            Via::Request,
        ));
        sessions.push(s(&r, "session"));
    }
    let (starter, asker, looker) = (
        t.k.person("starter"),
        t.k.agent_account("asker"),
        t.k.person("looker"),
    );
    let hidden = t.k.person("hidden");
    t.k.w.borrow_mut().unseen.insert(hidden.clone());
    // the last session has no link at all, the one before names an account nobody reads, and the
    // first is without job parts
    let n = sessions.len();
    for (i, sid) in sessions.iter().enumerate().skip(1) {
        let who = if i == n - 1 {
            [None, None, None]
        } else if i == n - 2 {
            [Some(hidden.as_str()), Some(&hidden), Some(&looker)]
        } else {
            [Some(starter.as_str()), Some(&asker), Some(&looker)]
        };
        t.as_in_050(sid, who);
    }
    t.k.w
        .borrow_mut()
        .link("flotte:Session.startedBy", &sessions[0], &starter);
    let accounts = [&starter, &asker, &looker, &hidden];
    // where references protect their target, each of these accounts is held
    t.k.w.borrow_mut().protect = true;
    for a in accounts {
        assert_eq!(
            error_id(&t.k.delete_as_admin(a).unwrap_err()),
            "object.referenced"
        );
    }
    assert!(t.who_links() > 30);

    let r = ok(t.k.upgrade());
    assert_eq!(t.who_links(), 0, "no reference is left");
    // one at the first session, three at eleven, the snapshot's at the one with the hidden account
    assert_eq!(
        r["accountIdsMoved"],
        json!(1 + 3 * (n as i64 - 3) + 1),
        "{r}"
    );
    let check = || {
        assert_eq!(
            t.who(&sessions[0]),
            [json!(starter), Value::Null, Value::Null]
        );
        for sid in &sessions[1..n - 2] {
            assert_eq!(
                t.who(sid),
                [json!(starter), json!(asker), json!(looker)],
                "{sid}"
            );
        }
        assert_eq!(
            t.who(&sessions[n - 2]),
            [Value::Null, Value::Null, json!(looker)]
        );
        assert_eq!(
            t.who(&sessions[n - 1]),
            [Value::Null, Value::Null, Value::Null]
        );
    };
    check();
    let r = ok(t.k.upgrade());
    assert_eq!(r["accountIdsMoved"], json!(0), "{r}");
    check();
    for a in accounts {
        t.k.delete_as_admin(a).unwrap();
    }
    check();
    // and with the accounts gone the upgrade still runs
    ok(t.k.upgrade());
    check();
}

/// A section of the upgrade that is run again with the same state, as after a restart, moves
/// nothing twice and leaves nothing out.
#[test]
fn a_section_of_the_upgrade_runs_twice() {
    let t = T::new();
    t.as_in_050(&t.session, [Some(&t.op), Some(&t.op), Some(&t.op)]);
    let sys = carrier(&t.k);
    let r = ok(crate::ops::migrate(
        &sys,
        &json!({ "state": { "after": "" } }),
    ));
    assert_eq!(r["accountIdsMoved"], json!(3), "{r}");
    let r = ok(crate::ops::migrate(
        &sys,
        &json!({ "state": { "after": "" } }),
    ));
    assert_eq!(r["accountIdsMoved"], json!(0), "{r}");
    let op = json!(t.op);
    assert_eq!(t.who(&t.session), [op.clone(), op.clone(), op]);
    assert_eq!(t.who_links(), 0);
}

/// An upgrade from 0.6.0 or later writes no session. An
/// end that shows an account is moved all the same (an upgrade that a newer version overtook).
#[test]
fn a_later_upgrade_leaves_the_sessions_alone() {
    let t = T::new();
    t.start(&t.op, REF1);
    let (v, from) = (t.version(&t.session), t.order_count());
    for version in ["0.6.0", "0.6.0-rc.1", "0.7.1"] {
        let r = ok(t.k.upgrade_from(version));
        assert_eq!(r["accountIdsMoved"], json!(0), "{r}");
    }
    assert!(t.orders_since(from).is_empty());
    assert_eq!(t.version(&t.session), v);
    // from before 0.6.0, or without a version: every session; an end that is empty stays unwritten
    for version in ["0.5.0", ""] {
        let from = t.order_count();
        ok(t.k.upgrade_from(version));
        let orders = t.orders_since(from);
        let mut ops = orders.iter().flat_map(ops_of);
        assert!(
            ops.any(|o| o["op"] == "unlink" && o["id"] == t.session.as_str()),
            "{version}"
        );
        assert_eq!(t.version(&t.session), v);
    }
    t.as_in_050(&t.session, [Some(&t.op), Some(&t.op), Some(&t.op)]);
    ok(t.k.upgrade_from("0.6.0"));
    assert_eq!(t.who_links(), 0);
    assert_eq!(t.who(&t.session)[0], json!(t.op));
}

/// A part whose end of 0.5.0 still names an account nobody reads can be taken off.
#[test]
fn a_part_with_an_unseen_old_end_is_taken_off() {
    let t = T::new();
    t.start(&t.op, REF1);
    let hidden = t.k.person("hidden");
    {
        let mut w = t.k.w.borrow_mut();
        w.unseen.insert(hidden.clone());
        w.link("flotte:Job.jobRequestedBy", &t.session, &hidden);
    }
    t.k.advance(crate::time::DAY_MS + 60_000);
    ok(t.k.schedule());
    assert!(!t.k.w.borrow().objs[&t.session].carries("flotte:Job"));
    assert_eq!(t.who_links(), 0);
}

/// When the old end shows nothing, the starter comes from the holders of the run (its owner).
#[test]
fn the_upgrade_takes_the_starter_from_the_holders() {
    let t = T::new();
    t.start(&t.op, REF1);
    let guest = t.k.person("guest");
    ok(t.k.call(
        &t.op,
        "sharePane",
        json!({ "agent": t.agent, "to": guest, "mode": "write" }),
        Via::Request,
    ));
    t.k.w.borrow_mut().unseen.insert(t.op.clone());
    t.as_in_050(&t.session, [Some(&t.op), None, None]);
    let r = ok(t.k.upgrade());
    assert_eq!(r["accountIdsMoved"], json!(1), "{r}");
    assert_eq!(t.who_links(), 0);
    assert_eq!(t.who(&t.session)[0], json!(t.op));
    // an end that shows an account wins, and a text that stands is kept
    let other = t.k.person("other");
    t.as_in_050(&t.session, [Some(&other), None, None]);
    ok(t.k.upgrade());
    assert_eq!(t.who(&t.session)[0], json!(other));
    ok(t.k.upgrade());
    assert_eq!(t.who(&t.session)[0], json!(other));
    // without holders of a run nothing is known
    t.set(
        &t.session,
        json!({ "holders": [format!("write:{guest}:x")] }),
    );
    t.as_in_050(&t.session, [None, None, None]);
    ok(t.k.upgrade());
    assert_eq!(t.who(&t.session)[0], Value::Null);
}

/// An account that is switched off is no assignee, whichever way the module came to it: as the
/// starter, as the sponsor or as whoever linked the account; one named before gives way.
#[test]
fn a_switched_off_account_is_no_assignee() {
    let f = F::new();
    let t = &f.t;
    ok(f.link(&t.admin, json!({})));
    t.k.set_sponsor(&f.acc, &f.admin2);
    ok(t.k.call(
        &t.op,
        "startSession",
        json!({ "agent": f.agent }),
        Via::Request,
    ));
    t.set(
        &f.session,
        json!({ "state": "trust_prompt", "stateSince": crate::time::iso(t.k.now() - 61_000) }),
    );
    t.sync();
    assert_eq!(t.assignees(&f.agent), vec![t.op.clone()], "the starter");
    t.set(&t.op, json!({ "deactivated": true }));
    t.sync();
    assert_eq!(t.assignees(&f.agent), vec![f.admin2.clone()], "the sponsor");
    t.set(&f.admin2, json!({ "deactivated": true }));
    t.sync();
    assert_eq!(
        t.assignees(&f.agent),
        vec![t.admin.clone()],
        "who linked it"
    );
    // all three switched off: a new task names nobody
    t.set(&t.admin, json!({ "deactivated": true }));
    t.set(&f.session, json!({ "state": "stopped" }));
    t.sync();
    assert!(t.task(&f.agent).is_none());
    t.set(&f.session, json!({ "state": "trust_prompt" }));
    t.sync();
    assert!(t.task(&f.agent).is_some());
    assert!(t.assignees(&f.agent).is_empty());
}

/// Whoever bound the drone is named at the fleet's task only while their account is on.
#[test]
fn a_switched_off_account_is_no_assignee_at_a_fleet() {
    for off in [false, true] {
        let t = T::new();
        assert_eq!(t.k.w.borrow().attr(&t.fleet, "boundBy"), json!(t.admin));
        t.set(&t.admin, json!({ "deactivated": off }));
        t.set(
            &t.fleet,
            json!({ "droneSilentSince": crate::time::iso(t.k.now()) }),
        );
        t.sync();
        assert!(t.task(&t.fleet).is_some());
        let want = if off { vec![] } else { vec![t.admin.clone()] };
        assert_eq!(t.assignees(&t.fleet), want, "switched off: {off}");
    }
}

// ---------------------------------------------------------------------------------------------
// The removal of an agent as work the kernel counts (0.7.0)

const WIPE: &str = "flotte:WipeJob";
const FAILURE: &str = "flotte:WipeJobFailure";

/// The decorators of each class of `i3cm/types/flotte.ts`, as (type, the line above the class).
fn decorators() -> std::collections::BTreeMap<String, String> {
    let lines: Vec<&str> = include_str!("../../../i3cm/types/flotte.ts")
        .lines()
        .collect();
    lines
        .windows(2)
        .filter_map(|w| {
            let class = w[1].strip_prefix("export class ")?;
            let name = class.split_whitespace().next()?;
            Some((format!("flotte:{name}"), w[0].to_string()))
        })
        .collect()
}

/// The three job parts show open work (`@noFreeze`); only the removal is work the kernel counts.
/// The simulated kernel knows the same processing types.
#[test]
fn only_the_removal_is_a_processing_type() {
    let d = decorators();
    for t in ["flotte:Job", "flotte:ScreenJob", WIPE] {
        assert!(
            d[t].contains("@requires(Session)") && d[t].contains("@noFreeze"),
            "{t}: {}",
            d[t]
        );
    }
    let counted: Vec<&String> = d
        .iter()
        .filter(|(_, l)| l.contains("@retries") || l.contains("@failureContext"))
        .map(|(t, _)| t)
        .collect();
    assert_eq!(counted, [WIPE]);
    assert!(d[WIPE].contains("@retries(5) @failureContext(\"jobs\")"));
    assert_eq!(crate::sim::RETRIES, &[(WIPE, 5, "flotte:jobs")]);
    assert_eq!(crate::sim::failure_type(WIPE), crate::WIPE_FAILURE);
    // the filter the drone locks by is one on that type, or an expired lock would not count
    let ts = include_str!("../../../i3cm/module.ts");
    assert!(
        ts.contains("wipes: { type: \"flotte:WipeJob\", where: \"wipeRequestedAt.exists()\" },")
    );
    assert!(crate::sim::FILTERS.contains(&("flotte:wipes", WIPE, "wipeRequestedAt.exists()")));
    assert!(ts.contains(
        "minKernel: \"0.13.0-beta.1\", kernelFeatures: [\"module-transactions\", \"pane-typed\", \"blockers\"]"
    ));
    assert!(ts.contains(&format!("version: \"{}\"", crate::VERSION)));
}

/// Who holds what on the removal and its failure: nobody but the carrier makes or takes off the
/// part; the failure type is deleted by the carrier (in the module's room) and resolved by
/// `failureAdmin` (at the root), which names no other type.
#[test]
fn the_rights_on_the_removal() {
    let rights = declared_rights();
    let who = |art: &str, t: &str| -> Vec<&str> {
        rights
            .iter()
            .filter(|(_, a, x)| a == art && x == t)
            .map(|(p, _, _)| p.as_str())
            .collect()
    };
    assert_eq!(who("create", WIPE), ["system"]);
    assert_eq!(who("delete", WIPE), ["system"]);
    assert_eq!(who("write", WIPE), ["drone", "system"]);
    assert_eq!(who("read", WIPE), ["fleetAdmin", "drone", "system"]);
    assert_eq!(who("delete", FAILURE), ["failureAdmin", "system"]);
    assert_eq!(
        who("read", FAILURE),
        ["fleetAdmin", "failureAdmin", "system"]
    );
    assert!(who("write", FAILURE).is_empty() && who("create", FAILURE).is_empty());
    let types: std::collections::BTreeSet<&str> = rights
        .iter()
        .filter(|(p, _, _)| p == "failureAdmin")
        .map(|(_, _, t)| t.as_str())
        .collect();
    assert_eq!(types.into_iter().collect::<Vec<_>>(), [FAILURE]);
}

/// Removing an agent whose start is under way is one order: the job ends, the removal hangs, the
/// agent is `removing`.
#[test]
fn removing_ends_the_job_under_way_in_the_same_order() {
    let t = T::new();
    t.start(&t.op, REF1);
    let job = jid(&ok(t.keys(&t.op, "typed")));
    ok(t.claim(&job));
    let from = t.order_count();
    t.remove();
    let orders = t.orders_since(from);
    assert_eq!(orders.len(), 1, "{orders:?}");
    assert_eq!(t.job_attr(&t.session, "state"), json!("expired"));
    assert_eq!(t.job_attr(&t.session, "kind"), json!("keys"));
    assert_eq!(
        t.part(WIPE),
        json!({ "wipeRequestedAt": crate::time::iso(t.k.now()), "wipeRequester": t.admin })
    );
    assert_eq!(t.k.w.borrow().attr(&t.agent, "state"), json!("removing"));
    // the drone hears of the ended job by its number and state, as of any other
    assert_eq!(eid(t.claim(&job)), "flotte.job_expired");
    assert_eq!(
        eid(t.report(&job, json!({ "outcome": "done" }))),
        "flotte.job_closed"
    );
    // an input that waited is gone from the part
    let t = T::new();
    t.start(&t.op, REF1);
    ok(t.keys(&t.op, "typed"));
    t.remove();
    assert_eq!(t.job_attr(&t.session, "payload"), Value::Null);
    assert_eq!(t.job_attr(&t.session, "state"), json!("expired"));
}

/// The drone's report deletes snapshot, session, agent and room at once, and only the drone of
/// that fleet may give it, only for a removal that waits.
#[test]
fn the_report_of_a_removal_deletes_the_agent() {
    let t = T::new();
    let (session, room) = (t.session.clone(), t.agent_room());
    let screen = t.k.w.borrow().targets(&session, "screen")[0].clone();
    let report = |who: &str, session: &str| {
        t.k.call(
            who,
            "reportWipe",
            json!({ "session": session }),
            Via::Request,
        )
    };
    let from = t.order_count();
    assert_eq!(
        eid(report(&t.drone, &session)),
        "flotte.job_closed",
        "an active agent"
    );
    t.set(&t.agent, json!({ "state": "removing" }));
    assert_eq!(
        eid(report(&t.drone, &session)),
        "flotte.job_closed",
        "no removal waits"
    );
    t.set(&t.agent, json!({ "state": "active" }));
    assert!(t.orders_since(from).is_empty());
    t.remove();
    fleet_with_drone(&t, "beta", 2);
    let beta = {
        let w = t.k.w.borrow();
        w.of_type("base:DroneAccount")
            .into_iter()
            .find(|d| *d != t.drone)
            .unwrap()
    };
    let from = t.order_count();
    for who in [&beta, &t.admin, &t.op, &t.account] {
        let e = eid(report(who, &session));
        assert!(
            ["rights.denied", "flotte.not_found", "object.not_found"].contains(&e.as_str()),
            "{who}: {e}"
        );
    }
    assert!(t.orders_since(from).is_empty(), "nothing written");
    let (lock, locked) = lock_wipe(&t.k, &t.drone).unwrap();
    assert_eq!(locked, session);
    // without the lock even its holder is refused
    assert_eq!(eid(report(&t.drone, &session)), "lock.held");
    assert_eq!(
        ok(report_wipe(&t.k, &t.drone, &lock, &session)),
        json!({ "agent": t.agent, "removed": true })
    );
    {
        let w = t.k.w.borrow();
        for id in [&session, &screen, &t.agent, &room] {
            assert!(!w.objs.contains_key(id), "{id} is gone");
        }
        assert!(w.locks.is_empty() && w.attempts.is_empty());
    }
    // reported again: the session is no longer there
    let e = report(&t.drone, &session).unwrap_err();
    assert_eq!(
        serde_json::from_str::<Value>(&e).unwrap()["status"],
        json!(404)
    );
    let r = ok(t.k.call(
        &t.admin,
        "addAgent",
        json!({ "fleet": t.fleet, "name": "next", "profile": "shell" }),
        Via::Request,
    ));
    assert_eq!(r["slot"], json!(0), "the slot is free");
}

/// A failure that hangs at the session does not hold up a report that comes after all.
#[test]
fn a_removal_is_reported_with_the_failure_at_the_session() {
    let t = T::new();
    t.remove();
    let (lock, session) = lock_wipe(&t.k, &t.drone).unwrap();
    ok(t.k.fail(
        &t.drone,
        &session,
        &json!({ "type": WIPE, "message": "pane host refused the removal", "final": true }),
    ));
    assert!(t.k.w.borrow().is(&session, FAILURE));
    ok(report_wipe(&t.k, &t.drone, &lock, &session));
    assert!(!t.k.w.borrow().objs.contains_key(&t.agent));
}

/// Five attempts, the kernel's waiting times between them, then the failure; a lock that expires
/// is an attempt too; tried again, the count starts anew.
#[test]
fn the_kernel_counts_the_attempts_of_a_removal() {
    let t = T::new();
    t.remove();
    for (n, wait) in [(1, 60), (2, 120), (3, 240), (4, 480)] {
        let r = if n == 2 {
            // the drone died: its lock runs out
            lock_wipe(&t.k, &t.drone).unwrap();
            t.k.advance(301_000);
            assert!(lock_wipe(&t.k, &t.drone).is_none(), "waiting");
            json!({ "attempts": 2, "failed": false })
        } else {
            t.wipe_fails(false)
        };
        assert_eq!((&r["attempts"], &r["failed"]), (&json!(n), &json!(false)));
        t.k.advance(wait * 1000 - 1_000);
        assert!(lock_wipe(&t.k, &t.drone).is_none(), "attempt {n} waits");
        t.k.advance(1_000);
    }
    let r = t.wipe_fails(false);
    assert_eq!((&r["attempts"], &r["failed"]), (&json!(5), &json!(true)));
    assert!(lock_wipe(&t.k, &t.drone).is_none(), "failed for good");
    assert_eq!(t.part(FAILURE)["context"], json!("flotte:jobs"));
    let admin = t.failure_admin();
    ok(t.k.resolve_failure(&admin, &t.session, WIPE, false));
    assert_eq!(t.part(FAILURE), Value::Null);
    assert_eq!(t.wipe_fails(false)["attempts"], json!(1));
    // a paused drone finds nothing
    t.k.advance(61_000);
    t.k.w.borrow_mut().paused.insert(t.drone.clone());
    assert!(lock_wipe(&t.k, &t.drone).is_none());
}

/// Trying a failed removal again passes `guard`, discarding it does not; and nobody but the kernel
/// writes the failure type.
#[test]
fn a_failed_removal_is_tried_again_and_never_discarded() {
    let t = T::new();
    t.remove();
    t.wipe_fails(true);
    let admin = t.failure_admin();
    let before = t.part(FAILURE);
    assert_eq!(
        eid(t.k.resolve_failure(&admin, &t.session, WIPE, true)),
        "flotte.wipe_required"
    );
    assert_eq!(t.part(FAILURE), before, "the failure stays in the list");
    assert!(t.k.w.borrow().is(&t.session, WIPE));
    ok(t.k.resolve_failure(&admin, &t.session, WIPE, false));
    assert!(lock_wipe(&t.k, &t.drone).is_some(), "the drone finds it");
}

/// Every failure of a removal is open again, whatever became of the ones before: the list names it,
/// and "Try again" works as often as the removal fails.
#[test]
fn a_removal_is_tried_again_as_often_as_it_fails() {
    let t = T::new();
    t.remove();
    let admin = t.failure_admin();
    for n in 1..=4 {
        t.wipe_fails(true);
        let listed = t.k.failures(&admin);
        assert_eq!(listed.len(), 1, "failure {n}: {listed:?}");
        assert_eq!(t.part(FAILURE)["resolution"], Value::Null);
        ok(t.k.resolve_failure(&admin, &t.session, WIPE, false));
        assert!(t.k.failures(&admin).is_empty());
    }
    let (lock, session) = lock_wipe(&t.k, &t.drone).unwrap();
    ok(report_wipe(&t.k, &t.drone, &lock, &session));
    assert!(!t.k.w.borrow().objs.contains_key(&t.agent));
}

/// The exception of `guard`: an update that names the failure type alone passes at every type of
/// the session; with a second type, at another object or as another event it does not.
#[test]
fn guard_lets_only_the_kernels_note_on_a_failure_pass() {
    let t = T::new();
    t.remove();
    let event = |ty: &str, on: &str, types: Value| {
        json!({ "phase": "before", "on": on, "type": ty, "id": t.session,
            "op": { "op": on, "id": t.session, "types": types } })
    };
    let who = crate::sim::KERNEL;
    let note = json!({ FAILURE: { "resolution": "retried" } });
    for ty in ["flotte:Session", "flotte:Job", "flotte:ScreenJob", WIPE] {
        assert_eq!(guard_says(&t, who, event(ty, "update", note.clone())), "ok");
        for second in ["flotte:Session", WIPE, "tasks:Task"] {
            let mut two = note.clone();
            two[second] = json!({});
            assert_eq!(
                guard_says(&t, who, event(ty, "update", two)),
                "flotte.managed",
                "{ty} with {second}"
            );
        }
        assert_eq!(
            guard_says(&t, who, event(ty, "create", note.clone())),
            "flotte.managed"
        );
    }
    for ty in ["flotte:Agent", "flotte:Fleet", "flotte:Screen"] {
        assert_eq!(
            guard_says(&t, who, event(ty, "update", note.clone())),
            "flotte.managed"
        );
    }
    // the part itself: refused for the drone, the fleet administrator and a tenant administrator
    let tenant_admin = t.k.person("tenant-admin");
    t.k.assign("test:tenantAdmin", &tenant_admin, "root");
    for who in [&t.drone, &tenant_admin] {
        assert_eq!(
            eid(t
                .k
                .patch(who, &t.session, WIPE, json!({ "wipeRequester": "x" }))),
            "flotte.managed"
        );
    }
    let detach = json!([{ "op": "detach", "id": t.session, "type": WIPE }]);
    assert_eq!(
        eid(t.k.order(&tenant_admin, &detach)),
        "flotte.wipe_required"
    );
    for who in [&t.drone, &t.admin] {
        assert_eq!(
            eid(t.k.patch(
                who,
                &t.session,
                "flotte:Session",
                json!({ "state": "stopped" })
            )),
            "rights.denied"
        );
        assert_eq!(eid(t.k.order(who, &detach)), "rights.denied");
    }
    // what lets the note pass: the kernel refuses that type to everyone else, the carrier included
    t.wipe_fails(true);
    let update = json!([{ "op": "update", "id": t.session, "types": note }]);
    let carrier = t.k.w.borrow().carrier.clone();
    for who in [tenant_admin, carrier] {
        let r = t.k.w.borrow_mut().apply(&who, &update);
        assert_eq!(eid(r), "failure.kernel_only");
    }
}

/// No operation gives a job to an agent being removed.
#[test]
fn an_agent_being_removed_takes_no_job() {
    let t = T::new();
    t.start(&t.op, REF1);
    t.remove();
    // the kernel's pane routes no longer find the session: its account is unbound; the operations
    // refuse by themselves (here as if the route still found it)
    t.k.assign("flotte:paneOwner", &t.op, &t.agent_room());
    t.k.assign("test:tenantAdmin", &t.op, "root");
    let from = t.order_count();
    let agent = json!({ "agent": t.agent });
    let pane = json!({ "agent": t.account, "object": t.session });
    let keys = json!({ "agent": t.account, "object": t.session, "keys": "x", "enter": true });
    for (who, op, p, via) in [
        (&t.op, "startSession", agent.clone(), Via::Request),
        (&t.op, "stopSession", agent.clone(), Via::Request),
        (&t.op, "showPane", pane, Via::Pane),
        (&t.op, "sendKeys", keys, Via::Pane),
        (
            &t.admin,
            "deliverCode",
            json!({ "agent": t.agent, "sealed": SEALED }),
            Via::Request,
        ),
    ] {
        assert_eq!(
            eid(t.k.call(who, op, p, via)),
            "flotte.agent_removed",
            "{op}"
        );
    }
    assert!(t.orders_since(from).is_empty(), "nothing written");
    assert!(t.k.w.borrow().is(&t.session, WIPE));
}

/// The schedule leaves a session with a removal alone, however old, and deletes no agent; an agent
/// `removing` without one gets it once.
#[test]
fn the_schedule_keeps_every_removal_at_its_session() {
    let t = T::new();
    t.start(&t.op, REF1);
    ok(t.keys(&t.op, "x"));
    t.remove();
    let v = t.version(&t.session);
    t.k.advance(3 * crate::time::DAY_MS);
    let r = ok(t.k.schedule());
    assert_eq!(r["wipesAdded"], json!(0));
    assert_eq!(t.version(&t.session), v, "nothing written there");
    assert!(t.k.w.borrow().objs.contains_key(&t.agent));
    // also while the drone holds the session: the whole run would be lost otherwise
    lock_wipe(&t.k, &t.drone).unwrap();
    ok(t.k.schedule());

    let t = T::new();
    ok(t.k.call(
        &t.op,
        "startSession",
        json!({ "agent": t.agent }),
        Via::Request,
    ));
    t.set(&t.agent, json!({ "state": "removing" }));
    assert_eq!(ok(t.k.schedule())["wipesAdded"], json!(1));
    assert_eq!(
        t.part(WIPE),
        json!({ "wipeRequestedAt": crate::time::iso(t.k.now()) })
    );
    assert_eq!(t.job_attr(&t.session, "state"), json!("expired"));
    let v = t.version(&t.session);
    assert_eq!(ok(t.k.schedule())["wipesAdded"], json!(0));
    assert_eq!(t.version(&t.session), v);
}

/// An assignment puts every right of its profile at its own room, whatever room the profile names:
/// `failureAdmin` works at the root room only, and a fleet administrator never resolves a failure.
#[test]
fn failures_are_resolved_only_from_the_root_room() {
    let t = T::new();
    t.remove();
    t.wipe_fails(true);
    let low = t.k.person("assigned-below");
    t.k.assign("flotte:failureAdmin", &low, "flotte");
    let high = t.failure_admin();
    let flotte = t.k.w.borrow().flotte.clone();
    let root = t.k.w.borrow().root.clone();
    for (who, at_flotte, at_root) in [
        (&low, true, false),
        (&high, true, true),
        (&t.admin, false, false),
    ] {
        let w = t.k.w.borrow();
        assert_eq!(
            w.right(who, "delete", FAILURE, std::slice::from_ref(&flotte)),
            at_flotte
        );
        assert_eq!(
            w.right(who, "delete", FAILURE, std::slice::from_ref(&root)),
            at_root
        );
    }
    // the right of `fleetAdmin` to read the failure is one at the room `flotte` too
    {
        let w = t.k.w.borrow();
        assert!(w.right(&t.admin, "read", FAILURE, std::slice::from_ref(&flotte)));
        assert!(!w.right(&t.admin, "read", FAILURE, std::slice::from_ref(&root)));
    }
    for who in [&low, &t.admin, &t.drone] {
        assert!(t.k.failures(who).is_empty());
        assert_eq!(
            eid(t.k.resolve_failure(who, &t.session, WIPE, false)),
            "rights.denied"
        );
    }
    let list = t.k.failures(&high);
    assert_eq!(list.len(), 1);
    assert_eq!(
        (&list[0]["context"], &list[0]["readable"]),
        (&json!("flotte:jobs"), &json!(false))
    );
    ok(t.k.resolve_failure(&high, &t.session, WIPE, false));
}

/// The overview tells fleet administrators where a removal stands, the same with and without
/// `failureAdmin`; who does not read the part sees nothing.
#[test]
fn the_overview_shows_where_a_removal_stands() {
    let t = T::new();
    let entry = |who: &str| -> Value {
        ok(t.k.call(who, "overview", json!({}), Via::Request))["fleets"][0]["agents"][0].clone()
    };
    assert_eq!(entry(&t.admin)["wipe"], Value::Null);
    t.remove();
    let both = t.k.person("both");
    t.k.assign("flotte:fleetAdmin", &both, "flotte");
    t.k.assign("flotte:failureAdmin", &both, "root");
    let asked = s(&t.part(WIPE), "wipeRequestedAt");
    let mut want = json!({ "requestedAt": asked, "waiting": false, "failed": null });
    for who in [&t.admin, &both] {
        assert_eq!(entry(who)["wipe"], want);
    }
    want["requestedAt"] = json!(t.aged(31));
    want["waiting"] = json!(true);
    for who in [&t.admin, &both] {
        assert_eq!(entry(who)["wipe"], want);
    }
    t.wipe_fails(true);
    want["waiting"] = json!(false);
    want["failed"] = json!({ "failedAt": crate::time::iso(t.k.now()), "attempts": 1, "message": "pane host unreachable" });
    for who in [&t.admin, &both] {
        let e = entry(who);
        assert_eq!(e["wipe"], want);
        assert!(e.get("canResolve").is_none() && e["wipe"].get("canResolve").is_none());
        assert_eq!(e["writeBlockedBy"], json!([]));
    }
    assert_eq!(
        entry(&t.op)["wipe"],
        Value::Null,
        "an operator reads no removal"
    );
}

/// Puts a job of 0.6.0 at a session of an agent being removed, as that version left it.
fn old_wipe(t: &T, agent: &str, session: &str, kind: &str, state: &str, reference: bool) {
    t.set(agent, json!({ "state": "removing" }));
    let mut w = t.k.w.borrow_mut();
    let admin = t.admin.clone();
    let o = w.objs.get_mut(session).unwrap();
    o.types.retain(|x| x != "flotte:Job");
    o.types.push("flotte:Job".into());
    let mut m = json!({ "jobKind": kind, "jobState": state, "jobSeq": 4,
        "jobRequestedAt": "2026-12-01T08:00:00Z", "jobClaimedAt": "2026-12-01T08:00:05Z" });
    if !reference {
        m["jobRequester"] = json!(admin);
    }
    o.parts
        .insert("flotte:Job".into(), m.as_object().unwrap().clone());
    if reference {
        w.link("flotte:Job.jobRequestedBy", session, &admin);
    }
}

/// The upgrade turns the jobs `wipe` of 0.6.0 and 0.5.0 into removals, with their time and who asked
/// for them, also where the home is already gone: the drone reports that again.
#[test]
fn the_upgrade_moves_every_wipe() {
    for (from, reference) in [("0.6.0", false), ("0.5.0", true)] {
        for state in ["open", "claimed", "failed", "expired", "unknown", "done"] {
            let t = T::new();
            old_wipe(&t, &t.agent, &t.session, "wipe", state, reference);
            let r = ok(t.k.upgrade_from(from));
            let w = t.k.w.borrow().clone();
            assert_eq!(r["wipesMoved"], json!(1), "{from} {state}: {r}");
            assert_eq!(
                t.part(WIPE),
                json!({ "wipeRequestedAt": "2026-12-01T08:00:00Z", "wipeRequester": t.admin }),
                "{from} {state}"
            );
            assert!(!w.is(&t.session, "flotte:Job"));
            // a second run writes nothing
            let v = t.version(&t.session);
            let r = ok(t.k.upgrade_from("0.6.0"));
            assert_eq!((&r["wipesMoved"], &r["wipesAdded"]), (&json!(0), &json!(0)));
            assert_eq!(t.version(&t.session), v);
        }
    }
}

/// Every other agent being removed gets its removal once, over all sections and runs; the upgrade
/// never writes a job `wipe` itself.
#[test]
fn the_upgrade_gives_every_removed_agent_its_removal_once() {
    let t = T::new();
    let fleet = fleet_with_drone(&t, "wide", 20);
    let mut agents = Vec::new();
    for i in 0..16 {
        let r = ok(t.k.call(
            &t.admin,
            "addAgent",
            json!({ "fleet": fleet, "name": format!("n{i}"), "profile": "shell" }),
            Via::Request,
        ));
        agents.push((s(&r, "agent"), s(&r, "session")));
    }
    for (i, (a, sid)) in agents.iter().enumerate() {
        match i % 4 {
            0 => old_wipe(&t, a, sid, "stop", "done", false),
            1 => old_wipe(&t, a, sid, "keys", "open", false),
            2 => t.set(a, json!({ "state": "removing" })),
            _ => {
                ok(t.k.call(&t.admin, "removeAgent", json!({ "agent": a }), Via::Request));
            }
        }
    }
    // an agent without a session should not exist; the upgrade says so and touches nothing
    let (lost, lost_session) = agents[0].clone();
    t.k.w.borrow_mut().links.retain(|l| l.from != lost_session);
    t.k.w.borrow_mut().objs.remove(&lost_session);
    let before: Vec<u64> = agents
        .iter()
        .skip(3)
        .step_by(4)
        .map(|(_, s)| t.version(s))
        .collect();
    t.k.advance(5_000);
    let from = t.order_count();
    let r = ok(t.k.upgrade_from("0.6.0"));
    assert_eq!(r["wipesAdded"], json!(11), "{r}");
    assert_eq!(r["removingWithoutSession"], json!(1));
    assert!(t.k.w.borrow().objs.contains_key(&lost));
    let orders = t.orders_since(from);
    assert!(
        !orders.iter().any(|o| o.to_string().contains("\"wipe\"")),
        "no job of the kind wipe is written"
    );
    let now = crate::time::iso(t.k.now());
    for (i, (_, sid)) in agents.iter().enumerate().skip(1) {
        let w = t.k.w.borrow();
        let part = w.objs[sid].of(WIPE).cloned().unwrap();
        if i % 4 == 3 {
            assert_eq!(part["wipeRequester"], json!(t.admin));
        } else {
            assert_eq!(json!(part), json!({ "wipeRequestedAt": now }), "agent {i}");
        }
        if i % 4 == 1 {
            assert_eq!(t.job_attr(sid, "state"), json!("expired"));
        }
    }
    let after: Vec<u64> = agents
        .iter()
        .skip(3)
        .step_by(4)
        .map(|(_, s)| t.version(s))
        .collect();
    assert_eq!(before, after, "a removal that hangs already stays as it is");
    let from = t.order_count();
    let r = ok(t.k.upgrade_from("0.7.0"));
    assert_eq!(r["wipesAdded"], json!(0));
    assert!(
        t.orders_since(from).is_empty(),
        "a second run writes nothing"
    );
}

/// An agent being removed gets no assignment any more: sharing its pane is refused, and what the
/// drone still reports of its session is taken as heard and written nowhere, also while the session
/// is locked for the removal.
#[test]
fn nothing_is_shared_or_reported_at_an_agent_being_removed() {
    let t = T::new();
    t.start(&t.op, REF1);
    let friend = t.k.person("friend");
    t.remove();
    // as if the starter still held the right to pass the pane on
    t.k.assign("flotte:paneOwner", &t.op, &t.agent_room());
    let share = json!({ "agent": t.agent, "to": friend, "mode": "read" });
    let (from, version) = (t.order_count(), t.version(&t.session));
    assert_eq!(
        eid(t.k.call(&t.op, "sharePane", share, Via::Request)),
        "flotte.agent_removed"
    );
    let state = |state: &str, pane: &str| {
        t.k.call(
            &t.drone,
            "reportState",
            json!({ "session": t.session, "state": state, "paneRef": pane }),
            Via::Request,
        )
    };
    let taken = json!({ "session": t.session, "state": "running", "unchanged": true });
    assert_eq!(ok(state("exited", REF2)), taken);
    let (lock, _) = lock_wipe(&t.k, &t.drone).unwrap();
    assert_eq!(ok(state("stopped", "")), taken);
    assert_eq!(ok(state("exited", REF1)), taken);
    assert!(t.orders_since(from).is_empty(), "nothing written");
    assert_eq!(t.version(&t.session), version);
    ok(report_wipe(&t.k, &t.drone, &lock, &t.session));
}

/// A share that began before the removal and writes after it leaves nothing: no assignment and no
/// holder.
#[test]
fn a_share_overtaken_by_another_write_leaves_nothing() {
    let t = T::new();
    t.start(&t.op, REF1);
    let friend = t.k.person("friend");
    let assignments = || t.k.w.borrow().of_type("base:Assignment").len();
    let (before, holders) = (assignments(), t.part("flotte:Session")["holders"].clone());
    t.k.w.borrow_mut().race = Some(t.session.clone());
    let share = json!({ "agent": t.agent, "to": friend, "mode": "read" });
    assert_eq!(
        eid(t.k.call(&t.op, "sharePane", share, Via::Request)),
        "version.changed"
    );
    assert_eq!(assignments(), before);
    assert_eq!(t.part("flotte:Session")["holders"], holders);
}

/// The kernel ends the assignments at a room with the room, each as if the carrier ended it by hand:
/// one the module could have made goes, one with rights the carrier does not hold keeps the whole
/// agent until it is ended. Any other object that lies only there keeps the room too.
#[test]
fn the_assignments_at_the_room_end_with_the_agent() {
    let t = T::new();
    t.start(&t.op, REF1);
    t.remove();
    let room = t.agent_room();
    let left = t.k.assign("flotte:paneViewer", &t.op, &room);
    let foreign = t.k.assign("test:tenantAdmin", &t.op, &room);
    let (lock, _) = lock_wipe(&t.k, &t.drone).unwrap();
    let there = |id: &str| t.k.w.borrow().objs.contains_key(id);
    assert_eq!(
        eid(report_wipe(&t.k, &t.drone, &lock, &t.session)),
        "grant.beyond_own"
    );
    for id in [&t.agent, &t.session, &room, &left, &foreign] {
        assert!(there(id), "nothing is deleted by halves");
    }
    t.k.unassign(&foreign);
    let stray = t.k.w.borrow_mut().add("base:Person", json!({}), &[&room]);
    assert_eq!(
        eid(report_wipe(&t.k, &t.drone, &lock, &t.session)),
        "room.not_empty"
    );
    t.k.w.borrow_mut().objs.remove(&stray);
    ok(report_wipe(&t.k, &t.drone, &lock, &t.session));
    for id in [&t.agent, &t.session, &room, &left] {
        assert!(!there(id));
    }
}

/// A drone that comes back registers although the one that ended still holds the lock on a removal:
/// that session is left as it is, every other one counts as ended.
#[test]
fn a_drone_registers_while_a_removal_is_locked() {
    let t = T::new();
    t.start(&t.op, REF1);
    let (agent2, session2, _) = second_agent(&t);
    ok(t.k.call(
        &t.op,
        "startSession",
        json!({ "agent": agent2 }),
        Via::Request,
    ));
    t.drone_does("start", REF2, None);
    t.remove();
    lock_wipe(&t.k, &t.drone).unwrap();
    let version = t.version(&t.session);
    let register = || {
        t.k.call(
            &t.drone,
            "registerDrone",
            json!({ "fleet": t.fleet, "profiles": ["shell"], "droneVersion": crate::VERSION }),
            Via::Request,
        )
    };
    let r = ok(register());
    assert_eq!(r["state"], json!("running"));
    assert_eq!(t.k.w.borrow().attr(&session2, "state"), json!("exited"));
    assert_eq!(t.version(&t.session), version);
    let listed = |r: &Value| -> Vec<(String, String)> {
        let l = r["sessions"].as_array().unwrap();
        l.iter()
            .map(|x| (s(x, "session"), s(x, "agentState")))
            .collect()
    };
    assert_eq!(listed(&r).len(), 2);
    assert!(listed(&r).contains(&(t.session.clone(), "removing".into())));
    // nor does an agent being removed whose session is broken keep the fleet from running; an error
    // of the kernel does, and so does a broken agent in use
    t.k.w
        .borrow_mut()
        .unreadable
        .insert(t.session.clone(), "order.retry".into());
    assert_eq!(eid(register()), "order.retry");
    t.k.w.borrow_mut().unreadable.clear();
    let broken = |sid: &str| {
        let mut w = t.k.w.borrow_mut();
        let elsewhere = w.flotte.clone();
        w.objs.get_mut(sid).unwrap().rooms.push(elsewhere);
    };
    broken(&t.session);
    assert_eq!(
        listed(&ok(register())),
        [(session2.clone(), "active".into())]
    );
    broken(&session2);
    assert_eq!(eid(register()), "flotte.inconsistent");
}

/// Over a start the drone is carrying out no removal begins: it would make the home again. One it
/// has not taken, and one the module gave up, end with the removal.
#[test]
fn removing_during_a_start() {
    let start = |t: &T| {
        ok(t.k.call(
            &t.op,
            "startSession",
            json!({ "agent": t.agent }),
            Via::Request,
        ));
        t.current(&t.session)
    };
    let remove = |t: &T| {
        t.k.call(
            &t.admin,
            "removeAgent",
            json!({ "agent": t.agent }),
            Via::Request,
        )
    };
    let t = T::new();
    let job = start(&t);
    ok(t.claim(&job));
    t.k.advance(30_000);
    let from = t.order_count();
    let e = remove(&t).unwrap_err();
    assert_eq!(error_id(&e), "flotte.job_pending");
    let e: Value = serde_json::from_str(&e).unwrap();
    assert_eq!(
        e["params"],
        json!({ "job": t.session, "seq": job.1, "kind": "start", "retryAfter": 90 })
    );
    assert!(t.orders_since(from).is_empty(), "nothing written");
    // also when its time is over and the schedule has not run yet
    t.k.advance(10 * 60_000);
    assert_eq!(eid(remove(&t)), "flotte.job_pending");
    ok(t.k.schedule());
    assert_eq!(t.job_attr(&t.session, "state"), json!("unknown"));
    ok(remove(&t));
    assert_eq!(
        eid(t.report(
            &job,
            json!({ "outcome": "done", "state": "running", "paneRef": REF1 })
        )),
        "flotte.job_closed"
    );

    let t = T::new();
    let job = start(&t);
    ok(remove(&t));
    assert_eq!(t.job_attr(&t.session, "state"), json!("expired"));
    assert_eq!(eid(t.claim(&job)), "flotte.job_expired");
}

/// Agents being removed that are not as the module built them are passed over and counted, in the
/// upgrade; an error of the kernel still ends it.
#[test]
fn the_upgrade_passes_over_a_broken_removal() {
    let t = T::new();
    let fleet = fleet_with_drone(&t, "broken", 20);
    let mut agents = Vec::new();
    for i in 0..4 {
        let r = ok(t.k.call(
            &t.admin,
            "addAgent",
            json!({ "fleet": fleet, "name": format!("b{i}"), "profile": "shell" }),
            Via::Request,
        ));
        agents.push((s(&r, "agent"), s(&r, "session")));
        let (a, sid) = &agents[i];
        old_wipe(
            &t,
            a,
            sid,
            "wipe",
            if i == 3 { "open" } else { "done" },
            false,
        );
    }
    let unreadable = |e: &str| {
        let mut w = t.k.w.borrow_mut();
        w.unreadable.insert(agents[1].1.clone(), e.into());
    };
    // a conflict is no broken agent
    unreadable("order.retry");
    assert_eq!(eid(t.k.upgrade_from("0.6.0")), "order.retry");
    unreadable("object.not_found");
    let r = ok(t.k.upgrade_from("0.6.0"));
    assert_eq!(
        (&r["removingInconsistent"], &r["wipesMoved"]),
        (&json!(1), &json!(3)),
        "the others are settled: {r}"
    );
    t.k.w.borrow_mut().unreadable.clear();
    let r = ok(t.k.upgrade_from("0.7.0"));
    assert_eq!(
        (&r["removingInconsistent"], &r["wipesMoved"]),
        (&json!(0), &json!(1)),
        "{r}"
    );
    let w = t.k.w.borrow();
    for (agent, session) in &agents {
        assert!(w.objs.contains_key(agent) && w.is(session, WIPE));
    }
}

/// The upgrade writes no session that carries a removal, since a drone may hold it; the references
/// of the others become texts in the order that asks for the removal.
#[test]
fn the_upgrade_leaves_a_locked_removal_alone() {
    let t = T::new();
    t.start(&t.op, REF1);
    let (agent2, session2, _) = second_agent(&t);
    t.remove();
    lock_wipe(&t.k, &t.drone).unwrap();
    t.set(&agent2, json!({ "state": "removing" }));
    t.k.w
        .borrow_mut()
        .link("flotte:Session.startedBy", &session2, &t.op);
    let version = t.version(&t.session);
    let from = t.order_count();
    let r = ok(t.k.upgrade_from("0.5.0"));
    assert_eq!(
        (&r["wipesAdded"], &r["accountIdsMoved"]),
        (&json!(1), &json!(1)),
        "{r}"
    );
    assert_eq!(t.version(&t.session), version);
    assert_eq!(t.who_links(), 0);
    assert_eq!(t.k.w.borrow().attr(&session2, "starter"), json!(t.op));
    let to_second = t
        .orders_since(from)
        .iter()
        .filter(|o| o.to_string().contains(&session2))
        .count();
    assert_eq!(to_second, 1);
}

/// An agent being removed that will never get its removal has a task at once: its session is gone or
/// not readable, or the schedule that adds the removal rests. One the next run of the schedule takes
/// care of never shows a task.
#[test]
fn a_removal_that_is_missing_for_good_is_told() {
    let missing = "Fleet alpha, agent builder: the order to remove it is missing, an administrator must check the agent";
    // the ordinary way: added within a minute, nothing is said before or after
    let t = T::new();
    t.set(&t.agent, json!({ "state": "removing" }));
    t.sync();
    assert!(t.task(&t.agent).is_none(), "tick has not run yet");
    assert_eq!(ok(t.k.schedule())["wipesAdded"], json!(1));
    t.sync();
    assert!(t.task(&t.agent).is_none());

    // the schedule rests: said until it runs again
    let t = T::new();
    let tick = |state: &str| {
        t.k.w.borrow_mut().generators.get_mut("tick").unwrap().state = state.into();
    };
    t.set(&t.agent, json!({ "state": "removing" }));
    tick("resting");
    t.sync();
    assert_eq!(t.subject(&t.agent), missing);
    tick("active");
    ok(t.k.schedule());
    t.sync();
    assert!(t.task(&t.agent).is_none());

    // no session to put it at: said at once, and for good
    let t = T::new();
    t.set(&t.agent, json!({ "state": "removing" }));
    t.forget_session(&t.session);
    for _ in 0..2 {
        t.sync();
        assert_eq!(t.subject(&t.agent), missing);
        assert_eq!(ok(t.k.schedule())["wipesAdded"], json!(0));
    }
    let ov = ok(t.k.call(&t.admin, "overview", json!({}), Via::Request));
    let a = &ov["fleets"][0]["agents"][0];
    assert_eq!(a["state"], json!("removing"));
    assert_eq!(a.get("wipe").unwrap_or(&Value::Null), &Value::Null);
    assert_eq!(a["task"]["subject"], json!(missing));
}

// ---------------------------------------------------------------------------------------------
// The schedule `tick` in units

/// Fleets, each with an agent whose session carries an open start; their ids and the sessions'.
fn fleets_with_starts(t: &T, n: usize) -> Vec<(String, String)> {
    (0..n)
        .map(|i| {
            let fleet = fleet_with_drone(t, &format!("u{i}"), 5);
            let a = ok(t.k.call(
                &t.admin,
                "addAgent",
                json!({ "fleet": fleet, "name": format!("u{i}"), "profile": "shell" }),
                Via::Request,
            ));
            ok(t.k.call(
                &t.admin,
                "startSession",
                json!({ "agent": a["agent"] }),
                Via::Request,
            ));
            (fleet, s(&a, "session"))
        })
        .collect()
}

impl T {
    fn silent(&self, fleet: &str) -> bool {
        self.k
            .w
            .borrow()
            .attr(fleet, "droneSilentSince")
            .is_string()
    }
    /// Whether the start at the session ended, and the mark at the fleet, always together.
    fn timed_out(&self, (fleet, session): &(String, String)) -> bool {
        let ended = self.job_attr(session, "state") == json!("failed");
        assert_eq!(ended, self.silent(fleet), "one without the other");
        ended
    }
}

/// A session its drone writes all the time holds up nobody but itself.
#[test]
fn a_busy_session_holds_up_no_other_fleet() {
    let t = T::new();
    let f = fleets_with_starts(&t, 3);
    t.k.advance(crate::rules::OPEN_TIMEOUT_MS + 1);
    ok(t.k.hold(std::slice::from_ref(&f[0].1), 30));
    let r = ok(t.k.schedule());
    assert_eq!(
        (&r["changed"], &r["deferred"], &r["failed"]),
        (&json!(2), &json!(1), &json!(0)),
        "{r}"
    );
    assert!(!t.timed_out(&f[0]) && t.timed_out(&f[1]) && t.timed_out(&f[2]));
    t.k.advance(60_000);
    assert_eq!(ok(t.k.schedule())["changed"], json!(1));
    assert!(t.timed_out(&f[0]));
    let count = t.order_count();
    let r = ok(t.k.schedule());
    assert_eq!(t.order_count(), count, "at rest nothing is written");
    let zero = json!({ "changed": 0, "detached": 0, "wipesAdded": 0, "accountsGone": 0,
        "agentsShown": 0, "deferred": 0, "passedOver": 0, "failed": 0, "firstError": null,
        "noteFailed": 0 });
    assert_eq!(r, zero);
}

/// The end of a job the drone never took and the mark at its fleet come together or not at all.
#[test]
fn the_mark_of_a_silent_drone_comes_with_the_end_of_the_job() {
    let t = T::new();
    let f = fleets_with_starts(&t, 1);
    let second = ok(t.k.call(
        &t.admin,
        "addAgent",
        json!({ "fleet": f[0].0, "name": "second", "profile": "shell" }),
        Via::Request,
    ));
    ok(t.k.call(
        &t.admin,
        "startSession",
        json!({ "agent": second["agent"] }),
        Via::Request,
    ));
    let mut both = [f[0].1.clone(), s(&second, "session")];
    both.sort();
    t.k.advance(crate::rules::OPEN_TIMEOUT_MS + 1);
    // someone else holds the fleet: neither
    ok(t.k.hold(std::slice::from_ref(&f[0].0), 30));
    let r = ok(t.k.schedule());
    assert_eq!(
        (&r["changed"], &r["deferred"]),
        (&json!(0), &json!(2)),
        "{r}"
    );
    assert!(!t.timed_out(&f[0]));
    t.k.advance(30_000);
    // the first unit fails: the second one sets the mark, and the fleet is written once
    let first = if t.k.now().div_euclid(60_000).rem_euclid(2) == 0 {
        0
    } else {
        1
    };
    t.k.w
        .borrow_mut()
        .refuse_end
        .insert(both[first].clone(), "some.hook".into());
    let from = t.order_count();
    let marks = || {
        let orders = t.orders_since(from);
        let marks = orders.iter().flat_map(ops_of);
        marks
            .filter(|o| o["types"][crate::FLEET].get("droneSilentSince").is_some())
            .count()
    };
    let r = ok(t.k.schedule());
    assert_eq!((&r["changed"], &r["failed"]), (&json!(1), &json!(1)), "{r}");
    assert_eq!(r["firstError"], json!("some.hook"));
    assert!(t.silent(&f[0].0));
    assert_eq!(marks(), 2, "one of them was thrown away");
    let since = t.k.w.borrow().attr(&f[0].0, "droneSilentSince");
    assert_eq!(t.job_attr(&both[first], "state"), json!("open"));
    // the fleet carries the mark: the other job ends without it
    t.k.w.borrow_mut().refuse_end.clear();
    assert_eq!(ok(t.k.schedule())["changed"], json!(1));
    assert_eq!(marks(), 2);
    assert_eq!(t.k.w.borrow().attr(&f[0].0, "droneSilentSince"), since);
}

/// The drone takes the job between the run's reading and its lock: nothing ends, nothing is marked.
#[test]
fn a_job_taken_meanwhile_goes_on() {
    let t = T::new();
    let f = fleets_with_starts(&t, 1);
    t.k.advance(crate::rules::OPEN_TIMEOUT_MS + 1);
    let now = crate::time::iso(t.k.now());
    t.k.w.borrow_mut().meanwhile = Some((
        f[0].1.clone(),
        "flotte:Job",
        json!({ "jobState": "claimed", "jobClaimedAt": now }),
    ));
    let r = ok(t.k.schedule());
    assert_eq!(
        (&r["changed"], &r["deferred"]),
        (&json!(0), &json!(0)),
        "{r}"
    );
    assert!(!t.silent(&f[0].0));
    assert_eq!(t.job_attr(&f[0].1, "state"), json!("claimed"));
}

/// A run that is cut off after it began a transaction leaves the session locked; the next run that
/// finds it older than a run lives rolls it back.
#[test]
fn a_run_cut_off_is_cleaned_up_by_the_next() {
    let t = T::new();
    let f = fleets_with_starts(&t, 1);
    t.k.advance(crate::rules::OPEN_TIMEOUT_MS + 1);
    ok(t.k.hold(std::slice::from_ref(&f[0].1), 30));
    assert_eq!(ok(t.k.schedule())["deferred"], json!(1));
    t.k.advance(16_000);
    assert_eq!(ok(t.k.schedule())["changed"], json!(1));
    assert!(t.timed_out(&f[0]));
}

/// What cannot be read costs its agent alone, and an account that cannot be read now is not one
/// that is gone.
#[test]
fn an_unreadable_account_costs_its_agent_alone() {
    let t = T::new();
    let f = fleets_with_starts(&t, 1);
    t.k.advance(crate::rules::OPEN_TIMEOUT_MS + 1);
    t.k.w
        .borrow_mut()
        .unreadable
        .insert(t.account.clone(), "objects.unreadable".into());
    let v = t.version(&t.agent);
    let r = ok(t.k.schedule());
    assert_eq!((&r["changed"], &r["failed"]), (&json!(1), &json!(1)), "{r}");
    assert_eq!(r["firstError"], json!("objects.unreadable"));
    assert!(t.timed_out(&f[0]));
    assert_eq!(t.version(&t.agent), v);
}

/// Slow reads: jobs age all the same, and only a run that comes to nothing is an error.
#[test]
fn slow_reads_and_the_schedule() {
    let t = T::new();
    let f = fleets_with_starts(&t, 1);
    t.k.advance(crate::rules::OPEN_TIMEOUT_MS + 1);
    // the lists take 2.7 s: no single read any more, but the job's end begins
    t.k.w.borrow_mut().read_delay = 900;
    let r = ok(t.k.schedule());
    assert!(t.timed_out(&f[0]), "{r}");
    // they take 3.6 s: three such runs and the schedule rests
    let t = T::new();
    fleets_with_starts(&t, 1);
    t.k.advance(crate::rules::OPEN_TIMEOUT_MS + 1);
    t.k.w.borrow_mut().read_delay = 1_200;
    for n in 1..=3 {
        assert_eq!(eid(t.k.schedule()), "flotte.schedule_slow");
        assert_eq!(t.k.generator("tick").1, n);
    }
    assert_eq!(t.k.generator("tick").0, "resting");
}

/// No transaction to be had: the run ends without an error and the schedule goes on.
#[test]
fn a_full_kernel_is_no_failure_of_the_schedule() {
    let t = T::new();
    let f = fleets_with_starts(&t, 2);
    t.k.advance(crate::rules::OPEN_TIMEOUT_MS + 1);
    for i in 0..16 {
        ok(t.k
            .hold(
                &[if i % 2 == 0 { &t.fleet } else { &t.agent }.clone()],
                3_600,
            )
            .or_else(|_| {
                let w = t.k.w.borrow().carrier.clone();
                t.k.module_code(&w, |_, h| h.begin_transaction(&json!({ "ttl": 3_600 })))
            }));
    }
    for _ in 0..4 {
        let r = ok(t.k.schedule());
        assert_eq!(r["changed"], json!(0), "{r}");
        assert_eq!(r["failed"], json!(0), "{r}");
        assert!(r["deferred"].as_u64().unwrap() >= 2, "{r}");
        t.k.advance(60_000);
    }
    assert_eq!(t.k.generator("tick"), ("active".to_string(), 0));
    assert!(!t.timed_out(&f[0]));
}

// ---------------------------------------------------------------------------------------------
// What a fleet says about its schedules

impl T {
    /// What the fleet says for a schedule: the objects in their order, and how many more.
    fn noted(&self, fleet: &str, schedule: &str) -> (Vec<String>, u64) {
        let text = self.k.w.borrow().attr(fleet, "scheduleErrors");
        let v: Value = serde_json::from_str(text.as_str().unwrap_or("{}")).unwrap();
        let objects = v[schedule]["items"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|e| s(e, "object"))
            .collect();
        (objects, v[schedule]["more"].as_u64().unwrap_or(0))
    }
    /// Every end that wrote the object is refused.
    fn refuse(&self, id: &str, on: bool) {
        let mut w = self.k.w.borrow_mut();
        if on {
            w.refuse_end.insert(id.into(), "some.hook".into());
        } else {
            w.refuse_end.remove(id);
        }
    }
    fn fleet_view(&self, who: &str, fleet: &str) -> Value {
        let ov = ok(self
            .k
            .call(who, "overview", json!({ "fleet": fleet }), Via::Request));
        ov["fleets"][0].clone()
    }
    /// A run of `tick` in the next minute.
    fn tick(&self) -> Value {
        self.next_minute();
        ok(self.k.schedule())
    }
}

#[test]
fn a_unit_that_keeps_failing_is_noted_at_its_fleet_once() {
    let t = T::new();
    let f = fleets_with_starts(&t, 2);
    let (fleet, session) = &f[0];
    t.k.advance(crate::rules::OPEN_TIMEOUT_MS + 1);
    t.refuse(session, true);
    let r = t.tick();
    assert_eq!((&r["failed"], &r["changed"]), (&json!(1), &json!(1)), "{r}");
    assert_eq!(t.noted(fleet, "tick"), (vec![session.clone()], 0));
    assert_eq!(t.noted(&f[1].0, "tick").0.len(), 0);
    // everyone who reads the fleet reads ids and a time, nothing else
    let viewer = t.k.person("viewer");
    t.k.assign("flotte:viewer", &viewer, "flotte");
    let e = t.fleet_view(&viewer, fleet)["scheduleErrors"]["tick"]["items"][0].clone();
    let keys: Vec<&String> = e.as_object().unwrap().keys().collect();
    assert_eq!(keys, ["error", "object", "since"]);
    assert_eq!(e["error"], json!("some.hook"));
    // unchanged: no new version, the same time
    let v = t.version(fleet);
    for _ in 0..5 {
        assert_eq!(t.tick()["failed"], json!(1));
    }
    assert_eq!(t.version(fleet), v);
    assert_eq!(
        t.fleet_view(&t.admin, fleet)["scheduleErrors"]["tick"]["items"][0],
        e
    );
    assert_eq!(t.k.generator("tick"), ("active".to_string(), 0));
    // held by someone, so not tried: it stays noted
    ok(t.k.hold(std::slice::from_ref(session), 90));
    assert_eq!(t.tick()["deferred"], json!(1));
    assert_eq!(t.version(fleet), v);
    t.k.advance(90_000);
    // it works again
    t.refuse(session, false);
    assert_eq!(t.tick()["changed"], json!(1));
    assert_eq!(t.fleet_view(&t.admin, fleet)["scheduleErrors"], Value::Null);
    assert!(t.k.w.borrow().attr(fleet, "scheduleErrors").is_null());
}

/// The fleet of a session whose job is overdue goes while the run waits. The session is still there
/// and its job still open, so the unit failed: not done with, and not put off without a word. The
/// fleet cannot say it, so the answer of the run does. The next run lists the session without a fleet.
#[test]
fn a_fleet_out_of_reach_does_not_settle_the_job_of_its_session() {
    for moved in [true, false] {
        let t = T::new();
        let f = fleets_with_starts(&t, 1);
        let (fleet, session) = &f[0];
        t.k.advance(crate::rules::OPEN_TIMEOUT_MS + 1);
        t.k.w.borrow_mut().vanish = Some((fleet.clone(), moved));
        let r = t.tick();
        assert_eq!(
            (&r["failed"], &r["deferred"], &r["changed"]),
            (&json!(1), &json!(0), &json!(0)),
            "{moved}: {r}"
        );
        assert_eq!(r["firstError"], json!("rights.denied"));
        assert_eq!(r["noteFailed"], json!(1), "{r}");
        assert_eq!(t.job_attr(session, "state"), json!("open"));
        let r = t.tick();
        assert_eq!(
            (&r["failed"], &r["changed"]),
            (&json!(0), &json!(1)),
            "{moved}: {r}"
        );
        assert_eq!(t.job_attr(session, "state"), json!("failed"));
    }
    // the session itself goes: done with
    let t = T::new();
    let f = fleets_with_starts(&t, 1);
    t.k.advance(crate::rules::OPEN_TIMEOUT_MS + 1);
    t.k.w.borrow_mut().vanish = Some((f[0].1.clone(), true));
    let r = t.tick();
    assert_eq!(
        (&r["failed"], &r["deferred"], &r["noteFailed"]),
        (&json!(0), &json!(0), &json!(0)),
        "{r}"
    );
}

/// All units of one fleet fail, and nothing else waits: the schedule goes on, whether the note can
/// be written or not; the overview shows the delay in any case.
#[test]
fn one_disturbed_fleet_never_makes_the_schedule_rest() {
    let t = T::new();
    let f = fleets_with_starts(&t, 1);
    let (fleet, session) = &f[0];
    t.k.advance(crate::rules::OPEN_TIMEOUT_MS + 1);
    t.refuse(session, true);
    t.refuse(fleet, true);
    assert_eq!(
        t.fleet_view(&t.admin, fleet)["scheduleOverdue"],
        json!(false)
    );
    for _ in 0..5 {
        let r = t.tick();
        assert_eq!(
            (&r["failed"], &r["noteFailed"]),
            (&json!(1), &json!(1)),
            "{r}"
        );
        assert_eq!(t.k.generator("tick"), ("active".to_string(), 0));
    }
    assert_eq!(t.noted(fleet, "tick").0.len(), 0);
    t.next_minute();
    let v = t.fleet_view(&t.admin, fleet);
    assert_eq!(v["scheduleOverdue"], json!(true), "{v}");
    assert_eq!(v["scheduleErrors"], Value::Null);
    t.refuse(fleet, false);
    t.tick();
    assert_eq!(t.noted(fleet, "tick").0.len(), 1);
}

/// Two fleets fail and neither can say so: now the run fails, and the schedule rests after three.
/// As soon as one of them says so, it does not.
#[test]
fn a_schedule_fails_when_no_fleet_can_say_so() {
    let t = T::new();
    let f = fleets_with_starts(&t, 2);
    t.k.advance(crate::rules::OPEN_TIMEOUT_MS + 1);
    for (fleet, session) in &f {
        t.refuse(fleet, true);
        t.refuse(session, true);
    }
    t.next_minute();
    assert_eq!(eid(t.k.schedule()), "flotte.schedule_failed");
    assert_eq!(t.k.generator("tick").1, 1);
    t.refuse(&f[1].0, false);
    t.tick();
    assert_eq!(t.k.generator("tick").1, 0);
    assert_eq!(t.noted(&f[1].0, "tick").0, [f[1].1.clone()]);
    // the note stands: that is enough, also when it cannot be written any more
    t.refuse(&f[1].0, true);
    t.tick();
    t.k.w
        .borrow_mut()
        .objs
        .get_mut(&f[1].0)
        .unwrap()
        .attrs
        .remove("scheduleErrors");
    for _ in 0..3 {
        t.next_minute();
        assert_eq!(eid(t.k.schedule()), "flotte.schedule_failed");
    }
    assert_eq!(t.k.generator("tick").0, "resting");
}

/// No transaction can be begun at all: the run fails at once.
#[test]
fn a_schedule_fails_when_nothing_can_begin() {
    let t = T::new();
    fleets_with_starts(&t, 1);
    t.k.advance(crate::rules::OPEN_TIMEOUT_MS + 1);
    t.k.w.borrow_mut().refuse_begin = Some("tx.broken".into());
    let e = t.k.schedule().unwrap_err();
    let v: Value = serde_json::from_str(&e).unwrap();
    assert_eq!(v["error_id"], json!("flotte.schedule_failed"));
    assert_eq!(v["params"]["firstError"], json!("tx.broken"));
    // but a list of open transactions that fails costs nothing
    let mut w = t.k.w.borrow_mut();
    w.refuse_begin = None;
    w.refuse_list = true;
    drop(w);
    assert_eq!(ok(t.k.schedule())["changed"], json!(1));
}

/// Places are fixed per schedule, and none touches what another says.
#[test]
fn the_places_of_a_note() {
    let t = T::new();
    let agents = agents_without_token(&t, 3);
    let fleet = t.k.w.borrow().targets(&agents[0], "fleet")[0].clone();
    let sessions: Vec<String> = agents
        .iter()
        .map(|a| t.k.w.borrow().targets(a, "session")[0].clone())
        .collect();
    for a in &agents {
        ok(t.k.call(
            &t.admin,
            "startSession",
            json!({ "agent": a }),
            Via::Request,
        ));
    }
    t.k.advance(crate::rules::OPEN_TIMEOUT_MS + 1);
    for a in &agents {
        t.set(a, json!({ "sponsorChanged": true }));
    }
    for x in agents.iter().chain(&sessions) {
        t.refuse(x, true);
    }
    let sorted = |v: &[String]| {
        let mut v = v.to_vec();
        v.sort();
        v
    };
    t.tick();
    t.sync();
    t.sync_accounts();
    let (tick, sync, hourly) = (
        t.noted(&fleet, "tick"),
        t.noted(&fleet, "syncTasks"),
        t.noted(&fleet, "syncAccountTasks"),
    );
    assert_eq!(tick, (sorted(&sessions)[..2].to_vec(), 1));
    assert_eq!((sync.0.len(), sync.1), (2, 1));
    assert_eq!((hourly.0.len(), hourly.1), (1, 2));
    let v = t.version(&fleet);
    t.tick();
    t.sync();
    t.sync_accounts();
    assert_eq!(t.version(&fleet), v, "the same: nothing written");
    // an agent leaves the set of one schedule: that schedule's entry goes, the others stay
    let gone = hourly.0[0].clone();
    t.set(&gone, json!({ "accountOrigin": "module:elsewhere" }));
    t.sync_accounts();
    let now = t.noted(&fleet, "syncAccountTasks");
    assert_eq!(now.0.len(), 1);
    assert_ne!(now.0[0], gone);
    assert_eq!(t.noted(&fleet, "tick"), tick);
    assert_eq!(t.noted(&fleet, "syncTasks"), sync);
    // the object is gone: its entry goes with the next run, though it never worked
    let gone = tick.0[0].clone();
    t.forget_session(&gone);
    t.tick();
    let now = t.noted(&fleet, "tick");
    assert!(
        !now.0.contains(&gone) && now.0.len() == 2 && now.1 == 0,
        "{now:?}"
    );
}

/// Two notes a run, the others in the next ones.
#[test]
fn two_notes_a_run() {
    let t = T::new();
    let f = fleets_with_starts(&t, 5);
    t.k.advance(crate::rules::OPEN_TIMEOUT_MS + 1);
    f.iter().for_each(|(_, session)| t.refuse(session, true));
    let count = || {
        f.iter()
            .filter(|(fleet, _)| !t.noted(fleet, "tick").0.is_empty())
            .count()
    };
    for n in [2, 4, 5, 5] {
        t.tick();
        assert_eq!(count(), n);
    }
}

// ---------------------------------------------------------------------------------------------
// Ending links by the end of an object

/// Only who reads the object finds it; an empty end is no change, and a link that is not there
/// cannot be ended.
#[test]
fn ending_links_needs_read_and_an_empty_end_changes_nothing() {
    let t = T::new();
    let carrier = t.k.w.borrow().carrier.clone();
    let unlink = |account: &str, end: &str| {
        let ops = json!([{ "op": "unlink", "id": t.session, "end": end }]);
        t.k.w.borrow_mut().apply(account, &ops)
    };
    t.k.w
        .borrow_mut()
        .links
        .retain(|l| !(l.from == t.session && l.reference == "flotte:Session.account"));
    let v = t.version(&t.session);
    ok(unlink(&carrier, "account"));
    assert_eq!(t.version(&t.session), v, "nothing ended, no new version");
    let gone = json!([{ "op": "unlink", "id": t.session, "end": "account", "target": t.op }]);
    assert_eq!(
        eid(t.k.w.borrow_mut().apply(&carrier, &gone)),
        "reference.not_found"
    );
    t.k.w.borrow_mut().unseen.insert(t.session.clone());
    assert_eq!(eid(unlink(&carrier, "account")), "object.not_found");
    assert_eq!(eid(unlink(&carrier, "agent")), "object.not_found");
}

/// What the caller cannot read answers as an unknown id does, whatever the operation, before the
/// module's hook and the state of the object could tell anything.
#[test]
fn what_cannot_be_read_is_not_found() {
    unread("object.not_found");
}

/// The same with the answer kernel 0.13 gave earlier.
#[test]
fn what_cannot_be_read_was_denied() {
    unread("rights.denied");
}

fn unread(answer: &str) {
    let t = T::new();
    t.k.w.borrow_mut().unread_denied = answer == "rights.denied";
    let nobody = t.k.person("nobody");
    let unknown = "0190a0b0-0000-7000-8000-0000000000ff";
    for id in [t.session.as_str(), unknown] {
        for op in [
            json!({ "op": "update", "id": id, "types": { "flotte:Session": { "state": "x" } } }),
            json!({ "op": "attach", "id": id, "type": "flotte:Job", "values": {} }),
            json!({ "op": "detach", "id": id, "type": "flotte:Job" }),
            json!({ "op": "delete", "id": id }),
            json!({ "op": "unlink", "id": id, "end": "account" }),
            json!({ "op": "link", "reference": "flotte:Session.account", "from": id, "to": nobody }),
        ] {
            let e = t.k.order(&nobody, &json!([op])).unwrap_err();
            assert_eq!(error_id(&e), answer, "{op}");
            if answer == "object.not_found" {
                assert_eq!(params(&e)["id"], json!(id));
            }
        }
    }
    // a link: both ends, but not the caller's own account
    t.k.assign("flotte:agent", &nobody, &t.agent_room());
    let link = |to: &str| {
        let op = json!([{ "op": "link", "reference": "flotte:Session.account", "from": t.session, "to": to }]);
        eid(t.k.order(&nobody, &op))
    };
    assert_eq!(link(&t.op), answer);
    assert_eq!(link(&nobody), "flotte.managed");
    // a room it cannot read is as unknown as one that does not exist
    for room in [t.agent_room().as_str(), unknown] {
        let op = json!([{ "op": "create", "room": room, "types": { "base:Assignment": { "profile": "flotte:viewer" } } }]);
        let e = t.k.order(&nobody, &op).unwrap_err();
        assert_eq!(
            (error_id(&e).as_str(), &params(&e)["room"]),
            ("room.unknown", &json!(room))
        );
    }
    // the carrier is told no more
    let carrier = t.k.w.borrow().carrier.clone();
    t.k.w.borrow_mut().unseen.insert(t.agent.clone());
    let ops = json!([{ "op": "attach", "id": t.agent, "type": "tasks:Task", "values": {} }]);
    assert_eq!(eid(t.k.w.borrow_mut().apply(&carrier, &ops)), answer);
}

/// With no pane right left to end, a stop changes no rights, and the kernel lets an invited agent
/// order it: here the starter's assignment was ended outside the module.
#[test]
fn an_invited_account_stops_a_session_nobody_holds() {
    let t = T::new();
    let invited = t.k.delegated_agent_account("invited");
    t.k.assign("flotte:operator", &invited, &t.fleet_room);
    t.start(&t.op, REF1);
    let stop = || {
        let agent = json!({ "agent": t.agent });
        t.k.call(&invited, "stopSession", agent, Via::Request)
    };
    assert_eq!(eid(stop()), "flotte.invited_agent");
    let w = t.k.w.borrow();
    let held: Vec<String> = w
        .assignments(&t.op)
        .into_iter()
        .filter(|(_, p, _)| p == "flotte:paneOwner")
        .map(|(a, _, _)| a)
        .collect();
    drop(w);
    assert_eq!(held.len(), 1);
    t.k.unassign(&held[0]);
    ok(stop());
    // another refusal of the same order keeps its own id
    let t = T::new();
    t.start(&t.op, REF1);
    t.k.w.borrow_mut().race = Some(t.session.clone());
    let agent = json!({ "agent": t.agent });
    let e = t.k.call(&t.op, "stopSession", agent, Via::Request);
    assert_eq!(eid(e), "version.changed");
}

/// The module ends links as its carrier only. No profile writes a type without reading it, so
/// nobody who may end a link at an object of the module lacks the read this needs.
#[test]
fn whoever_ends_links_reads_the_object() {
    let mut writers = 0;
    for p in [
        "viewer",
        "operator",
        "fleetAdmin",
        "failureAdmin",
        "fleetOperator",
        "paneViewer",
        "paneWriter",
        "paneOwner",
        "agent",
        "drone",
        "system",
    ] {
        let rights = crate::sim::profile_rights(&format!("flotte:{p}"));
        assert!(!rights.is_empty(), "{p}");
        for (arts, types) in &rights {
            if arts.contains(&"write") {
                writers += 1;
                assert!(arts.contains(&"read"), "{p} writes {types:?} unread");
            }
        }
        if p == "system" {
            for ty in [
                crate::FLEET,
                "flotte:Agent",
                "flotte:Session",
                "flotte:Job",
                "flotte:ScreenJob",
                "tasks:Task",
            ] {
                assert!(
                    rights
                        .iter()
                        .any(|(a, t)| a.contains(&"write") && t.contains(&ty)),
                    "{ty}"
                );
            }
        }
    }
    assert!(writers > 4);
    // each order that ends a link is the carrier's
    let t = T::new();
    let from = t.order_count();
    ok(t.k.call(
        &t.admin,
        "removeAgent",
        json!({ "agent": t.agent }),
        Via::Request,
    ));
    let w = t.k.w.borrow();
    let mut ended = 0;
    for (who, ops) in &w.orders[from..] {
        if ops_of(ops).iter().any(|o| o["op"] == "unlink") {
            ended += 1;
            assert_eq!(*who, w.carrier);
        }
    }
    assert!(ended > 0);
}

/// Where an input stays: in earlier versions of the session, not in the audit; the page's warning
/// and the guide for administrators say so.
#[test]
fn an_input_stays_in_versions_and_not_in_the_audit() {
    let t = T::new();
    t.start(&t.op, REF1);
    ok(t.keys(&t.op, "geheim\u{e4}23"));
    let job = {
        let part = t.part("flotte:Job");
        assert_eq!(part["jobInputLength"], json!(9));
        (t.session.clone(), part["jobSeq"].as_i64().unwrap())
    };
    ok(t.claim(&job));
    ok(t.report(&job, json!({ "outcome": "done" })));
    let w = t.k.w.borrow();
    let line = w
        .audit
        .iter()
        .rfind(|l| l["action"] == "pane.keys")
        .unwrap();
    assert_eq!(line["length"], json!(9), "characters, not bytes");
    assert!(!format!("{:?}", w.audit).contains("geheim"));
    assert!(format!("{:?}", w.history).contains("geheim"));
    assert!(!t.part("flotte:Job").to_string().contains("geheim"));
    drop(w);
    let warning = "Do not type secrets: input is kept in earlier versions of the session.";
    let en = include_str!("../../../i3cm/i18n/en.ftl");
    assert!(en.contains(&format!("flotte-ui-input-warning = {warning}\n")));
    for guide in [
        include_str!("../../../docs/tenant-admin/module.md"),
        include_str!("../../../docs/developer/module.md"),
    ] {
        let flat = guide.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(flat.contains(warning));
    }
}

// ---------------------------------------------------------------------------------------------
// Two operations at once, and assignments the session does not name

/// The profiles of the assignments at a room, with their holders, that `ours` accepts.
fn rights_at(t: &T, room: &str, profile: &str) -> Vec<(String, String, Value)> {
    let w = t.k.w.borrow();
    w.of_type("base:Assignment")
        .into_iter()
        .filter(|a| w.objs[a].rooms.iter().any(|r| r == room))
        .filter(|a| w.attr(a, "profile").as_str().unwrap().starts_with(profile))
        .map(|a| {
            let holder = w.targets(&a, "holder")[0].clone();
            (a.clone(), holder, w.attr(&a, "origin"))
        })
        .collect()
}

/// Every pane right the kernel knows at the agent's room is in `holders`, and the other way round.
fn all_recorded(t: &T, what: &str) {
    let mut there: Vec<String> = rights_at(t, &t.agent_room(), "flotte:pane")
        .into_iter()
        .map(|(a, _, _)| a)
        .collect();
    let session = t.part("flotte:Session");
    let mut known: Vec<String> = session["holders"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h.as_str().unwrap().splitn(3, ':').nth(2).unwrap().into())
        .collect();
    there.sort();
    known.sort();
    assert_eq!(there, known, "{what}");
}

/// A call of an operation: who, which, with what.
type Asked = (String, &'static str, Value);

/// `first` read, then `second` ran as a whole, then `first` writes.
fn overtaken(t: &T, first: &Asked, second: &Asked) -> Result<Value, String> {
    let (who, op, p) = second.clone();
    t.k.w.borrow_mut().between = Some(crate::sim::Between(std::sync::Arc::new(move |k| {
        ok(k.call(&who, op, p.clone(), Via::Request));
    })));
    let r = t.k.call(&first.0, first.1, first.2.clone(), Via::Request);
    assert!(t.k.w.borrow().between.is_none(), "{} wrote", first.1);
    r
}

/// Sharing, ending a share, starting and stopping, each overtaken by each: the later one is refused
/// and changes nothing, and no right is left that the session does not name.
#[test]
fn no_pane_right_escapes_two_operations_at_once() {
    for state in ["running", "exited"] {
        for (i, j) in (0..4).flat_map(|i| (0..4).map(move |j| (i, j))) {
            let t = T::new();
            t.start(&t.op, REF1);
            let (friend, writer) = (t.k.person("friend"), t.k.person("writer"));
            let agent = json!({ "agent": t.agent });
            let share = |to: &str, mode: &str| {
                let p = json!({ "agent": t.agent, "to": to, "mode": mode });
                (t.op.clone(), "sharePane", p)
            };
            let (who, op, p) = share(&friend, "write");
            ok(t.k.call(&who, op, p, Via::Request));
            if state == "exited" {
                ok(t.k.call(
                    &t.drone,
                    "reportState",
                    json!({ "session": t.session, "state": state, "paneRef": REF1 }),
                    Via::Request,
                ));
            }
            let asked: [Asked; 4] = [
                share(&writer, "write"),
                (
                    t.op.clone(),
                    "unsharePane",
                    json!({ "agent": t.agent, "to": friend }),
                ),
                (t.op.clone(), "stopSession", agent.clone()),
                (t.op.clone(), "startSession", agent),
            ];
            // a running session does not start
            if state == "running" && (i == 3 || j == 3) {
                continue;
            }
            let what = format!("{state}: {} overtaken by {}", asked[i].1, asked[j].1);
            let r = overtaken(&t, &asked[i], &asked[j]);
            assert_eq!(eid(r), "version.changed", "{what}");
            all_recorded(&t, &what);
            // asked again it does its work, or says why there is none
            let (who, op, p) = asked[i].clone();
            let _ = t.k.call(&who, op, p, Via::Request);
            all_recorded(&t, &format!("{what}, asked again"));
            if i == 1 {
                let left = rights_at(&t, &t.agent_room(), "flotte:pane");
                assert!(left.iter().all(|(_, h, _)| *h != friend), "{what}");
            }
        }
    }
}

/// What versions before 0.8.0 could leave: a right the module made that the session does not name.
fn stray(t: &T, profile: &str, account: &str) -> String {
    made(t, profile, account, &t.agent_room())
}

fn made(t: &T, profile: &str, account: &str, room: &str) -> String {
    let id = t.k.assign(profile, account, room);
    let mut w = t.k.w.borrow_mut();
    let o = w.objs.get_mut(&id).unwrap();
    o.attrs.insert("origin".into(), json!(crate::ORIGIN));
    id
}

/// Start, stop, the end of a share, a new share, the removal and the schedule end the module's own
/// strays, and never a right someone assigned by hand.
#[test]
fn strays_end_and_rights_given_by_hand_stay() {
    for op in [
        "startSession",
        "stopSession",
        "unsharePane",
        "sharePane",
        "removeAgent",
        "endRights",
    ] {
        for profile in ["flotte:paneOwner", "flotte:paneWriter", "flotte:paneViewer"] {
            let t = T::new();
            t.start(&t.op, REF1);
            let (lost, admin) = (t.k.person("lost"), t.k.person("chosen"));
            if op == "startSession" {
                t.stop(&t.op);
            }
            let gone = stray(&t, profile, &lost);
            let other = t.k.assign("flotte:operator", &lost, &t.agent_room());
            let hand = t.k.assign(profile, &admin, &t.agent_room());
            let what = format!("{op} {profile}");
            if op == "endRights" {
                assert_eq!(
                    ok(t.k.run_schedule("endRights"))["rightsEnded"],
                    json!(1),
                    "{what}"
                );
                let from = t.order_count();
                assert_eq!(
                    ok(t.k.run_schedule("endRights"))["rightsEnded"],
                    json!(0),
                    "{what}"
                );
                assert!(
                    t.orders_since(from).is_empty(),
                    "at rest nothing is written"
                );
            } else {
                let p = match op {
                    "unsharePane" => json!({ "agent": t.agent, "to": lost }),
                    "sharePane" => json!({ "agent": t.agent, "to": lost, "mode": "read" }),
                    _ => json!({ "agent": t.agent }),
                };
                let who = if op == "removeAgent" { &t.admin } else { &t.op };
                let r = ok(t.k.call(who, op, p, Via::Request));
                assert_eq!(r.get("unchanged"), None, "{what}");
            }
            let there = |id: &str| t.k.w.borrow().objs.contains_key(id);
            assert!(!there(&gone), "{what}");
            assert!(there(&hand) && there(&other), "{what}");
        }
    }
}

/// Ending a share of someone who also holds a right given by hand says so; the starter's own right
/// stays; and without anything to end nothing is written.
#[test]
fn the_end_of_a_share_names_a_right_given_by_hand() {
    let t = T::new();
    t.start(&t.op, REF1);
    let friend = t.k.person("friend");
    let unshare = |to: &str| {
        let p = json!({ "agent": t.agent, "to": to });
        ok(t.k.call(&t.op, "unsharePane", p, Via::Request))
    };
    let from = t.order_count();
    assert_eq!(unshare(&t.op)["unchanged"], json!(true));
    let hand = t.k.assign("flotte:paneWriter", &friend, &t.agent_room());
    // told only to a caller who reads assignments
    let r = unshare(&friend);
    assert_eq!((&r["unchanged"], r.get("byHand")), (&json!(true), None));
    t.k.assign("test:tenantAdmin", &t.op, "root");
    // one that the kernel or another module made is not called made by hand
    let origin = |o: &str| {
        let mut w = t.k.w.borrow_mut();
        let a = w.objs.get_mut(&hand).unwrap();
        a.attrs.insert("origin".into(), json!(o));
    };
    origin("agentCopy");
    let r = unshare(&friend);
    assert_eq!(
        (r.get("byHand"), &r["otherOrigin"]),
        (None, &json!("agentCopy"))
    );
    origin("");
    let r = unshare(&friend);
    assert_eq!(
        (&r["unchanged"], &r["byHand"]),
        (&json!(true), &json!(true))
    );
    assert!(t.orders_since(from).is_empty());
    let gone = stray(&t, "flotte:paneViewer", &friend);
    let another = stray(&t, "flotte:paneViewer", &t.k.person("another"));
    let r = unshare(&friend);
    assert!(t.k.w.borrow().objs.contains_key(&another), "not asked for");
    assert_eq!((r.get("unchanged"), &r["byHand"]), (None, &json!(true)));
    assert!(!t.k.w.borrow().objs.contains_key(&gone));
    // a stray of the starter goes, the right of the run stays
    let gone = stray(&t, "flotte:paneWriter", &t.op);
    unshare(&t.op);
    assert!(!t.k.w.borrow().objs.contains_key(&gone));
    ok(t.keys(&t.op, "x"));
}

/// Rights left behind end one object a minute. One that somebody keeps for good holds up no other:
/// the kernel does not count that as a failure. One that some module refuses rests the schedule
/// after three failures in a row; the rights left then stay, jobs age all the same, and once the
/// cause is gone and the schedule is resumed, all end.
#[test]
fn a_right_that_cannot_end_rests_the_schedule_or_waits() {
    for refused in [true, false] {
        let t = T::new();
        let lost = t.k.person("lost");
        let mut gone = Vec::new();
        for (_, sid) in fleets_with_starts(&t, 5) {
            let room = t.k.w.borrow().objs[&sid].rooms[0].clone();
            gone.push(made(&t, "flotte:paneWriter", &lost, &room));
        }
        let there = |id: &String| t.k.w.borrow().objs.contains_key(id);
        for id in &gone[..2] {
            let mut w = t.k.w.borrow_mut();
            let set = match refused {
                true => &mut w.undeletable,
                false => &mut w.delete_locks,
            };
            set.insert(id.clone());
        }
        let mut row = 0;
        for _ in 0..60 {
            let before = gone.iter().filter(|id| there(id)).count();
            let r = t.k.run_schedule("endRights");
            let after = gone.iter().filter(|id| there(id)).count();
            assert!(before - after <= 1, "one object a run");
            if let Err(e) = &r {
                let e = error_id(e);
                assert_eq!(e, if refused { "some.hook" } else { "lock.held" });
            }
            row = if refused && r.is_err() { row + 1 } else { 0 };
            let (state, failures) = t.k.generator("endRights");
            assert_eq!(failures, row);
            assert_eq!(state, if row == 3 { "resting" } else { "active" });
            t.k.advance(60_000);
            if state == "resting" {
                break;
            }
        }
        assert!(gone[..2].iter().all(there));
        if refused {
            assert_eq!(eid(t.k.run_schedule("endRights")), "generator.resting");
            let ov = ok(t.k.call(&t.admin, "overview", json!({}), Via::Request));
            let shown = ov["health"]["schedules"].as_array().unwrap();
            assert!(
                shown
                    .iter()
                    .any(|g| g["op"] == "endRights" && g["state"] == "resting")
            );
        } else {
            assert!(!gone[2..].iter().any(there));
        }
        // the jobs aged all the while
        let r = ok(t.k.schedule());
        assert_eq!((&r["changed"], &r["failed"]), (&json!(5), &json!(0)), "{r}");
        t.k.w.borrow_mut().undeletable.clear();
        t.k.w.borrow_mut().delete_locks.clear();
        if refused {
            t.k.resume("endRights");
        }
        for _ in 0..10 {
            t.k.advance(60_000);
            ok(t.k.run_schedule("endRights"));
        }
        assert!(!gone.iter().any(there));
    }
}

/// A run that meets a lock leaves the count of failures as it was.
#[test]
fn a_lock_neither_adds_a_failure_nor_forgets_one() {
    let t = T::new();
    let id = stray(&t, "flotte:paneWriter", &t.k.person("lost"));
    t.k.w.borrow_mut().undeletable = [id.clone()].into();
    assert_eq!(eid(t.k.run_schedule("endRights")), "some.hook");
    assert_eq!(t.k.generator("endRights").1, 1);
    t.k.w.borrow_mut().undeletable.clear();
    t.k.w.borrow_mut().delete_locks = [id.clone()].into();
    assert_eq!(eid(t.k.run_schedule("endRights")), "lock.held");
    assert_eq!(t.k.generator("endRights").1, 1);
    t.k.w.borrow_mut().delete_locks.clear();
    assert_eq!(ok(t.k.run_schedule("endRights"))["rightsEnded"], json!(1));
    assert_eq!(t.k.generator("endRights").1, 0);
}

/// When the assignments cannot be read, the run writes nothing and says why.
#[test]
fn an_unreadable_list_ends_no_right() {
    let t = T::new();
    t.start(&t.op, REF1);
    let id = stray(&t, "flotte:paneWriter", &t.k.person("lost"));
    for list in [
        "base:Assignment",
        "flotte:Session",
        "flotte:Agent",
        "flotte:Fleet",
    ] {
        t.k.w.borrow_mut().unreadable = [(list.to_string(), "query.failed".to_string())].into();
        let r = ok(t.k.run_schedule("endRights"));
        let none = json!({ "rightsEnded": 0, "objectsLeft": 0, "passedOver": 0, "rightsError": "query.failed" });
        assert_eq!(r, none, "{list}");
    }
    t.k.w.borrow_mut().unreadable.clear();
    // so slow that no order fits into the run any more
    t.k.w.borrow_mut().read_delay = 900;
    let r = ok(t.k.run_schedule("endRights"));
    assert_eq!(
        (&r["objectsLeft"], &r["rightsError"]),
        (&json!(1), &json!("too_slow"))
    );
    t.k.w.borrow_mut().read_delay = 0;
    // only the module's own account ends rights
    let r = ok(t.k.call(&t.admin, "endRights", json!({}), Via::Request));
    assert_eq!(r, json!({}));
    assert!(t.k.w.borrow().objs.contains_key(&id));
    assert_eq!(ok(t.k.run_schedule("endRights"))["rightsEnded"], json!(1));
}

/// While the removal of an agent waits, the schedule leaves its rights alone: they end with its room,
/// and the drone may hold the session.
#[test]
fn rights_of_an_agent_being_removed_end_with_its_room() {
    let t = T::new();
    ok(t.k.call(
        &t.admin,
        "removeAgent",
        json!({ "agent": t.agent }),
        Via::Request,
    ));
    stray(&t, "flotte:paneWriter", &t.k.person("lost"));
    stray(&t, "flotte:agent", &t.k.agent_account("x"));
    let from = t.order_count();
    let r = ok(t.k.run_schedule("endRights"));
    assert_eq!(
        (&r["rightsEnded"], &r["objectsLeft"]),
        (&json!(0), &json!(0))
    );
    assert_eq!(t.order_count(), from);
}

/// The schedule and the operations that give rights, each overtaken by the other: whoever comes
/// second is told so, no valid right ends, and what was left behind is gone in the end.
#[test]
fn the_end_of_rights_and_the_operations_leave_each_other_alone() {
    for i in 0..5 {
        for schedule_first in [true, false] {
            let t = T::new();
            t.start(&t.op, REF1);
            let (lost, friend) = (t.k.person("lost"), t.k.person("friend"));
            let (d, a) = (t.k.drone_account("d"), t.k.agent_account("a"));
            let left = match i {
                0..=2 => stray(&t, "flotte:paneWriter", &lost),
                3 => made(&t, "flotte:drone", &t.k.drone_account("x"), &t.fleet_room),
                _ => stray(&t, "flotte:agent", &t.k.agent_account("x")),
            };
            if i == 0 {
                t.stop(&t.op);
            }
            let agent = json!({ "agent": t.agent });
            let (who, op, p): Asked = match i {
                0 => (t.op.clone(), "startSession", agent),
                1 => (t.op.clone(), "stopSession", agent),
                2 => {
                    let p = json!({ "agent": t.agent, "to": friend, "mode": "read" });
                    (t.op.clone(), "sharePane", p)
                }
                3 => {
                    let p = json!({ "fleet": t.fleet, "drone": d });
                    (t.admin.clone(), "bindDrone", p)
                }
                _ => {
                    let p = json!({ "agent": t.agent, "account": a });
                    (t.admin.clone(), "linkAccount", p)
                }
            };
            let what = format!("{op}, schedule first: {schedule_first}");
            if i == 0 {
                // stopping has ended it already
                stray(&t, "flotte:paneWriter", &lost);
            }
            let (w2, o2, p2) = (who.clone(), op, p.clone());
            t.k.w.borrow_mut().between = Some(crate::sim::Between(std::sync::Arc::new(move |k| {
                ok(match schedule_first {
                    true => k.run_schedule("endRights"),
                    false => k.call(&w2, o2, p2.clone(), Via::Request),
                });
            })));
            let r = match schedule_first {
                true => t.k.call(&who, op, p.clone(), Via::Request),
                false => t.k.run_schedule("endRights"),
            };
            assert!(t.k.w.borrow().between.is_none(), "{what}");
            assert_eq!(eid(r), "version.changed", "{what}");
            assert_eq!(t.k.generator("endRights").1, 0, "{what}");
            if schedule_first {
                ok(t.k.call(&who, op, p, Via::Request));
            }
            for _ in 0..3 {
                t.k.advance(60_000);
                ok(t.k.run_schedule("endRights"));
            }
            assert!(!t.k.w.borrow().objs.contains_key(&left), "{what}");
            all_recorded(&t, &what);
            let bound = |at: &str, profile: &str, key: &str| {
                let there = rights_at(&t, at, profile);
                let of = if key == "droneAssignment" {
                    &t.fleet
                } else {
                    &t.agent
                };
                assert_eq!(there.len(), 1, "{what}");
                assert_eq!(json!(there[0].0), t.k.w.borrow().attr(of, key), "{what}");
            };
            bound(&t.fleet_room, "flotte:drone", "droneAssignment");
            bound(&t.agent_room(), "flotte:agent", "accountAssignment");
        }
    }
}

/// The drone's assignment at a retired fleet that must not be deleted: the drone stays linked until
/// both can end, and no run writes the fleet meanwhile.
#[test]
fn a_retired_fleet_waits_whole_for_a_locked_assignment() {
    let t = T::new();
    let asg = rights_at(&t, &t.fleet_room, "flotte:drone")[0].0.clone();
    t.k.w.borrow_mut().objs.get_mut(&t.fleet).unwrap().attrs["state"] = json!("retired");
    t.k.w.borrow_mut().delete_locks = [asg.clone()].into();
    let before = t.k.w.borrow().objs[&t.fleet].version;
    assert_eq!(eid(t.k.run_schedule("endRights")), "lock.held");
    assert_eq!(t.k.w.borrow().objs[&t.fleet].version, before);
    t.k.w.borrow_mut().delete_locks.clear();
    assert_eq!(ok(t.k.run_schedule("endRights"))["rightsEnded"], json!(1));
    assert!(!t.k.w.borrow().objs.contains_key(&asg));
}

/// An assignment whose account the carrier cannot read ends only where the agent names another one
/// as its own; with nothing to compare it stays.
#[test]
fn an_assignment_of_an_unreadable_account_is_judged_by_its_id() {
    for bound in [true, false] {
        let t = T::new();
        let hidden = t.k.agent_account("hidden");
        let id = stray(&t, "flotte:agent", &hidden);
        if !bound {
            let mut w = t.k.w.borrow_mut();
            let a = w.objs.get_mut(&t.agent).unwrap();
            a.attrs.insert("accountAssignment".into(), Value::Null);
            let s = w.objs.get_mut(&t.session).unwrap();
            s.attrs.insert("accountId".into(), Value::Null);
        }
        let mut w = t.k.w.borrow_mut();
        w.unseen.extend([hidden, t.account.clone()]);
        drop(w);
        let ended = usize::from(bound);
        assert_eq!(
            ok(t.k.run_schedule("endRights"))["rightsEnded"],
            json!(ended)
        );
        assert_eq!(t.k.w.borrow().objs.contains_key(&id), !bound);
    }
}

/// Two accounts for an agent that has none yet, at the same moment: one gets it.
#[test]
fn two_first_accounts_at_once_leave_one() {
    let t = T::new();
    let p = json!({ "fleet": t.fleet, "name": "second", "profile": "shell" });
    let r = ok(t.k.call(&t.admin, "addAgent", p, Via::Request));
    let (agent, session) = (s(&r, "agent"), s(&r, "session"));
    let room = t.k.w.borrow().objs[&session].rooms[0].clone();
    let (a1, a2) = (t.k.agent_account("a1"), t.k.agent_account("a2"));
    let link = |a: &str| -> Asked {
        let p = json!({ "agent": agent, "account": a });
        (t.admin.clone(), "linkAccount", p)
    };
    assert_eq!(
        eid(overtaken(&t, &link(&a1), &link(&a2))),
        "version.changed"
    );
    let left = rights_at(&t, &room, "flotte:agent");
    assert_eq!((left.len(), &left[0].1), (1, &a2));
}

/// `overview` shows whoever may list assignments the rights the session does not name.
#[test]
fn overview_shows_rights_the_session_does_not_name() {
    let t = T::new();
    t.start(&t.op, REF1);
    let (lost, chosen) = (t.k.person("lost"), t.k.person("chosen"));
    stray(&t, "flotte:paneWriter", &lost);
    t.k.assign("flotte:paneViewer", &chosen, &t.agent_room());
    let other = t.k.person("other");
    let id = t.k.assign("flotte:paneViewer", &other, &t.agent_room());
    let mut w = t.k.w.borrow_mut();
    let o = w.objs.get_mut(&id).unwrap();
    o.attrs.insert("origin".into(), json!("module:x"));
    drop(w);
    let holders = |who: &str| {
        let o = ok(t.k.call(who, "overview", json!({}), Via::Request));
        o["fleets"][0]["agents"][0]["session"]["holders"].clone()
    };
    let owner = json!({ "mode": "owner", "account": t.op });
    assert_eq!(
        holders(&t.op),
        json!([owner]),
        "the starter lists no assignments"
    );
    let tenant = t.k.person("tenant-admin");
    t.k.assign("test:tenantAdmin", &tenant, "root");
    let seen = holders(&tenant);
    let seen = seen.as_array().unwrap();
    assert_eq!(seen.len(), 4, "{seen:?}");
    assert_eq!(seen[0], owner);
    let x = json!({ "mode": "read", "account": other, "recorded": false, "byHand": false, "origin": "module:x" });
    assert!(seen.contains(&x), "{seen:?}");
    for (mode, account, by_hand) in [("write", &lost, false), ("read", &chosen, true)] {
        let x = json!({ "mode": mode, "account": account, "recorded": false, "byHand": by_hand });
        assert!(seen.contains(&x), "{seen:?}");
    }
}

/// The other assignments the module keeps an id of: the drone's at the fleet and the agent account's
/// at the agent's room. Two bindings at once leave one, and two agents added at once two slots.
#[test]
fn two_bindings_at_once_leave_one_assignment() {
    let t = T::new();
    let ask = |op: &'static str, p: Value| -> Asked { (t.admin.clone(), op, p) };
    let bind = |d: &str| ask("bindDrone", json!({ "fleet": t.fleet, "drone": d }));
    let (d1, d2) = (t.k.drone_account("d1"), t.k.drone_account("d2"));
    assert_eq!(
        eid(overtaken(&t, &bind(&d1), &bind(&d2))),
        "version.changed"
    );
    let left = rights_at(&t, &t.fleet_room, "flotte:drone");
    assert_eq!((left.len(), &left[0].1), (1, &d2));
    // accounts
    let (a1, a2) = (t.k.agent_account("a1"), t.k.agent_account("a2"));
    let link = |a: &str| ask("linkAccount", json!({ "agent": t.agent, "account": a }));
    assert_eq!(
        eid(overtaken(&t, &link(&a1), &link(&a2))),
        "version.changed"
    );
    let left = rights_at(&t, &t.agent_room(), "flotte:agent");
    assert_eq!((left.len(), &left[0].1), (1, &a2));
    // agents: names of their own, one free slot after the other
    let add = |n: &str| {
        let p = json!({ "fleet": t.fleet, "name": n, "profile": "shell" });
        ask("addAgent", p)
    };
    assert_eq!(
        eid(overtaken(&t, &add("one"), &add("two"))),
        "version.changed"
    );
    let (who, op, p) = add("one");
    let one = ok(t.k.call(&who, op, p, Via::Request));
    let (agent, room) = (s(&one, "agent"), s(&one, "room"));
    assert_eq!(one["slot"], json!(2), "0 and 1 are taken");
    // an account of the module's own
    let make = ask("createAccount", json!({ "agent": agent }));
    assert_eq!(eid(overtaken(&t, &make, &make)), "version.changed");
    assert_eq!(rights_at(&t, &room, "flotte:agent").len(), 1);
    // an account made and one linked
    let (agent, room) = {
        let (who, op, p) = add("three");
        let r = ok(t.k.call(&who, op, p, Via::Request));
        (s(&r, "agent"), s(&r, "room"))
    };
    let a3 = t.k.agent_account("a3");
    let make = ask("createAccount", json!({ "agent": agent }));
    let link = ask("linkAccount", json!({ "agent": agent, "account": a3 }));
    assert_eq!(eid(overtaken(&t, &make, &link)), "version.changed");
    let left = rights_at(&t, &room, "flotte:agent");
    assert_eq!((left.len(), &left[0].1), (1, &a3));
    // a fleet retired while a drone is bound
    let p = json!({ "name": "empty" });
    let r = ok(t.k.call(&t.admin, "createFleet", p, Via::Request));
    let (fleet, room) = (s(&r, "fleet"), s(&r, "room"));
    let retire = ask("retireFleet", json!({ "fleet": fleet }));
    let bind = ask("bindDrone", json!({ "fleet": fleet, "drone": d1 }));
    assert_eq!(eid(overtaken(&t, &retire, &bind)), "version.changed");
    let (who, op, p) = retire;
    ok(t.k.call(&who, op, p, Via::Request));
    assert_eq!(rights_at(&t, &room, "flotte:drone").len(), 0);
}

/// A drone serves one fleet and an account one agent, also when two ask at once: no object of the
/// module carries that rule, so the operations go one after the other.
#[test]
fn nothing_is_bound_twice_at_once() {
    let t = T::new();
    let ask = |op: &'static str, p: Value| -> Asked { (t.admin.clone(), op, p) };
    let fleet = |n: &str| {
        let p = json!({ "name": n });
        let r = ok(t.k.call(&t.admin, "createFleet", p, Via::Request));
        (s(&r, "fleet"), s(&r, "room"))
    };
    let ((f1, r1), (f2, r2)) = (fleet("one"), fleet("two"));
    let d = t.k.drone_account("d");
    let bind = |f: &str| ask("bindDrone", json!({ "fleet": f, "drone": d }));
    let r = overtaken(&t, &bind(&f1), &bind(&f2));
    assert_eq!(eid(r), "flotte.bad_drone");
    assert!(rights_at(&t, &r1, "flotte:drone").is_empty());
    assert_eq!(rights_at(&t, &r2, "flotte:drone").len(), 1);
    let (other, _, _) = second_agent(&t);
    let a = t.k.agent_account("a");
    let link = |x: &str| ask("linkAccount", json!({ "agent": x, "account": a }));
    let r = overtaken(&t, &link(&other), &link(&t.agent));
    assert_eq!(eid(r), "flotte.bad_account");
    assert!(!t.k.w.borrow().targets(&other, "account").contains(&a));
    let held: Vec<Value> =
        t.k.w
            .borrow()
            .orders
            .iter()
            .map(|(_, o)| o.clone())
            .collect();
    let oldest = json!([{ "op": "hold", "id": t.fleet }]);
    assert!(held.contains(&oldest), "the oldest fleet is held");
}

/// Other operations that rest on what they read of the fleet or the agent.
#[test]
fn an_operation_overtaken_at_its_fleet_or_agent_changes_nothing() {
    let t = T::new();
    let ask = |op: &'static str, p: Value| -> Asked { (t.admin.clone(), op, p) };
    // the drone registers while the fleet gets another one
    let d = t.k.drone_account("d");
    let p = json!({ "fleet": t.fleet, "profiles": ["shell"], "droneVersion": crate::VERSION, "sealKey": "b2xk" });
    let register: Asked = (t.drone.clone(), "registerDrone", p);
    let bind = ask("bindDrone", json!({ "fleet": t.fleet, "drone": d }));
    assert_eq!(eid(overtaken(&t, &register, &bind)), "version.changed");
    assert_ne!(t.k.w.borrow().attr(&t.fleet, "sealKey"), json!("b2xk"));
    // a code asked for while the agent gets another account
    let p = json!({ "fleet": t.fleet, "name": "coded", "profile": "shell" });
    let r = ok(t.k.call(&t.admin, "addAgent", p, Via::Request));
    let agent = json!({ "agent": s(&r, "agent") });
    ok(t.k.call(&t.admin, "createAccount", agent.clone(), Via::Request));
    let a = t.k.agent_account("a");
    let link = ask(
        "linkAccount",
        json!({ "agent": s(&r, "agent"), "account": a }),
    );
    let r = overtaken(&t, &ask("issueCode", agent), &link);
    assert_eq!(eid(r), "version.changed");
    // an agent removed while its account is linked anew
    let f = F::new();
    let t = &f.t;
    let link = |waker: &str| {
        let p = json!({ "agent": f.agent, "account": f.acc, "waker": waker });
        (t.admin.clone(), "linkAccount", p)
    };
    let (who, op, p) = link(&t.drone);
    ok(t.k.call(&who, op, p, Via::Request));
    let remove: Asked = (t.admin.clone(), "removeAgent", json!({ "agent": f.agent }));
    let r = overtaken(t, &remove, &link(&d));
    assert_eq!(eid(r), "version.changed");
    ok(t.k.call(&t.admin, "removeAgent", remove.2, Via::Request));
    let room = t.k.w.borrow().objs[&f.session].rooms[0].clone();
    assert!(rights_at(t, &room, "flotte:agent").is_empty());
}

/// The schedule ends what two bindings at once left before 0.8.0: the profile of a drone that is not
/// the fleet's, also at a retired fleet, whose drone is free again, and that of an account that is
/// not the agent's. The bound ones, those given by hand and the displaced account itself stay.
#[test]
fn the_schedule_ends_the_rights_of_displaced_drones_and_accounts() {
    let t = T::new();
    let made = |profile: &str, account: &str, room: &str| {
        let id = t.k.assign(profile, account, room);
        let mut w = t.k.w.borrow_mut();
        let o = w.objs.get_mut(&id).unwrap();
        o.attrs.insert("origin".into(), json!(crate::ORIGIN));
        id
    };
    let there = |id: &str| t.k.w.borrow().objs.contains_key(id);
    // as many runs as it takes, one object each
    let ended = || {
        let mut n = 0;
        loop {
            t.k.advance(60_000);
            let r = ok(t.k.run_schedule("endRights"));
            assert_eq!(r["rightsError"], Value::Null, "{r}");
            n += r["rightsEnded"].as_u64().unwrap();
            if r["objectsLeft"] == json!(0) {
                return json!(n);
            }
        }
    };
    assert_eq!(ended(), json!(0));
    let bound = [
        rights_at(&t, &t.fleet_room, "flotte:drone"),
        rights_at(&t, &t.agent_room(), "flotte:agent"),
    ];
    assert_eq!((bound[0].len(), bound[1].len()), (1, 1));
    let (d, d2) = (t.k.drone_account("d"), t.k.drone_account("d2"));
    let a = t.k.agent_account("a");
    let drone = made("flotte:drone", &d, &t.fleet_room);
    let agent = made("flotte:agent", &a, &t.agent_room());
    let hand = [
        t.k.assign("flotte:drone", &d2, &t.fleet_room),
        t.k.assign("flotte:agent", &a, &t.agent_room()),
    ];
    assert_eq!(ended(), json!(2));
    assert!(!there(&drone) && !there(&agent));
    assert!(there(&hand[0]) && there(&hand[1]) && there(&a) && there(&d));
    assert!(there(&bound[0][0].0) && there(&bound[1][0].0));
    let from = t.order_count();
    assert_eq!(ended(), json!(0));
    assert!(
        t.orders_since(from).is_empty(),
        "at rest nothing is written"
    );
    // the account's reference may be hidden: the id of the assignment counts then
    t.k.w.borrow_mut().unseen.insert(t.account.clone());
    t.k.w.borrow_mut().unseen.insert(t.drone.clone());
    assert_eq!(ended(), json!(0));
    // a fleet retired while a drone was bound
    let p = json!({ "name": "old" });
    let r = ok(t.k.call(&t.admin, "createFleet", p, Via::Request));
    let (fleet, room) = (s(&r, "fleet"), s(&r, "room"));
    let bind = |f: &str| {
        let p = json!({ "fleet": f, "drone": d });
        t.k.call(&t.admin, "bindDrone", p, Via::Request)
    };
    ok(bind(&fleet));
    t.k.w.borrow_mut().objs.get_mut(&fleet).unwrap().attrs["state"] = json!("retired");
    assert_eq!(eid(bind(&t.fleet)), "flotte.bad_drone");
    assert_eq!(ended(), json!(1));
    assert!(rights_at(&t, &room, "flotte:drone").is_empty());
    assert_eq!(t.k.w.borrow().attr(&fleet, "droneAssignment"), Value::Null);
    ok(bind(&t.fleet));
}
