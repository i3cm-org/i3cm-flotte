// SPDX-License-Identifier: Apache-2.0
//! Types of other modules with ends named like the module's at its objects. Kernel 0.13.0-alpha.4 reads an
//! end of the type whose name sorts first (`aaa:Twin` hides `flotte:Agent.account`, `zzz:Twin` does not);
//! `World::own_first` is a kernel that reads the module's own.

use super::*;

const TWINS: [&str; 2] = ["aaa:Twin", "zzz:Twin"];

/// Every reader: which type of another module, and whether the kernel reads the module's own ends first.
fn kernels() -> Vec<(&'static str, bool)> {
    TWINS
        .into_iter()
        .flat_map(|t| [(t, false), (t, true)])
        .collect()
}

/// The type at an object, as one attached before the upgrade, or along with another type.
fn put(t: &T, id: &str, ty: &str) {
    let mut w = t.k.w.borrow_mut();
    let o = w.objs.get_mut(id).unwrap();
    o.types.push(ty.into());
    o.parts.insert(ty.into(), Default::default());
}

/// A tenant administrator takes it off, the way `flotte.foreign_type` names.
fn take_off(t: &T, id: &str, ty: &str) {
    let who = tenant_admin(t);
    ok(t.k.order(&who, &json!([{ "op": "detach", "id": id, "type": ty }])));
}

fn tenant_admin(t: &T) -> String {
    let who = t.k.person(&format!("tenant-admin-{}", t.order_count()));
    t.k.assign("test:tenantAdmin", &who, "root");
    who
}

fn screen_of(t: &T, session: &str) -> String {
    t.k.w.borrow().targets(session, "screen")[0].clone()
}

fn call(t: &T, op: &str, p: Value) -> Result<Value, String> {
    t.k.call(&t.admin, op, p, Via::Request)
}

fn entry(t: &T, agent: &str) -> Value {
    let v = ok(call(t, "overview", json!({})));
    let fleets = v["fleets"].as_array().unwrap().clone();
    let mut all = fleets
        .iter()
        .flat_map(|f| f["agents"].as_array().unwrap().clone());
    all.find(|a| a["id"] == json!(agent)).expect("the agent")
}

/// What the simulated kernel answers, for the other tests to rest on.
#[test]
fn the_first_type_by_name_gives_the_end() {
    for (ty, own_first) in kernels() {
        let t = T::new();
        t.k.w.borrow_mut().own_first = own_first;
        let (agent, _, acc, _) = made_agent(&t);
        put(&t, &agent, ty);
        let w = t.k.w.borrow();
        let sys = w.carrier.clone();
        let read = crate::refs(&w.view(&sys, &agent).unwrap(), "account");
        let hidden = ty == "aaa:Twin" && !own_first;
        assert_eq!(read.is_empty(), hidden, "{ty} {own_first}");
        assert!(hidden || read == [acc]);
    }
}

/// With two types of other modules and none of this one at an object, a kernel that reads the module's own ends
/// first says nothing of the end; one that goes by the name gives the first.
#[test]
fn an_end_of_two_other_modules_is_left_out() {
    for own_first in [false, true] {
        let t = T::new();
        t.k.w.borrow_mut().own_first = own_first;
        for ty in TWINS {
            put(&t, &t.fleet, ty);
            let mut w = t.k.w.borrow_mut();
            w.link(&format!("{ty}.account"), &t.fleet, &t.account);
        }
        let w = t.k.w.borrow();
        let read = crate::refs(&w.view(&w.carrier, &t.fleet).unwrap(), "account");
        assert_eq!(read.is_empty(), own_first);
    }
}

