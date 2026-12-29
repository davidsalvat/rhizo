//! Cells a command starts and ends before it is over: a module's server
//! waits for ever for a parent, so a build's cells, and a template not yet
//! made, must not outlive the command, whatever ends it.

use crate::client::Client;
use crate::state::Dir;
use rhizo_control::Request;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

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
            // Held until the process is gone: the command, whose cell just
            // ended under it, waits in `drop`, `keep` or `start`, and
            // neither reports that nor exits first with another status.
            let _held = end(&at, &left);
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

    /// Ends `id`, one of them, now.
    pub fn end(&self, client: &mut Client, id: u32) -> Result<(), String> {
        let mut cells = self.cells.lock().unwrap_or_else(PoisonError::into_inner);
        client.call(&Request::Kill(id))?;
        cells.retain(|&c| c != id);
        Ok(())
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
        drop(end(&self.dir, &self.cells));
        // SAFETY: it reads the set `new` filled.
        unsafe {
            libc::pthread_sigmask(libc::SIG_UNBLOCK, &self.signals, std::ptr::null_mut());
        }
    }
}

/// Ends `cells`; returns them still locked.
fn end<'a>(dir: &Dir, cells: &'a Mutex<Vec<u32>>) -> MutexGuard<'a, Vec<u32>> {
    let mut cells = cells.lock().unwrap_or_else(PoisonError::into_inner);
    if !cells.is_empty()
        && let Ok(mut client) = Client::connect(dir)
    {
        for id in cells.drain(..) {
            // The first ends it, the second forgets that it was there.
            let _ = client.call(&Request::Kill(id));
            let _ = client.call(&Request::Kill(id));
        }
    }
    cells
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Info;
    use std::io::Read;
    use std::os::unix::net::UnixListener;
    use std::os::unix::process::{CommandExt, ExitStatusExt};
    use std::process::{Command, ExitStatus};
    use std::time::Duration;

    const AS_COMMAND: &str = "RHIZO_TEST_INTERRUPTED";

    /// Leaves the command's other thread time to go on while the process
    /// exits.
    extern "C" fn exit_slowly() {
        std::thread::sleep(Duration::from_millis(500));
    }

    fn interrupt() {
        // SAFETY: it signals this process, which waits for the signal.
        unsafe { libc::kill(libc::getpid(), libc::SIGTERM) };
    }

    /// What a command does whose cell ends under it when it is interrupted.
    /// With `twice`, the VM never answers, and a second signal comes.
    fn command(dir: &Dir, twice: bool) {
        // SAFETY: `exit_slowly` is a function of no arguments that returns.
        assert_eq!(unsafe { libc::atexit(exit_slowly) }, 0);
        let vm = UnixListener::bind(dir.socket()).unwrap();
        let unfinished = Unfinished::new(dir);
        unfinished.start(|| Ok((7, ()))).unwrap();
        interrupt();
        let (mut asked, _) = vm.accept().unwrap();
        // The request to kill cell 7.
        asked.read_exact(&mut [0]).unwrap();
        if twice {
            interrupt();
            std::thread::sleep(Duration::from_secs(20));
        }
        drop(asked);
        drop(unfinished);
        println!("the command went on");
        std::process::exit(1);
    }

    /// Runs `command` in a process of its own: its status and output.
    fn run(name: &str) -> (ExitStatus, String) {
        let dir = std::env::temp_dir().join(format!("rhizo-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut test = Command::new(std::env::current_exe().unwrap());
        test.args(["--exact", &format!("unfinished::tests::{name}")])
            .arg("--nocapture")
            .env(AS_COMMAND, &dir);
        // As in `rhizo`, whose only other threads start after the signals
        // are taken: the test harness has one more.
        // SAFETY: the calls are async-signal-safe and use a local set.
        unsafe {
            test.pre_exec(|| {
                let mut set: libc::sigset_t = std::mem::zeroed();
                libc::sigemptyset(&mut set);
                libc::sigaddset(&mut set, libc::SIGTERM);
                libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
                Ok(())
            })
        };
        let out = test.output().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        (out.status, String::from_utf8_lossy(&out.stdout).into())
    }

    /// The state directory, in the process that is the command.
    fn as_command() -> Option<Dir> {
        let dir = Dir(std::env::var_os(AS_COMMAND)?.into());
        let info = Info {
            pid: std::process::id(),
            vmm_pid: 0,
            vmm: "qemu-microvm".into(),
            arch: "x86_64".into(),
            memory_mib: 256,
            cpus: 1,
            boot_ms: 1,
            protocol: Some(rhizo_control::VERSION),
            floor: None,
            unseen: None,
            pinned: false,
            production: false,
            leave_free: false,
            store: None,
        };
        info.write(&dir).unwrap();
        Some(dir)
    }

    /// The signal decides the status, though the command sees its cell end
    /// before the process is gone.
    #[test]
    fn an_interrupted_command_says_nothing_and_exits_with_the_signal() {
        if let Some(dir) = as_command() {
            return command(&dir, false);
        }
        let (status, out) = run("an_interrupted_command_says_nothing_and_exits_with_the_signal");
        assert!(!out.contains("went on"), "{status}: {out}");
        assert_eq!(status.code(), Some(128 + libc::SIGTERM), "{out}");
    }

    /// A VM that does not answer keeps no one from ending the command.
    #[test]
    fn a_second_signal_ends_the_command_at_once() {
        if let Some(dir) = as_command() {
            return command(&dir, true);
        }
        let (status, out) = run("a_second_signal_ends_the_command_at_once");
        assert_eq!(status.signal(), Some(libc::SIGTERM), "{status}: {out}");
    }
}
