// SPDX-License-Identifier: Apache-2.0
//! The bindings of the module to accounts, ended without anything else: `unlinkAccount` and `unbindDrone`.

use super::*;

fn call(t: &T, op: &str, p: Value) -> Result<Value, String> {
    t.k.call(&t.admin, op, p, Via::Request)
}

fn unlink(t: &T, agent: &str) -> Result<Value, String> {
    call(t, "unlinkAccount", json!({ "agent": agent }))
}

fn unbind(t: &T) -> Result<Value, String> {
    call(t, "unbindDrone", json!({ "fleet": t.fleet }))
}

fn attr(t: &T, id: &str, k: &str) -> Value {
    t.k.w.borrow().attr(id, k)
}

/// The attributes of an agent that tell of its account.
const OF_ACCOUNT: [&str; 13] = [
    "accountAssignment",
    "accountOrigin",
    "accountActive",
    "sponsorChanged",
    "linkedBy",
    "a2aAgent",
    "a2aMember",
    "wakerDrone",
    "wakerStale",
    "enrollError",
    "sealedCode",
    "sealedAt",
    "codeAt",
];

fn bare(t: &T, agent: &str, session: &str) {
    for k in OF_ACCOUNT {
        assert_eq!(attr(t, agent, k), Value::Null, "{k}");
    }
    assert_eq!(attr(t, agent, "enroll"), json!("none"));
    assert_eq!(attr(t, agent, "state"), json!("active"));
    assert_eq!(attr(t, session, "accountId"), Value::Null);
    let w = t.k.w.borrow();
    assert!(w.targets(agent, "account").is_empty());
    assert!(w.targets(session, "account").is_empty());
}

#[test]
fn an_account_someone_else_made_is_only_unlinked() {
    let t = T::new();
    // the kernel deletes it only once nothing points to it
    assert_eq!(
        error_id(&t.k.delete_as_admin(&t.account).unwrap_err()),
        "object.referenced"
    );
    t.set(
        &t.agent,
        json!({ "wakerDrone": t.op, "wakerStale": true, "a2aAgent": "a", "a2aMember": "m" }),
    );
    let r = ok(unlink(&t, &t.agent));
    assert_eq!(r["account"], json!(t.account));
    assert_eq!(r["accountKept"], Value::Null);
    bare(&t, &t.agent, &t.session);
    let w = t.k.w.borrow();
    assert!(!w.deactivated(&t.account) && w.assignments(&t.account).is_empty());
    drop(w);
    assert_eq!(ok(unlink(&t, &t.agent))["unchanged"], json!(true));
    ok(t.k.delete_as_admin(&t.account).map(|()| Value::Null));
}

/// The module's own account goes with the binding or is switched off, and the agent gets a new one.
#[test]
fn an_account_of_the_module_goes_or_is_kept() {
    for keep in [false, true] {
        let t = T::new();
        let (agent, session, acc, token) = made_agent(&t);
        let how = if keep { "keep" } else { "delete" };
        let r = ok(call(
            &t,
            "unlinkAccount",
            json!({ "agent": agent, "account": how }),
        ));
        assert_eq!(
            r["accountKept"],
            if keep { json!(acc) } else { Value::Null }
        );
        bare(&t, &agent, &session);
        assert_eq!(t.k.token_account(&token), None);
        assert_eq!(t.k.w.borrow().objs.contains_key(&acc), keep);
        t.tick();
        bare(&t, &agent, &session);
        let new = ok(call(&t, "createAccount", json!({ "agent": agent })));
        assert_ne!(new["account"], json!(acc));
    }
}

