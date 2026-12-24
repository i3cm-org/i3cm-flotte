// SPDX-License-Identifier: Apache-2.0
//! What a fleet says about the units of its schedules that fail: its attribute `scheduleErrors`.
//!
//! The kernel shows the answer of a run to tenant administrators only. So each schedule notes at
//! the fleet which objects it could not write, by whoever looks after the fleet: a text, JSON with
//! one entry per schedule, `{"tick": {"items": [{"object", "error", "since"}], "more": n}, …}`.
//! Everyone who reads the fleet reads it, so it holds ids and times only, never a description or a
//! name. It is written only when it changes; a fleet at rest gets no new version.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value, json};

use super::{Fate, NOTE_LAST_MS, NOTE_START_MS, Planned, Run, Step, Tried, in_transaction, lock};
use crate::{FLEET, Host, attr_str, id_of, time};

/// Places per schedule at one fleet, so that none takes another's.
const PLACES: [(&str, usize); 3] = [("tick", 2), ("syncTasks", 2), ("syncAccountTasks", 1)];
/// Notes a run writes at most.
const NOTES_A_RUN: usize = 2;

/// The entries of all schedules, by their names.
pub type Slots = Map<String, Value>;

/// What a fleet says; nothing when its text is no JSON object.
pub fn stored(fleet: &Value) -> Slots {
    match serde_json::from_str(&attr_str(fleet, FLEET, "scheduleErrors")) {
        Ok(Value::Object(m)) => m,
        _ => Slots::new(),
    }
}

/// What the fleets say as the run read them, and the objects of its schedule.
pub struct Notes {
    fleets: BTreeMap<String, Slots>,
    /// each object of the schedule with its fleet
    members: BTreeMap<String, String>,
}

struct Entry {
    object: String,
    error: String,
    since: String,
}

fn entries(slot: Option<&Value>) -> Vec<Entry> {
    let items = slot.and_then(|s| s.get("items")).and_then(Value::as_array);
    let text = |e: &Value, k: &str| e.get(k).and_then(Value::as_str).map(String::from);
    items
        .into_iter()
        .flatten()
        .filter_map(|e| {
            Some(Entry {
                object: text(e, "object")?,
                error: text(e, "error")?,
                since: text(e, "since")?,
            })
        })
        .collect()
}

impl Notes {
    pub fn new(fleets: &[Value], members: BTreeMap<String, String>) -> Notes {
        Notes {
            fleets: fleets.iter().map(|f| (id_of(f), stored(f))).collect(),
            members,
        }
    }

    /// The objects the schedule has noted, at all fleets.
    pub fn objects(&self, schedule: &str) -> BTreeSet<String> {
        self.fleets
            .values()
            .flat_map(|s| entries(s.get(schedule)))
            .map(|e| e.object)
            .collect()
    }
}

