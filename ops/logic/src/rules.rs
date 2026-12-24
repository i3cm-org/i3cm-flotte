// SPDX-License-Identifier: Apache-2.0
//! The rules of the module without the kernel: names, input text, the life of a job, and the
//! limits on how often the drone may write. Every function here is pure: times come in as
//! milliseconds since 1970 (the kernel's clock).

use crate::time;

/// Names of fleets and agents: `[a-z0-9][a-z0-9-]{0,39}`.
pub fn name_ok(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && b.len() <= 40
        && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit())
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
}

/// Characters one input may have at most (the kernel's pane route has the same limit).
pub const MAX_KEYS: usize = 1024;
/// Slots of a fleet: default and upper limit. A person sponsors at most 20 agent accounts of one
/// module, so a fleet has at most 20 slots.
pub const DEFAULT_MAX_AGENTS: i64 = 10;
pub const MAX_AGENTS_LIMIT: i64 = 20;
/// Start profiles a drone may report at most.
pub const MAX_PROFILES: usize = 32;

/// Why an input is refused.
#[derive(Debug, PartialEq, Eq)]
pub enum BadText {
    TooLong(usize),
    Control { at: usize, code: u32 },
}

/// An input for a pane: at most [`MAX_KEYS`] characters, no control characters
/// (U+0000 to U+001F, U+007F to U+009F). Enter is a separate flag, never part of the text.
pub fn check_keys(s: &str) -> Result<(), BadText> {
    let n = s.chars().count();
    if n > MAX_KEYS {
        return Err(BadText::TooLong(n));
    }
    for (i, c) in s.chars().enumerate() {
        let u = c as u32;
        if u < 0x20 || (0x7f..=0x9f).contains(&u) {
            return Err(BadText::Control { at: i, code: u });
        }
    }
    Ok(())
}

/// `paneRef`: `<server-pid>:<session-id>:<created>:<pane-id>`, e.g. `4711:$0:1767268800:%0`.
pub fn pane_ref_ok(s: &str) -> bool {
    let parts: Vec<&str> = s.split(':').collect();
    let digits = |x: &str, max: usize| {
        !x.is_empty() && x.len() <= max && x.bytes().all(|c| c.is_ascii_digit())
    };
    parts.len() == 4
        && digits(parts[0], 10)
        && parts[1].strip_prefix('$').is_some_and(|x| digits(x, 9))
        && digits(parts[2], 12)
        && parts[3].strip_prefix('%').is_some_and(|x| digits(x, 9))
}

/// The tmux pane id (`%3`) inside a `paneRef`.
pub fn pane_of(pane_ref: &str) -> Option<&str> {
    pane_ref.rsplit(':').next().filter(|p| p.starts_with('%'))
}

// ---------------------------------------------------------------------------------------------
// Sessions

pub const SESSION_STATES: &[&str] = &[
    "stopped",
    "starting",
    "running",
    "trust_prompt",
    "auth_prompt",
    "exited",
];
/// States a drone reports (from the pane host's listing); `starting` is set by `startSession`.
pub const REPORTED_STATES: &[&str] = &[
    "stopped",
    "running",
    "trust_prompt",
    "auth_prompt",
    "exited",
];
/// States in which the program runs and may be typed into.
pub const TYPABLE: &[&str] = &["running", "trust_prompt", "auth_prompt"];
/// States whose change is reported at once, with a snapshot, and outside the day's budget.
pub const NOTABLE: &[&str] = &["trust_prompt", "auth_prompt", "exited"];

pub fn notable(state: &str) -> bool {
    NOTABLE.contains(&state)
}

// ---------------------------------------------------------------------------------------------
// Jobs

pub const JOB_KINDS: &[&str] = &["screen", "start", "stop", "keys", "enroll", "wipe"];
pub const JOB_ERRORS: &[&str] = &[
    "pane_changed",
    "host_down",
    "rejected",
    "not_running",
    "drone_timeout",
    "stale_key",
    "code_expired",
    "wrong_account",
    "not_writable",
    "token_lost",
    "rate_limited",
    "redeem_timeout",
    "not_delivered",
];

// ---------------------------------------------------------------------------------------------
// Enrolment by a sealed code

