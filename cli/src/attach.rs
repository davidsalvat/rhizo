//! The keys of `rhizo attach` (design D9 of `add-signals`): with a
//! terminal, Ctrl-C sends `SIGINT` and Ctrl-\ `SIGQUIT` to the attached
//! cell's process group (the cell alone until `add-cell-processes`), and
//! Ctrl-] detaches. No other key does anything, Ctrl-Z among them. The
//! terminal is put back when `attach` returns, panics, or `rhizo` is
//! ended by `SIGTERM`, `SIGHUP`, `SIGINT` or `SIGQUIT`; not when it is
//! ended by `SIGKILL`, which nothing can catch.

use crate::client::Client;
use crate::screen;
use crate::state::Dir;
use rhizo_control::{Body, Request};
use std::io::Read;
use std::sync::OnceLock;
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};

/// What `rhizo attach` says the keys do, in its banner.
pub const KEYS: &str = "Ctrl-C: SIGINT, Ctrl-\\: SIGQUIT, Ctrl-]: detach";

/// Signals typed and not yet sent: past it, a key is dropped with a line,
/// so the keys are read on whatever the server does.
const QUEUED: usize = 8;

/// What a key does while attached.
#[derive(Debug, PartialEq, Eq)]
pub enum Key {
    /// Send this signal to the cell's process group.
    Signal(u8),
    /// Leave the cell running and exit.
    Detach,
}

/// What `byte`, read from the terminal, does while attached.
pub fn key(byte: u8) -> Option<Key> {
    match byte {
        0x03 => Some(Key::Signal(2)), // Ctrl-C: SIGINT
        0x1c => Some(Key::Signal(3)), // Ctrl-\: SIGQUIT
        0x1d => Some(Key::Detach),    // Ctrl-]
        _ => None,
    }
}

/// How reading keys ended.
#[derive(Debug, PartialEq, Eq)]
pub enum Stop {
    /// Ctrl-] was pressed.
    Detach,
    /// The input ended or failed.
    Closed,
}

/// Reads keys from `input`, queueing each signal on `signals` without
/// ever waiting for it to be sent, until Ctrl-] or the input's end.
pub fn read_keys(mut input: impl Read, signals: &SyncSender<u8>) -> Stop {
    let mut byte = [0u8];
    while input.read(&mut byte).is_ok_and(|n| n == 1) {
        match key(byte[0]) {
            Some(Key::Signal(sig)) => match signals.try_send(sig) {
                Ok(()) => {}
                Err(TrySendError::Full(_)) => {
                    screen::warn(&format!(
                        "signal {sig} not sent: {QUEUED} still wait for the VM"
                    ));
                }
                Err(TrySendError::Disconnected(_)) => return Stop::Closed,
            },
            Some(Key::Detach) => return Stop::Detach,
            None => {}
        }
    }
    Stop::Closed
}

/// Sends the signals queued on `signals` to `cell`'s process group, one
/// at a time, each on a connection of its own.
fn send(dir: &Dir, cell: u32, signals: &Receiver<u8>) {
    for sig in signals {
        let request = Request::Signal {
            cell,
            sig,
            group: true,
            tree: false,
        };
        match Client::connect(dir).and_then(|mut c| c.call(&request)) {
            Ok(reply) if matches!(reply.body, Body::Signaled { .. }) => {}
            Ok(reply) => screen::warn(&format!("unexpected reply {:?}", reply.body)),
            Err(e) => screen::warn(&e),
        }
    }
}

/// The terminal's state before `attach` changed it, for the handlers that
/// put it back.
static SAVED: OnceLock<libc::termios> = OnceLock::new();

/// The terminal, with Ctrl-C, Ctrl-\ and Ctrl-] read as bytes rather than
/// raising signals in `rhizo`, until it is dropped. Output is unchanged.
#[derive(Debug)]
pub struct Terminal(());

impl Terminal {
    /// The standard input's terminal, or `None` when it is not one.
    pub fn take() -> Option<Self> {
        // SAFETY: `isatty` only asks about descriptor 0.
        if unsafe { libc::isatty(0) } != 1 {
            return None;
        }
        // SAFETY: a zeroed `termios` is a plain value for `tcgetattr` to fill.
        let mut saved: libc::termios = unsafe { std::mem::zeroed() };
        // SAFETY: `saved` is a `termios` `tcgetattr` may write.
        if unsafe { libc::tcgetattr(0, &mut saved) } != 0 || SAVED.set(saved).is_err() {
            return None;
        }
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            restore();
            previous(info);
        }));
        for sig in [libc::SIGTERM, libc::SIGHUP, libc::SIGINT, libc::SIGQUIT] {
            // SAFETY: `on_signal` only calls functions that are safe in a
            // signal handler (`tcsetattr`, `signal`, `raise`).
            unsafe { libc::signal(sig, on_signal as *const () as libc::sighandler_t) };
        }
        let mut keys = saved;
        keys.c_lflag &= !(libc::ICANON | libc::ECHO | libc::ISIG);
        keys.c_cc[libc::VMIN] = 1;
        keys.c_cc[libc::VTIME] = 0;
        // SAFETY: `keys` is the terminal's own state with line editing,
        // echo and signal keys cleared.
        if unsafe { libc::tcsetattr(0, libc::TCSANOW, &keys) } != 0 {
            return None;
        }
        Some(Self(()))
    }
}

