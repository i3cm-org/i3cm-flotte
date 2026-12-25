// SPDX-License-Identifier: Apache-2.0
//! The simulated end of an operation against the rule of the kernel (`docs/developer/modules.md`,
//! "Module code"): a failed write of module code aborts the whole order, caught or not.

use super::*;
use crate::error_id;

/// Two fleets as objects to write, and the module's carrier.
struct F {
    k: Kernel,
    a: String,
    b: String,
    me: String,
}

fn f() -> F {
    let k = Kernel::new();
    let (a, b, me) = {
        let mut w = k.w.borrow_mut();
        let room = w.flotte.clone();
        let mut add = |n: &str| w.add(crate::FLEET, json!({ "name": n }), &[&room]);
        (add("a"), add("b"), w.carrier.clone())
    };
    F { k, a, b, me }
}

fn set(id: &str, n: i64) -> Value {
    json!([{ "op": "update", "id": id, "types": { "flotte:Fleet": { "maxAgents": n } } }])
}

/// An order whose first step is taken and whose second is refused.
fn half(id: &str, n: i64) -> Value {
    let mut ops = set(id, n);
    let gone = json!({ "op": "delete", "id": "gone" });
    ops.as_array_mut().unwrap().push(gone);
    ops
}

impl F {
    /// Runs code of the module as one operation of the carrier.
    fn code(&self, code: impl FnOnce(&Handle) -> Result<Value, String>) -> Result<Value, String> {
        self.k.module_code(&self.me, |_, s| code(s))
    }
    fn max(&self, id: &str) -> Value {
        self.k.w.borrow().attr(id, "maxAgents")
    }
}

fn eid(r: Result<Value, String>) -> String {
    error_id(&r.expect_err("the operation is aborted"))
}

#[test]
fn a_caught_failure_of_an_order_aborts_the_whole_operation() {
    let f = f();
    let before = f.k.dump();
    let r = f.code(|s| {
        s.order(&set(&f.a, 1))?;
        let e = s.order(&half(&f.b, 2)).unwrap_err();
        assert_eq!(error_id(&e), "object.not_found");
        // reads go on: what the failed order did before its error is there until the end
        let b = s.get(&f.b)?;
        assert_eq!(crate::attr(&b, crate::FLEET, "maxAgents"), Some(&json!(2)));
        Ok(json!("done"))
    });
    assert_eq!(eid(r), "object.not_found");
    assert_eq!((f.max(&f.a), f.max(&f.b)), (Value::Null, Value::Null));
    assert_eq!(f.k.dump(), before);
    // the next operation starts anew
    f.code(|s| s.order(&set(&f.a, 3))).unwrap();
    assert_eq!(f.max(&f.a), json!(3));
}

#[test]
fn an_order_refused_before_it_runs_aborts_too() {
    let f = f();
    let stale = json!({ "ops": set(&f.b, 2), "expectVersions": { f.b.as_str(): 99 } });
    let r = f.code(|s| {
        s.order(&set(&f.a, 1))?;
        s.order(&stale).unwrap_err();
        Ok(Value::Null)
    });
    assert_eq!(eid(r), "version.changed");
    assert_eq!(f.max(&f.a), Value::Null);
    // so does a write on a handle that only reads
    let r = f.k.module_code(&f.me, |_, s| {
        s.order(&set(&f.a, 1))?;
        let reads = Handle {
            w: s.w,
            me: s.me.clone(),
            read_only: true,
        };
        reads.order(&set(&f.b, 2)).unwrap_err();
        Ok(Value::Null)
    });
    assert_eq!(eid(r), "module.read_only");
    assert_eq!(f.max(&f.a), Value::Null);
}

#[test]
fn nothing_is_written_after_a_failure_and_the_first_one_counts() {
    let f = f();
    let r = f.code(|s| {
        let first = s.order(&half(&f.a, 1)).unwrap_err();
        for e in [
            s.order(&set(&f.b, 2)).unwrap_err(),
            s.revoke_tokens("nobody").unwrap_err(),
            s.deactivate_account("nobody").unwrap_err(),
        ] {
            assert_eq!(e, first);
        }
        let b = s.get(&f.b)?;
        assert_eq!(crate::attr(&b, crate::FLEET, "maxAgents"), None);
        Ok(Value::Null)
    });
    assert_eq!(eid(r), "object.not_found");
}

