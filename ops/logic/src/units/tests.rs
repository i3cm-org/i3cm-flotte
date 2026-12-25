// SPDX-License-Identifier: Apache-2.0
//! Runs over fleets as plain objects, in the simulated tenant.

use std::cell::RefCell;

use super::*;
use crate::sim::Kernel;
use crate::{FLEET, attr_i64, id_of};

const MINUTE: i64 = 60_000;

struct U {
    id: String,
    fleet: String,
}

impl Unit for U {
    fn id(&self) -> &str {
        &self.id
    }
    fn fleet(&self) -> &str {
        &self.fleet
    }
}

/// Counts `maxAgents` of a fleet up to 1.
#[derive(Default)]
struct W {
    tried: RefCell<Vec<String>>,
    done: Vec<(String, bool)>,
    /// planning fails here
    bad: Option<String>,
    not_now: Option<String>,
}

impl Work for W {
    type Unit = U;
    type Done = ();

    fn objects(&self, u: &U) -> Vec<String> {
        self.tried.borrow_mut().push(u.id.clone());
        vec![u.id.clone()]
    }
    fn plan(&self, _: &dyn Host, u: &U, now: &Objects) -> Result<Option<Step<()>>, String> {
        if self.bad.as_ref() == Some(&u.id) {
            return Err(error("some.error", 409, "", "", json!({})));
        }
        if self.not_now.as_ref() == Some(&u.id) {
            return Ok(None);
        }
        let open = now
            .get(&u.id)
            .is_some_and(|f| attr_i64(f, FLEET, "maxAgents").is_none());
        let op = json!({ "op": "update", "id": u.id, "types": { FLEET: { "maxAgents": 1 } } });
        Ok(Some(Step {
            ops: if open { vec![op] } else { vec![] },
            done: (),
        }))
    }
    fn done(&mut self, u: &U, _: (), wrote: bool) {
        self.done.push((u.id.clone(), wrote));
    }
}

struct F {
    k: Kernel,
    me: String,
    ids: Vec<String>,
}

fn f(n: usize) -> F {
    let k = Kernel::new();
    let (mut ids, me) = {
        let mut w = k.w.borrow_mut();
        let room = w.flotte.clone();
        let ids: Vec<String> = (0..n)
            .map(|i| w.add(FLEET, json!({ "name": format!("f{i}") }), &[&room]))
            .collect();
        (ids, w.carrier.clone())
    };
    ids.sort();
    F { k, me, ids }
}

/// What a run came to: the answer or the error's id, and what its work saw.
struct Ran {
    r: Result<Value, String>,
    tried: Vec<String>,
    done: Vec<(String, bool)>,
}

impl F {
    fn written(&self) -> Vec<String> {
        let w = self.k.w.borrow();
        self.ids
            .iter()
            .filter(|i| !w.attr(i, "maxAgents").is_null())
            .cloned()
            .collect()
    }

    /// One run in which all fleets wait.
    fn run_with(&self, mut work: W, noted: &[&String], seen: &[&String]) -> Ran {
        let set = |x: &[&String]| x.iter().map(|s| s.to_string()).collect::<BTreeSet<_>>();
        let r = self.k.module_code(&self.me, |_, h| {
            let p = json!({ "scheduled": time::iso(h.now_ms()?) });
            let mut run = Run::new(h, "tick", MINUTE, &p)?;
            let units = self.ids.iter().map(|i| U {
                id: i.clone(),
                fleet: i.clone(),
            });
            run.write(&mut work, units.collect(), &set(noted))?;
            run.verdict(&set(seen))?;
            Ok(run.answer(json!({})))
        });
        Ran {
            r: r.map_err(|e| error_id(&e)),
            tried: work.tried.into_inner(),
            done: work.done,
        }
    }

    fn run(&self) -> Ran {
        self.run_with(W::default(), &[], &[])
    }

