//! The background server `rhizo up` leaves running (design D5 of
//! `add-control-plane`): it owns the VMM, and the control channel to its
//! kernel (the VM's vsock, else the serial line on the VMM's standard input
//! and output: change `control-over-vsock`), and relays frames between the
//! kernel and the clients of its Unix socket, giving each request an
//! identifier of its own so that replies and output go back to the client
//! that asked. The kernel's console text goes to the console log. Frames
//! keep the protocol version they came in, so a kernel of the version
//! before is relayed as it speaks (design D20 of `add-cell-hierarchy`).
//! The kernel's audit records go to the audit log, synced every second and
//! when the VM ends (design D18).

use crate::args::Up;
use crate::audit::Log;
use crate::state::{Dir, Info};
use crate::watch::{Client, Out, Watches};
use rhizo_control::{Decoder, Item, Message, PREVIOUS, VERSION};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use xtask::control::{Event, Vm, Writer};
use xtask::vmm::Vmm;

/// The clients and the routes of their requests (design D2 and D3 of
/// `end-watches`).
struct Relay {
    watches: Mutex<Watches>,
    clients: Mutex<HashMap<Client, Arc<Mutex<UnixStream>>>>,
    next: AtomicU64,
    kernel: Writer,
}

/// The VMM `up` asks for on the selected architecture.
pub fn vmm_of(up: &Up) -> Result<Vmm, String> {
    match &up.vmm {
        Some(name) => Vmm::parse(name),
        None => Ok(Vmm::default_for(up.arch)),
    }
}

/// Boots the VM and relays until it powers off.
pub fn serve(dir: &Dir, up: &Up) -> Result<(), String> {
    xtask::arch::select(up.arch);
    let vmm = vmm_of(up)?;
    let opts = xtask::vmm::RunOptions {
        broker: up.accelerator.is_some(),
        ..xtask::control::run_options(up.accel, up.cpus, up.memory_mib)
    };
    let mut console = File::create(dir.console())
        .map_err(|e| format!("cannot create {}: {e}", dir.console().display()))?;
    let t0 = Instant::now();
    let mut vm = Vm::start(vmm, &dir.kernel(), opts, Stdio::inherit())?;
    let boot_ms = t0.elapsed().as_millis() as u64;
    if vm.protocol != VERSION && vm.protocol != PREVIOUS {
        return Err(crate::client::upgrade(vm.protocol)); // dropping the VM ends it
    }
    let _ = console.write_all(&std::mem::take(&mut vm.console));
    // The deny floor, before any client can start a cell (design D7 of
    // `add-cell-hierarchy`).
    let floor = up.floor.floor(vmm)?;
    let floor = match vm.call(&floor.request())?.0 {
        Message::Done { .. } => Some(floor),
        other => return Err(format!("the kernel refused the deny floor: {other:?}")),
    };
    let boot = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let mut audit = Log::open(&crate::audit::dir(&dir.0), boot)?;
    // What the kernel recorded while the host waited for its hello and for
    // its reply, refused connections to its vsock among them.
    for record in std::mem::take(&mut vm.audit) {
        audit.append(&record)?;
    }
    let _ = writeln!(console, "[rhizo] control frames over {}", vm.channel);
    if up.pin {
        let cpus = crate::pin::pin(vm.pid(), up.cpus as usize)?; // dropping the VM ends it
        let _ = writeln!(console, "[rhizo] vCPUs on host CPUs {cpus:?}");
    }
    let _ = fs::remove_file(dir.socket());
    let listener = UnixListener::bind(dir.socket())
        .map_err(|e| format!("cannot listen on {}: {e}", dir.socket().display()))?;
    // It may be outside the state directory (a long path): its user alone
    // connects, whatever the umask.
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir.socket(), fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("cannot restrict {}: {e}", dir.socket().display()))?;
    }
    Info {
        pid: std::process::id(),
        vmm_pid: vm.pid(),
        vmm: vmm.id().into(),
        arch: up.arch.id().into(),
        memory_mib: up.memory_mib,
        cpus: up.cpus,
        boot_ms,
        protocol: Some(vm.protocol),
        floor,
    }
    .write(dir)?;
    let relay = Arc::new(Relay {
        watches: Mutex::new(Watches::new(vm.protocol)),
        clients: Mutex::new(HashMap::new()),
        next: AtomicU64::new(1),
        kernel: vm.writer(),
    });
    {
        let relay = Arc::clone(&relay);
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let relay = Arc::clone(&relay);
                thread::spawn(move || relay.client(stream));
            }
        });
    }
    loop {
        let wait = if audit.unsynced() { 1 } else { 3600 };
        match vm.next(Duration::from_secs(wait)) {
            Some(Event::Text(text)) => {
                let _ = console.write_all(&text);
            }
            // Identifier 0: the kernel's own (an audit record).
            Some(Event::Frame(frame)) if frame.id == 0 => {
                if let Ok(Message::Audit(record)) = Message::decode(&frame)
                    && let Err(e) = audit.append(&record)
                {
                    let _ = writeln!(console, "[rhizo] audit record {}: {e}", record.seq);
                }
            }
            Some(Event::Frame(frame)) => relay.back(&frame),
            Some(Event::Bad { id, error }) => {
                let _ = writeln!(console, "[rhizo] unreadable frame {id}: {}", error.as_str());
            }
            Some(Event::Exited) => break,
            None => {}
        }
        audit.sync_due();
    }
    audit.sync();
    dir.clean();
    Ok(())
}