#[test]
fn the_caller_gets_the_kernels_error_or_one_of_the_modules_own() {
    let f = f();
    // passed on: as the kernel gave it, whatever the module wrote into it
    let r = f.code(|s| {
        s.order(&half(&f.a, 1)).map_err(|e| {
            let mut v: Value = serde_json::from_str(&e).unwrap();
            v["hint"] = json!("of the module");
            v.to_string()
        })
    });
    let v: Value = serde_json::from_str(&r.unwrap_err()).unwrap();
    assert_eq!(v["error_id"], json!("object.not_found"));
    assert_ne!(v["hint"], json!("of the module"));
    // told in the module's words: the module's error, and nothing stays either
    let r = f.code(|s| {
        s.order(&half(&f.a, 1))
            .map_err(|_| err("flotte.bad_drone", 409))
    });
    assert_eq!(eid(r), "flotte.bad_drone");
    assert_eq!(f.max(&f.a), Value::Null);
}

#[test]
fn the_writing_functions_for_agent_accounts_abort_like_an_order() {
    let f = f();
    type Call<'a> = &'a dyn Fn(&Handle) -> Option<String>;
    let room = f.k.w.borrow().flotte.clone();
    let calls: [Call; 4] = [
        &|s| s.create_agent_account("x", &room).err(),
        &|s| s.issue_redeem_code("nobody", 5).err(),
        &|s| s.revoke_tokens("nobody").err(),
        &|s| s.deactivate_account("nobody").err(),
    ];
    for call in calls {
        let mut first = String::new();
        let r = f.code(|s| {
            s.order(&set(&f.a, 1))?;
            first = error_id(&call(s).expect("refused"));
            Ok(Value::Null)
        });
        assert_eq!(eid(r), first);
        assert_eq!(f.max(&f.a), Value::Null, "{first}");
    }
}

#[test]
fn a_failed_read_aborts_nothing() {
    let f = f();
    f.code(|s| {
        s.order(&set(&f.a, 1))?;
        s.account_info("nobody").unwrap_err();
        s.get("gone").unwrap_err();
        s.text(&f.a, "flotte:screen").unwrap_err();
        s.order(&set(&f.b, 2))
    })
    .unwrap();
    assert_eq!((f.max(&f.a), f.max(&f.b)), (json!(1), json!(2)));
}

#[test]
fn a_request_of_a_transaction_fails_beside_the_open_order() {
    let f = f();
    let none = json!({});
    let begin = |s: &Handle| s.begin_transaction(&none).map(|t| crate::id_of(&t));
    // its errors leave the open order alone
    f.code(|s| {
        s.order(&set(&f.a, 1))?;
        let tx = begin(s)?;
        s.transaction_lock(&tx, &json!({ "objects": ["gone"] }))
            .unwrap_err();
        s.order_in(&tx, &half(&f.b, 2)).unwrap_err();
        s.end_transaction(&tx, &none).unwrap_err();
        s.rollback_transaction("x").unwrap_err();
        Ok(Value::Null)
    })
    .unwrap();
    assert_eq!((f.max(&f.a), f.max(&f.b)), (json!(1), Value::Null));
    // and it does not follow the open order: made valid before or after the failure, it stays
    for (n, late) in [(5, false), (6, true)] {
        let r = f.code(|s| {
            let ended = || {
                let tx = begin(s)?;
                s.order_in(&tx, &set(&f.b, n))?;
                s.end_transaction(&tx, &none)
            };
            if !late {
                ended()?;
            }
            s.order(&half(&f.a, 9)).unwrap_err();
            if late {
                ended()?;
            }
            Ok(Value::Null)
        });
        assert_eq!(eid(r), "object.not_found");
        assert_eq!((f.max(&f.a), f.max(&f.b)), (json!(1), json!(n)));
    }
}
