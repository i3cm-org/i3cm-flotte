// SPDX-License-Identifier: Apache-2.0
//! The module beside tasks 0.7 and tasks 0.8. The latter keeps types of its own at a task
//! (`tasks:Open`, `tasks:Escalation`), on which the module's carrier holds no right, and kernel
//! 0.13.0-alpha.4 asks `delete` on every type of an object it deletes.

use super::*;
use crate::sim::{Between, DEADLINE, ESCALATION, OPEN};

const TASK: &str = "tasks:Task";
const VERSIONS: [bool; 2] = [false, true];

/// A tenant with tasks 0.8 (`marks`) or 0.7.
fn tenant(marks: bool) -> T {
    let t = T::new();
    t.k.w.borrow_mut().marks = marks;
    t
}

/// Somebody else's task at an object, put there past the module, marked as the version does.
fn put_task(t: &T, id: &str, status: &str, role: Option<&str>) {
    let mut w = t.k.w.borrow_mut();
    let o = w.objs.get_mut(id).unwrap();
    o.types.push(TASK.into());
    let mut m = json!({ "subject": "theirs", "status": status });
    if let Some(r) = role {
        m["role"] = json!(r);
    }
    o.parts.insert(TASK.into(), m.as_object().unwrap().clone());
    if w.marks {
        w.upgrade_tasks();
    }
}

/// The drone reports the one removal that waits.
fn wiped(t: &T) -> Result<Value, String> {
    let (lock, session) = lock_wipe(&t.k, &t.drone).unwrap();
    report_wipe(&t.k, &t.drone, &lock, &session)
}

/// Snapshot, session, agent and room.
fn parts_of_agent(t: &T) -> Vec<String> {
    let screen = t.k.w.borrow().targets(&t.session, "screen")[0].clone();
    vec![screen, t.session.clone(), t.agent.clone(), t.agent_room()]
}

fn all_gone(t: &T, ids: &[String]) -> bool {
    let w = t.k.w.borrow();
    ids.iter()
        .all(|id| !w.objs.contains_key(id) && !w.links.iter().any(|l| l.from == *id || l.to == *id))
}

/// The task an active agent had hangs there until the next run of `syncTasks`, and a drone is
/// quicker than that. The same when the removal took so long that it has a task of its own.
#[test]
fn an_agent_goes_with_the_modules_task() {
    for marks in VERSIONS {
        for (late, escalated) in [(false, false), (true, false), (false, true), (true, true)] {
            let t = tenant(marks);
            t.set(&t.agent, json!({ "wakerStale": true }));
            t.sync();
            assert!(t.task(&t.agent).is_some());
            t.remove();
            if late {
                t.aged(60);
                t.sync();
                assert!(t.subject(&t.agent).contains("removal waiting"));
            }
            if marks && escalated {
                t.k.w.borrow_mut().escalate(&t.agent);
            }
            {
                let w = t.k.w.borrow();
                assert_eq!(w.is(&t.agent, OPEN), marks);
                assert_eq!(w.is(&t.agent, ESCALATION), marks && escalated);
            }
            let ids = parts_of_agent(&t);
            ok(wiped(&t));
            assert!(all_gone(&t, &ids), "marks {marks}, late {late}");
        }
    }
}

/// A task somebody else put there, open or closed, with its people, at any of the objects.
#[test]
fn an_agent_goes_with_anybodys_task() {
    for marks in VERSIONS {
        for status in ["open", "in_progress", "waiting", "done", "cancelled"] {
            let t = tenant(marks);
            t.remove();
            let ids = parts_of_agent(&t);
            let person = t.k.person("somebody");
            for id in &ids {
                put_task(&t, id, status, None);
                let mut w = t.k.w.borrow_mut();
                for r in ["assignees", "editor", "concerns", "escalateTo"] {
                    w.link(&format!("{TASK}.{r}"), id, &person);
                }
                let closed = ["done", "cancelled"].contains(&status);
                assert_eq!(w.is(id, OPEN), marks && !closed);
            }
            // an occurrence of the agent's task elsewhere: kernels that protect the target of a
            // reference refuse this, see `references.rs`
            let root = t.k.w.borrow().root.clone();
            let other = {
                let mut w = t.k.w.borrow_mut();
                let other = w.add(TASK, json!({ "subject": "elsewhere" }), &[&root]);
                w.link(&format!("{TASK}.series"), &other, &t.agent);
                other
            };
            t.k.w.borrow_mut().protect = false;
            ok(wiped(&t));
            assert!(all_gone(&t, &ids), "marks {marks}, {status}");
            let w = t.k.w.borrow();
            assert!(w.objs.contains_key(&person) && w.objs.contains_key(&other));
        }
    }
}