/// Nobody attaches a type of another module to an object of the module, but tasks at agents and fleets;
/// what the kernel attaches itself and the module's own types pass.
#[test]
fn types_of_other_modules_do_not_attach() {
    let t = T::new();
    let who = tenant_admin(&t);
    let sys = t.k.w.borrow().carrier.clone();
    let screen = screen_of(&t, &t.session);
    for id in [&t.fleet, &t.agent, &t.session, &screen] {
        for ty in TWINS {
            let ops = json!([{ "op": "attach", "id": id, "type": ty, "values": {} }]);
            assert_eq!(eid(t.k.order(&who, &ops)), "flotte.type_refused");
            let own = t.k.w.borrow().clone().apply(&sys, &ops);
            assert_eq!(eid(own), "flotte.type_refused");
        }
        let task = json!([{ "op": "attach", "id": id, "type": "tasks:Task",
            "values": { "subject": "theirs", "status": "open" } }]);
        let r = t.k.order(&who, &task);
        if [&t.fleet, &t.agent].contains(&id) {
            ok(r);
            let deadline = json!([{ "op": "attach", "id": id, "type": "tasks:Deadline",
                "values": {} }]);
            ok(t.k.order(&who, &deadline));
        } else {
            assert_eq!(eid(r), "flotte.type_refused");
        }
    }
    // a task from before at the session or the snapshot: the tasks module still puts its own marks there,
    // and nobody else anything
    for id in [&t.session, &screen] {
        let mut w = t.k.w.borrow().clone();
        let o = w.objs.get_mut(id).unwrap();
        o.types.push("tasks:Task".into());
        let task = json!({ "subject": "theirs", "status": "open" });
        o.parts
            .insert("tasks:Task".into(), task.as_object().unwrap().clone());
        for (ty, want) in [("tasks:Deadline", true), ("aaa:Twin", false)] {
            let ops = json!([{ "op": "attach", "id": id, "type": ty, "values": {} }]);
            let r = w.clone().apply(&who, &ops);
            assert_eq!(r.is_ok(), want, "{id} {ty}: {r:?}");
        }
    }
    // a module that has its task there needs its type there to take it off; the module's own task is
    // nobody else's way in
    for (role, want) in [("aaa:clerk", true), ("flotte:fleetOperator", false)] {
        let mut w = t.k.w.borrow().clone();
        let o = w.objs.get_mut(&t.agent).unwrap();
        let task = o.parts.get_mut("tasks:Task").unwrap();
        task.insert("role".into(), json!(role));
        for ty in TWINS {
            let ops = json!([{ "op": "attach", "id": t.agent, "type": ty, "values": {} }]);
            let r = w.clone().apply(&who, &ops);
            assert_eq!(r.is_ok(), want && ty == "aaa:Twin", "{role} {ty}: {r:?}");
        }
    }
    // the kernel's failure type, and the job parts of the module
    t.start(&t.op, REF1);
    t.remove();
    assert_eq!(t.wipe_fails(true)["failed"], json!(true));
}

/// The hooks on `attach` the simulation runs are those of `i3cm/module.ts`.
#[test]
fn the_simulated_attach_hooks_are_those_of_module_ts() {
    let ts = include_str!("../../../../i3cm/module.ts");
    let declared: Vec<&str> = ts
        .lines()
        .filter(|l| l.contains("on: \"attach\", phase: \"before\", op: \"guard\""))
        .map(|l| l.split('"').nth(1).unwrap())
        .collect();
    assert_eq!(declared, crate::sim::ATTACH_HOOKS);
}

