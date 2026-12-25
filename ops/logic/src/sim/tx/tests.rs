// SPDX-License-Identifier: Apache-2.0
//! The simulated transactions against the rules of the kernel (its `transactions.rs` and
//! `leases.rs`, and its document `docs/developer/transactions.md`).

use super::*;
use crate::error_id;

fn eid(r: Result<Value, String>) -> String {
    match r {
        Ok(v) => panic!("expected an error, got {v}"),
        Err(e) => error_id(&e),
    }
}

fn param(r: &Result<Value, String>, k: &str) -> Value {
    serde_json::from_str::<Value>(r.as_ref().unwrap_err()).unwrap()["params"][k].clone()
}

fn id(v: &Value) -> String {
    v["id"].as_str().unwrap().to_string()
}

/// Three fleets as objects to write, and the module's carrier.
struct F {
    k: Kernel,
    a: String,
    b: String,
    c: String,
    me: String,
}

fn f() -> F {
    let k = Kernel::new();
    let (a, b, c, me) = {
        let mut w = k.w.borrow_mut();
        let room = w.flotte.clone();
        let mut add = |n: &str| w.add(crate::FLEET, json!({ "name": n }), &[&room]);
        (add("a"), add("b"), add("c"), w.carrier.clone())
    };
    F { k, a, b, c, me }
}

fn set(id: &str, n: i64) -> Value {
    json!([{ "op": "update", "id": id, "types": { "flotte:Fleet": { "maxAgents": n } } }])
}

/// A task that the filter `flotte:fleetTasks` finds.
fn task(id: &str) -> Value {
    json!([{ "op": "attach", "id": id, "type": "tasks:Task",
        "values": { "subject": "s", "status": "open", "role": "flotte:fleetOperator" } }])
}

impl F {
    fn code(&self, code: impl FnOnce(&Handle) -> Result<Value, String>) -> Result<Value, String> {
        self.k.module_code(&self.me, |_, s| code(s))
    }
    fn max(&self, id: &str) -> Value {
        self.k.w.borrow().attr(id, "maxAgents")
    }
    fn version(&self, id: &str) -> u64 {
        self.k.w.borrow().objs[id].version
    }
    fn state(&self, tx: &str) -> (&'static str, Option<&'static str>) {
        let w = self.k.w.borrow();
        (w.txs[tx].state, w.txs[tx].cause)
    }
    fn begin(&self, req: Value) -> String {
        id(&self.code(|s| s.begin_transaction(&req)).unwrap())
    }
}

#[test]
fn a_transaction_is_pending_until_its_end_and_then_valid_at_once() {
    let f = f();
    let (_, head) = f.k.events(&f.me, "flotte:fleetTasks", None).unwrap();
    let events = || {
        f.k.events(&f.me, "flotte:fleetTasks", Some(head))
            .unwrap()
            .0
            .len()
    };
    let tx = f.begin(json!({}));
    f.code(|s| {
        s.order_in(&tx, &set(&f.a, 1))?;
        let r = s.order_in(&tx, &json!({ "ops": set(&f.a, 2) }))?;
        assert_eq!(r, json!({ "conflicts": [] }));
        s.order_in(&tx, &task(&f.b))?;
        // module code reads the valid state, whatever its transaction holds pending
        assert_eq!(
            s.get(&f.a)?["parts"][0]["attributes"].get("maxAgents"),
            None
        );
        assert_eq!(s.query(crate::TASK, &json!({}))?["items"], json!([]));
        Ok(Value::Null)
    })
    .unwrap();
    assert_eq!(
        (f.max(&f.a), f.version(&f.a), events()),
        (Value::Null, 1, 0)
    );
    f.code(|s| {
        let r = s.end_transaction(&tx, &json!({}))?;
        assert_eq!(r["_written"]["updated"], json!([f.a, f.b]));
        // the open order sees what the transaction made valid, and may write it now
        assert_eq!(s.get(&f.a)?["parts"][0]["attributes"]["maxAgents"], 2);
        s.order(&set(&f.a, 3))
    })
    .unwrap();
    // two orders of the transaction are one version, the open order's another
    assert_eq!((f.max(&f.a), f.version(&f.a)), (json!(3), 3));
    assert_eq!((f.version(&f.b), events()), (2, 1));
    let info = f.code(|s| s.transactions(&json!({}))).unwrap()["items"][0].clone();
    assert_eq!(
        (&info["state"], &info["objects"]),
        (&json!("committed"), &json!(2))
    );
    assert_eq!(info["module"], "flotte");
}