    fn open(&self) -> usize {
        let w = self.k.w.borrow();
        w.txs.values().filter(|t| t.state == "open").count()
    }

    /// Moves the clock to a run with this number modulo `m`.
    fn at(&self, n: i64, m: i64) {
        let now = self.k.now();
        self.k.advance(MINUTE - now.rem_euclid(MINUTE));
        while self.k.now().div_euclid(MINUTE).rem_euclid(m) != n {
            self.k.advance(MINUTE);
        }
    }
}

#[test]
fn each_unit_is_written_in_a_transaction_of_its_own() {
    let f = f(3);
    let r = f.run();
    let a =
        json!({ "deferred": 0, "passedOver": 0, "failed": 0, "firstError": null, "noteFailed": 0 });
    assert_eq!(r.r, Ok(a.clone()));
    assert_eq!(f.written(), f.ids);
    assert_eq!(f.k.w.borrow().txs.len(), 3);
    assert_eq!(f.open(), 0);
    // nothing left to write: rolled back, not an error
    let r = f.run();
    assert_eq!(r.r, Ok(a));
    assert!(r.done.iter().all(|(_, wrote)| !wrote) && r.done.len() == 3);
    assert_eq!(f.open(), 0);
    let w = f.k.w.borrow();
    assert!(f.ids.iter().all(|i| w.objs[i].version == 2));
}

#[test]
fn what_someone_else_holds_waits_and_nothing_else_does() {
    let f = f(4);
    let held = f.ids[1].clone();
    f.at(3, 4);
    f.k.hold(std::slice::from_ref(&held), 60).unwrap();
    f.k.w.borrow_mut().busy_rows.insert(f.ids[2].clone());
    let from = f.k.now();
    let r = f.run();
    // the lock is refused at once, the row only after five seconds: what is left waits as well
    assert_eq!(
        r.tried,
        [
            f.ids[3].clone(),
            f.ids[0].clone(),
            f.ids[1].clone(),
            f.ids[2].clone()
        ]
    );
    assert_eq!(f.k.now() - from, 5_000);
    let v = r.r.unwrap();
    assert_eq!(
        (&v["deferred"], &v["failed"]),
        (&json!(2), &json!(0)),
        "{v}"
    );
    assert_eq!(f.written(), [f.ids[0].clone(), f.ids[3].clone()]);
    assert_eq!(f.open(), 1, "only the other one's");
    f.k.w.borrow_mut().busy_rows.clear();
    f.k.advance(MINUTE);
    f.run();
    assert_eq!(f.written(), f.ids);
}

/// The object is locked before it is read: nobody writes it between the plan and the order.
#[test]
fn nobody_writes_between_the_reading_and_the_order() {
    let f = f(1);
    let version = || f.k.w.borrow().objs[&f.ids[0]].version;
    let v = version();
    f.k.w.borrow_mut().race = Some(f.ids[0].clone());
    assert_eq!(f.run().r.unwrap()["deferred"], json!(0));
    assert_eq!(f.written(), f.ids);
    assert_eq!(version(), v + 1, "the run's own write alone");
    assert!(f.k.w.borrow().race.is_none(), "somebody tried");
}

/// The wait of five seconds ends the units of this run, but not the run.
#[test]
fn no_unit_begins_after_its_time() {
    let f = f(4);
    f.k.w.borrow_mut().busy_rows.insert(f.ids[0].clone());
    f.at(0, 4);
    let r = f.run();
    assert_eq!(r.tried, [f.ids[0].clone()]);
    assert_eq!(r.r.unwrap()["deferred"], json!(4));
    // the next run begins at another
    f.k.advance(MINUTE - 5_000);
    let r = f.run();
    assert_eq!(
        r.tried,
        [
            f.ids[1].clone(),
            f.ids[2].clone(),
            f.ids[3].clone(),
            f.ids[0].clone()
        ]
    );
    assert_eq!(f.written().len(), 3);
}