/// States of `Agent.enroll`.
pub const ENROLL_STATES: &[&str] = &["none", "delivered", "enrolled", "failed"];
/// Errors a job `enroll` fails with; the others of [`JOB_ERRORS`] are refused for it.
pub const ENROLL_ERRORS: &[&str] = &[
    "stale_key",
    "code_expired",
    "host_down",
    "wrong_account",
    "not_writable",
    "token_lost",
    "rate_limited",
    "rejected",
    "drone_timeout",
    "redeem_timeout",
    "not_delivered",
];
/// The longest sealed code (Base64 characters).
pub const MAX_SEALED: usize = 512;
/// A sealed code is useless this long after it was delivered: the code inside lives 60 minutes.
pub const SEALED_TTL_MS: i64 = 60 * 60_000;
/// The drone takes at most one job `enroll` per fleet in this time.
pub const ENROLL_GAP_MS: i64 = 15_000;
/// An open job `enroll` waits its turn behind at most every other agent of the fleet before
/// [`OPEN_TIMEOUT_MS`] starts to count.
pub const ENROLL_OPEN_TIMEOUT_MS: i64 = OPEN_TIMEOUT_MS + MAX_AGENTS_LIMIT * ENROLL_GAP_MS;

/// Whether a failed enrolment leaves the sealed code in place, to be delivered again
/// (`deliverCode` without `sealed`): the code was not used. After a timeout of the drone nobody
/// knows, and the code goes. With `not_delivered` the drone that reports never saw the code; only a
/// second process of the same drone can have used it, and then the next delivery is refused.
pub fn code_stays(error: &str) -> bool {
    matches!(
        error,
        "host_down" | "not_writable" | "rate_limited" | "rejected" | "not_delivered"
    )
}

/// Whether `s` is a sealed code by its form: Base64 (standard alphabet, padded), at most
/// [`MAX_SEALED`] characters. Whether it opens only the drone can tell.
pub fn sealed_ok(s: &str) -> bool {
    let b = s.as_bytes();
    if b.is_empty() || b.len() > MAX_SEALED || !b.len().is_multiple_of(4) {
        return false;
    }
    let pad = b.iter().rev().take_while(|&&c| c == b'=').count();
    pad <= 2
        && b[..b.len() - pad]
            .iter()
            .all(|c| c.is_ascii_alphanumeric() || *c == b'+' || *c == b'/')
}

/// Whether `s` has the form of a UUID (8-4-4-4-12 hex digits).
pub fn uuid_ok(s: &str) -> bool {
    let parts: Vec<&str> = s.split('-').collect();
    parts.len() == 5
        && parts
            .iter()
            .zip([8, 4, 4, 4, 12])
            .all(|(p, n)| p.len() == n && p.bytes().all(|c| c.is_ascii_hexdigit()))
}

/// A job `keys` is claimed within this time after it was created, or never.
pub const KEYS_TTL_MS: i64 = 30_000;
/// A job of another kind still open after this time fails with `drone_timeout`.
pub const OPEN_TIMEOUT_MS: i64 = 5 * 60_000;
/// A job claimed longer than this becomes `unknown`.
pub const CLAIM_TIMEOUT_MS: i64 = 2 * 60_000;
/// A report on an `unknown` job is taken up to this time after the claim.
pub const LATE_REPORT_MS: i64 = 10 * 60_000;
/// A job that ended stays on its session this long, then the schedule detaches it.
pub const KEEP_MS: i64 = time::DAY_MS;
/// A removal open this long without a failure does not get on: a working drone uses up all its
/// attempts in about 15 minutes, and the kernel then says so itself.
pub const WIPE_WAITS_MS: i64 = 30 * 60_000;
/// A job that should have ended this long ago shows that the schedule is behind.
pub const SCHEDULE_BEHIND_MS: i64 = 5 * 60_000;
/// A session `starting` this long without a start under way is set `stopped`.
pub const STARTING_ORPHAN_MS: i64 = OPEN_TIMEOUT_MS + CLAIM_TIMEOUT_MS;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobState {
    Open,
    Claimed,
    Done,
    Failed,
    Expired,
    Unknown,
}

impl JobState {
    pub fn parse(s: &str) -> Option<JobState> {
        Some(match s {
            "open" => JobState::Open,
            "claimed" => JobState::Claimed,
            "done" => JobState::Done,
            "failed" => JobState::Failed,
            "expired" => JobState::Expired,
            "unknown" => JobState::Unknown,
            _ => return None,
        })
    }
    pub fn as_str(self) -> &'static str {
        match self {
            JobState::Open => "open",
            JobState::Claimed => "claimed",
            JobState::Done => "done",
            JobState::Failed => "failed",
            JobState::Expired => "expired",
            JobState::Unknown => "unknown",
        }
    }
}

