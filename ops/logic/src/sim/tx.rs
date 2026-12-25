// SPDX-License-Identifier: Apache-2.0
//! Explicit transactions of the simulated tenant, as kernel 0.13 runs them for module code
//! (WIT 0.13.0) and for clients (`/v1/transactions`).
//!
//! What a transaction writes stays pending in it: nobody else sees it, module code that asks its
//! handle does not either, only the hooks of the transaction's own orders do. The end makes all of
//! it valid at once, with one new version for each object. Every call of module code is a side
//! request, a database transaction of its own beside the order of the running operation:
//!
//! - it works on the committed state ([`World::base`]) and does not see what the open order wrote. An
//!   object the open order wrote is refused (`tx.written_in_order`);
//! - what it did stays when the operation fails later: an ended transaction is ended, an open one
//!   stays open;
//! - it waits at most 2 s for a free slot (`server.busy`) and at most 5 s for an object that
//!   another order is writing (`order.retry`).
//!
//! An error in an order of a transaction throws the transaction away, except a passing one
//! ([`TRANSIENT`]); it does not fail the open order. An end that runs into a lock (`order.retry`)
//! leaves the transaction open, to be ended again or rolled back; any other error of the end throws
//! it away. The errors of `transaction-lock` never do. An existing object the transaction wrote carries a write lock of the
//! transaction, an object it only links to a delete lock; the locks hold until the transaction ends
//! or passes its deadline.
//!
//! Not modelled: operations that run inside a transaction (`tx.in_use`), module code inside an end
//! (`tx.nested_end`; an end during which it made a side request throws the transaction away also
//! after `order.retry`), unique values reserved by a transaction (`value.reserved`), the limit of objects
//! (`tx.too_large`).
//!
//! What the kernel keeps in derived tables without versions cannot be written in a transaction
//! (`tx.unsupported`, [`DERIVED`]): rooms, assignments, memberships, tokens and hiding.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value, json};

use super::*;

#[cfg(test)]
mod tests;

/// Seconds until the deadline when `begin` names none, and the most it may name.
pub const TX_TTL_S: i64 = 900;
pub const TX_TTL_MAX_S: i64 = 3600;
/// Open transactions one account has at most, whichever module or client opened them.
pub const TX_MAX_OPEN: usize = 16;
/// Milliseconds a side request waits for a slot, and for an object another order is writing.
pub const SLOT_WAIT_MS: i64 = 2_000;
pub const ROW_WAIT_MS: i64 = 5_000;
/// Errors that refuse one order of a transaction and leave the transaction open.
pub const TRANSIENT: &[&str] = &["lock.held", "value.reserved", "order.retry", "tenant.busy"];

/// The types whose objects no transaction makes, changes or ends, directly or with another object
/// (an account takes its assignments with it, a room those that lie in it). The kernel derives tables
/// without versions from them (`room_anc`, `room_grant`, `person_room`, `token_hash`), and these
/// refuse every write in a transaction, as does `object_hidden`. The other tables of that kind
/// (`module_room`, `module_carrier`, `module_version`, `module_active`) change with an installation
/// only, never by an order.
pub const DERIVED: &[&str] = &[
    "base:Room",
    "base:Assignment",
    "base:GroupMembership",
    "base:Token",
    "base:Invitation",
];

/// Who a transaction belongs to: the account, and the module whose code opened it (none for a
/// client).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Owner {
    pub account: String,
    pub module: Option<String>,
}

