// SPDX-License-Identifier: Apache-2.0
//! The control part of a fleet drone.
//!
//! It registers with the fleet module, waits for open work at the sessions on two filters (long
//! poll): `flotte:jobs` for the jobs of a session (part `flotte:Job`: start, stop, keys, enroll)
//! and `flotte:screenJobs` for its snapshots (part `flotte:ScreenJob`). It carries them to
//! the pane host and reports their outcome, and reports the sessions' states from the pane host's
//! listing (debounced, within the module's budget). It has no port of its own; it talks only to
//! the kernel and to the pane host's socket.
//!
//! A session carries at most one job and one snapshot request at a time; a newer one replaces the
//! older and counts up its sequence number (`jobSeq`, `screenSeq`). The drone reads the session,
//! claims the job with the sequence number it read and reports with it. When the job was replaced
//! meanwhile (`flotte.job_taken`, `flotte.job_closed`), it reads the session again and takes what
//! is open then, at most [`CONFLICT_ROUNDS`] times in a row. Everything it keeps of a job is keyed
//! by session, part and sequence number ([`JobKey`]); before it tries a kept job again it reads
//! the session, and drops the job silently when the part carries another one by then.
//!
//! Once per [`RECONCILE_EVERY`] it reads both filters whole (whatever the event streams said) and
//! looks at its fleet: a fleet marked `stopped` gets a new `registerDrone`. Then it carries out the
//! removals of agents that wait ([`Drone::run_wipes`]): work of the part `flotte:WipeJob`, taken
//! with a lock by filter. The kernel counts the attempts, sets the waiting times and keeps the
//! failure; the drone reports and keeps nothing.
//!
//! Codes for the agents arrive sealed to the drone's key (made fresh at each start, see [`seal`]);
//! the drone opens one only for the one call that hands it to the pane host. It takes at most one
//! enrolment job per [`ENROLL_EVERY`], and none while the previous one is still being redeemed; a
//! job that comes earlier stays open and is taken later.
//!
//! Redeeming a code can take the pane host up to [`panehost::REDEEM_DEADLINE`]. So the event loop
//! only claims an enrolment job and hands it to one enrolment worker ([`Drone::run_enrolments`]),
//! which opens the code, has the pane host redeem it and reports the outcome; meanwhile the loop
//! keeps taking the other jobs. When the drone ends while a redemption runs, the redemption is
//! abandoned: the drone does not wait for it, the job stays claimed and ages in the kernel.

pub mod panehost;
pub mod seal;

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError, channel};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use flotte_logic::rules::{self, Debounce};
use flotte_logic::{
    AGENT, FLEET, JOB, SESSION, WIPE_JOB, attr, attr_i64, attr_str, first_ref, id_of,
};
use i3cm_core_client::{
    Client, Error, Granted, Reload, TokenCheck, idempotency_key, is_bearer_refused,
};
use serde_json::{Value, json};

use panehost::{HostError, PaneHost, Redeemed};
use seal::SealKey;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// The filter of sessions with an open job.
pub const JOBS_FILTER: &str = "flotte:jobs";
/// The filter of sessions with an open snapshot request.
pub const SCREEN_FILTER: &str = "flotte:screenJobs";
/// The part type of a session's snapshot request.
pub const SCREEN_JOB: &str = "flotte:ScreenJob";
/// Seconds of one long poll.
pub const WAIT_S: u32 = 30;
/// How often the pane host's listing is read.
pub const LIST_EVERY: Duration = Duration::from_secs(2);
/// How often the token file is read again (besides at once after a 401).
pub const TOKEN_EVERY: Duration = Duration::from_secs(60);
/// How often the open jobs are read while the kernel has no event stream to spare.
pub const SCAN_EVERY: Duration = Duration::from_secs(5);
/// How often both filters are read whole and the fleet is looked at, events or not.
pub const RECONCILE_EVERY: Duration = Duration::from_secs(60);
/// The longest wait, in seconds, between two looks whether the drone sees its fleet's filters again.
pub const AWAY_MAX_S: u32 = 30;
/// How often in a row a session is read again after its job was replaced under the drone.
pub const CONFLICT_ROUNDS: u32 = 5;
/// How often a claim or report is repeated at once after the kernel's `version.changed`; then it is
/// put off like one that met a held object.
pub const VERSION_RETRIES: u32 = 3;
/// How long after typing the screen is read for the job's outcome.
pub const KEYS_SETTLE: Duration = Duration::from_secs(1);
/// Longest pause between two attempts at start.
pub const RETRY_MAX: Duration = Duration::from_secs(30);
/// At most one enrolment job is taken per this time (the gateway counts redemptions per address).
pub const ENROLL_EVERY: Duration = Duration::from_secs(15);
/// How often deferred enrolment jobs, and calls put off, are looked at again.
pub const DEFERRED_EVERY: Duration = Duration::from_secs(1);
/// A claim or report that met an object someone else holds or keeps writing is made again after
/// 1, 2 and 4 s, then every so many seconds.
pub const PUT_OFF_S: [u32; 4] = [1, 2, 4, 5];
/// An input is claimed again up to this time after the first try. The kernel answers after about
/// 10 s at the latest when it waits for a row, and the module takes an input within 30 s.
pub const KEYS_PUT_OFF_S: u32 = 20;
/// A report is made again up to this time after the first try: longer than a run of the module's
/// schedule that was cut off keeps its locks, and well before the module takes no report any more.
pub const REPORT_PUT_OFF_S: u32 = 150;
/// A report of a removal is made again after so many seconds each, while the drone holds the lock.
pub const WIPE_REPORT_S: [u32; 4] = [1, 2, 4, 8];
/// From this round on a removal whose report met `version.changed` to the end of the round counts as
/// a failed attempt, so that the reason reaches the kernel's failure list. Rounds are a minute apart.
pub const WIPE_OVERTAKEN_ROUNDS: u32 = 3;
/// The filter of sessions whose agent is to be removed, as the lock names it.
pub const WIPES_FILTER: &str = "@flotte:wipes";
/// Removals carried out per reconcile, one after the other.
pub const WIPES_PER_RECONCILE: usize = 5;
/// Removals the drone leaves alone, and keeps locked, before it ends a round.
pub const LEFT_PER_RECONCILE: usize = 20;
/// Seconds a removal's lock holds; one that runs out counts as an attempt.
pub const WIPE_LOCK_S: u32 = 300;
/// How long a removal may take before its lock is refreshed, and again after that.
pub const WIPE_REFRESH_EVERY: Duration = Duration::from_secs(240);
/// Objects per batch read with references (the kernel's limit).
pub const BATCH_REFS: usize = 50;
/// Objects per page of a type listing (the kernel's limit).
pub const LIST_PAGE: usize = 500;

/// Exit codes.
pub const EXIT_USAGE: i32 = 2;
pub const EXIT_FLEET: i32 = 3;
pub const EXIT_TOKEN: i32 = 4;
pub const EXIT_OUTDATED: i32 = 5;

/// How the drone ends.
#[derive(Debug)]
pub enum Stop {
    /// no token is accepted
    Token(String),
    /// no fleet, not bound, or retired
    Fleet(String),
    /// the module takes no drone of this version any more
    Outdated(String),
}

impl Stop {
    pub fn code(&self) -> i32 {
        match self {
            Stop::Token(_) => EXIT_TOKEN,
            Stop::Fleet(_) => EXIT_FLEET,
            Stop::Outdated(_) => EXIT_OUTDATED,
        }
    }
}

impl std::fmt::Display for Stop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Stop::Token(m) => write!(f, "no token accepted: {m}"),
            Stop::Fleet(m) => write!(f, "fleet: {m}"),
            Stop::Outdated(m) => write!(f, "drone version {VERSION} outdated: {m}"),
        }
    }
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn log(msg: &str) {
    eprintln!(
        "{} i3cm-flotte-drone: {msg}",
        flotte_logic::time::iso(now_ms())
    );
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// What the drone knows of one agent and its session.
#[derive(Debug, Clone)]
pub struct Agent {
    pub id: String,
    pub session: String,
    pub name: String,
    pub slot: i64,
    pub profile: String,
    pub debounce: Debounce,
}

// ---------------------------------------------------------------------------------------------
// Jobs as parts of the session

/// The two kinds of work a session carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Part {
    /// `flotte:Job`: start, stop, keys, enroll; claimed, then reported
    Run,
    /// `flotte:ScreenJob`: a snapshot; reported without a claim
    Screen,
}

impl Part {
    pub const ALL: [Part; 2] = [Part::Run, Part::Screen];

    /// The name in `reportJob`'s `part`.
    pub fn name(self) -> &'static str {
        match self {
            Part::Run => "run",
            Part::Screen => "screen",
        }
    }

    pub fn type_name(self) -> &'static str {
        match self {
            Part::Run => JOB,
            Part::Screen => SCREEN_JOB,
        }
    }

    pub fn filter(self) -> &'static str {
        match self {
            Part::Run => JOBS_FILTER,
            Part::Screen => SCREEN_FILTER,
        }
    }

    /// The listing's `where` for the open ones, as it goes into the query.
    pub fn open_where(self) -> &'static str {
        match self {
            Part::Run => "jobState%20%3D%20%27open%27",
            Part::Screen => "screenState%20%3D%20%27open%27",
        }
    }

    fn prefix(self) -> &'static str {
        match self {
            Part::Run => "job",
            Part::Screen => "screen",
        }
    }

    /// What the open ones are called in the trace.
    fn what(self) -> &'static str {
        match self {
            Part::Run => "jobs",
            Part::Screen => "snapshots",
        }
    }
}

/// One job: the session that carries it, the part, its sequence number there and when it was
/// requested. Two jobs with the same key are the same job.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct JobKey {
    pub session: String,
    pub part: Part,
    pub seq: i64,
    pub requested_at: String,
}

/// A job's place: session, part, sequence number.
pub type Slot = (String, Part, i64);

impl JobKey {
    pub fn slot(&self) -> Slot {
        (self.session.clone(), self.part, self.seq)
    }

    pub fn claim_key(&self) -> String {
        idempotency_key(&[
            "flotte",
            "claimJob",
            &self.session,
            &self.seq.to_string(),
            &self.requested_at,
        ])
    }

    pub fn report_key(&self, outcome: &str) -> String {
        idempotency_key(&[
            "flotte",
            "reportJob",
            &self.session,
            self.part.name(),
            &self.seq.to_string(),
            &self.requested_at,
            outcome,
        ])
    }

    pub fn claim_body(&self) -> Value {
        json!({ "job": self.session, "seq": self.seq })
    }

    /// `reportJob`'s parameters: the outcome with the job's key.
    pub fn report_body(&self, outcome: Value) -> Value {
        let mut body = match outcome {
            Value::Object(m) => Value::Object(m),
            _ => json!({}),
        };
        body["job"] = json!(self.session);
        body["part"] = json!(self.part.name());
        body["seq"] = json!(self.seq);
        body
    }
}

impl std::fmt::Display for JobKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}#{}", self.session, self.part.name(), self.seq)
    }
}

/// A part of a session as read.
#[derive(Debug, Clone, PartialEq)]
pub struct PartView {
    pub key: JobKey,
    pub state: String,
    /// the job's kind; `screen` for a snapshot
    pub kind: String,
    pub pane_ref: String,
}

fn text_of(v: &Value) -> String {
    v.as_str()
        .map(String::from)
        .unwrap_or_else(|| v.to_string())
}

/// The part of a session object as the kernel answers it; none when the session does not carry
/// it (or carries it without a sequence number).
pub fn part_view(session: &Value, part: Part) -> Option<PartView> {
    let id = id_of(session);
    if id.is_empty() {
        return None;
    }
    let t = part.type_name();
    let name = |n: &str| format!("{}{n}", part.prefix());
    let seq = attr_i64(session, t, &name("Seq"))?;
    let requested_at = attr(session, t, &name("RequestedAt"))
        .map(text_of)
        .unwrap_or_default();
    let kind = match part {
        Part::Run => attr_str(session, t, "jobKind"),
        Part::Screen => "screen".to_string(),
    };
    Some(PartView {
        key: JobKey {
            session: id,
            part,
            seq,
            requested_at,
        },
        state: attr_str(session, t, &name("State")),
        kind,
        pane_ref: attr_str(session, t, &name("PaneRef")),
    })
}

/// Whether a kept job is still the one the session carries, in one of `states`.
pub fn still_current(key: &JobKey, read: Option<&PartView>, states: &[&str]) -> bool {
    read.is_some_and(|v| v.key == *key && states.contains(&v.state.as_str()))
}

/// Sorts kept jobs by the sessions as read (by id; a session not among them is gone): the ones
/// still current in one of `states`, as read now, and the ones to drop.
pub fn sift(
    kept: &[JobKey],
    sessions: &BTreeMap<String, Value>,
    states: &[&str],
) -> (Vec<PartView>, Vec<JobKey>) {
    let (mut keep, mut drop) = (Vec::new(), Vec::new());
    for k in kept {
        let read = sessions.get(&k.session).and_then(|s| part_view(s, k.part));
        if still_current(k, read.as_ref(), states) {
            keep.extend(read);
        } else {
            drop.push(k.clone());
        }
    }
    (keep, drop)
}

/// What to do after the kernel answered `version.changed` to a claim or report.
#[derive(Debug, Clone, PartialEq)]
pub enum AfterVersionChanged {
    /// the job is still the session's: the same call again (the same key is safe)
    Again,
    /// the session carries another job now: as after `job_taken` or `job_closed`
    Superseded,
    /// tried often enough at once: later
    Later,
}

/// `tries`: the repeats made so far; `read`: the part as read again (`Err` when the session could
/// not be read).
pub fn after_version_changed(
    tries: u32,
    ours: &JobKey,
    read: Result<Option<&PartView>, ()>,
) -> AfterVersionChanged {
    match read {
        Ok(None) => AfterVersionChanged::Superseded,
        Ok(Some(v)) if v.key != *ours => AfterVersionChanged::Superseded,
        _ if tries >= VERSION_RETRIES => AfterVersionChanged::Later,
        _ => AfterVersionChanged::Again,
    }
}

/// The kernel's answer to a repeated call whose answer it does not keep (`claimJob` carries the
/// input or the sealed code): the call went through, the answer is gone.
pub const SECRET_RESULT: &str = "idempotency.secret_result";
/// The outcome of a job whose claim's answer got lost: this drone carried nothing out.
pub const NOT_DELIVERED: &str = "not_delivered";

/// Whether the call met an object someone else holds or is writing this moment: it did nothing, the
/// kernel keeps no answer for its key, and the same call goes through a little later. The client
/// repeats `order.retry` itself a few times and then gives it as trouble of the infrastructure.
fn passing(e: &Error) -> bool {
    match e {
        Error::Infra(m) => m.starts_with("HTTP 409 order.retry"),
        e => e.error_id() == "lock.held",
    }
}

/// Whether the object was written between the operation's reading and its order. Nothing was done
/// then either, and the call names no version itself: the module reads the present one at every
/// call. So the same call with the same key is right.
fn overtaken(e: &Error) -> bool {
    e.error_id() == "version.changed"
}

/// The object an answer `lock.held` names.
fn held_object(e: &Error) -> Option<&str> {
    match e {
        Error::Refused { params, .. } => params.get("id").and_then(Value::as_str),
        _ => None,
    }
}

/// A call that met an object held or written by someone else, to be made again.
#[derive(Debug)]
struct PutOff {
    requested_at: String,
    first: Instant,
    due: Instant,
    tries: usize,
}

impl PutOff {
    fn new(key: &JobKey, now: Instant) -> PutOff {
        PutOff {
            requested_at: key.requested_at.clone(),
            first: now,
            due: now,
            tries: 0,
        }
    }

    fn again(&mut self, second: Duration) {
        let n = self.tries.min(PUT_OFF_S.len() - 1);
        self.due = Instant::now() + second * PUT_OFF_S[n];
        self.tries += 1;
    }
}

/// A report put off: its outcome, and whether a thread is making it now.
#[derive(Debug)]
struct Remembered {
    put_off: PutOff,
    outcome: Value,
    in_call: bool,
}

/// Whether an error says that the job was replaced under the drone.
pub fn is_conflict(error_id: &str) -> bool {
    matches!(error_id, "flotte.job_taken" | "flotte.job_closed")
}

/// What the drone keeps of the jobs it works on: the ones in hand (never twice at once), the last
/// one claimed or reported per session and part (a late read of it as open is not taken again),
/// the rounds of reading a session again after a conflict, and the removals in hand. A job and the
/// removal of one agent are never in hand together: a start would make the home again that the
/// removal takes away.
#[derive(Debug, Default)]
pub struct Book {
    busy: BTreeSet<Slot>,
    taken: BTreeMap<(String, Part), (i64, String)>,
    conflicts: BTreeMap<String, u32>,
    removing: BTreeSet<String>,
}

impl Book {
    /// Takes the job in hand; false when it is in hand already or was taken before, or when the
    /// removal of the session's agent is in hand.
    pub fn begin(&mut self, k: &JobKey) -> bool {
        if self.busy.contains(&k.slot())
            || self.removing.contains(&k.session)
            || self.taken.get(&(k.session.clone(), k.part))
                == Some(&(k.seq, k.requested_at.clone()))
        {
            return false;
        }
        self.busy.insert(k.slot());
        true
    }

    pub fn end(&mut self, k: &JobKey) {
        self.busy.remove(&k.slot());
    }

