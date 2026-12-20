// SPDX-License-Identifier: Apache-2.0
//! The control part of a fleet drone.
//!
//! It registers with the fleet module, waits for open jobs on the filter `flotte:jobs` (long
//! poll), carries them to the pane host and reports their outcome, and reports the sessions'
//! states from the pane host's listing (debounced, within the module's budget). It has no port of
//! its own; it talks only to the kernel and to the pane host's socket.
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
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use flotte_logic::rules::{self, Debounce};
use flotte_logic::{AGENT, FLEET, JOB, SESSION, attr_i64, attr_str, first_ref, id_of};
use i3cm_core_client::{Client, Error, Reload, TokenCheck, idempotency_key, is_bearer_refused};
use serde_json::{Value, json};

use panehost::{HostError, PaneHost, Redeemed};
use seal::SealKey;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const JOBS_FILTER: &str = "flotte:jobs";
/// Seconds of one long poll.
pub const WAIT_S: u32 = 30;
/// How often the pane host's listing is read.
pub const LIST_EVERY: Duration = Duration::from_secs(2);
/// How often the token file is read again (besides at once after a 401).
pub const TOKEN_EVERY: Duration = Duration::from_secs(60);
/// How often the open jobs are read while the kernel has no event stream to spare.
pub const SCAN_EVERY: Duration = Duration::from_secs(5);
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

/// How the drone ends.
#[derive(Debug)]
pub enum Stop {
    /// no token is accepted
    Token(String),
    /// no fleet, not bound, or retired
    Fleet(String),
}

impl Stop {
    pub fn code(&self) -> i32 {
        match self {
            Stop::Token(_) => EXIT_TOKEN,
            Stop::Fleet(_) => EXIT_FLEET,
        }
    }
}