#[test]
fn an_account_in_use_is_not_unlinked() {
    let t = T::new();
    let who = |t: &T, who: &str| {
        let p = json!({ "agent": t.agent });
        eid(t.k.call(who, "unlinkAccount", p, Via::Request))
    };
    assert_eq!(who(&t, &t.op), "rights.denied");
    let start = json!({ "agent": t.agent });
    ok(t.k.call(&t.op, "startSession", start, Via::Request));
    let before = t.k.dump()["objects"].clone();
    assert_eq!(eid(unlink(&t, &t.agent)), "flotte.session_running");
    // a start that waits, whatever the session says
    t.session_in("exited", 0);
    assert_eq!(eid(unlink(&t, &t.agent)), "flotte.session_running");
    t.session_in("starting", 0);
    assert_eq!(t.k.dump()["objects"], before);
    ok(t.claim(&t.current(&t.session)));
    let j = t.current(&t.session);
    ok(t.report(
        &j,
        json!({ "outcome": "done", "state": "running", "paneRef": REF1 }),
    ));
    assert_eq!(eid(unlink(&t, &t.agent)), "flotte.session_running");
    t.stop(&t.op);
    t.remove();
    assert_eq!(eid(unlink(&t, &t.agent)), "flotte.agent_removed");
}

/// Writes a job `enroll` at the session, as `deliverCode` does.
fn enrolling(t: &T, state: &str) {
    let now = crate::time::iso(t.k.now());
    let job = json!({ "jobKind": "enroll", "jobState": state, "jobSeq": 7, "jobRequestedAt": now, "jobClaimedAt": now, "jobPayload": t.account });
    let mut w = t.k.w.borrow_mut();
    let o = w.objs.get_mut(&t.session).unwrap();
    if !o.carries(JOB) {
        o.types.push(JOB.into());
    }
    o.parts
        .insert(JOB.into(), job.as_object().cloned().unwrap());
    drop(w);
    t.set(
        &t.agent,
        json!({ "enroll": "delivered", "sealedCode": "sealed", "sealedAt": now }),
    );
}

const JOB: &str = "flotte:Job";

#[test]
fn a_code_that_waits_is_closed_and_one_being_redeemed_waited_for() {
    let t = T::new();
    enrolling(&t, "claimed");
    assert_eq!(eid(unlink(&t, &t.agent)), "flotte.enroll_pending");
    enrolling(&t, "open");
    ok(unlink(&t, &t.agent));
    bare(&t, &t.agent, &t.session);
    assert_eq!(t.job_attr(&t.session, "state"), json!("failed"));
    assert_eq!(t.job_attr(&t.session, "error"), json!("rejected"));
}

/// The versions both objects were read in: another call in between is told.
#[test]
fn an_unlinking_that_was_overtaken_changes_nothing() {
    for session in [false, true] {
        let t = T::new();
        let id = if session { &t.session } else { &t.agent };
        t.k.w.borrow_mut().race = Some(id.clone());
        assert_eq!(eid(unlink(&t, &t.agent)), "version.changed");
        assert_eq!(attr(&t, &t.session, "accountId"), json!(t.account));
    }
}

/// An account that started the session of its own agent holds the pane by that. Once it is not the
/// agent's any more it neither sees nor types there; what it holds at another agent, and what somebody
/// gave by hand, stays.
#[test]
fn an_account_that_goes_leaves_no_right_to_the_pane() {
    for op in ["unlinkAccount", "linkAccount"] {
        for named in [true, false] {
            let t = T::new();
            let (second, _, _, _) = made_agent(&t);
            let room = t.k.w.borrow().objs[&t.fleet].rooms[0].clone();
            t.k.assign("flotte:operator", &t.account, &room);
            t.start(&t.account, REF1);
            let start = json!({ "agent": second });
            ok(t.k.call(&t.account, "startSession", start, Via::Request));
            let reader = t.k.person("reader");
            t.k.assign("flotte:paneViewer", &reader, &t.agent_room());
            let at = |room: &str| {
                let w = t.k.w.borrow();
                let of = |a: &str| w.assignments(a).iter().filter(|x| x.2 == room).count();
                (of(&t.account), of(&reader))
            };
            // the agent profile and the pane
            assert_eq!(at(&t.agent_room()), (2, 1));
            if !named {
                t.set(&t.session, json!({ "holders": [] }));
            }
            let held = t.k.w.borrow().assignments(&t.account).len();
            let mut p = json!({ "agent": t.agent });
            if op == "linkAccount" {
                p["account"] = json!(t.k.agent_account("another"));
            } else {
                t.session_in("exited", 0);
            }
            ok(call(&t, op, p));
            assert_eq!(at(&t.agent_room()), (0, 1), "{op} {named}");
            assert_eq!(t.k.w.borrow().assignments(&t.account).len(), held - 2);
            let holders = attr(&t, &t.session, "holders");
            assert!(!holders.to_string().contains(&t.account), "{holders}");
        }
    }
}

