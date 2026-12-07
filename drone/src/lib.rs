//! The control part of a fleet drone.
//!
//! It registers with the fleet module, waits for open jobs on the filter `flotte:jobs` (long
//! poll), carries them to the pane host and reports their outcome, and reports the sessions'
//! states from the pane host's listing (debounced, within the module's budget). It has no port of
//! its own; it talks only to the kernel and to the pane host's socket.

pub mod panehost;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use flotte_logic::rules::{self, Debounce};
use flotte_logic::{AGENT, FLEET, JOB, SESSION, attr_i64, attr_str, first_ref, id_of};
use i3cm_core_client::{Client, Error, Reload, TokenCheck, idempotency_key, is_bearer_refused};
use serde_json::{Value, json};

use panehost::{HostError, PaneHost};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const JOBS_FILTER: &str = "flotte:jobs";
/// Seconds of one long poll.
pub const WAIT_S: u32 = 30;
/// How often the pane host's listing is read.
pub const LIST_EVERY: Duration = Duration::from_secs(2);
/// How often the token file is read again (besides at once after a 401).
pub const TOKEN_EVERY: Duration = Duration::from_secs(60);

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
}

fn is_auth(e: &Error) -> bool {
    is_bearer_refused(e) || matches!(e, Error::Auth { status: 401, .. })
}

impl Drone {
    /// Reads the token, checks it with the kernel, finds the fleet.
    pub fn connect(cfg: &Config) -> Result<Drone, Stop> {
        let client = Client::from_token_file(&cfg.server, &cfg.token_file)
            .map_err(|e| Stop::Token(format!("token file: {}", e.kind())))?;
        let mut me = client.drone_me();
        if me.as_ref().is_err_and(is_auth) {
            // a token being replaced: read the file once more
            if let Ok(Reload::Taken) = client.reload_token_file(&cfg.token_file) {
                let _ = client.confirm_token();
            }
            me = client.drone_me();
        }
        let me = match me {
            Ok(v) => v,
            Err(e) if is_auth(&e) => return Err(Stop::Token(e.to_string())),
            Err(e) => return Err(Stop::Fleet(format!("drone account: {e}"))),
        };
        let account = me
            .get("account")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let fleet = match &cfg.fleet {
            Some(f) => f.clone(),
            None => {
                let r = client
                    .get(&format!("/v1/types/{FLEET}/objects"))
                    .map_err(|e| Stop::Fleet(format!("fleets: {e}")))?;
                let list = r
                    .body
                    .get("objects")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let mine: Vec<String> = list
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
        Ok(Drone {
            client,
            host: PaneHost::new(&cfg.socket),
            token_file: cfg.token_file.clone(),
            fleet,
            agents: Mutex::new(BTreeMap::new()),
            token_read: Mutex::new(Instant::now()),
        })
    }

    fn reload_token(&self) {
        *self.token_read.lock().unwrap_or_else(|p| p.into_inner()) = Instant::now();
        match self.client.reload_token_file(&self.token_file) {
            Ok(Reload::Taken) => match self.client.confirm_token() {
                Ok(TokenCheck::RolledBack) => {
                    log("the new token was refused; keeping the previous one")
                }
                Ok(_) => log("took a new token"),
                Err(e) => log(&format!("confirming the new token: {e}")),
            },
            Ok(_) => {}
            Err(e) => log(&format!("token file: {}", e.kind())),
        }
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
            self.reload_token();
        }
    }

    /// A module operation; on a refused bearer the token file is read at once and the call
    /// repeated once.
    pub fn op(&self, op: &str, body: Value, key: &str) -> Result<Value, Error> {
        let mut r = self.client.module_op("flotte", op, &body, key, None);
        if r.as_ref().is_err_and(is_auth) {
            self.reload_token();
            r = self.client.module_op("flotte", op, &body, key, None);
        }
        r.map(|x| x.body)
    }

    /// `registerDrone` with the pane host's profiles; fills the agent table.
    pub fn register(&self) -> Result<(), Stop> {
        let profiles = self.host.profiles().unwrap_or_else(|e| {
            log(&format!("profiles: {e}"));
            Vec::new()
        });
        let started = now_ms().to_string();
        let key = idempotency_key(&["flotte", "registerDrone", &self.fleet, &started]);
        let r = self.op(
            "registerDrone",
            json!({ "fleet": self.fleet, "profiles": profiles, "droneVersion": VERSION }),
            &key,
        );
        let v = match r {
            Ok(v) => v,
            Err(e) if is_auth(&e) => return Err(Stop::Token(e.to_string())),
            Err(e) => return Err(Stop::Fleet(e.to_string())),
        };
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
        let s = self
            .client
            .get(&format!("/v1/objects/{session}"))
            .ok()?
            .body;
        let agent_id = first_ref(&s, "agent")?;
        let a = self
            .client
            .get(&format!("/v1/objects/{agent_id}"))
            .ok()?
            .body;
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
            HostError::Down(_) => Self::failed("host_down"),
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
                if self.claim(&id).is_none() {
                    return;
                }
                let mut r = self.host.create(&agent.name, agent.slot, &agent.profile);
                if r.as_ref().is_err_and(|e| e.is("exists")) {
                    // a dead pane of an earlier run still counts as a session
                    let _ = self.host.stop(&agent.name);
                    r = self.host.create(&agent.name, agent.slot, &agent.profile);
                }
                let outcome = match r {
                    Ok(pane_ref) => {
                        self.set_reported(&session, "running", &pane_ref);
                        json!({ "outcome": "done", "state": "running", "paneRef": pane_ref })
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
                        Ok(()) => json!({ "outcome": "done" }),
                        Err(e) => Self::host_failure(&e),
                    }
                };
                self.report(&id, outcome);
            }
            "wipe" => {
                if self.claim(&id).is_none() {
                    return;
                }
                let outcome = match self.host.remove(&agent.name) {
                    Ok(()) => json!({ "outcome": "done" }),
                    Err(e) if e.is("not_found") => json!({ "outcome": "done" }),
                    Err(e) => Self::host_failure(&e),
                };
                if outcome["outcome"] == "done" {
                    self.agents
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .remove(&session);
                }
                self.report(&id, outcome);
            }
            // enrolment codes come with a later version
            "enroll" => {
                if self.claim(&id).is_some() {
                    self.report(&id, Self::failed("rejected"));
                }
            }
            _ => {}
        }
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