impl Run<'_> {
    /// Brings the notes in step with this run, at most [`NOTES_A_RUN`] of them; the fleets that
    /// say of one of their units that it fails.
    pub(super) fn note(&mut self, notes: &Notes) -> BTreeSet<String> {
        let mut due: Vec<&String> = notes
            .fleets
            .iter()
            .filter(|(f, old)| self.slots(notes, f, old) != **old)
            .map(|(f, _)| f)
            .collect();
        let mut seen: BTreeSet<String> = notes
            .fleets
            .iter()
            .filter(|(_, old)| {
                entries(old.get(self.schedule))
                    .iter()
                    .any(|e| matches!(self.fates.get(&e.object), Some(Fate::Failed(_))))
            })
            .map(|(f, _)| f.clone())
            .collect();
        if !due.is_empty() {
            let at = self.n.rem_euclid(due.len() as i64) as usize;
            due.rotate_left(at);
        }
        for (i, fleet) in due.into_iter().take(NOTES_A_RUN).enumerate() {
            let before = if i == 0 { NOTE_LAST_MS } else { NOTE_START_MS };
            if self.elapsed() >= before {
                break;
            }
            match self.write_note(notes, fleet) {
                Tried::Done(..) => {
                    if self.failed_fleets.contains(fleet) {
                        seen.insert(fleet.clone());
                    }
                }
                // no fleet to say it any more: the answer of the run does, if units of it failed
                Tried::Gone => self.note_failed += usize::from(self.failed_fleets.contains(fleet)),
                _ => self.note_failed += 1,
            }
        }
        seen
    }

    /// From the fleet read again under its lock: another schedule may have written its own entry.
    fn write_note(&self, notes: &Notes, fleet: &String) -> Tried<()> {
        in_transaction(self.h, |tx| {
            let h: &dyn Host = self.h;
            let Some(now) = lock(h, tx, std::slice::from_ref(fleet), fleet)? else {
                return Ok(Planned::Gone);
            };
            let mut ops = Vec::new();
            if let Some(f) = now.get(fleet) {
                let old = stored(f);
                let new = self.slots(notes, fleet, &old);
                if new != old {
                    let text = (!new.is_empty()).then(|| Value::Object(new).to_string());
                    ops.push(json!({ "op": "update", "id": fleet,
                        "types": { FLEET: { "scheduleErrors": text } } }));
                }
            }
            Ok(Planned::Order(Step { ops, done: () }))
        })
    }

    /// What the fleet is to say after this run: this schedule's entry anew, the others as they are.
    fn slots(&self, notes: &Notes, fleet: &str, old: &Slots) -> Slots {
        let mut new = old.clone();
        match self.slot(notes, fleet, old.get(self.schedule)) {
            Some(s) => new.insert(self.schedule.into(), s),
            None => new.remove(self.schedule),
        };
        new
    }

    /// An object leaves the note when it worked or needs no write any more, and when it is gone or
    /// no object of this schedule and fleet any more. One the run did not reach stays as it is.
    fn slot(&self, notes: &Notes, fleet: &str, old: Option<&Value>) -> Option<Value> {
        let here = |id: &str| notes.members.get(id).is_some_and(|f| f == fleet);
        let mut items: Vec<Entry> = entries(old)
            .into_iter()
            .filter(|e| here(&e.object) && self.fates.get(&e.object) != Some(&Fate::Fine))
            .collect();
        for e in &mut items {
            if let Some(Fate::Failed(now)) = self.fates.get(&e.object) {
                e.error = now.clone();
            }
        }
        let known: BTreeSet<String> = items.iter().map(|e| e.object.clone()).collect();
        // those noted keep their places, and with them the time since when
        for (id, fate) in &self.fates {
            if let Fate::Failed(error) = fate
                && here(id)
                && !known.contains(id)
            {
                items.push(Entry {
                    object: id.clone(),
                    error: error.clone(),
                    since: time::iso(self.start),
                });
            }
        }
        if items.is_empty() {
            return None;
        }
        let places = PLACES
            .iter()
            .find(|(s, _)| *s == self.schedule)
            .map_or(1, |(_, n)| *n);
        let mut more = items.len().saturating_sub(places);
        // of those counted before, the ones this run did not reach may still fail
        let before = old
            .and_then(|o| o.get("more"))
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize;
        if before > more {
            let open =
                |id: &String| !matches!(self.fates.get(id), Some(Fate::Fine | Fate::Failed(_)));
            let unreached = notes
                .members
                .iter()
                .filter(|(id, f)| *f == fleet && open(id) && !known.contains(*id))
                .count();
            more = before.min(more + unreached);
        }
        items.truncate(places);
        items.sort_by(|a, b| a.object.cmp(&b.object));
        let items: Vec<Value> = items
            .iter()
            .map(|e| json!({ "object": e.object, "error": e.error, "since": e.since }))
            .collect();
        Some(json!({ "items": items, "more": more }))
    }
}