/// The pane rights were read at the session: another share or start in between is told.
#[test]
fn linking_is_told_of_a_session_written_in_between() {
    let t = T::new();
    let room = t.k.w.borrow().objs[&t.fleet].rooms[0].clone();
    t.k.assign("flotte:operator", &t.account, &room);
    t.start(&t.account, REF1);
    let other = t.k.agent_account("another");
    t.k.w.borrow_mut().race = Some(t.session.clone());
    let p = json!({ "agent": t.agent, "account": other });
    assert_eq!(eid(call(&t, "linkAccount", p)), "version.changed");
}

/// A removal that begins between the reading and the order would wait for a drone that is gone: the
/// version of every agent tells.
#[test]
fn a_removal_that_overtakes_the_unbinding_is_told() {
    let t = T::new();
    t.k.w.borrow_mut().race = Some(t.agent.clone());
    let before = attr(&t, &t.fleet, "droneAssignment");
    assert_eq!(eid(unbind(&t)), "version.changed");
    assert_eq!(attr(&t, &t.fleet, "droneAssignment"), before);
    ok(unbind(&t));
}

const OF_DRONE: [&str; 6] = [
    "droneAssignment",
    "droneVersion",
    "sealKey",
    "startedAt",
    "droneSilentSince",
    "boundBy",
];

fn register_drone(t: &T, drone: &str) -> Result<Value, String> {
    let p = json!({ "fleet": t.fleet, "profiles": ["shell"], "droneVersion": crate::VERSION, "sealKey": "a2V5" });
    t.k.call(drone, "registerDrone", p, Via::Request)
}

fn says_running(t: &T, drone: &str) -> Result<Value, String> {
    let p = json!({ "session": t.session, "state": "running", "paneRef": REF1 });
    t.k.call(drone, "reportState", p, Via::Request)
}

#[test]
fn a_drone_is_taken_off_and_the_fleet_waits_for_another() {
    let t = T::new();
    ok(register_drone(&t, &t.drone));
    t.start(&t.op, REF1);
    // an input and a snapshot wait
    ok(t.keys(&t.op, "ls"));
    ok(t.k.pane_show(&t.op, &t.account));
    assert_eq!(t.job_attr(&t.session, "screenState"), json!("open"));
    assert_eq!(
        error_id(&t.k.delete_as_admin(&t.drone).unwrap_err()),
        "object.referenced"
    );
    let r = ok(unbind(&t));
    assert_eq!(r["state"], json!("requested"));
    assert_eq!(r["drone"], json!(t.drone));
    assert_eq!(r["sessionsExited"], json!([t.session]));
    for k in OF_DRONE {
        assert_eq!(attr(&t, &t.fleet, k), Value::Null, "{k}");
    }
    assert_eq!(attr(&t, &t.fleet, "state"), json!("requested"));
    assert_eq!(t.state(), "exited");
    assert_eq!(t.job_attr(&t.session, "state"), json!("expired"));
    assert_eq!(t.job_attr(&t.session, "payload"), Value::Null);
    assert_eq!(t.job_attr(&t.session, "screenState"), json!("failed"));
    assert_eq!(attr(&t, &t.agent, "state"), json!("active"));
    assert_eq!(attr(&t, &t.session, "accountId"), json!(t.account));
    assert!(t.k.w.borrow().assignments(&t.drone).is_empty());
    // the old drone reaches nothing any more
    assert_eq!(eid(register_drone(&t, &t.drone)), "rights.denied");
    assert_eq!(eid(says_running(&t, &t.drone)), "rights.denied");
    assert_eq!(ok(unbind(&t))["unchanged"], json!(true));
    // its account can go, and another takes its place
    ok(t.k.delete_as_admin(&t.drone).map(|()| Value::Null));
    let next = t.k.drone_account("drone-next");
    let p = json!({ "fleet": t.fleet, "drone": next });
    ok(call(&t, "bindDrone", p));
    ok(register_drone(&t, &next));
    ok(says_running(&t, &next));
    assert_eq!(t.state(), "running");
}

