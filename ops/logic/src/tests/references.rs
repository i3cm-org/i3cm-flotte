// SPDX-License-Identifier: Apache-2.0
//! The module on kernels that protect the target of a reference (`World::protect`), and on those
//! where a reference ends with its target. An order that deletes what an object outside it still
//! points to is refused at its end there, after the module's code: `object.referenced`.

use super::*;

const TASK: &str = "tasks:Task";
const KERNELS: [bool; 2] = [false, true];

fn tenant(protect: bool) -> T {
    let t = T::new();
    t.k.w.borrow_mut().protect = protect;
    t
}

/// Somebody's task in the root room that points to `to` with `end`.
fn their_task(t: &T, end: &str, to: &str) -> String {
    let mut w = t.k.w.borrow_mut();
    let root = w.root.clone();
    let id = w.add(
        TASK,
        json!({ "subject": "theirs", "status": "open" }),
        &[&root],
    );
    w.link(&format!("{TASK}.{end}"), &id, to);
    id
}

fn there(t: &T, id: &str) -> bool {
    t.k.w.borrow().objs.contains_key(id)
}

/// Snapshot, session, agent and room.
fn parts_of_agent(t: &T) -> [String; 4] {
    let screen = t.k.w.borrow().targets(&t.session, "screen")[0].clone();
    [screen, t.session.clone(), t.agent.clone(), t.agent_room()]
}

/// The home of an agent is gone, and a task elsewhere still points to it, its session, its snapshot
/// or its room. Nothing of the agent goes, the attempts end in the failure list, and once the
/// reference is ended "Try again" finishes the removal.
#[test]
fn a_reference_from_outside_holds_a_removal_until_it_is_ended() {
    for protect in KERNELS {
        for (end, part) in [
            ("concerns", 0),
            ("concerns", 1),
            ("concerns", 2),
            ("concerns", 3),
            ("series", 2),
            ("current", 2),
        ] {
            let t = tenant(protect);
            t.remove();
            let ids = parts_of_agent(&t);
            let theirs = their_task(&t, end, &ids[part]);
            let (lock, session) = lock_wipe(&t.k, &t.drone).unwrap();
            let r = report_wipe(&t.k, &t.drone, &lock, &session);
            if !protect {
                ok(r);
                assert!(ids.iter().all(|id| !there(&t, id)) && there(&t, &theirs));
                continue;
            }
            let e = r.unwrap_err();
            assert_eq!(error_id(&e), "object.referenced");
            assert_eq!(
                params(&e),
                json!({ "blockers": [], "total": 0, "more_hidden": true }),
                "the drone does not read that task"
            );
            assert!(ids.iter().all(|id| there(&t, id)), "{end} {part}");
            assert!(t.k.w.borrow().is(&session, WIPE), "the removal still waits");
            // as after the fifth attempt
            let failed = json!({ "type": WIPE, "message": "refused", "final": true });
            ok(t.k.fail(&t.drone, &session, &failed));
            ok(t.k.release_lock(&t.drone, &lock));
            assert!(lock_wipe(&t.k, &t.drone).is_none());
            let admin = t.failure_admin();
            assert_eq!(t.k.failures(&admin).len(), 1);
            // whoever may write that task ends the reference, and the removal is tried again
            t.k.w.borrow_mut().links.retain(|l| l.from != theirs);
            ok(t.k.resolve_failure(&admin, &session, WIPE, false));
            let (lock, session) = lock_wipe(&t.k, &t.drone).unwrap();
            ok(report_wipe(&t.k, &t.drone, &lock, &session));
            assert!(ids.iter().all(|id| !there(&t, id)));
        }
    }
}