/// Where the type hangs already every operation that rests on what the objects point to refuses and
/// changes nothing, the overview loads and marks the agent, and once the type is off all is as before.
#[test]
fn operations_refuse_at_an_object_with_a_type_of_another_module() {
    for (ty, own_first) in kernels() {
        for at in 0..4 {
            let t = T::new();
            t.k.w.borrow_mut().own_first = own_first;
            let (agent, session, acc, token) = made_agent(&t);
            let other = t.k.agent_account("other");
            let screen = screen_of(&t, &session);
            let id = [&agent, &session, &t.fleet, &screen][at].clone();
            put(&t, &id, ty);
            let what = format!("{ty} {own_first} {at}");
            let accounts = |t: &T| t.k.w.borrow().of_type("base:AgentAccount").len();
            let before = accounts(&t);
            let a = json!({ "agent": agent });
            let mut calls = vec![("removeAgent", a.clone())];
            // nothing else rests on the snapshot
            if at < 3 {
                calls.extend([
                    ("createAccount", a.clone()),
                    ("issueCode", a.clone()),
                    ("linkAccount", json!({ "agent": agent, "account": other })),
                    ("unlinkAccount", a.clone()),
                    ("startSession", a.clone()),
                    ("stopSession", a.clone()),
                ]);
            }
            if at == 2 {
                let f = json!({ "fleet": t.fleet });
                calls.push(("unbindDrone", f.clone()));
                calls.push(("retireFleet", f));
                calls.push(("bindDrone", json!({ "fleet": t.fleet, "drone": t.drone })));
            }
            for (op, p) in calls {
                let e = call(&t, op, p).expect_err(op);
                assert_eq!(error_id(&e), "flotte.foreign_type", "{what} {op}: {e}");
                let e: Value = serde_json::from_str(&e).unwrap();
                assert_eq!(e["status"], json!(409));
                assert_eq!(e["params"], json!({ "object": id, "types": [ty] }));
            }
            assert_eq!(accounts(&t), before, "{what}");
            assert!(t.k.token_account(&token).is_some(), "{what}");
            let seen = entry(&t, &agent);
            assert_eq!(seen["account"], json!(acc), "{what}");
            if at < 2 {
                assert_eq!(seen["foreignTypes"], json!([ty]), "{what}");
                assert_eq!(seen["canStart"], json!(false));
            } else {
                assert_eq!(seen["foreignTypes"], Value::Null);
            }
            let v = ok(call(&t, "overview", json!({ "fleet": t.fleet })));
            let mark = &v["fleets"][0]["foreignTypes"];
            assert_eq!(mark, &if at == 2 { json!([ty]) } else { Value::Null });
            assert_eq!(v["fleets"][0]["agents"].as_array().unwrap().len(), 2);
            take_off(&t, &id, ty);
            assert_eq!(entry(&t, &agent)["foreignTypes"], Value::Null);
            ok(call(&t, "removeAgent", a));
            assert_eq!(accounts(&t), before - 1, "{what}");
            assert_eq!(t.k.token_account(&token), None);
            let (lock, s) = lock_wipe(&t.k, &t.drone).unwrap();
            ok(report_wipe(&t.k, &t.drone, &lock, &s));
            assert!(!t.k.w.borrow().objs.contains_key(&agent));
        }
    }
}

/// The type comes while the drone removes the home: the report is refused with the reason, and goes
/// through once the type is off.
#[test]
fn a_removal_waits_until_the_type_is_off() {
    for (ty, own_first) in kernels() {
        let t = T::new();
        t.k.w.borrow_mut().own_first = own_first;
        t.remove();
        let screen = screen_of(&t, &t.session);
        for id in [&t.agent, &t.session, &t.fleet, &screen] {
            put(&t, id, ty);
            let (lock, s) = lock_wipe(&t.k, &t.drone).unwrap();
            let r = report_wipe(&t.k, &t.drone, &lock, &s);
            assert_eq!(eid(r), "flotte.foreign_type", "{ty} {id}");
            t.k.w.borrow_mut().locks.clear();
            take_off(&t, id, ty);
        }
        let (lock, s) = lock_wipe(&t.k, &t.drone).unwrap();
        ok(report_wipe(&t.k, &t.drone, &lock, &s));
    }
}

