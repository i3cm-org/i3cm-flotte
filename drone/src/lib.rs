// SPDX-License-Identifier: Apache-2.0
//! The control part of a fleet drone.
//!
//! It registers with the fleet module, waits for open work at the sessions on two filters (long
//! poll): `flotte:jobs` for the jobs of a session (part `flotte:Job`: start, stop, keys, enroll,
//! wipe) and `flotte:screenJobs` for its snapshots (part `flotte:ScreenJob`). It carries them to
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
//! looks at its fleet: a fleet marked `stopped` gets a new `registerDrone`.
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
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use flotte_logic::rules::{self, Debounce};
use flotte_logic::{AGENT, FLEET, JOB, SESSION, attr, attr_i64, attr_str, first_ref, id_of};
use i3cm_core_client::{Client, Error, Reload, TokenCheck, idempotency_key, is_bearer_refused};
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
/// How often in a row a session is read again after its job was replaced under the drone.
pub const CONFLICT_ROUNDS: u32 = 5;
/// How often a claim or report is repeated after the kernel's `version.changed`.
pub const VERSION_RETRIES: u32 = 3;
/// How long after typing the screen is read for the job's outcome.
pub const KEYS_SETTLE: Duration = Duration::from_secs(1);
/// Longest pause between two attempts at start.
pub const RETRY_MAX: Duration = Duration::from_secs(30);
/// At most one enrolment job is taken per this time (the gateway counts redemptions per address).
pub const ENROLL_EVERY: Duration = Duration::from_secs(15);
/// How often deferred enrolment jobs are looked at again.
pub const DEFERRED_EVERY: Duration = Duration::from_secs(1);
/// How long a wipe the pane host could not carry out (not reachable, held, failed itself) is
/// tried again, from its claim: within the time the module still takes a late report.
pub const WIPE_RETRY_FOR: Duration = Duration::from_secs(9 * 60);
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
    /// `flotte:Job`: start, stop, keys, enroll, wipe; claimed, then reported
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
    /// tried often enough
    GiveUp,
}

/// `tries`: the repeats made so far; `read`: the part as read again (`Err` when the session could
/// not be read).
pub fn after_version_changed(
    tries: u32,
    ours: &JobKey,
    read: Result<Option<&PartView>, ()>,
) -> AfterVersionChanged {
    if tries >= VERSION_RETRIES {
        return AfterVersionChanged::GiveUp;
    }
    match read {
        Err(()) => AfterVersionChanged::Again,
        Ok(Some(v)) if v.key == *ours => AfterVersionChanged::Again,
        Ok(_) => AfterVersionChanged::Superseded,
    }
}

/// The kernel's answer to a repeated call whose answer it does not keep (`claimJob` carries the
/// input or the sealed code): the call went through, the answer is gone.
pub const SECRET_RESULT: &str = "idempotency.secret_result";
/// The outcome of a job whose claim's answer got lost: this drone carried nothing out.
pub const NOT_DELIVERED: &str = "not_delivered";

/// Whether an error says that the job was replaced under the drone.
pub fn is_conflict(error_id: &str) -> bool {
    matches!(error_id, "flotte.job_taken" | "flotte.job_closed")
}

/// What the drone keeps of the jobs it works on: the ones in hand (never twice at once), the last
/// one claimed or reported per session and part (a late read of it as open is not taken again),
/// and the rounds of reading a session again after a conflict.
#[derive(Debug, Default)]
pub struct Book {
    busy: BTreeSet<Slot>,
    taken: BTreeMap<(String, Part), (i64, String)>,
    conflicts: BTreeMap<String, u32>,
}