/// What a job's times are, as far as the rules need them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct JobTimes {
    pub requested: i64,
    pub claimed: Option<i64>,
    pub closed: Option<i64>,
}

/// Refusals of the job rules; each maps to an error of the operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobRefusal {
    /// someone claimed it first, or it is no longer open
    Taken,
    /// a `keys` job older than [`KEYS_TTL_MS`]
    Expired,
    /// a report on an open job of a kind that must be claimed first
    NotClaimed,
    /// the job is in an end state
    Closed,
}

impl JobRefusal {
    pub fn error_id(self) -> &'static str {
        match self {
            JobRefusal::Taken => "flotte.job_taken",
            JobRefusal::Expired => "flotte.job_expired",
            JobRefusal::NotClaimed => "flotte.job_not_claimed",
            JobRefusal::Closed => "flotte.job_closed",
        }
    }
}

/// Whether a job is in an end state at `now`: done, failed, expired, or unknown for longer than
/// [`LATE_REPORT_MS`] after the claim.
pub fn closed(state: JobState, t: JobTimes, now: i64) -> bool {
    match state {
        JobState::Done | JobState::Failed | JobState::Expired => true,
        JobState::Unknown => now - t.claimed.unwrap_or(t.requested) > LATE_REPORT_MS,
        _ => false,
    }
}

/// How long an open job of `kind` waits for the drone before it is closed.
pub fn open_timeout(kind: &str) -> i64 {
    match kind {
        "keys" => KEYS_TTL_MS,
        "enroll" => ENROLL_OPEN_TIMEOUT_MS,
        _ => OPEN_TIMEOUT_MS,
    }
}

/// Where a job stands for a new job at the same part.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    /// claimed, or open within its time; runs until the given time
    Running(i64),
    /// an enrolment `unknown` within the time for a late report (until the given time): its
    /// redemption may still work in the agent's home
    Hovering(i64),
    /// done, failed, expired, unknown, or open beyond its time (also before the schedule set it)
    Ended,
}

pub fn standing(kind: &str, state: JobState, t: JobTimes, now: i64) -> Standing {
    match state {
        JobState::Open => {
            let until = t.requested + open_timeout(kind);
            if now <= until {
                Standing::Running(until)
            } else {
                Standing::Ended
            }
        }
        JobState::Claimed => {
            Standing::Running((t.claimed.unwrap_or(t.requested) + CLAIM_TIMEOUT_MS).max(now))
        }
        JobState::Unknown if kind == "enroll" => {
            let until = t.claimed.unwrap_or(t.requested) + LATE_REPORT_MS;
            if now <= until {
                Standing::Hovering(until)
            } else {
                Standing::Ended
            }
        }
        _ => Standing::Ended,
    }
}

/// Whole seconds until `until`, at least 1.
pub fn retry_after(until: i64, now: i64) -> i64 {
    ((until - now + 999) / 1000).max(1)
}

/// `claimJob`: open → claimed; a `keys` job only while it is at most [`KEYS_TTL_MS`] old by the
/// kernel's clock. An expired `keys` job is refused here and set `expired` by the schedule (a
/// refused order writes nothing).
pub fn claim(kind: &str, state: JobState, t: JobTimes, now: i64) -> Result<JobState, JobRefusal> {
    match state {
        JobState::Open if kind == "keys" && now - t.requested > KEYS_TTL_MS => {
            Err(JobRefusal::Expired)
        }
        JobState::Open => Ok(JobState::Claimed),
        JobState::Expired => Err(JobRefusal::Expired),
        _ => Err(JobRefusal::Taken),
    }
}

/// `reportJob`: the end state for `done` (true) or `failed` (false). `screen`: a snapshot job,
/// reported without a claim.
pub fn report(
    kind: &str,
    state: JobState,
    t: JobTimes,
    now: i64,
    done: bool,
) -> Result<JobState, JobRefusal> {
    let to = if done {
        JobState::Done
    } else {
        JobState::Failed
    };
    match state {
        JobState::Open if kind == "screen" => Ok(to),
        JobState::Open => Err(JobRefusal::NotClaimed),
        JobState::Claimed if kind != "screen" => Ok(to),
        JobState::Unknown if kind != "screen" && !closed(state, t, now) => Ok(to),
        _ => Err(JobRefusal::Closed),
    }
}

/// What the schedule does with a job at `now`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Tick {
    Keep,
    /// set the state, with an error for `failed`
    Set(JobState, Option<&'static str>),
    /// ended long enough ago: detach the part
    Detach,
}