/// Without a task nothing of one is taken off.
#[test]
fn an_agent_without_a_task_is_only_deleted() {
    for marks in VERSIONS {
        let t = tenant(marks);
        t.remove();
        let ids = parts_of_agent(&t);
        let from = t.order_count();
        ok(wiped(&t));
        let ops: Vec<Value> = ids
            .iter()
            .map(|id| json!({ "op": "delete", "id": id }))
            .collect();
        assert_eq!(
            t.orders_since(from),
            [json!([{ "op": "hold", "id": t.agent }]), json!(ops)]
        );
    }
}

/// `syncTasks` takes the task off, or attaches one, between the look and the deletion.
#[test]
fn a_task_that_comes_or_goes_meanwhile_stops_no_report() {
    for marks in VERSIONS {
        for comes in [false, true] {
            let t = tenant(marks);
            t.set(&t.agent, json!({ "wakerStale": !comes }));
            t.sync();
            assert_eq!(t.task(&t.agent).is_some(), !comes);
            t.remove();
            if comes {
                t.aged(60);
            }
            let agent = t.agent.clone();
            t.k.w.borrow_mut().between = Some(Between(std::sync::Arc::new(move |k: &Kernel| {
                ok(k.run_schedule("syncTasks"));
                assert_eq!(k.w.borrow().is(&agent, TASK), comes);
            })));
            let ids = parts_of_agent(&t);
            ok(wiped(&t));
            assert!(all_gone(&t, &ids), "marks {marks}, comes {comes}");
        }
    }
}

/// A person puts a deadline at the module's task.
fn put_deadline(t: &T, id: &str) {
    let worker = t.k.person("worker");
    t.k.assign("tasks:worker", &worker, "root");
    // whoever puts it there reads the object
    t.k.assign("flotte:viewer", &worker, "flotte");
    let op = json!([{ "op": "attach", "id": id, "type": DEADLINE,
        "values": { "direction": "against_us" } }]);
    ok(t.k.order(&worker, &op));
    assert!(t.k.w.borrow().is(id, DEADLINE));
}

/// The deadline goes with the task when the reason of the task is gone, at an agent and a fleet.
/// As long as the reason holds, both stay.
#[test]
fn a_deadline_goes_with_the_modules_task() {
    for marks in VERSIONS {
        let t = tenant(marks);
        t.set(&t.agent, json!({ "wakerStale": true }));
        let since = crate::time::iso(t.k.now());
        t.set(&t.fleet, json!({ "droneSilentSince": since }));
        assert_eq!(t.sync()["attached"], json!(2));
        for id in [&t.agent, &t.fleet] {
            put_deadline(&t, id);
        }
        t.set(&t.agent, json!({ "sponsorChanged": true }));
        assert_eq!(t.sync()["updated"], json!(1));
        assert!(t.k.w.borrow().is(&t.agent, DEADLINE));
        t.set(
            &t.agent,
            json!({ "wakerStale": false, "sponsorChanged": false }),
        );
        t.set(&t.fleet, json!({ "droneSilentSince": null }));
        let r = t.sync();
        assert_eq!(
            (&r["detached"], &r["failed"]),
            (&json!(2), &json!(0)),
            "{r}"
        );
        let w = t.k.w.borrow();
        for id in [&t.agent, &t.fleet] {
            assert!([TASK, DEADLINE, OPEN].iter().all(|x| !w.is(id, x)));
        }
    }
}