impl Book {
    /// Takes the job in hand; false when it is in hand already or was taken before.
    pub fn begin(&mut self, k: &JobKey) -> bool {
        if self.busy.contains(&k.slot())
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

/// The answer to a claim or report.
#[derive(Debug)]
enum Answer {
    Ok(Value),
    /// an earlier call with the same key went through, and its answer is not given again
    Lost,
    Conflict,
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

/// What one try of a wipe gave.
#[derive(Debug, Clone, PartialEq)]
pub enum WipeTry {
    /// The agent is gone from the pane host (also when it was not there).
    Done,
    /// The pane host refused for good: the job's outcome.
    Failed(Value),
    /// The pane host could not carry it out now (not reachable, held, failed itself): try again.
    Again(HostError),
}

/// Judges one try of a wipe.
pub fn wipe_try(r: Result<(), HostError>) -> WipeTry {
    match r {
        Ok(()) => WipeTry::Done,
        Err(e) if e.is("not_found") => WipeTry::Done,
        Err(e @ (HostError::Down(_) | HostError::NoAnswer(_))) => WipeTry::Again(e),
        Err(e @ HostError::Refused { status, .. }) if status >= 500 => WipeTry::Again(e),
        Err(_) => WipeTry::Failed(json!({ "outcome": "failed", "error": "rejected" })),
    }
}

/// A claimed wipe the pane host could not carry out yet.
#[derive(Debug, Clone)]
struct PendingWipe {
    requested_at: String,
    name: String,
    since: Instant,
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
    /// claimed wipes to try again
    wipes: Mutex<BTreeMap<Slot, PendingWipe>>,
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
            seal: SealKey::generate(),
            registration: Mutex::new(None),
            register_error: Mutex::new(None),
            book: Mutex::new(Book::default()),
            enroll_turn: Mutex::new(EnrollTurn::new(ENROLL_EVERY)),
            deferred: Mutex::new(BTreeMap::new()),
            enrolments: Mutex::new(enrolments),
            enrolments_in: Mutex::new(Some(enrolments_in)),
            wipes: Mutex::new(BTreeMap::new()),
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
        let mut r = self.client.module_op("flotte", op, &body, key, None);
        if let Err(e) = &r
            && is_auth(e)
            && self.renew_or_stop(e)
        {
            r = self.client.module_op("flotte", op, &body, key, None);
            if let Err(e) = &r
                && is_auth(e)
            {
                self.give_up(Stop::Token(e.to_string()));
            }
        }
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
    /// still carries the job, the call is repeated with the same key, at most
    /// [`VERSION_RETRIES`] times.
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
                Err(e) if e.error_id() == "version.changed" => {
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
                        AfterVersionChanged::GiveUp => {
                            log(&format!("{op} {key}: {e}"));
                            return Answer::Failed;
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
        match self.job_call("claimJob", key, key.claim_body(), &key.claim_key()) {
            Answer::Ok(v) => {
                lock(&self.book).taken(key);
                Ok(Some(v))
            }
            Answer::Lost => {
                lock(&self.book).taken(key);
                Ok(None)
            }
            Answer::Conflict => Err(Next::Reread),
            Answer::Failed => Err(Next::Done),
        }
    }

    fn report(&self, key: &JobKey, outcome: Value) -> Next {
        let done = outcome
            .get("outcome")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        match self.job_call(
            "reportJob",
            key,
            key.report_body(outcome),
            &key.report_key(&done),
        ) {
            Answer::Ok(_) => {
                if key.part == Part::Screen {
                    lock(&self.book).taken(key);
                }
                Next::Done
            }
            Answer::Conflict => Next::Reread,
            Answer::Lost | Answer::Failed => Next::Done,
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
                        Ok(Some(s)) => (session.clone(), attr_str(&s, SESSION, "accountId")),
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
            "wipe" => {
                if let Err(n) = self.claim(key) {
                    return n;
                }
                let pending = PendingWipe {
                    requested_at: key.requested_at.clone(),
                    name: agent.name.clone(),
                    since: Instant::now(),
                };
                // while the client cools down after a failure the try fails at once: the wipe
                // waits for its next try instead
                let r = if self.host.cooling() {
                    Err(HostError::Down("cooling down after a failure".into()))
                } else {
                    self.host.remove(&agent.name)
                };
                self.wipe_tried(key, pending, wipe_try(r))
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

    /// Reports a tried wipe, or keeps it for another try while its time lasts.
    fn wipe_tried(&self, key: &JobKey, pending: PendingWipe, tried: WipeTry) -> Next {
        let outcome = match tried {
            WipeTry::Done => {
                lock(&self.agents).remove(&key.session);
                json!({ "outcome": "done" })
            }
            WipeTry::Failed(outcome) => outcome,
            WipeTry::Again(e) if pending.since.elapsed() < WIPE_RETRY_FOR => {
                log(&format!("wipe {key}: {}: {e}; trying again", pending.name));
                lock(&self.wipes).insert(key.slot(), pending);
                return Next::Done;
            }
            WipeTry::Again(e) => Self::host_failure(&e),
        };
        self.report(key, outcome)
    }

    /// Tries the kept wipes again, once the client no longer cools down. A wipe the session no
    /// longer carries as claimed (replaced, closed, gone) is dropped without a report. A wipe is
    /// idempotent: one the pane host carried out unseen is `not_found` now, which is done.
    pub fn retry_wipes(&self) {
        let due: BTreeMap<Slot, PendingWipe> = {
            let mut w = lock(&self.wipes);
            if w.is_empty() || self.host.cooling() {
                return;
            }
            std::mem::take(&mut *w)
        };
        let keys: Vec<JobKey> = due
            .iter()
            .map(|((session, part, seq), p)| JobKey {
                session: session.clone(),
                part: *part,
                seq: *seq,
                requested_at: p.requested_at.clone(),
            })
            .collect();
        let Some(sessions) = self.read_sessions(&keys) else {
            // not read: kept for the next try, unless another try came meanwhile
            let mut w = lock(&self.wipes);
            for (slot, p) in due {
                w.entry(slot).or_insert(p);
            }
            return;
        };
        let (keep, dropped) = sift(&keys, &sessions, &["claimed"]);
        for k in dropped {
            log(&format!("wipe {k}: no longer the session's; dropped"));
        }
        let mut due = due;
        for v in keep {
            let Some(pending) = due.remove(&v.key.slot()) else {
                continue;
            };
            let r = if self.host.cooling() {
                Err(HostError::Down("cooling down after a failure".into()))
            } else {
                self.host.remove(&pending.name)
            };
            if self.wipe_tried(&v.key, pending, wipe_try(r)) == Next::Reread {
                self.after_conflict(&v.key.session);
            }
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
    /// `stopped`.
    pub fn reconcile(&self) {
        for part in Part::ALL {
            let _ = self.scan(part);
        }
        self.check_fleet();
    }

    /// Registers again when the fleet is marked `stopped`, with the parameters of the start;
    /// errors are logged once per error id and tried at the next reconcile.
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
        if state.as_deref() != Some("stopped") {
            return;
        }
        let Some(body) = lock(&self.registration).clone() else {
            return;
        };
        match self.register_with(&body) {
            Ok(()) => {
                *lock(&self.register_error) = None;
                log("the fleet was marked stopped: registered again");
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
        if lock(&self.scanning).remove(&part) {
            log(&format!("events of {} again", part.what()));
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
            after_version_changed(VERSION_RETRIES, &ours, Ok(Some(&same))),
            GiveUp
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
    fn a_kept_wipe_is_tried_again_only_while_the_session_carries_it_claimed() {
        let ours = key(Part::Run, 3, "t3");
        let claimed = by_id(vec![session(Some((3, "claimed", "wipe", "t3")), None)]);
        let ours_only = std::slice::from_ref(&ours);
        assert_eq!(sift(ours_only, &claimed, &["claimed"]).0.len(), 1);
        // replaced by another job, or closed meanwhile (expired)
        for s in [
            session(Some((4, "open", "start", "t4")), None),
            session(Some((3, "expired", "wipe", "t3")), None),
            session(None, None),
        ] {
            let (keep, dropped) = sift(ours_only, &by_id(vec![s]), &["claimed"]);
            assert!(keep.is_empty());
            assert_eq!(dropped, ours_only);
        }
    }

    #[test]
    fn a_kept_slot_holds_its_request_time() {
        // deferred jobs and wipes are kept by (session, part, seq) and remember when they were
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
    fn a_wipe_is_tried_again_until_the_pane_host_carries_it_out() {
        let refused = |status, error: &str| HostError::Refused {
            status,
            error: error.into(),
            description: String::new(),
        };
        assert_eq!(wipe_try(Ok(())), WipeTry::Done);
        assert_eq!(wipe_try(Err(refused(404, "not_found"))), WipeTry::Done);
        for again in [
            HostError::Down("cooling down after a failure".into()),
            HostError::NoAnswer("deadline".into()),
            refused(502, "tmux"),
            refused(503, "busy"),
        ] {
            assert!(
                matches!(wipe_try(Err(again.clone())), WipeTry::Again(_)),
                "{again}"
            );
        }
        assert_eq!(
            wipe_try(Err(refused(400, "invalid"))),
            WipeTry::Failed(json!({ "outcome": "failed", "error": "rejected" }))
        );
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
}