pub fn tick(kind: &str, state: JobState, t: JobTimes, now: i64) -> Tick {
    match state {
        JobState::Open if kind == "keys" && now - t.requested > KEYS_TTL_MS => {
            Tick::Set(JobState::Expired, None)
        }
        JobState::Open if now - t.requested > open_timeout(kind) => {
            Tick::Set(JobState::Failed, Some("drone_timeout"))
        }
        JobState::Claimed if now - t.claimed.unwrap_or(t.requested) > CLAIM_TIMEOUT_MS => {
            Tick::Set(JobState::Unknown, None)
        }
        _ if closed(state, t, now) => {
            let since = match state {
                JobState::Unknown => t.claimed.unwrap_or(t.requested) + LATE_REPORT_MS,
                _ => t.closed.or(t.claimed).unwrap_or(t.requested),
            };
            if now - since > KEEP_MS {
                Tick::Detach
            } else {
                Tick::Keep
            }
        }
        _ => Tick::Keep,
    }
}

/// The oldest drone that speaks the protocol of this module version. Raise it only when the
/// protocol between module and drone changes, never for a new version alone: raising it stops
/// every running fleet at the upgrade until its new drone registers.
pub const OLDEST_DRONE: &str = "0.7.0";

/// Whether a drone of `version` speaks the jobs of this module version ([`OLDEST_DRONE`]).
pub fn drone_current(version: &str) -> bool {
    at_least(version, OLDEST_DRONE)
}

/// Whether the MAJOR.MINOR.PATCH of `version` (anything after it ignored) is at least `least`. A
/// missing or unreadable version is older.
pub fn at_least(version: &str, least: &str) -> bool {
    fn parse(v: &str) -> Option<(u64, u64, u64)> {
        let core = v.split(['-', '+']).next()?;
        let mut it = core.split('.').map(|x| x.parse::<u64>().ok());
        Some((it.next()??, it.next()??, it.next()??))
    }
    match (parse(version), parse(least)) {
        (Some(d), Some(m)) => d >= m,
        _ => false,
    }
}

// ---------------------------------------------------------------------------------------------
// Write budget of reportState (enforced by the operation)

/// An ordinary change is taken at the earliest this long after the last accepted report; a
/// change into or out of a notable state at once.
pub const REPORT_GAP_MS: i64 = 30_000;
/// Reports per session and UTC day before only notable changes count.
pub const REPORTS_PER_DAY: i64 = 200;
/// After the day's budget, at most one notable change per this time.
pub const OVER_BUDGET_GAP_MS: i64 = 10 * 60_000;

/// The counters of a session as stored on it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Counters {
    pub day: String,
    pub count: i64,
    pub last: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Report {
    /// nothing changed: nothing is written
    Unchanged,
    /// write the change with these counters
    Accept(Counters),
    /// refused; try again after so many seconds
    Budget { retry_after: i64 },
}

/// Decides a `reportState` from the stored state and counters. `other_change` says whether
/// something besides the state changed (`mailSince`, `paneRef`).
pub fn report_state(
    old_state: &str,
    new_state: &str,
    other_change: bool,
    c: &Counters,
    now: i64,
) -> Report {
    if old_state == new_state && !other_change {
        return Report::Unchanged;
    }
    let notable_change = old_state != new_state && (notable(old_state) || notable(new_state));
    let today = time::day(now);
    let count = if c.day == today { c.count } else { 0 };
    let since = c.last.map(|l| now - l);
    let secs = |ms: i64| (ms + 999) / 1000;
    if count >= REPORTS_PER_DAY {
        if !notable_change {
            return Report::Budget {
                retry_after: secs(time::until_midnight(now)),
            };
        }
        if let Some(s) = since.filter(|s| *s < OVER_BUDGET_GAP_MS) {
            return Report::Budget {
                retry_after: secs(OVER_BUDGET_GAP_MS - s),
            };
        }
    } else if !notable_change && let Some(s) = since.filter(|s| *s < REPORT_GAP_MS) {
        return Report::Budget {
            retry_after: secs(REPORT_GAP_MS - s),
        };
    }
    Report::Accept(Counters {
        day: today,
        count: count + 1,
        last: Some(now),
    })
}

// ---------------------------------------------------------------------------------------------
// Snapshots on request (showPane)

/// A stored snapshot younger than this is answered without a new job.
pub const FRESH_MS: i64 = 10_000;
pub const SCREEN_JOBS_PER_SESSION: usize = 200;
pub const SCREEN_JOBS_PER_FLEET: usize = 500;

