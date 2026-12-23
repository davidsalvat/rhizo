//! Cells a command starts and ends before it is over: a module's server
//! waits for ever for a parent, so a build's cells, and a template not yet
//! made, must not outlive the command, whatever ends it.

use crate::client::Client;
use crate::state::Dir;
use rhizo_control::Request;
use std::sync::{Arc, Mutex, PoisonError};

/// The cells to end, on every return of the command and when it is
/// interrupted (`SIGINT`, `SIGTERM`, `SIGHUP`). Only `SIGKILL` leaves them.
pub struct Unfinished {
    dir: Dir,
    cells: Arc<Mutex<Vec<u32>>>,
    signals: libc::sigset_t,
}

impl Unfinished {
    /// Takes the signals from here on; threads started later leave them to
    /// this one's.
    pub fn new(dir: &Dir) -> Self {
        // SAFETY: a `sigset_t` and a `sigaction` are plain data, and each
        // call only fills or reads the one it is given.
        let signals = unsafe {
            let mut set: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut set);
            for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
                let mut now: libc::sigaction = std::mem::zeroed();
                libc::sigaction(signal, std::ptr::null(), &mut now);
                // One the command was started to ignore stays ignored.
                if now.sa_sigaction != libc::SIG_IGN {
                    libc::sigaddset(&mut set, signal);
                }
            }
            libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
            set
        };
        let cells = Arc::new(Mutex::new(Vec::new()));
        let (at, left) = (dir.clone(), Arc::clone(&cells));
        std::thread::spawn(move || {
            let mut signal = 0;
            // SAFETY: both point to values of this thread's that outlive
            // the calls.
            unsafe {
                if libc::sigwait(&signals, &mut signal) != 0 {
                    return;
                }
                // A second one ends the command at once.
                libc::pthread_sigmask(libc::SIG_UNBLOCK, &signals, std::ptr::null_mut());
            }
            end(&at, &left);
            std::process::exit(128 + signal);
        });
        Unfinished {
            dir: dir.clone(),
            cells,
            signals,
        }
    }

    /// Runs `start`, which starts a cell and returns its number first; no
    /// signal ends the command between the two.
    pub fn start<T>(
        &self,
        start: impl FnOnce() -> Result<(u32, T), String>,
    ) -> Result<(u32, T), String> {
        let mut cells = self.cells.lock().unwrap_or_else(PoisonError::into_inner);
        let started = start()?;
        cells.push(started.0);
        Ok(started)
    }

    /// The cells stay: the command did what it started them for.
    pub fn keep(self) {
        self.cells
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }
}

impl Drop for Unfinished {
    fn drop(&mut self) {
        end(&self.dir, &self.cells);
        // SAFETY: it reads the set `new` filled.
        unsafe {
            libc::pthread_sigmask(libc::SIG_UNBLOCK, &self.signals, std::ptr::null_mut());
        }
    }
}

fn end(dir: &Dir, cells: &Mutex<Vec<u32>>) {
    let mut cells = cells.lock().unwrap_or_else(PoisonError::into_inner);
    if cells.is_empty() {
        return;
    }
    if let Ok(mut client) = Client::connect(dir) {
        for id in cells.drain(..) {
            let _ = client.call(&Request::Kill(id));
        }
    }
}
