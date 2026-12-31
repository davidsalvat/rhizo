//! The model gate (design D1 of `add-web-models`): the process between the
//! agents that `rhizo` gives a model to and that model. Each conversation has
//! a path of its own there, and an agent reaches only the model given to it.
//!
//! This is the side of the background server, which starts the process when
//! somebody first asks for it, and again if it ends. Both sockets are the
//! server's, so whoever connects while there is no process waits for the next
//! one.

mod ask;
mod book;
mod child;
mod model;
mod pieces;

pub use ask::{Way, change, endpoint, open, server};
pub use child::main as serve;
pub use model::Server;

use crate::state::Dir;
use std::io;
use std::net::{Ipv4Addr, TcpListener};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixListener;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use xtask::vmm::Vmm;

/// The hidden command that is the process.
pub const COMMAND: &str = "__gate";

/// How long until a process that ended at once is started again.
const PAUSE: Duration = Duration::from_secs(1);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The process as its supervisor has it.
#[derive(Debug, Default)]
struct Running {
    child: Option<Child>,
    /// The gate was dropped: no other is started.
    over: bool,
}

/// A running gate, which ends with this.
#[derive(Debug)]
pub struct Gate {
    running: Arc<Mutex<Running>>,
    /// Where commands ask.
    commands: UnixListener,
    supervisor: Option<JoinHandle<()>>,
}

impl Gate {
    /// The gate of the VM in `dir`, where its cells see the host. Once
    /// per process, before its threads (`crate::scope::listen`).
    pub fn start(dir: &Dir, vmm: Vmm) -> Result<Gate, String> {
        // QEMU's user network brings its cells to this host's loopback.
        let address = match xtask::hostnet::guest_address(vmm) {
            "127.0.0.1" => "127.0.0.1",
            _ => xtask::hostnet::host_address(vmm),
        };
        Self::at(dir, address.parse().map_err(|e| format!("{address}: {e}"))?)
    }

    fn at(dir: &Dir, address: Ipv4Addr) -> Result<Gate, String> {
        let own = Dir(dir.gate());
        let port = dir.gate_port();
        // Agents from before may ask at once: they have a port already.
        let mut agents = match port.exists() {
            true => Some(listen(&port, address)?),
            false => None,
        };
        let commands = crate::scope::listen(&dir.gate_socket())?;
        let kept = commands.try_clone().map_err(|e| e.to_string())?;
        let running = Arc::new(Mutex::new(Running::default()));
        let state = Arc::clone(&running);
        // The process ends with the thread that starts it.
        let supervisor = std::thread::Builder::new()
            .spawn(move || {
                if agents.is_none() {
                    asked(&commands);
                }
                loop {
                    let began = Instant::now();
                    let child = {
                        let mut running = lock(&state);
                        if running.over {
                            return;
                        }
                        if agents.is_none() {
                            agents = listen(&port, address)
                                .inspect_err(|e| eprintln!("rhizo: the model gate: {e}"))
                                .ok();
                        }
                        let Some(agents) = &agents else { return };
                        let given = [agents.as_raw_fd(), commands.as_raw_fd()];
                        let child = own.create().and_then(|()| start(&own.0, &given));
                        let child = child.inspect_err(|e| eprintln!("rhizo: the model gate: {e}"));
                        running.child = child.ok();
                        running.child.as_ref().map(Child::id)
                    };
                    child.inspect(|&pid| ended(pid));
                    let mut running = lock(&state);
                    if running.over {
                        return;
                    }
                    if let Some(Ok(status)) = running.child.take().map(|mut c| c.wait()) {
                        eprintln!("rhizo: the model gate ended ({status}); it is started again");
                    }
                    drop(running);
                    std::thread::sleep(PAUSE.saturating_sub(began.elapsed()));
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Gate {
            running,
            commands: kept,
            supervisor: Some(supervisor),
        })
    }
}

impl Drop for Gate {
    fn drop(&mut self) {
        let mut running = lock(&self.running);
        running.over = true;
        if let Some(mut child) = running.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        drop(running);
        // It may wait for the first to ask.
        // SAFETY: it only ends a socket of this process.
        unsafe { libc::shutdown(self.commands.as_raw_fd(), libc::SHUT_RDWR) };
        // It has the sockets: the port is free when this returns.
        let _ = self.supervisor.take().map(JoinHandle::join);
    }
}

/// Listens on `address`, at the port `file` keeps from the last time if it is
/// free: agents have it.
fn listen(file: &Path, address: Ipv4Addr) -> Result<TcpListener, String> {
    let kept = std::fs::read_to_string(file).ok();
    let kept: Option<u16> = kept.and_then(|p| p.trim().parse().ok());
    if let Some(port) = kept {
        match TcpListener::bind((address, port)) {
            Ok(listener) => return Ok(listener),
            Err(e) => eprintln!(
                "rhizo: the model gate cannot have port {port} again ({e}): agents from before \
                 have no model"
            ),
        }
    }
    let at = |e: io::Error| format!("cannot listen on {address}: {e}");
    let listener = TcpListener::bind((address, 0)).map_err(at)?;
    let port = listener.local_addr().map_err(at)?.port();
    std::fs::write(file, format!("{port}\n"))
        .map_err(|e| format!("cannot write {}: {e}", file.display()))?;
    Ok(listener)
}

/// Starts the process, giving it `dir` and the sockets `given`.
fn start(dir: &Path, given: &[i32; 2]) -> Result<Child, String> {
    // This program, even if its file was replaced since it started.
    let mut cmd = Command::new("/proc/self/exe");
    cmd.arg(COMMAND)
        .arg(dir)
        .args(given.map(|fd| fd.to_string()))
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    xtask::vmm::ends_with_this_thread(&mut cmd, libc::SIGKILL);
    let given = *given;
    let before_exec = move || {
        // SAFETY: `fcntl` is async-signal-safe and touches no memory.
        let kept = |&fd: &i32| unsafe { libc::fcntl(fd, libc::F_SETFD, 0) } != -1;
        let kept = given.iter().all(kept);
        kept.then_some(()).ok_or_else(io::Error::last_os_error)
    };
    // SAFETY: `before_exec` allocates nothing and takes no lock.
    unsafe { cmd.pre_exec(before_exec) };
    cmd.spawn().map_err(|e| format!("cannot start: {e}"))
}

/// Waits until somebody connects to `socket`, or it ends.
fn asked(socket: &UnixListener) {
    let mut wait = libc::pollfd {
        fd: socket.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: `wait` is one `pollfd`, which the call writes.
    while unsafe { libc::poll(&raw mut wait, 1, -1) } == -1
        && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted
    {}
}

/// Waits until process `pid`, a child of this one, ended; its number stays
/// its own until it is waited for.
fn ended(pid: u32) {
    // SAFETY: an all-zero `siginfo_t` is one, which the call writes.
    unsafe {
        let mut info: libc::siginfo_t = std::mem::zeroed();
        let how = libc::WEXITED | libc::WNOWAIT;
        while libc::waitid(libc::P_PID, pid, &raw mut info, how) == -1
            && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted
        {}
    }
}

#[cfg(test)]
mod tests;