/// The type of a module that is switched off shows to nobody, but its ends still count: the copy of the
/// account's id and the account itself tell. Never is an agent said to have none, and never does the
/// account of another agent go.
#[test]
fn a_type_nobody_sees_hides_no_account() {
    for filled in [false, true] {
        let t = T::new();
        t.k.w.borrow_mut().inactive.insert("aaa".into());
        let (agent, session, acc, token) = made_agent(&t);
        let (_, _, theirs, their_token) = made_agent_named(&t, "second");
        put(&t, &agent, "aaa:One");
        if filled {
            t.k.w.borrow_mut().link("aaa:One.account", &agent, &theirs);
        }
        for op in ["removeAgent", "unlinkAccount", "createAccount", "issueCode"] {
            let e = call(&t, op, json!({ "agent": agent })).expect_err(op);
            assert_eq!(error_id(&e), "flotte.foreign_type", "{op}: {e}");
        }
        let r = t.tick();
        assert_eq!(r["accountsGone"], json!(0), "{r}");
        // without the copy only the account can tell that it is another agent's
        if filled {
            t.set(&session, json!({ "accountId": null }));
            for op in ["removeAgent", "unlinkAccount", "issueCode"] {
                assert_eq!(
                    eid(call(&t, op, json!({ "agent": agent }))),
                    "flotte.foreign_type"
                );
            }
        } else {
            let kept = t.k.w.borrow().attr(&session, "accountId");
            assert_eq!(kept, json!(acc));
            // the schedule of an earlier version emptied the copy, and one still earlier kept no origin
            t.set(&session, json!({ "accountId": null }));
            for _ in 0..2 {
                for op in ["removeAgent", "unlinkAccount", "createAccount"] {
                    assert_eq!(
                        eid(call(&t, op, json!({ "agent": agent }))),
                        "flotte.foreign_type"
                    );
                }
                t.set(&agent, json!({ "accountOrigin": null }));
            }
        }
        for (a, token) in [(&acc, &token), (&theirs, &their_token)] {
            assert!(t.k.w.borrow().objs.contains_key(a));
            assert!(t.k.token_account(token).is_some());
        }
    }
}

/// The schedules leave such an object alone and count it: no id of an account is emptied, no right ends,
/// no task comes or goes, and it is no failure.
#[test]
fn the_schedules_pass_over_an_object_with_a_type_of_another_module() {
    for (ty, own_first) in kernels() {
        for at in 0..3 {
            let t = T::new();
            t.k.w.borrow_mut().own_first = own_first;
            let (agent, session, _, _) = made_agent(&t);
            t.set(&agent, json!({ "wakerStale": true }));
            t.sync();
            let id = [&agent, &session, &t.fleet][at].clone();
            put(&t, &id, ty);
            // a second one, so that a failure at two objects would rest the schedule
            put(&t, &t.agent, ty);
            // the mark goes, so the task would too; the drone fell silent, so one would come
            t.set(&agent, json!({ "wakerStale": false }));
            let before = t.k.dump();
            for _ in 0..4 {
                for op in ["tick", "syncTasks", "syncAccountTasks", "endRights"] {
                    let r = ok(t.k.run_schedule(op));
                    assert!(r["passedOver"].as_u64().unwrap() > 0, "{ty} {at} {op}: {r}");
                    if op != "endRights" {
                        assert_eq!(r["failed"], json!(0), "{ty} {at} {op}: {r}");
                    } else {
                        assert_eq!(r["rightsEnded"], json!(0), "{r}");
                    }
                }
                t.next_minute();
            }
            assert_eq!(t.k.dump(), before, "{ty} {own_first} {at}");
            take_off(&t, &id, ty);
            take_off(&t, &t.agent, ty);
            assert_eq!(t.sync()["detached"], json!(1));
        }
    }
}

