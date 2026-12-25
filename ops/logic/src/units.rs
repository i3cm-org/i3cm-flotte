// SPDX-License-Identifier: Apache-2.0
//! What a schedule writes, one unit after the other, each in a transaction of its own.
//!
//! A unit is an object, or a few that change together. A run reads and plans first, without a
//! transaction. Then, for each unit that waits for a write: begin, one lock on all its objects,
//! read them again, plan again, order, end. So whatever keeps one unit from being written, a lock
//! someone else holds or a hook that refuses, costs that unit alone, and the run goes on with the
//! next. The open order of the run stays empty: nothing here writes outside a transaction.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value, json};

use crate::{Host, denied, error, error_id, time};

// The times of a run, from its start. The kernel ends a run after ten seconds, and a call that
// meets a row another order is writing waits five seconds for it.

/// Single reads that decide what to write begin before this. The lists are read to their end.
pub const READ_END_MS: i64 = 2_000;
/// A unit begins before this: after a wait of five seconds 1.5 s are left for it.
pub const UNIT_START_MS: i64 = 3_500;

/// The first note about failed units (`scheduleErrors`) begins before this,
pub const NOTE_LAST_MS: i64 = 4_700;
/// a second one before this.
pub const NOTE_START_MS: i64 = 4_500;

/// How long a unit's transaction lives at most, should its run be cut off.
const TTL_S: i64 = 30;
/// An open transaction of a run is at most this old; an older one was left behind.
const LEFT_BEHIND_MS: i64 = 15_000;

/// What a schedule may want to write.
pub trait Unit {
    /// The object it is known by, in the order of the units and in what is said about it.
    fn id(&self) -> &str;
    /// Its fleet; empty when it has none.
    fn fleet(&self) -> &str;
}

/// The objects of a unit as they are under its lock, all of them.
pub type Objects = BTreeMap<String, Value>;

/// The plan for one unit: what to order (nothing: it needs no write any more), and what the
/// schedule notes once it is done.
pub struct Step<D> {
    pub ops: Vec<Value>,
    pub done: D,
}

/// The part of a run that is the schedule's own.
pub trait Work {
    type Unit: Unit;
    type Done;
    /// The objects the unit reads and writes; all of them are locked, in one call.
    fn objects(&self, u: &Self::Unit) -> Vec<String>;
    /// Plans the unit from its objects as they are now. `None`: not in this run.
    fn plan(
        &self,
        h: &dyn Host,
        u: &Self::Unit,
        now: &Objects,
    ) -> Result<Option<Step<Self::Done>>, String>;
    /// The unit without what it can go without, to be written in its place when the order with it
    /// is refused. `None`: it has nothing of that kind.
    fn lean(&self, _: &Self::Unit) -> Option<Self::Unit> {
        None
    }
    /// The unit is done; `wrote`: with an order, which is valid now.
    fn done(&mut self, u: &Self::Unit, done: Self::Done, wrote: bool);
}

/// What an error means for the run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Class {
    /// someone else was at the object: a later run
    Passing,
    /// no transaction for anyone at the moment: this run ends
    Full,
    /// this unit does not work
    Failed,
}

fn class(e: &str) -> Class {
    match error_id(e).as_str() {
        "lock.held" | "order.retry" | "version.changed" | "tenant.busy" => Class::Passing,
        "server.busy" | "tx.too_many" => Class::Full,
        _ => Class::Failed,
    }
}

/// Whether an error only says that someone else was at the object, or that the kernel had no room for
/// the request: the same call goes through a little later.
pub fn passing(e: &str) -> bool {
    class(e) != Class::Failed
}

/// Reads an object; `None` for one that is not there or that the carrier does not read. Any other
/// error is one: it says nothing about the object.
pub fn look(h: &dyn Host, id: &str) -> Result<Option<Value>, String> {
    match h.get(id) {
        Ok(o) => Ok(Some(o)),
        Err(e) => match error_id(&e).as_str() {
            "object.not_found" | "object.bad_id" | "rights.denied" => Ok(None),
            _ => Err(e),
        },
    }
}

/// How a run ended for one object it had to look at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fate {
    /// written, or nothing to write
    Fine,
    /// not reached, or someone else was at it
    Later,
    /// the id of the error
    Failed(String),
}

/// What a unit's transaction comes to, from its objects under the lock.
enum Planned<D> {
    Order(Step<D>),
    /// not in this run
    Later,
    /// its own object is no more
    Gone,
}