    /// Reads every open job (at start and after `events.gone`).
    pub fn scan(&self) {
        let path = format!(
            "/v1/types/{JOB}/objects?where={}",
            "state%20%3D%20%27open%27"
        );
        match self.client.get(&path) {
            Ok(r) => {
                for j in r
                    .body
                    .get("objects")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    self.handle_job(j);
                }
            }
            Err(e) => log(&format!("open jobs: {e}")),
        }
    }

    /// One long poll on the jobs filter; returns the next cursor.
    pub fn poll(&self, after: Option<String>) -> Option<String> {
        match self
            .client
            .wait_events(JOBS_FILTER, after.as_deref(), WAIT_S)
        {
            Ok(ev) => {
                for e in &ev.events {
                    if e.kind == "leave" {
                        continue;
                    }
                    match self.client.get(&format!("/v1/objects/{}", e.object)) {
                        Ok(r) => self.handle_job(&r.body),
                        Err(err) => log(&format!("job {}: {}", e.object, err.error_id())),
                    }
                }
                let first = after.is_none();
                let next = ev.next.or(after);
                if first {
                    self.scan();
                }
                next
            }
            Err(e) if e.error_id() == "events.gone" => {
                log("events gone: reading the open jobs again");
                None
            }
            Err(e) => {
                if is_auth(&e) {
                    self.reload_token();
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
        if rules::notable(state) && state != old && !pane_ref.is_empty() {
            if let Ok(c) = self.host.capture(&a.name, pane_ref) {
                body["screen"] = json!(c.content);
            }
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