    /// Takes the removal at a session in hand; false while a job of that session is in hand, also one
    /// the module has closed meanwhile.
    pub fn begin_removal(&mut self, session: &str) -> bool {
        !self.busy.iter().any(|(s, _, _)| s == session) && self.removing.insert(session.to_string())
    }

    pub fn end_removal(&mut self, session: &str) {
        self.removing.remove(session);
    }

    /// The job was claimed (or, a snapshot, reported).
    pub fn taken(&mut self, k: &JobKey) {
        self.taken
            .insert((k.session.clone(), k.part), (k.seq, k.requested_at.clone()));
    }

    /// One more conflict at the session; whether it may be read again.
    pub fn conflict(&mut self, session: &str) -> bool {
        let n = self.conflicts.entry(session.to_string()).or_insert(0);
        *n += 1;
        *n <= CONFLICT_ROUNDS
    }

    /// A claim or report at the session went through: the rounds start anew.
    pub fn succeeded(&mut self, session: &str) {
        self.conflicts.remove(session);
    }
}

/// Whether to log an error now: once per error id in a row.
pub fn first_time(last: &mut Option<String>, error_id: &str) -> bool {
    if last.as_deref() == Some(error_id) {
        return false;
    }
    *last = Some(error_id.to_string());
    true
}

/// What follows a claim or report.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Next {
    Done,
    /// the job was replaced: read the session again
    Reread,
}

/// What becomes of the lock on a removal.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Wiped {
    /// carried out, or an attempt reported: the lock is gone, given back or left to run out
    Settled,
    /// nothing was done or nothing is left to do: the lock is given back at the end of the round
    LeftAlone,
}

/// The locks on removals of the round that runs.
#[derive(Debug, Default)]
struct HeldLocks {
    /// of the removal the drone is at
    at: Option<String>,
    /// of the removals it left alone
    left: Vec<Granted>,
    /// the drone ends: no more locks
    ending: bool,
}

/// The answer to a claim or report.
#[derive(Debug)]
enum Answer {
    Ok(Value),
    /// an earlier call with the same key went through, and its answer is not given again
    Lost,
    Conflict,
    /// someone else holds an object the call needs: later, with the same key
    Held,
    Failed,
}

// ---------------------------------------------------------------------------------------------
// Pacing and outcomes

/// Paces a kind of job: at most one per `every`. The clock is passed in, so it can be tested.
#[derive(Debug, Clone)]
pub struct Pacer {
    every: Duration,
    last: Option<Instant>,
}

impl Pacer {
    pub fn new(every: Duration) -> Pacer {
        Pacer { every, last: None }
    }

    /// Whether one may be taken at `now`.
    pub fn ready(&self, now: Instant) -> bool {
        self.last
            .is_none_or(|l| now.saturating_duration_since(l) >= self.every)
    }

    /// Takes the turn at `now` if it is free; answers the previous turn for [`Pacer::give_back`].
    #[allow(clippy::result_unit_err)]
    pub fn take(&mut self, now: Instant) -> Result<Option<Instant>, ()> {
        if !self.ready(now) {
            return Err(());
        }
        Ok(self.last.replace(now))
    }

    /// Undoes a [`Pacer::take`] whose job was not taken after all.
    pub fn give_back(&mut self, previous: Option<Instant>) {
        self.last = previous;
    }
}

/// The turn for enrolment jobs: at most one per [`Pacer`] period, and none while the previous
/// one is still being redeemed.
#[derive(Debug, Clone)]
struct EnrollTurn {
    pace: Pacer,
    busy: bool,
}

impl EnrollTurn {
    fn new(every: Duration) -> EnrollTurn {
        EnrollTurn {
            pace: Pacer::new(every),
            busy: false,
        }
    }

    fn ready(&self, now: Instant) -> bool {
        !self.busy && self.pace.ready(now)
    }

    /// Takes the turn at `now` if it is free; answers the previous pace for
    /// [`EnrollTurn::give_back`]. The turn stays busy until [`EnrollTurn::done`].
    fn take(&mut self, now: Instant) -> Result<Option<Instant>, ()> {
        if self.busy {
            return Err(());
        }
        let previous = self.pace.take(now)?;
        self.busy = true;
        Ok(previous)
    }

    /// Undoes a [`EnrollTurn::take`] whose job was not taken after all.
    fn give_back(&mut self, previous: Option<Instant>) {
        self.pace.give_back(previous);
        self.busy = false;
    }

    /// The job of the turn is reported: the next may come once the pace allows.
    fn done(&mut self) {
        self.busy = false;
    }
}

/// A claimed enrolment job on its way to the enrolment worker. It holds the code only sealed.
#[derive(Debug)]
struct Enrolment {
    job: JobKey,
    agent_id: String,
    name: String,
    slot: i64,
    account: String,
    via: String,
    sealed: String,
}

/// The outcome of an enrolment job for the enroller's exit code.
pub fn enroll_outcome(r: Redeemed) -> Value {
    let error = match r.exit {
        0 => {
            let mut done = json!({ "outcome": "done" });
            if let Some(j) = r.joined {
                done["joined"] = json!(j);
            }
            return done;
        }
        3 => "code_expired",
        4 => "host_down",
        5 => "wrong_account",
        7 => "not_writable",
        8 => "token_lost",
        9 => "rate_limited",
        // killed by the pane host after its time: the code may have been redeemed and the token
        // lost, the outcome is open
        124 => "redeem_timeout",
        // 2 wrong call, 6 no home, anything else
        _ => "rejected",
    };
    json!({ "outcome": "failed", "error": error })
}

/// The outcome of an enrolment job without an exit code of the enroller: the request did not
/// reach the pane host, the pane host failed itself (5xx), or it took the request too late to
/// start it (`stale`), gives `host_down` (the code was not used); a request sent whole without a
/// readable answer in time `redeem_timeout` (the pane host may have redeemed the code); a
/// refusal `rejected`.
pub fn enroll_host_failure(e: &HostError) -> Value {
    let error = match e {
        HostError::Down(_) => "host_down",
        HostError::NoAnswer(_) => "redeem_timeout",
        HostError::Refused { status, .. } if *status >= 500 => "host_down",
        e if e.is("stale") => "host_down",
        HostError::Refused { .. } => "rejected",
    };
    json!({ "outcome": "failed", "error": error })
}

/// An attempt at a removal that failed, as the kernel is told. `message` and `log` are read in the
/// kernel's failure list, `message` also on the module's page: they name no agent, no path and nothing
/// the pane host wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WipeFailure {
    pub message: String,
    /// trying again changes nothing
    pub is_final: bool,
    /// error id and HTTP status
    pub log: String,
}

pub const HOST_UNREACHABLE: &str = "pane host unreachable";
pub const HOST_FAILED: &str = "pane host could not remove the home";
pub const HOST_REFUSED: &str = "pane host refused the removal";
pub const MODULE_REFUSED: &str = "module refused the report";
pub const STILL_REFERENCED: &str =
    "something else still points to the agent, its session, its snapshot or its room";

/// What the failure list says of `tasks.part_reserved` beside the id.
pub const TASK_RESERVED: &str = "a task of another module hangs at the agent, its session, its \
                                 snapshot or its room; that module has to take it off, then try \
                                 again";
/// What the failure list says of `flotte.foreign_type` beside the id.
pub const FOREIGN_TYPE: &str = "a type of another module hangs at the agent, its session, its \
                                snapshot or its fleet; it has to be detached there, then try again";

/// An error id for the log; anything that is none is left out.
fn plain_id(id: &str) -> &str {
    let ok = !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.'));
    if ok { id } else { "none" }
}

/// Whether `id` has the form of an error id of the kernel or a module: words of `a-z`, `0-9` and `_`
/// that begin with a letter, at least two, joined by dots, at most 64 characters in all.
fn error_id_form(id: &str) -> bool {
    let word = |w: &str| {
        w.starts_with(|c: char| c.is_ascii_lowercase())
            && w.bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
    };
    id.len() <= 64 && id.contains('.') && id.split('.').all(word)
}

/// What the failure list says of a refused report: the error id as the reason, and nothing else of
/// the answer. Anything that has not the form of an error id is left out. The refusals somebody
/// outside this module has to clear say so: until then no attempt goes through.
pub fn module_refused(id: &str) -> String {
    let why = match id {
        "object.referenced" => STILL_REFERENCED,
        "tasks.part_reserved" => TASK_RESERVED,
        "flotte.foreign_type" => FOREIGN_TYPE,
        _ if error_id_form(id) => return format!("{MODULE_REFUSED} ({id})"),
        _ => return MODULE_REFUSED.into(),
    };
    format!("{MODULE_REFUSED} ({id}): {why}")
}

/// Judges the pane host's answer to a removal; an agent it does not know is removed.
pub fn wipe_try(r: Result<(), HostError>) -> Result<(), WipeFailure> {
    let failure = |message: &str, is_final, log| {
        Err(WipeFailure {
            message: message.into(),
            is_final,
            log,
        })
    };
    match r {
        Ok(()) => Ok(()),
        Err(e) if e.is("not_found") => Ok(()),
        Err(HostError::Down(_)) => {
            failure(HOST_UNREACHABLE, false, "pane host: no connection".into())
        }
        Err(HostError::NoAnswer(_)) => {
            failure(HOST_UNREACHABLE, false, "pane host: no answer".into())
        }
        Err(HostError::Refused { status, error, .. }) => {
            let log = format!("pane host: HTTP {status} {}", plain_id(&error));
            if status >= 500 {
                failure(HOST_FAILED, false, log)
            } else {
                failure(HOST_REFUSED, true, log)
            }
        }
    }
}

/// The HTTP status of a refusal. The core client gives `rights.denied`, which the kernel answers
/// with 404, as `Error::Auth`.
fn status_of(e: &Error) -> Option<u16> {
    match e {
        Error::Refused { status, .. } | Error::Auth { status, .. } => Some(*status),
        Error::Infra(_) => None,
    }
}

/// The kernel's or the module's refusal of a report, for the log.
fn refusal(e: &Error) -> String {
    let status = status_of(e).map_or("none".into(), |s| s.to_string());
    format!("reportWipe: HTTP {status} {}", plain_id(e.error_id()))
}

pub struct Config {
    pub server: String,
    pub token_file: PathBuf,
    pub socket: PathBuf,
    /// The fleet; found through the drone's account when not given.
    pub fleet: Option<String>,
}

pub struct Drone {
    pub client: Client,
    pub host: PaneHost,
    pub token_file: PathBuf,
    pub fleet: String,
    /// by session id
    pub agents: Mutex<BTreeMap<String, Agent>>,
    token_read: Mutex<Instant>,
    /// why the drone ends, once it knows
    stop: Mutex<Option<Stop>>,
    /// the parts whose open jobs are read every few seconds instead of waiting for events
    scanning: Mutex<BTreeSet<Part>>,
    /// the parts whose filter the kernel does not know for this drone, as when it was taken off its
    /// fleet, with how often in a row it said so
    away: Mutex<BTreeMap<Part, u32>>,
    /// the key codes are sealed to; made at start, never stored
    seal: SealKey,
    /// the parameters of the last `registerDrone` that went through
    registration: Mutex<Option<Value>>,
    /// the last error of registering again, logged once
    register_error: Mutex<Option<String>>,
    /// the jobs in hand, the last ones taken, the rounds after conflicts
    book: Mutex<Book>,
    /// one enrolment job per [`ENROLL_EVERY`], none while one is redeemed
    enroll_turn: Mutex<EnrollTurn>,
    /// open enrolment jobs that came before their turn, with when they were requested
    deferred: Mutex<BTreeMap<Slot, String>>,
    /// claimed enrolment jobs to the enrolment worker
    enrolments: Mutex<Sender<Enrolment>>,
    /// taken by the enrolment worker when it starts
    enrolments_in: Mutex<Option<Receiver<Enrolment>>>,
    /// the locks on removals the drone holds
    held: Mutex<HeldLocks>,
    /// how long a removal's lock is held before it is refreshed
    wipe_refresh: Duration,
    /// claims that met a held object
    claims: Mutex<BTreeMap<Slot, PutOff>>,
    /// reports that met a held object
    reports: Mutex<BTreeMap<Slot, Remembered>>,
    /// by session, the rounds in which a removal's report met `version.changed` to the end
    wipes_overtaken: Mutex<BTreeMap<String, u32>>,
    /// one second of the waits for held objects (shorter in tests)
    second: Duration,
}

/// Lists the ids of a type's objects, page by page.
pub fn list_ids(client: &Client, ty: &str, filter: Option<&str>) -> Result<Vec<String>, Error> {
    let mut ids = Vec::new();
    let mut after: Option<String> = None;
    loop {
        let mut path = format!("/v1/types/{ty}/objects?limit={LIST_PAGE}");
        if let Some(w) = filter {
            path.push_str(&format!("&where={w}"));
        }
        if let Some(a) = &after {
            path.push_str(&format!("&after={a}"));
        }
        let r = client.get(&path)?;
        let page: Vec<String> = r
            .body
            .as_array()
            .into_iter()
            .flatten()
            .map(id_of)
            .filter(|i| !i.is_empty())
            .collect();
        let full = page.len() >= LIST_PAGE;
        after = page.last().cloned();
        ids.extend(page);
        if !full || after.is_none() {
            return Ok(ids);
        }
    }
}

/// Reads objects with their references, in batches the kernel accepts; unreadable ones are left
/// out.
pub fn batch(client: &Client, ids: &[String]) -> Result<Vec<Value>, Error> {
    let mut out = Vec::new();
    for chunk in ids.chunks(BATCH_REFS) {
        let r = client.post(
            "/v1/objects/batch",
            &json!({ "ids": chunk, "references": true }),
            None,
        )?;
        out.extend(
            r.body
                .get("objects")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
        );
    }
    Ok(out)
}

/// Objects by id.
fn by_id(objects: Vec<Value>) -> BTreeMap<String, Value> {
    objects.into_iter().map(|o| (id_of(&o), o)).collect()
}

fn pause(attempt: &mut u32) {
    let s = Duration::from_secs(1u64 << (*attempt).min(5)).min(RETRY_MAX);
    *attempt += 1;
    std::thread::sleep(s);
}

fn is_auth(e: &Error) -> bool {
    is_bearer_refused(e) || matches!(e, Error::Auth { status: 401, .. })
}

/// Takes a job in hand for as long as it lives.
struct InHand<'a> {
    book: &'a Mutex<Book>,
    key: JobKey,
}

/// Takes a removal in hand for as long as it lives.
struct RemovalInHand<'a> {
    book: &'a Mutex<Book>,
    session: &'a str,
}

impl Drop for RemovalInHand<'_> {
    fn drop(&mut self) {
        lock(self.book).end_removal(self.session);
    }
}

impl Drop for InHand<'_> {
    fn drop(&mut self) {
        lock(self.book).end(&self.key);
    }
}

impl Drone {
    /// Reads the token, checks it with the kernel, finds the fleet. Infrastructure errors are
    /// tried again; it ends only on a refused token or a missing fleet.
    pub fn connect(cfg: &Config) -> Result<Drone, Stop> {
        let client = Client::from_token_file(&cfg.server, &cfg.token_file)
            .map_err(|e| Stop::Token(format!("token file: {}", e.kind())))?;
        let mut attempt = 0;
        let me = loop {
            let mut me = client.drone_me();
            if me.as_ref().is_err_and(is_auth) {
                // a token being replaced: read the file once more
                if let Ok(Reload::Taken) = client.reload_token_file(&cfg.token_file) {
                    let _ = client.confirm_token();
                }
                me = client.drone_me();
            }
            match me {
                Ok(v) => break v,
                Err(e) if is_auth(&e) || e.error_id() == "drone.not_a_drone" => {
                    return Err(Stop::Token(e.to_string()));
                }
                Err(e) => {
                    log(&format!("drone account: {e}; trying again"));
                    pause(&mut attempt);
                }
            }
        };
        let account = me
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let fleet = match &cfg.fleet {
            Some(f) => f.clone(),
            None => {
                let mut attempt = 0;
                let fleets = loop {
                    match list_ids(&client, FLEET, None).and_then(|ids| batch(&client, &ids)) {
                        Ok(f) => break f,
                        Err(e) if is_auth(&e) => return Err(Stop::Token(e.to_string())),
                        Err(e) => {
                            log(&format!("fleets: {e}; trying again"));
                            pause(&mut attempt);
                        }
                    }
                };
                let mine: Vec<String> = fleets
                    .iter()
                    .filter(|f| first_ref(f, "drone").as_deref() == Some(account.as_str()))
                    .map(id_of)
                    .collect();
                match mine.as_slice() {
                    [one] => one.clone(),
                    [] => {
                        return Err(Stop::Fleet(
                            "this drone account is bound to no fleet".into(),
                        ));
                    }
                    _ => {
                        return Err(Stop::Fleet(
                            "this drone account is bound to several fleets; give one".into(),
                        ));
                    }
                }
            }
        };
        let (enrolments, enrolments_in) = channel();
        Ok(Drone {
            client,
            host: PaneHost::new(&cfg.socket),
            token_file: cfg.token_file.clone(),
            fleet,
            agents: Mutex::new(BTreeMap::new()),
            token_read: Mutex::new(Instant::now()),
            stop: Mutex::new(None),
            scanning: Mutex::new(BTreeSet::new()),
            away: Mutex::default(),
            seal: SealKey::generate(),
            registration: Mutex::new(None),
            register_error: Mutex::new(None),
            book: Mutex::new(Book::default()),
            enroll_turn: Mutex::new(EnrollTurn::new(ENROLL_EVERY)),
            deferred: Mutex::new(BTreeMap::new()),
            enrolments: Mutex::new(enrolments),
            enrolments_in: Mutex::new(Some(enrolments_in)),
            held: Mutex::new(HeldLocks::default()),
            wipe_refresh: WIPE_REFRESH_EVERY,
            claims: Mutex::new(BTreeMap::new()),
            reports: Mutex::new(BTreeMap::new()),
            wipes_overtaken: Mutex::default(),
            second: Duration::from_secs(1),
        })
    }