/// The same drone, bound again, works on with what it is.
#[test]
fn a_drone_taken_off_by_mistake_is_bound_again() {
    let t = T::new();
    ok(unbind(&t));
    let p = json!({ "fleet": t.fleet, "drone": t.drone });
    assert_eq!(ok(call(&t, "bindDrone", p))["unchanged"], Value::Null);
    ok(register_drone(&t, &t.drone));
    t.start(&t.op, REF1);
}

/// The task of a fleet that waits counts from the unbinding, then from the binding, never from the day the
/// fleet was created; and it says that no drone is bound, not that none ever started.
#[test]
fn a_fleet_whose_drone_was_taken_off_has_a_day_before_a_task_says_so() {
    const HOUR: i64 = 3_600_000;
    let t = T::new();
    let created = json!(crate::time::iso(t.k.now() - 1000 * HOUR));
    t.set(&t.fleet, json!({ "requestedAt": created }));
    ok(register_drone(&t, &t.drone));
    let piece = |what: &str, at: i64| {
        let minute = crate::time::iso(at)[..16].to_string();
        format!(": {what} since {minute}Z")
    };
    let off = t.k.now();
    ok(unbind(&t));
    t.sync();
    assert!(t.task(&t.fleet).is_none(), "just taken off");
    t.k.advance(23 * HOUR);
    t.sync();
    assert!(t.task(&t.fleet).is_none(), "23 hours");
    t.k.advance(2 * HOUR);
    t.sync();
    let subject = t.subject(&t.fleet);
    assert!(
        subject.ends_with(&piece("no drone bound", off)),
        "{subject}"
    );
    assert!(t.assignees(&t.fleet).is_empty(), "nobody bound a drone");
    // unbinding once more does not begin the day anew
    assert_eq!(ok(unbind(&t))["unchanged"], json!(true));
    t.sync();
    assert_eq!(t.subject(&t.fleet), subject);
    // bound again, the drone has a day to register
    let on = t.k.now();
    let p = json!({ "fleet": t.fleet, "drone": t.drone });
    ok(call(&t, "bindDrone", p));
    t.sync();
    assert!(t.task(&t.fleet).is_none(), "just bound again");
    t.k.advance(25 * HOUR);
    t.sync();
    let subject = t.subject(&t.fleet);
    assert!(subject.ends_with(&piece("not started", on)), "{subject}");
    assert_eq!(t.assignees(&t.fleet), vec![t.admin.clone()]);
    ok(register_drone(&t, &t.drone));
    t.sync();
    assert!(t.task(&t.fleet).is_none(), "registered");
    assert_eq!(attr(&t, &t.fleet, "waitsSince"), Value::Null);
    assert_eq!(attr(&t, &t.fleet, "requestedAt"), created);
}