/// An end that runs into a lock leaves the transaction open in the kernel. The unit is rolled back
/// and waits for the next run; none of its locks stays behind.
#[test]
fn an_end_that_meets_a_lock_leaves_nothing_open() {
    let f = f(2);
    f.k.w.borrow_mut().busy_ends.insert(f.ids[0].clone());
    f.at(0, 2);
    let r = f.run();
    assert_eq!(r.tried, [f.ids[0].clone()]);
    let v =
        json!({ "deferred": 2, "passedOver": 0, "failed": 0, "firstError": null, "noteFailed": 0 });
    assert_eq!(r.r, Ok(v));
    let states: Vec<_> = f.k.w.borrow().txs.values().map(|t| t.state).collect();
    assert_eq!(states, ["rolledBack"]);
    assert!(f.written().is_empty());
    f.k.w.borrow_mut().busy_ends.clear();
    f.k.advance(MINUTE);
    f.run();
    assert_eq!(f.written(), f.ids);
}

#[test]
fn an_error_costs_its_unit_alone() {
    let f = f(4);
    // a hook refuses the end, and planning fails
    let id = f.ids[2].clone();
    f.k.w
        .borrow_mut()
        .refuse_end
        .insert(id.clone(), "tasks.no".into());
    let work = W {
        bad: Some(f.ids[1].clone()),
        not_now: Some(f.ids[3].clone()),
        ..W::default()
    };
    f.at(0, 4);
    let r = f.run_with(work, &[], &[]);
    let v = json!({ "deferred": 1, "passedOver": 0, "failed": 2, "firstError": "some.error", "noteFailed": 0 });
    assert_eq!(r.r, Ok(v));
    assert_eq!(f.written(), [f.ids[0].clone()]);
    assert_eq!(f.open(), 0);
}

/// An object deleted between the list and its lock is done with. A right the carrier lacks at one
/// that is there is a failure, though the kernel refuses the lock with the same words.
#[test]
fn a_deleted_object_is_no_failure_and_a_missing_right_is_one() {
    deleted_or_denied("rights.denied");
}

/// The same where the kernel says `object.not_found` for what cannot be read, as it does in orders.
#[test]
fn a_deleted_object_is_no_failure_whatever_the_kernel_calls_it() {
    deleted_or_denied("object.not_found");
}

fn deleted_or_denied(unreadable: &str) {
    let f = f(3);
    f.k.w.borrow_mut().lock_not_found = unreadable == "object.not_found";
    f.k.w.borrow_mut().unread_denied = unreadable != "object.not_found";
    let r = f.k.module_code(&f.me, |_, h| {
        let tx = id_of(&h.begin_transaction(&json!({}))?);
        let lock = |id: &str| h.transaction_lock(&tx, &json!({ "objects": [id] }));
        let e = lock("0190a0b0-0000-7000-8000-0000000000ff").unwrap_err();
        assert_eq!(error_id(&e), unreadable);
        h.rollback_transaction(&tx)
    });
    r.unwrap();
    f.k.w.borrow_mut().objs.remove(&f.ids[1]);
    let v =
        json!({ "deferred": 0, "passedOver": 0, "failed": 0, "firstError": null, "noteFailed": 0 });
    let r = f.run();
    assert_eq!(r.r, Ok(v));
    assert_eq!(r.tried.len(), 3, "it was tried");
    assert!(r.done.iter().all(|(id, _)| *id != f.ids[1]), "not counted");
    assert_eq!(f.open(), 0);
    // there, readable, and outside the rooms where the carrier writes
    {
        let mut w = f.k.w.borrow_mut();
        let root = w.root.clone();
        w.objs.get_mut(&f.ids[2]).unwrap().rooms = vec![root];
    }
    let v = f.run().r.unwrap();
    assert_eq!(
        (&v["failed"], &v["firstError"]),
        (&json!(1), &json!("rights.denied"))
    );
    // no clear answer whether it is there: a failure
    f.k.w
        .borrow_mut()
        .unreadable
        .insert(f.ids[2].clone(), "some.error".into());
    assert_eq!(f.run().r.unwrap()["failed"], json!(1));
}