#[test]
fn what_a_side_request_did_outlives_a_failed_operation() {
    let f = f();
    let (one, two) = (f.begin(json!({})), f.begin(json!({})));
    let r = f.code(|s| {
        s.order(&set(&f.c, 9))?;
        s.order_in(&one, &set(&f.a, 1))?;
        s.end_transaction(&one, &json!({}))?;
        s.order_in(&two, &set(&f.b, 1))?;
        Err(err("flotte.test", 409))
    });
    assert_eq!(eid(r), "flotte.test");
    assert_eq!(
        f.max(&f.c),
        Value::Null,
        "the operation's own order is lost"
    );
    assert_eq!((f.max(&f.a), f.version(&f.a)), (json!(1), 2));
    assert_eq!((f.state(&one).0, f.state(&two).0), ("committed", "open"));
    // the next run goes on with the open one
    f.code(|s| s.end_transaction(&two, &json!({}))).unwrap();
    assert_eq!(f.max(&f.b), 1);
}

#[test]
fn an_object_of_the_open_order_is_refused_and_nothing_is_lost() {
    let f = f();
    let tx = f.begin(json!({}));
    f.code(|s| {
        s.order_in(&tx, &set(&f.b, 1))?;
        s.order(&set(&f.a, 1))?;
        let r = s.order_in(&tx, &set(&f.a, 2));
        assert_eq!(param(&r, "id"), json!(f.a));
        assert_eq!(eid(r), "tx.written_in_order");
        // also when an operation only names it
        let named =
            json!([{ "op": "link", "reference": "flotte:Agent.fleet", "from": f.b, "to": f.a }]);
        assert_eq!(eid(s.order_in(&tx, &named)), "tx.written_in_order");
        let lock = json!({ "objects": [f.a] });
        assert_eq!(eid(s.transaction_lock(&tx, &lock)), "tx.written_in_order");
        s.order_in(&tx, &set(&f.b, 2))?;
        s.end_transaction(&tx, &json!({}))
    })
    .unwrap();
    assert_eq!((f.max(&f.a), f.max(&f.b)), (json!(1), json!(2)));
}

#[test]
fn the_writes_of_a_transaction_keep_others_out() {
    let f = f();
    let tx = f.begin(json!({ "ttl": 60 }));
    f.code(|s| s.order_in(&tx, &set(&f.a, 1))).unwrap();
    // the carrier itself outside the transaction, and another transaction of the module
    let r = f.code(|s| s.order(&set(&f.a, 5)));
    assert_eq!(param(&r, "mode"), "write");
    assert_eq!(param(&r, "lock"), json!(f.k.w.borrow().txs[&tx].lease()));
    assert_eq!(eid(r), "lock.held");
    let other = f.begin(json!({}));
    f.code(|s| {
        assert_eq!(eid(s.order_in(&other, &set(&f.a, 5))), "lock.held");
        // a passing conflict: the transaction and the open order go on
        s.order_in(&other, &set(&f.b, 5))?;
        s.end_transaction(&other, &json!({}))
    })
    .unwrap();
    assert_eq!(f.max(&f.b), 5);
    f.code(|s| s.rollback_transaction(&tx)).unwrap();
    assert_eq!((f.state(&tx).0, f.version(&f.a)), ("rolledBack", 1));
    f.code(|s| s.order(&set(&f.a, 6))).unwrap();
    assert_eq!(
        eid(f.code(|s| s.end_transaction(&tx, &json!({})))),
        "tx.not_open"
    );
}

