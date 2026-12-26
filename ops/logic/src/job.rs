// SPDX-License-Identifier: Apache-2.0
//! The jobs of a session as parts of it. A session carries at most one `flotte:Job` (start, stop,
//! keys, enroll) and at most one `flotte:ScreenJob` (snapshots). A new job overwrites a part
//! whose job ended and counts its number (`jobSeq`, `screenSeq`) up; while the part stays
//! attached, a job is the pair of session and number, and over time the triple with its
//! `requestedAt`. Every attribute of a part carries its prefix (`job`, `screen`): filters on the
//! session name part attributes by their bare name.

use serde_json::{Map, Value, json};

use crate::rules::{self, JobState, JobTimes, Standing};
use crate::{
    JOB, SCREEN_JOB, SESSION, WIPE_FAILURE, WIPE_JOB, attr, attr_i64, attr_str, attr_time,
    first_ref, has_type, time, unlink,
};

/// Which part of a session a job lives in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    /// `flotte:Job`
    Run,
    /// `flotte:ScreenJob`
    Screen,
}

impl Part {
    pub fn parse(s: &str) -> Option<Part> {
        match s {
            "run" => Some(Part::Run),
            "screen" => Some(Part::Screen),
            _ => None,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Part::Run => "run",
            Part::Screen => "screen",
        }
    }
    pub fn ty(self) -> &'static str {
        match self {
            Part::Run => JOB,
            Part::Screen => SCREEN_JOB,
        }
    }
    fn prefix(self) -> &'static str {
        match self {
            Part::Run => "job",
            Part::Screen => "screen",
        }
    }
    /// The attribute `name` (`state`, `seq`, …) of this part, with its prefix.
    pub fn key(self, name: &str) -> String {
        let mut c = name.chars();
        let first = c.next().map(|f| f.to_ascii_uppercase()).unwrap_or_default();
        format!("{}{first}{}", self.prefix(), c.as_str())
    }
    /// The attribute that names the account (an id) that asked for the job.
    pub fn requester(self) -> String {
        self.key("requester")
    }
    /// The name under which the answers give that id; before 0.6.0 also the end that named the
    /// account, which only the upgrade hook still touches.
    pub fn requested_by(self) -> String {
        self.key("requestedBy")
    }
}

/// A job as its part carries it.
#[derive(Debug, Clone, PartialEq)]
pub struct Job {
    pub part: Part,
    /// `screen` for a snapshot job
    pub kind: String,
    pub state: JobState,
    pub seq: i64,
    pub times: JobTimes,
    /// `jobRequestedAt` as written, for the drone's retry keys
    pub requested_at: String,
    pub pane_ref: String,
    pub error: String,
}

impl Job {
    pub fn standing(&self, now: i64) -> Standing {
        rules::standing(&self.kind, self.state, self.times, now)
    }
    pub fn running(&self, now: i64) -> bool {
        matches!(self.standing(now), Standing::Running(_))
    }
}

/// The job of a part of the session (as the handle reads it), if the part is attached.
pub fn read(session: &Value, part: Part) -> Option<Job> {
    if !has_type(session, part.ty()) {
        return None;
    }
    let t = part.ty();
    let get = |n: &str| attr_str(session, t, &part.key(n));
    Some(Job {
        part,
        kind: match part {
            Part::Run => get("kind"),
            Part::Screen => "screen".into(),
        },
        state: JobState::parse(&get("state")).unwrap_or(JobState::Failed),
        seq: attr_i64(session, t, &part.key("seq")).unwrap_or(0),
        times: JobTimes {
            requested: attr_time(session, t, &part.key("requestedAt")).unwrap_or(0),
            claimed: attr_time(session, t, &part.key("claimedAt")),
            closed: attr_time(session, t, &part.key("closedAt")),
        },
        requested_at: get("requestedAt"),
        pane_ref: get("paneRef"),
        error: get("error"),
    })
}

/// An attribute of a part as the handle reads it.
pub fn value<'a>(session: &'a Value, part: Part, name: &str) -> Option<&'a Value> {
    attr(session, part.ty(), &part.key(name))
}

/// The attributes of a new job: every attribute of the part (those not used as `null`), so that
/// nothing of the job before stays. `extra` names attributes by their bare name.
fn fresh(
    part: Part,
    kind: &str,
    seq: i64,
    requested_by: &str,
    now: i64,
    pane_ref: &str,
    extra: &Map<String, Value>,
) -> Value {
    let mut a = Map::new();
    let names: &[&str] = match part {
        Part::Run => &[
            "claimedAt",
            "closedAt",
            "payload",
            "enter",
            "error",
            "inputLength",
            "inputAt",
        ],
        Part::Screen => &["closedAt", "error"],
    };
    for n in names {
        a.insert(part.key(n), Value::Null);
    }
    if part == Part::Run {
        a.insert(part.key("kind"), json!(kind));
    }
    a.insert(part.key("state"), json!("open"));
    a.insert(part.key("seq"), json!(seq));
    a.insert(part.key("requestedAt"), json!(time::iso(now)));
    a.insert(part.requester(), json!(requested_by));
    a.insert(part.key("paneRef"), json!(pane_ref));
    for (k, v) in extra {
        a.insert(part.key(k), v.clone());
    }
    Value::Object(a)
}