impl std::fmt::Display for Stop {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Stop::Token(m) => write!(f, "no token accepted: {m}"),
            Stop::Fleet(m) => write!(f, "fleet: {m}"),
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
    job: String,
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
    session: String,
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
    /// reading the open jobs every few seconds instead of waiting for events
    scanning: Mutex<bool>,
    /// the key codes are sealed to; made at start, never stored
    seal: SealKey,
    /// one enrolment job per [`ENROLL_EVERY`], none while one is redeemed
    enroll_turn: Mutex<EnrollTurn>,
    /// open enrolment jobs that came before their turn
    deferred: Mutex<BTreeSet<String>>,
    /// claimed enrolment jobs to the enrolment worker
    enrolments: Mutex<Sender<Enrolment>>,
    /// taken by the enrolment worker when it starts
    enrolments_in: Mutex<Option<Receiver<Enrolment>>>,
    /// claimed wipes to try again, by job id
    wipes: Mutex<BTreeMap<String, PendingWipe>>,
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

fn pause(attempt: &mut u32) {
    let s = Duration::from_secs(1u64 << (*attempt).min(5)).min(RETRY_MAX);
    *attempt += 1;
    std::thread::sleep(s);
}

fn is_auth(e: &Error) -> bool {
    is_bearer_refused(e) || matches!(e, Error::Auth { status: 401, .. })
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
            scanning: Mutex::new(false),
            seal: SealKey::generate(),
            enroll_turn: Mutex::new(EnrollTurn::new(ENROLL_EVERY)),
            deferred: Mutex::new(BTreeSet::new()),
            enrolments: Mutex::new(enrolments),
            enrolments_in: Mutex::new(Some(enrolments_in)),
            wipes: Mutex::new(BTreeMap::new()),
        })
    }

    /// Why the drone ends, once a lasting refusal said so.
    pub fn stopped(&self) -> Option<Stop> {
        self.stop.lock().unwrap_or_else(|p| p.into_inner()).take()
    }

    fn give_up(&self, s: Stop) {
        let mut stop = self.stop.lock().unwrap_or_else(|p| p.into_inner());
        if stop.is_none() {
            *stop = Some(s);
        }
    }

    /// Reads the token file; whether a new token was taken.
    fn reload_token(&self) -> bool {
        *self.token_read.lock().unwrap_or_else(|p| p.into_inner()) = Instant::now();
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
        let due = self
            .token_read
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .elapsed()
            >= TOKEN_EVERY;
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
        if let Err(e) = &r
            && ["flotte.not_bound", "flotte.fleet_retired"].contains(&e.error_id())
        {
            self.give_up(Stop::Fleet(e.to_string()));
        }
        r.map(|x| x.body)
    }

    /// `registerDrone` with the pane host's profiles; fills the agent table. Other errors than a
    /// refused token, an unbound or a retired fleet are tried again.
    pub fn register(&self) -> Result<(), Stop> {
        let mut attempt = 0;
        let (v, profiles) = loop {
            let profiles = self.host.profiles().unwrap_or_else(|e| {
                log(&format!("profiles: {e}"));
                Vec::new()
            });
            let started = now_ms().to_string();
            let key = idempotency_key(&["flotte", "registerDrone", &self.fleet, &started]);
            let r = self.op(
                "registerDrone",
                json!({ "fleet": self.fleet, "profiles": profiles, "droneVersion": VERSION, "sealKey": self.seal.public_b64() }),
                &key,
            );
            match r {
                Ok(v) => break (v, profiles),
                Err(e) if is_auth(&e) => return Err(Stop::Token(e.to_string())),
                Err(e) if ["flotte.not_bound", "flotte.fleet_retired"].contains(&e.error_id()) => {
                    return Err(Stop::Fleet(e.to_string()));
                }
                Err(e) => {
                    log(&format!("registerDrone: {e}; trying again"));
                    pause(&mut attempt);
                }
            }
        };
        // a refusal during the attempts that was not lasting is forgotten
        self.stop.lock().unwrap_or_else(|p| p.into_inner()).take();
        let mut agents = self.agents.lock().unwrap_or_else(|p| p.into_inner());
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
            profiles.len()
        ));
        Ok(())
    }

    /// The agent of a session, read from the kernel when the drone does not know it yet.
    pub fn agent_of(&self, session: &str) -> Option<Agent> {
        if let Some(a) = self
            .agents
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(session)
        {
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
        self.agents
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(session.to_string(), agent.clone());
        Some(agent)
    }

    fn report(&self, job: &str, outcome: Value) {
        let done = outcome.get("outcome").and_then(Value::as_str).unwrap_or("");
        let key = idempotency_key(&["flotte", "reportJob", job, done]);
        let mut body = outcome;
        body["job"] = json!(job);
        match self.op("reportJob", body, &key) {
            Ok(_) => {}
            Err(e) => log(&format!("reportJob {job}: {e}")),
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

    fn claim(&self, job: &str) -> Option<Value> {
        let key = idempotency_key(&["flotte", "claimJob", job]);
        match self.op("claimJob", json!({ "job": job }), &key) {
            Ok(v) => Some(v),
            Err(e) => {
                log(&format!("claimJob {job}: {}", e.error_id()));
                None
            }
        }
    }

    /// Carries one open job out.
    pub fn handle_job(&self, job: &Value) {
        let id = id_of(job);
        if attr_str(job, JOB, "state") != "open" {
            return;
        }
        let kind = attr_str(job, JOB, "kind");
        let Some(session) = first_ref(job, "session") else {
            return;
        };
        let Some(agent) = self.agent_of(&session) else {
            log(&format!("job {id}: session {session} unknown"));
            return;
        };
        let job_ref = attr_str(job, JOB, "paneRef");
        match kind.as_str() {
            "screen" => {
                let outcome = if job_ref.is_empty() {
                    Self::failed("not_running")
                } else {
                    match self.host.capture(&agent.name, &job_ref) {
                        Ok(c) => {
                            json!({ "outcome": "done", "screen": c.content, "paneRef": job_ref })
                        }
                        Err(e) => Self::host_failure(&e),
                    }
                };
                self.report(&id, outcome);
            }
            "start" => {
                let Some(c) = self.claim(&id) else { return };
                // ids of the kernel, no secrets: the agent registers its pane with them
                let text = |k: &str| c.get(k).and_then(Value::as_str).unwrap_or("").to_string();
                let (sid, account) = (text("session"), text("account"));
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
                                "start {id}: pane of {} not registered ({})",
                                agent.name, started.reason
                            ));
                        }
                        self.set_reported(&session, "running", &started.pane_ref);
                        json!({ "outcome": "done", "state": "running", "paneRef": started.pane_ref })
                    }
                    Err(e) => Self::host_failure(&e),
                };
                self.report(&id, outcome);
            }
            "stop" => {
                if self.claim(&id).is_none() {
                    return;
                }
                let outcome = match self.host.stop(&agent.name) {
                    Ok(()) => json!({ "outcome": "done" }),
                    Err(e) if e.is("not_found") => json!({ "outcome": "done" }),
                    Err(e) => Self::host_failure(&e),
                };
                if outcome["outcome"] == "done" {
                    self.set_reported(&session, "stopped", "");
                }
                self.report(&id, outcome);
            }
            "keys" => {
                let Some(c) = self.claim(&id) else { return };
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
                self.report(&id, outcome);
            }
            "wipe" => {
                if self.claim(&id).is_none() {
                    return;
                }
                let pending = PendingWipe {
                    session: session.clone(),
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
                self.wipe_tried(&id, pending, wipe_try(r));
            }
            "enroll" => self.enroll(&id, &agent),
            _ => {}
        }
    }

    /// An enrolment job: claimed only in its turn (else kept for later) and handed to the
    /// enrolment worker. Without a worker (it ended) the job is carried out here.
    fn enroll(&self, id: &str, agent: &Agent) {
        let previous = {
            let mut turn = self.enroll_turn.lock().unwrap_or_else(|p| p.into_inner());
            match turn.take(Instant::now()) {
                Ok(p) => p,
                Err(()) => {
                    self.deferred
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .insert(id.to_string());
                    return;
                }
            }
        };
        let claimed = self.claim(id);
        self.deferred
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(id);
        let Some(c) = claimed else {
            self.enroll_turn
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .give_back(previous);
            return;
        };
        let text = |k: &str| c.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let of_agent = |k: &str| c.get("agent").and_then(|a| a.get(k));
        let task = Enrolment {
            job: id.to_string(),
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
        let sent = self
            .enrolments
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .send(task);
        if let Err(back) = sent {
            log(&format!(
                "enroll {id}: no enrolment worker; carrying it out here"
            ));
            self.carry_enrolment(back.0);
        }
    }

    /// The enrolment worker: carries out the claimed enrolment jobs one after the other, until
    /// the drone ends (a redemption still running then is abandoned). Run it on a thread of its
    /// own; a second call returns at once.
    pub fn run_enrolments(&self) {
        let Some(jobs) = self
            .enrolments_in
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
        else {
            return;
        };
        for task in jobs {
            self.carry_enrolment(task);
        }
    }

    /// Opens the code, has the pane host redeem it and reports the enroller's exit code; then
    /// the turn is free again (also if this panics). The code lives only in a buffer that is
    /// wiped when dropped, and is in no trace.
    fn carry_enrolment(&self, task: Enrolment) {
        struct Free<'a>(&'a Mutex<EnrollTurn>);
        impl Drop for Free<'_> {
            fn drop(&mut self) {
                self.0.lock().unwrap_or_else(|p| p.into_inner()).done();
            }
        }
        let _free = Free(&self.enroll_turn);
        let (id, name) = (&task.job, &task.name);
        let outcome = match self.seal.open(&task.sealed, &task.agent_id) {
            Err(e) => {
                log(&format!("enroll {id}: the code cannot be opened ({e:?})"));
                Self::failed("stale_key")
            }
            Ok(code) => {
                let r =
                    self.host
                        .redeem(name, task.slot, &task.account, &code, &task.via, now_ms());
                drop(code);
                match r {
                    Ok(r) => {
                        log(&format!("enroll {id}: {name}: enroller exit {}", r.exit));
                        enroll_outcome(r)
                    }
                    Err(e) => {
                        log(&format!("enroll {id}: {name}: {e}"));
                        enroll_host_failure(&e)
                    }
                }
            }
        };
        self.report(id, outcome);
    }

    /// Looks at the deferred enrolment jobs again once their turn has come: a job still open is
    /// carried out, one that is gone or no longer open is forgotten.
    pub fn retry_deferred(&self) {
        let ids: Vec<String> = self
            .deferred
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .cloned()
            .collect();
        if ids.is_empty()
            || !self
                .enroll_turn
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .ready(Instant::now())
        {
            return;
        }
        let jobs = match batch(&self.client, &ids) {
            Ok(j) => j,
            Err(e) => {
                log(&format!("deferred jobs: {e}"));
                return;
            }
        };
        let open: BTreeSet<String> = jobs
            .iter()
            .filter(|j| attr_str(j, JOB, "state") == "open")
            .map(id_of)
            .collect();
        self.deferred
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .retain(|i| open.contains(i));
        for j in &jobs {
            self.handle_job(j);
        }
    }

    /// Reports a tried wipe, or keeps it for another try while its time lasts.
    fn wipe_tried(&self, id: &str, pending: PendingWipe, tried: WipeTry) {
        let outcome = match tried {
            WipeTry::Done => {
                self.agents
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .remove(&pending.session);
                json!({ "outcome": "done" })
            }
            WipeTry::Failed(outcome) => outcome,
            WipeTry::Again(e) if pending.since.elapsed() < WIPE_RETRY_FOR => {
                log(&format!("wipe {id}: {}: {e}; trying again", pending.name));
                self.wipes
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .insert(id.to_string(), pending);
                return;
            }
            WipeTry::Again(e) => Self::host_failure(&e),
        };
        self.report(id, outcome);
    }

    /// Tries the kept wipes again, once the client no longer cools down. A wipe is idempotent:
    /// one the pane host carried out unseen is `not_found` now, which is done.
    pub fn retry_wipes(&self) {
        let due: Vec<(String, PendingWipe)> = {
            let mut w = self.wipes.lock().unwrap_or_else(|p| p.into_inner());
            if w.is_empty() || self.host.cooling() {
                return;
            }
            std::mem::take(&mut *w).into_iter().collect()
        };
        for (id, pending) in due {
            let r = if self.host.cooling() {
                Err(HostError::Down("cooling down after a failure".into()))
            } else {
                self.host.remove(&pending.name)
            };
            self.wipe_tried(&id, pending, wipe_try(r));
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
        if let Some(a) = self
            .agents
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get_mut(session)
        {
            a.debounce.accepted(state, pane_ref);
        }
    }

    /// Reads every open job (at start, after `events.gone`, and while there is no event stream);
    /// whether every open job was read. On a refused bearer the token file is read at once; when
    /// no new token is there, the drone ends.
    pub fn scan(&self) -> bool {
        let open = list_ids(&self.client, JOB, Some("state%20%3D%20%27open%27"))
            .and_then(|ids| batch(&self.client, &ids));
        match open {
            Ok(jobs) => {
                for j in &jobs {
                    self.handle_job(j);
                }
                true
            }
            Err(e) => {
                log(&format!("open jobs: {e}"));
                if is_auth(&e) {
                    let _ = self.renew_or_stop(&e);
                }
                false
            }
        }
    }

    /// One step of the event loop; returns the cursor for the next step.
    ///
    /// Without a cursor (at start, after `events.gone`, or while there is no event stream) the
    /// drone sets up again without a gap: it takes the head of the event stream without waiting,
    /// reads every open job, and then waits for events after that head. A job that changed while
    /// the open jobs were read comes again as an event; handling a job twice is harmless, as the
    /// claim decides.
    pub fn poll(&self, after: Option<String>) -> Option<String> {
        let Some(after) = after else {
            return self.resync();
        };
        match self.client.wait_events(JOBS_FILTER, Some(&after), WAIT_S) {
            Ok(ev) => {
                self.events_again();
                let ids: Vec<String> = ev
                    .events
                    .iter()
                    .filter(|e| e.kind != "leave")
                    .map(|e| e.object.clone())
                    .collect();
                if !ids.is_empty() {
                    match batch(&self.client, &ids) {
                        Ok(jobs) => {
                            for j in &jobs {
                                self.handle_job(j);
                            }
                        }
                        Err(err) => log(&format!("jobs: {err}")),
                    }
                }
                Some(ev.next.unwrap_or(after))
            }
            Err(e) => self.events_failed(e, Some(after)),
        }
    }

    /// Takes the head of the event stream at once, then reads every open job. Only when every
    /// open job was read does the drone continue after that head; otherwise it sets up again a
    /// little later, so that nothing counts as read that was not.
    fn resync(&self) -> Option<String> {
        match self.client.wait_events(JOBS_FILTER, None, 0) {
            Ok(ev) => {
                self.events_again();
                // The events in this answer are left aside on purpose: they lie between the head
                // and `next`, and the scan below reads the state after them. A job still open is
                // found there; one that is no longer open has nothing left to do.
                if !self.scan() {
                    std::thread::sleep(Duration::from_secs(2));
                    return None;
                }
                if ev.next.is_none() {
                    // no cursor to continue from: read the open jobs again a little later
                    log("events: no cursor in the answer");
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
                self.events_failed(e, None)
            }
        }
    }

    fn events_again(&self) {
        if std::mem::take(&mut *self.scanning.lock().unwrap_or_else(|p| p.into_inner())) {
            log("events again");
        }
    }

    fn events_failed(&self, e: Error, after: Option<String>) -> Option<String> {
        match e.error_id() {
            "events.gone" => {
                log("events gone: reading the open jobs again");
                None
            }
            "events.too_many" => {
                let mut scanning = self.scanning.lock().unwrap_or_else(|p| p.into_inner());
                if !*scanning {
                    log("no event stream free: reading the open jobs every few seconds");
                    *scanning = true;
                }
                drop(scanning);
                let _ = self.scan();
                std::thread::sleep(SCAN_EVERY);
                None
            }
            _ => {
                if is_auth(&e) && !self.renew_or_stop(&e) {
                    return after;
                }
                log(&format!("events: {e}"));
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
        let agents: Vec<Agent> = self
            .agents
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .cloned()
            .collect();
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
                let mut all = self.agents.lock().unwrap_or_else(|p| p.into_inner());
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
        let mut all = self.agents.lock().unwrap_or_else(|p| p.into_inner());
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
