//! When the world outside ends the game: a SIGTERM, a SIGHUP, or the terminal
//! closing. Each one turns the next wait for input into an error, which climbs
//! out of whatever loop is waiting to `main`, and `main` saves the run.
//!
//! The terminal is looked at here before every call into crossterm, because
//! crossterm's own wait never comes back once the terminal is gone: it reads
//! end-of-file for ever, at full speed.
//!
//! Unix only. Elsewhere nothing is ever asked to stop.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

static ASKED: OnceLock<Arc<AtomicBool>> = OnceLock::new();

fn asked() -> &'static Arc<AtomicBool> {
    ASKED.get_or_init(Arc::default)
}

/// Whether the game was told to stop from outside.
pub fn requested() -> bool {
    asked().load(Ordering::Relaxed)
}

/// Turns SIGTERM and SIGHUP from sudden death into a request to stop.
#[cfg(unix)]
pub fn listen() -> std::io::Result<()> {
    use signal_hook::consts::{SIGHUP, SIGTERM};
    for signal in [SIGTERM, SIGHUP] {
        signal_hook::flag::register(signal, Arc::clone(asked()))?;
    }
    Ok(())
}

/// Nothing to listen for on this platform.
#[cfg(not(unix))]
pub fn listen() -> std::io::Result<()> {
    Ok(())
}

/// Waits up to `limit` for the terminal to have something to read. A signal
/// ends the wait early. Fails once the game is to stop.
#[cfg(unix)]
pub fn wait_for_terminal(limit: std::time::Duration) -> std::io::Result<()> {
    use rustix::event::{PollFd, PollFlags, Timespec, poll};
    let limit = Timespec::try_from(limit).map_err(std::io::Error::other)?;
    let mut watched: Vec<PollFd> = terminal()
        .iter()
        .map(|tty| PollFd::new(tty, PollFlags::IN))
        .collect();
    match poll(&mut watched, Some(&limit)) {
        Err(rustix::io::Errno::INTR) | Ok(_) => {}
        Err(e) => return Err(e.into()),
    }
    if watched.iter().any(|w| w.revents().contains(PollFlags::HUP)) {
        asked().store(true, Ordering::Relaxed);
    }
    match requested() {
        true => Err(std::io::Error::other("the game was told to stop")),
        false => Ok(()),
    }
}

/// The terminal crossterm reads keys from: stdin when that is one, or else the
/// one that controls the process.
#[cfg(unix)]
fn terminal() -> &'static Option<std::os::fd::OwnedFd> {
    use std::io::IsTerminal;
    use std::os::fd::{AsFd, OwnedFd};
    static TERMINAL: OnceLock<Option<OwnedFd>> = OnceLock::new();
    TERMINAL.get_or_init(|| {
        let stdin = std::io::stdin();
        match stdin.is_terminal() {
            true => stdin.as_fd().try_clone_to_owned().ok(),
            false => std::fs::File::open("/dev/tty").ok().map(OwnedFd::from),
        }
    })
}