impl Owner {
    /// Module code of this module on a handle of `account`.
    pub fn module(account: &str) -> Owner {
        Owner {
            account: account.into(),
            module: Some(crate::NS.into()),
        }
    }
    pub fn client(account: &str) -> Owner {
        Owner {
            account: account.into(),
            module: None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Tx {
    pub id: String,
    pub owner: Owner,
    /// `open`, `committed`, `aborted` or `rolledBack`
    pub state: &'static str,
    /// `rejected` (with `error`) or `expired`, of an aborted one
    pub cause: Option<&'static str>,
    pub error: Option<Value>,
    pub created: i64,
    pub deadline: i64,
    pub ended: Option<i64>,
    pub txn: Option<u64>,
    /// the number of objects it wrote or linked to
    pub objects: usize,
    /// expected versions, checked at the end; the first one named for an object counts
    expect: BTreeMap<String, i64>,
    /// the pending state of what it wrote; `None`: deleted
    writes: BTreeMap<String, Option<Obj>>,
    made: BTreeSet<String>,
    links_made: Vec<Link>,
    links_ended: Vec<Link>,
    /// the references its deletions ended, for the check at its end
    dangling: Vec<Link>,
    /// its locks by object: `write`, `read` or `delete`
    held: BTreeMap<String, &'static str>,
}

impl Tx {
    /// The id of the transaction's lock.
    pub fn lease(&self) -> String {
        format!("tx_{}", self.id.replace('-', ""))
    }

    /// The transaction as the kernel answers it.
    pub fn info(&self) -> Value {
        let mut v = json!({
            "id": self.id, "state": self.state, "owner": self.owner.account,
            "deadline": seconds(self.deadline), "objects": self.objects,
            "created": seconds(self.created), "ended": self.ended.map(seconds),
            "cause": self.cause, "txn": self.txn, "seq": self.txn,
        });
        if let Some(m) = &self.owner.module {
            v["module"] = json!(m);
        }
        if let Some(e) = &self.error {
            v["error"] = e.clone();
        }
        v
    }

    fn end(&mut self, state: &'static str, now: i64) {
        self.state = state;
        self.ended = Some(now);
        self.writes.clear();
        self.made.clear();
        self.links_made.clear();
        self.links_ended.clear();
        self.dangling.clear();
        self.held.clear();
    }

    fn abort(&mut self, e: &str, now: i64) {
        self.end("aborted", now);
        if crate::error_id(e) == "tx.expired" {
            self.cause = Some("expired");
        } else {
            self.cause = Some("rejected");
            let v: Value = serde_json::from_str(e).unwrap_or_default();
            self.error = Some(json!({
                "error_id": v["error_id"], "description": v["description"],
                "params": v.get("params").cloned().unwrap_or_else(|| json!({})),
            }));
        }
    }

    /// Raises the transaction's lock on an object: write over read over delete.
    fn hold(&mut self, id: &str, mode: &'static str) {
        let rank = |m: &str| ["delete", "read", "write"].iter().position(|x| *x == m);
        let now = self.held.entry(id.to_string()).or_insert(mode);
        if rank(mode) > rank(now) {
            *now = mode;
        }
    }
}

/// A lock in force on an object: one taken with `POST /v1/locks`, or a transaction's.
#[derive(Clone, Debug)]
pub struct Held {
    pub lock: String,
    pub holder: String,
    pub mode: &'static str,
    pub expires: i64,
}

/// A time as the kernel answers it for locks and transactions, in whole seconds.
fn seconds(ms: i64) -> String {
    format!("{}Z", &crate::time::iso(ms)[..19])
}

fn is_uuid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, c)| {
            if [8, 13, 18, 23].contains(&i) {
                c == b'-'
            } else {
                c.is_ascii_hexdigit()
            }
        })
}

/// `tx.bad_id` for what is no id.
pub(super) fn parse_id(id: &str) -> Result<(), String> {
    if is_uuid(id) {
        Ok(())
    } else {
        Err(refused("tx.bad_id", 400, json!({ "transaction": id })))
    }
}

/// Every string in `v` that is an object id.
fn ids_in(v: &Value, out: &mut BTreeSet<String>) {
    match v {
        Value::String(s) if is_uuid(s) => {
            out.insert(s.to_lowercase());
        }
        Value::Array(a) => a.iter().for_each(|x| ids_in(x, out)),
        Value::Object(m) => m.values().for_each(|x| ids_in(x, out)),
        _ => {}
    }
}

fn refused(id: &str, status: u16, params: Value) -> String {
    error(id, status, id, "", params)
}

fn bad_request(function: &str, detail: &str) -> String {
    refused(
        "tx.bad_request",
        400,
        json!({ "function": function, "detail": detail }),
    )
}

fn object<'a>(req: &'a Value, function: &str) -> Result<&'a Map<String, Value>, String> {
    req.as_object()
        .ok_or_else(|| bad_request(function, "a JSON object is expected"))
}

/// Expected versions by object id, of the field `key`.
fn expected(
    req: &Map<String, Value>,
    key: &str,
    function: &str,
) -> Result<BTreeMap<String, i64>, String> {
    let Some(v) = req.get(key) else {
        return Ok(BTreeMap::new());
    };
    v.as_object()
        .and_then(|m| {
            m.iter()
                .map(|(k, v)| Some((k.clone(), v.as_i64()?)))
                .collect()
        })
        .ok_or_else(|| bad_request(function, "expected versions are numbers by object id"))
}

fn named_by_id(expect: &BTreeMap<String, i64>) -> Result<(), String> {
    match expect.keys().find(|k| !is_uuid(k)) {
        Some(k) => Err(refused("order.bad_expect", 400, json!({ "id": k }))),
        None => Ok(()),
    }
}