/// Somebody attached types of other modules with ends of the same names: the bare name of an end is
/// ambiguous then. The task still comes and goes, and the other types keep their links.
#[test]
fn ends_of_the_same_name_do_not_stop_the_task() {
    for marks in VERSIONS {
        let t = tenant(marks);
        let person = t.k.person("somebody");
        let theirs = [
            ("dms:Document", "dms:Document.concerns", true),
            ("tpl:Template", "tpl:Template.current", true),
            ("tpl:Edition", "tpl:Template.current", false),
        ];
        let since = crate::time::iso(t.k.now());
        t.set(&t.agent, json!({ "wakerStale": true }));
        t.set(&t.fleet, json!({ "droneSilentSince": since }));
        assert_eq!(t.sync()["attached"], json!(2));
        for id in [&t.agent, &t.fleet] {
            let mut w = t.k.w.borrow_mut();
            for (ty, reference, from) in theirs {
                w.objs.get_mut(id).unwrap().types.push(ty.into());
                let (a, b) = if from { (id, &person) } else { (&person, id) };
                w.link(reference, a, b);
            }
            w.link("tasks:Task.concerns", id, &person);
        }
        let carrier = t.k.w.borrow().carrier.clone();
        let bare = |id: &str, end: &str| {
            let ops = json!([{ "op": "unlink", "id": id, "end": end }]);
            eid(t.k.w.borrow().clone().apply(&carrier, &ops))
        };
        for end in ["concerns", "current", "currentOf"] {
            assert_eq!(bare(&t.agent, end), "path.ambiguous");
        }
        t.set(&t.agent, json!({ "wakerStale": false }));
        t.set(&t.fleet, json!({ "droneSilentSince": null }));
        // while they hang there the schedules pass both over
        let r = t.sync();
        assert_eq!(
            (&r["detached"], &r["passedOver"], &r["failed"]),
            (&json!(0), &json!(2), &json!(0)),
            "{r}"
        );
        // the orders name the reference all the same
        let ops = |id: &str| {
            let o = t.k.w.borrow().view(&carrier, id).unwrap();
            crate::tasks::plan(&o, None, None, &[]).ops
        };
        for id in [&t.agent, &t.fleet] {
            let ops = json!(ops(id));
            ok(t.k.w.borrow_mut().apply(&carrier, &ops));
        }
        let left = |id: &str| {
            let w = t.k.w.borrow();
            let at = w.links.iter().filter(|l| l.from == id || l.to == id);
            at.filter(|l| theirs.iter().any(|x| x.1 == l.reference))
                .count()
        };
        assert_eq!((left(&t.agent), left(&t.fleet)), (3, 3));
        assert!(t.task(&t.agent).is_none() && t.task(&t.fleet).is_none());
    }
}

/// `reportWipe` deletes an agent with a deadline at its task, also after an upgrade.
#[test]
fn an_agent_goes_with_a_deadline() {
    for marks in VERSIONS {
        for upgrade in [false, true] {
            let t = tenant(marks);
            t.set(&t.agent, json!({ "wakerStale": true }));
            t.sync();
            put_deadline(&t, &t.agent);
            let ids = parts_of_agent(&t);
            if upgrade {
                old_wipe(&t, &t.agent, &t.session, "wipe", "done", false);
                let r = ok(t.k.upgrade_from("0.6.0"));
                assert_eq!(r["wipesMoved"], json!(1), "{r}");
            } else {
                t.remove();
            }
            ok(wiped(&t));
            assert!(all_gone(&t, &ids), "marks {marks}, upgrade {upgrade}");
        }
    }
}

/// The kernel looks at the end of the order: the task may go before its deadline, not without it.
#[test]
fn a_task_does_not_leave_its_deadline_behind() {
    let t = T::new();
    t.set(&t.agent, json!({ "wakerStale": true }));
    t.sync();
    put_deadline(&t, &t.agent);
    let carrier = t.k.w.borrow().carrier.clone();
    let off = |x: &str| json!({ "op": "detach", "id": t.agent, "type": x });
    // without links, so that only the types count
    for e in crate::tasks::ENDS {
        let ops = json!([{ "op": "unlink", "id": t.agent, "end": e }]);
        ok(t.k.w.borrow_mut().apply(&carrier, &ops));
    }
    let run = |ops: Value| t.k.w.borrow().clone().apply(&carrier, &ops);
    assert_eq!(eid(run(json!([off(TASK)]))), "integrity.violated");
    ok(run(json!([off(DEADLINE), off(TASK)])));
    ok(run(json!([off(TASK), off(DEADLINE)])));
}

