//! `i3cm-flotte-drone --server <URL> --token-file <file>`
//!
//! Further settings come from the environment (manual start):
//! - `I3CM_FLOTTE_SOCKET`: the pane host's socket (default `/run/i3cm-flotte/panehost.sock`)
//! - `I3CM_FLOTTE_FLEET`: the fleet's id (default: the one fleet the drone account is bound to)
//!
//! Exit codes: 2 usage, 3 no fleet (or not bound, or retired), 4 no token accepted (also later,
//! when the kernel keeps refusing it). Infrastructure errors at start are tried again.

use std::path::PathBuf;
use std::sync::Arc;

use i3cm_flotte_drone::{Config, Drone, EXIT_USAGE, LIST_EVERY, Stop, log};

fn usage() -> ! {
    eprintln!("usage: i3cm-flotte-drone --server URL --token-file FILE");
    std::process::exit(EXIT_USAGE)
}

fn end(stop: Stop) -> ! {
    log(&stop.to_string());
    std::process::exit(stop.code())
}

fn main() {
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
    let drone = match Drone::connect(&cfg).and_then(|d| d.register().map(|_| d)) {
        Ok(d) => Arc::new(d),
        Err(stop) => end(stop),
    };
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
    let mut after = None;
    loop {
        after = drone.poll(after);
        if let Some(stop) = drone.stopped() {
            end(stop);
        }
    }
}