/// The rights of an order's operations, checked in the state the transaction sees.
type Allowed<'a> = &'a dyn Fn(&World, &[Value]) -> Result<(), String>;

impl World {
    /// The state outside the open order.
    fn committed(&self) -> &World {
        self.base.as_deref().unwrap_or(self)
    }

    /// Applies what a side request did, which is committed at once: to the committed state, which a
    /// failed operation goes back to, and to the state the open order goes on with.
    fn both(&mut self, f: impl Fn(&mut World)) {
        f(self);
        let (next, drawn, txn) = (self.next, self.drawn, self.txn);
        if let Some(b) = self.base.as_deref_mut() {
            f(b);
            (b.next, b.drawn, b.txn) = (next, drawn, txn);
        }
    }

    /// The test switch [`World::race`] before an order of a transaction: someone else writes the
    /// object, unless a lock keeps them out.
    pub(super) fn race_outside(&mut self) {
        if let Some(id) = self.race.take()
            && self.lock_on(&id).is_none()
        {
            self.both(|w| {
                if let Some(o) = w.objs.get_mut(&id) {
                    o.version += 1;
                }
            });
        }
    }

    fn put(&mut self, tx: &Tx) {
        self.both(|w| {
            w.txs.insert(tx.id.clone(), tx.clone());
        });
    }

    /// The locks in force on an object, without those of the transaction whose order runs.
    pub fn holds(&self, id: &str) -> Vec<Held> {
        let now = self.now();
        let work = self
            .locks
            .iter()
            .filter(|(_, l)| l.expires > now && l.objects.iter().any(|o| o == id))
            .map(|(lock, l)| Held {
                lock: lock.clone(),
                holder: l.holder.clone(),
                mode: "write",
                expires: l.expires,
            });
        let tx = self
            .txs
            .values()
            .filter(|t| {
                t.state == "open" && t.deadline > now && self.inside.as_ref() != Some(&t.id)
            })
            .filter_map(|t| {
                Some(Held {
                    lock: t.lease(),
                    holder: t.owner.account.clone(),
                    mode: t.held.get(id).copied()?,
                    expires: t.deadline,
                })
            });
        work.chain(tx).collect()
    }

    /// `lock.held` while a lock the running request does not present stands on an object it writes.
    /// Only who reads the object learns who holds it, and only the holder which lock it is.
    pub(super) fn check_lock(&self, account: &str, id: &str) -> Result<(), String> {
        let Some(h) = self
            .holds(id)
            .into_iter()
            .find(|h| h.mode != "delete" && self.presented.as_ref() != Some(&h.lock))
        else {
            return Ok(());
        };
        if account != KERNEL && !self.reads(account, id) {
            return Err(err("rights.denied", 404));
        }
        let mut params =
            json!({ "id": id, "holder": h.holder, "expires": seconds(h.expires), "mode": h.mode });
        if h.holder == account {
            params["lock"] = json!(h.lock);
        }
        Err(error(
            "lock.held",
            409,
            "the object is locked by someone else",
            "wait for the lock to expire or be released, or ask its holder",
            params,
        ))
    }

    /// An object a transaction links to stays until that transaction ends, and one under a delete
    /// lock of someone else until that is released.
    pub(super) fn check_delete_lock(&self, id: &str) -> Result<(), String> {
        let holders: Vec<String> = self
            .holds(id)
            .into_iter()
            .filter(|h| h.mode == "delete")
            .map(|h| h.holder)
            .chain(self.delete_locks.get(id).map(|_| "someone".to_string()))
            .collect();
        if holders.is_empty() {
            return Ok(());
        }
        Err(refused(
            "lock.held",
            409,
            json!({ "holders": holders, "mode": "delete" }),
        ))
    }

    /// A link to an object that another open transaction deletes is refused.
    pub(super) fn check_link_target(&self, id: &str) -> Result<(), String> {
        let now = self.now();
        let gone = self.txs.values().find(|t| {
            t.state == "open"
                && t.deadline > now
                && self.inside.as_ref() != Some(&t.id)
                && matches!(t.writes.get(id), Some(None))
        });
        match gone {
            Some(t) => Err(refused(
                "lock.held",
                409,
                json!({ "id": id, "holder": t.owner.account, "expires": seconds(t.deadline), "mode": "write" }),
            )),
            None => Ok(()),
        }
    }

    /// What every side request of module code starts with: the time it takes, and a free slot.
    fn side(&self, who: &Owner) -> Result<(), String> {
        if who.module.is_none() {
            return Ok(());
        }
        // code past its deadline makes no call any more
        if self.lag.get() > OP_LIMIT_MS {
            return Err(err("module.timeout", 400));
        }
        self.slow(self.side_delay);
        if self.no_slot {
            self.slow(SLOT_WAIT_MS);
            return Err(refused("server.busy", 409, json!({})));
        }
        Ok(())
    }