/// Where the module only lost the drone it does not say that a program ended: that comes when a drone has
/// had its minute to tell, and only if the program is gone. What a task said before stays.
#[test]
fn a_program_that_runs_on_without_a_drone_has_not_ended() {
    let report = |t: &T, state: &str| {
        let p = json!({ "session": t.session, "state": state, "paneRef": REF1 });
        ok(t.k.call(&t.drone, "reportState", p, Via::Request))
    };
    for (before, after, off) in [
        ("running", "running", false),
        ("running", "exited", false),
        ("running", "exited", true),
        ("trust_prompt", "running", false),
        ("starting", "running", false),
    ] {
        let case = format!("{before} {after} {off}");
        let t = T::new();
        ok(register_drone(&t, &t.drone));
        if before == "starting" {
            let p = json!({ "agent": t.agent });
            ok(t.k.call(&t.op, "startSession", p, Via::Request));
        } else {
            t.start(&t.op, REF1);
        }
        if before == "trust_prompt" {
            report(&t, before);
        }
        if off {
            t.set(&t.agent, json!({ "accountActive": false }));
        }
        let (second, session, _, _) = made_agent(&t);
        let ended = crate::time::iso(t.k.now() - 10 * 60_000);
        t.set(&session, json!({ "state": "exited", "stateSince": ended }));
        // a start waits thirty seconds at most
        if before != "starting" {
            t.k.advance(2 * 60_000);
            t.sync();
        }
        let said = |id: &str| t.task(id).map(|_| t.subject(id));
        let earlier = said(&t.agent);
        assert_eq!(
            earlier.is_some(),
            off || before == "trust_prompt",
            "{case}: {earlier:?}"
        );
        let truly = (before != "starting").then(|| said(&second).unwrap());
        assert!(truly.iter().all(|x| x.contains(": program ended ")));
        let names = t.assignees(&t.agent);
        ok(unbind(&t));
        assert_eq!(t.state(), "exited");
        let same = |when: &str| {
            t.sync();
            assert_eq!(said(&t.agent), earlier, "{case} {when}");
            assert_eq!(t.assignees(&t.agent), names, "{case} {when}");
            if truly.is_some() {
                assert_eq!(said(&second), truly, "{case} {when}");
            }
        };
        same("at once");
        t.k.advance(25 * 3_600_000);
        same("a day later");
        assert!(t.subject(&t.fleet).contains(": no drone bound since "));
        ok(call(
            &t,
            "bindDrone",
            json!({ "fleet": t.fleet, "drone": t.drone }),
        ));
        t.k.advance(5 * 60_000);
        same("bound");
        t.next_minute();
        t.k.advance(30_000);
        ok(register_drone(&t, &t.drone));
        same("registered just now");
        report(&t, after);
        assert_eq!(t.state(), after);
        t.k.advance(2 * 60_000);
        t.sync();
        let now = said(&t.agent).unwrap_or_default();
        assert_eq!(
            now.contains("program ended "),
            after == "exited",
            "{case}: {now}"
        );
        assert_eq!(now.contains("account off"), off, "{case}: {now}");
        assert!(!now.contains("trust prompt"), "{case}: {now}");
    }
}

/// An agent without an account waits for nothing: no task, however long. The next account has the time of
/// its own code.
#[test]
fn an_agent_whose_account_was_unlinked_has_no_task_for_it() {
    let t = T::new();
    let (agent, _, _, _) = made_agent(&t);
    t.k.advance(48 * 3_600_000);
    ok(unlink(&t, &agent));
    for _ in 0..2 {
        t.sync();
        t.sync_accounts();
        assert!(t.task(&agent).is_none(), "{:?}", t.task(&agent));
        t.k.advance(48 * 3_600_000);
    }
    ok(call(&t, "createAccount", json!({ "agent": agent })));
    t.k.advance(-60_000);
    t.sync();
    assert!(t.task(&agent).is_none(), "just made");
}