    /// Why the drone ends, once a lasting refusal said so.
    pub fn stopped(&self) -> Option<Stop> {
        lock(&self.stop).take()
    }

    fn give_up(&self, s: Stop) {
        let mut stop = lock(&self.stop);
        if stop.is_none() {
            *stop = Some(s);
        }
    }

    /// Reads the token file; whether a new token was taken.
    fn reload_token(&self) -> bool {
        *lock(&self.token_read) = Instant::now();
        match self.client.reload_token_file(&self.token_file) {
            Ok(Reload::Taken) => match self.client.confirm_token() {
                Ok(TokenCheck::RolledBack) => {
                    log("the new token was refused; keeping the previous one");
                    false
                }
                Ok(_) => {
                    log("took a new token");
                    true
                }
                Err(e) => {
                    log(&format!("confirming the new token: {e}"));
                    true
                }
            },
            Ok(_) => false,
            Err(e) => {
                log(&format!("token file: {}", e.kind()));
                false
            }
        }
    }

    /// After a refused bearer: true when a new token was taken and the call may be repeated;
    /// otherwise the drone ends.
    fn renew_or_stop(&self, e: &Error) -> bool {
        if self.reload_token() {
            return true;
        }
        self.give_up(Stop::Token(e.to_string()));
        false
    }

    /// Reads the token file when it is due.
    pub fn token_due(&self) {
        let due = lock(&self.token_read).elapsed() >= TOKEN_EVERY;
        if due {
            let _ = self.reload_token();
        }
    }

    /// A module operation; on a refused bearer the token file is read at once and the call
    /// repeated once.
    pub fn op(&self, op: &str, body: Value, key: &str) -> Result<Value, Error> {
        self.op_with(op, body, key, None)
    }

    /// Calls the kernel; on a refused bearer the token file is read at once and the call repeated
    /// once.
    fn with_token<T>(&self, call: impl Fn() -> Result<T, Error>) -> Result<T, Error> {
        let mut r = call();
        if let Err(e) = &r
            && is_auth(e)
            && self.renew_or_stop(e)
        {
            r = call();
            if let Err(e) = &r
                && is_auth(e)
            {
                self.give_up(Stop::Token(e.to_string()));
            }
        }
        r
    }

    /// [`Drone::op`], with the lock the drone holds on the object, if any.
    fn op_with(
        &self,
        op: &str,
        body: Value,
        key: &str,
        held: Option<&str>,
    ) -> Result<Value, Error> {
        let r = self.with_token(|| {
            self.client
                .module_op("flotte", op, &body, key, held.map(|l| (l, false)))
        });
        if let Err(e) = &r {
            match e.error_id() {
                "flotte.not_bound" | "flotte.fleet_retired" => {
                    self.give_up(Stop::Fleet(e.to_string()))
                }
                "flotte.drone_outdated" => self.give_up(Stop::Outdated(e.to_string())),
                _ => {}
            }
        }
        r.map(|x| x.body)
    }