/// Reads keys while attached to `cell`, once `_terminal` is taken: a
/// thread reads them and another sends the signals, so that Ctrl-] works
/// whatever the server does. Ctrl-] puts the terminal back and exits.
pub fn start(_terminal: &Terminal, dir: Dir, cell: u32) {
    screen::warn(&format!("attached to cell {cell} ({KEYS})"));
    let (signals, queued) = sync_channel(QUEUED);
    std::thread::spawn(move || send(&dir, cell, &queued));
    std::thread::spawn(move || {
        if read_keys(std::io::stdin().lock(), &signals) == Stop::Detach {
            restore();
            screen::warn(&format!("detached from cell {cell}, which runs on"));
            std::process::exit(0);
        }
    });
}

impl Drop for Terminal {
    fn drop(&mut self) {
        restore();
    }
}

/// Puts the terminal back as `attach` found it.
fn restore() {
    if let Some(saved) = SAVED.get() {
        // SAFETY: `saved` is the terminal's state as `tcgetattr` read it.
        unsafe { libc::tcsetattr(0, libc::TCSANOW, saved) };
    }
}

/// Puts the terminal back, then ends `rhizo` by `sig` as it would have.
extern "C" fn on_signal(sig: libc::c_int) {
    restore();
    // SAFETY: back to the default action, raised again: `rhizo` ends by
    // `sig` as it would have without the handler.
    unsafe {
        libc::signal(sig, libc::SIG_DFL);
        libc::raise(sig);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Info;
    use std::os::unix::net::UnixListener;

    /// Task 3.2 of `add-signals`: Ctrl-C and Ctrl-\ become `SIGINT` and
    /// `SIGQUIT` to the cell's process group, Ctrl-] detaches without a
    /// signal, every other byte does nothing, and the help names the keys.
    #[test]
    fn attach_signals() {
        assert_eq!(key(0x03), Some(Key::Signal(2)));
        assert_eq!(key(0x1c), Some(Key::Signal(3)));
        assert_eq!(key(0x1d), Some(Key::Detach));
        for byte in (0..=255u8).filter(|b| ![0x03, 0x1c, 0x1d].contains(b)) {
            assert_eq!(key(byte), None, "byte {byte:#x}");
        }
        let (signals, queued) = sync_channel(QUEUED);
        let typed = [b'x', 0x03, 0x1a, 0x1c, 0x1d, 0x03];
        assert_eq!(read_keys(&typed[..], &signals), Stop::Detach);
        assert_eq!(
            queued.try_iter().collect::<Vec<_>>(),
            [2, 3],
            "nothing past Ctrl-]"
        );
        let help = crate::args::USAGE;
        for k in ["Ctrl-C", "SIGINT", "Ctrl-\\", "SIGQUIT", "Ctrl-]", "detach"] {
            assert!(help.contains(k), "the help names {k}");
        }
    }

    /// A server that takes the connection (in its backlog) and never
    /// answers: the sender waits on the first Ctrl-C for good, and keys
    /// are still read; the ones past the queue are dropped, and Ctrl-]
    /// still detaches.
    #[test]
    fn attach_signals_detach_while_the_server_hangs() {
        let dir = Dir(std::env::temp_dir().join(format!("rhizo-attach-{}", std::process::id())));
        dir.create().unwrap();
        let info = "pid=1\nvmm_pid=1\nvmm=fake\narch=x86_64\nmemory_mib=1\ncpus=1\nboot_ms=1\n";
        let mut info = Info::decode(info).unwrap();
        info.pid = std::process::id();
        info.protocol = Some(rhizo_control::VERSION);
        info.write(&dir).unwrap();
        let _ = std::fs::remove_file(dir.socket());
        let server = UnixListener::bind(dir.socket()).unwrap();
        let (signals, queued) = sync_channel(QUEUED);
        let sender = dir.clone();
        std::thread::spawn(move || send(&sender, 7, &queued));
        let typed: Vec<u8> = [0x03; 3 * QUEUED].into_iter().chain([0x1d]).collect();
        assert_eq!(read_keys(&typed[..], &signals), Stop::Detach);
        drop(server);
        let _ = std::fs::remove_dir_all(&dir.0);
    }
}