/// Whether `showPane` asks the drone for a new snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fetch {
    /// the stored snapshot is fresh, a job is open already, or the session has no pane
    No,
    Yes,
    /// the day's budget is used up: the stored snapshot comes with `budget: true`
    Budget,
}

pub fn fetch(
    session_state: &str,
    shot_at: Option<i64>,
    open_screen_job: bool,
    today_session: usize,
    today_fleet: usize,
    now: i64,
) -> Fetch {
    let has_pane = TYPABLE.contains(&session_state) || session_state == "exited";
    if !has_pane || open_screen_job || shot_at.is_some_and(|a| now - a <= FRESH_MS) {
        return Fetch::No;
    }
    if today_session >= SCREEN_JOBS_PER_SESSION || today_fleet >= SCREEN_JOBS_PER_FLEET {
        return Fetch::Budget;
    }
    Fetch::Yes
}

// ---------------------------------------------------------------------------------------------
// Debouncing in the drone

/// A change is reported only once the new state has held this long.
pub const SETTLE_MS: i64 = 3_000;

/// The drone's view of one session's state between what it saw and what it reported. Fed with
/// every listing of the pane host; says when to report.
#[derive(Debug, Clone, Default)]
pub struct Debounce {
    /// the state last accepted by the kernel (or read from it at start)
    pub reported: Option<(String, String)>,
    /// the state seen, and since when
    seen: Option<(String, String, i64)>,
    /// no report before this time (after `flotte.report_budget`)
    hold_until: i64,
}

impl Debounce {
    pub fn new(reported_state: &str, reported_ref: &str) -> Debounce {
        Debounce {
            reported: Some((reported_state.into(), reported_ref.into())),
            ..Debounce::default()
        }
    }

    /// Records a listing; answers the state to report now, if any.
    pub fn observe(&mut self, state: &str, pane_ref: &str, now: i64) -> Option<(String, String)> {
        let same_as_seen = self
            .seen
            .as_ref()
            .is_some_and(|(s, r, _)| s == state && r == pane_ref);
        if !same_as_seen {
            self.seen = Some((state.into(), pane_ref.into(), now));
        }
        let (s, r, since) = self.seen.clone()?;
        if self
            .reported
            .as_ref()
            .is_some_and(|(rs, rr)| *rs == s && *rr == r)
        {
            return None;
        }
        let old = self
            .reported
            .as_ref()
            .map(|(s, _)| s.as_str())
            .unwrap_or("");
        let notable_change = notable(old) || notable(&s);
        if now - since < SETTLE_MS {
            return None;
        }
        if now < self.hold_until && !notable_change {
            return None;
        }
        Some((s, r))
    }

    /// The kernel took the report.
    pub fn accepted(&mut self, state: &str, pane_ref: &str) {
        self.reported = Some((state.into(), pane_ref.into()));
    }

    /// The kernel refused with `flotte.report_budget`: only the newest state is kept, and it is
    /// reported at the earliest after `retry_after` seconds (notable changes at once).
    pub fn refused(&mut self, retry_after_s: i64, now: i64) {
        self.hold_until = now + retry_after_s.max(1) * 1000;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        for ok in ["a", "0", "alpha-1", &"a".repeat(40)] {
            assert!(name_ok(ok), "{ok}");
        }
        for bad in ["", "-a", "A", "a_b", "a b", &"a".repeat(41), "ä"] {
            assert!(!name_ok(bad), "{bad}");
        }
    }

    #[test]
    fn keys() {
        assert_eq!(check_keys(&"x".repeat(1024)), Ok(()));
        assert_eq!(check_keys(&"x".repeat(1025)), Err(BadText::TooLong(1025)));
        assert_eq!(check_keys("$(rm -rf /) `x` \"q\" ;"), Ok(()));
        assert!(matches!(
            check_keys("a\nb"),
            Err(BadText::Control { at: 1, code: 10 })
        ));
        assert!(matches!(
            check_keys("a\u{9b}"),
            Err(BadText::Control { .. })
        ));
        assert!(matches!(
            check_keys("\u{1b}[A"),
            Err(BadText::Control { .. })
        ));
        assert_eq!(
            check_keys(&"é".repeat(1024)),
            Ok(()),
            "counted in characters"
        );
    }

    #[test]
    fn pane_refs() {
        assert!(pane_ref_ok("4711:$0:1767268800:%0"));
        assert_eq!(pane_of("4711:$0:1767268800:%12"), Some("%12"));
        for bad in [
            "",
            "4711:$0:1767268800",
            "x:$0:1:%0",
            "1:0:1:%0",
            "1:$0:1:0",
            "1:$0:1:%0:5",
        ] {
            assert!(!pane_ref_ok(bad), "{bad}");
        }
    }