/// Takes the lock, whether or not a thread panicked holding it.
fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Relay {
    /// Sends a kernel frame back to the client whose request it answers.
    fn back(&self, frame: &rhizo_control::Frame) {
        let out = lock(&self.watches).kernel(frame);
        self.run(out);
    }

    /// Does what the relay's state returned: a client that cannot be
    /// written to is gone, and the output it missed is given back.
    fn run(&self, out: Vec<Out>) {
        for o in out {
            let (c, bytes, chunk) = match o {
                Out::Kernel(bytes) => {
                    let _ = self.kernel.send(&bytes);
                    continue;
                }
                Out::Client(c, bytes) => (c, bytes, None),
                Out::Watch(c, chunk, bytes) => (c, bytes, Some(chunk)),
            };
            let stream = lock(&self.clients).get(&c).cloned();
            if stream.is_some_and(|s| lock(&s).write_all(&bytes).is_ok()) {
                continue;
            }
            // In turn: a later copy of the same chunk may still go to a
            // live client.
            self.gone(c);
            if let Some(chunk) = chunk {
                lock(&self.watches).missed(chunk, &bytes);
            }
        }
    }

    /// Client `c` went (a read of 0 or an error, or a failed write): its
    /// watches end. The relay's state knows first, so that no output
    /// for it is lost unwritten and no watch it asks for after stays.
    fn gone(&self, c: Client) {
        let out = lock(&self.watches).gone(c);
        lock(&self.clients).remove(&c);
        self.run(out);
    }

    /// Relays one client's requests to the kernel.
    fn client(&self, stream: UnixStream) {
        let Ok(writer) = stream.try_clone() else {
            return;
        };
        let writer = Arc::new(Mutex::new(writer));
        let c = self.next.fetch_add(1, Ordering::Relaxed);
        lock(&self.watches).client(c);
        lock(&self.clients).insert(c, Arc::clone(&writer));
        let mut reader = stream;
        let mut decoder = Decoder::any_version();
        let mut buf = [0u8; 4096];
        // A client that shut down only its write side is gone too.
        'read: while let Ok(n @ 1..) = reader.read(&mut buf) {
            for &byte in &buf[..n] {
                let refusal = match decoder.push(byte) {
                    Some(Item::Frame(frame)) => {
                        let request = lock(&self.watches).request(c, &frame);
                        match request {
                            Ok(bytes) if self.kernel.send(&bytes).is_err() => break 'read,
                            Ok(_) => continue,
                            Err(refusal) => refusal,
                        }
                    }
                    Some(Item::Bad { id, error }) => Message::Failed {
                        ns: 0,
                        error,
                        message: Vec::new(),
                    }
                    .encode(id),
                    Some(Item::Text(_)) | None => continue,
                };
                let _ = lock(&writer).write_all(&refusal);
            }
        }
        self.gone(c);
    }
}