enum Tried<D> {
    /// `true`: with an order
    Done(D, bool),
    /// deleted since the run read it: nothing left to do
    Gone,
    Later,
    Failed(String),
    /// the order itself, or the end of its transaction
    Refused(String),
    /// not even a transaction
    NoBegin(String),
}

/// One run of a schedule.
pub struct Run<'a> {
    pub h: &'a dyn Host,
    schedule: &'static str,
    pub start: i64,
    /// the number of this run: how often the schedule's period has passed since 1970
    pub n: i64,
    pub deferred: usize,
    pub failed: usize,
    /// the id of the first error, with its object
    first: Option<(String, String)>,
    fates: BTreeMap<String, Fate>,
    /// fleets with a unit that failed
    failed_fleets: BTreeSet<String>,
    /// objects that needed single reads: got them, or came too late
    looked: usize,
    missed: usize,
    /// units that waited, were begun, worked
    waited: usize,
    begun: usize,
    worked: usize,
    /// ended early because no transaction was to be had
    full: bool,
    /// notes at fleets that could not be written
    note_failed: usize,
    /// units written without what they can go without, and the id of the first error that said so
    pub left: usize,
    pub left_error: Option<String>,
}

impl<'a> Run<'a> {
    /// Begins a run: `period` is the schedule's, `p` the parameters the kernel gives it. Rolls back
    /// what an earlier run left behind.
    pub fn new(
        h: &'a dyn Host,
        schedule: &'static str,
        period: i64,
        p: &Value,
    ) -> Result<Run<'a>, String> {
        let start = h.now_ms()?;
        let scheduled = p
            .get("scheduled")
            .and_then(Value::as_str)
            .and_then(time::parse)
            .unwrap_or(start);
        clear(h, start);
        Ok(Run {
            h,
            schedule,
            start,
            n: scheduled.div_euclid(period),
            deferred: 0,
            failed: 0,
            first: None,
            fates: BTreeMap::new(),
            failed_fleets: BTreeSet::new(),
            looked: 0,
            missed: 0,
            waited: 0,
            begun: 0,
            worked: 0,
            full: false,
            note_failed: 0,
            left: 0,
            left_error: None,
        })
    }

    /// Milliseconds since the start; without a clock the time is up.
    fn elapsed(&self) -> i64 {
        self.h.now_ms().map_or(i64::MAX, |t| t - self.start)
    }

    /// Whether there is time for a list nothing else waits for.
    pub fn at_ease(&self) -> bool {
        self.elapsed() < READ_END_MS / 2
    }

    /// Whether there is time for the single reads an object needs.
    pub fn may_look(&mut self) -> bool {
        let yes = self.elapsed() < READ_END_MS;
        if yes {
            self.looked += 1;
        } else {
            self.missed += 1;
        }
        yes
    }

    /// The object stays for a later run.
    pub fn later(&mut self, id: &str) {
        self.deferred += 1;
        self.fates.insert(id.into(), Fate::Later);
    }

    /// Nothing is to be written at the object.
    pub fn fine(&mut self, id: &str) {
        self.fates.insert(id.into(), Fate::Fine);
    }

    /// Reading or planning the object, or its unit, ended with an error.
    pub fn error(&mut self, id: &str, fleet: &str, e: &str) {
        if class(e) != Class::Failed {
            self.later(id);
            return;
        }
        self.failed += 1;
        let e = error_id(e);
        self.first.get_or_insert_with(|| (e.clone(), id.into()));
        self.fates.insert(id.into(), Fate::Failed(e));
        if !fleet.is_empty() {
            self.failed_fleets.insert(fleet.into());
        }
    }

    /// Writes the units that wait, each in its transaction. `noted`: the objects that failed in
    /// earlier runs. An error is the end of the run: no transaction can be begun at all.
    pub fn write<W: Work>(
        &mut self,
        work: &mut W,
        waiting: Vec<W::Unit>,
        noted: &BTreeSet<String>,
    ) -> Result<(), String> {
        self.waited = waiting.len();
        for u in in_turn(waiting, noted, self.n) {
            if self.full || self.elapsed() >= UNIT_START_MS {
                self.later(u.id());
                continue;
            }
            self.begun += 1;
            let mut tried = self.try_unit(work, &u);
            // once more without the part that may be what was refused: the rest must not wait for it
            let mut left = None;
            if let Tried::Refused(e) = &tried
                && class(e) != Class::Full
                && self.elapsed() < UNIT_START_MS
                && let Some(lean) = work.lean(&u)
            {
                left = Some(e.clone());
                tried = self.try_unit(work, &lean);
            }
            match tried {
                Tried::Done(d, wrote) => {
                    match left {
                        None => {
                            self.worked += 1;
                            self.fine(u.id());
                        }
                        Some(e) => {
                            self.worked += usize::from(wrote);
                            self.left += 1;
                            self.left_error.get_or_insert_with(|| error_id(&e));
                            self.error(u.id(), u.fleet(), &e);
                        }
                    }
                    work.done(&u, d, wrote);
                }
                // no failure, and no sign that writing works either
                Tried::Gone => self.fine(u.id()),
                Tried::Later => self.later(u.id()),
                Tried::Failed(e) | Tried::Refused(e) => {
                    self.full = class(&e) == Class::Full;
                    self.error(u.id(), u.fleet(), &e);
                }
                Tried::NoBegin(e) => {
                    self.full = class(&e) == Class::Full;
                    self.error(u.id(), u.fleet(), &e);
                    if class(&e) == Class::Failed {
                        return Err(self.gives_up());
                    }
                }
            }
        }
        Ok(())
    }

    fn try_unit<W: Work>(&self, work: &W, u: &W::Unit) -> Tried<W::Done> {
        in_transaction(self.h, |tx| {
            let mut ids = work.objects(u);
            ids.sort();
            ids.dedup();
            let Some(now) = lock(self.h, tx, &ids, u.id())? else {
                return Ok(Planned::Gone);
            };
            let step = work.plan(self.h, u, &now)?;
            Ok(step.map_or(Planned::Later, Planned::Order))
        })
    }

    /// The end of the run. Units that failed are no failure of the run, as long as someone can see
    /// them: `seen` are the fleets that say so themselves. It fails when nothing worked, units of
    /// two fleets or more failed, and none of these says so; and when the time was up before
    /// anything was begun.
    pub fn verdict(&self, seen: &BTreeSet<String>) -> Result<(), String> {
        let slow = if self.waited > 0 {
            self.begun == 0
        } else {
            self.missed > 0 && self.looked == 0
        };
        if slow && !self.full {
            return Err(error(
                "flotte.schedule_slow",
                409,
                "reading took so long that the run came to nothing",
                "The kernel or its database is slow; see how long its queries take.",
                json!({ "schedule": self.schedule, "waiting": self.waited, "deferred": self.deferred }),
            ));
        }
        if self.worked == 0 && self.failed_fleets.len() >= 2 && self.failed_fleets.is_disjoint(seen)
        {
            return Err(self.gives_up());
        }
        Ok(())
    }

    fn gives_up(&self) -> String {
        let (e, id) = self.first.clone().unwrap_or_default();
        error(
            "flotte.schedule_failed",
            409,
            "the schedule could not write",
            "params name the first error and its object; the kernel's log tells more.",
            json!({ "schedule": self.schedule, "failed": self.failed, "firstError": e, "object": id }),
        )
    }

    /// The answer: the schedule's counts and the run's.
    pub fn answer(&self, counts: Value) -> Value {
        let mut m: Map<String, Value> = counts.as_object().cloned().unwrap_or_default();
        m.insert("deferred".into(), json!(self.deferred));
        m.insert("failed".into(), json!(self.failed));
        m.insert(
            "firstError".into(),
            json!(self.first.as_ref().map(|(e, _)| e)),
        );
        m.insert("noteFailed".into(), json!(self.note_failed));
        Value::Object(m)
    }

    /// Writes the units that wait, says at their fleets which ones fail, and ends the run.
    pub fn finish<W: Work>(
        &mut self,
        work: &mut W,
        waiting: Vec<W::Unit>,
        notes: &Notes,
    ) -> Result<(), String> {
        self.write(work, waiting, &notes.objects(self.schedule))?;
        let seen = self.note(notes);
        self.verdict(&seen)
    }
}