    fn at(requested: i64) -> JobTimes {
        JobTimes {
            requested,
            ..JobTimes::default()
        }
    }

    #[test]
    fn claim_rules() {
        let t = at(0);
        assert_eq!(
            claim("keys", JobState::Open, t, 30_000),
            Ok(JobState::Claimed)
        );
        assert_eq!(
            claim("keys", JobState::Open, t, 30_001),
            Err(JobRefusal::Expired)
        );
        assert_eq!(
            claim("start", JobState::Open, t, 4 * 60_000),
            Ok(JobState::Claimed)
        );
        assert_eq!(
            claim("keys", JobState::Claimed, t, 1),
            Err(JobRefusal::Taken)
        );
        assert_eq!(claim("keys", JobState::Done, t, 1), Err(JobRefusal::Taken));
        assert_eq!(
            claim("keys", JobState::Expired, t, 1),
            Err(JobRefusal::Expired)
        );
    }

    #[test]
    fn report_rules() {
        let claimed = JobTimes {
            requested: 0,
            claimed: Some(1_000),
            closed: None,
        };
        assert_eq!(
            report("screen", JobState::Open, at(0), 5, true),
            Ok(JobState::Done)
        );
        assert_eq!(
            report("screen", JobState::Done, at(0), 5, true),
            Err(JobRefusal::Closed)
        );
        assert_eq!(
            report("keys", JobState::Open, at(0), 5, true),
            Err(JobRefusal::NotClaimed)
        );
        assert_eq!(
            report("keys", JobState::Claimed, claimed, 5, false),
            Ok(JobState::Failed)
        );
        assert_eq!(
            report(
                "keys",
                JobState::Unknown,
                claimed,
                1_000 + LATE_REPORT_MS,
                true
            ),
            Ok(JobState::Done)
        );
        assert_eq!(
            report(
                "keys",
                JobState::Unknown,
                claimed,
                1_000 + 11 * 60_000,
                true
            ),
            Err(JobRefusal::Closed)
        );
        for s in [JobState::Done, JobState::Failed, JobState::Expired] {
            assert_eq!(
                report("keys", s, claimed, 2_000, true),
                Err(JobRefusal::Closed)
            );
        }
    }

    #[test]
    fn schedule_rules() {
        assert_eq!(
            tick("keys", JobState::Open, at(0), 30_001),
            Tick::Set(JobState::Expired, None)
        );
        assert_eq!(tick("keys", JobState::Open, at(0), 29_000), Tick::Keep);
        assert_eq!(
            tick("start", JobState::Open, at(0), OPEN_TIMEOUT_MS + 1),
            Tick::Set(JobState::Failed, Some("drone_timeout"))
        );
        assert_eq!(tick("screen", JobState::Open, at(0), 60_000), Tick::Keep);
        let claimed = JobTimes {
            requested: 0,
            claimed: Some(0),
            closed: None,
        };
        assert_eq!(
            tick("keys", JobState::Claimed, claimed, CLAIM_TIMEOUT_MS + 1),
            Tick::Set(JobState::Unknown, None)
        );
        let done = JobTimes {
            requested: 0,
            claimed: Some(0),
            closed: Some(10),
        };
        assert_eq!(tick("start", JobState::Done, done, KEEP_MS), Tick::Keep);
        assert_eq!(
            tick("start", JobState::Done, done, KEEP_MS + 11),
            Tick::Detach
        );
        // inputs are kept no longer than other jobs
        assert_eq!(
            tick("keys", JobState::Done, done, KEEP_MS + 11),
            Tick::Detach
        );
        assert_eq!(
            tick(
                "keys",
                JobState::Unknown,
                claimed,
                LATE_REPORT_MS + KEEP_MS + 1
            ),
            Tick::Detach
        );
        assert_eq!(
            tick("screen", JobState::Open, at(0), OPEN_TIMEOUT_MS + 1),
            Tick::Set(JobState::Failed, Some("drone_timeout"))
        );
    }