#[test]
fn a_run_fails_only_when_nobody_sees_that_nothing_works() {
    let refuse = |f: &F| {
        for id in &f.ids {
            f.k.w
                .borrow_mut()
                .refuse_end
                .insert(id.clone(), "tasks.no".into());
        }
    };
    let f2 = f(2);
    refuse(&f2);
    assert_eq!(f2.run().r, Err("flotte.schedule_failed".into()));
    // one of the fleets says so
    let r = f2.run_with(W::default(), &[], &[&f2.ids[1]]);
    assert_eq!(r.r.unwrap()["failed"], json!(2));
    // one unit works
    f2.k.w.borrow_mut().refuse_end.remove(&f2.ids[0]);
    assert_eq!(f2.run().r.unwrap()["failed"], json!(1));
    // a single fleet never makes the schedule fail
    let f1 = f(1);
    refuse(&f1);
    assert_eq!(f1.run().r.unwrap()["failed"], json!(1));
}

#[test]
fn no_transaction_to_be_had_ends_the_run_without_an_error() {
    let f = f(3);
    let others: Vec<String> = (0..16).map(|_| id_of(&begin(&f, 600))).collect();
    let r = f.run();
    let none =
        json!({ "deferred": 3, "passedOver": 0, "failed": 0, "firstError": null, "noteFailed": 0 });
    assert_eq!(r.r, Ok(none.clone()));
    for id in others {
        f.k.module_code(&f.me, |_, h| h.rollback_transaction(&id))
            .unwrap();
    }
    f.k.w.borrow_mut().no_slot = true;
    assert_eq!(f.run().r, Ok(none));
    f.k.w.borrow_mut().no_slot = false;
    f.run();
    assert_eq!(f.written(), f.ids);
}

fn begin(f: &F, ttl: i64) -> Value {
    f.k.module_code(&f.me, |_, h| h.begin_transaction(&json!({ "ttl": ttl })))
        .unwrap()
}

/// Only what a run left behind goes: neither the transaction of a run beside this one, nor one
/// with another lifetime.
#[test]
fn what_an_earlier_run_left_behind_is_rolled_back() {
    let f = f(1);
    let state = |id: &str| f.k.w.borrow().txs[id].state;
    let (left, other) = (id_of(&begin(&f, 30)), id_of(&begin(&f, 60)));
    f.k.module_code(&f.me, |_, h| {
        h.transaction_lock(&left, &json!({ "objects": [f.ids[0]] }))
    })
    .unwrap();
    f.k.advance(14_000);
    let young = id_of(&begin(&f, 30));
    assert_eq!(f.run().r.unwrap()["deferred"], json!(1), "still held");
    f.k.advance(2_000);
    f.run();
    assert_eq!(f.written(), f.ids);
    assert_eq!(state(&left), "rolledBack");
    assert_eq!((state(&young), state(&other)), ("open", "open"));
}

/// The kernel's whole seconds can make the lifetime of a run's transaction a second longer.
#[test]
fn a_lifetime_rounded_by_a_second_is_a_runs_own() {
    let f = f(1);
    let state = |id: &str| f.k.w.borrow().txs[id].state;
    let (rounded, longer) = (id_of(&begin(&f, 31)), id_of(&begin(&f, 32)));
    f.k.advance(16_000);
    f.run();
    assert_eq!((state(&rounded), state(&longer)), ("rolledBack", "open"));
}