#[test]
fn an_error_in_an_order_throws_the_transaction_away_but_not_the_open_order() {
    let f = f();
    let tx = f.begin(json!({}));
    f.code(|s| {
        s.order(&set(&f.c, 1))?;
        s.order_in(&tx, &set(&f.a, 1))?;
        let bad = json!([{ "op": "update", "id": f.b, "types": { "flotte:Agent": {} } }]);
        assert_eq!(eid(s.order_in(&tx, &bad)), "type.not_on_object");
        assert_eq!(eid(s.order_in(&tx, &set(&f.b, 1))), "tx.not_open");
        s.order(&set(&f.a, 7))
    })
    .unwrap();
    assert_eq!(f.state(&tx), ("aborted", Some("rejected")));
    let e = f.k.w.borrow().txs[&tx].error.clone().unwrap();
    assert_eq!(e["error_id"], "type.not_on_object");
    assert_eq!((f.max(&f.a), f.max(&f.c)), (json!(7), json!(1)));
}

#[test]
fn an_error_of_the_end_throws_the_transaction_away() {
    let f = f();
    // the version expected at the beginning, checked at the end only
    let tx = f.begin(json!({ "expect": { f.b.clone(): 1 } }));
    f.code(|s| s.order_in(&tx, &set(&f.a, 1))).unwrap();
    f.code(|s| s.order(&set(&f.b, 1))).unwrap();
    let r = f.code(|s| s.end_transaction(&tx, &json!({ "expect": { f.b.clone(): 2 } })));
    assert_eq!(
        (param(&r, "expected"), param(&r, "current")),
        (json!("1"), json!("2"))
    );
    assert_eq!(eid(r), "version.changed");
    assert_eq!(f.state(&tx), ("aborted", Some("rejected")));
    // a hook of the end
    let run = |tx: &str| {
        f.code(|s| s.order_in(tx, &set(&f.a, 1))).unwrap();
        f.code(|s| s.end_transaction(tx, &json!({})))
    };
    let tx = f.begin(json!({}));
    f.k.w.borrow_mut().refuse_end = [(f.a.clone(), "tasks.refused".to_string())].into();
    assert_eq!(eid(run(&tx)), "tasks.refused");
    assert_eq!(f.state(&tx).0, "aborted");
    assert_eq!((f.max(&f.a), f.version(&f.a)), (Value::Null, 1));
}

#[test]
fn an_end_that_runs_into_a_lock_leaves_the_transaction_open() {
    let f = f();
    let agent = {
        let mut w = f.k.w.borrow_mut();
        let room = w.flotte.clone();
        let agent = w.add(crate::AGENT, json!({ "name": "x" }), &[&room]);
        w.link("flotte:Agent.fleet", &agent, &f.c);
        agent
    };
    // written, linked to, no longer linked to, and only expected
    let tx = f.begin(json!({ "ttl": 60, "expect": { f.me.clone(): 1 } }));
    let ops = json!([{ "op": "unlink", "id": agent, "end": "fleet" },
        { "op": "link", "reference": "flotte:Agent.fleet", "from": agent, "to": f.b }]);
    f.code(|s| {
        s.order_in(&tx, &set(&f.a, 1))?;
        s.order_in(&tx, &ops)
    })
    .unwrap();
    let deadline = f.k.w.borrow().txs[&tx].deadline;
    // before anything is checked: the wrong version of the refused end does not count, nor later
    let wrong = json!({ "expect": { f.a.clone(): 9 } });
    for id in [&f.a, &agent, &f.b, &f.c, &f.me] {
        f.k.w.borrow_mut().busy_ends = [id.clone()].into();
        let from = f.k.now();
        let r = f.code(|s| s.end_transaction(&tx, &wrong));
        assert_eq!(eid(r), "order.retry");
        assert_eq!(f.k.now() - from, ROW_WAIT_MS);
        assert_eq!((f.state(&tx).0, f.version(&f.a)), ("open", 1));
    }
    assert_eq!(f.k.w.borrow().txs[&tx].deadline, deadline);
    // it keeps its locks, and the end is repeated
    assert_eq!(eid(f.code(|s| s.order(&set(&f.a, 5)))), "lock.held");
    f.k.w.borrow_mut().busy_ends.clear();
    f.code(|s| s.end_transaction(&tx, &json!({}))).unwrap();
    assert_eq!((f.state(&tx).0, f.max(&f.a)), ("committed", json!(1)));
}

