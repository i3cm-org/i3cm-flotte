// SPDX-License-Identifier: Apache-2.0
//! What outside the module points to an agent or its account is asked for before anything is written.

use super::*;

const TASK: &str = "tasks:Task";

fn screen_of(t: &T) -> String {
    t.k.w.borrow().targets(&t.session, "screen")[0].clone()
}

/// Somebody's task in the room `at` that points to `to`.
fn their_task(t: &T, at: &str, to: &str) -> String {
    let mut w = t.k.w.borrow_mut();
    let id = w.add(TASK, json!({ "subject": "theirs" }), &[at]);
    w.link("tasks:Task.concerns", &id, to);
    id
}

fn remove(t: &T, who: &str, more: Value) -> Result<Value, String> {
    let mut p = json!({ "agent": t.agent });
    for (k, v) in more.as_object().unwrap() {
        p[k] = v.clone();
    }
    t.k.call(who, "removeAgent", p, Via::Request)
}

fn state(t: &T) -> Value {
    t.k.w.borrow().attr(&t.agent, "state")
}

/// A reference to any of the four objects refuses the removal while the home still stands. The caller
/// learns the reference only if they read the object that holds it.
#[test]
fn a_reference_refuses_the_removal_before_the_home_goes() {
    for at in 0..4 {
        let t = T::new();
        let root = t.k.w.borrow().root.clone();
        let ids = [
            screen_of(&t),
            t.session.clone(),
            t.agent.clone(),
            t.agent_room(),
        ];
        let theirs = their_task(&t, &root, &ids[at]);
        let all = t.k.person("reads-all");
        t.k.assign("test:tenantAdmin", &all, "root");
        t.k.assign("flotte:fleetAdmin", &all, "flotte");
        t.k.assign("flotte:paneViewer", &all, "root");
        let before = t.k.dump()["objects"].clone();
        let from = t.order_count();
        let e = remove(&t, &t.admin, json!({})).unwrap_err();
        assert_eq!(error_id(&e), "flotte.agent_referenced");
        assert_eq!(
            params(&e),
            json!({ "agent": t.agent, "blockers": [], "total": 0, "more_hidden": true })
        );
        let e = remove(&t, &all, json!({})).unwrap_err();
        let by = json!({ "object": theirs, "type": TASK, "field": "concerns", "target": ids[at] });
        assert_eq!(
            params(&e),
            json!({ "agent": t.agent, "blockers": [by], "total": 1, "more_hidden": false })
        );
        assert_eq!(t.order_count(), from, "nothing was ordered");
        assert_eq!(t.k.dump()["objects"], before);
        // all the same: the home goes, and the kernel holds the agent
        ok(remove(&t, &t.admin, json!({ "probe": false })));
        assert_eq!(state(&t), json!("removing"));
        let (lock, session) = lock_wipe(&t.k, &t.drone).unwrap();
        let report = || report_wipe(&t.k, &t.drone, &lock, &session);
        assert_eq!(eid(report()), "object.referenced");
        // asked again, the removal under way is told, and nothing is probed
        assert_eq!(
            ok(remove(&t, &t.admin, json!({})))["state"],
            json!("wiping")
        );
        t.k.w.borrow_mut().links.retain(|l| l.from != theirs);
        ok(report());
    }
}

/// Of two references the caller reads the holder of one: it is named, and that there are others.
#[test]
fn others_are_told_but_not_named() {
    let t = T::new();
    let root = t.k.w.borrow().root.clone();
    let other = {
        let mut w = t.k.w.borrow_mut();
        w.add("base:Room", json!({ "name": "other" }), &[&root])
    };
    let seen = their_task(&t, &other, &t.agent);
    let hidden = their_task(&t, &root, &t.agent);
    t.k.assign("tasks:reader", &t.admin, &other);
    let e = remove(&t, &t.admin, json!({})).unwrap_err();
    assert_eq!(params(&e)["blockers"].as_array().unwrap().len(), 1);
    assert_eq!(params(&e)["blockers"][0]["object"], json!(seen));
    assert_eq!(params(&e)["more_hidden"], json!(true));
    assert!(!e.contains(&hidden));
}

/// A fleet administrator reads neither the snapshot nor, without more, the agent's room: what points to
/// the agent or its session is named all the same.
#[test]
fn a_fleet_administrator_learns_what_points_to_the_agent() {
    for room in [false, true] {
        for at in [false, true] {
            let t = T::new();
            let root = t.k.w.borrow().root.clone();
            let to = if at { &t.agent } else { &t.session };
            let theirs = their_task(&t, &root, to);
            t.k.assign("tasks:reader", &t.admin, "root");
            if room {
                t.k.assign("test:tenantAdmin", &t.admin, "root");
            }
            let e = remove(&t, &t.admin, json!({})).unwrap_err();
            let end = format!("{TASK}.concerns");
            assert_eq!(held_by(&e), [(end, theirs, to.clone())]);
        }
    }
}