/// The subtasks of a task at the agent are its parts and go with it. Whatever points to one of them
/// from outside holds the removal like a reference to the agent. So it is too when the module's own
/// task hangs at the agent and is taken off in the same order.
#[test]
fn subtasks_go_with_the_agent() {
    for protect in KERNELS {
        for (pointed_at, own_task) in [(false, false), (false, true), (true, false), (true, true)] {
            let t = tenant(protect);
            if own_task {
                t.set(&t.agent, json!({ "wakerStale": true }));
                assert_eq!(t.sync()["attached"], json!(1));
            }
            t.remove();
            assert_eq!(t.task(&t.agent).is_some(), own_task);
            let room = t.agent_room();
            let (sub, below) = {
                let mut w = t.k.w.borrow_mut();
                let mut add = |to: &str| {
                    let id = w.add(TASK, json!({ "subject": "part" }), &[&room]);
                    w.link("tasks:Task.parent", &id, to);
                    id
                };
                let sub = add(&t.agent);
                let below = add(&sub);
                (sub, below)
            };
            let theirs = pointed_at.then(|| their_task(&t, "concerns", &below));
            let (lock, session) = lock_wipe(&t.k, &t.drone).unwrap();
            let report = || report_wipe(&t.k, &t.drone, &lock, &session);
            if let Some(theirs) = theirs.filter(|_| protect) {
                assert_eq!(eid(report()), "object.referenced");
                assert!(there(&t, &sub) && there(&t, &t.agent));
                t.k.w.borrow_mut().links.retain(|l| l.from != theirs);
            }
            ok(report());
            for id in [&sub, &below, &t.agent, &room] {
                assert!(!there(&t, id));
            }
        }
    }
}

/// The refusal names the object pointed to only to whoever could read it before: the drone reads the
/// agent, not its room.
#[test]
fn a_refusal_names_only_what_the_caller_could_read() {
    for (part, seen) in [(2, true), (3, false)] {
        let t = tenant(true);
        t.k.assign("tasks:reader", &t.drone, "root");
        t.remove();
        let ids = parts_of_agent(&t);
        let theirs = their_task(&t, "concerns", &ids[part]);
        let (lock, session) = lock_wipe(&t.k, &t.drone).unwrap();
        let e = report_wipe(&t.k, &t.drone, &lock, &session).unwrap_err();
        let target = seen.then_some(&ids[part]);
        assert_eq!(
            params(&e)["blockers"],
            json!([{ "object": theirs, "type": TASK, "field": "concerns", "target": target }])
        );
    }
}

/// `removeAgent`, `linkAccount` and `unlinkAccount` with an account a task elsewhere names: deleting it is
/// refused before anything is written and names what the caller reads; keeping it, switched off, works,
/// and the task still names it.
#[test]
fn an_account_something_points_to_can_be_kept() {
    for op in ["removeAgent", "linkAccount", "unlinkAccount"] {
        for end in ["assignees", "escalateTo", "editor", "concerns"] {
            let t = tenant(true);
            let (agent, _, acc, token) = made_agent(&t);
            let theirs = their_task(&t, end, &acc);
            let other = t.k.agent_account("other-account");
            let call = |what: Option<&str>| {
                let (mut p, k) = if op == "linkAccount" {
                    (json!({ "agent": agent, "account": other }), "oldAccount")
                } else {
                    (json!({ "agent": agent }), "account")
                };
                if let Some(x) = what {
                    p[k] = json!(x);
                }
                t.k.call(&t.admin, op, p, Via::Request)
            };
            let e = call(None).unwrap_err();
            assert_eq!(error_id(&e), "flotte.account_referenced", "{op}");
            assert!(held_by(&e).is_empty());
            assert_eq!(params(&e)["more_hidden"], json!(true));
            t.k.assign("tasks:reader", &t.admin, "root");
            let e = call(Some("delete")).unwrap_err();
            assert_eq!(
                held_by(&e),
                [(format!("{TASK}.{end}"), theirs.clone(), acc.clone())]
            );
            assert_eq!(params(&e)["more_hidden"], json!(false));
            assert_eq!(t.k.token_account(&token), Some(acc.clone()));
            assert_eq!(t.k.w.borrow().targets(&agent, "account"), vec![acc.clone()]);
            let r = ok(call(Some("keep")));
            assert_eq!(r["accountKept"], json!(acc));
            assert_eq!(t.k.token_account(&token), None);
            let w = t.k.w.borrow();
            assert!(w.deactivated(&acc));
            assert_eq!(w.targets(&theirs, end), vec![acc.clone()]);
        }
    }
}