#[test]
fn a_dry_run_of_the_end_changes_nothing() {
    let f = f();
    let tx = f.begin(json!({}));
    f.code(|s| {
        s.order_in(&tx, &set(&f.a, 1))?;
        assert_eq!(
            s.end_transaction(&tx, &json!({ "dry_run": true }))?["dry_run"],
            true
        );
        Ok(Value::Null)
    })
    .unwrap();
    f.k.w.borrow_mut().refuse_end = [(f.a.clone(), "tasks.refused".to_string())].into();
    let dry = f.code(|s| s.end_transaction(&tx, &json!({ "dry_run": true })));
    assert_eq!(eid(dry), "tasks.refused");
    assert_eq!((f.state(&tx).0, f.max(&f.a)), ("open", Value::Null));
}

/// Where references protect their target, a transaction that deletes one is checked at its end, not
/// in its orders; a dry run of the end tells, and the transaction can still be thrown away.
#[test]
fn a_dry_run_of_the_end_finds_references_to_what_it_deletes() {
    let f = f();
    let (task_at, on) = (f.b.clone(), f.a.clone());
    f.code(|s| s.order(&task(&task_at))).unwrap();
    {
        let mut w = f.k.w.borrow_mut();
        w.protect = true;
        w.link("tasks:Task.concerns", &task_at, &on);
    }
    let delete = json!([{ "op": "delete", "id": on }]);
    let end = |tx: &str, dry: bool| f.code(|s| s.end_transaction(tx, &json!({ "dry_run": dry })));
    let tx = f.begin(json!({}));
    f.code(|s| s.order_in(&tx, &delete)).unwrap();
    let r = end(&tx, true);
    let by =
        json!([{ "object": task_at, "type": "tasks:Task", "field": "concerns", "target": on }]);
    assert_eq!(param(&r, "blockers"), by);
    assert_eq!(eid(r), "object.referenced");
    assert_eq!(f.state(&tx).0, "open");
    f.code(|s| s.rollback_transaction(&tx)).unwrap();
    assert!(f.k.w.borrow().objs.contains_key(&on));
    assert!(f.k.w.borrow().holds(&on).is_empty(), "no lock is left");
    // the end itself throws the transaction away
    let tx = f.begin(json!({}));
    f.code(|s| s.order_in(&tx, &delete)).unwrap();
    assert_eq!(eid(end(&tx, false)), "object.referenced");
    assert_eq!(f.state(&tx).0, "aborted");
    assert!(f.k.w.borrow().objs.contains_key(&on));
    // the reference ended in the same transaction, even after the deletion
    let tx = f.begin(json!({}));
    f.code(|s| s.order_in(&tx, &delete)).unwrap();
    let unlink = json!([{ "op": "unlink", "id": task_at, "end": "concerns" }]);
    f.code(|s| s.order_in(&tx, &unlink)).unwrap();
    end(&tx, true).unwrap();
    end(&tx, false).unwrap();
    assert!(!f.k.w.borrow().objs.contains_key(&on));
}

#[test]
fn an_account_has_sixteen_open_transactions_whoever_opened_them() {
    let f = f();
    for i in 0..TX_MAX_OPEN {
        if i % 2 == 0 {
            f.begin(json!({ "ttl": 60 }));
        } else {
            f.k.begin_transaction(&f.me, &json!({ "ttl": 60 })).unwrap();
        }
    }
    let r = f.code(|s| s.begin_transaction(&json!({})));
    assert_eq!(param(&r, "max"), 16);
    assert_eq!(eid(r), "tx.too_many");
    // another account has its own
    let p = f.k.person("p");
    f.k.begin_transaction(&p, &json!({})).unwrap();
    // one past its deadline does not count, swept or not
    f.k.advance(60_000);
    f.begin(json!({}));
}

