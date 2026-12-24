// SPDX-License-Identifier: Apache-2.0
//! `i3cm-flotte-drone --server <URL> --token-file <file>`
//!
//! Further settings come from the environment (manual start):
//! - `I3CM_FLOTTE_SOCKET`: the pane host's socket (default `/run/i3cm-flotte/panehost.sock`)
//! - `I3CM_FLOTTE_FLEET`: the fleet's id (default: the one fleet the drone account is bound to)
//! - `I3CM_FLOTTE_RECONCILE_S`: seconds between two reconciles (default 60; for tests)
//!
//! Exit codes: 0 after SIGTERM or SIGINT, 2 usage, 3 no fleet (or not bound, or retired), 4 no
//! token accepted (also later, when the kernel keeps refusing it), 5 the module takes no drone of
//! this version any more. Infrastructure errors at start are tried again.

use std::path::PathBuf;
use std::sync::mpsc::channel;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use i3cm_flotte_drone::{
    Config, DEFERRED_EVERY, Drone, EXIT_USAGE, LIST_EVERY, Part, RECONCILE_EVERY, Stop, log,
};

fn usage() -> ! {
    eprintln!("usage: i3cm-flotte-drone --server URL --token-file FILE");
    std::process::exit(EXIT_USAGE)
}

/// The drone, once it is registered: whoever ends the process gives its locks free and makes its
/// remembered reports first.
static DRONE: OnceLock<Arc<Drone>> = OnceLock::new();
/// How long the end waits for that.
const LET_GO: Duration = Duration::from_secs(5);

fn end(stop: Stop) -> ! {
    log(&stop.to_string());
    exit(stop.code())
}

/// Gives the removals the drone left alone free and makes the remembered reports, for at most
/// [`LET_GO`], and ends the process.
fn exit(code: i32) -> ! {
    if let Some(drone) = DRONE.get() {
        let (done, wait) = channel();
        std::thread::spawn(move || {
            drone.let_go();
            let _ = done.send(());
        });
        let _ = wait.recv_timeout(LET_GO);
    }
    std::process::exit(code)
}

/// SIGTERM and SIGINT end the drone with exit code 0, at once but for locks it gives back
/// and reports it still remembers. As PID 1 of a container a process
/// gets no default action for these signals, so without this a stop would wait for SIGKILL. The
/// signals are blocked in every thread and taken by one thread with `sigwait`; the drone keeps
/// nothing else that needs saving (a job it claimed and did not report ages in the kernel; a code being
/// redeemed is abandoned, and the pane host's enroller runs to its end without the drone).
#[cfg(target_os = "linux")]
mod signals {
    /// `sigset_t` of the C library (1,024 bits on Linux, glibc and musl alike).
    #[repr(C)]
    struct SigSet([u64; 16]);

    unsafe extern "C" {
        fn sigemptyset(set: *mut SigSet) -> i32;
        fn sigaddset(set: *mut SigSet, sig: i32) -> i32;
        fn pthread_sigmask(how: i32, set: *const SigSet, old: *mut SigSet) -> i32;
        fn sigwait(set: *const SigSet, sig: *mut i32) -> i32;
    }

    const SIG_BLOCK: i32 = 0;
    const SIGINT: i32 = 2;
    const SIGTERM: i32 = 15;

    /// Blocks the signals in this thread and every thread started later, and starts the thread
    /// that waits for them. Call it first in `main`.
    pub fn end_on_term() {
        let mut set = SigSet([0; 16]);
        // SAFETY: `set` is a valid, writable `sigset_t`; the calls only read or fill it.
        let blocked = unsafe {
            sigemptyset(&mut set) == 0
                && sigaddset(&mut set, SIGTERM) == 0
                && sigaddset(&mut set, SIGINT) == 0
                && pthread_sigmask(SIG_BLOCK, &set, std::ptr::null_mut()) == 0
        };
        if !blocked {
            return;
        }
        std::thread::spawn(move || {
            let mut sig = 0;
            // SAFETY: `set` is an initialised `sigset_t` owned by this thread; `sig` is writable.
            if unsafe { sigwait(&set, &mut sig) } == 0 {
                let name = if sig == SIGINT { "SIGINT" } else { "SIGTERM" };
                i3cm_flotte_drone::log(&format!("{name}: ending"));
                super::exit(0);
            }
        });
    }
}

#[cfg(not(target_os = "linux"))]
mod signals {
    pub fn end_on_term() {}
}

fn main() {
    signals::end_on_term();
    let mut server = None;
    let mut token_file = None;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--server" => server = args.next(),
            "--token-file" => token_file = args.next().map(PathBuf::from),
            "--version" => {
                println!("i3cm-flotte-drone {}", i3cm_flotte_drone::VERSION);
                return;
            }
            _ => usage(),
        }
    }
    let (Some(server), Some(token_file)) = (server, token_file) else {
        usage()
    };
    if !(server.starts_with("https://") || server.starts_with("http://")) {
        usage();
    }
    let cfg = Config {
        server,
        token_file,
        socket: std::env::var_os("I3CM_FLOTTE_SOCKET")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/run/i3cm-flotte/panehost.sock")),
        fleet: std::env::var("I3CM_FLOTTE_FLEET")
            .ok()
            .filter(|f| !f.is_empty()),
    };
    let reconcile_every = std::env::var("I3CM_FLOTTE_RECONCILE_S")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|s| *s > 0)
        .map(Duration::from_secs)
        .unwrap_or(RECONCILE_EVERY);
    let drone = match Drone::connect(&cfg).and_then(|d| d.register().map(|_| d)) {
        Ok(d) => Arc::new(d),
        Err(stop) => end(stop),
    };
    let _ = DRONE.set(drone.clone());
    let lister = drone.clone();
    std::thread::spawn(move || {
        loop {
            lister.token_due();
            lister.list_once();
            if let Some(stop) = lister.stopped() {
                end(stop);
            }
            std::thread::sleep(LIST_EVERY);
        }
    });
    // the enrolment worker: redeeming a code takes long, the event loop does not wait for it
    let worker = drone.clone();
    std::thread::spawn(move || worker.run_enrolments());
    // enrolment jobs that came before their turn are taken when it comes
    let pacer = drone.clone();
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(DEFERRED_EVERY);
            pacer.retry_deferred();
            pacer.retry_claims();
        }
    });
    // reports of jobs whose objects were held; not behind a job that is being carried out
    let reporter = drone.clone();
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(DEFERRED_EVERY);
            reporter.retry_reports();
        }
    });
    // the safety net: both filters read whole, the fleet looked at, and the removals of agents
    // carried out, once per reconcile
    let reconciler = drone.clone();
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(reconcile_every);
            reconciler.reconcile();
            if let Some(stop) = reconciler.stopped() {
                end(stop);
            }
        }
    });
    // snapshots on their own event stream, jobs on this thread's
    let screens = drone.clone();
    std::thread::spawn(move || follow(&screens, Part::Screen));
    follow(&drone, Part::Run)
}

/// Follows the event stream of a part's filter, until the drone ends.
fn follow(drone: &Drone, part: Part) -> ! {
    let mut after = None;
    loop {
        after = drone.poll(part, after);
        if let Some(stop) = drone.stopped() {
            end(stop);
        }
    }
}