/// Order operations that write a new job into a part of the session: attached with number 1 when
/// the part is missing, else overwritten with the next number; `…Requester` keeps the
/// caller's id as a text (a reference would stop the deletion of the account); the job keeps the session's pane. The caller has checked that the part's job may be overwritten. Answers the operations
/// and the new job's number.
pub fn write(
    session_id: &str,
    session: &Value,
    part: Part,
    kind: &str,
    requested_by: &str,
    now: i64,
    extra: Map<String, Value>,
) -> (Vec<Value>, i64) {
    let t = part.ty();
    let pane_ref = attr_str(session, SESSION, "paneRef");
    let pane_ref = pane_ref.as_str();
    let mut ops = Vec::new();
    let seq = match read(session, part) {
        Some(old) => {
            let seq = old.seq.max(0) + 1;
            ops.push(json!({ "op": "update", "id": session_id, "types": { t: fresh(part, kind, seq, requested_by, now, pane_ref, &extra) } }));
            seq
        }
        None => {
            ops.push(json!({ "op": "attach", "id": session_id, "type": t, "values": fresh(part, kind, 1, requested_by, now, pane_ref, &extra) }));
            1
        }
    };
    (ops, seq)
}

/// An update of attributes of a part, named by their bare names.
pub fn update(session_id: &str, part: Part, attrs: Value) -> Value {
    let mut a = Map::new();
    if let Some(m) = attrs.as_object() {
        for (k, v) in m {
            a.insert(part.key(k), v.clone());
        }
    }
    json!({ "op": "update", "id": session_id, "types": { part.ty(): a } })
}

/// Order operations that take a part off the session. The end of versions before 0.6.0 is unlinked
/// first, seen or not, as long as the type declares it: the kernel refuses to take off a part
/// that still has a link (`reference.type_lost`), and the whole run of the schedule with it.
/// After a finished upgrade the end is always empty.
pub fn detach(session_id: &str, part: Part) -> Vec<Value> {
    vec![
        unlink(
            session_id,
            &format!("{}.{}", part.ty(), part.requested_by()),
        ),
        json!({ "op": "detach", "id": session_id, "type": part.ty() }),
    ]
}

/// Order operations that move the ids of accounts out of the references of versions before 0.6.0
/// (`Session.startedBy`, `Job.jobRequestedBy`, `ScreenJob.screenRequestedBy`) into the text
/// attributes, and end those references; and how many ids they move. An end that shows an account
/// wins over the text: only a version before 0.6.0 links it. With `unseen` (the session comes
/// from such a version) every end of a type the session carries is unlinked, also one that shows
/// nothing: it may name an account the handle does not read. Its id is then lost, except the
/// starter's while the session keeps its holders: the starter is their `owner`.
pub fn references_to_text(session_id: &str, session: &Value, unseen: bool) -> (Vec<Value>, i64) {
    let ends = [
        (SESSION, "startedBy".to_string(), "starter".to_string()),
        (JOB, Part::Run.requested_by(), Part::Run.requester()),
        (
            SCREEN_JOB,
            Part::Screen.requested_by(),
            Part::Screen.requester(),
        ),
    ];
    let mut types = Map::new();
    let mut unlinks = Vec::new();
    for (t, end, attribute) in ends {
        if !has_type(session, t) {
            continue;
        }
        let shown = first_ref(session, &end);
        if shown.is_none() && !unseen {
            continue;
        }
        let owner = || {
            (t == SESSION && attr(session, t, &attribute).is_none())
                .then(|| crate::ops::holders(session))?
                .into_iter()
                .find(|h| h.mode == "owner" && !h.account.is_empty())
                .map(|h| h.account)
        };
        if let Some(account) = shown.or_else(owner) {
            types.insert(t.into(), json!({ attribute: account }));
        }
        unlinks.push(unlink(session_id, &format!("{t}.{end}")));
    }
    let moved = types.len() as i64;
    let mut ops = Vec::new();
    if !types.is_empty() {
        ops.push(json!({ "op": "update", "id": session_id, "types": types }));
    }
    ops.extend(unlinks);
    (ops, moved)
}

// ---------------------------------------------------------------------------------------------
// The removal of an agent (`flotte:WipeJob`). While the part hangs at the session, the agent's home
// still has to be removed; the kernel counts the attempts and attaches `flotte:WipeJobFailure` when
// they are used up.