#[test]
fn a_side_request_waits_for_a_slot_and_for_the_rows_of_another_order() {
    let f = f();
    let tx = f.begin(json!({}));
    f.k.w.borrow_mut().busy_rows = [f.a.clone()].into();
    f.code(|s| {
        let from = s.now_ms()?;
        assert_eq!(eid(s.order_in(&tx, &set(&f.a, 1))), "order.retry");
        assert_eq!(s.now_ms()? - from, ROW_WAIT_MS);
        s.order_in(&tx, &set(&f.b, 1))
    })
    .unwrap();
    let lock = json!({ "objects": [f.a] });
    assert_eq!(
        eid(f.code(|s| s.transaction_lock(&tx, &lock))),
        "order.retry"
    );
    f.k.w.borrow_mut().no_slot = true;
    let from = f.k.now();
    for r in [
        f.code(|s| s.order_in(&tx, &set(&f.c, 1))),
        f.code(|s| s.begin_transaction(&json!({}))),
        f.code(|s| s.end_transaction(&tx, &json!({}))),
        f.code(|s| s.rollback_transaction(&tx)),
        f.code(|s| s.transactions(&json!({}))),
    ] {
        assert_eq!(eid(r), "server.busy");
    }
    assert_eq!(f.k.now() - from, 5 * SLOT_WAIT_MS);
    assert_eq!(
        f.state(&tx).0,
        "open",
        "nothing of it touched the transaction"
    );
}

#[test]
fn a_transaction_ends_at_its_deadline_and_its_locks_with_it() {
    let f = f();
    let tx = f.begin(json!({ "ttl": 30 }));
    f.code(|s| s.order_in(&tx, &set(&f.a, 1))).unwrap();
    f.k.advance(29_000);
    assert_eq!(eid(f.code(|s| s.order(&set(&f.a, 2)))), "lock.held");
    f.k.advance(1_000);
    // the locks are over at once; the list says open until the kernel's round or a use of it
    let open = || {
        let r = f.code(|s| s.transactions(&json!({ "state": "open" })));
        r.unwrap()["items"].as_array().unwrap().len()
    };
    f.code(|s| s.order(&set(&f.a, 2))).unwrap();
    assert_eq!(open(), 1);
    assert_eq!(
        eid(f.code(|s| s.end_transaction(&tx, &json!({})))),
        "tx.expired"
    );
    assert_eq!((f.state(&tx), open()), (("aborted", Some("expired")), 0));
    assert_eq!(
        eid(f.code(|s| s.end_transaction(&tx, &json!({})))),
        "tx.not_open"
    );
    let tx = f.begin(json!({ "ttl": 30 }));
    f.k.advance(30_000);
    assert_eq!(f.k.w.borrow_mut().sweep_transactions(), 1);
    assert_eq!(f.state(&tx), ("aborted", Some("expired")));
    let tx = f.begin(json!({ "ttl": 30 }));
    f.k.advance(30_000);
    assert_eq!(
        eid(f.code(|s| s.order_in(&tx, &set(&f.a, 1)))),
        "tx.expired"
    );
    assert_eq!(f.state(&tx), ("aborted", Some("expired")));
}

#[test]
fn a_transaction_belongs_to_its_account_and_module() {
    let f = f();
    let tx = f.begin(json!({}));
    let p = f.k.person("p");
    // the same account as a client, and another account of the module
    let none = json!({});
    assert_eq!(eid(f.k.end_transaction(&f.me, &tx, &none)), "tx.not_found");
    assert_eq!(eid(f.k.transaction(&f.me, &tx)), "tx.not_found");
    let r = f.k.module_code(&p, |c, _| c.rollback_transaction(&tx));
    assert_eq!(eid(r), "tx.not_found");
    let r = f.k.module_code(&p, |c, _| c.order_in(&tx, &set(&f.a, 1)));
    assert_eq!(eid(r), "tx.not_found");
    let mine = f.k.module_code(&p, |c, _| c.transactions(&none)).unwrap();
    assert_eq!(mine["items"], json!([]));
    assert_eq!(f.state(&tx).0, "open");
}

#[test]
fn a_client_writes_in_a_transaction_with_its_own_rights() {
    let f = f();
    let (p, q) = (f.k.person("p"), f.k.person("q"));
    f.k.assign("tasks:worker", &p, "flotte");
    let begin = |who: &str| id(&f.k.begin_transaction(who, &json!({})).unwrap());
    let ops = json!([{ "op": "attach", "id": f.a, "type": "tasks:Task", "values": { "subject": "s", "status": "open" } }]);
    let (mine, theirs) = (begin(&p), begin(&q));
    let order = |tx: &str| json!({ "transaction": tx, "ops": ops });
    f.k.w.borrow_mut().busy_rows.clear();
    assert_eq!(eid(f.k.order(&q, &order(&theirs))), "object.not_found");
    assert_eq!(f.state(&theirs), ("aborted", Some("rejected")));
    // p may not read the fleet itself, so not attach to it either
    assert_eq!(eid(f.k.order(&p, &order(&mine))), "object.not_found");
    f.k.assign("flotte:viewer", &p, "flotte");
    let mine = begin(&p);
    f.k.order(&p, &order(&mine)).unwrap();
    assert!(!f.k.w.borrow().is(&f.a, crate::TASK));
    f.k.end_transaction(&p, &mine, &json!({})).unwrap();
    assert!(f.k.w.borrow().is(&f.a, crate::TASK));
}

