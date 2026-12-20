// SPDX-License-Identifier: Apache-2.0
//! Client of the pane host: HTTP/1.0 with JSON over a Unix socket, one request per connection.
//!
//! The pane host's answers are not trusted: every call has a deadline, every answer a size limit,
//! only well-formed records are taken, error texts are cut and cleaned, at most a few calls run at
//! once, and after a failure of the host itself the client waits before it tries again.
//!
//! A call that fails before its request was sent whole ([`HostError::Down`]) was not carried out.
//! A call whose request was sent whole but which got no readable answer in time
//! ([`HostError::NoAnswer`]) may have been carried out: the client cannot tell.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use flotte_logic::rules;
use serde_json::{Value, json};
use zeroize::{Zeroize, Zeroizing};

/// Deadline of one call.
pub const DEADLINE: Duration = Duration::from_secs(12);
/// Deadline of a start: the pane host runs the agent's registration (at most 10 s) first.
pub const START_DEADLINE: Duration = Duration::from_secs(25);
/// How long after it was sent the pane host may still start a redemption (`notAfter`); a request
/// it takes later is refused with `stale`, so a request left over while the pane host was held is
/// never carried out after the drone stopped waiting for it.
pub const REDEEM_START_WINDOW: Duration = Duration::from_secs(10);
/// Deadline of redeeming a code: the start window, then the pane host gives the enroller 30 s.
pub const REDEEM_DEADLINE: Duration = Duration::from_secs(45);
/// Largest answer of a listing (and of everything but a capture).
pub const MAX_ANSWER: usize = 64 * 1024;
/// Most records in a listing.
pub const MAX_RECORDS: usize = 64;
/// Largest capture before cleaning.
pub const MAX_CAPTURE: usize = 512 * 1024;
/// Calls at the same time.
pub const MAX_CALLS: usize = 4;
/// Pause after the host failed.
pub const COOL_DOWN: Duration = Duration::from_secs(15);

/// Why a call did not succeed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostError {
    /// The request did not reach the host whole: it is not reachable, did not take the request,
    /// or the client cools down. The host did not act on it.
    Down(String),
    /// The request was sent whole, but no readable answer came within the deadline (the host was
    /// too slow, closed the connection, or answered nonsense). The host may have acted on it.
    NoAnswer(String),
    /// The host refused: its status, its `error` and a cleaned description.
    Refused {
        status: u16,
        error: String,
        description: String,
    },
}

impl HostError {
    pub fn is(&self, error: &str) -> bool {
        matches!(self, HostError::Refused { error: e, .. } if e == error)
    }
}

impl std::fmt::Display for HostError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HostError::Down(m) => write!(f, "pane host down: {m}"),
            HostError::NoAnswer(m) => write!(f, "pane host gave no answer: {m}"),
            HostError::Refused {
                status,
                error,
                description,
            } => write!(f, "pane host {status} {error}: {description}"),
        }
    }
}

/// One record of `GET /v1/sessions`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub agent: String,
    pub slot: Option<i64>,
    pub pane_ref: String,
    pub state: String,
    pub dead: bool,
}

/// What a start gave: the pane, and whether the agent registered it with the kernel (else why
/// not: `no_account`, `no_token`, `unreachable`, `refused`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Started {
    pub pane_ref: String,
    pub registered: bool,
    pub reason: String,
}

/// What redeeming a code gave: the enroller's exit code, and whether the agent joined its team
/// (only when the enroller said so).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Redeemed {
    pub exit: i64,
    pub joined: Option<bool>,
}

/// One capture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Capture {
    pub content: String,
    pub pane_ref: String,
    pub state: String,
}

pub struct PaneHost {
    socket: PathBuf,
    calls: Mutex<usize>,
    free: Condvar,
    cool_until: Mutex<Option<Instant>>,
}

/// Keeps printable characters of a text from the host, at most 200.
pub fn tidy(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(200).collect()
}

const HOST_STATES: &[&str] = &[
    "stopped",
    "running",
    "trust_prompt",
    "auth_prompt",
    "exited",
    "leftover",
    "unknown",
];

fn word(v: &Value, k: &str) -> Option<String> {
    v.get(k)
        .and_then(Value::as_str)
        .filter(|s| s.len() <= 64 && s.bytes().all(|c| c.is_ascii_graphic()))
        .map(String::from)
}

