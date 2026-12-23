//! The keys of `rhizo attach` (design D9 of `add-signals`): with a
//! terminal, Ctrl-C sends `SIGINT` and Ctrl-\ `SIGQUIT` to the attached
//! cell's process group (the cell alone until `add-cell-processes`), and
//! Ctrl-] detaches. No other key does anything. The terminal is put back
//! as it was however `attach` ends.

use crate::client::Client;
use crate::state::Dir;
use rhizo_control::{Body, Request};
use std::io::Read;

/// What `rhizo attach` says the keys do, in its banner.
pub const KEYS: &str = "Ctrl-C: SIGINT, Ctrl-\\: SIGQUIT, Ctrl-]: detach";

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

/// The terminal, with Ctrl-C, Ctrl-\ and Ctrl-] read as bytes rather than
/// raising signals in `rhizo`, until it is dropped. Output is unchanged.
#[derive(Debug)]
pub struct Terminal {
    saved: libc::termios,
}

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
        if unsafe { libc::tcgetattr(0, &mut saved) } != 0 {
            return None;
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
        Some(Self { saved })
    }

    /// Reads keys while attached to `cell`, on a thread of its own: each
    /// signal goes on a connection of its own, and Ctrl-] puts the
    /// terminal back and exits.
    pub fn read_keys(&self, dir: Dir, cell: u32) {
        let saved = self.saved;
        eprintln!("[rhizo] attached to cell {cell} ({KEYS})");
        std::thread::spawn(move || {
            let mut byte = [0u8];
            while std::io::stdin()
                .lock()
                .read(&mut byte)
                .is_ok_and(|n| n == 1)
            {
                match key(byte[0]) {
                    Some(Key::Signal(sig)) => {
                        // To its process group: the cell alone until
                        // `add-cell-processes`.
                        let request = Request::Signal {
                            cell,
                            sig,
                            group: true,
                            tree: false,
                        };
                        match Client::connect(&dir).and_then(|mut c| c.call(&request)) {
                            Ok(reply) if matches!(reply.body, Body::Signaled { .. }) => {}
                            Ok(reply) => eprintln!("[rhizo] unexpected reply {:?}", reply.body),
                            Err(e) => eprintln!("[rhizo] {e}"),
                        }
                    }
                    Some(Key::Detach) => {
                        restore(&saved);
                        eprintln!("[rhizo] detached from cell {cell}, which runs on");
                        std::process::exit(0);
                    }
                    None => {}
                }
            }
        });
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        restore(&self.saved);
    }
}

fn restore(saved: &libc::termios) {
    // SAFETY: `saved` is the terminal's state as `tcgetattr` read it.
    unsafe { libc::tcsetattr(0, libc::TCSANOW, saved) };
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let help = crate::args::USAGE;
        for k in ["Ctrl-C", "SIGINT", "Ctrl-\\", "SIGQUIT", "Ctrl-]", "detach"] {
            assert!(help.contains(k), "the help names {k}");
        }
    }
}