#[test]
fn locks_of_a_transaction() {
    let f = f();
    let (one, two) = (f.begin(json!({})), f.begin(json!({})));
    let lock = |tx: &str, ids: &[&String], mode: &str| {
        f.code(|s| s.transaction_lock(tx, &json!({ "objects": ids, "mode": mode })))
    };
    let r = lock(&one, &[&f.a, &f.b], "read").unwrap();
    assert_eq!(
        (&r["mode"], &r["objects"]),
        (&json!("read"), &json!([f.a, f.b]))
    );
    lock(&two, &[&f.a], "read").unwrap();
    // all or none, refused at once; no error ends the transaction
    let r = lock(&two, &[&f.c, &f.b], "write");
    assert_eq!(
        (param(&r, "id"), param(&r, "mode")),
        (json!(f.b), json!("read"))
    );
    assert_eq!(eid(r), "lock.held");
    lock(&one, &[&f.c], "write").unwrap();
    assert_eq!(eid(lock(&two, &[&f.c], "read")), "lock.held");
    // a read lock stops every writer but its transaction
    assert_eq!(eid(f.code(|s| s.order(&set(&f.b, 1)))), "lock.held");
    f.code(|s| s.order_in(&one, &set(&f.b, 1))).unwrap();
    assert_eq!(
        eid(lock(&two, &[&f.b], "read")),
        "lock.held",
        "written: a write lock now"
    );
    // two readers: neither writes
    assert_eq!(
        eid(f.code(|s| s.order_in(&one, &set(&f.a, 1)))),
        "lock.held"
    );
    for (r, id) in [
        (lock(&two, &[], "write"), "lock.objects"),
        (lock(&two, &[&f.a], "all"), "lock.bad_mode"),
        (
            lock(&two, &[&"no id".to_string()], "read"),
            "tx.bad_request",
        ),
        (
            f.code(|s| s.transaction_lock(&two, &json!({ "filter": "@flotte:wipes" }))),
            "tx.unsupported",
        ),
        (lock(&two, &[&f.me], "write"), "rights.denied"),
    ] {
        assert_eq!(eid(r), id);
    }
    assert_eq!((f.state(&one).0, f.state(&two).0), ("open", "open"));
    // the lock of a transaction is no lock of the lock routes
    let lease = f.k.w.borrow().txs[&one].lease();
    assert_eq!(eid(f.k.refresh_lock(&f.me, &lease, 60)), "tx.unsupported");
}