/// A removal waiting at a session.
#[derive(Debug, Clone, PartialEq)]
pub struct Wipe {
    /// `wipeRequestedAt` as written, for the drone's retry keys
    pub requested_at: String,
    pub requested: i64,
    /// the open failure, when the removal failed for good
    pub failed: Option<WipeFailure>,
}

/// What the kernel noted when it gave a removal up.
#[derive(Debug, Clone, PartialEq)]
pub struct WipeFailure {
    pub failed_at: String,
    pub attempts: i64,
    pub message: String,
}

impl Wipe {
    /// Whether the removal does not get on: it has been open for longer than a working drone needs
    /// for all its attempts, and it has not failed for good.
    pub fn waiting(&self, now: i64) -> bool {
        self.failed.is_none() && now - self.requested > rules::WIPE_WAITS_MS
    }
}

/// The removal waiting at the session, as the handle reads it.
pub fn wipe(session: &Value) -> Option<Wipe> {
    if !has_type(session, WIPE_JOB) {
        return None;
    }
    Some(Wipe {
        requested_at: attr_str(session, WIPE_JOB, "wipeRequestedAt"),
        requested: attr_time(session, WIPE_JOB, "wipeRequestedAt").unwrap_or(0),
        failed: has_type(session, WIPE_FAILURE).then(|| WipeFailure {
            failed_at: attr_str(session, WIPE_FAILURE, "failedAt"),
            attempts: attr_i64(session, WIPE_FAILURE, "attempts").unwrap_or(0),
            message: attr_str(session, WIPE_FAILURE, "message"),
        }),
    })
}

/// The operation that puts a removal at a session that has none: asked for at `at`, by the account
/// `requester` if one is known.
pub fn ask_wipe(session_id: &str, at: &str, requester: Option<&str>) -> Value {
    json!({ "op": "attach", "id": session_id, "type": WIPE_JOB,
        "values": { "wipeRequestedAt": at, "wipeRequester": requester } })
}

/// The operation that ends the job of a session whose agent is being removed, if it has not ended:
/// the drone does nothing for it any more, and a late report comes too late.
pub fn end_run(session_id: &str, session: &Value, now: i64) -> Option<Value> {
    read(session, Part::Run).filter(|j| !rules::closed(j.state, j.times, now))?;
    let mut end = json!({ "state": "expired", "closedAt": time::iso(now), "error": null });
    // the account an enrolment was for is no input, but nobody needs it any more either
    if let Some(m) = end.as_object_mut() {
        m.extend(input_taken());
    }
    Some(update(session_id, Part::Run, end))
}

/// The operation that ends the snapshot job of a session, if it has not ended: the drone it was for
/// carries nothing more.
pub fn end_screen(session_id: &str, session: &Value, now: i64) -> Option<Value> {
    read(session, Part::Screen).filter(|j| j.state == JobState::Open)?;
    let end = json!({ "state": "failed", "closedAt": time::iso(now), "error": "not_delivered" });
    Some(update(session_id, Part::Screen, end))
}

// ---------------------------------------------------------------------------------------------
// The input of a `keys` job. It passes through the job part only from the call that types until
// the drone takes it: the claim empties it in its own order, and so does every end of the job.
// What stays on the part is the input's length and time. Kept behind these functions so that the
// way the input reaches the drone can change without touching the operations.

/// The attributes (bare names) that carry an input to the drone.
pub fn input(keys: &str, enter: bool, now: i64) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("payload".into(), json!(keys));
    m.insert("enter".into(), json!(enter));
    m.insert("inputLength".into(), json!(keys.chars().count()));
    m.insert("inputAt".into(), json!(time::iso(now)));
    m
}

/// The input waiting for the drone, as the handle reads it.
pub fn input_of(session: &Value) -> Value {
    value(session, Part::Run, "payload")
        .cloned()
        .unwrap_or(Value::Null)
}

/// The attributes (bare names) that drop an input once the drone took it or the job ended.
pub fn input_taken() -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("payload".into(), Value::Null);
    m
}

/// The account an `enroll` job is for (an id, no secret), as the handle reads it.
pub fn enroll_account(session: &Value) -> String {
    value(session, Part::Run, "payload")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// The part as a data source shows it: its attributes by their names (who asked for the job as
/// `…RequestedBy`), or `null`.
pub fn shown(session: &Value, part: Part) -> Value {
    if !has_type(session, part.ty()) {
        return Value::Null;
    }
    let mut out = session
        .get("parts")
        .and_then(Value::as_array)
        .and_then(|ps| {
            ps.iter()
                .find(|p| p.get("type").and_then(Value::as_str) == Some(part.ty()))
        })
        .and_then(|p| p.get("attributes"))
        .cloned()
        .unwrap_or_else(|| json!({}));
    if let Some(by) = out
        .as_object_mut()
        .and_then(|m| m.remove(&part.requester()))
        .filter(|v| !v.is_null())
    {
        out[part.requested_by()] = by;
    }
    out
}