    #[test]
    fn standing_of_jobs() {
        let claimed = JobTimes {
            requested: 0,
            claimed: Some(60_000),
            closed: None,
        };
        assert_eq!(
            standing("keys", JobState::Open, at(0), 29_000),
            Standing::Running(KEYS_TTL_MS)
        );
        // an input older than its time no longer counts, before the schedule sets it
        assert_eq!(
            standing("keys", JobState::Open, at(0), 31_000),
            Standing::Ended
        );
        assert_eq!(
            standing("start", JobState::Open, at(0), OPEN_TIMEOUT_MS + 1),
            Standing::Ended
        );
        assert_eq!(
            standing("enroll", JobState::Open, at(0), OPEN_TIMEOUT_MS + 1),
            Standing::Running(ENROLL_OPEN_TIMEOUT_MS)
        );
        assert_eq!(
            standing("stop", JobState::Claimed, claimed, 70_000),
            Standing::Running(60_000 + CLAIM_TIMEOUT_MS)
        );
        // an enrolment unknown three minutes after its claim hovers seven more
        let s = standing("enroll", JobState::Unknown, claimed, 60_000 + 3 * 60_000);
        assert_eq!(s, Standing::Hovering(60_000 + LATE_REPORT_MS));
        if let Standing::Hovering(u) = s {
            assert_eq!(retry_after(u, 60_000 + 3 * 60_000), 420);
        }
        assert_eq!(
            standing(
                "enroll",
                JobState::Unknown,
                claimed,
                60_000 + LATE_REPORT_MS + 1
            ),
            Standing::Ended
        );
        assert_eq!(
            standing("keys", JobState::Unknown, claimed, 61_000),
            Standing::Ended
        );
        for s in [JobState::Done, JobState::Failed, JobState::Expired] {
            assert_eq!(standing("start", s, claimed, 61_000), Standing::Ended);
        }
        assert_eq!(retry_after(1_000, 1_000), 1);
        assert_eq!(retry_after(1_001, 0), 2);
    }

    #[test]
    fn drone_versions() {
        assert!(
            at_least(crate::VERSION, OLDEST_DRONE),
            "the module's own drone"
        );
        assert!(drone_current("0.7.0"));
        assert!(drone_current("0.7.1"));
        assert!(drone_current("1.0.0-rc.1"));
        assert!(!drone_current("0.6.0"));
        assert!(!drone_current("0.4.3"));
        assert!(!drone_current(""));
        assert!(!drone_current("dev"));
    }

    #[test]
    fn enroll_rules() {
        // an open enrolment waits its turn before it times out
        assert_eq!(
            tick("enroll", JobState::Open, at(0), OPEN_TIMEOUT_MS + 1),
            Tick::Keep
        );
        assert_eq!(
            tick("enroll", JobState::Open, at(0), ENROLL_OPEN_TIMEOUT_MS + 1),
            Tick::Set(JobState::Failed, Some("drone_timeout"))
        );
        assert!(sealed_ok("QUJDRA=="));
        assert!(sealed_ok(&"A".repeat(MAX_SEALED)));
        assert!(!sealed_ok(&"A".repeat(MAX_SEALED + 4)));
        assert!(!sealed_ok("QUJD RA="));
        assert!(!sealed_ok("QUJDRA"));
        assert!(!sealed_ok(""));
        assert!(!sealed_ok("QU=DRA=="));
        assert!(uuid_ok("0189f7a2-1c3d-7e4f-8a9b-0c1d2e3f4a5b"));
        assert!(!uuid_ok("0189f7a2-1c3d-7e4f-8a9b-0c1d2e3f4a5"));
        assert!(!uuid_ok("agent-1"));
        assert!(!uuid_ok("0189f7a2-1c3d-7e4f-8a9b-0c1d2e3f4a5g"));
        for e in ENROLL_ERRORS {
            assert!(JOB_ERRORS.contains(e), "{e}");
        }
        assert!(
            code_stays("host_down") && code_stays("rate_limited") && code_stays("not_writable")
        );
        assert!(
            !code_stays("stale_key") && !code_stays("wrong_account") && !code_stays("token_lost")
        );
        assert!(!code_stays("code_expired") && !code_stays("drone_timeout"));
    }

    const T0: i64 = 1_796_342_400_000; // 2026-12-04T00:00:00Z