#[test]
fn what_a_transaction_links_to_stays_until_its_end() {
    let f = f();
    let d = f.k.drone_account("d");
    let (tx, other) = (f.begin(json!({})), f.begin(json!({})));
    let bind = |fleet: &str, to: &str| json!([{ "op": "link", "reference": "flotte:Agent.fleet", "from": fleet, "to": to }]);
    // an agent made in the transaction in the fleet b
    let make = json!([{ "op": "create", "ref": "x", "room": "flotte", "types": { "flotte:Agent": { "name": "x" } } },
        { "op": "link", "reference": "flotte:Agent.fleet", "from": "x", "to": f.b }]);
    let made = f.code(|s| s.order_in(&tx, &make)).unwrap()["x"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(!f.k.w.borrow().objs.contains_key(&made));
    let delete = |id: &str| json!([{ "op": "delete", "id": id }]);
    let r = f.code(|s| s.order(&delete(&f.b)));
    assert_eq!(param(&r, "mode"), "delete");
    assert_eq!(eid(r), "lock.held");
    // others still write it
    f.code(|s| s.order(&set(&f.b, 3))).unwrap();
    // nobody links to what another transaction deletes
    f.code(|s| s.order_in(&other, &delete(&f.c))).unwrap();
    f.code(|s| s.end_transaction(&tx, &json!({}))).unwrap();
    assert_eq!(
        f.k.w.borrow().targets(&made, "fleet"),
        std::slice::from_ref(&f.b)
    );
    let more = json!([{ "op": "unlink", "id": made, "end": "fleet" }]);
    let r = f.code(|s| {
        s.order(&more)?;
        s.order(&bind(&made, &f.c))
    });
    assert_eq!(eid(r), "lock.held");
    f.code(|s| s.end_transaction(&other, &json!({}))).unwrap();
    let w = f.k.w.borrow();
    assert!(!w.objs.contains_key(&f.c) && w.objs.contains_key(&d));
}

#[test]
fn the_end_state_counts_not_the_orders_before() {
    let f = f();
    let tx = f.begin(json!({}));
    let agent = json!([{ "op": "create", "ref": "x", "room": "flotte", "types": { "flotte:Agent": { "name": "x" } } }]);
    // an agent without its fleet: no error before the end
    f.code(|s| s.order_in(&tx, &agent)).unwrap();
    assert_eq!(
        eid(f.code(|s| s.end_transaction(&tx, &json!({})))),
        "integrity.violated"
    );
    assert_eq!(f.state(&tx).0, "aborted");
}

#[test]
fn malformed_requests_leave_the_transaction_open() {
    let f = f();
    let tx = f.begin(json!({}));
    let ops = set(&f.a, 1);
    for (r, id) in [
        (
            f.code(|s| s.begin_transaction(&json!([]))),
            "tx.bad_request",
        ),
        (
            f.code(|s| s.begin_transaction(&json!({ "ttl": "x" }))),
            "tx.bad_request",
        ),
        (
            f.code(|s| s.begin_transaction(&json!({ "ttl": 0 }))),
            "tx.bad_ttl",
        ),
        (
            f.code(|s| s.begin_transaction(&json!({ "ttl": 3601 }))),
            "tx.bad_ttl",
        ),
        (
            f.code(|s| s.begin_transaction(&json!({ "expect": { "x": 1 } }))),
            "order.bad_expect",
        ),
        (f.code(|s| s.order_in("x", &ops)), "tx.bad_id"),
        (f.code(|s| s.order_in(&f.a, &ops)), "tx.not_found"),
        (f.code(|s| s.order_in(&tx, &json!([]))), "order.empty"),
        (
            f.code(|s| s.order_in(&tx, &json!({ "ops": 1 }))),
            "order.bad_ops",
        ),
        (
            f.code(|s| s.order_in(&tx, &json!([{ "op": "create", "ref": "conflicts" }]))),
            "order.bad_local",
        ),
        (f.code(|s| s.end_transaction("x", &json!({}))), "tx.bad_id"),
        (
            f.code(|s| s.end_transaction(&tx, &json!({ "dry_run": 1 }))),
            "tx.bad_request",
        ),
        (f.code(|s| s.rollback_transaction(&f.a)), "tx.not_found"),
    ] {
        assert_eq!(eid(r), id);
    }
    assert_eq!(f.state(&tx).0, "open");
    // a handle that only reads lists transactions, nothing else
    let r = f.k.module_code(&f.me, |_, s| {
        let s = Handle {
            w: s.w,
            me: s.me.clone(),
            read_only: true,
        };
        for r in [
            s.begin_transaction(&json!({})),
            s.order_in(&tx, &ops),
            s.end_transaction(&tx, &json!({})),
            s.rollback_transaction(&tx),
            s.transaction_lock(&tx, &json!({ "objects": [f.a] })),
        ] {
            assert_eq!(eid(r), "module.read_only");
        }
        s.transactions(&json!({}))
    });
    assert_eq!(r.unwrap()["items"][0]["id"], json!(tx));
}

#[test]
fn a_run_past_its_time_leaves_its_transaction_open() {
    let f = f();
    f.k.w.borrow_mut().side_delay = 4_000;
    let from = f.k.now();
    let r = f.code(|s| {
        let tx = id(&s.begin_transaction(&json!({ "ttl": 30 }))?);
        s.order_in(&tx, &set(&f.a, 1))?;
        s.order_in(&tx, &set(&f.b, 1))?;
        // 12 s are over: the kernel stops the code
        s.end_transaction(&tx, &json!({}))
    });
    let e = r.unwrap_err();
    assert_eq!(error_id(&e), "module.timeout");
    let e: Value = serde_json::from_str(&e).unwrap();
    assert_eq!(e["status"], json!(400), "as the kernel answers it");
    f.k.w.borrow_mut().side_delay = 0;
    let open = f
        .code(|s| s.transactions(&json!({ "state": "open" })))
        .unwrap();
    assert_eq!(open["items"][0]["objects"], 2);
    assert_eq!((f.max(&f.a), f.k.now() - from), (Value::Null, 12_000));
}

#[test]
fn a_race_shows_at_the_end_of_the_transaction() {
    let f = f();
    let tx = f.begin(json!({}));
    f.k.w.borrow_mut().race = Some(f.b.clone());
    let r = f.code(|s| {
        let seen = json!({ "ops": set(&f.a, 1), "expectVersions": { f.b.clone(): 1 } });
        s.order_in(&tx, &seen)?;
        s.end_transaction(&tx, &json!({}))
    });
    assert_eq!(eid(r), "version.changed");
}

#[test]
fn an_expired_work_lock_is_counted_once_no_transaction_holds_the_object() {
    let f = f();
    let session = {
        let mut w = f.k.w.borrow_mut();
        let room = w.flotte.clone();
        let agent = w.add(crate::AGENT, json!({ "name": "x" }), &[&room]);
        let s = w.add(crate::SESSION, json!({ "state": "running" }), &[&room]);
        w.link("flotte:Agent.fleet", &agent, &f.a);
        w.link("flotte:Session.agent", &s, &agent);
        let o = w.objs.get_mut(&s).unwrap();
        o.types.push(crate::WIPE_JOB.into());
        o.parts.insert(crate::WIPE_JOB.into(), Map::new());
        // one attempt below the limit: the next one attaches the failure type
        let key = (s.clone(), crate::WIPE_JOB.to_string());
        w.attempts.insert(
            key,
            Attempts {
                count: 4,
                retry_at: 0,
            },
        );
        let expires = w.clock + 10_000;
        let lock = Lock {
            objects: vec![s.clone()],
            holder: "d".into(),
            expires,
            work: Some(crate::WIPE_JOB.into()),
        };
        w.locks.insert("lk".into(), lock);
        s
    };
    let tx = f.begin(json!({ "ttl": 60 }));
    let lock = json!({ "objects": [session] });
    assert_eq!(eid(f.code(|s| s.transaction_lock(&tx, &lock))), "lock.held");
    f.k.advance(10_000);
    f.code(|s| s.transaction_lock(&tx, &lock)).unwrap();
    let settle = || {
        let mut w = f.k.w.borrow_mut();
        w.settle_locks();
        w.is(&session, crate::WIPE_FAILURE)
    };
    assert!(!settle());
    f.k.advance(60_000);
    assert!(settle());
}

/// What the kernel derives tables without versions from is refused in a transaction, made or ended,
/// also with the object that takes it along; outside of one the same order goes through.
#[test]
fn derived_tables_refuse_every_write_in_a_transaction() {
    let f = f();
    let room = f.k.w.borrow().flotte.clone();
    let d = f.k.drone_account("d");
    let asg = f.k.assign("flotte:drone", &d, &room);
    let below =
        f.k.w
            .borrow_mut()
            .add("base:Room", json!({ "name": "x" }), &[&room]);
    let ops = [
        json!({ "op": "delete", "id": asg }),
        json!({ "op": "delete", "id": below }),
        json!({ "op": "create", "ref": "r", "room": room, "types": { "base:Room": { "name": "y" } } }),
    ];
    for op in &ops {
        let r = f.code(|s| {
            let tx = id(&s.begin_transaction(&json!({}))?);
            let r = s.order_in(&tx, &json!([op]));
            assert_eq!(eid(r), "tx.unsupported", "{op}");
            // the transaction is gone with it
            s.end_transaction(&tx, &json!({}))
        });
        assert_eq!(eid(r), "tx.not_open", "{op}");
    }
    for op in &ops {
        f.code(|s| s.order(&json!([op]))).unwrap();
    }
}