/// Only the module a role belongs to takes its task off in 0.8. The removal fails as a whole then,
/// and can be tried again.
#[test]
fn a_task_of_another_modules_role_stops_the_report() {
    for marks in VERSIONS {
        let t = tenant(marks);
        t.remove();
        put_task(&t, &t.agent, "open", Some("other:role"));
        let ids = parts_of_agent(&t);
        let r = wiped(&t);
        if !marks {
            ok(r);
            assert!(all_gone(&t, &ids));
            continue;
        }
        assert_eq!(eid(r), "tasks.part_reserved");
        let w = t.k.w.borrow();
        assert!(ids.iter().all(|id| w.objs.contains_key(id)));
        assert!(w.is(&t.agent, TASK) && w.is(&t.agent, OPEN));
        assert!(
            w.is(&t.session, "flotte:WipeJob"),
            "the removal still waits"
        );
    }
}

/// An account of the module is deleted by `removeAgent` and `linkAccount`, with a task at it.
#[test]
fn an_account_goes_with_its_task() {
    for marks in VERSIONS {
        for link in [false, true] {
            let t = tenant(marks);
            let (agent, _, acc, _) = made_agent(&t);
            put_task(&t, &acc, "open", None);
            if link {
                let other = t.k.agent_account("other-account");
                let p = json!({ "agent": agent, "account": other });
                ok(t.k.call(&t.admin, "linkAccount", p, Via::Request));
            } else {
                let p = json!({ "agent": agent });
                ok(t.k.call(&t.admin, "removeAgent", p, Via::Request));
            }
            assert!(!t.k.w.borrow().objs.contains_key(&acc), "marks {marks}");
        }
    }
}

/// The upgrade deletes no agent, also not one whose home is gone already: one that may not go, here
/// because its task is another module's, does not end the upgrade, and the drone gets the reason.
#[test]
fn the_upgrade_leaves_an_agent_with_another_modules_task_to_the_drone() {
    for marks in VERSIONS {
        for at in 0..4 {
            let t = tenant(marks);
            old_wipe(&t, &t.agent, &t.session, "wipe", "done", false);
            let ids = parts_of_agent(&t);
            put_task(&t, &ids[at], "open", Some("other:role"));
            let r = ok(t.k.upgrade_from("0.6.0"));
            assert_eq!(r["wipesMoved"], json!(1), "{r}");
            let r = wiped(&t);
            if marks {
                assert_eq!(eid(r), "tasks.part_reserved");
                assert!(t.k.w.borrow().objs.contains_key(&t.agent));
            } else {
                ok(r);
                assert!(all_gone(&t, &ids));
            }
        }
    }
}

/// The schedules attach, rewrite and take off the module's task as before; its marks come and go
/// with it in the same version of the object. Also a task from before the tasks module was upgraded.
#[test]
fn the_schedules_keep_the_task_in_step_beside_its_marks() {
    for upgraded in [false, true] {
        let t = tenant(!upgraded);
        for id in [&t.agent, &t.fleet] {
            let was = |on: bool| {
                if *id == t.agent {
                    t.set(id, json!({ "wakerStale": on }));
                } else {
                    let since = on.then(|| crate::time::iso(t.k.now()));
                    t.set(id, json!({ "droneSilentSince": since }));
                }
            };
            was(true);
            let v = t.version(id);
            assert_eq!(t.sync()["attached"], json!(1));
            assert_eq!(t.version(id), v + 1);
            if upgraded {
                t.k.w.borrow_mut().upgrade_tasks();
            }
            assert!(t.k.w.borrow().is(id, OPEN));
            t.k.w.borrow_mut().escalate(id);
            let v = t.version(id);
            let r = t.sync();
            assert_eq!(t.version(id), v, "nothing to write: {r}");
            // somebody works on it, and cannot close it
            let fo = t.k.person("fleet-operator");
            t.k.assign("flotte:fleetOperator", &fo, &t.fleet_room);
            ok(t.k.patch(&fo, id, TASK, json!({ "status": "waiting" })));
            assert_eq!(
                eid(t.k.patch(&fo, id, TASK, json!({ "status": "done" }))),
                "tasks.status_reserved"
            );
            assert!(t.k.w.borrow().is(id, OPEN));
            if *id == t.agent {
                t.set(id, json!({ "sponsorChanged": true }));
                assert_eq!(t.sync()["updated"], json!(1));
                assert!(t.subject(id).ends_with("sponsor changed"));
                t.set(id, json!({ "sponsorChanged": false }));
            }
            was(false);
            let v = t.version(id);
            assert_eq!(t.sync()["detached"], json!(1));
            assert_eq!(t.version(id), v + 1);
            let w = t.k.w.borrow();
            assert!([TASK, OPEN, ESCALATION].iter().all(|x| !w.is(id, x)));
        }
    }
}