    /// Waits for the rows of objects, as far as another order is writing one of them.
    fn rows<'a>(
        &self,
        who: &Owner,
        ids: impl IntoIterator<Item = &'a String>,
    ) -> Result<(), String> {
        self.wait(who, ids.into_iter().any(|id| self.busy_rows.contains(id)))
    }

    /// `order.retry` after the wait for a row, if one is `busy`.
    fn wait(&self, who: &Owner, busy: bool) -> Result<(), String> {
        if busy {
            if who.module.is_some() {
                self.slow(ROW_WAIT_MS);
            }
            return Err(refused("order.retry", 409, json!({})));
        }
        Ok(())
    }

    /// `tx.written_in_order` for an object the open order created or changed.
    fn refuse_written<'a>(&self, ids: impl IntoIterator<Item = &'a String>) -> Result<(), String> {
        if self.base.is_none() {
            return Ok(());
        }
        match ids.into_iter().find(|id| self.touched.contains(*id)) {
            Some(id) => Err(refused("tx.written_in_order", 409, json!({ "id": id }))),
            None => Ok(()),
        }
    }

    /// The transaction of its owner; to anyone else it does not exist.
    fn owned(&self, who: &Owner, id: &str) -> Result<Tx, String> {
        self.txs
            .get(id)
            .filter(|t| t.owner == *who)
            .cloned()
            .ok_or_else(|| err("tx.not_found", 404))
    }

    /// The transaction as its owner goes on with it: open and before its deadline. One past its
    /// deadline is thrown away here.
    fn owned_open(&mut self, who: &Owner, id: &str) -> Result<Tx, String> {
        let mut t = self.owned(who, id)?;
        if t.state != "open" {
            return Err(refused("tx.not_open", 409, json!({ "state": t.state })));
        }
        if t.deadline <= self.now() {
            let e = err("tx.expired", 409);
            t.abort(&e, self.now());
            self.put(&t);
            return Err(e);
        }
        Ok(t)
    }

    /// The committed state with the pending work of a transaction, as its orders see it.
    fn inside(&self, t: &Tx) -> World {
        let mut w = self.committed().clone();
        w.base = None;
        w.presented = None;
        w.request = self.request.clone();
        w.lag = self.lag.clone();
        (w.next, w.drawn) = (self.next, self.drawn);
        w.inside = Some(t.id.clone());
        for (id, o) in &t.writes {
            match o {
                Some(o) => w.objs.insert(id.clone(), o.clone()),
                None => w.objs.remove(id).and_then(|o| w.gone.insert(id.clone(), o)),
            };
        }
        w.links.retain(|l| !t.links_ended.contains(l));
        w.links.extend(t.links_made.iter().cloned());
        w.dangling = t.dangling.clone();
        w
    }

    pub(super) fn tx_begin(&mut self, who: &Owner, req: &Value) -> Result<Value, String> {
        const F: &str = "begin-transaction";
        if let Some((id, part, set)) = self.meanwhile.take() {
            let set = set.as_object().cloned().unwrap_or_default();
            self.both(|w| {
                let Some(o) = w.objs.get_mut(&id) else {
                    return;
                };
                let own = o.types[0] == part;
                if let Some(p) = if own {
                    Some(&mut o.attrs)
                } else {
                    o.parts.get_mut(part)
                } {
                    p.extend(set.clone());
                    o.version += 1;
                }
            });
        }
        if let Some((id, moved)) = self.vanish.take() {
            self.both(|w| {
                w.unseen.insert(id.clone());
                let root = w.root.clone();
                if let Some(o) = w.objs.get_mut(&id).filter(|_| moved) {
                    o.rooms = vec![root];
                }
            });
        }
        if let Some(e) = self.refuse_begin.as_ref().filter(|_| who.module.is_some()) {
            return Err(err(e, 500));
        }
        let r = object(req, F)?;
        let ttl = match r.get("ttl") {
            None | Some(Value::Null) => TX_TTL_S,
            Some(v) => v
                .as_i64()
                .ok_or_else(|| bad_request(F, "ttl is a number of seconds"))?,
        };
        let expect = expected(r, "expect", F)?;
        self.side(who)?;
        named_by_id(&expect)?;
        if !(1..=TX_TTL_MAX_S).contains(&ttl) {
            return Err(refused(
                "tx.bad_ttl",
                400,
                json!({ "min": 1, "max": TX_TTL_MAX_S }),
            ));
        }
        let now = self.now();
        let open = self
            .txs
            .values()
            .filter(|t| t.owner.account == who.account && t.state == "open" && t.deadline > now)
            .count();
        if open >= TX_MAX_OPEN {
            return Err(refused("tx.too_many", 409, json!({ "max": TX_MAX_OPEN })));
        }
        let t = Tx {
            id: self.id(),
            owner: who.clone(),
            state: "open",
            cause: None,
            error: None,
            created: now,
            deadline: now + ttl * 1000,
            ended: None,
            txn: None,
            objects: 0,
            expect,
            writes: BTreeMap::new(),
            made: BTreeSet::new(),
            links_made: Vec::new(),
            links_ended: Vec::new(),
            dangling: Vec::new(),
            held: BTreeMap::new(),
        };
        self.put(&t);
        Ok(t.info())
    }

    /// An order as a request of a transaction: `{"transaction", "ops", "expectVersions"}`.
    pub(super) fn tx_order(
        &mut self,
        who: &Owner,
        order: &Value,
        allowed: Allowed,
    ) -> Result<Value, String> {
        self.both(|w| w.orders.push((who.account.clone(), order.clone())));
        let ops = order
            .get("ops")
            .and_then(Value::as_array)
            .cloned()
            .ok_or_else(|| err("order.bad_ops", 400))?;
        let expect = match order.get("expectVersions") {
            None => BTreeMap::new(),
            Some(_) => expected(order.as_object().unwrap(), "expectVersions", "order")
                .map_err(|_| err("order.bad_expect", 400))?,
        };
        named_by_id(&expect)?;
        let id = order["transaction"].as_str().unwrap_or_default();
        parse_id(id)?;
        if ops.iter().any(|op| op["ref"] == "conflicts") {
            return Err(refused(
                "order.bad_local",
                400,
                json!({ "local": "conflicts" }),
            ));
        }
        if ops.is_empty() {
            return Err(err("order.empty", 400));
        }
        let mut named = BTreeSet::new();
        ids_in(&json!(ops), &mut named);
        self.refuse_written(&named)?;
        self.side(who)?;
        let mut t = self.owned(who, id)?;
        let r = self.tx_order_in(&mut t, &ops, &expect, &named, allowed);
        match &r {
            Ok(_) => self.put(&t),
            Err(e) => {
                let eid = crate::error_id(e);
                if eid != "tx.not_open" && !TRANSIENT.contains(&eid.as_str()) {
                    let mut t = self.owned(who, id)?;
                    t.abort(e, self.now());
                    self.put(&t);
                }
            }
        }
        r
    }

    fn tx_order_in(
        &mut self,
        t: &mut Tx,
        ops: &[Value],
        expect: &BTreeMap<String, i64>,
        named: &BTreeSet<String>,
        allowed: Allowed,
    ) -> Result<Value, String> {
        if t.state != "open" {
            return Err(refused("tx.not_open", 409, json!({ "state": t.state })));
        }
        if t.deadline <= self.now() {
            return Err(err("tx.expired", 409));
        }
        for (id, v) in expect {
            t.expect.entry(id.clone()).or_insert(*v);
        }
        let mut w = self.inside(t);
        allowed(&w, ops)?;
        self.rows(&t.owner, named)?;
        let mut answer = w.apply(&t.owner.account, &json!(ops))?;
        let base = self.committed();
        let gone = base.objs.keys().filter(|id| !w.objs.contains_key(*id));
        let written: BTreeSet<String> = w.touched.iter().chain(gone).cloned().collect();
        let derived = |id: &String| {
            [w.objs.get(id), base.objs.get(id)]
                .into_iter()
                .flatten()
                .find_map(|o| o.types.iter().find(|t| DERIVED.contains(&t.as_str())))
        };
        let hides = ["hide", "unhide"];
        let hides = ops
            .iter()
            .find_map(|op| hides.iter().find(|k| op["op"] == **k));
        let what = hides.map(|k| k.to_string());
        if let Some(t) = what.or_else(|| written.iter().find_map(derived).cloned()) {
            return Err(refused("tx.unsupported", 400, json!({ "detail": t })));
        }
        for id in written {
            let there = base.objs.contains_key(&id);
            match w.objs.get(&id) {
                None if !there => {
                    // made and deleted in the transaction: nothing of it is left
                    t.writes.remove(&id);
                    t.made.remove(&id);
                    continue;
                }
                o => t.writes.insert(id.clone(), o.cloned()),
            };
            if there {
                t.hold(&id, "write");
            } else {
                t.made.insert(id);
            }
        }
        let (before, after): (BTreeSet<&Link>, BTreeSet<&Link>) =
            (base.links.iter().collect(), w.links.iter().collect());
        t.links_made = after.difference(&before).map(|l| (*l).clone()).collect();
        t.links_ended = before.difference(&after).map(|l| (*l).clone()).collect();
        t.dangling = w.dangling.clone();
        for l in t.links_made.clone() {
            if !t.made.contains(&l.to) {
                t.hold(&l.to, "delete");
            }
        }
        t.objects = t
            .held
            .keys()
            .chain(&t.made)
            .filter(|id| t.writes.contains_key(*id) || t.links_made.iter().any(|l| l.to == **id))
            .count();
        (self.next, self.drawn) = (w.next, w.drawn);
        self.both(|b| b.refuse_grant = w.refuse_grant.clone());
        answer["conflicts"] = json!([]);
        Ok(answer)
    }

    /// Ends a transaction: `{"expect", "dry_run"}`. Once begun, the end leads to `committed` or
    /// `aborted`, or back to `open` when it ran into a lock: then nothing of it happened, its
    /// `expect` is forgotten, and the deadline stays.
    pub(super) fn tx_end(&mut self, who: &Owner, id: &str, req: &Value) -> Result<Value, String> {
        const F: &str = "end-transaction";
        let r = object(req, F)?;
        let expect = expected(r, "expect", F)?;
        let dry = match r.get("dry_run") {
            None => false,
            Some(v) => v
                .as_bool()
                .ok_or_else(|| bad_request(F, "dry_run is true or false"))?,
        };
        if let Some(t) = self.txs.get(id) {
            self.refuse_written(t.writes.keys().chain(t.held.keys()))?;
        }
        self.side(who)?;
        named_by_id(&expect)?;
        let mut t = self.owned_open(who, id)?;
        for (id, v) in expect {
            t.expect.entry(id).or_insert(v);
        }
        let r = self.tx_end_checks(&t);
        if dry {
            return r.map(|()| self.tx_result(&t, 0, true));
        }
        let now = self.now();
        if let Err(e) = r {
            if crate::error_id(&e) != "order.retry" {
                t.abort(&e, now);
                self.put(&t);
            }
            return Err(e);
        }
        self.txn += 1;
        let answer = self.tx_result(&t, self.txn, false);
        self.both(|w| w.merge(&t));
        t.txn = Some(self.txn);
        t.end("committed", now);
        self.put(&t);
        Ok(answer)
    }

    /// The existing objects an end locks before it checks anything: what the transaction wrote, both
    /// ends of the links it makes or ends, and the objects of its expected versions.
    fn end_locks<'a>(&self, t: &'a Tx) -> BTreeSet<&'a String> {
        let links = t.links_made.iter().chain(&t.links_ended);
        t.writes
            .keys()
            .chain(links.flat_map(|l| [&l.from, &l.to]))
            .chain(t.expect.keys())
            .filter(|id| !t.made.contains(*id))
            .collect()
    }

    fn tx_end_checks(&self, t: &Tx) -> Result<(), String> {
        let base = self.committed();
        let busy = |id: &&String| self.busy_rows.contains(*id) || self.busy_ends.contains(*id);
        self.wait(&t.owner, self.end_locks(t).iter().any(busy))?;
        let changed: Vec<Value> = t
            .expect
            .iter()
            .filter_map(|(id, v)| {
                let now = base.objs.get(id).map_or(-1, |o| o.version as i64);
                (now != *v).then(|| json!({ "id": id, "expected": v, "current": now }))
            })
            .collect();
        if let Some(first) = changed.first() {
            if changed
                .iter()
                .any(|c| !base.reads(&t.owner.account, c["id"].as_str().unwrap()))
            {
                return Err(err("rights.denied", 404));
            }
            return Err(refused(
                "version.changed",
                409,
                json!({
                    "id": first["id"], "expected": first["expected"].to_string(),
                    "current": first["current"].to_string(), "objects": changed,
                }),
            ));
        }
        if let Some((id, e)) = self
            .refuse_end
            .iter()
            .find(|(id, _)| t.writes.contains_key(*id))
        {
            return Err(refused(e, 422, json!({ "id": id })));
        }
        self.inside(t).end_state(Some(&t.owner.account))
    }

    /// The result of an end, in the form of an order's result.
    fn tx_result(&self, t: &Tx, txn: u64, dry: bool) -> Value {
        let (mut updated, mut deleted) = (Vec::new(), Vec::new());
        for (id, o) in t.writes.iter().filter(|(id, _)| !t.made.contains(*id)) {
            if o.is_some() {
                updated.push(id);
            } else {
                deleted.push(id);
            }
        }
        json!({
            "txn": txn, "dry_run": dry, "created": {}, "links": [],
            "_written": { "created": t.made, "updated": updated, "deleted": deleted },
        })
    }

    /// Makes the pending work of a transaction valid: one new version for each object, its filter
    /// events, and the end of the locks on what it deleted. The open order goes on as it was.
    fn merge(&mut self, t: &Tx) {
        let touched = std::mem::take(&mut self.touched);
        let before = std::mem::take(&mut self.before);
        let local = std::mem::take(&mut self.local);
        let dangling = std::mem::take(&mut self.dangling);
        for id in t.writes.keys() {
            self.touch(id);
        }
        for (id, o) in &t.writes {
            match o {
                Some(o) => {
                    let mut o = o.clone();
                    if let Some(old) = self.objs.get(id) {
                        o.version = old.version;
                    }
                    self.attempts
                        .retain(|(x, part), _| x != id || o.carries(part));
                    self.objs.insert(id.clone(), o);
                }
                None => {
                    self.objs.remove(id);
                    self.attempts.retain(|(x, _), _| x != id);
                    for l in self.locks.values_mut() {
                        l.objects.retain(|x| x != id);
                    }
                }
            }
        }
        self.locks.retain(|_, l| !l.objects.is_empty());
        self.links.retain(|l| {
            !t.links_ended.contains(l)
                && self.objs.contains_key(&l.from)
                && self.objs.contains_key(&l.to)
        });
        self.links.extend(t.links_made.iter().cloned());
        self.commit();
        self.touched = touched;
        self.before = before;
        self.local = local;
        self.dangling = dangling;
    }

    pub(super) fn tx_rollback(&mut self, who: &Owner, id: &str) -> Result<Value, String> {
        if let Some(t) = self.txs.get(id) {
            self.refuse_written(t.writes.keys().chain(t.held.keys()))?;
        }
        self.side(who)?;
        let mut t = self.owned_open(who, id)?;
        t.end("rolledBack", self.now());
        self.put(&t);
        Ok(t.info())
    }

    /// Locks objects for a transaction, all or none: `{"objects", "mode"}`. What another holds is
    /// refused at once; no error ends the transaction.
    pub(super) fn tx_lock(&mut self, who: &Owner, id: &str, req: &Value) -> Result<Value, String> {
        const F: &str = "transaction-lock";
        let r = object(req, F)?;
        let objects: Vec<String> = match r.get("objects") {
            None => Vec::new(),
            Some(v) => v
                .as_array()
                .and_then(|a| {
                    a.iter()
                        .map(|x| x.as_str().filter(|s| is_uuid(s)).map(String::from))
                        .collect()
                })
                .ok_or_else(|| bad_request(F, "objects are ids"))?,
        };
        self.tx_locks.push(objects.clone());
        self.refuse_written(&objects)?;
        self.side(who)?;
        let mut t = self.owned_open(who, id)?;
        if r.get("filter").is_some_and(|f| !f.is_null()) {
            return Err(refused(
                "tx.unsupported",
                400,
                json!({ "detail": "lock by filter" }),
            ));
        }
        let mode = match r.get("mode").and_then(Value::as_str).unwrap_or("write") {
            "write" => "write",
            "read" => "read",
            "delete" => "delete",
            _ => return Err(err("lock.bad_mode", 400)),
        };
        if objects.is_empty() || objects.len() > 100 {
            return Err(refused("lock.objects", 400, json!({ "max": "100" })));
        }
        let mut w = self.inside(&t);
        // a lock is taken on the valid objects: one the transaction made is not there yet
        w.objs.retain(|id, _| !t.made.contains(id));
        if let Some(id) = objects
            .iter()
            .find(|id| !w.may_lock(&who.account, id, mode))
        {
            let e = if self.lock_not_found && !w.reads(&who.account, id) {
                "object.not_found"
            } else {
                "rights.denied"
            };
            return Err(refused(e, 404, json!({ "id": id })));
        }
        self.rows(who, &objects)?;
        let conflict = objects.iter().find_map(|id| {
            let h = w.holds(id).into_iter().find(|h| {
                mode != "delete" && h.mode != "delete" && (mode == "write" || h.mode == "write")
            })?;
            Some((id, h))
        });
        if let Some((id, h)) = conflict {
            return Err(refused(
                "lock.held",
                409,
                json!({ "id": id, "holder": h.holder, "expires": seconds(h.expires), "mode": h.mode }),
            ));
        }
        for id in &objects {
            t.hold(id, mode);
        }
        self.put(&t);
        let all = objects.iter().all(|id| t.held[id] == "write");
        Ok(json!({
            "lock": t.lease(), "mode": if all { "write" } else { "read" },
            "objects": objects, "expires": seconds(t.deadline),
        }))
    }

    /// Whether an account may lock an object: for deleting who reads it; otherwise who writes one
    /// of its types, or reads it and may attach a type to it.
    fn may_lock(&self, account: &str, id: &str, mode: &str) -> bool {
        let Some(o) = self.objs.get(id) else {
            return false;
        };
        let has = |art: &str, t: &str| {
            if account == self.carrier {
                o.rooms.iter().any(|r| self.carrier_may(art, t, r))
            } else {
                self.right(account, art, t, &o.rooms)
            }
        };
        let reads = self.reads(account, id);
        if mode == "delete" {
            return reads;
        }
        let parts = SESSION_PARTS
            .iter()
            .filter(|_| o.types[0] == crate::SESSION)
            .map(|(t, _)| *t)
            .chain([crate::TASK]);
        o.types.iter().any(|t| has("write", t))
            || (reads && parts.into_iter().any(|t| !o.carries(t) && has("create", t)))
    }

    /// The transactions of an account and module, newest first: `{"state"}`. One past its deadline
    /// is listed as `open` until someone uses it or the kernel sweeps.
    pub(super) fn tx_list(&self, who: &Owner, req: &Value) -> Result<Value, String> {
        let r = object(req, "transactions")?;
        let state = r.get("state").and_then(Value::as_str);
        self.side(who)?;
        if self.refuse_list {
            return Err(err("tx.broken", 500));
        }
        let mut found: Vec<&Tx> = self
            .txs
            .values()
            .filter(|t| t.owner == *who && state.is_none_or(|s| s == t.state))
            .collect();
        found.sort_by_key(|t| std::cmp::Reverse((t.created, t.id.clone())));
        Ok(json!({ "items": found.iter().map(|t| t.info()).collect::<Vec<_>>() }))
    }

    /// The kernel's round of every minute: open transactions past their deadline are thrown away;
    /// how many.
    pub fn sweep_transactions(&mut self) -> usize {
        let now = self.now();
        let mut n = 0;
        for t in self
            .txs
            .values_mut()
            .filter(|t| t.state == "open" && t.deadline <= now)
        {
            t.abort(&err("tx.expired", 409), now);
            n += 1;
        }
        n
    }
}