/// The upgrade deletes no agent, so a reference to one whose home is gone does not end it; the drone
/// reports the removal and gets the refusal.
#[test]
fn a_reference_does_not_end_the_upgrade() {
    for protect in KERNELS {
        let t = tenant(protect);
        old_wipe(&t, &t.agent, &t.session, "wipe", "done", false);
        let theirs = their_task(&t, "concerns", &t.agent);
        let r = ok(t.k.upgrade_from("0.6.0"));
        assert_eq!(r["wipesMoved"], json!(1), "{r}");
        let (lock, session) = lock_wipe(&t.k, &t.drone).unwrap();
        let report = || report_wipe(&t.k, &t.drone, &lock, &session);
        if protect {
            assert_eq!(eid(report()), "object.referenced");
            t.k.w.borrow_mut().links.retain(|l| l.from != theirs);
        }
        ok(report());
        assert!(!there(&t, &t.agent));
    }
}

/// A job object of 0.4 has to go in the upgrade; a reference to one ends it there, with nothing
/// changed, and it goes through once the reference is ended.
#[test]
fn a_reference_to_an_old_job_ends_the_upgrade() {
    for protect in KERNELS {
        let t = tenant(protect);
        let job = {
            let mut w = t.k.w.borrow_mut();
            let room = w.objs[&t.session].rooms[0].clone();
            w.add(
                "flotte:Job",
                json!({ "kind": "keys", "state": "done" }),
                &[&room],
            )
        };
        let theirs = their_task(&t, "concerns", &job);
        if protect {
            assert_eq!(eid(t.k.upgrade()), "object.referenced");
            assert!(there(&t, &job));
            t.k.w.borrow_mut().links.retain(|l| l.from != theirs);
        }
        assert_eq!(ok(t.k.upgrade())["deletedJobs"], json!(1));
        assert!(!there(&t, &job));
    }
}

/// Where `delete` on one type an object carries deletes all of it, a profile made for a part of our
/// objects would reach the whole: `tasks:worker` with the task at an agent or a fleet, `failureAdmin`
/// with the failure at a session. `guard` refuses both, and every other type of the module.
#[test]
fn a_right_on_one_type_deletes_no_object_of_the_module() {
    for narrow in [true, false] {
        let t = T::new();
        t.k.w.borrow_mut().one_type_deletes = !narrow;
        t.set(&t.agent, json!({ "wakerStale": true }));
        let since = crate::time::iso(t.k.now());
        t.set(&t.fleet, json!({ "droneSilentSince": since }));
        t.sync();
        let worker = t.k.person("worker");
        t.k.assign("tasks:worker", &worker, "root");
        t.k.assign("flotte:viewer", &worker, "flotte");
        let delete = |who: &str, id: &str| t.k.order(who, &json!([{ "op": "delete", "id": id }]));
        let refused = if narrow {
            "rights.denied"
        } else {
            "flotte.managed"
        };
        for id in [&t.agent, &t.fleet] {
            assert!(t.k.w.borrow().is(id, TASK));
            assert_eq!(eid(delete(&worker, id)), refused);
        }
        t.remove();
        t.wipe_fails(true);
        assert!(t.k.w.borrow().is(&t.session, FAILURE));
        let admin = t.failure_admin();
        t.k.assign("flotte:viewer", &admin, "flotte");
        assert_eq!(eid(delete(&admin, &t.session)), refused);
        for id in [&t.agent, &t.fleet, &t.session] {
            assert!(there(&t, id));
        }
        // somebody with every right on the types is refused as well
        let all = t.k.person("all-rights");
        t.k.assign("test:tenantAdmin", &all, "root");
        let screen = t.k.w.borrow().targets(&t.session, "screen")[0].clone();
        for id in [&t.agent, &t.fleet, &t.session, &screen] {
            assert_eq!(eid(delete(&all, id)), "flotte.managed");
        }
    }
}