#[test]
fn a_run_whose_time_is_up_before_it_begins_is_slow() {
    let f = f(2);
    let slow = |ms: i64, reads: usize, waiting: bool| {
        let r = f.k.module_code(&f.me, |_, h| {
            let mut run = Run::new(h, "tick", MINUTE, &json!({}))?;
            f.k_slow(h, ms);
            for _ in 0..reads {
                run.may_look();
            }
            let units = f.ids.iter().filter(|_| waiting).map(|i| U {
                id: i.clone(),
                fleet: i.clone(),
            });
            run.write(&mut W::default(), units.collect(), &BTreeSet::new())?;
            run.verdict(&BTreeSet::new())?;
            Ok(run.answer(json!({})))
        });
        r.err().map(|e| error_id(&e))
    };
    let e = Some("flotte.schedule_slow".to_string());
    // nothing to do is never too slow
    assert_eq!(slow(5_000, 0, false), None);
    assert_eq!(slow(5_000, 1, false), e, "no object could be read");
    assert_eq!(slow(3_500, 0, true), e, "no unit could begin");
    // reads are up, a unit still begins
    assert_eq!(slow(3_400, 1, true), None);
    assert_eq!(f.written(), f.ids);
}

impl F {
    /// Lets time pass inside a run, as slow reads do.
    fn k_slow(&self, h: &dyn Host, ms: i64) {
        self.k.w.borrow_mut().read_delay = ms;
        let _ = h.get(&self.ids[0]);
        self.k.w.borrow_mut().read_delay = 0;
    }
}

#[test]
fn units_take_turns_and_failed_ones_come_last() {
    let ids: Vec<String> = ["a", "b", "c", "d", "x", "y"].map(String::from).into();
    let noted = BTreeSet::from(["b".to_string(), "x".to_string()]);
    let order = |n: i64| {
        let units = ids.iter().rev().map(|i| U {
            id: i.clone(),
            fleet: String::new(),
        });
        let out = in_turn(units.collect(), &noted, n);
        out.iter().map(|u| u.id.as_str()).collect::<String>()
    };
    assert_eq!(order(1), "cdyabx");
    assert_eq!(order(4), "acdybx");
    assert_eq!(
        order(10),
        "xdyacb",
        "every tenth run: one that failed before"
    );
    assert_eq!(order(20), "bacdyx", "and another the next time");
    // a unit never comes twice or not at all
    for n in 0..50 {
        let mut c: Vec<char> = order(n).chars().collect();
        c.sort();
        assert_eq!(c.iter().collect::<String>(), "abcdxy");
    }
}

#[test]
fn every_object_is_looked_at_first_at_some_time() {
    for m in 1..=60 {
        let seen: BTreeSet<usize> = (0..m as i64).map(|n| first_look(n, m)).collect();
        assert_eq!(seen.len(), m, "{m}");
    }
    assert_eq!(first_look(7, 0), 0);
}

/// The first note begins before 4.7 s, a second one before 4.5 s; one that is late waits for the
/// next run and is no failure.
#[test]
fn notes_begin_in_time_or_wait() {
    for (at, n) in [(4_400, 2), (4_600, 1), (4_700, 0)] {
        let f = f(3);
        let r = f.k.module_code(&f.me, |_, h| {
            let fleets: Vec<Value> = f.ids.iter().map(|i| h.get(i).unwrap()).collect();
            let members = f.ids.iter().map(|i| (i.clone(), i.clone())).collect();
            let notes = Notes::new(&fleets, members);
            let mut run = Run::new(h, "tick", MINUTE, &json!({}))?;
            for i in &f.ids {
                run.error(i, i, &error("some.error", 409, "", "", json!({})));
            }
            f.k_slow(h, at);
            assert_eq!(run.note(&notes).len(), n, "{at}");
            Ok(run.answer(json!({})))
        });
        assert_eq!(r.unwrap()["noteFailed"], json!(0));
        let w = f.k.w.borrow();
        let noted = |i: &&String| w.attr(i, "scheduleErrors").is_string();
        assert_eq!(f.ids.iter().filter(noted).count(), n, "{at}");
    }
}