/// The kernel's transaction routes for a client (a test account, a script, an administrator).
impl Kernel {
    /// `POST /v1/transactions`.
    pub fn begin_transaction(&self, caller: &str, req: &Value) -> Result<Value, String> {
        self.w.borrow_mut().tx_begin(&Owner::client(caller), req)
    }

    /// `GET /v1/transactions`.
    pub fn transactions(&self, caller: &str, req: &Value) -> Result<Value, String> {
        self.w.borrow().tx_list(&Owner::client(caller), req)
    }

    /// `GET /v1/transactions/{id}`.
    pub fn transaction(&self, caller: &str, id: &str) -> Result<Value, String> {
        self.w
            .borrow()
            .owned(&Owner::client(caller), id)
            .map(|t| t.info())
    }

    /// `POST /v1/transactions/{id}/locks`.
    pub fn transaction_lock(&self, caller: &str, id: &str, req: &Value) -> Result<Value, String> {
        self.w.borrow_mut().tx_lock(&Owner::client(caller), id, req)
    }

    /// `POST /v1/transactions/{id}/end`.
    pub fn end_transaction(&self, caller: &str, id: &str, req: &Value) -> Result<Value, String> {
        self.w.borrow_mut().tx_end(&Owner::client(caller), id, req)
    }

    /// `POST /v1/transactions/{id}/rollback`.
    pub fn rollback_transaction(&self, caller: &str, id: &str) -> Result<Value, String> {
        self.w.borrow_mut().tx_rollback(&Owner::client(caller), id)
    }
}

/// Test control: a transaction of the module's carrier that holds objects, as a run of the module
/// beside the test does.
impl Kernel {
    pub fn hold(&self, objects: &[String], ttl_s: i64) -> Result<Value, String> {
        let mut w = self.w.borrow_mut();
        let who = Owner::module(&w.carrier.clone());
        let t = w.tx_begin(&who, &json!({ "ttl": ttl_s }))?;
        let id = t["id"].as_str().unwrap_or_default().to_string();
        if let Err(e) = w.tx_lock(&who, &id, &json!({ "objects": objects })) {
            w.tx_rollback(&who, &id)?;
            return Err(e);
        }
        Ok(t)
    }
}