/// Locks the objects of a unit for the transaction and reads them, all of them. `None`: the unit's
/// `own` object is gone, and with it what there was to do.
///
/// The kernel refuses the lock of a deleted object with the same `rights.denied` as a missing right
/// (orders say `object.not_found` for whatever cannot be read; both are taken here). What tells them apart: the run has just read `own`, so when it can still be read, something else
/// is wrong, and when it cannot, it was deleted (or left the module's rooms, and then no later run
/// lists it either). Another object of the unit that is refused or cannot be read, such as a
/// session's fleet, is an error: the unit still has its work to do, and nobody would learn of it.
/// Without a clear answer it is an error too.
fn lock(h: &dyn Host, tx: &str, ids: &[String], own: &str) -> Result<Option<Objects>, String> {
    let gone = || matches!(look(h, own), Ok(None));
    if let Err(e) = h.transaction_lock(tx, &json!({ "objects": ids, "mode": "write" })) {
        return match error_id(&e).as_str() {
            "rights.denied" | "object.not_found" if gone() => Ok(None),
            _ => Err(e),
        };
    }
    let mut now = Objects::new();
    for id in ids {
        match look(h, id)? {
            Some(o) => now.insert(id.clone(), o),
            None if gone() => return Ok(None),
            None => return Err(denied(id)),
        };
    }
    Ok(Some(now))
}