    #[test]
    fn report_budget() {
        let c0 = Counters::default();
        assert_eq!(
            report_state("running", "running", false, &c0, T0),
            Report::Unchanged
        );
        let Report::Accept(c1) = report_state("stopped", "running", false, &c0, T0) else {
            panic!()
        };
        assert_eq!(c1.count, 1);
        // an ordinary change within 30 s waits
        assert_eq!(
            report_state("running", "stopped", false, &c1, T0 + 10_000),
            Report::Budget { retry_after: 20 }
        );
        // a notable one does not
        assert!(matches!(
            report_state("running", "trust_prompt", false, &c1, T0 + 1_000),
            Report::Accept(_)
        ));
        // the day's budget
        let full = Counters {
            day: time::day(T0),
            count: REPORTS_PER_DAY,
            last: Some(T0),
        };
        let r = report_state("running", "stopped", false, &full, T0 + 60_000);
        assert_eq!(
            r,
            Report::Budget {
                retry_after: (time::DAY_MS - 60_000) / 1000
            }
        );
        assert!(matches!(
            report_state("running", "trust_prompt", false, &full, T0 + 5 * 60_000),
            Report::Budget { retry_after: 300 }
        ));
        assert!(matches!(
            report_state("running", "trust_prompt", false, &full, T0 + 10 * 60_000),
            Report::Accept(_)
        ));
        // the next UTC day starts at 1
        let Report::Accept(n) = report_state("running", "stopped", false, &full, T0 + time::DAY_MS)
        else {
            panic!()
        };
        assert_eq!(n.count, 1);
        // a change of mailSince alone counts as a change
        assert!(matches!(
            report_state("running", "running", true, &c0, T0),
            Report::Accept(_)
        ));
    }

    /// A state flapping every second between running and trust_prompt for an hour: the operation
    /// accepts at most the notable changes once the budget is spent, and the drone's debounce
    /// reports nothing while no state holds 3 s.
    #[test]
    fn flapping_hour_stays_within_limits() {
        let mut d = Debounce::new("running", "1:$0:1:%0");
        let mut reports = 0;
        for s in 0..3600 {
            let state = if s % 2 == 0 {
                "running"
            } else {
                "trust_prompt"
            };
            if d.observe(state, "1:$0:1:%0", T0 + s * 1000).is_some() {
                reports += 1;
            }
        }
        assert_eq!(reports, 0, "debounce filters flapping");
        // without debounce, the operation alone: every other second a notable change
        let mut c = Counters::default();
        let mut accepted = 0;
        let mut cur = "running".to_string();
        for s in 0..3600 {
            let state = if s % 2 == 0 {
                "running"
            } else {
                "trust_prompt"
            };
            if let Report::Accept(n) = report_state(&cur, state, false, &c, T0 + s * 1000) {
                c = n;
                cur = state.into();
                accepted += 1;
            }
        }
        // 200 within budget, then at most one per 10 minutes
        assert!(accepted <= REPORTS_PER_DAY + 6 + 1, "{accepted}");
    }

    #[test]
    fn debounce_waits_three_seconds_and_holds_after_budget() {
        let mut d = Debounce::new("stopped", "");
        assert_eq!(d.observe("running", "1:$0:1:%0", T0), None);
        assert_eq!(d.observe("running", "1:$0:1:%0", T0 + 2_999), None);
        assert_eq!(
            d.observe("running", "1:$0:1:%0", T0 + 3_000),
            Some(("running".into(), "1:$0:1:%0".into()))
        );
        d.refused(20, T0 + 3_000);
        assert_eq!(d.observe("running", "1:$0:1:%0", T0 + 10_000), None, "held");
        assert!(
            d.observe("running", "1:$0:1:%0", T0 + 23_000).is_some(),
            "only the newest state, after retryAfter"
        );
        d.accepted("running", "1:$0:1:%0");
        assert_eq!(d.observe("running", "1:$0:1:%0", T0 + 24_000), None);
        d.refused(600, T0 + 24_000);
        // a notable change is reported once it held, despite the hold
        assert_eq!(d.observe("trust_prompt", "1:$0:1:%0", T0 + 25_000), None);
        assert!(
            d.observe("trust_prompt", "1:$0:1:%0", T0 + 28_000)
                .is_some()
        );
    }

    #[test]
    fn fetch_rules() {
        assert_eq!(fetch("stopped", None, false, 0, 0, T0), Fetch::No);
        assert_eq!(
            fetch("running", Some(T0 - 5_000), false, 0, 0, T0),
            Fetch::No
        );
        assert_eq!(
            fetch("running", Some(T0 - 11_000), false, 0, 0, T0),
            Fetch::Yes
        );
        assert_eq!(fetch("running", None, true, 0, 0, T0), Fetch::No);
        assert_eq!(fetch("exited", None, false, 0, 0, T0), Fetch::Yes);
        assert_eq!(fetch("running", None, false, 200, 0, T0), Fetch::Budget);
        assert_eq!(fetch("running", None, false, 0, 500, T0), Fetch::Budget);
    }
}