fn record(v: &Value) -> Option<Record> {
    let agent = word(v, "agent").filter(|a| rules::name_ok(a))?;
    let slot = match v.get("slot") {
        Some(Value::Null) | None => None,
        Some(s) => Some(
            s.as_i64()
                .filter(|n| (0..rules::MAX_AGENTS_LIMIT).contains(n))?,
        ),
    };
    let pane_ref = match v.get("paneRef") {
        Some(Value::Null) | None => String::new(),
        Some(_) => word(v, "paneRef").filter(|r| rules::pane_ref_ok(r))?,
    };
    let state = word(v, "state").filter(|s| HOST_STATES.contains(&s.as_str()))?;
    let dead = v.get("dead").and_then(Value::as_bool).unwrap_or(false);
    Some(Record {
        agent,
        slot,
        pane_ref,
        state,
        dead,
    })
}

/// Reads an HTTP/1.0 answer: status and JSON body.
fn parse_answer(raw: &[u8]) -> Result<(u16, Value), HostError> {
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| HostError::NoAnswer("answer without header end".into()))?;
    let head = std::str::from_utf8(&raw[..split])
        .map_err(|_| HostError::NoAnswer("header not UTF-8".into()))?;
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| HostError::NoAnswer("no status".into()))?;
    let body = &raw[split + 4..];
    let v = if body.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(body).map_err(|_| HostError::NoAnswer("body is no JSON".into()))?
    };
    Ok((status, v))
}

/// Reads the answer of a redemption: an exit code from 0 to 255, `joined` only as a boolean. An
/// answer without an exit code says nothing about the redemption: [`HostError::NoAnswer`].
fn redeemed(v: &Value) -> Result<Redeemed, HostError> {
    let exit = v
        .get("exit")
        .and_then(Value::as_i64)
        .filter(|e| (0..=255).contains(e))
        .ok_or_else(|| HostError::NoAnswer("redeem: no exit code".into()))?;
    Ok(Redeemed {
        exit,
        joined: v.get("joined").and_then(Value::as_bool),
    })
}