/// A code sealed for the drone is for nobody any more.
#[test]
fn a_code_on_its_way_goes_with_the_drone() {
    for (state, error) in [("open", "stale_key"), ("claimed", "outcome_unknown")] {
        let t = T::new();
        enrolling(&t, state);
        ok(unbind(&t));
        assert_eq!(attr(&t, &t.agent, "enroll"), json!("failed"));
        assert_eq!(attr(&t, &t.agent, "enrollError"), json!(error));
        assert_eq!(attr(&t, &t.agent, "sealedCode"), Value::Null);
        assert_eq!(t.job_attr(&t.session, "state"), json!("expired"));
    }
}

#[test]
fn a_drone_that_is_needed_stays() {
    let t = T::new();
    let p = json!({ "fleet": t.fleet });
    assert_eq!(
        eid(t.k.call(&t.op, "unbindDrone", p, Via::Request)),
        "rights.denied"
    );
    t.remove();
    let before = t.k.dump()["objects"].clone();
    let e = unbind(&t).unwrap_err();
    assert_eq!(error_id(&e), "flotte.agent_removed");
    assert_eq!(params(&e), json!({ "agent": t.agent, "fleet": t.fleet }));
    assert_eq!(t.k.dump()["objects"], before);
    wipe_all(&t.k, &t.drone);
    ok(unbind(&t));
    ok(call(&t, "retireFleet", json!({ "fleet": t.fleet })));
    assert_eq!(eid(unbind(&t)), "flotte.fleet_retired");
}

/// A report of the old drone that came in between, and an agent passed over: the schedule settles
/// them, and says nothing of a silent drone.
#[test]
fn the_schedule_settles_what_was_left() {
    let t = T::new();
    t.start(&t.op, REF1);
    t.k.w
        .borrow_mut()
        .objs
        .get_mut(&t.agent)
        .unwrap()
        .types
        .push("dms:Document".into());
    let r = ok(unbind(&t));
    assert_eq!(r["passedOver"], json!([t.agent]));
    assert_eq!(t.state(), "running");
    t.tick();
    assert_eq!(t.state(), "running", "still passed over");
    t.k.w
        .borrow_mut()
        .objs
        .get_mut(&t.agent)
        .unwrap()
        .types
        .retain(|x| x != "dms:Document");
    t.tick();
    assert_eq!(t.state(), "exited");
    // a stop of what may still run on the host ends unanswered; that is no silent drone
    ok(t.k.call(
        &t.op,
        "stopSession",
        json!({ "agent": t.agent }),
        Via::Request,
    ));
    t.k.advance(10 * 60_000);
    t.tick();
    assert_eq!(t.job_attr(&t.session, "error"), json!("drone_timeout"));
    assert_eq!(attr(&t, &t.fleet, "droneSilentSince"), Value::Null);
}

/// A fleet that waits for its first registration is no fleet without a drone to a session that runs
/// already: the new drone has told so by then.
#[test]
fn a_drone_that_registered_meanwhile_is_believed() {
    let t = T::new();
    t.start(&t.op, REF1);
    t.tick();
    assert_eq!(t.state(), "running");
}

/// Where the drone's account says it serves the fleet and the fleet names none, or another: nothing is
/// taken for unbound, and no other fleet loses its drone.
#[test]
fn accounts_that_say_something_else_stop_it() {
    for linked in [false, true] {
        let t = T::new();
        let mut w = t.k.w.borrow_mut();
        w.inactive.insert("aaa".into());
        w.objs
            .get_mut(&t.fleet)
            .unwrap()
            .types
            .push("aaa:Twin".into());
        if linked {
            let root = w.root.clone();
            let theirs = w.add("base:DroneAccount", json!({ "login": "theirs" }), &[&root]);
            w.link("aaa:Twin.drone", &t.fleet, &theirs);
        }
        drop(w);
        let before = t.k.dump()["objects"].clone();
        assert_eq!(eid(unbind(&t)), "flotte.foreign_type");
        assert_eq!(t.k.dump()["objects"], before);
    }
}