    /// One `registerDrone`; on success the agent table is filled from the answer.
    fn register_with(&self, body: &Value) -> Result<(), Error> {
        let started = now_ms().to_string();
        let key = idempotency_key(&["flotte", "registerDrone", &self.fleet, &started]);
        let v = self.op("registerDrone", body.clone(), &key)?;
        *lock(&self.registration) = Some(body.clone());
        // bound again: whoever waits for that looks at once
        lock(&self.away).clear();
        let mut agents = lock(&self.agents);
        agents.clear();
        for s in v
            .get("sessions")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let text = |k: &str| s.get(k).and_then(Value::as_str).unwrap_or("").to_string();
            let a = Agent {
                id: text("agent"),
                session: text("session"),
                name: text("name"),
                slot: s.get("slot").and_then(Value::as_i64).unwrap_or(-1),
                profile: text("profile"),
                debounce: Debounce::new(&text("state"), &text("paneRef")),
            };
            agents.insert(a.session.clone(), a);
        }
        log(&format!(
            "registered with {} agent(s), {} profile(s)",
            agents.len(),
            body.get("profiles")
                .and_then(Value::as_array)
                .map_or(0, Vec::len)
        ));
        Ok(())
    }

    /// `registerDrone` with the pane host's profiles; fills the agent table. Other errors than a
    /// refused token, an unbound or a retired fleet, or an outdated drone are tried again.
    pub fn register(&self) -> Result<(), Stop> {
        let mut attempt = 0;
        loop {
            let profiles = self.host.profiles().unwrap_or_else(|e| {
                log(&format!("profiles: {e}"));
                Vec::new()
            });
            let body = json!({ "fleet": self.fleet, "profiles": profiles, "droneVersion": VERSION, "sealKey": self.seal.public_b64() });
            match self.register_with(&body) {
                Ok(()) => break,
                Err(e) if is_auth(&e) => return Err(Stop::Token(e.to_string())),
                Err(e) if ["flotte.not_bound", "flotte.fleet_retired"].contains(&e.error_id()) => {
                    return Err(Stop::Fleet(e.to_string()));
                }
                Err(e) if e.error_id() == "flotte.drone_outdated" => {
                    return Err(Stop::Outdated(e.to_string()));
                }
                Err(e) => {
                    log(&format!("registerDrone: {e}; trying again"));
                    pause(&mut attempt);
                }
            }
        }
        // a refusal during the attempts that was not lasting is forgotten
        lock(&self.stop).take();
        Ok(())
    }

    /// The agent of a session, read from the kernel when the drone does not know it yet.
    pub fn agent_of(&self, session: &str) -> Option<Agent> {
        if let Some(a) = lock(&self.agents).get(session) {
            return Some(a.clone());
        }
        let s = batch(&self.client, &[session.to_string()])
            .ok()?
            .into_iter()
            .next()?;
        let agent_id = first_ref(&s, "agent")?;
        let a = batch(&self.client, std::slice::from_ref(&agent_id))
            .ok()?
            .into_iter()
            .next()?;
        let agent = Agent {
            id: agent_id,
            session: session.to_string(),
            name: attr_str(&a, AGENT, "name"),
            slot: attr_i64(&a, AGENT, "slot").unwrap_or(-1),
            profile: attr_str(&a, AGENT, "profile"),
            debounce: Debounce::new(
                &attr_str(&s, SESSION, "state"),
                &attr_str(&s, SESSION, "paneRef"),
            ),
        };
        if !rules::name_ok(&agent.name) {
            return None;
        }
        lock(&self.agents).insert(session.to_string(), agent.clone());
        Some(agent)
    }

    /// Reads one session with its references; `None` when it is gone or not readable.
    fn read_session(&self, session: &str) -> Result<Option<Value>, Error> {
        Ok(batch(&self.client, &[session.to_string()])?
            .into_iter()
            .find(|o| id_of(o) == session))
    }

    /// A claim or report of a job. After `version.changed` the session is read again: while it
    /// still carries the job, the call is repeated with the same key, [`VERSION_RETRIES`] times at
    /// once and then later, as after `lock.held`.
    fn job_call(&self, op: &str, key: &JobKey, body: Value, idem: &str) -> Answer {
        let mut tries = 0;
        loop {
            match self.op(op, body.clone(), idem) {
                Ok(v) => {
                    lock(&self.book).succeeded(&key.session);
                    return Answer::Ok(v);
                }
                Err(e) if is_conflict(e.error_id()) => {
                    log(&format!("{op} {key}: {}", e.error_id()));
                    return Answer::Conflict;
                }
                Err(e) if e.error_id() == SECRET_RESULT => {
                    log(&format!("{op} {key}: the answer got lost"));
                    lock(&self.book).succeeded(&key.session);
                    return Answer::Lost;
                }
                Err(e) if passing(&e) => {
                    log(&format!("{op} {key}: {}; later", e.error_id()));
                    return Answer::Held;
                }
                Err(e) if overtaken(&e) => {
                    let read = self
                        .read_session(&key.session)
                        .map(|o| o.and_then(|o| part_view(&o, key.part)))
                        .map_err(|_| ());
                    match after_version_changed(
                        tries,
                        key,
                        read.as_ref().map(Option::as_ref).map_err(|_| ()),
                    ) {
                        AfterVersionChanged::Again => tries += 1,
                        AfterVersionChanged::Superseded => {
                            log(&format!("{op} {key}: version.changed, job replaced"));
                            return Answer::Conflict;
                        }
                        AfterVersionChanged::Later => {
                            log(&format!("{op} {key}: version.changed; later"));
                            return Answer::Held;
                        }
                    }
                }
                Err(e) => {
                    log(&format!("{op} {key}: {e}"));
                    return Answer::Failed;
                }
            }
        }
    }

    /// Claims a job; the claim's answer, or what to do instead. `None`: the job is claimed, but
    /// the answer got lost on its way. The kernel never gives it again (it carries the input or
    /// the sealed code), so nothing is typed and nothing redeemed.
    fn claim(&self, key: &JobKey) -> Result<Option<Value>, Next> {
        let first = Instant::now();
        let answer = self.job_call("claimJob", key, key.claim_body(), &key.claim_key());
        {
            let mut claims = lock(&self.claims);
            if matches!(answer, Answer::Held) {
                claims
                    .entry(key.slot())
                    .or_insert_with(|| PutOff::new(key, first))
                    .again(self.second);
                return Err(Next::Done);
            }
            claims.remove(&key.slot());
        }
        match answer {
            Answer::Ok(v) => {
                lock(&self.book).taken(key);
                Ok(Some(v))
            }
            Answer::Lost => {
                lock(&self.book).taken(key);
                Ok(None)
            }
            Answer::Conflict => Err(Next::Reread),
            Answer::Held | Answer::Failed => Err(Next::Done),
        }
    }

    /// Claims again what was put off, once it is due and while the session still carries the
    /// job open, and carries it out; an input only within [`KEYS_PUT_OFF_S`].
    pub fn retry_claims(&self) {
        let now = Instant::now();
        let keys: Vec<JobKey> = lock(&self.claims)
            .iter()
            .filter(|(_, p)| p.due <= now)
            .map(|((session, part, seq), p)| JobKey {
                session: session.clone(),
                part: *part,
                seq: *seq,
                requested_at: p.requested_at.clone(),
            })
            .collect();
        if keys.is_empty() {
            return;
        }
        let Some(sessions) = self.read_sessions(&keys) else {
            return;
        };
        let (keep, mut dropped) = sift(&keys, &sessions, &["open"]);
        let (late, keep): (Vec<PartView>, Vec<PartView>) = keep.into_iter().partition(|v| {
            v.kind == "keys"
                && lock(&self.claims)
                    .get(&v.key.slot())
                    .is_some_and(|p| p.first.elapsed() >= self.second * KEYS_PUT_OFF_S)
        });
        dropped.extend(late.into_iter().map(|v| v.key));
        for k in dropped {
            log(&format!("claimJob {k}: given up; nothing was carried out"));
            lock(&self.claims).remove(&k.slot());
        }
        for v in keep {
            if self.handle_part(&v) == Next::Reread {
                self.after_conflict(&v.key.session);
            }
        }
    }

    /// Reports a job's outcome. When the module's objects are held or written just now, the report
    /// is remembered and made again ([`Drone::retry_reports`]): what was done must not end as
    /// "unknown", or somebody types it twice.
    fn report(&self, key: &JobKey, outcome: Value) -> Next {
        let first = Instant::now();
        match self.report_once(key, &outcome) {
            Answer::Ok(_) => Next::Done,
            Answer::Conflict => Next::Reread,
            Answer::Lost | Answer::Failed => Next::Done,
            Answer::Held => {
                // a snapshot stays open until it is reported: not taken a second time
                lock(&self.book).taken(key);
                let mut put_off = PutOff::new(key, first);
                put_off.again(self.second);
                let r = Remembered {
                    put_off,
                    outcome,
                    in_call: false,
                };
                lock(&self.reports).insert(key.slot(), r);
                Next::Done
            }
        }
    }

    fn report_once(&self, key: &JobKey, outcome: &Value) -> Answer {
        let done = outcome.get("outcome").and_then(Value::as_str).unwrap_or("");
        let answer = self.job_call(
            "reportJob",
            key,
            key.report_body(outcome.clone()),
            &key.report_key(done),
        );
        if key.part == Part::Screen && matches!(answer, Answer::Ok(_)) {
            lock(&self.book).taken(key);
        }
        answer
    }

    /// Makes the remembered reports that are due again, each with its own key; when the drone
    /// ends, all of them.
    pub fn retry_reports(&self) {
        let all = lock(&self.held).ending;
        let due: Vec<(JobKey, Value)> = lock(&self.reports)
            .iter_mut()
            .filter(|(_, r)| !r.in_call && (all || r.put_off.due <= Instant::now()))
            .map(|((session, part, seq), r)| {
                r.in_call = true;
                let key = JobKey {
                    session: session.clone(),
                    part: *part,
                    seq: *seq,
                    requested_at: r.put_off.requested_at.clone(),
                };
                (key, r.outcome.clone())
            })
            .collect();
        for (key, outcome) in due {
            let answer = self.report_once(&key, &outcome);
            let mut reports = lock(&self.reports);
            if matches!(answer, Answer::Held)
                && let Some(r) = reports.get_mut(&key.slot())
                && r.put_off.first.elapsed() < self.second * REPORT_PUT_OFF_S
            {
                r.in_call = false;
                r.put_off.again(self.second);
                continue;
            }
            reports.remove(&key.slot());
            drop(reports);
            match answer {
                Answer::Ok(_) => {
                    log(&format!("reportJob {key}: taken late"));
                    // what the listing saw meanwhile may have been refused or overtaken: the next
                    // one reports the state anew
                    if let Some(a) = lock(&self.agents).get_mut(&key.session) {
                        a.debounce = Debounce::default();
                    }
                }
                Answer::Conflict => self.after_conflict(&key.session),
                _ => log(&format!("reportJob {key}: given up")),
            }
        }
    }

    fn failed(error: &str) -> Value {
        json!({ "outcome": "failed", "error": error })
    }

    fn host_failure(e: &HostError) -> Value {
        match e {
            HostError::Down(_) | HostError::NoAnswer(_) => Self::failed("host_down"),
            e if e.is("pane_changed") || e.is("pane_dead") => Self::failed("pane_changed"),
            e if e.is("not_found") => Self::failed("not_running"),
            _ => Self::failed("rejected"),
        }
    }

    /// Handles what is open at a session as read, for the given parts. When a job was replaced
    /// under the drone, the session is read again and what is open then is handled, at most
    /// [`CONFLICT_ROUNDS`] times in a row.
    pub fn handle_session(&self, session: &Value, parts: &[Part]) {
        let id = id_of(session);
        let mut current = session.clone();
        let mut parts = parts;
        loop {
            let mut again = false;
            for &p in parts {
                if let Some(v) = part_view(&current, p)
                    && v.state == "open"
                    && self.handle_part(&v) == Next::Reread
                {
                    again = true;
                }
            }
            if !again {
                return;
            }
            match self.read_again(&id) {
                Some(o) => current = o,
                None => return,
            }
            parts = &Part::ALL[..];
        }
    }

    /// After a conflict: the session read again, unless it was read often enough in a row.
    fn read_again(&self, session: &str) -> Option<Value> {
        if !lock(&self.book).conflict(session) {
            log(&format!(
                "session {session}: jobs replaced {CONFLICT_ROUNDS} times in a row; giving up for now"
            ));
            return None;
        }
        match self.read_session(session) {
            Ok(o) => o,
            Err(e) => {
                log(&format!("session {session}: {e}"));
                None
            }
        }
    }

    /// After a conflict outside [`Drone::handle_session`]: reads the session again and handles
    /// what is open.
    fn after_conflict(&self, session: &str) {
        if let Some(o) = self.read_again(session) {
            self.handle_session(&o, &Part::ALL);
        }
    }

    /// Carries one open job out, unless it is in hand already or was taken before.
    fn handle_part(&self, v: &PartView) -> Next {
        let key = &v.key;
        if !lock(&self.book).begin(key) {
            return Next::Done;
        }
        let _in_hand = InHand {
            book: &self.book,
            key: key.clone(),
        };
        let session = &key.session;
        let Some(agent) = self.agent_of(session) else {
            log(&format!("job {key}: session unknown"));
            return Next::Done;
        };
        if key.part == Part::Screen {
            let outcome = if v.pane_ref.is_empty() {
                Self::failed("not_running")
            } else {
                match self.host.capture(&agent.name, &v.pane_ref) {
                    Ok(c) => {
                        json!({ "outcome": "done", "screen": c.content, "paneRef": v.pane_ref })
                    }
                    Err(e) => Self::host_failure(&e),
                }
            };
            return self.report(key, outcome);
        }
        match v.kind.as_str() {
            "start" => {
                let c = match self.claim(key) {
                    Ok(c) => c,
                    Err(n) => return n,
                };
                // ids of the kernel, no secrets: the agent registers its pane with them
                let text =
                    |c: &Value, k: &str| c.get(k).and_then(Value::as_str).unwrap_or("").to_string();
                let (sid, account) = match c {
                    Some(c) => (text(&c, "session"), text(&c, "account")),
                    // the answer got lost: the session names its account itself
                    None => match self.read_session(session) {
                        // the agent may be being removed since: its home is not made again
                        Ok(Some(s)) if attr(&s, WIPE_JOB, "wipeRequestedAt").is_none() => {
                            (session.clone(), attr_str(&s, SESSION, "accountId"))
                        }
                        _ => return self.report(key, Self::failed(NOT_DELIVERED)),
                    },
                };
                let create = || {
                    self.host
                        .create(&agent.name, agent.slot, &agent.profile, &sid, &account)
                };
                let mut r = create();
                if r.as_ref().is_err_and(|e| e.is("exists")) {
                    // a dead pane of an earlier run still counts as a session
                    let _ = self.host.stop(&agent.name);
                    r = create();
                }
                let outcome = match r {
                    Ok(started) => {
                        if !started.registered {
                            // only in the trace: the page sees it on the session's reference
                            log(&format!(
                                "start {key}: pane of {} not registered ({})",
                                agent.name, started.reason
                            ));
                        }
                        self.set_reported(session, "running", &started.pane_ref);
                        json!({ "outcome": "done", "state": "running", "paneRef": started.pane_ref })
                    }
                    Err(e) => Self::host_failure(&e),
                };
                self.report(key, outcome)
            }
            "stop" => {
                if let Err(n) = self.claim(key) {
                    return n;
                }
                let outcome = match self.host.stop(&agent.name) {
                    Ok(()) => json!({ "outcome": "done" }),
                    Err(e) if e.is("not_found") => json!({ "outcome": "done" }),
                    Err(e) => Self::host_failure(&e),
                };
                if outcome["outcome"] == "done" {
                    self.set_reported(session, "stopped", "");
                }
                self.report(key, outcome)
            }
            "keys" => {
                let c = match self.claim(key) {
                    Ok(Some(c)) => c,
                    Ok(None) => return self.report(key, Self::failed(NOT_DELIVERED)),
                    Err(n) => return n,
                };
                let payload = c.get("payload").and_then(Value::as_str).unwrap_or("");
                let enter = c.get("enter").and_then(Value::as_bool).unwrap_or(false);
                let pane_ref = c.get("paneRef").and_then(Value::as_str).unwrap_or("");
                let outcome = if rules::check_keys(payload).is_err() || pane_ref.is_empty() {
                    Self::failed("rejected")
                } else {
                    let mut r = if payload.is_empty() {
                        Ok(())
                    } else {
                        self.host.text(&agent.name, pane_ref, payload)
                    };
                    if r.is_ok() && enter {
                        r = self.host.key(&agent.name, pane_ref, "Enter");
                    }
                    match r {
                        Ok(()) => self.after_keys(&agent.name, pane_ref),
                        Err(e) => Self::host_failure(&e),
                    }
                };
                self.report(key, outcome)
            }
            "enroll" => self.enroll(key, &agent),
            other => {
                log(&format!("job {key}: unknown kind {other:?}"));
                Next::Done
            }
        }
    }

    /// An enrolment job: claimed only in its turn (else kept for later) and handed to the
    /// enrolment worker. Without a worker (it ended) the job is carried out here.
    fn enroll(&self, key: &JobKey, agent: &Agent) -> Next {
        let previous = {
            let mut turn = lock(&self.enroll_turn);
            match turn.take(Instant::now()) {
                Ok(p) => p,
                Err(()) => {
                    lock(&self.deferred).insert(key.slot(), key.requested_at.clone());
                    return Next::Done;
                }
            }
        };
        let claimed = self.claim(key);
        lock(&self.deferred).remove(&key.slot());
        let c = match claimed {
            Ok(Some(c)) => c,
            // nothing is redeemed: the turn is free, the code stays with the module
            Ok(None) => {
                lock(&self.enroll_turn).give_back(previous);
                return self.report(key, Self::failed(NOT_DELIVERED));
            }
            Err(n) => {
                lock(&self.enroll_turn).give_back(previous);
                return n;
            }
        };
        let text = |k: &str| c.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let of_agent = |k: &str| c.get("agent").and_then(|a| a.get(k));
        let task = Enrolment {
            job: key.clone(),
            agent_id: of_agent("id")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(&agent.id)
                .to_string(),
            name: of_agent("name")
                .and_then(Value::as_str)
                .filter(|n| rules::name_ok(n))
                .unwrap_or(&agent.name)
                .to_string(),
            slot: of_agent("slot")
                .and_then(Value::as_i64)
                .unwrap_or(agent.slot),
            account: text("account"),
            via: text("via"),
            sealed: text("sealed"),
        };
        let sent = lock(&self.enrolments).send(task);
        if let Err(back) = sent {
            log(&format!(
                "enroll {key}: no enrolment worker; carrying it out here"
            ));
            return self.carry_enrolment(back.0);
        }
        Next::Done
    }

    /// The enrolment worker: carries out the claimed enrolment jobs one after the other, until
    /// the drone ends (a redemption still running then is abandoned). Run it on a thread of its
    /// own; a second call returns at once.
    pub fn run_enrolments(&self) {
        let Some(jobs) = lock(&self.enrolments_in).take() else {
            return;
        };
        for task in jobs {
            let session = task.job.session.clone();
            if self.carry_enrolment(task) == Next::Reread {
                self.after_conflict(&session);
            }
        }
    }

    /// Opens the code, has the pane host redeem it and reports the enroller's exit code with the
    /// job's own sequence number; then the turn is free again (also if this panics). The code
    /// lives only in a buffer that is wiped when dropped, and is in no trace.
    fn carry_enrolment(&self, task: Enrolment) -> Next {
        struct Free<'a>(&'a Mutex<EnrollTurn>);
        impl Drop for Free<'_> {
            fn drop(&mut self) {
                lock(self.0).done();
            }
        }
        let _free = Free(&self.enroll_turn);
        let (key, name) = (&task.job, &task.name);
        let outcome = match self.seal.open(&task.sealed, &task.agent_id) {
            Err(e) => {
                log(&format!("enroll {key}: the code cannot be opened ({e:?})"));
                Self::failed("stale_key")
            }
            Ok(code) => {
                let r =
                    self.host
                        .redeem(name, task.slot, &task.account, &code, &task.via, now_ms());
                drop(code);
                match r {
                    Ok(r) => {
                        log(&format!("enroll {key}: {name}: enroller exit {}", r.exit));
                        enroll_outcome(r)
                    }
                    Err(e) => {
                        log(&format!("enroll {key}: {name}: {e}"));
                        enroll_host_failure(&e)
                    }
                }
            }
        };
        self.report(key, outcome)
    }

    /// Reads the sessions of kept jobs; `None` when they could not be read.
    fn read_sessions(&self, keys: &[JobKey]) -> Option<BTreeMap<String, Value>> {
        let ids: Vec<String> = keys
            .iter()
            .map(|k| k.session.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        match batch(&self.client, &ids) {
            Ok(objects) => Some(by_id(objects)),
            Err(e) => {
                log(&format!("sessions of kept jobs: {e}"));
                None
            }
        }
    }

    /// Looks at the deferred enrolment jobs again once their turn has come: a job the session
    /// still carries open is carried out; one it no longer carries (replaced, closed, gone) is
    /// dropped without a report.
    pub fn retry_deferred(&self) {
        let keys: Vec<JobKey> = lock(&self.deferred)
            .iter()
            .map(|((session, part, seq), requested_at)| JobKey {
                session: session.clone(),
                part: *part,
                seq: *seq,
                requested_at: requested_at.clone(),
            })
            .collect();
        if keys.is_empty() || !lock(&self.enroll_turn).ready(Instant::now()) {
            return;
        }
        let Some(sessions) = self.read_sessions(&keys) else {
            return;
        };
        let (keep, dropped) = sift(&keys, &sessions, &["open"]);
        {
            let mut d = lock(&self.deferred);
            for k in &dropped {
                d.remove(&k.slot());
            }
        }
        for k in dropped {
            log(&format!("enroll {k}: no longer open; dropped"));
        }
        for v in keep {
            if self.handle_part(&v) == Next::Reread {
                self.after_conflict(&v.key.session);
            }
        }
    }

    /// Carries out the removals that wait, one after the other, each with a lock of its own: a
    /// lock that runs out counts an attempt only at the session the drone was at. The kernel
    /// leaves out what is in its waiting time or failed for good, and gives a paused drone nothing.
    /// What the drone leaves alone without reporting an attempt stays locked until the round ends:
    /// given free at once, the kernel would hand it out again as the next one.
    /// It takes none of the round's places, up to [`LEFT_PER_RECONCILE`]. All locks of the round are
    /// refreshed every [`WIPE_REFRESH_EVERY`], however short each removal is.
    pub fn run_wipes(&self) {
        let (working, ended) = channel::<()>();
        std::thread::scope(|s| {
            s.spawn(move || {
                while ended.recv_timeout(self.wipe_refresh) == Err(RecvTimeoutError::Timeout) {
                    self.refresh_held(&ended);
                }
            });
            // dropped when the round ends, also when it panics
            let _working = working;
            self.wipe_round();
        });
        self.release_left();
    }

    fn wipe_round(&self) {
        let mut settled = 0;
        while settled < WIPES_PER_RECONCILE {
            {
                let held = lock(&self.held);
                if held.ending || held.left.len() >= LEFT_PER_RECONCILE {
                    return;
                }
            }
            let r = self.with_token(|| self.client.lock_by_filter(WIPES_FILTER, 1, WIPE_LOCK_S));
            let granted = match r {
                Ok(granted) if granted.is_empty() => return,
                Ok(granted) => granted,
                Err(e) => {
                    log(&format!("removals: {e}"));
                    return;
                }
            };
            for g in granted {
                lock(&self.held).at = Some(g.lock.clone());
                let after = self.wipe(&g);
                let mut held = lock(&self.held);
                held.at = None;
                match after {
                    Wiped::LeftAlone => held.left.push(g),
                    Wiped::Settled => settled += 1,
                }
            }
        }
    }

    /// Refreshes the lock of the removal the drone is at and those of the removals left alone. One
    /// the kernel refuses is gone: the drone does not ask for it again, nor release it.
    fn refresh_held(&self, ended: &Receiver<()>) {
        let locks: Vec<String> = {
            let held = lock(&self.held);
            let left = held.left.iter().map(|g| g.lock.clone());
            held.at.iter().cloned().chain(left).collect()
        };
        for id in locks {
            if ended.try_recv() == Err(TryRecvError::Disconnected) {
                return;
            }
            let Err(e) = self.with_token(|| self.client.refresh_lock(&id, WIPE_LOCK_S)) else {
                continue;
            };
            log(&format!("refreshing a removal's lock: {e}"));
            if !matches!(e, Error::Infra(_)) {
                let mut held = lock(&self.held);
                held.left.retain(|g| g.lock != id);
                if held.at.as_ref() == Some(&id) {
                    held.at = None;
                }
            }
        }
    }

    /// Gives the removals left alone free, each once, whoever comes first: the round or the end.
    fn release_left(&self) {
        let left = std::mem::take(&mut lock(&self.held).left);
        for g in &left {
            self.release(g);
        }
    }

    /// Before the drone ends: gives the removals it left alone free and takes no more, then makes
    /// the remembered reports until each is answered; whoever calls it waits only so long. The lock
    /// of the removal it is at stays: nobody knows how far that one came.
    pub fn let_go(&self) {
        lock(&self.held).ending = true;
        self.release_left();
        while !lock(&self.reports).is_empty() {
            self.retry_reports();
            std::thread::sleep(self.second / 2);
        }
    }

    /// One removal under its lock: has the pane host remove the agent's home and reports it to
    /// the module, or the failed attempt to the kernel. While a job of the agent is still in hand
    /// the removal waits for a later round, whatever the module says of that job by now.
    fn wipe(&self, g: &Granted) -> Wiped {
        let session = &g.object;
        if !lock(&self.book).begin_removal(session) {
            log(&format!(
                "removal {session}: a job of the agent still runs; later"
            ));
            return Wiped::LeftAlone;
        }
        let _in_hand = RemovalInHand {
            book: &self.book,
            session,
        };
        // what cannot be read cannot be judged: the lock runs out and counts as an attempt
        let read = match self.read_session(session) {
            Ok(Some(s)) => s,
            Ok(None) => return Wiped::LeftAlone,
            Err(e) => {
                log(&format!("removal {session}: {e}"));
                return Wiped::Settled;
            }
        };
        let Some(requested_at) = attr(&read, WIPE_JOB, "wipeRequestedAt").map(text_of) else {
            return Wiped::LeftAlone;
        };
        let Some(agent) = self.agent_of(session) else {
            log(&format!("removal {session}: agent not readable"));
            return Wiped::Settled;
        };
        // while the client cools down after a failure of the pane host the call fails at once
        if let Err(f) = wipe_try(self.host.remove(&agent.name)) {
            self.wipe_failed(g, &f);
            return Wiped::Settled;
        }
        let key = idempotency_key(&["flotte", "reportWipe", session, &requested_at]);
        let report = || {
            self.op_with(
                "reportWipe",
                json!({ "session": session }),
                &key,
                Some(&g.lock),
            )
        };
        // someone else holds the agent, the fleet or its account, or wrote one in between: the home
        // is gone, the drone's own lock stands (refreshed meanwhile), and the report goes through a
        // little later
        let others =
            |e: &Error| overtaken(e) || passing(e) && held_object(e) != Some(session.as_str());
        let mut r = report();
        for s in WIPE_REPORT_S {
            if !r.as_ref().is_err_and(others) {
                break;
            }
            std::thread::sleep(self.second * s);
            r = report();
        }
        let rounds = {
            let mut all = lock(&self.wipes_overtaken);
            match &r {
                Err(e) if overtaken(e) => {
                    let n = all.entry(session.clone()).or_default();
                    *n += 1;
                    *n
                }
                // held by someone else: says nothing about the writing
                Err(e) if others(e) => 0,
                _ => {
                    all.remove(session);
                    0
                }
            }
        };
        let e = match r {
            Ok(_) => {
                log(&format!("removal {session}: done"));
                lock(&self.agents).remove(session);
                return Wiped::Settled;
            }
            Err(e) => e,
        };
        log(&format!("removal {session}: {e}"));
        match e.error_id() {
            // no removal hangs there any more
            "flotte.job_closed" => return Wiped::LeftAlone,
            // written again and again for minutes: that is no passing conflict any more
            _ if rounds >= WIPE_OVERTAKEN_ROUNDS => self.report_refused(g, &e),
            // still held: a later round removes the home, which is gone, and reports again
            _ if others(&e) => return Wiped::LeftAlone,
            // the drone's own lock ran out, which the kernel counted
            "lock.held" | "lock.expired" => {}
            // reported already, or a refusal the kernel hides: the session tells which
            _ if status_of(&e) == Some(404) => match self.read_session(session) {
                Ok(None) => {
                    lock(&self.agents).remove(session);
                    return Wiped::LeftAlone;
                }
                Ok(Some(_)) => self.report_refused(g, &e),
                // nobody knows whether it is done: no report, no release
                Err(e) => log(&format!("removal {session}: {e}")),
            },
            _ => self.report_refused(g, &e),
        }
        Wiped::Settled
    }

    fn report_refused(&self, g: &Granted, e: &Error) {
        let f = WipeFailure {
            message: module_refused(e.error_id()),
            is_final: false,
            log: refusal(e),
        };
        self.wipe_failed(g, &f);
    }

    /// Reports a failed attempt to the kernel and gives the session free. No idempotency key: the
    /// kernel takes none here.
    fn wipe_failed(&self, g: &Granted, f: &WipeFailure) {
        let session = &g.object;
        let body = json!({
            "type": WIPE_JOB, "message": f.message, "final": f.is_final,
            "tool": "flotte-drone", "toolVersion": VERSION,
            "log": format!("{}; session {session}", f.log),
        });
        let path = format!("/v1/objects/{session}/fail");
        match self.with_token(|| self.client.post(&path, &body, None)) {
            Ok(r) if r.body["failed"] == json!(true) => {
                // tried again by a person, it starts anew
                lock(&self.wipes_overtaken).remove(session);
                log(&format!(
                    "removal {session}: {}; failed for good, see the kernel's failure list",
                    f.message
                ));
            }
            Ok(_) => log(&format!("removal {session}: {}", f.message)),
            Err(e) => {
                log(&format!("removal {session}: {}: {e}", f.message));
                if e.error_id() == "lock.held" {
                    return;
                }
            }
        }
        self.release(g);
    }

    /// Gives a removal's session free; a lock that is gone already is no error.
    fn release(&self, g: &Granted) {
        if let Err(e) = self.client.release_lock(&g.lock)
            && status_of(&e) != Some(404)
        {
            log(&format!("removal {}: releasing the lock: {e}", g.object));
        }
    }

    /// The outcome of typed keys: the screen a moment later, with the state the pane host sees.
    fn after_keys(&self, name: &str, pane_ref: &str) -> Value {
        std::thread::sleep(KEYS_SETTLE);
        let mut out = json!({ "outcome": "done", "paneRef": pane_ref });
        if let Ok(c) = self.host.capture(name, pane_ref) {
            out["screen"] = json!(c.content);
            if rules::REPORTED_STATES.contains(&c.state.as_str()) {
                out["state"] = json!(c.state);
            }
            if !c.pane_ref.is_empty() {
                out["paneRef"] = json!(c.pane_ref);
            }
        }
        out
    }

    fn set_reported(&self, session: &str, state: &str, pane_ref: &str) {
        if let Some(a) = lock(&self.agents).get_mut(session) {
            a.debounce.accepted(state, pane_ref);
        }
    }

    /// Reads every session with an open job of the part (at start, after `events.gone`, while
    /// there is no event stream, and at each reconcile); whether all of them were read. On a
    /// refused bearer the token file is read at once; when no new token is there, the drone ends.
    pub fn scan(&self, part: Part) -> bool {
        let open = list_ids(&self.client, SESSION, Some(part.open_where()))
            .and_then(|ids| batch(&self.client, &ids));
        match open {
            Ok(sessions) => {
                for s in &sessions {
                    self.handle_session(s, &[part]);
                }
                true
            }
            Err(e) => {
                log(&format!("open {}: {e}", part.what()));
                if is_auth(&e) {
                    let _ = self.renew_or_stop(&e);
                }
                false
            }
        }
    }

    /// The safety net besides the event streams: reads both filters whole and handles what is
    /// open and not in hand; then looks at the fleet, and registers again when it is marked
    /// `stopped`; then carries out the removals that wait.
    pub fn reconcile(&self) {
        for part in Part::ALL {
            let _ = self.scan(part);
        }
        self.check_fleet();
        self.run_wipes();
    }

    /// Registers again when the fleet is marked `stopped`, or waits for a drone (`requested`: this one
    /// was taken off and bound again), with the parameters of the start; errors are logged once per
    /// error id and tried at the next reconcile.
    fn check_fleet(&self) {
        let state = match batch(&self.client, std::slice::from_ref(&self.fleet)) {
            Ok(f) => f
                .iter()
                .find(|f| id_of(f) == self.fleet)
                .map(|f| attr_str(f, FLEET, "state")),
            Err(e) => {
                self.register_failed("reading the fleet", &e);
                return;
            }
        };
        let why = match state.as_deref() {
            Some("stopped") => "was marked stopped",
            Some("requested") => "waits for its drone",
            _ => return,
        };
        let Some(body) = lock(&self.registration).clone() else {
            return;
        };
        match self.register_with(&body) {
            Ok(()) => {
                *lock(&self.register_error) = None;
                log(&format!("the fleet {why}: registered again"));
            }
            Err(e) => self.register_failed("registerDrone again", &e),
        }
    }

    fn register_failed(&self, what: &str, e: &Error) {
        let id = match e.error_id() {
            "" => "infrastructure",
            id => id,
        };
        if first_time(&mut lock(&self.register_error), id) {
            log(&format!("{what}: {e}; trying at the next reconcile"));
        }
    }

    /// One step of the event loop of a part's filter; returns the cursor for the next step.
    ///
    /// Without a cursor (at start, after `events.gone`, or while there is no event stream) the
    /// drone sets up again without a gap: it takes the head of the event stream without waiting,
    /// reads every session with an open job of the part, and then waits for events after that
    /// head. A session that changed while they were read comes again as an event; handling it
    /// twice is harmless, as the drone keeps what it has in hand and the claim decides.
    pub fn poll(&self, part: Part, after: Option<String>) -> Option<String> {
        let Some(after) = after else {
            return self.resync(part);
        };
        match self.client.wait_events(part.filter(), Some(&after), WAIT_S) {
            Ok(ev) => {
                self.events_again(part);
                let ids: Vec<String> = ev
                    .events
                    .iter()
                    .filter(|e| e.kind != "leave")
                    .map(|e| e.object.clone())
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect();
                if !ids.is_empty() {
                    match batch(&self.client, &ids) {
                        Ok(sessions) => {
                            for s in &sessions {
                                self.handle_session(s, &[part]);
                            }
                        }
                        Err(err) => log(&format!("{}: {err}", part.what())),
                    }
                }
                Some(ev.next.unwrap_or(after))
            }
            Err(e) => self.events_failed(part, e, Some(after)),
        }
    }

    /// Takes the head of the event stream at once, then reads every open job of the part. Only
    /// when every one was read does the drone continue after that head; otherwise it sets up
    /// again a little later, so that nothing counts as read that was not.
    fn resync(&self, part: Part) -> Option<String> {
        match self.client.wait_events(part.filter(), None, 0) {
            Ok(ev) => {
                self.events_again(part);
                // The events in this answer are left aside on purpose: they lie between the head
                // and `next`, and the scan below reads the state after them. A job still open is
                // found there; one that is no longer open has nothing left to do.
                if !self.scan(part) {
                    std::thread::sleep(Duration::from_secs(2));
                    return None;
                }
                if ev.next.is_none() {
                    // no cursor to continue from: read the open jobs again a little later
                    log(&format!(
                        "events of {}: no cursor in the answer",
                        part.what()
                    ));
                    std::thread::sleep(SCAN_EVERY);
                }
                ev.next
            }
            Err(e) => {
                if e.error_id() == "events.gone" {
                    // without a cursor the kernel should not answer so; a short pause keeps
                    // setting up again from turning into a tight loop
                    std::thread::sleep(Duration::from_secs(2));
                }
                self.events_failed(part, e, None)
            }
        }
    }

    fn events_again(&self, part: Part) {
        let scanning = lock(&self.scanning).remove(&part);
        let away = lock(&self.away).remove(&part).is_some();
        if scanning || away {
            log(&format!("events of {} again", part.what()));
        }
        if away {
            // not only at the next reconcile: the fleet starts nothing before the drone registered
            self.check_fleet();
        }
    }

    /// The kernel does not know the part's filter for this drone: it was taken off its fleet, or its
    /// module is switched off. Said once; the drone looks again after a wait that grows, and at once
    /// when it has registered again.
    fn events_away(&self, part: Part, e: &Error) {
        let n = {
            let mut away = lock(&self.away);
            let n = away.entry(part).or_insert(0);
            *n += 1;
            *n
        };
        if n == 1 {
            log(&format!(
                "events of {}: {e}; looking again at growing intervals, at most {AWAY_MAX_S} s: is the drone bound to the fleet?",
                part.what()
            ));
        }
        let end = Instant::now() + self.second * (1 << n.min(5)).min(AWAY_MAX_S);
        while Instant::now() < end && lock(&self.away).contains_key(&part) {
            std::thread::sleep(self.second / 4);
        }
    }

    fn events_failed(&self, part: Part, e: Error, after: Option<String>) -> Option<String> {
        match e.error_id() {
            "events.gone" => {
                log(&format!(
                    "events gone: reading the open {} again",
                    part.what()
                ));
                None
            }
            "filter.unknown" => {
                self.events_away(part, &e);
                None
            }
            "events.too_many" => {
                if lock(&self.scanning).insert(part) {
                    log(&format!(
                        "no event stream free: reading the open {} every few seconds",
                        part.what()
                    ));
                }
                let _ = self.scan(part);
                std::thread::sleep(SCAN_EVERY);
                None
            }
            _ => {
                if is_auth(&e) && !self.renew_or_stop(&e) {
                    return after;
                }
                log(&format!("events of {}: {e}", part.what()));
                std::thread::sleep(Duration::from_secs(2));
                after
            }
        }
    }

    /// One pass over the pane host's listing: reports states that held long enough.
    pub fn list_once(&self) {
        // nobody takes a report of a drone that sees nothing of its fleet
        if !lock(&self.away).is_empty() {
            return;
        }
        let records = match self.host.sessions() {
            Ok(r) => r,
            Err(e) => {
                log(&format!("listing: {e}"));
                return;
            }
        };
        let now = now_ms();
        let agents: Vec<Agent> = lock(&self.agents).values().cloned().collect();
        for a in agents {
            let (state, pane_ref) = match records.iter().find(|r| r.agent == a.name) {
                Some(r) if r.state == "unknown" || r.state == "leftover" => continue,
                Some(r) => (r.state.clone(), r.pane_ref.clone()),
                None => ("stopped".to_string(), String::new()),
            };
            let pane_ref = if state == "stopped" {
                String::new()
            } else {
                pane_ref
            };
            let todo = {
                let mut all = lock(&self.agents);
                let Some(x) = all.get_mut(&a.session) else {
                    continue;
                };
                x.debounce.observe(&state, &pane_ref, now)
            };
            let Some((state, pane_ref)) = todo else {
                continue;
            };
            self.report_state(&a, &state, &pane_ref, now);
        }
    }

    fn report_state(&self, a: &Agent, state: &str, pane_ref: &str, now: i64) {
        let mut body = json!({ "session": a.session, "state": state, "paneRef": pane_ref });
        let old = a
            .debounce
            .reported
            .as_ref()
            .map(|(s, _)| s.as_str())
            .unwrap_or("");
        if rules::notable(state)
            && state != old
            && !pane_ref.is_empty()
            && let Ok(c) = self.host.capture(&a.name, pane_ref)
        {
            body["screen"] = json!(c.content);
        }
        let key = idempotency_key(&[
            "flotte",
            "reportState",
            &a.session,
            state,
            pane_ref,
            &now.to_string(),
        ]);
        let r = self.op("reportState", body, &key);
        let mut all = lock(&self.agents);
        let Some(x) = all.get_mut(&a.session) else {
            return;
        };
        match r {
            Ok(_) => x.debounce.accepted(state, pane_ref),
            Err(Error::Refused {
                error_id, params, ..
            }) if error_id == "flotte.report_budget" => {
                let after = params
                    .get("retryAfter")
                    .and_then(Value::as_i64)
                    .unwrap_or(60);
                x.debounce.refused(after, now);
            }
            Err(e) => log(&format!("reportState {}: {e}", a.session)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: &str = "0190a0b0-0000-7000-8000-000000000001";

    /// A session as `get` answers it, with a job part and a snapshot part.
    fn session(job: Option<(i64, &str, &str, &str)>, screen: Option<(i64, &str, &str)>) -> Value {
        let mut parts = vec![json!({ "type": SESSION, "attributes": { "state": "running" } })];
        if let Some((seq, state, kind, at)) = job {
            parts.push(json!({ "type": JOB, "attributes": {
                "jobSeq": seq, "jobState": state, "jobKind": kind, "jobRequestedAt": at,
                "jobPaneRef": "%1",
                // unused legacy attributes are never read
                "state": "open", "kind": "screen", "seq": 99,
            } }));
        }
        if let Some((seq, state, at)) = screen {
            parts.push(json!({ "type": SCREEN_JOB, "attributes": {
                "screenSeq": seq, "screenState": state, "screenRequestedAt": at,
                "screenPaneRef": "%2",
            } }));
        }
        json!({ "id": S, "parts": parts })
    }

    fn key(part: Part, seq: i64, at: &str) -> JobKey {
        JobKey {
            session: S.into(),
            part,
            seq,
            requested_at: at.into(),
        }
    }

    #[test]
    fn parts_are_read_from_the_session_with_their_prefixed_attributes() {
        let s = session(
            Some((3, "open", "keys", "2026-12-20T10:00:00.000Z")),
            Some((7, "done", "2026-12-20T10:00:01.000Z")),
        );
        assert_eq!(
            part_view(&s, Part::Run),
            Some(PartView {
                key: key(Part::Run, 3, "2026-12-20T10:00:00.000Z"),
                state: "open".into(),
                kind: "keys".into(),
                pane_ref: "%1".into(),
            })
        );
        assert_eq!(
            part_view(&s, Part::Screen),
            Some(PartView {
                key: key(Part::Screen, 7, "2026-12-20T10:00:01.000Z"),
                state: "done".into(),
                kind: "screen".into(),
                pane_ref: "%2".into(),
            })
        );
        // a session without the part, or without an id
        assert_eq!(part_view(&session(None, None), Part::Run), None);
        assert_eq!(part_view(&json!({ "parts": [] }), Part::Run), None);
        // a sequence number written as text is taken too
        let mut s = session(Some((1, "open", "stop", "t")), None);
        s["parts"][1]["attributes"]["jobSeq"] = json!("12");
        assert_eq!(part_view(&s, Part::Run).unwrap().key.seq, 12);
    }

    #[test]
    fn keys_and_bodies_carry_session_part_seq_and_request_time() {
        let a = key(Part::Run, 1, "t1");
        assert_eq!(a.claim_body(), json!({ "job": S, "seq": 1 }));
        assert_eq!(
            a.report_body(json!({ "outcome": "failed", "error": "host_down" })),
            json!({ "job": S, "part": "run", "seq": 1, "outcome": "failed", "error": "host_down" })
        );
        let s = key(Part::Screen, 1, "t1");
        assert_eq!(
            s.report_body(json!({ "outcome": "done" }))["part"],
            json!("screen")
        );
        // the keys follow the brief's parts
        assert_eq!(
            a.claim_key(),
            idempotency_key(&["flotte", "claimJob", S, "1", "t1"])
        );
        assert_eq!(
            a.report_key("done"),
            idempotency_key(&["flotte", "reportJob", S, "run", "1", "t1", "done"])
        );
        // a new job, a new request time, another part or outcome: another key
        assert_ne!(a.claim_key(), key(Part::Run, 2, "t1").claim_key());
        assert_ne!(a.claim_key(), key(Part::Run, 1, "t2").claim_key());
        assert_ne!(a.report_key("done"), s.report_key("done"));
        assert_ne!(a.report_key("done"), a.report_key("failed"));
    }

    #[test]
    fn a_job_is_never_in_hand_twice_nor_taken_again() {
        let mut b = Book::default();
        let k1 = key(Part::Run, 1, "t1");
        assert!(b.begin(&k1));
        // a second handler (event loop and reconcile at once) gets nothing
        assert!(!b.begin(&k1));
        // the snapshot part and the next job are other jobs
        assert!(b.begin(&key(Part::Screen, 1, "t1")));
        assert!(b.begin(&key(Part::Run, 2, "t2")));
        b.taken(&k1);
        b.end(&k1);
        // a late read of it as open is not taken again
        assert!(!b.begin(&k1));
        // a job that was handled but not taken (the claim failed) may be tried again
        let k3 = key(Part::Run, 3, "t3");
        assert!(b.begin(&k3));
        b.end(&k3);
        assert!(b.begin(&k3));
    }

    #[test]
    fn a_session_is_read_again_at_most_five_times_in_a_row() {
        let mut b = Book::default();
        for _ in 0..CONFLICT_ROUNDS {
            assert!(b.conflict(S));
        }
        assert!(!b.conflict(S));
        assert!(!b.conflict(S));
        // another session counts on its own
        assert!(b.conflict("other"));
        // a claim or report that went through starts the rounds anew
        b.succeeded(S);
        for _ in 0..CONFLICT_ROUNDS {
            assert!(b.conflict(S));
        }
        assert!(!b.conflict(S));
    }

    #[test]
    fn version_changed_is_tried_again_while_the_job_is_the_sessions() {
        let ours = key(Part::Run, 4, "t4");
        let same = PartView {
            key: ours.clone(),
            state: "open".into(),
            kind: "keys".into(),
            pane_ref: String::new(),
        };
        let newer = PartView {
            key: key(Part::Run, 5, "t5"),
            ..same.clone()
        };
        use AfterVersionChanged::*;
        for tries in 0..VERSION_RETRIES {
            assert_eq!(after_version_changed(tries, &ours, Ok(Some(&same))), Again);
            assert_eq!(after_version_changed(tries, &ours, Err(())), Again);
            assert_eq!(
                after_version_changed(tries, &ours, Ok(Some(&newer))),
                Superseded
            );
            assert_eq!(after_version_changed(tries, &ours, Ok(None)), Superseded);
        }
        assert_eq!(
            after_version_changed(VERSION_RETRIES, &ours, Ok(Some(&newer))),
            Superseded
        );
        assert_eq!(
            after_version_changed(VERSION_RETRIES, &ours, Err(())),
            Later
        );
        assert_eq!(
            after_version_changed(VERSION_RETRIES, &ours, Ok(Some(&same))),
            Later
        );
        assert!(is_conflict("flotte.job_taken"));
        assert!(is_conflict("flotte.job_closed"));
        assert!(!is_conflict("version.changed"));
        assert!(!is_conflict("flotte.drone_outdated"));
    }

    #[test]
    fn a_deferred_enrolment_replaced_by_a_newer_one_drops() {
        // seq 1 was deferred, then replaced by seq 2 (deferred as well)
        let first = key(Part::Run, 1, "t1");
        let second = key(Part::Run, 2, "t2");
        let sessions = by_id(vec![session(Some((2, "open", "enroll", "t2")), None)]);
        let (keep, dropped) = sift(&[first.clone(), second.clone()], &sessions, &["open"]);
        assert_eq!(
            keep.iter().map(|v| v.key.clone()).collect::<Vec<_>>(),
            vec![second]
        );
        assert_eq!(dropped, vec![first.clone()]);
        // the same seq with another request time is another job
        let (keep, dropped) = sift(&[key(Part::Run, 2, "t0")], &sessions, &["open"]);
        assert!(keep.is_empty());
        assert_eq!(dropped.len(), 1);
        // a session gone drops its jobs
        let (keep, dropped) = sift(&[first], &BTreeMap::new(), &["open"]);
        assert!(keep.is_empty());
        assert_eq!(dropped.len(), 1);
    }

    #[test]
    fn a_kept_slot_holds_its_request_time() {
        // deferred jobs are kept by (session, part, seq) and remember when they were
        // requested: the job is rebuilt whole for the read-again check
        let mut deferred: BTreeMap<Slot, String> = BTreeMap::new();
        for k in [key(Part::Run, 1, "t1"), key(Part::Run, 2, "t2")] {
            deferred.insert(k.slot(), k.requested_at.clone());
        }
        assert_eq!(
            deferred.len(),
            2,
            "two enrolments at one session stay apart"
        );
        let back: Vec<JobKey> = deferred
            .iter()
            .map(|((s, p, n), at)| JobKey {
                session: s.clone(),
                part: *p,
                seq: *n,
                requested_at: at.clone(),
            })
            .collect();
        assert_eq!(back, [key(Part::Run, 1, "t1"), key(Part::Run, 2, "t2")]);
    }

    #[test]
    fn register_errors_are_logged_once_per_error_id() {
        let mut last = None;
        assert!(first_time(&mut last, "infrastructure"));
        assert!(!first_time(&mut last, "infrastructure"));
        assert!(first_time(&mut last, "flotte.something"));
        assert!(first_time(&mut last, "infrastructure"));
    }

    #[test]
    fn parts_name_their_filters_and_types() {
        assert_eq!(Part::Run.filter(), "flotte:jobs");
        assert_eq!(Part::Screen.filter(), "flotte:screenJobs");
        assert_eq!(Part::Run.type_name(), "flotte:Job");
        assert_eq!(Part::Screen.type_name(), "flotte:ScreenJob");
        assert_eq!(Part::Run.open_where(), "jobState%20%3D%20%27open%27");
        assert_eq!(Part::Screen.open_where(), "screenState%20%3D%20%27open%27");
        assert_eq!(Stop::Outdated(String::new()).code(), EXIT_OUTDATED);
    }

    #[test]
    fn one_enrolment_per_turn() {
        let t0 = Instant::now();
        let mut p = Pacer::new(ENROLL_EVERY);
        assert!(p.ready(t0));
        assert_eq!(p.take(t0), Ok(None));
        assert!(p.take(t0 + Duration::from_secs(14)).is_err());
        assert!(!p.ready(t0 + Duration::from_secs(14)));
        assert!(p.ready(t0 + ENROLL_EVERY));
        let prev = p.take(t0 + ENROLL_EVERY).unwrap();
        assert_eq!(prev, Some(t0));
        // a turn whose job was not taken is given back
        p.give_back(prev);
        assert!(p.take(t0 + Duration::from_secs(16)).is_ok());
        assert!(p.take(t0 + Duration::from_secs(20)).is_err());
    }

    #[test]
    fn enroller_exits_become_job_outcomes() {
        let r = |exit, joined| enroll_outcome(Redeemed { exit, joined });
        assert_eq!(r(0, None), json!({ "outcome": "done" }));
        assert_eq!(
            r(0, Some(false)),
            json!({ "outcome": "done", "joined": false })
        );
        for (exit, error) in [
            (3, "code_expired"),
            (4, "host_down"),
            (5, "wrong_account"),
            (7, "not_writable"),
            (8, "token_lost"),
            (9, "rate_limited"),
            (2, "rejected"),
            (6, "rejected"),
            (124, "redeem_timeout"),
            (1, "rejected"),
        ] {
            assert_eq!(
                r(exit, Some(true)),
                json!({ "outcome": "failed", "error": error }),
                "{exit}"
            );
        }
    }

    #[test]
    fn pane_host_failures_of_an_enrolment() {
        let refused = |status| HostError::Refused {
            status,
            error: "x".into(),
            description: String::new(),
        };
        assert_eq!(
            enroll_host_failure(&HostError::Down("deadline".into()))["error"],
            "host_down"
        );
        assert_eq!(
            enroll_host_failure(&HostError::NoAnswer("deadline".into()))["error"],
            "redeem_timeout"
        );
        assert_eq!(enroll_host_failure(&refused(503))["error"], "host_down");
        assert_eq!(enroll_host_failure(&refused(500))["error"], "host_down");
        assert_eq!(enroll_host_failure(&refused(409))["error"], "rejected");
        // taken too late to start: the code was not used
        let stale = HostError::Refused {
            status: 409,
            error: "stale".into(),
            description: String::new(),
        };
        assert_eq!(enroll_host_failure(&stale)["error"], "host_down");
        assert_eq!(enroll_host_failure(&refused(400))["error"], "rejected");
    }

    #[test]
    fn an_attempt_at_a_removal_is_judged_by_the_pane_hosts_answer() {
        let refused = |status, error: &str| HostError::Refused {
            status,
            error: error.into(),
            description: "cannot remove /srv/homes/alpha".into(),
        };
        assert_eq!(wipe_try(Ok(())), Ok(()));
        assert_eq!(wipe_try(Err(refused(404, "not_found"))), Ok(()));
        for (e, message, is_final) in [
            (
                HostError::Down("cooling down after a failure".into()),
                HOST_UNREACHABLE,
                false,
            ),
            (
                HostError::NoAnswer("deadline".into()),
                HOST_UNREACHABLE,
                false,
            ),
            (refused(502, "tmux"), HOST_FAILED, false),
            (refused(503, "busy"), HOST_FAILED, false),
            (refused(400, "invalid"), HOST_REFUSED, true),
            // nothing the pane host wrote goes on, unless it has the form of an error id
            (refused(500, "alpha: /srv/homes/alpha"), HOST_FAILED, false),
        ] {
            let f = wipe_try(Err(e)).unwrap_err();
            assert_eq!((f.message.as_str(), f.is_final), (message, is_final));
            assert!(!f.log.contains("alpha") && !f.log.contains('/'), "{f:?}");
        }
        assert_eq!(
            wipe_try(Err(refused(502, "tmux"))).unwrap_err().log,
            "pane host: HTTP 502 tmux"
        );
    }

    #[test]
    fn a_refused_report_names_the_error_id_and_nothing_that_is_none() {
        let long = |n: usize| format!("flotte.{}", "a".repeat(n - 7));
        for id in ["grant.beyond_own", "flotte.managed", "a2.b_1.c", &long(64)] {
            assert_eq!(
                module_refused(id),
                format!("module refused the report ({id})")
            );
        }
        for id in [
            "",
            "none",
            "grant.",
            ".grant",
            "grant..own",
            "grant.1own",
            "grant._own",
            "Grant.own",
            "grant.own alpha",
            "grant.own\n",
            "grant.own)",
            "grant.own-x",
            "/srv/homes/alpha",
            "grant.\u{e4}",
            "00000000-0000-4000-8000-000000000001",
            &long(65),
        ] {
            assert_eq!(module_refused(id), "module refused the report", "{id:?}");
        }
        assert_eq!(
            module_refused("object.referenced"),
            "module refused the report (object.referenced): something else still points to the \
             agent, its session, its snapshot or its room"
        );
        assert_eq!(
            module_refused("tasks.part_reserved"),
            "module refused the report (tasks.part_reserved): a task of another module hangs at \
             the agent, its session, its snapshot or its room; that module has to take it off, then \
             try again"
        );
        assert_eq!(
            module_refused("flotte.foreign_type"),
            "module refused the report (flotte.foreign_type): a type of another module hangs at \
             the agent, its session, its snapshot or its fleet; it has to be detached there, then \
             try again"
        );
    }

    /// One request as the kernel mock saw it.
    #[derive(Debug, Clone)]
    struct Seen {
        /// method and path
        line: String,
        /// the headers, by their lower-case names
        headers: BTreeMap<String, String>,
        body: Value,
    }

    /// What the kernel mock of the removal tests answers with.
    #[derive(Debug, Default)]
    struct Script {
        /// sessions whose removal is due, handed out one per lock
        due: Vec<String>,
        /// a removal stays due until it is reported, and is handed out while nobody holds it
        stays_due: bool,
        held: BTreeSet<String>,
        gone: BTreeSet<String>,
        /// sessions whose lock the kernel does not refresh any more
        lost: BTreeSet<String>,
        /// the module has closed every job: a report of one is refused
        jobs_closed: bool,
        /// the kernel does not give the answer to a claim again
        claims_lost: bool,
        /// the next answers of `reportWipe`; then success. A word after the error id is the
        /// object it names
        reports: Vec<(u16, &'static str)>,
        /// the next answers of `claimJob` and `reportJob`, by session; then success
        jobs: Vec<(&'static str, &'static str, u16, &'static str)>,
        /// what a claim is answered with, when given
        claim: Value,
        /// the session as it is read, when given
        objects: Option<Value>,
        /// the next answers of `fail` (200: the attempt was the last one); then a counted attempt
        fails: Vec<(u16, &'static str)>,
        /// the drone is bound to no fleet: the kernel does not know the filters
        away: bool,
        /// sessions cannot be read once a report came
        blind_after_report: bool,
        seen: Vec<Seen>,
    }

    impl Script {
        fn answer(&mut self, r: Seen) -> (u16, Value) {
            let refused = |status: u16, text: &str| {
                let (id, object) = text.split_once(' ').unwrap_or((text, ""));
                let mut e = json!({ "error_id": id });
                if !object.is_empty() {
                    e["params"] = json!({ "id": object });
                }
                (status, e)
            };
            let line = r.line.clone();
            let body = r.body.clone();
            self.seen.push(r);
            if line.starts_with("GET /v1/filters/") {
                if self.away {
                    return refused(404, "filter.unknown");
                }
                return (200, json!({ "events": [], "next": "1" }));
            }
            if line == "POST /v1/locks" {
                let Some(i) = self.due.iter().position(|s| !self.held.contains(s)) else {
                    return (200, json!({ "lock": null, "objects": [], "expires": null }));
                };
                let s = if self.stays_due {
                    self.held.insert(self.due[i].clone());
                    self.due[i].clone()
                } else {
                    self.due.remove(i)
                };
                let lock = format!("lk-{s}");
                return (
                    200,
                    json!({ "lock": lock, "mode": "write", "objects": [s], "expires": "t" }),
                );
            }
            if let Some(o) = self
                .objects
                .as_ref()
                .filter(|_| line == "POST /v1/objects/batch")
            {
                return (200, json!({ "objects": [o], "missing": [] }));
            }
            if line == "POST /v1/objects/batch" {
                let reported = self.seen.iter().any(|s| s.line.ends_with("/reportWipe"));
                if self.blind_after_report && reported {
                    return refused(400, "objects.unreadable");
                }
                let objects: Vec<Value> = body["ids"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|i| !self.gone.contains(i.as_str().unwrap()))
                    .map(|i| {
                        json!({ "id": i, "parts": [
                            { "type": SESSION, "attributes": { "state": "stopped" } },
                            { "type": WIPE_JOB, "attributes": { "wipeRequestedAt": "t1" } },
                        ] })
                    })
                    .collect();
                return (200, json!({ "objects": objects, "missing": [] }));
            }
            if let Some(s) = line
                .strip_prefix("POST /v1/locks/lk-")
                .and_then(|l| l.strip_suffix("/refresh"))
                && self.lost.contains(s)
            {
                return refused(404, "lock.unknown");
            }
            if let Some(s) = line.strip_prefix("DELETE /v1/locks/lk-") {
                self.held.remove(s);
                return (200, json!({}));
            }
            if let Some(i) = self
                .jobs
                .iter()
                .position(|(op, s, _, _)| line.ends_with(op) && body["job"] == json!(s))
            {
                let (_, _, status, id) = self.jobs.remove(i);
                return refused(status, id);
            }
            if line.ends_with("/ops/claimJob") && !self.claim.is_null() {
                return (200, self.claim.clone());
            }
            if line.ends_with("/ops/claimJob") && self.claims_lost {
                return refused(409, SECRET_RESULT);
            }
            if line.ends_with("/ops/reportJob") && self.jobs_closed {
                return refused(409, "flotte.job_closed");
            }
            if line.ends_with("/ops/reportWipe") {
                if !self.reports.is_empty() {
                    let (status, id) = self.reports.remove(0);
                    return refused(status, id);
                }
                let s = body["session"].as_str().unwrap().to_string();
                self.due.retain(|x| !self.stays_due || *x != s);
                self.gone.insert(s);
                return (200, json!({ "agent": "a", "removed": true }));
            }
            if line.ends_with("/fail") {
                if !self.fails.is_empty() {
                    let (status, id) = self.fails.remove(0);
                    if status == 200 {
                        return (200, json!({ "attempts": 5, "failed": true }));
                    }
                    return refused(status, id);
                }
                return (200, json!({ "attempts": 1, "failed": false }));
            }
            (200, json!({}))
        }
    }

    /// Reads one HTTP request; its line without the version, its headers and its JSON body.
    fn read_http(s: &mut impl std::io::Read) -> Option<Seen> {
        let mut head = Vec::new();
        let mut b = [0u8; 1];
        while !head.ends_with(b"\r\n\r\n") {
            if s.read(&mut b).ok()? == 0 {
                return None;
            }
            head.push(b[0]);
        }
        let head = String::from_utf8(head).ok()?;
        let mut lines = head.lines();
        let line = lines.next()?.rsplit_once(' ')?.0.to_string();
        let headers: BTreeMap<String, String> = lines
            .filter_map(|l| l.split_once(':'))
            .map(|(k, v)| (k.to_ascii_lowercase(), v.trim().to_string()))
            .collect();
        let len = headers
            .get("content-length")
            .and_then(|l| l.parse().ok())
            .unwrap_or(0);
        let mut body = vec![0u8; len];
        s.read_exact(&mut body).ok()?;
        Some(Seen {
            line,
            headers,
            body: serde_json::from_slice(&body).unwrap_or(Value::Null),
        })
    }

    fn write_http(s: &mut impl std::io::Write, status: u16, body: &Value) {
        let text = body.to_string();
        let _ = write!(
            s,
            "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
            text.len()
        );
    }

    /// A kernel on a port of its own that follows the script.
    fn kernel(script: Script) -> (String, std::sync::Arc<Mutex<Script>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let shared = std::sync::Arc::new(Mutex::new(script));
        let served = shared.clone();
        std::thread::spawn(move || {
            for mut s in listener.incoming().flatten() {
                if let Some(r) = read_http(&mut s) {
                    let (status, body) = lock(&served).answer(r);
                    write_http(&mut s, status, &body);
                }
            }
        });
        (base, shared)
    }

    /// A pane host whose answers to removals are given in turn, each after `hold`; then
    /// `not_found`. The agents asked for are kept.
    fn pane_host(
        mut answers: Vec<(u16, &'static str)>,
        hold: Duration,
    ) -> (PathBuf, std::sync::Arc<Mutex<Vec<String>>>) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "drone-wipe-test-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("ph.sock");
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let asked = std::sync::Arc::new(Mutex::new(Vec::new()));
        let kept = asked.clone();
        std::thread::spawn(move || {
            for mut s in listener.incoming().flatten() {
                let Some(r) = read_http(&mut s) else { continue };
                lock(&kept).push(r.line);
                std::thread::sleep(hold);
                let (status, error) = if answers.is_empty() {
                    (404, "not_found")
                } else {
                    answers.remove(0)
                };
                write_http(&mut s, status, &json!({ "error": error }));
            }
        });
        (path, asked)
    }

    /// A drone of the given kernel and pane host that knows the agent `alpha` of each session.
    fn drone_at(base: &str, socket: &std::path::Path, sessions: &[&str]) -> Drone {
        let agents = sessions
            .iter()
            .map(|s| {
                let a = Agent {
                    id: "a".into(),
                    session: s.to_string(),
                    name: "alpha".into(),
                    slot: 0,
                    profile: "shell".into(),
                    debounce: Debounce::new("stopped", ""),
                };
                (s.to_string(), a)
            })
            .collect();
        let (enrolments, enrolments_in) = channel();
        Drone {
            client: Client::new(base, "test"),
            host: PaneHost::new(socket),
            token_file: PathBuf::from("/nonexistent"),
            fleet: "f".into(),
            agents: Mutex::new(agents),
            token_read: Mutex::new(Instant::now()),
            stop: Mutex::new(None),
            scanning: Mutex::new(BTreeSet::new()),
            away: Mutex::default(),
            seal: SealKey::generate(),
            registration: Mutex::new(None),
            register_error: Mutex::new(None),
            book: Mutex::new(Book::default()),
            enroll_turn: Mutex::new(EnrollTurn::new(ENROLL_EVERY)),
            deferred: Mutex::new(BTreeMap::new()),
            enrolments: Mutex::new(enrolments),
            enrolments_in: Mutex::new(Some(enrolments_in)),
            held: Mutex::new(HeldLocks::default()),
            wipe_refresh: WIPE_REFRESH_EVERY,
            claims: Mutex::new(BTreeMap::new()),
            reports: Mutex::new(BTreeMap::new()),
            wipes_overtaken: Mutex::default(),
            second: Duration::from_secs(1),
        }
    }

    /// One reconcile's removals; what the kernel saw but the reads.
    fn wipes(script: Script, socket: &std::path::Path, sessions: &[&str]) -> Vec<Seen> {
        let (base, shared) = kernel(script);
        drone_at(&base, socket, sessions).run_wipes();
        lock(&shared)
            .seen
            .iter()
            .filter(|s| s.line != "POST /v1/objects/batch")
            .cloned()
            .collect()
    }

    fn lines(seen: &[Seen]) -> Vec<&str> {
        seen.iter().map(|s| s.line.as_str()).collect()
    }

    fn due(sessions: &[&str]) -> Script {
        Script {
            due: sessions.iter().map(|s| s.to_string()).collect(),
            ..Script::default()
        }
    }

    const REPORT: &str = "POST /v1/modules/flotte/ops/reportWipe";
    const LOCKS: &str = "POST /v1/locks";

    #[test]
    fn a_removal_is_taken_with_a_lock_and_reported_with_it() {
        let (socket, asked) = pane_host(vec![(200, "")], Duration::ZERO);
        let seen = wipes(due(&["s1"]), &socket, &["s1"]);
        // reported: the session is gone, its lock with it
        assert_eq!(lines(&seen), [LOCKS, REPORT, LOCKS]);
        assert_eq!(*lock(&asked), ["DELETE /v1/agents/alpha"]);
        assert_eq!(
            seen[0].body,
            json!({ "filter": "@flotte:wipes", "limit": 1, "mode": "write", "ttl": 300 })
        );
        assert_eq!(seen[1].body, json!({ "session": "s1" }));
        assert_eq!(seen[1].headers["i3cm-lock"], "lk-s1");
        assert!(!seen[1].headers.contains_key("i3cm-lock-release"));
        assert_eq!(
            seen[1].headers["idempotency-key"],
            idempotency_key(&["flotte", "reportWipe", "s1", "t1"])
        );
        // nothing due, or the drone is paused: one question, nothing else
        assert_eq!(lines(&wipes(due(&[]), &socket, &[])), [LOCKS]);
    }

    #[test]
    fn a_failed_attempt_goes_to_the_kernel_and_the_lock_is_released() {
        let nowhere = std::env::temp_dir().join("drone-wipe-test-no-such-socket");
        let seen = wipes(due(&["s1"]), &nowhere, &["s1"]);
        assert_eq!(
            lines(&seen),
            [
                LOCKS,
                "POST /v1/objects/s1/fail",
                "DELETE /v1/locks/lk-s1",
                LOCKS
            ],
            "one attempt, no second one of the drone's own"
        );
        assert_eq!(
            seen[1].body,
            json!({ "type": "flotte:WipeJob", "message": "pane host unreachable", "final": false,
                "tool": "flotte-drone", "toolVersion": VERSION,
                "log": "pane host: no connection; session s1" })
        );
        assert!(!seen[1].headers.contains_key("idempotency-key"));
    }

    /// Every answer to `fail` ends the attempt; nothing is reported twice.
    #[test]
    fn every_answer_to_a_failed_attempt_ends_it() {
        for (status, id, released) in [
            (409, "failure.open", true),
            (409, "failure.not_attached", true),
            (404, "rights.denied", true),
            (404, "object.not_found", true),
            // the lock ran out: there is none to release
            (409, "lock.held", false),
        ] {
            let (socket, _) = pane_host(vec![(400, "invalid")], Duration::ZERO);
            let script = Script {
                fails: vec![(status, id)],
                ..due(&["s1"])
            };
            let seen = wipes(script, &socket, &["s1"]);
            let mut want = vec![LOCKS, "POST /v1/objects/s1/fail"];
            if released {
                want.push("DELETE /v1/locks/lk-s1");
            }
            want.push(LOCKS);
            assert_eq!(lines(&seen), want, "{id}");
            assert_eq!(seen[1].body["final"], json!(true));
        }
    }

    #[test]
    fn a_refused_report_is_told_apart_by_reading_the_session_again() {
        let fail = "POST /v1/objects/s1/fail";
        let release = "DELETE /v1/locks/lk-s1";
        let gone = || BTreeSet::from(["s1".to_string()]);
        for (what, reports, blind, want) in [
            (
                "the session is still there",
                (404, "rights.denied"),
                false,
                vec![LOCKS, REPORT, fail, release, LOCKS],
            ),
            (
                "the session is still there, something else is not found",
                (404, "object.not_found"),
                false,
                vec![LOCKS, REPORT, fail, release, LOCKS],
            ),
            (
                "any other error",
                (422, "flotte.managed"),
                false,
                vec![LOCKS, REPORT, fail, release, LOCKS],
            ),
            (
                "something else points to the agent",
                (409, "object.referenced"),
                false,
                vec![LOCKS, REPORT, fail, release, LOCKS],
            ),
            (
                "no removal hangs there",
                (409, "flotte.job_closed"),
                false,
                vec![LOCKS, REPORT, LOCKS, release],
            ),
            (
                "the lock is someone else's",
                (409, "lock.held s1"),
                false,
                vec![LOCKS, REPORT, LOCKS],
            ),
            (
                "the drone's lock ran out",
                (409, "lock.expired"),
                false,
                vec![LOCKS, REPORT, LOCKS],
            ),
            (
                "the session cannot be read",
                (404, "rights.denied"),
                true,
                vec![LOCKS, REPORT, LOCKS],
            ),
            (
                "nor found",
                (404, "object.not_found"),
                true,
                vec![LOCKS, REPORT, LOCKS],
            ),
        ] {
            let (socket, _) = pane_host(vec![(200, "")], Duration::ZERO);
            let script = Script {
                reports: vec![reports],
                blind_after_report: blind,
                ..due(&["s1"])
            };
            let seen = wipes(script, &socket, &["s1"]);
            assert_eq!(lines(&seen), want, "{what}");
            if want.contains(&fail) {
                assert_eq!(seen[2].body["message"], json!(module_refused(reports.1)));
                assert_eq!(seen[2].body["final"], json!(false));
                assert_eq!(
                    seen[2].body["log"],
                    json!(format!(
                        "reportWipe: HTTP {} {}; session s1",
                        reports.0, reports.1
                    ))
                );
            }
        }
        // the next attempt finds no home any more, which is removed, and reports again
        let (socket, asked) = pane_host(vec![(200, "")], Duration::ZERO);
        let script = Script {
            reports: vec![(404, "rights.denied")],
            ..due(&["s1", "s1"])
        };
        let seen = wipes(script, &socket, &["s1"]);
        assert_eq!(
            lines(&seen),
            [LOCKS, REPORT, fail, release, LOCKS, REPORT, LOCKS]
        );
        assert_eq!(lock(&asked).len(), 2);
        // reported by an earlier attempt: the session is gone before anything is done
        let script = Script {
            gone: gone(),
            ..due(&["s1"])
        };
        let seen = wipes(script, &socket, &["s1"]);
        assert_eq!(lines(&seen), [LOCKS, LOCKS, release]);
        assert_eq!(lock(&asked).len(), 2, "the pane host is not asked");
    }

    #[test]
    fn removals_have_a_lock_each_and_one_that_fails_stops_no_other() {
        let (socket, _) = pane_host(vec![(200, ""), (400, "invalid"), (200, "")], Duration::ZERO);
        let all = ["s1", "s2", "s3"];
        let seen = wipes(due(&all), &socket, &all);
        assert_eq!(
            lines(&seen),
            [
                LOCKS,
                REPORT,
                LOCKS,
                "POST /v1/objects/s2/fail",
                "DELETE /v1/locks/lk-s2",
                LOCKS,
                REPORT,
                LOCKS
            ]
        );
        for s in seen.iter().filter(|s| s.line == LOCKS) {
            assert_eq!(s.body["limit"], json!(1));
        }
        // at most five per reconcile
        let (socket, _) = pane_host(Vec::new(), Duration::ZERO);
        let many = ["s1", "s2", "s3", "s4", "s5", "s6"];
        let seen = wipes(due(&many), &socket, &many);
        assert_eq!(lines(&seen).iter().filter(|l| **l == LOCKS).count(), 5);
    }

    /// What the drone leaves alone is not handed out again in the same round, and the removals
    /// behind it are carried out.
    #[test]
    fn a_removal_left_alone_holds_up_no_other() {
        let (socket, asked) = pane_host(vec![(200, "")], Duration::ZERO);
        let script = Script {
            stays_due: true,
            gone: BTreeSet::from(["s1".to_string()]),
            ..due(&["s1", "s2"])
        };
        let seen = wipes(script, &socket, &["s1", "s2"]);
        assert_eq!(
            lines(&seen),
            [LOCKS, LOCKS, REPORT, LOCKS, "DELETE /v1/locks/lk-s1"]
        );
        assert_eq!(lock(&asked).len(), 1);
    }

    /// Nor does it take one of the round's five places.
    #[test]
    fn removals_left_alone_take_no_place() {
        let (socket, asked) = pane_host(Vec::new(), Duration::ZERO);
        let gone = ["g1", "g2", "g3", "g4", "g5", "g6"];
        let script = Script {
            stays_due: true,
            gone: gone.iter().map(|s| s.to_string()).collect(),
            ..due(&[
                "g1", "g2", "g3", "g4", "g5", "g6", "s1", "s2", "s3", "s4", "s5", "s6",
            ])
        };
        let known = ["s1", "s2", "s3", "s4", "s5", "s6"];
        let seen = wipes(script, &socket, &known);
        assert_eq!(lines(&seen).iter().filter(|l| **l == REPORT).count(), 5);
        assert_eq!(lock(&asked).len(), 5);
        for g in gone {
            assert!(lines(&seen).contains(&format!("DELETE /v1/locks/lk-{g}").as_str()));
        }
    }

    /// A start still in hand keeps the home of its agent, also when the module has closed that
    /// start; the answer to its report removes nothing. A later round removes the home.
    #[test]
    fn a_removal_waits_for_the_start_in_hand() {
        let (socket, asked) = pane_host(
            vec![(409, "pane_changed"), (200, "")],
            Duration::from_millis(700),
        );
        let (base, shared) = kernel(Script {
            stays_due: true,
            jobs_closed: true,
            ..due(&[S])
        });
        let d = drone_at(&base, &socket, &[S]);
        let start = session(Some((1, "open", "start", "t")), None);
        std::thread::scope(|s| {
            s.spawn(|| d.handle_session(&start, &[Part::Run]));
            for _ in 0..200 {
                if !lock(&asked).is_empty() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            d.run_wipes();
            assert_eq!(
                *lock(&asked),
                ["POST /v1/sessions"],
                "the start is not done"
            );
        });
        assert_eq!(*lock(&asked), ["POST /v1/sessions"]);
        let calls = |line: &str| {
            let seen = &lock(&shared).seen;
            seen.iter().filter(|s| s.line == line).count()
        };
        let report_job = "POST /v1/modules/flotte/ops/reportJob";
        assert_eq!((calls(report_job), calls(REPORT)), (1, 0));
        assert_eq!(calls(&format!("DELETE /v1/locks/lk-{S}")), 1);
        d.run_wipes();
        assert_eq!(
            *lock(&asked),
            ["POST /v1/sessions", "DELETE /v1/agents/alpha"]
        );
        assert_eq!(calls(REPORT), 1);
    }

    /// The other way round: no job of an agent begins while its removal is in hand.
    #[test]
    fn a_job_and_a_removal_of_one_agent_are_never_in_hand_together() {
        let mut b = Book::default();
        let k = key(Part::Run, 1, "t1");
        assert!(b.begin(&k));
        assert!(!b.begin_removal(S));
        assert!(b.begin_removal("another"));
        b.end(&k);
        assert!(b.begin_removal(S));
        assert!(!b.begin(&key(Part::Run, 2, "t2")));
        b.end_removal(S);
        assert!(b.begin(&key(Part::Run, 2, "t2")));
    }

    /// The claim's answer got lost, and the agent is being removed by now: its home is not made
    /// again.
    #[test]
    fn a_start_whose_claim_got_lost_makes_no_home_at_a_removal() {
        let (socket, asked) = pane_host(Vec::new(), Duration::ZERO);
        let (base, _) = kernel(Script {
            claims_lost: true,
            jobs_closed: true,
            ..Script::default()
        });
        let d = drone_at(&base, &socket, &[S]);
        d.handle_session(
            &session(Some((1, "open", "start", "t")), None),
            &[Part::Run],
        );
        assert!(lock(&asked).is_empty());
    }

    #[test]
    fn removals_left_alone_keep_their_locks_through_a_long_round() {
        // two removals the drone leaves alone, then three that take 300 ms each: none of them is
        // longer than the pace of refreshing, the round is
        let (socket, _) = pane_host(vec![(200, ""); 3], Duration::from_millis(300));
        let (base, shared) = kernel(Script {
            gone: BTreeSet::from(["g1".to_string(), "g2".to_string()]),
            lost: BTreeSet::from(["g2".to_string()]),
            ..due(&["g1", "g2", "s1", "s2", "s3"])
        });
        let mut d = drone_at(&base, &socket, &["s1", "s2", "s3"]);
        d.wipe_refresh = Duration::from_millis(350);
        d.run_wipes();
        let seen = lock(&shared).seen.clone();
        let count = |line: &str| lines(&seen).iter().filter(|l| **l == line).count();
        assert!(count("POST /v1/locks/lk-g1/refresh") >= 2, "{seen:?}");
        assert_eq!(count("DELETE /v1/locks/lk-g1"), 1);
        // a refused refresh: that lock is gone, the others are not
        assert_eq!(count("POST /v1/locks/lk-g2/refresh"), 1);
        assert_eq!(count("DELETE /v1/locks/lk-g2"), 0);
        assert_eq!(count(REPORT), 3);
        assert_eq!(lines(&seen).last(), Some(&"DELETE /v1/locks/lk-g1"));
    }

    #[test]
    fn a_drone_that_ends_gives_free_what_it_left_alone() {
        let (socket, asked) = pane_host(vec![(200, ""); 2], Duration::from_millis(600));
        let (base, shared) = kernel(Script {
            gone: BTreeSet::from(["g1".to_string()]),
            ..due(&["g1", "s1", "s2"])
        });
        let d = drone_at(&base, &socket, &["s1", "s2"]);
        std::thread::scope(|s| {
            s.spawn(|| d.run_wipes());
            let began = Instant::now();
            while lock(&asked).is_empty() && began.elapsed() < Duration::from_secs(10) {
                std::thread::sleep(Duration::from_millis(10));
            }
            d.let_go();
            // while the pane host still works at the removal of s1
            let seen = lock(&shared).seen.clone();
            assert_eq!(lines(&seen).last(), Some(&"DELETE /v1/locks/lk-g1"));
            assert!(!lines(&seen).contains(&"DELETE /v1/locks/lk-s1"));
        });
        // nothing more was taken, and nothing given back twice
        let seen = lock(&shared).seen.clone();
        let count = |line: &str| lines(&seen).iter().filter(|l| **l == line).count();
        assert_eq!((count(LOCKS), count("DELETE /v1/locks/lk-g1")), (2, 1));
        assert_eq!(lock(&asked).len(), 1);
    }

    #[test]
    fn a_long_removal_keeps_its_lock() {
        let (socket, _) = pane_host(vec![(200, "")], Duration::from_millis(500));
        let (base, shared) = kernel(due(&["s1"]));
        let mut d = drone_at(&base, &socket, &["s1"]);
        d.wipe_refresh = Duration::from_millis(200);
        d.run_wipes();
        let seen = lock(&shared).seen.clone();
        let refresh: Vec<&Seen> = seen
            .iter()
            .filter(|s| s.line == "POST /v1/locks/lk-s1/refresh")
            .collect();
        assert!(!refresh.is_empty(), "{:?}", lines(&seen));
        assert_eq!(refresh[0].body, json!({ "ttl": 300 }));
    }

    #[test]
    fn no_enrolment_while_one_is_redeemed() {
        let t0 = Instant::now();
        let mut t = EnrollTurn::new(ENROLL_EVERY);
        assert!(t.ready(t0));
        assert_eq!(t.take(t0), Ok(None));
        // the redemption runs longer than the pace: the next job waits for it
        let later = t0 + ENROLL_EVERY + Duration::from_secs(10);
        assert!(!t.ready(later));
        assert!(t.take(later).is_err());
        t.done();
        assert!(t.ready(later));
        assert_eq!(t.take(later), Ok(Some(t0)));
        // a turn whose claim failed is given back whole: pace and worker are free again
        t.give_back(Some(t0));
        assert!(t.ready(later));
        // done early does not shorten the pace
        let mut t = EnrollTurn::new(ENROLL_EVERY);
        assert!(t.take(t0).is_ok());
        t.done();
        assert!(!t.ready(t0 + Duration::from_secs(14)));
        assert!(t.ready(t0 + ENROLL_EVERY));
    }

    /// A drone whose waits are short: a second takes 10 ms.
    fn quick(base: &str, socket: &std::path::Path, sessions: &[&str]) -> Drone {
        let mut d = drone_at(base, socket, sessions);
        d.client.backoff = Duration::ZERO;
        d.second = Duration::from_millis(10);
        d
    }

    /// A drone taken off its fleet looks for its filters ever more seldom, reports nothing meanwhile, and
    /// once it is bound again registers without a restart and is as quick as before.
    #[test]
    fn a_drone_taken_off_its_fleet_waits_and_comes_back() {
        let (socket, asked) = pane_host(Vec::new(), Duration::ZERO);
        let (base, shared) = kernel(Script {
            away: true,
            ..Script::default()
        });
        let mut d = quick(&base, &socket, &["s1"]);
        d.second = Duration::from_millis(20);
        *lock(&d.registration) = Some(json!({ "fleet": "f" }));
        let polls = |after: Option<String>| {
            let began = Instant::now();
            let next = d.poll(Part::Run, after);
            (next, began.elapsed().as_millis())
        };
        let mut waits = Vec::new();
        for _ in 0..4 {
            let (next, ms) = polls(Some("7".into()));
            assert_eq!(next, None, "it reads all open jobs once it is back");
            waits.push(ms);
        }
        // 2, 4, 8 and 16 seconds of 20 ms
        for (ms, at_least) in waits.iter().zip([40, 80, 160, 320]) {
            assert!(*ms >= at_least, "{waits:?}");
        }
        d.list_once();
        assert!(lock(&asked).is_empty(), "the panes are not even listed");
        assert!(calls(&shared, "/ops/registerDrone").is_empty());
        {
            let mut k = lock(&shared);
            k.away = false;
            k.objects = Some(json!({ "id": "f", "parts": [
                { "type": FLEET, "attributes": { "state": "requested" } },
            ] }));
        }
        assert_eq!(polls(None).0, Some("1".into()));
        assert_eq!(calls(&shared, "/ops/registerDrone").len(), 1);
        d.list_once();
        assert!(!lock(&asked).is_empty());
        // the next time it begins with the short wait
        lock(&shared).away = true;
        assert!(polls(None).1 < 160);
    }

    /// The reconcile may be the first to see that the drone is bound again: nobody waits on then.
    #[test]
    fn a_registration_ends_the_wait() {
        let (socket, _) = pane_host(Vec::new(), Duration::ZERO);
        let (base, shared) = kernel(Script {
            away: true,
            objects: Some(json!({ "id": "f", "parts": [
                { "type": FLEET, "attributes": { "state": "requested" } },
            ] })),
            ..Script::default()
        });
        let mut d = quick(&base, &socket, &[]);
        d.second = Duration::from_secs(1);
        *lock(&d.registration) = Some(json!({ "fleet": "f" }));
        lock(&d.away).insert(Part::Screen, 9);
        let began = Instant::now();
        std::thread::scope(|s| {
            s.spawn(|| d.poll(Part::Screen, None));
            while calls(&shared, "events?wait=0").is_empty() && began.elapsed().as_secs() < 5 {
                std::thread::sleep(Duration::from_millis(5));
            }
            std::thread::sleep(Duration::from_millis(50));
            d.check_fleet();
        });
        assert!(began.elapsed() < Duration::from_secs(8));
    }

    fn calls(shared: &Mutex<Script>, op: &str) -> Vec<Seen> {
        let seen = &lock(shared).seen;
        let of = |s: &&Seen| s.line.ends_with(op);
        seen.iter().filter(of).cloned().collect()
    }

    /// Runs the pace the drone's threads keep, until `done` or five seconds have passed.
    fn pace(d: &Drone, done: impl Fn() -> bool) {
        let began = Instant::now();
        while !done() && began.elapsed() < Duration::from_secs(5) {
            d.retry_claims();
            d.retry_reports();
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// While someone else holds or writes the agent the home stays removed, the drone keeps its
    /// lock and reports again with the same key; nothing counts as a failed attempt.
    #[test]
    fn a_removal_waits_for_an_agent_someone_else_holds() {
        for held in [
            "lock.held a1",
            "lock.held",
            "order.retry",
            "version.changed",
            "version.changed s1",
        ] {
            let (socket, asked) = pane_host(vec![(200, "")], Duration::ZERO);
            // the client repeats `order.retry` itself, several times a call
            let n = if held == "order.retry" { 9 } else { 2 };
            let (base, shared) = kernel(Script {
                reports: vec![(409, held); n],
                ..due(&["s1"])
            });
            quick(&base, &socket, &["s1"]).run_wipes();
            let reports = calls(&shared, "/ops/reportWipe");
            assert_eq!(reports.len(), n + 1, "{held}");
            for r in &reports {
                assert_eq!(r.headers["i3cm-lock"], "lk-s1");
                assert_eq!(
                    r.headers["idempotency-key"],
                    reports[0].headers["idempotency-key"]
                );
            }
            assert!(calls(&shared, "/fail").is_empty(), "{held}");
            assert_eq!(lock(&asked).len(), 1);
        }
        // held for longer: left alone, its lock given back at the end, and still no attempt counted
        for held in ["lock.held a1", "version.changed"] {
            let (socket, _) = pane_host(vec![(200, "")], Duration::ZERO);
            let (base, shared) = kernel(Script {
                reports: vec![(409, held); 20],
                ..due(&["s1"])
            });
            let d = quick(&base, &socket, &["s1"]);
            d.run_wipes();
            assert_eq!(calls(&shared, "/ops/reportWipe").len(), 5, "{held}");
            assert!(calls(&shared, "/fail").is_empty(), "{held}");
            assert_eq!(calls(&shared, "DELETE /v1/locks/lk-s1").len(), 1);
            assert!(
                lock(&d.agents).contains_key("s1"),
                "the agent is still there"
            );
        }
    }

    /// A removal whose report keeps being overtaken counts as a failed attempt from the third round
    /// on, with the reason; one that is held never does, and a conflict that passes neither.
    #[test]
    fn a_removal_overtaken_round_after_round_tells_the_reason() {
        // one round per answer list; how many attempts are counted after each
        let rounds = |answers: &[&'static str], fails: Vec<(u16, &'static str)>| {
            let (socket, _) = pane_host(vec![(200, ""); answers.len()], Duration::ZERO);
            let (base, shared) = kernel(Script {
                fails,
                ..Script::default()
            });
            let d = quick(&base, &socket, &["s1"]);
            let counted: Vec<usize> = answers
                .iter()
                .map(|a| {
                    {
                        let mut s = lock(&shared);
                        s.due.push("s1".into());
                        s.reports = match *a {
                            "" => vec![],
                            a => vec![(409, a); WIPE_REPORT_S.len() + 1],
                        };
                    }
                    d.run_wipes();
                    calls(&shared, "/fail").len()
                })
                .collect();
            assert_eq!(
                calls(&shared, "DELETE /v1/locks/lk-s1").len(),
                answers.iter().filter(|a| !a.is_empty()).count(),
                "each lock is given back once"
            );
            (counted, calls(&shared, "/fail"))
        };
        const V: &str = "version.changed";
        const H: &str = "lock.held a1";
        let (counted, fails) = rounds(&[V; 5], vec![]);
        assert_eq!(counted, [0, 0, 1, 2, 3]);
        assert_eq!(
            fails[0].body["message"],
            "module refused the report (version.changed)"
        );
        assert_eq!(fails[0].body["final"], false);
        // failed for good and tried again by a person: counted anew
        let (counted, _) = rounds(&[V; 6], vec![(200, "")]);
        assert_eq!(counted, [0, 0, 1, 1, 1, 2]);
        // held in between: not counted, nor forgotten
        assert_eq!(rounds(&[V, H, V, H, V, H], vec![]).0, [0, 0, 0, 0, 1, 1]);
        // held only, or over in time
        assert_eq!(rounds(&[H; 6], vec![]).0, [0; 6]);
        assert_eq!(rounds(&[V, V, ""], vec![]).0, [0; 3]);
        // another refusal in between is an attempt of its own, and the rounds start anew
        let (counted, _) = rounds(&[V, V, "grant.beyond_own", V, V, V], vec![]);
        assert_eq!(counted, [0, 0, 1, 1, 1, 2]);
    }

    /// A report that meets a held session is made again with the same key and body, while the
    /// drone goes on with other agents; the agent's state is then reported anew.
    #[test]
    fn a_report_waits_for_a_held_session_and_holds_up_nobody() {
        const REPORT_JOB: &str = "/ops/reportJob";
        let (socket, asked) = pane_host(vec![(404, "not_found"); 3], Duration::ZERO);
        let (base, shared) = kernel(Script {
            jobs: vec![(REPORT_JOB, S, 409, "lock.held x"); 6],
            ..Script::default()
        });
        let d = quick(&base, &socket, &[S, "s2"]);
        let stop = |id: &str| {
            let mut s = session(Some((1, "open", "stop", "t")), None);
            s["id"] = json!(id);
            s
        };
        d.handle_session(&stop(S), &[Part::Run]);
        assert_eq!(calls(&shared, REPORT_JOB).len(), 1, "it did not wait");
        d.handle_session(&stop("s2"), &[Part::Run]);
        assert_eq!(calls(&shared, REPORT_JOB).len(), 2, "the other is served");
        // read as open once more, late: not carried out again
        d.handle_session(&stop(S), &[Part::Run]);
        pace(&d, || lock(&d.reports).is_empty());
        let all: Vec<Seen> = calls(&shared, REPORT_JOB)
            .into_iter()
            .filter(|r| r.body["job"] == json!(S))
            .collect();
        assert_eq!(all.len(), 7);
        for r in &all {
            assert_eq!(r.body, all[0].body);
            assert_eq!(
                r.headers["idempotency-key"],
                all[0].headers["idempotency-key"]
            );
        }
        assert_eq!(lock(&asked).len(), 2, "each stopped once");
        assert_eq!(lock(&d.agents)[S].debounce.reported, None);
        assert!(lock(&d.agents)["s2"].debounce.reported.is_some());
    }

    /// It ends: a report that never goes through is given up, and one answered otherwise too.
    #[test]
    fn a_report_is_not_made_for_ever() {
        let (socket, _) = pane_host(Vec::new(), Duration::ZERO);
        for (answers, most) in [
            (vec![("/ops/reportJob", S, 409, "lock.held x"); 500], 60),
            (
                vec![
                    ("/ops/reportJob", S, 409, "lock.held x"),
                    ("/ops/reportJob", S, 400, "flotte.bad_report"),
                ],
                2,
            ),
        ] {
            let (base, shared) = kernel(Script {
                jobs: answers,
                ..Script::default()
            });
            let d = quick(&base, &socket, &[S]);
            d.handle_session(&session(Some((1, "open", "stop", "t")), None), &[Part::Run]);
            pace(&d, || lock(&d.reports).is_empty());
            assert!(lock(&d.reports).is_empty());
            let n = calls(&shared, "/ops/reportJob").len();
            assert!((2..=most).contains(&n), "{n}");
        }
    }

    /// An orderly end makes the remembered reports at once.
    #[test]
    fn a_drone_that_ends_makes_its_remembered_reports() {
        let (socket, _) = pane_host(Vec::new(), Duration::ZERO);
        let (base, shared) = kernel(Script {
            jobs: vec![("/ops/reportJob", S, 409, "lock.held x"); 2],
            ..Script::default()
        });
        let mut d = quick(&base, &socket, &[S]);
        d.second = Duration::from_millis(200);
        d.handle_session(&session(Some((1, "open", "stop", "t")), None), &[Part::Run]);
        d.let_go();
        assert_eq!(calls(&shared, "/ops/reportJob").len(), 3);
        assert!(lock(&d.reports).is_empty());
    }

    /// An input whose claim meets a held session is claimed again with the same key and typed
    /// once; after its time, or when it is no longer open, not at all.
    #[test]
    fn an_input_waits_for_a_held_session_only_so_long() {
        let keys = |state: &str| session(Some((1, state, "keys", "t")), None);
        let script = |n: usize, state: &str| Script {
            jobs: vec![("/ops/claimJob", S, 409, "lock.held x"); n],
            claim: json!({ "payload": "ls", "enter": false, "paneRef": "%1" }),
            objects: Some(keys(state)),
            ..Script::default()
        };
        // held for a moment
        let (socket, asked) = pane_host(vec![(200, "")], Duration::ZERO);
        let (base, shared) = kernel(script(2, "open"));
        let d = quick(&base, &socket, &[S]);
        d.handle_session(&keys("open"), &[Part::Run]);
        assert!(lock(&asked).is_empty());
        pace(&d, || lock(&d.claims).is_empty());
        let claims = calls(&shared, "/ops/claimJob");
        assert_eq!(claims.len(), 3);
        assert!(claims.iter().all(|c| c.headers["idempotency-key"]
            == claims[0].headers["idempotency-key"]
            && c.body == claims[0].body));
        let typed = |asked: &Mutex<Vec<String>>| {
            let lines = lock(asked);
            lines.iter().filter(|l| l.contains("/text")).count()
        };
        assert_eq!(typed(&asked), 1);
        // held for longer than an input lives
        let (socket, asked) = pane_host(Vec::new(), Duration::ZERO);
        let (base, shared) = kernel(script(500, "open"));
        let d = quick(&base, &socket, &[S]);
        d.handle_session(&keys("open"), &[Part::Run]);
        pace(&d, || lock(&d.claims).is_empty());
        let n = calls(&shared, "/ops/claimJob").len();
        assert!((3..=8).contains(&n), "{n}");
        std::thread::sleep(Duration::from_millis(100));
        d.retry_claims();
        assert_eq!(calls(&shared, "/ops/claimJob").len(), n);
        assert_eq!(typed(&asked), 0);
        // the module closed it meanwhile
        let (base, shared) = kernel(script(500, "expired"));
        let d = quick(&base, &socket, &[S]);
        d.handle_session(&keys("open"), &[Part::Run]);
        pace(&d, || lock(&d.claims).is_empty());
        assert_eq!(calls(&shared, "/ops/claimJob").len(), 1);
        assert_eq!(typed(&asked), 0);
    }

    /// A report overtaken more often than it is repeated at once is made later, with the same key
    /// and body: the input is typed once, and its outcome reaches the module.
    #[test]
    fn a_report_overtaken_again_and_again_is_made_later() {
        const REPORT_JOB: &str = "/ops/reportJob";
        let open = session(Some((1, "open", "keys", "t")), None);
        let (socket, asked) = pane_host(vec![(200, "")], Duration::ZERO);
        let typed = || {
            let lines = lock(&asked);
            lines.iter().filter(|l| l.contains("/text")).count()
        };
        let (base, shared) = kernel(Script {
            jobs: vec![(REPORT_JOB, S, 409, "version.changed"); 9],
            claim: json!({ "payload": "ls", "enter": false, "paneRef": "%1" }),
            objects: Some(session(Some((1, "claimed", "keys", "t")), None)),
            ..Script::default()
        });
        let d = quick(&base, &socket, &[S]);
        d.handle_session(&open, &[Part::Run]);
        let at_once = VERSION_RETRIES as usize + 1;
        assert_eq!(calls(&shared, REPORT_JOB).len(), at_once, "it did not wait");
        assert_eq!(lock(&d.reports).len(), 1);
        // read as open once more, late: not typed again
        d.handle_session(&open, &[Part::Run]);
        pace(&d, || lock(&d.reports).is_empty());
        let all = calls(&shared, REPORT_JOB);
        assert_eq!(all.len(), 10);
        for r in &all {
            assert_eq!(r.body, all[0].body);
            assert_eq!(
                r.headers["idempotency-key"],
                all[0].headers["idempotency-key"]
            );
        }
        assert_eq!(calls(&shared, "/ops/claimJob").len(), 1);
        assert_eq!(typed(), 1);
        // it ends all the same
        let (base, shared) = kernel(Script {
            jobs: vec![(REPORT_JOB, S, 409, "version.changed"); 2000],
            objects: Some(session(Some((1, "claimed", "stop", "t")), None)),
            ..Script::default()
        });
        let d = quick(&base, &socket, &[S]);
        d.handle_session(&session(Some((1, "open", "stop", "t")), None), &[Part::Run]);
        pace(&d, || lock(&d.reports).is_empty());
        assert!(lock(&d.reports).is_empty());
        let n = calls(&shared, REPORT_JOB).len();
        assert!((2 * at_once..=60 * at_once).contains(&n), "{n}");
        // another job took the session meanwhile: nothing is remembered
        let (base, shared) = kernel(Script {
            jobs: vec![(REPORT_JOB, S, 409, "version.changed"); 9],
            objects: Some(session(Some((2, "claimed", "stop", "t2")), None)),
            ..Script::default()
        });
        let d = quick(&base, &socket, &[S]);
        d.handle_session(&session(Some((1, "open", "stop", "t")), None), &[Part::Run]);
        assert_eq!(calls(&shared, REPORT_JOB).len(), 1);
        assert!(lock(&d.reports).is_empty());
    }

    /// An input whose claim is overtaken again and again is claimed later with the same key and
    /// typed once; after its time not at all.
    #[test]
    fn a_claim_overtaken_again_and_again_is_made_later() {
        let open = session(Some((1, "open", "keys", "t")), None);
        let at_once = VERSION_RETRIES as usize + 1;
        for (times, typed) in [(9, 1), (2000, 0)] {
            let (socket, asked) = pane_host(vec![(200, "")], Duration::ZERO);
            let (base, shared) = kernel(Script {
                jobs: vec![("/ops/claimJob", S, 409, "version.changed"); times],
                claim: json!({ "payload": "ls", "enter": false, "paneRef": "%1" }),
                objects: Some(open.clone()),
                ..Script::default()
            });
            let d = quick(&base, &socket, &[S]);
            d.handle_session(&open, &[Part::Run]);
            assert_eq!(calls(&shared, "/ops/claimJob").len(), at_once);
            assert!(lock(&asked).is_empty());
            pace(&d, || lock(&d.claims).is_empty());
            let claims = calls(&shared, "/ops/claimJob");
            if typed == 1 {
                assert_eq!(claims.len(), 10);
            } else {
                assert!(
                    (2 * at_once..=8 * at_once).contains(&claims.len()),
                    "{}",
                    claims.len()
                );
            }
            assert!(claims.iter().all(|c| c.headers["idempotency-key"]
                == claims[0].headers["idempotency-key"]
                && c.body == claims[0].body));
            let lines = lock(&asked);
            let n = lines.iter().filter(|l| l.contains("/text")).count();
            assert_eq!(n, typed);
        }
    }
}