fn quote(s: &str) -> String {
    s.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-_.".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

impl PaneHost {
    pub fn new(socket: impl Into<PathBuf>) -> PaneHost {
        PaneHost {
            socket: socket.into(),
            calls: Mutex::new(0),
            free: Condvar::new(),
            cool_until: Mutex::new(None),
        }
    }

    /// Whether the client waits after a failure of the host (a call now fails at once).
    pub fn cooling(&self) -> bool {
        let c = self.cool_until.lock().unwrap_or_else(|p| p.into_inner());
        c.is_some_and(|t| Instant::now() < t)
    }

    fn cool(&self) {
        *self.cool_until.lock().unwrap_or_else(|p| p.into_inner()) =
            Some(Instant::now() + COOL_DOWN);
    }

    fn exchange(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        limit: usize,
        deadline: Duration,
    ) -> Result<(u16, Value), HostError> {
        let mut s = UnixStream::connect(&self.socket)
            .map_err(|e| HostError::Down(format!("connect: {}", e.kind())))?;
        let _ = s.set_read_timeout(Some(deadline));
        let _ = s.set_write_timeout(Some(deadline));
        // a body may hold a code: both buffers are wiped when dropped
        let payload = Zeroizing::new(body.map(|b| b.to_string()).unwrap_or_default());
        // room for the whole request at once, so no copy of the body is left behind by growing
        let mut req = Zeroizing::new(String::with_capacity(
            method.len() + path.len() + 128 + payload.len(),
        ));
        req.push_str(&format!("{method} {path} HTTP/1.0\r\nHost: panehost\r\n"));
        if body.is_some() {
            req.push_str(&format!(
                "Content-Type: application/json\r\nContent-Length: {}\r\n",
                payload.len()
            ));
        }
        req.push_str("\r\n");
        req.push_str(&payload);
        s.write_all(req.as_bytes())
            .map_err(|e| HostError::Down(format!("write: {}", e.kind())))?;
        // From here on the host may have taken the request: every failure is `NoAnswer`.
        let started = Instant::now();
        let mut raw = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            if started.elapsed() > deadline {
                return Err(HostError::NoAnswer("deadline".into()));
            }
            match s.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    raw.extend_from_slice(&buf[..n]);
                    if raw.len() > limit + 4096 {
                        return Err(HostError::NoAnswer("answer too large".into()));
                    }
                }
                Err(e) => return Err(HostError::NoAnswer(format!("read: {}", e.kind()))),
            }
        }
        parse_answer(&raw)
    }

    /// One call, within the limits; refusals of the host come back as [`HostError::Refused`].
    pub fn call(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        limit: usize,
    ) -> Result<Value, HostError> {
        self.call_within(method, path, body, limit, DEADLINE)
    }

    /// As [`PaneHost::call`], with a deadline of its own.
    pub fn call_within(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        limit: usize,
        deadline: Duration,
    ) -> Result<Value, HostError> {
        if self.cooling() {
            return Err(HostError::Down("cooling down after a failure".into()));
        }
        {
            let mut n = self.calls.lock().unwrap_or_else(|p| p.into_inner());
            while *n >= MAX_CALLS {
                n = self.free.wait(n).unwrap_or_else(|p| p.into_inner());
            }
            *n += 1;
        }
        let r = self.exchange(method, path, body, limit, deadline);
        {
            let mut n = self.calls.lock().unwrap_or_else(|p| p.into_inner());
            *n -= 1;
            self.free.notify_one();
        }
        match r {
            Err(e) => {
                self.cool();
                Err(e)
            }
            Ok((status, v)) if (200..300).contains(&status) => Ok(v),
            Ok((status, v)) => {
                let error = word(&v, "error").unwrap_or_else(|| "unknown".into());
                let description = v
                    .get("description")
                    .and_then(Value::as_str)
                    .map(tidy)
                    .unwrap_or_default();
                if status >= 500 {
                    self.cool();
                }
                Err(HostError::Refused {
                    status,
                    error,
                    description,
                })
            }
        }
    }

    pub fn profiles(&self) -> Result<Vec<String>, HostError> {
        let v = self.call("GET", "/v1/profiles", None, MAX_ANSWER)?;
        let m = v
            .as_object()
            .ok_or_else(|| HostError::Down("profiles: object expected".into()))?;
        let mut names: Vec<String> = m.keys().filter(|k| rules::name_ok(k)).cloned().collect();
        names.truncate(rules::MAX_PROFILES);
        Ok(names)
    }

    pub fn sessions(&self) -> Result<Vec<Record>, HostError> {
        let v = self.call("GET", "/v1/sessions", None, MAX_ANSWER)?;
        let list = v
            .as_array()
            .ok_or_else(|| HostError::Down("sessions: list expected".into()))?;
        if list.len() > MAX_RECORDS {
            return Err(HostError::Down("sessions: too many records".into()));
        }
        Ok(list.iter().filter_map(record).collect())
    }

    /// Starts the agent's session. `session` and `account` are the kernel's ids of the session
    /// and of the agent's account (no secrets): the pane host lets the agent register its pane
    /// with them before the program starts. Empty ids are left out.
    pub fn create(
        &self,
        agent: &str,
        slot: i64,
        profile: &str,
        session: &str,
        account: &str,
    ) -> Result<Started, HostError> {
        let mut body = json!({ "agent": agent, "slot": slot, "profile": profile });
        if !session.is_empty() && !account.is_empty() {
            body["session"] = json!(session);
            body["account"] = json!(account);
        }
        let v = self.call_within(
            "POST",
            "/v1/sessions",
            Some(&body),
            MAX_ANSWER,
            START_DEADLINE,
        )?;
        let pane_ref = word(&v, "paneRef")
            .filter(|r| rules::pane_ref_ok(r))
            .ok_or_else(|| HostError::Down("create: no paneRef".into()))?;
        let registered = v
            .get("registered")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let reason = word(&v, "reason")
            .filter(|r| r.bytes().all(|c| c.is_ascii_lowercase() || c == b'_'))
            .unwrap_or_default();
        Ok(Started {
            pane_ref,
            registered,
            reason,
        })
    }

    /// Lets the pane host redeem the agent's code (home and slot as for a start, then the
    /// enroller). The code goes only into the request body; it is wiped afterwards and never
    /// logged. [`HostError::NoAnswer`] means the code may have been redeemed: the outcome is
    /// open. The call blocks for up to [`REDEEM_DEADLINE`]. The request names the time it was
    /// made (`issuedAt`, milliseconds since the epoch, `now_ms`) and the end of its start window
    /// (`notAfter`); the pane host shares the clock and refuses it later (`stale`), or when the
    /// agent was removed after it was made (`removed`).
    pub fn redeem(
        &self,
        agent: &str,
        slot: i64,
        account: &str,
        code: &str,
        via: &str,
        now_ms: i64,
    ) -> Result<Redeemed, HostError> {
        let not_after = now_ms + REDEEM_START_WINDOW.as_millis() as i64;
        let mut body = json!({
            "slot": slot, "account": account, "code": code, "via": via,
            "issuedAt": now_ms, "notAfter": not_after,
        });
        let r = self.call_within(
            "PUT",
            &format!("/v1/agents/{}/redeem-code", quote(agent)),
            Some(&body),
            MAX_ANSWER,
            REDEEM_DEADLINE,
        );
        if let Some(Value::String(c)) = body.get_mut("code") {
            c.zeroize();
        }
        redeemed(&r?)
    }

    pub fn stop(&self, agent: &str) -> Result<(), HostError> {
        self.call(
            "DELETE",
            &format!("/v1/sessions/{}", quote(agent)),
            None,
            MAX_ANSWER,
        )
        .map(|_| ())
    }

    pub fn remove(&self, agent: &str) -> Result<(), HostError> {
        self.call(
            "DELETE",
            &format!("/v1/agents/{}", quote(agent)),
            None,
            MAX_ANSWER,
        )
        .map(|_| ())
    }

    pub fn capture(&self, agent: &str, pane_ref: &str) -> Result<Capture, HostError> {
        let pane = rules::pane_of(pane_ref).ok_or_else(|| HostError::Down("bad paneRef".into()))?;
        let path = format!(
            "/v1/panes/{}/capture?escapes=1&agent={}&ref={}",
            quote(pane),
            quote(agent),
            quote(pane_ref)
        );
        let v = self.call("GET", &path, None, MAX_CAPTURE)?;
        let content = v
            .get("content")
            .and_then(Value::as_str)
            .ok_or_else(|| HostError::Down("capture: no content".into()))?;
        Ok(Capture {
            content: flotte_logic::screen::clean(content),
            pane_ref: word(&v, "paneRef").unwrap_or_default(),
            state: word(&v, "state")
                .filter(|s| HOST_STATES.contains(&s.as_str()))
                .unwrap_or_else(|| "unknown".into()),
        })
    }

    pub fn text(&self, agent: &str, pane_ref: &str, text: &str) -> Result<(), HostError> {
        let pane = rules::pane_of(pane_ref).ok_or_else(|| HostError::Down("bad paneRef".into()))?;
        self.call(
            "POST",
            &format!("/v1/panes/{}/text", quote(pane)),
            Some(&json!({ "agent": agent, "text": text, "paneRef": pane_ref })),
            MAX_ANSWER,
        )
        .map(|_| ())
    }

    pub fn key(&self, agent: &str, pane_ref: &str, key: &str) -> Result<(), HostError> {
        let pane = rules::pane_of(pane_ref).ok_or_else(|| HostError::Down("bad paneRef".into()))?;
        self.call(
            "POST",
            &format!("/v1/panes/{}/key", quote(pane)),
            Some(&json!({ "agent": agent, "key": key, "paneRef": pane_ref })),
            MAX_ANSWER,
        )
        .map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_are_parsed_strictly() {
        let (s, v) =
            parse_answer(b"HTTP/1.0 200 OK\r\nContent-Type: application/json\r\n\r\n{\"ok\":true}")
                .unwrap();
        assert_eq!((s, v), (200, json!({ "ok": true })));
        assert!(parse_answer(b"HTTP/1.0 200 OK\r\n\r\nnot json").is_err());
        assert!(parse_answer(b"garbage").is_err());
    }

    #[test]
    fn records_are_checked() {
        let good = json!({ "agent": "alpha", "slot": 0, "paneRef": "123:$1:1700000000:%2", "state": "running", "dead": false });
        assert_eq!(record(&good).unwrap().pane_ref, "123:$1:1700000000:%2");
        let stopped = json!({ "agent": "alpha", "slot": 0, "paneRef": null, "state": "stopped", "dead": false });
        assert_eq!(record(&stopped).unwrap().pane_ref, "");
        for bad in [
            json!({ "agent": "Alpha", "slot": 0, "paneRef": null, "state": "stopped" }),
            json!({ "agent": "alpha", "slot": 99, "paneRef": null, "state": "stopped" }),
            json!({ "agent": "alpha", "slot": 0, "paneRef": "x;rm", "state": "running" }),
            json!({ "agent": "alpha", "slot": 0, "paneRef": null, "state": "hacked" }),
        ] {
            assert!(record(&bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn redemption_answers_are_checked() {
        assert_eq!(
            redeemed(&json!({ "exit": 0, "joined": true })).unwrap(),
            Redeemed {
                exit: 0,
                joined: Some(true)
            }
        );
        assert_eq!(redeemed(&json!({ "exit": 3 })).unwrap().joined, None);
        assert_eq!(
            redeemed(&json!({ "exit": 0, "joined": "yes" }))
                .unwrap()
                .joined,
            None
        );
        for bad in [
            json!({}),
            json!({ "exit": -1 }),
            json!({ "exit": 256 }),
            json!({ "exit": "0" }),
        ] {
            assert!(redeemed(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn host_texts_are_tidied() {
        assert_eq!(tidy("bad\u{1b}[31m thing\n"), "bad[31m thing");
        assert_eq!(tidy(&"x".repeat(500)).len(), 200);
        assert_eq!(quote("a b/%"), "a%20b%2F%25");
    }

    /// A pane host on a socket of its own that answers one connection with `answer` (after
    /// reading the request); `None` closes the connection without an answer, after `hold`.
    fn one_answer(answer: Option<&'static [u8]>, hold: Duration) -> PaneHost {
        use std::os::unix::net::UnixListener;
        use std::sync::atomic::{AtomicUsize, Ordering};
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "drone-panehost-test-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("ph.sock");
        let listener = UnixListener::bind(&path).unwrap();
        std::thread::spawn(move || {
            let (mut c, _) = listener.accept().unwrap();
            let mut got = Vec::new();
            let mut buf = [0u8; 1024];
            while !got.windows(4).any(|w| w == b"\r\n\r\n") {
                match c.read(&mut buf) {
                    Ok(0) | Err(_) => return,
                    Ok(n) => got.extend_from_slice(&buf[..n]),
                }
            }
            std::thread::sleep(hold);
            if let Some(a) = answer {
                let _ = c.write_all(a);
            }
            let _ = std::fs::remove_dir_all(dir);
        });
        PaneHost::new(path)
    }

    #[test]
    fn a_request_not_sent_is_down_one_sent_without_answer_is_open() {
        let none = std::env::temp_dir().join("drone-panehost-test-no-such-socket");
        let r = PaneHost::new(none).call("GET", "/v1/profiles", None, MAX_ANSWER);
        assert!(matches!(r, Err(HostError::Down(_))), "{r:?}");

        let quick = Duration::from_millis(300);
        let host = one_answer(None, Duration::from_secs(2));
        let r = host.call_within("GET", "/v1/profiles", None, MAX_ANSWER, quick);
        assert!(matches!(r, Err(HostError::NoAnswer(_))), "too slow: {r:?}");
        // after a failure of the host the client cools down without sending
        let r = host.call("GET", "/v1/profiles", None, MAX_ANSWER);
        assert!(matches!(r, Err(HostError::Down(_))), "cooling: {r:?}");

        let host = one_answer(None, Duration::ZERO);
        let r = host.call("GET", "/v1/profiles", None, MAX_ANSWER);
        assert!(matches!(r, Err(HostError::NoAnswer(_))), "closed: {r:?}");

        let host = one_answer(Some(b"HTTP/1.0 200 OK\r\n\r\nnot json"), Duration::ZERO);
        let r = host.call("GET", "/v1/profiles", None, MAX_ANSWER);
        assert!(matches!(r, Err(HostError::NoAnswer(_))), "nonsense: {r:?}");

        let host = one_answer(
            Some(b"HTTP/1.0 503 Busy\r\n\r\n{\"error\":\"busy\"}"),
            Duration::ZERO,
        );
        let r = host.call("GET", "/v1/profiles", None, MAX_ANSWER);
        assert!(
            matches!(&r, Err(HostError::Refused { status: 503, error, .. }) if error == "busy"),
            "{r:?}"
        );

        // a redemption answered without an exit code leaves its outcome open
        let host = one_answer(Some(b"HTTP/1.0 200 OK\r\n\r\n{}"), Duration::ZERO);
        let r = host.redeem("alpha", 0, "x", "c0de", "kernel", 1_700_000_000_000);
        assert!(matches!(r, Err(HostError::NoAnswer(_))), "{r:?}");
    }
}