/// One agent with such a type does not keep the fleet from running, and does not end an upgrade.
#[test]
fn the_fleet_runs_and_upgrades_without_that_agent() {
    for (ty, own_first) in kernels() {
        let t = T::new();
        t.k.w.borrow_mut().own_first = own_first;
        let (agent, session, acc, _) = made_agent(&t);
        t.set(&agent, json!({ "enroll": "delivered" }));
        put(&t, &agent, ty);
        let r = ok(t.k.call(
            &t.drone,
            "registerDrone",
            json!({ "fleet": t.fleet, "profiles": ["shell"], "droneVersion": crate::VERSION }),
            Via::Request,
        ));
        assert_eq!(r["passedOver"], json!([agent]));
        assert_eq!(r["sessions"].as_array().unwrap().len(), 1);
        let r = ok(t.k.upgrade());
        assert_eq!(r["removingInconsistent"], json!(0));
        assert_eq!(t.k.w.borrow().attr(&agent, "enroll"), json!("delivered"));
        assert_eq!(t.k.w.borrow().attr(&session, "accountId"), json!(acc));
        t.set(&agent, json!({ "state": "removing" }));
        assert_eq!(ok(t.k.upgrade())["removingInconsistent"], json!(1));
    }
}

/// The holder of an assignment with another module's type is nobody known: no right of the bound account
/// ends for it.
#[test]
fn a_hidden_holder_ends_no_right() {
    for ty in TWINS {
        let t = T::new();
        let (agent, _, _, _) = made_agent(&t);
        let asg = t.k.w.borrow().attr(&agent, "accountAssignment");
        put(&t, asg.as_str().unwrap(), ty);
        let r = ok(t.k.run_schedule("endRights"));
        assert_eq!(r["rightsEnded"], json!(0));
        assert!(t.k.w.borrow().objs.contains_key(asg.as_str().unwrap()));
    }
}

/// Who does not administer the fleets learns no name of a type: neither from the overview, which does not even
/// ask the carrier, nor from the refusal.
#[test]
fn only_administrators_learn_the_names() {
    let t = T::new();
    let viewer = t.k.person("looks-on");
    t.k.assign("flotte:viewer", &viewer, "flotte");
    for id in [&t.agent, &t.session, &t.fleet] {
        put(&t, id, "zzz:Twin");
        for who in [&viewer, &t.op, &t.drone] {
            for p in [json!({}), json!({ "fleet": t.fleet })] {
                let v = ok(t.k.call(who, "overview", p, Via::Request));
                assert!(!v["fleets"].as_array().unwrap().is_empty());
                assert!(!v.to_string().contains("zzz"), "{v}");
                assert!(!v.to_string().contains("foreignTypes"), "{v}");
            }
        }
        for p in [json!({}), json!({ "fleet": t.fleet })] {
            assert!(ok(call(&t, "overview", p)).to_string().contains("zzz:Twin"));
        }
        let start = |who: &str| {
            let p = json!({ "agent": t.agent });
            let e = t.k.call(who, "startSession", p, Via::Request);
            serde_json::from_str::<Value>(&e.unwrap_err()).unwrap()
        };
        let e = start(&t.op);
        assert_eq!(e["error_id"], json!("flotte.foreign_type"));
        assert_eq!(e["status"], json!(409));
        assert_eq!(e["params"], json!({}));
        assert!(!e.to_string().contains("zzz"), "{e}");
        assert!(
            e["hint"]
                .as_str()
                .unwrap()
                .contains("administers the fleet")
        );
        take_off(&t, id, "zzz:Twin");
    }
}

/// A fleet whose agents a type nobody sees hides is not empty.
#[test]
fn a_fleet_with_hidden_agents_does_not_retire() {
    let t = T::new();
    let f = json!({ "fleet": t.fleet });
    assert_eq!(
        eid(call(&t, "retireFleet", f.clone())),
        "flotte.fleet_not_empty"
    );
    t.k.w.borrow_mut().inactive.insert("aaa".into());
    put(&t, &t.fleet, "aaa:Crew");
    let before = t.k.dump();
    assert_eq!(eid(call(&t, "retireFleet", f)), "flotte.foreign_type");
    assert_eq!(t.k.dump(), before);
}