/// Runs `plan` in a transaction and orders what it says; without an order, and after an error, the
/// transaction is rolled back.
fn in_transaction<D>(
    h: &dyn Host,
    plan: impl FnOnce(&str) -> Result<Planned<D>, String>,
) -> Tried<D> {
    let tx = match h.begin_transaction(&json!({ "ttl": TTL_S })) {
        Ok(t) => crate::id_of(&t),
        Err(e) => return Tried::NoBegin(e),
    };
    let mut ordered = false;
    let r = plan(&tx).and_then(|step| {
        let Step { ops, done } = match step {
            Planned::Order(s) => s,
            Planned::Later => return Ok(Tried::Later),
            Planned::Gone => return Ok(Tried::Gone),
        };
        if ops.is_empty() {
            return Ok(Tried::Done(done, false));
        }
        ordered = true;
        h.order_in(&tx, &json!(ops))?;
        h.end_transaction(&tx, &json!({}))?;
        Ok(Tried::Done(done, true))
    });
    let r = r.unwrap_or_else(|e| match ordered {
        true => Tried::Refused(e),
        false => Tried::Failed(e),
    });
    if !matches!(r, Tried::Done(_, true)) {
        // an end that ran into a lock leaves the transaction open, and so do a lock and an order; one
        // an error has ended already refuses this, and nothing is left to do then
        let _ = h.rollback_transaction(&tx);
    }
    r
}

/// Rolls back the transactions runs left behind: open, older than a run lives, and with the
/// lifetime a run gives them. Younger ones may belong to another schedule that runs now, others to
/// other code of the module.
fn clear(h: &dyn Host, now: i64) {
    let Ok(open) = h.transactions(&json!({ "state": "open" })) else {
        return;
    };
    let at = |t: &Value, k: &str| t.get(k).and_then(Value::as_str).and_then(time::parse);
    for t in open
        .get("items")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let (Some(created), Some(deadline)) = (at(t, "created"), at(t, "deadline"))
            && now - created > LEFT_BEHIND_MS
            // the kernel tells both in whole seconds, each cut off: they can be a second further apart
            && (deadline - created - TTL_S * 1_000).abs() <= 1_000
        {
            let _ = h.rollback_transaction(&crate::id_of(t));
        }
    }
}

/// The units in the order a run takes them: by id from another place each run, and those that
/// failed before after all others. Every tenth run takes one of the latter first, each in its turn,
/// so that it is tried again also while more waits than a run can write.
fn in_turn<U: Unit>(mut units: Vec<U>, noted: &BTreeSet<String>, n: i64) -> Vec<U> {
    units.sort_by(|a, b| a.id().cmp(b.id()));
    let (mut old, mut out): (Vec<U>, Vec<U>) =
        units.into_iter().partition(|u| noted.contains(u.id()));
    if !out.is_empty() {
        let at = n.rem_euclid(out.len() as i64) as usize;
        out.rotate_left(at);
    }
    if n.rem_euclid(10) == 0 && !old.is_empty() {
        let at = n.div_euclid(10).rem_euclid(old.len() as i64) as usize;
        out.insert(0, old.remove(at));
    }
    out.extend(old);
    out
}

/// Where run `n` begins with the single reads of `m` objects: about ten further each run, by a step
/// that has no divisor in common with `m`, so that every object comes first at some time.
pub fn first_look(n: i64, m: usize) -> usize {
    let m = m.max(1) as i64;
    let gcd = |mut a: i64, mut b: i64| {
        while b != 0 {
            (a, b) = (b, a % b);
        }
        a
    };
    let step = (10..).find(|k| gcd(*k, m) == 1).unwrap_or(1);
    (n.rem_euclid(m) * step).rem_euclid(m) as usize
}

mod notes;
pub use notes::{Notes, stored};
#[cfg(test)]
mod tests;