/// The question comes after every check: who may not remove the agent, and who comes at the wrong
/// moment, learns nothing of references.
#[test]
fn the_question_comes_last() {
    let t = T::new();
    let root = t.k.w.borrow().root.clone();
    their_task(&t, &root, &t.agent);
    assert_eq!(eid(remove(&t, &t.op, json!({}))), "rights.denied");
    let start = json!({ "agent": t.agent });
    ok(t.k.call(&t.op, "startSession", start, Via::Request));
    ok(t.claim(&t.current(&t.session)));
    assert_eq!(eid(remove(&t, &t.admin, json!({}))), "flotte.job_pending");
    assert_eq!(
        eid(remove(&t, &t.admin, json!({ "probe": "no" }))),
        "flotte.bad_parameters"
    );
}

/// What the kernel answers instead of a list: a passing conflict is the caller's error, a refusal the
/// deletion would meet as well is one of the module, and no answer stops nothing.
#[test]
fn answers_that_are_no_list() {
    for (answer, refusal) in [
        ("lock.held", Some("lock.held")),
        ("order.retry", Some("order.retry")),
        ("blockers.unavailable", Some("flotte.probe_unavailable")),
        ("object.frozen", Some("flotte.agent_referenced")),
        ("object.not_found", None),
        // the deletion comes when the home is gone, so this is told now
        ("rights.denied", Some("flotte.agent_referenced")),
    ] {
        let t = T::new();
        t.k.w.borrow_mut().refuse_blockers = Some(answer.into());
        let from = t.order_count();
        let Some(refusal) = refusal else {
            ok(remove(&t, &t.admin, json!({})));
            continue;
        };
        let e = remove(&t, &t.admin, json!({})).unwrap_err();
        assert_eq!(error_id(&e), refusal, "{answer}");
        assert_eq!(t.order_count(), from);
        if refusal.starts_with("flotte.") {
            assert_eq!(params(&e)["kernelError"], json!(answer));
            let list = refusal == "flotte.agent_referenced";
            assert_eq!(params(&e).get("more_hidden").is_some(), list, "{e}");
        }
        ok(remove(&t, &t.admin, json!({ "probe": false })));
    }
    // something of someone else in the agent's room
    let t = T::new();
    let room = t.agent_room();
    t.k.w
        .borrow_mut()
        .add(TASK, json!({ "subject": "lies here" }), &[&room]);
    let e = remove(&t, &t.admin, json!({})).unwrap_err();
    assert_eq!(params(&e)["kernelError"], json!("room.not_empty"));
}

/// For the account the deletion is in the same order: a missing right is told there. What the kernel does
/// not say is no reference either.
#[test]
fn answers_about_an_account_that_are_no_list() {
    for (answer, refusal) in [
        ("blockers.unavailable", Some("flotte.probe_unavailable")),
        ("object.frozen", Some("flotte.account_referenced")),
        ("rights.denied", None),
    ] {
        let t = T::new();
        let (agent, _, acc, _) = made_agent(&t);
        t.k.w.borrow_mut().refuse_blockers = Some(answer.into());
        let p = json!({ "agent": agent });
        let r = t.k.call(&t.admin, "unlinkAccount", p, Via::Request);
        let Some(refusal) = refusal else {
            ok(r);
            continue;
        };
        let e = r.unwrap_err();
        assert_eq!(error_id(&e), refusal);
        assert_eq!(params(&e)["account"], json!(acc));
        assert_eq!(params(&e)["kernelError"], json!(answer));
    }
}

/// The account is asked for only when it is to be deleted, and `probe: false` does not skip it: that
/// refusal would come from the kernel all the same.
#[test]
fn an_account_is_asked_for_when_it_goes() {
    for op in ["removeAgent", "linkAccount", "unlinkAccount"] {
        let t = T::new();
        let (agent, session, acc, token) = made_agent(&t);
        let root = t.k.w.borrow().root.clone();
        their_task(&t, &root, &acc);
        let other = t.k.agent_account("another");
        let k = if op == "linkAccount" {
            "oldAccount"
        } else {
            "account"
        };
        let call = |how: &str| {
            let mut p = json!({ "agent": agent, k: how, "probe": false });
            if op == "linkAccount" {
                p["account"] = json!(other);
            }
            t.k.call(&t.admin, op, p, Via::Request)
        };
        let from = t.order_count();
        let e = call("delete").unwrap_err();
        assert_eq!(error_id(&e), "flotte.account_referenced", "{op}");
        assert_eq!(params(&e)["account"], json!(acc));
        assert!(e.contains(&format!("{k}: \\\"keep")), "{e}");
        assert_eq!(t.order_count(), from);
        t.k.w.borrow_mut().delete_locks.insert(acc.clone());
        assert_eq!(eid(call("delete")), "lock.held");
        t.k.w.borrow_mut().delete_locks.clear();
        assert_eq!(t.k.token_account(&token), Some(acc.clone()));
        ok(call("keep"));
        assert!(t.k.w.borrow().targets(&session, "account").is_empty());
    }
}
